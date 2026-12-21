//! The guest's workspace: a linked worktree of the guest's own repository,
//! made under the mod's data folder, on a branch of its own.
//!
//! Every path is derived here from the data folder and a checked [`Name`]:
//! `<data>/wt/<name>` (the copy), `<data>/wt/<name>.json` (the record, beside
//! the copy), `<data>/trash/` (copies being deleted). No path to delete is
//! ever read from a record or taken from a caller: the record and the
//! caller's path are cross-checks, and when either disagrees nothing is
//! deleted.
//!
//! The record lives where the mod can write, so what it says about the
//! branch and its base (which decide what release may destroy) is checked
//! against a copy `add` writes inside the repository's own git dir, in the
//! copy's worktree registration (`<common>/worktrees/<id>/coroh-workspace`).
//! A record that disagrees with it is refused; with no registration for the
//! copy's path in the recorded repository, no branch there is deleted.
//!
//! Rules (section 6 of the Phase 3 plan):
//!
//! - From the data folder down, no component may be a symbolic link, and
//!   the copy's canonical path must stay inside the data folder. (The
//!   folders above the data folder are resolved, as the system lays them
//!   out: `/tmp` and `/var` are links on macOS.)
//! - [`add`] creates `refs/heads/coroh/<stem>` at the HEAD of the working
//!   copy holding the folder it is given (searching up to that working
//!   copy's top and no further; never overwriting a branch: `-2`, `-3`, ...
//!   on collision), checks it out at the copy's path and writes the record.
//!   An existing folder it did not record is refused. Asked again for a
//!   copy it recorded, it answers that copy, and only when the folder it is
//!   given is in the recorded repository ([`add_existing`] answers only such
//!   a copy and makes nothing).
//! - [`release`] decides "clean" from the copy's actual HEAD and status,
//!   never from the recorded branch name. Without `discard` it releases only
//!   a copy with no changes whose HEAD is the recorded base. It deletes only
//!   the recorded branch, only under `refs/heads/coroh/`, only when its tip
//!   is the recorded base (or on discard), and never a branch checked out in
//!   another working copy.
//! - Removal moves the copy into `trash/` (one rename) and drops the
//!   worktree registration; deleting the files is left to [`sweep_trash`],
//!   which the caller runs from a detached process. The sweep deletes only
//!   names release gives (`<name>-<pid>-<nanos>-<n>`), and only beside a
//!   `wt/` folder, so a `trash` folder coroh did not make is left alone.
//! - Ignored files do not make a copy dirty, as with `git worktree remove`:
//!   a release deletes them with the copy.
//! - Work the copy keeps beyond HEAD counts as its own: commits on the
//!   recorded branch (when HEAD has left it) and on the copy's private refs
//!   (`refs/worktree/`, `refs/bisect/`, `refs/rewritten/`, which go with its
//!   registration). [`status`] counts them in `unpublished`, and a release
//!   without `discard` keeps a copy that has any.
//! - [`add`] writes the record, marked as being made, before it makes the
//!   branch, and finishes it last. A run stopped part way (killed, or the
//!   machine lost power) leaves that mark, and the next [`add`] or
//!   [`release`] clears what it made: the copy's folder, a registration
//!   for the derived path with no marker yet, and the branch only while it
//!   is still at the base with the one reflog line `add` wrote. When the
//!   marker is there the copy was made whole, and the record is finished.
//! - One mutating run at a time per workspace: [`add`], [`release`] and
//!   [`hold`] take an exclusive lock on `wt/.<name>.lock` without waiting
//!   (`busy` when another run holds it).
//! - [`add`] refuses a repository coroh made as a guest's copy of a host's
//!   code (its common git dir holds the `coroh-clone` marker of
//!   [`crate::clone`]): that copy leaves the files Claude Code loads by
//!   itself out of its checkout, and a worktree of it would write them
//!   ([`WsError::CloneBase`]).
//! - A session that works in a copy holds it (`wt/<name>.hold`: the Claude
//!   Code process id). While another live process holds it, [`add`] does
//!   not answer it (`in_use`), [`status`] says `in_use`, and [`release`],
//!   with or without `discard`, keeps it. A holder that is gone holds
//!   nothing.

use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gix::bstr::{BString, ByteSlice};
use gix::refs::FullName;
use gix::refs::transaction::{Change, PreviousValue, RefEdit, RefLog};
use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags};
use serde::{Deserialize, Serialize};

use crate::open::{Repo, Scope, open_checkout, open_git_dir};
use crate::{ObjectId, Unavailable, refs};

/// Longest workspace name.
pub const NAME_MAX: usize = 40;
/// Largest record file read.
const RECORD_MAX_BYTES: u64 = 64 * 1024;
/// The file in the copy's worktree registration that holds what `add`
/// made: the branch and its base.
const MARKER: &str = "coroh-workspace";
/// Largest marker file read.
const MARKER_MAX_BYTES: u64 = 1024;
/// Most commits counted beyond the base.
pub const UNPUBLISHED_MAX: u32 = 1000;
const RECORD_VERSION: u32 = 1;

/// A workspace name: 1 to [`NAME_MAX`] of `a-z`, `0-9` and `-`. No
/// separators, no dots, so it is one safe path component and one safe ref
/// component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name(String);

impl Name {
    pub fn parse(s: &str) -> Option<Name> {
        let ok = (1..=NAME_MAX).contains(&s.len())
            && s.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
        ok.then(|| Name(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The branch stem: the name without a leading `coroh-` when something
    /// is left.
    pub(crate) fn stem(&self) -> &str {
        match self.0.strip_prefix("coroh-") {
            Some(rest) if !rest.is_empty() => rest,
            _ => &self.0,
        }
    }
}

/// What can go wrong, each with a fixed code.
#[derive(Debug, thiserror::Error)]
pub enum WsError {
    #[error("the workspace name must be 1 to 40 of a-z, 0-9 and -")]
    BadName,
    #[error("the data folder must be an absolute UTF-8 path to a folder")]
    BadDataDir,
    #[error("a symbolic link is on the workspace's path")]
    Symlink,
    #[error("the workspace's path leaves the data folder")]
    Escape,
    #[error("the path given is not this workspace's path")]
    PathMismatch,
    #[error("the folder exists and coroh did not make it")]
    ExistsForeign,
    #[error("there is no record of this workspace")]
    NoRecord,
    #[error("the workspace record does not match")]
    RecordMismatch,
    #[error("the folder is not a linked worktree of the recorded repository")]
    NotAWorkspace,
    #[error("every branch name for this workspace is taken")]
    BranchTaken,
    #[error("no repository to make a workspace from ({0})")]
    Repo(Unavailable),
    #[error("HEAD does not point at a commit yet")]
    NoHead,
    #[error("the workspace's folder is gone")]
    Gone,
    #[error("the folder given is in another repository than the workspace's")]
    OtherRepo,
    #[error("another coroh run is working on this workspace")]
    Busy,
    #[error("another Claude Code session is working in this workspace")]
    InUse,
    /// The repository is a copy coroh made of a host's code: a worktree of
    /// it would be a full checkout, writing the files the copy left out.
    #[error("the repository is a copy coroh made of a host's code")]
    CloneBase,
    #[error(transparent)]
    Git(#[from] crate::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl WsError {
    /// The fixed code printed by `coroh workspace`.
    pub fn code(&self) -> &'static str {
        match self {
            WsError::BadName => "bad_name",
            WsError::BadDataDir => "bad_data_dir",
            WsError::Symlink => "symlink",
            WsError::Escape => "escape",
            WsError::PathMismatch => "path_mismatch",
            WsError::ExistsForeign => "exists_foreign",
            WsError::NoRecord => "no_record",
            WsError::RecordMismatch => "record_mismatch",
            WsError::NotAWorkspace => "not_a_workspace",
            WsError::BranchTaken => "branch_taken",
            WsError::Repo(u) => u.code(),
            WsError::NoHead => "no_head",
            WsError::Gone => "gone",
            WsError::OtherRepo => "other_repo",
            WsError::Busy => "busy",
            WsError::InUse => "in_use",
            WsError::CloneBase => "clone_base",
            WsError::Git(_) => "git",
            WsError::Io(_) => "io",
        }
    }
}

fn git(e: impl std::error::Error + Send + Sync + 'static) -> WsError {
    WsError::Git(crate::Error::git(e))
}

impl From<gix::Error> for WsError {
    fn from(e: gix::Error) -> Self {
        WsError::Git(crate::Error::Git(e))
    }
}

type Result<T, E = WsError> = std::result::Result<T, E>;

// ---- paths --------------------------------------------------------------

/// Every path of one workspace, derived from the data folder and the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    name: Name,
    /// The data folder: its parent resolved, its own last component not.
    pub data_dir: PathBuf,
    pub wt_dir: PathBuf,
    /// The copy.
    pub path: PathBuf,
    /// The record, beside the copy.
    pub record: PathBuf,
    pub trash_dir: PathBuf,
    /// The copy's path spelled from the data folder as given (for the
    /// cross-check of a caller's path when nothing exists to resolve).
    given_path: PathBuf,
}

impl Layout {
    /// Derive the paths. Creates nothing and needs nothing to exist but the
    /// data folder's parent.
    pub fn derive(data_dir: &Path, name: &Name) -> Result<Layout> {
        if !data_dir.is_absolute() || data_dir.to_str().is_none() {
            return Err(WsError::BadDataDir);
        }
        let (Some(parent), Some(last)) = (data_dir.parent(), data_dir.file_name()) else {
            return Err(WsError::BadDataDir);
        };
        let parent = std::fs::canonicalize(parent).map_err(|_| WsError::BadDataDir)?;
        let data = parent.join(last);
        if data.to_str().is_none() {
            return Err(WsError::BadDataDir);
        }
        let wt_dir = data.join("wt");
        Ok(Layout {
            path: wt_dir.join(name.as_str()),
            record: wt_dir.join(format!("{}.json", name.as_str())),
            trash_dir: data.join("trash"),
            given_path: data_dir.join("wt").join(name.as_str()),
            wt_dir,
            data_dir: data,
            name: name.clone(),
        })
    }

    /// From the data folder down, refuse any symbolic link and anything that
    /// is not a folder where a folder belongs; and the canonical path of
    /// every existing part must be the derived one. Missing parts are fine.
    pub fn check(&self) -> Result<()> {
        for (dir, is_copy) in [
            (&self.data_dir, false),
            (&self.wt_dir, false),
            (&self.path, true),
            (&self.trash_dir, false),
        ] {
            match real_dir_or_absent(dir) {
                Ok(_) => {}
                Err(DirFault::Symlink) => return Err(WsError::Symlink),
                Err(DirFault::NotADir) => {
                    return Err(if is_copy {
                        WsError::ExistsForeign
                    } else {
                        WsError::BadDataDir
                    });
                }
                Err(DirFault::Escape) => return Err(WsError::Escape),
                Err(DirFault::Io(e)) => return Err(e.into()),
            }
        }
        match std::fs::symlink_metadata(&self.record) {
            Ok(md) if md.file_type().is_symlink() => Err(WsError::Symlink),
            Ok(md) if !md.is_file() => Err(WsError::RecordMismatch),
            _ => Ok(()),
        }
    }

    fn exists(path: &Path) -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether `given` names the copy: by canonical path, or (when it can't
    /// be resolved) spelled as the copy's path under the data folder.
    fn names_copy(&self, given: &Path) -> bool {
        if !given.is_absolute() {
            return false;
        }
        if let Ok(c) = std::fs::canonicalize(given) {
            return c == self.path;
        }
        if let (Some(parent), Some(last)) = (given.parent(), given.file_name())
            && let Ok(p) = std::fs::canonicalize(parent)
            && p.join(last) == self.path
        {
            return true;
        }
        given == self.given_path || given == self.path
    }
}

/// Why a path that should be a real folder (or nothing) is not.
#[derive(Debug)]
pub(crate) enum DirFault {
    /// A symbolic link.
    Symlink,
    /// Something that is not a folder.
    NotADir,
    /// Its canonical path is not the path itself (a link above it).
    Escape,
    Io(std::io::Error),
}

/// The rule of [`Layout::check`] for one path: absent (`false`), or a real
/// folder, not a symbolic link, whose canonical path is the path itself
/// (`true`).
pub(crate) fn real_dir_or_absent(dir: &Path) -> std::result::Result<bool, DirFault> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(DirFault::Io(e)),
        Ok(md) if md.file_type().is_symlink() => return Err(DirFault::Symlink),
        Ok(md) if !md.is_dir() => return Err(DirFault::NotADir),
        Ok(_) => {}
    }
    match std::fs::canonicalize(dir) {
        Ok(c) if c == dir => Ok(true),
        Ok(_) => Err(DirFault::Escape),
        Err(e) => Err(DirFault::Io(e)),
    }
}

/// Open a folder with no link followed at its last component.
pub(crate) fn open_dir(path: &Path) -> Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, Mode::empty()).map_err(|e| match e {
        rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => WsError::Symlink,
        e => WsError::Io(e.into()),
    })
}

/// `mkdir` mode 0700 at `path` if missing, then require a real folder.
pub(crate) fn ensure_dir(path: &Path) -> Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let md = std::fs::symlink_metadata(path)?;
    if md.file_type().is_symlink() {
        return Err(WsError::Symlink);
    }
    if !md.is_dir() {
        return Err(WsError::BadDataDir);
    }
    Ok(())
}

fn unique(tag: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{tag}-{}-{nanos}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

// ---- the record -----------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordFile {
    version: u32,
    name: String,
    path: String,
    branch: String,
    base: String,
    git_dir: String,
    /// `add` has not finished making it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    making: bool,
}

/// What `add` recorded about a workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub path: PathBuf,
    /// Always one of [`refs::workspace_branch`]'s names for this workspace.
    pub branch: FullName,
    /// The commit the branch was made at.
    pub base: ObjectId,
    /// The repository's git common dir (canonical).
    pub git_dir: PathBuf,
    /// Written before the branch is made; cleared once the copy is whole.
    pub making: bool,
}

fn read_record(l: &Layout) -> Result<Option<Record>> {
    let wt = match open_dir(&l.wt_dir) {
        Ok(fd) => fd,
        Err(WsError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file_name = format!("{}.json", l.name.as_str());
    let fd = match rustix::fs::openat(&wt, file_name.as_str(), flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP) => return Err(WsError::Symlink),
        Err(e) => return Err(WsError::Io(e.into())),
    };
    let st = rustix::fs::fstat(&fd).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(WsError::RecordMismatch);
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(RECORD_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > RECORD_MAX_BYTES {
        return Err(WsError::RecordMismatch);
    }
    let f: RecordFile = serde_json::from_slice(&bytes).map_err(|_| WsError::RecordMismatch)?;
    let branch = FullName::try_from(f.branch.as_str()).map_err(|_| WsError::RecordMismatch)?;
    let base = ObjectId::from_hex(f.base.as_bytes()).map_err(|_| WsError::RecordMismatch)?;
    let git_dir = PathBuf::from(&f.git_dir);
    let valid = f.version == RECORD_VERSION
        && f.name == l.name.as_str()
        && Path::new(&f.path) == l.path
        && branch.as_bstr().starts_with(refs::BRANCH_PREFIX.as_bytes())
        && refs::is_workspace_branch(&l.name, branch.as_bstr())
        && git_dir.is_absolute();
    if !valid {
        return Err(WsError::RecordMismatch);
    }
    Ok(Some(Record {
        path: l.path.clone(),
        branch,
        base,
        git_dir,
        making: f.making,
    }))
}

fn write_record(l: &Layout, r: &Record) -> Result<()> {
    let body = RecordFile {
        version: RECORD_VERSION,
        name: l.name.as_str().to_owned(),
        path: r.path.to_str().ok_or(WsError::BadDataDir)?.to_owned(),
        branch: r.branch.as_bstr().to_string(),
        base: r.base.to_string(),
        git_dir: r.git_dir.to_str().ok_or(WsError::BadDataDir)?.to_owned(),
        making: r.making,
    };
    let mut bytes = serde_json::to_vec_pretty(&body).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    write_beside(l, &format!("{}.json", l.name.as_str()), &bytes)
}

/// Write `file` in `wt/` whole: a fresh file beside it, synced, renamed
/// over it. Never through a link.
fn write_beside(l: &Layout, file: &str, bytes: &[u8]) -> Result<()> {
    let wt = open_dir(&l.wt_dir)?;
    let tmp = format!(".{}", unique(l.name.as_str()));
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&wt, tmp.as_str(), flags, Mode::from_raw_mode(0o600))
        .map_err(std::io::Error::from)?;
    let mut f = std::fs::File::from(fd);
    let written = f
        .write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(WsError::from)
        .and_then(|()| {
            rustix::fs::renameat(&wt, tmp.as_str(), &wt, file).map_err(|e| WsError::Io(e.into()))
        });
    if written.is_err() {
        let _ = rustix::fs::unlinkat(&wt, tmp.as_str(), AtFlags::empty());
    }
    written
}

/// Remove `file` from `wt/`; missing is fine.
fn remove_beside(l: &Layout, file: &str) -> Result<()> {
    let wt = match open_dir(&l.wt_dir) {
        Ok(fd) => fd,
        Err(WsError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    match rustix::fs::unlinkat(&wt, file, AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(e) => Err(WsError::Io(e.into())),
    }
}

fn remove_record(l: &Layout) -> Result<()> {
    remove_beside(l, &format!("{}.json", l.name.as_str()))
}

// ---- the lock ---------------------------------------------------------------

/// One mutating run per workspace: an exclusive `flock` on
/// `wt/.<name>.lock`, taken without waiting. The lock goes with the process
/// that holds it, however it ends; the file is removed when released.
/// (Also a clone's lock: [`lock_in`].)
pub(crate) struct Lock {
    dir: OwnedFd,
    file: String,
    _fd: OwnedFd,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Removed while still held: a run that opened the old file finds,
        // once it has the lock, that the name no longer leads to it.
        let _ = rustix::fs::unlinkat(&self.dir, self.file.as_str(), AtFlags::empty());
    }
}

/// Take the workspace's lock (`wt/` must exist), or [`WsError::Busy`].
pub(crate) fn lock(l: &Layout) -> Result<Lock> {
    lock_in(&l.wt_dir, &format!(".{}.lock", l.name.as_str()))
}

/// Take an exclusive lock on the file `file` in the folder `dir` (which
/// must exist and is opened without following a link), without waiting:
/// [`WsError::Busy`] when another open file holds it, in this process or
/// another.
pub(crate) fn lock_in(dir: &Path, file: &str) -> Result<Lock> {
    let dir = open_dir(dir)?;
    let file = file.to_owned();
    for _ in 0..3 {
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(&dir, file.as_str(), flags, Mode::from_raw_mode(0o600))
            .map_err(|e| match e {
                rustix::io::Errno::LOOP => WsError::Symlink,
                e => WsError::Io(e.into()),
            })?;
        match rustix::fs::flock(&fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Err(WsError::Busy),
            Err(e) => return Err(WsError::Io(e.into())),
        }
        let held = rustix::fs::fstat(&fd).map_err(std::io::Error::from)?;
        match rustix::fs::statat(&dir, file.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(now) if now.st_ino == held.st_ino && now.st_dev == held.st_dev => {
                return Ok(Lock { dir, file, _fd: fd });
            }
            // The run that held it removed it as it let go: take the new one.
            _ => continue,
        }
    }
    Err(WsError::Busy)
}

// ---- the holder ---------------------------------------------------------------

/// Largest hold file read.
const HOLD_MAX_BYTES: u64 = 64;

fn hold_file(l: &Layout) -> String {
    format!("{}.hold", l.name.as_str())
}

/// The process id the hold file names, if it names one.
fn read_hold(l: &Layout) -> Result<Option<i32>> {
    let wt = match open_dir(&l.wt_dir) {
        Ok(fd) => fd,
        Err(WsError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(&wt, hold_file(l).as_str(), flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP) => return Err(WsError::Symlink),
        Err(e) => return Err(WsError::Io(e.into())),
    };
    let st = rustix::fs::fstat(&fd).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(HOLD_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| s.strip_prefix("pid "))
        .and_then(|s| s.strip_suffix('\n'))
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|p| *p > 0))
}

/// Whether `pid` exists (it may belong to another user).
fn process_alive(pid: i32) -> bool {
    let Some(pid) = rustix::process::Pid::from_raw(pid) else {
        return false;
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        Err(e) => e != rustix::io::Errno::SRCH,
    }
}

/// Whether a live process other than `me` holds the copy.
fn held_by_other(l: &Layout, me: Option<i32>) -> Result<bool> {
    Ok(match read_hold(l)? {
        Some(p) => Some(p) != me && process_alive(p),
        None => false,
    })
}

fn write_hold(l: &Layout, pid: i32) -> Result<()> {
    write_beside(l, &hold_file(l), format!("pid {pid}\n").as_bytes())
}

fn remove_hold(l: &Layout) -> Result<()> {
    remove_beside(l, &hold_file(l))
}

// ---- the marker in the registration ---------------------------------------

fn marker_body(r: &Record) -> String {
    format!(
        "coroh workspace {RECORD_VERSION}\nbranch {}\nbase {}\n",
        r.branch.as_bstr(),
        r.base
    )
}

/// Write the marker into the registration `reg` (a folder `add` just had
/// gix make). Never over an existing file, never through a link.
fn write_marker(reg: &Path, r: &Record) -> Result<()> {
    let dir = open_dir(reg)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&dir, MARKER, flags, Mode::from_raw_mode(0o600))
        .map_err(std::io::Error::from)?;
    let mut f = std::fs::File::from(fd);
    f.write_all(marker_body(r).as_bytes())?;
    f.sync_all()?;
    Ok(())
}

/// The record must say exactly what the marker in the registration `reg`
/// says, or it is refused. A missing or unreadable marker refuses too.
fn check_marker(reg: &Path, r: &Record) -> Result<()> {
    let dir = open_dir(reg).map_err(|_| WsError::RecordMismatch)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&dir, MARKER, flags, Mode::empty())
        .map_err(|_| WsError::RecordMismatch)?;
    let st = rustix::fs::fstat(&fd).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(WsError::RecordMismatch);
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(MARKER_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes != marker_body(r).as_bytes() {
        return Err(WsError::RecordMismatch);
    }
    Ok(())
}

// ---- git helpers ----------------------------------------------------------

fn short(name: &FullName) -> String {
    name.as_bstr()
        .strip_prefix(b"refs/heads/")
        .unwrap_or(name.as_bstr())
        .to_str_lossy()
        .into_owned()
}

fn tip(repo: &gix::Repository, name: &FullName) -> Result<Option<ObjectId>> {
    match repo.try_find_reference(name.as_ref())? {
        None => Ok(None),
        Some(mut r) => Ok(Some(r.peel_to_id()?.detach())),
    }
}

/// Delete `name` only if it still points at `expected`.
fn delete_branch(repo: &gix::Repository, name: &FullName, expected: ObjectId) -> Result<()> {
    assert!(
        name.as_bstr().starts_with(refs::BRANCH_PREFIX.as_bytes()),
        "BUG: deleting {name:?} outside {}",
        refs::BRANCH_PREFIX
    );
    repo.edit_reference(RefEdit {
        change: Change::Delete {
            expected: PreviousValue::MustExistAndMatch(gix::refs::Target::Object(expected)),
            log: RefLog::AndReference,
        },
        name: name.clone(),
        deref: false,
    })?;
    Ok(())
}

/// The registration (`<common>/worktrees/<id>`) of the linked worktree whose
/// checkout is `path`, checked to be a real folder directly in
/// `<common>/worktrees`.
fn registration(repo: &gix::Repository, common: &Path, path: &Path) -> Result<Option<PathBuf>> {
    let worktrees = common.join("worktrees");
    let mut found = None;
    for proxy in repo.worktrees()? {
        let Ok(base) = proxy.base() else { continue };
        let base = std::fs::canonicalize(&base).unwrap_or(base);
        if base != path {
            continue;
        }
        let dir = proxy.git_dir().to_owned();
        let md = std::fs::symlink_metadata(&dir)?;
        if md.file_type().is_symlink() || !md.is_dir() {
            return Err(WsError::NotAWorkspace);
        }
        let dir = std::fs::canonicalize(&dir)?;
        if dir.parent() != Some(worktrees.as_path()) || found.is_some() {
            return Err(WsError::NotAWorkspace);
        }
        found = Some(dir);
    }
    Ok(found)
}

/// Whether `branch` is HEAD's branch in any working copy of the repository
/// other than the one registered at `except`.
fn checked_out_elsewhere(
    repo: &gix::Repository,
    branch: &FullName,
    except: Option<&Path>,
) -> Result<bool> {
    let main = repo.main_repo()?;
    if main.head_name()?.as_ref() == Some(branch) {
        return Ok(true);
    }
    for proxy in repo.worktrees()? {
        let dir = std::fs::canonicalize(proxy.git_dir()).unwrap_or(proxy.git_dir().to_owned());
        if Some(dir.as_path()) == except {
            continue;
        }
        let Ok(r) = proxy.into_repo_with_possibly_inaccessible_worktree() else {
            // Can't tell: count it as checked out.
            return Ok(true);
        };
        if r.head_name()?.as_ref() == Some(branch) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The copy's private refs: they live in its registration and go with it.
const PRIVATE_REFS: [&str; 3] = ["refs/worktree/", "refs/bisect/", "refs/rewritten/"];

/// Commits the copy keeps besides HEAD's: the recorded branch's tip (HEAD
/// may have left the branch) and the copy's private refs.
fn kept_tips(repo: &gix::Repository, record: &Record) -> Result<Vec<ObjectId>> {
    let mut out: Vec<ObjectId> = tip(repo, &record.branch)?.into_iter().collect();
    let platform = repo.references()?;
    for prefix in PRIVATE_REFS {
        for r in platform.prefixed(prefix)? {
            let mut r = r.map_err(|e| WsError::Git(crate::Error::Git(e)))?;
            // Only commits hold work a walk can count; anything else is left.
            if let Ok(c) = r.peel_to_commit() {
                out.push(c.id);
            }
        }
    }
    Ok(out)
}

/// Commits reachable from `tips` that `base` does not have: at most
/// [`UNPUBLISHED_MAX`], and whether there were more.
fn beyond_base(repo: &gix::Repository, tips: Vec<ObjectId>, base: ObjectId) -> Result<(u32, bool)> {
    let mut tips: Vec<ObjectId> = tips.into_iter().filter(|t| *t != base).collect();
    tips.sort();
    tips.dedup();
    if tips.is_empty() {
        return Ok((0, false));
    }
    let hidden: Vec<ObjectId> = repo.has_object(base).then_some(base).into_iter().collect();
    let walk = repo.rev_walk(tips).with_hidden(hidden).all().map_err(git)?;
    let mut n = 0;
    for c in walk {
        c.map_err(git)?;
        if n == UNPUBLISHED_MAX {
            return Ok((n, true));
        }
        n += 1;
    }
    Ok((n, false))
}

/// Whether `name` is still the branch `add` made: at `base`, with exactly
/// the one reflog line `add` wrote. Anything else (a commit, a reset, no
/// reflog to tell) is someone's, and is kept.
fn fresh_branch(repo: &gix::Repository, name: &FullName, base: ObjectId) -> bool {
    let Ok(Some(r)) = repo.try_find_reference(name.as_ref()) else {
        return false;
    };
    if r.target().try_id() != Some(base.as_ref()) {
        return false;
    }
    let mut platform = r.log_iter();
    let Ok(Some(lines)) = platform.all() else {
        return false;
    };
    let lines: Vec<_> = lines.collect();
    matches!(
        lines.as_slice(),
        [Ok(line)] if line.new_oid() == base && line.previous_oid().is_null() && line.message == ADD_MESSAGE
    )
}

/// The reflog message of the branch `add` makes.
const ADD_MESSAGE: &str = "coroh: workspace";

/// Most changed paths [`status`] lists.
pub const CHANGES_MAX: usize = 100;

/// One changed path of a copy, for the engine's exit dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsChange {
    /// Relative to the copy's folder, `/`-separated (lossy where not UTF-8).
    pub path: String,
    /// `modified`, `added`, `deleted`, `untracked` or `conflict`.
    pub state: &'static str,
}

/// What the checkout has that `git worktree remove` would refuse to delete:
/// a change to a tracked file (staged or not), an untracked file that is not
/// ignored, or a populated submodule. At most `max` paths are listed; `more`
/// says there were others. With `max` 0 it stops at the first one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Changes {
    list: Vec<WsChange>,
    more: bool,
}

impl Changes {
    fn dirty(&self) -> bool {
        self.more || !self.list.is_empty()
    }

    /// Note one; false once the list is full (the caller stops).
    fn push(&mut self, path: &gix::bstr::BStr, state: &'static str, max: usize) -> bool {
        let path = path.to_str_lossy().trim_end_matches('/').to_owned();
        if self.list.iter().any(|c| c.path == path) {
            return true;
        }
        if self.list.len() >= max {
            self.more = true;
            return false;
        }
        self.list.push(WsChange { path, state });
        true
    }
}

fn changes(repo: &gix::Repository, max: usize) -> Result<Changes> {
    use gix::diff::index::ChangeRef;
    use gix::status::index_worktree::Item as IwItem;
    use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

    let mut out = Changes::default();
    let dirwalk = repo.dirwalk_options()?;
    let iter = repo
        .status(gix::progress::Discard)?
        .index_worktree_options_mut(|o| o.dirwalk_options = Some(dirwalk))
        .untracked_files(gix::status::UntrackedFiles::Collapsed)
        .index_worktree_rewrites(None)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        .index_worktree_submodules(gix::status::Submodule::AsConfigured { check_dirty: true })
        .into_iter(Vec::<BString>::new())?;
    for item in iter {
        let (path, state): (BString, &'static str) = match item.map_err(git)? {
            gix::status::Item::IndexWorktree(IwItem::Modification {
                status: EntryStatus::NeedsUpdate(_),
                ..
            }) => continue,
            gix::status::Item::IndexWorktree(IwItem::Modification {
                rela_path, status, ..
            }) => {
                let state = match status {
                    EntryStatus::Conflict { .. } => "conflict",
                    EntryStatus::IntentToAdd => "added",
                    EntryStatus::Change(Change::Removed) => "deleted",
                    _ => "modified",
                };
                (rela_path, state)
            }
            gix::status::Item::IndexWorktree(IwItem::DirectoryContents { entry, .. }) => {
                if entry.status != gix::dir::entry::Status::Untracked {
                    continue;
                }
                (entry.rela_path, "untracked")
            }
            gix::status::Item::IndexWorktree(IwItem::Rewrite { dirwalk_entry, .. }) => {
                (dirwalk_entry.rela_path, "added")
            }
            gix::status::Item::TreeIndex(change) => match change {
                ChangeRef::Addition { location, .. } => (location.into_owned(), "added"),
                ChangeRef::Deletion { location, .. } => (location.into_owned(), "deleted"),
                ChangeRef::Modification { location, .. } | ChangeRef::Rewrite { location, .. } => {
                    (location.into_owned(), "modified")
                }
            },
        };
        if !out.push(path.as_ref(), state, max) {
            return Ok(out);
        }
    }
    // A submodule checked out inside the copy holds its own work.
    let index = repo.index_or_empty()?;
    let Some(root) = repo.workdir() else {
        return Ok(out);
    };
    for e in index.entries() {
        if e.mode != gix::index::entry::Mode::COMMIT {
            continue;
        }
        let p = e.path(&index);
        let Some(rel) = p.to_path().ok() else {
            out.more = true;
            return Ok(out);
        };
        if let Ok(mut entries) = std::fs::read_dir(root.join(rel))
            && entries.next().is_some()
            && !out.push(p, "modified", max)
        {
            return Ok(out);
        }
    }
    Ok(out)
}

/// Whether the checkout has anything `git worktree remove` would refuse to
/// delete ([`changes`], stopping at the first).
fn dirty(repo: &gix::Repository) -> Result<bool> {
    Ok(changes(repo, 0)?.dirty())
}

/// Open the copy at `l.path` and check it is a linked worktree of the
/// recorded repository. `None` when the copy is gone.
fn open_copy(l: &Layout, r: &Record, scope: Scope) -> Result<Option<Repo>> {
    if !Layout::exists(&l.path)? {
        return Ok(None);
    }
    let repo = open_checkout(&l.path, scope).map_err(|_| WsError::NotAWorkspace)?;
    let recorded = std::fs::canonicalize(&r.git_dir).map_err(|_| WsError::RecordMismatch)?;
    if repo.common_dir() != recorded {
        return Err(WsError::RecordMismatch);
    }
    let own = std::fs::canonicalize(repo.local().git_dir())?;
    if own.parent() != Some(recorded.join("worktrees").as_path()) {
        return Err(WsError::NotAWorkspace);
    }
    // The copy's own git dir is its registration.
    check_marker(&own, r)?;
    Ok(Some(repo))
}

// ---- add ------------------------------------------------------------------

/// What [`add`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Added {
    pub path: PathBuf,
    /// The branch checked out, short (`coroh/<stem>`).
    pub branch: String,
    /// The copy's HEAD.
    pub revision: ObjectId,
    /// The copy already existed with a matching record; nothing was made.
    pub existing: bool,
}

/// Make the workspace `name` under `data_dir` from the working copy holding
/// `from` (a main checkout or a linked worktree, whose HEAD is the base).
/// `from` may be a folder inside it: the search goes up to the first
/// working copy's top and stops there, never on to an outer repository.
/// Answers the existing copy when its record matches. `holder`, the Claude
/// Code process that will work in the copy, then holds it.
pub fn add(data_dir: &Path, name: &str, from: &Path, holder: Option<i32>) -> Result<Added> {
    add_scoped(data_dir, name, from, holder, Scope::User)
}

/// [`add`] for a copy that is already there, making nothing: the copy
/// `name` recorded under `data_dir`, when `from` is in the recorded
/// repository. A missing copy is [`WsError::Gone`] (recorded) or
/// [`WsError::NoRecord`]; one `add` never finished is [`WsError::NoRecord`].
pub fn add_existing(data_dir: &Path, name: &str, from: &Path, holder: Option<i32>) -> Result<Added> {
    add_existing_scoped(data_dir, name, from, holder, Scope::User)
}

pub(crate) fn add_existing_scoped(
    data_dir: &Path,
    name: &str,
    from: &Path,
    holder: Option<i32>,
    scope: Scope,
) -> Result<Added> {
    let name = Name::parse(name).ok_or(WsError::BadName)?;
    let l = Layout::derive(data_dir, &name)?;
    l.check()?;
    if !Layout::exists(&l.path)? {
        return Err(match read_record(&l)? {
            Some(r) if !r.making => WsError::Gone,
            _ => WsError::NoRecord,
        });
    }
    let _lock = lock(&l)?;
    if read_record(&l)?.is_some_and(|r| r.making) {
        return Err(WsError::NoRecord);
    }
    existing(&l, from, holder, scope)
}

/// The copy at `l.path`, which must be the one recorded, asked for from
/// `from`, which must be in the recorded repository, and held by no other
/// live process. The caller holds the lock.
fn existing(l: &Layout, from: &Path, holder: Option<i32>, scope: Scope) -> Result<Added> {
    let record = read_record(l)?.ok_or(WsError::ExistsForeign)?;
    let copy = open_copy(l, &record, scope)
        .map_err(|_| WsError::ExistsForeign)?
        .ok_or(WsError::ExistsForeign)?;
    let top = checkout_top(from).map_err(WsError::Repo)?;
    let asking = open_checkout(&top, scope).map_err(WsError::Repo)?;
    let recorded = std::fs::canonicalize(&record.git_dir).map_err(|_| WsError::RecordMismatch)?;
    if std::fs::canonicalize(asking.common_dir())? != recorded {
        return Err(WsError::OtherRepo);
    }
    let revision = copy.head()?.ok_or(WsError::NoHead)?;
    if held_by_other(l, holder)? {
        return Err(WsError::InUse);
    }
    if let Some(pid) = holder {
        write_hold(l, pid)?;
    }
    Ok(Added {
        path: l.path.clone(),
        branch: short(&record.branch),
        revision,
        existing: true,
    })
}

pub(crate) fn add_scoped(
    data_dir: &Path,
    name: &str,
    from: &Path,
    holder: Option<i32>,
    scope: Scope,
) -> Result<Added> {
    let name = Name::parse(name).ok_or(WsError::BadName)?;
    let l = Layout::derive(data_dir, &name)?;
    l.check()?;
    if !Layout::exists(&l.data_dir)? {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&l.data_dir)?;
    }
    ensure_dir(&l.data_dir)?;
    ensure_dir(&l.wt_dir)?;
    l.check()?;
    let _lock = lock(&l)?;

    // A copy an earlier run did not finish: finished if it was made whole,
    // else cleared, then made afresh.
    if let Some(r) = read_record(&l)?
        && r.making
    {
        settle_unfinished(&l, &r, scope)?;
    }

    if Layout::exists(&l.path)? {
        return existing(&l, from, holder, scope);
    }

    let top = checkout_top(from).map_err(WsError::Repo)?;
    let base_repo = open_checkout(&top, scope).map_err(WsError::Repo)?;
    // A copy coroh made of a host's code left the files Claude Code loads
    // by itself out of its checkout; a worktree of it would write them, and
    // the session would be moved into it.
    match std::fs::symlink_metadata(base_repo.common_dir().join(crate::clone::MARKER)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(WsError::CloneBase),
    }
    let base = base_repo.head()?.ok_or(WsError::NoHead)?;
    let repo = base_repo.local();
    let git_dir = base_repo.common_dir().to_owned();

    // The record goes first, marked as being made, so a run stopped at any
    // later point leaves something the next run can find and clear.
    let mut made_branch = None;
    for n in 1..=refs::BRANCH_TRIES {
        let name = refs::workspace_branch(&name, n);
        if repo.try_find_reference(name.as_ref())?.is_some() {
            continue;
        }
        write_record(
            &l,
            &Record {
                path: l.path.clone(),
                branch: name.clone(),
                base,
                git_dir: git_dir.clone(),
                making: true,
            },
        )?;
        match repo.reference(name.clone(), base, PreviousValue::MustNotExist, ADD_MESSAGE) {
            Ok(_) => {
                made_branch = Some(name);
                break;
            }
            // Taken between the look and the write: try the next one.
            Err(_) if repo.try_find_reference(name.as_ref())?.is_some() => continue,
            Err(e) => {
                let _ = remove_record(&l);
                return Err(git(e));
            }
        }
    }
    let Some(branch) = made_branch else {
        let _ = remove_record(&l);
        return Err(WsError::BranchTaken);
    };

    let made = repo.add_worktree(
        &l.path,
        gix::worktree::add::Head::Attached(branch.clone()),
        gix::progress::Discard,
        &AtomicBool::new(false),
    );
    let mut record = Record {
        path: l.path.clone(),
        branch: branch.clone(),
        base,
        git_dir,
        making: true,
    };
    let finished = match made {
        Err(e) => Err(WsError::Git(crate::Error::Git(e))),
        Ok(_) => match std::fs::canonicalize(&l.path) {
            Ok(p) if p == l.path => registration(&repo, &record.git_dir, &l.path)
                .and_then(|reg| reg.ok_or(WsError::NotAWorkspace))
                .and_then(|reg| write_marker(&reg, &record))
                .and_then(|()| {
                    record.making = false;
                    write_record(&l, &record)
                })
                .and_then(|()| holder.map_or(Ok(()), |pid| write_hold(&l, pid))),
            Ok(_) => Err(WsError::Escape),
            Err(e) => Err(e.into()),
        },
    };
    if let Err(e) = finished {
        // Undo what this call made: the registration, the files, the branch,
        // the record.
        if let Ok(Some(reg)) = registration(&repo, &record.git_dir, &l.path) {
            let _ = std::fs::remove_dir_all(reg);
        }
        if let Ok(md) = std::fs::symlink_metadata(&l.path)
            && md.is_dir()
        {
            let _ = std::fs::remove_dir_all(&l.path);
        }
        let _ = delete_branch(&repo, &branch, base);
        let _ = remove_record(&l);
        let _ = remove_hold(&l);
        return Err(e);
    }
    Ok(Added {
        path: l.path,
        branch: short(&branch),
        revision: base,
        existing: false,
    })
}

/// What [`settle_unfinished`] did with a copy `add` did not finish.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    /// The marker was written: the copy was made whole; its record is now
    /// finished.
    Finished,
    /// What the run made is cleared (the folder into `trash/`).
    Cleared { trashed: Option<PathBuf> },
}

/// A record `add` marked as being made (the caller holds the lock). With
/// the marker in the derived path's registration, the copy was made whole:
/// the record is finished. Without it, what the run made goes: the
/// registration whose checkout is the derived path, the folder (into
/// `trash/`), the branch while it is still the one `add` made
/// ([`fresh_branch`]) and checked out nowhere, and the record.
fn settle_unfinished(l: &Layout, record: &Record, scope: Scope) -> Result<Settled> {
    let opened = std::fs::canonicalize(&record.git_dir)
        .ok()
        .and_then(|d| open_git_dir(&d, scope).ok().map(|r| (r, d)));
    let folder = Layout::exists(&l.path)?;
    let Some((repo, common)) = opened else {
        // No repository to check the folder against: leave it, and say so.
        if folder {
            return Err(WsError::RecordMismatch);
        }
        remove_record(l)?;
        return Ok(Settled::Cleared { trashed: None });
    };
    let reg = registration(&repo, &common, &l.path)?;
    if let Some(reg) = &reg
        && Layout::exists(&reg.join(MARKER))?
    {
        let finished = Record {
            making: false,
            ..record.clone()
        };
        check_marker(reg, &finished)?;
        write_record(l, &finished)?;
        return Ok(Settled::Finished);
    }
    if let Some(reg) = reg {
        std::fs::remove_dir_all(reg)?;
    }
    let trashed = if folder {
        let md = std::fs::symlink_metadata(&l.path)?;
        if !md.is_dir() || md.file_type().is_symlink() {
            return Err(WsError::ExistsForeign);
        }
        Some(trash(l)?)
    } else {
        None
    };
    if fresh_branch(&repo, &record.branch, record.base)
        && !checked_out_elsewhere(&repo, &record.branch, None)?
    {
        delete_branch(&repo, &record.branch, record.base)?;
    }
    remove_record(l)?;
    remove_hold(l)?;
    Ok(Settled::Cleared { trashed })
}

/// Move the copy's folder into `trash/` with one rename between folders
/// opened without following links. Answers where it went.
fn trash(l: &Layout) -> Result<PathBuf> {
    ensure_dir(&l.trash_dir)?;
    let wt = open_dir(&l.wt_dir)?;
    let trash = open_dir(&l.trash_dir)?;
    let to = unique(l.name.as_str());
    rustix::fs::renameat(&wt, l.name.as_str(), &trash, to.as_str()).map_err(std::io::Error::from)?;
    Ok(l.trash_dir.join(to))
}

/// The top of the working copy holding `from`: `from` itself or the
/// nearest folder above it with a `.git` entry. The first one found is the
/// answer even if it does not open; the search never goes past it.
fn checkout_top(from: &Path) -> Result<PathBuf, Unavailable> {
    let from = std::fs::canonicalize(from).map_err(|_| Unavailable::NoRepo)?;
    if !from.is_dir() {
        return Err(Unavailable::NoRepo);
    }
    for dir in from.ancestors() {
        match std::fs::symlink_metadata(dir.join(".git")) {
            Ok(_) => return Ok(dir.to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Unavailable::NoRepo),
        }
    }
    Err(Unavailable::NoRepo)
}

// ---- status ---------------------------------------------------------------

/// What [`status`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsStatus {
    pub path: PathBuf,
    /// The copy is still there.
    pub exists: bool,
    /// The branch the copy's HEAD is on now (short), `None` when detached or
    /// gone.
    pub branch: Option<String>,
    /// The branch `add` made (short).
    pub recorded_branch: String,
    pub head: Option<ObjectId>,
    pub base: ObjectId,
    /// Changes to tracked files or untracked files that are not ignored.
    pub dirty: bool,
    /// The changed paths, at most [`CHANGES_MAX`].
    pub changes: Vec<WsChange>,
    /// More changed paths than are listed.
    pub changes_more: bool,
    /// Commits the copy keeps that the base does not have (at most
    /// [`UNPUBLISHED_MAX`]): on HEAD, on the recorded branch and on the
    /// copy's private refs.
    pub unpublished: u32,
    /// More than [`UNPUBLISHED_MAX`].
    pub unpublished_more: bool,
    /// Where the recorded branch points now, if it exists.
    pub recorded_tip: Option<ObjectId>,
    /// Another live Claude Code process holds the copy.
    pub in_use: bool,
    /// `add` did not finish making it (the next `add` or `release` clears
    /// it).
    pub unfinished: bool,
    /// `release` without discard would remove it: not dirty, HEAD is the
    /// base, nothing kept beyond it, and not in use.
    pub releasable: bool,
}

/// The state of the workspace `name` under `data_dir`, as `holder` (the
/// asking Claude Code process) sees it.
pub fn status(data_dir: &Path, name: &str, holder: Option<i32>) -> Result<WsStatus> {
    status_scoped(data_dir, name, holder, Scope::User)
}

pub(crate) fn status_scoped(data_dir: &Path, name: &str, holder: Option<i32>, scope: Scope) -> Result<WsStatus> {
    let name = Name::parse(name).ok_or(WsError::BadName)?;
    let l = Layout::derive(data_dir, &name)?;
    l.check()?;
    let record = read_record(&l)?.ok_or(WsError::NoRecord)?;
    let mut out = WsStatus {
        path: l.path.clone(),
        exists: false,
        branch: None,
        recorded_branch: short(&record.branch),
        head: None,
        base: record.base,
        dirty: false,
        changes: Vec::new(),
        changes_more: false,
        unpublished: 0,
        unpublished_more: false,
        recorded_tip: None,
        in_use: held_by_other(&l, holder)?,
        unfinished: record.making,
        releasable: false,
    };
    if record.making {
        out.exists = Layout::exists(&l.path)?;
        return Ok(out);
    }
    let Some(copy) = open_copy(&l, &record, scope)? else {
        return Ok(out);
    };
    let repo = copy.local();
    out.exists = true;
    out.head = copy.head()?;
    out.branch = repo.head_name()?.map(|n| short(&n));
    let found = changes(&repo, CHANGES_MAX)?;
    out.dirty = found.dirty();
    out.changes = found.list;
    out.changes_more = found.more;
    out.recorded_tip = tip(&repo, &record.branch)?;
    let mut tips = kept_tips(&repo, &record)?;
    tips.extend(out.head);
    (out.unpublished, out.unpublished_more) = beyond_base(&repo, tips, record.base)?;
    out.releasable = !out.dirty
        && out.head == Some(record.base)
        && out.unpublished == 0
        && !out.unpublished_more
        && !out.in_use;
    Ok(out)
}

// ---- release --------------------------------------------------------------

/// What [`release`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Release {
    /// The copy is gone (or was already), with its registration and record.
    Released {
        /// The branch deleted (short), if one was.
        branch_deleted: Option<String>,
        /// Where the copy's files now wait for [`sweep_trash`].
        trashed: Option<PathBuf>,
    },
    /// Nothing was changed: the copy has work in it.
    Kept {
        /// The branch to name (short): HEAD's, or the recorded one when
        /// HEAD is detached or the work is kept beyond HEAD.
        branch: String,
    },
    /// Nothing was changed: another live Claude Code process holds the
    /// copy.
    InUse,
}

impl Release {
    /// The fixed sentence for [`Release::Kept`].
    pub fn kept_text(branch: &str) -> String {
        format!("it has changes on branch {branch}")
    }

    /// The fixed sentence for [`Release::InUse`].
    pub const IN_USE_TEXT: &str = "another Claude Code session is working in it";
}

/// Release the workspace `name` under `data_dir`. `path` is the caller's
/// idea of the copy's path and must name the derived one. Without
/// `discard`, a copy with changes or commits beyond its base is kept; with
/// or without it, a copy another live process than `holder` holds is kept.
pub fn release(data_dir: &Path, name: &str, path: &Path, discard: bool, holder: Option<i32>) -> Result<Release> {
    release_scoped(data_dir, name, path, discard, holder, Scope::User)
}

pub(crate) fn release_scoped(
    data_dir: &Path,
    name: &str,
    path: &Path,
    discard: bool,
    holder: Option<i32>,
    scope: Scope,
) -> Result<Release> {
    let name = Name::parse(name).ok_or(WsError::BadName)?;
    let l = Layout::derive(data_dir, &name)?;
    l.check()?;
    if !l.names_copy(path) {
        return Err(WsError::PathMismatch);
    }
    if !Layout::exists(&l.wt_dir)? {
        return Ok(Release::Released {
            branch_deleted: None,
            trashed: None,
        });
    }
    let _lock = lock(&l)?;
    let mut record = read_record(&l)?;
    if let Some(r) = record.as_ref().filter(|r| r.making) {
        match settle_unfinished(&l, r, scope)? {
            Settled::Finished => record = read_record(&l)?,
            Settled::Cleared { trashed } => {
                return Ok(Release::Released {
                    branch_deleted: None,
                    trashed,
                });
            }
        }
    }
    let exists = Layout::exists(&l.path)?;
    let Some(record) = record else {
        if exists {
            return Err(WsError::NoRecord);
        }
        return Ok(Release::Released {
            branch_deleted: None,
            trashed: None,
        });
    };

    if !exists {
        return release_gone(&l, &record, discard, scope);
    }
    if held_by_other(&l, holder)? {
        return Ok(Release::InUse);
    }

    let copy = open_copy(&l, &record, scope)?.ok_or(WsError::NotAWorkspace)?;
    let repo = copy.local();
    let common = copy.common_dir().to_owned();
    let reg = registration(&repo, &common, &l.path)?.ok_or(WsError::NotAWorkspace)?;
    if std::fs::canonicalize(repo.git_dir())? != reg {
        return Err(WsError::NotAWorkspace);
    }

    // Clean is decided from what the copy is now, not from the record: its
    // HEAD and files, and the commits it keeps beyond HEAD.
    let head = copy.head()?;
    let at_base = head == Some(record.base) && !dirty(&repo)?;
    let clean = at_base && beyond_base(&repo, kept_tips(&repo, &record)?, record.base)? == (0, false);
    if !discard && !clean {
        let branch = match repo.head_name()? {
            Some(n) if !at_base => short(&n),
            _ => short(&record.branch),
        };
        return Ok(Release::Kept { branch });
    }

    let tip = tip(&repo, &record.branch)?;
    let delete = match tip {
        Some(t) => {
            (discard || t == record.base)
                && !checked_out_elsewhere(&repo, &record.branch, Some(&reg))?
        }
        None => false,
    };
    drop(repo);
    drop(copy);

    // Everything is checked; from here on it changes things.
    let trashed = trash(&l)?;
    std::fs::remove_dir_all(&reg)?;

    let main = open_git_dir(&common, scope)?;
    let mut branch_deleted = None;
    if let (true, Some(t)) = (delete, tip) {
        delete_branch(&main, &record.branch, t)?;
        branch_deleted = Some(short(&record.branch));
    }
    remove_record(&l)?;
    remove_hold(&l)?;
    Ok(Release::Released {
        branch_deleted,
        trashed: Some(trashed),
    })
}

/// What [`hold`] answers: whether `holder` now holds the copy.
pub fn hold(data_dir: &Path, name: &str, holder: i32, drop_hold: bool) -> Result<bool> {
    let name = Name::parse(name).ok_or(WsError::BadName)?;
    let l = Layout::derive(data_dir, &name)?;
    l.check()?;
    if !Layout::exists(&l.wt_dir)? {
        return Err(WsError::NoRecord);
    }
    let _lock = lock(&l)?;
    let record = read_record(&l)?;
    if drop_hold {
        // Only the holder's own hold, or one whose holder is gone.
        if read_hold(&l)?.is_some_and(|p| p == holder || !process_alive(p)) {
            remove_hold(&l)?;
        }
        return Ok(false);
    }
    match record {
        Some(r) if !r.making && Layout::exists(&l.path)? => {}
        Some(_) => return Err(WsError::Gone),
        None => return Err(WsError::NoRecord),
    }
    if held_by_other(&l, Some(holder))? {
        return Err(WsError::InUse);
    }
    write_hold(&l, holder)?;
    Ok(true)
}

/// The copy's folder is gone: drop the registration that still names it
/// in the recorded repository, the branch if it may go, and the record.
///
/// Nothing but the record ties `git_dir` to this workspace once the folder
/// is gone, so the registration is the proof: with none for the copy's
/// path there, no branch is deleted and only the record goes; with one
/// whose marker disagrees with the record, nothing is deleted at all.
fn release_gone(l: &Layout, record: &Record, discard: bool, scope: Scope) -> Result<Release> {
    let mut branch_deleted = None;
    let opened = std::fs::canonicalize(&record.git_dir)
        .ok()
        .and_then(|d| open_git_dir(&d, scope).ok().map(|r| (r, d)));
    if let Some((repo, common)) = opened
        && let Some(reg) = registration(&repo, &common, &l.path)?
    {
        check_marker(&reg, record)?;
        let tip = tip(&repo, &record.branch)?;
        let delete = match tip {
            Some(t) => {
                (discard || t == record.base)
                    && !checked_out_elsewhere(&repo, &record.branch, Some(&reg))?
            }
            None => false,
        };
        std::fs::remove_dir_all(&reg)?;
        if let (true, Some(t)) = (delete, tip) {
            delete_branch(&repo, &record.branch, t)?;
            branch_deleted = Some(short(&record.branch));
        }
    }
    remove_record(l)?;
    remove_hold(l)?;
    Ok(Release::Released {
        branch_deleted,
        trashed: None,
    })
}

// ---- trash ----------------------------------------------------------------

/// Whether `name` is one [`release`] gives a copy in `trash/`:
/// `<name>-<pid>-<nanos>-<n>`.
fn is_trash_name(name: &str) -> bool {
    let mut parts = name.rsplitn(4, '-');
    let numbers = (&mut parts)
        .take(3)
        .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .count();
    numbers == 3 && parts.next().and_then(Name::parse).is_some()
}

/// Whether `path` is a folder and not a link.
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|md| md.is_dir() && !md.file_type().is_symlink())
}

/// The trash folder of `data_dir`, when the data folder is coroh's (it has
/// a `wt/` folder) and the trash is a real folder.
fn trash_of(data_dir: &Path) -> Option<PathBuf> {
    let l = Layout::derive(data_dir, &Name("x".into())).ok()?;
    (real_dir(&l.data_dir) && real_dir(&l.wt_dir) && real_dir(&l.trash_dir)).then_some(l.trash_dir)
}

/// Whether `data_dir/trash` holds anything [`sweep_trash`] would delete.
pub fn trash_pending(data_dir: &Path) -> bool {
    let Some(trash) = trash_of(data_dir) else {
        return false;
    };
    std::fs::read_dir(trash).is_ok_and(|d| {
        d.flatten()
            .any(|e| e.file_name().to_str().is_some_and(is_trash_name))
    })
}

/// Delete what [`release`] moved into `data_dir/trash`: only entries named
/// as it names them, and only when the data folder is coroh's (it has a
/// `wt/` folder); anything else there is left. Links are removed, never
/// followed. Answers how many entries were removed.
pub fn sweep_trash(data_dir: &Path) -> Result<usize> {
    let l = Layout::derive(data_dir, &Name("x".into()))?;
    for dir in [&l.data_dir, &l.wt_dir, &l.trash_dir] {
        match std::fs::symlink_metadata(dir) {
            Ok(md) if md.file_type().is_symlink() => return Err(WsError::Symlink),
            Ok(md) if !md.is_dir() => return Err(WsError::BadDataDir),
            Ok(_) => {}
            // Not coroh's, or nothing to do.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        }
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(&l.trash_dir)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(is_trash_name) {
            continue;
        }
        let p = entry.path();
        let gone = match std::fs::symlink_metadata(&p) {
            Ok(md) if md.is_dir() => std::fs::remove_dir_all(&p),
            Ok(_) => std::fs::remove_file(&p),
            Err(e) => Err(e),
        };
        match gone {
            Ok(()) => removed += 1,
            // Another sweep got there first.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(removed)
}
