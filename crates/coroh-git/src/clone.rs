//! A guest's own copy of the host's committed code, for a guest whose
//! session has no repository of its own to fetch into.
//!
//! The copy is a new repository in a folder the caller names
//! ([`CloneLayout::to`]): an absolute path that does not exist yet, or an
//! empty folder, whose parent exists. It is staged in coroh's data folder.
//!
//! Rules:
//!
//! - The target's parent is resolved once; neither it nor any folder above
//!   it holds an entry named `.git`, so the copy is made outside every
//!   repository, and it is on the same device as the staging folder, so one
//!   rename moves the copy there ([`look`]). Anything at the target but an
//!   empty folder or this room's own copy is refused and never touched.
//! - From the data folder down to `<data>/clone`, every existing folder is
//!   a real folder (not a symbolic link), and none from there up to the
//!   file system root holds an entry named `.git`.
//! - One run per room at a time: an exclusive lock on
//!   `<data>/clone/.coroh-<room8>.lock`, taken without waiting
//!   ([`CloneError::Busy`]). The copy is made in a staging folder
//!   `<data>/clone/.making-coroh-<room8>-<16 hex>` and moved into place
//!   with one rename that never replaces anything (`RENAME_NOREPLACE`), or
//!   replaces only the empty folder that was there (a plain rename, which
//!   the system refuses for any other).
//!   Dropping a [`Making`] (a failure, a cancel, the room ending) deletes
//!   the staging folder; a killed run's staging folder (and a lock file
//!   it left with no staging folder) is deleted by the next [`begin`] of
//!   any room, under that room's lock. [`begin`] waits a moment for a lock
//!   another room's sweep holds.
//! - The repository is created with the repository's own configuration
//!   only (no user or system configuration, no `GIT_*` variable, no
//!   template), and its `.git` is coroh's: `config` is fixed text
//!   (`config_template`), there is no `hooks/` folder, `HEAD` names
//!   `refs/heads/coroh/<room8>`. So no filter driver, hook or setting of
//!   the guest's or of anyone else applies, and checkout starts no program.
//! - Every file the host's commit tracks is written, `.claude/`, `.mcp.json`,
//!   `CLAUDE.md` and `.env` files included. What the host's repository
//!   ignores or does not track is not in the pack, so it never comes.
//! - Symbolic links are written as small plain files holding their target
//!   (`core.symlinks=false`); gitlinks become empty folders.
//! - The files and folders are counted from the trees, each read once
//!   however often it is named, before the index is built (a small pack can
//!   name a huge tree, or long names over many files), and sized before
//!   any file is written ([`CloneLimits`]); a collision of names the file system cannot
//!   tell apart fails the copy.
//! - Each file holds exactly its committed bytes: no `.gitattributes`
//!   conversion (`ident`, `eol`, `working-tree-encoding`, a filter)
//!   applies, so what is written is what was counted. The checkout is
//!   given the index without its `.gitattributes` entries (the only place
//!   it reads attributes from) and those files are written after it.
//! - The finished folder describes itself: `.git/coroh-clone` holds one
//!   JSON line ([`Marker`]). coroh never deletes a finished copy; the daemon
//!   opens it again ([`open_copy`]) only to fetch into it or offer from it.

use std::io::{self, Read as _, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gix::bstr::BStr;
use gix::refs::transaction::PreviousValue;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};

use crate::dirs::{DirFault, Lock, ensure_dir, lock_in, open_dir, real_dir_or_absent};
use crate::ingest::Quarantined;
use crate::open::{Repo, Scope, open_checkout, open_scoped, options};
use crate::{ObjectId, RoomId, limits, refs};

/// The marker file in a finished copy's `.git`.
pub const MARKER: &str = "coroh-clone";
const MARKER_VERSION: u32 = 1;

const STAGING_PREFIX: &str = ".making-coroh-";
const REFLOG_MESSAGE: &str = "coroh: clone";

/// The bounds a copy enforces on top of the ingest's. [`Default`] is
/// [`limits`]. The first four are the person's size warning (`None`: none);
/// the free disk is checked whatever they are, and so is
/// [`limits::TREE_ENTRIES`] on the files and folders in all, with
/// [`limits::TREE_PATH_BYTES`] and [`limits::PATH_BYTES`] on their paths: a
/// small pack can name a tree that expands without end.
#[derive(Clone, Debug)]
pub struct CloneLimits {
    /// Most files (index entries) written.
    pub tree_files: Option<usize>,
    /// Most folders the checkout makes (each distinct folder path the tree
    /// names, gitlinks included).
    pub tree_folders: Option<usize>,
    /// Most bytes (the sum of those entries' object sizes) written.
    pub tree_bytes: Option<u64>,
    /// The checkout, wall clock.
    pub checkout_wall_clock: Option<Duration>,
    /// Free disk needed before starting; before the checkout, this plus
    /// twice the bytes to write (the files', and their paths' in the index).
    pub disk_floor: u64,
    /// How free disk is measured. Replaceable for tests.
    pub free_disk: fn(&Path) -> io::Result<u64>,
    /// The device an existing folder is on. Replaceable for tests.
    pub device: fn(&Path) -> io::Result<u64>,
}

fn device(folder: &Path) -> io::Result<u64> {
    Ok(std::fs::metadata(folder)?.dev())
}

impl Default for CloneLimits {
    fn default() -> Self {
        CloneLimits {
            tree_files: Some(limits::CLONE_TREE_FILES),
            tree_folders: Some(limits::CLONE_TREE_FOLDERS),
            tree_bytes: Some(limits::CLONE_TREE_BYTES),
            checkout_wall_clock: Some(limits::CLONE_CHECKOUT_WALL_CLOCK),
            disk_floor: limits::DISK_FLOOR,
            free_disk: crate::ingest::free_disk,
            device,
        }
    }
}

/// Which of [`CloneLimits`]' tree bounds a tree passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeOver {
    Bytes,
    Files,
    Folders,
}

/// Why a copy was not made. Each has a fixed code; none carries peer bytes.
#[derive(Debug, thiserror::Error)]
pub enum CloneError {
    /// The data folder is inside a git repository, or something on the way
    /// down to the staging folder is not a plain folder.
    #[error("coroh's data folder is inside a git repository or is not a plain folder")]
    Place,
    /// The target is not an absolute UTF-8 path with a name and no `.` or
    /// `..` part.
    #[error("the folder is not an absolute path with no . or .. part")]
    BadFolder,
    /// The target's parent is not an existing folder.
    #[error("the folder's parent does not exist or is not a folder")]
    NoParent,
    /// The target's parent, or a folder above it, holds a `.git`.
    #[error("the folder is inside a git repository")]
    InRepo,
    /// The target is on another device than the staging folder.
    #[error("the folder is on another disk than coroh's data folder")]
    OtherDisk,
    /// Another run holds this room's lock.
    #[error("another coroh is making this copy")]
    Busy,
    /// Something that is neither an empty folder nor this room's copy is at
    /// the target, or appeared there before the rename.
    #[error("the folder exists and is not empty")]
    NotEmpty,
    /// Less free disk than the floor, or than the floor plus twice the
    /// bytes to write.
    #[error("there is not enough free disk space for the copy")]
    LowDisk,
    /// More to write than [`CloneLimits`] allows: `over` says of what,
    /// `size` is all of it, `threshold` the bound passed.
    #[error("the host's files are more than coroh writes out")]
    TreeTooBig { over: TreeOver, size: TreeSize, threshold: u64 },
    /// More files and folders than [`limits::TREE_ENTRIES`], more bytes of
    /// their paths than [`limits::TREE_PATH_BYTES`], or one path over
    /// [`limits::PATH_BYTES`].
    #[error("the host's files expand to more than coroh can hold")]
    TreeWithoutEnd,
    /// Names the file system cannot tell apart.
    #[error("the host's code has file names this file system cannot tell apart")]
    Collision,
    /// The interrupt flag was set.
    #[error("the copy was cancelled")]
    Cancelled,
    /// The checkout took longer than [`CloneLimits::checkout_wall_clock`].
    #[error("the copy took too long")]
    Timeout,
    #[error(transparent)]
    Git(#[from] crate::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl CloneError {
    /// The fixed code.
    pub fn code(&self) -> &'static str {
        match self {
            CloneError::Place => "clone_place",
            CloneError::Busy => "clone_busy",
            CloneError::BadFolder => "bad_folder",
            CloneError::NoParent => "no_parent",
            CloneError::InRepo => "in_repo",
            CloneError::OtherDisk => "other_disk",
            CloneError::NotEmpty => "not_empty",
            CloneError::LowDisk => "low_disk",
            CloneError::TreeTooBig { .. } => "tree_too_big",
            CloneError::TreeWithoutEnd => "tree_without_end",
            CloneError::Collision => "collision",
            CloneError::Cancelled => "cancelled",
            CloneError::Timeout => "timeout",
            CloneError::Git(_) | CloneError::Io(_) => "local",
        }
    }
}

impl From<gix::Error> for CloneError {
    fn from(e: gix::Error) -> Self {
        CloneError::Git(crate::Error::Git(e))
    }
}

fn git(e: impl std::error::Error + Send + Sync + 'static) -> CloneError {
    CloneError::Git(crate::Error::git(e))
}

fn from_fault(f: DirFault) -> CloneError {
    match f {
        DirFault::Busy => CloneError::Busy,
        DirFault::Io(e) => CloneError::Io(e),
        DirFault::Symlink | DirFault::NotADir | DirFault::Escape => CloneError::Place,
    }
}

// ---- paths ------------------------------------------------------------------

/// Every path of one room's copy: where it is staged, and the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneLayout {
    room: RoomId,
    /// The data folder: its parent resolved, its own last component not.
    pub data_dir: PathBuf,
    /// `<data>/clone`: the staging folders and locks.
    pub clone_dir: PathBuf,
    /// The copy: the target's parent resolved, its last component not.
    pub path: PathBuf,
}

/// An absolute UTF-8 path with no `.` or `..` part.
fn plain_absolute(p: &Path) -> bool {
    let dots = |b: &[u8]| b.split(|b| *b == b'/').any(|p| p == b"." || p == b"..");
    p.is_absolute() && p.to_str().is_some() && !dots(p.as_os_str().as_bytes())
}

/// The clone folder of a data folder: `<data>/clone`, the data folder's
/// parent resolved. `None` for a data folder that is not an absolute UTF-8
/// path with no `.` or `..` part, or whose parent does not resolve.
fn clone_dir_of(data_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    if !plain_absolute(data_dir) {
        return None;
    }
    let (parent, last) = (data_dir.parent()?, data_dir.file_name()?);
    let data = std::fs::canonicalize(parent).ok()?.join(last);
    data.to_str()?;
    let clone = data.join("clone");
    Some((data, clone))
}

impl CloneLayout {
    /// The paths of `room`'s copy at `folder`. Creates nothing.
    /// [`CloneError::Place`] for a data folder that is not a plain absolute
    /// path with an existing parent; [`CloneError::BadFolder`] and
    /// [`CloneError::NoParent`] for `folder`.
    pub fn to(data_dir: &Path, room: &RoomId, folder: &Path) -> Result<CloneLayout, CloneError> {
        let (Some(parent), Some(name), true) = (folder.parent(), folder.file_name(), plain_absolute(folder)) else {
            return Err(CloneError::BadFolder);
        };
        let parent = std::fs::canonicalize(parent).map_err(|_| CloneError::NoParent)?;
        if !parent.is_dir() {
            return Err(CloneError::NoParent);
        }
        let path = parent.join(name);
        // A folder named `.git` would be the parent's repository.
        if path.to_str().is_none_or(|_| name.eq_ignore_ascii_case(".git")) {
            return Err(CloneError::BadFolder);
        }
        let (data_dir, clone_dir) = clone_dir_of(data_dir).ok_or(CloneError::Place)?;
        Ok(CloneLayout { path, room: room.clone(), data_dir, clone_dir })
    }

    pub fn room(&self) -> &RoomId {
        &self.room
    }

    fn lock_file(&self) -> String {
        lock_file(self.room.short())
    }
}

fn lock_file(room8: &str) -> String {
    format!(".coroh-{room8}.lock")
}

/// The room8 of a lock file's name, `.coroh-<8 hex>.lock` exactly
/// (lowercase hex).
fn lock_room(name: &str) -> Option<&str> {
    let room8 = name.strip_prefix(".coroh-")?.strip_suffix(".lock")?;
    (room8.len() == 8 && room8.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(room8)
}

/// The room8 of a staging folder's name, `.making-coroh-<8 hex>-<16 hex>`
/// exactly (lowercase hex).
fn staging_room(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(STAGING_PREFIX)?;
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let (room8, tail) = rest.split_once('-')?;
    (hex(room8, 8) && hex(tail, 16)).then_some(room8)
}

// ---- the marker ---------------------------------------------------------------

/// What a finished copy says about itself (`.git/coroh-clone`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub room: RoomId,
    /// The host's commit the copy was made at.
    pub tip: ObjectId,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkerFile {
    v: u32,
    room: String,
    tip: String,
}

fn marker_line(m: &Marker) -> String {
    let body = MarkerFile {
        v: MARKER_VERSION,
        room: m.room.as_str().to_owned(),
        tip: m.tip.to_string(),
    };
    let mut line = serde_json::to_string(&body).expect("BUG: a marker serializes");
    line.push('\n');
    line
}

/// The marker of the copy at `path`, read without following a link at any
/// of `path`, `.git` or the marker, at most
/// [`limits::CLONE_MARKER_BYTES`], every field checked. `None` for anything
/// else.
fn read_marker(path: &Path) -> Option<Marker> {
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let top = rustix::fs::open(path, dir_flags, Mode::empty()).ok()?;
    let git = rustix::fs::openat(&top, ".git", dir_flags, Mode::empty()).ok()?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&git, MARKER, flags, Mode::empty()).ok()?;
    let st = rustix::fs::fstat(&fd).ok()?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(limits::CLONE_MARKER_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limits::CLONE_MARKER_BYTES {
        return None;
    }
    let f: MarkerFile = serde_json::from_slice(&bytes).ok()?;
    let lower_hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if f.v != MARKER_VERSION || !lower_hex(&f.tip, 40) {
        return None;
    }
    Some(Marker {
        room: RoomId::parse(&f.room)?,
        tip: ObjectId::from_hex(f.tip.as_bytes()).ok()?,
    })
}

// ---- where the copy goes ---------------------------------------------------------

/// What is at a room's target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Look {
    /// Nothing, or (`empty`) an empty folder.
    Free { empty: bool },
    /// A copy made for this room.
    Made(Marker),
}

/// Whether `dir` or a folder above it holds an entry named `.git`, or is a
/// git folder itself, as a bare repository is (`HEAD`, `objects` and `refs`);
/// an entry of any kind counts, and one that can't be ruled out.
fn in_repository(dir: &Path) -> bool {
    let has = |d: &Path, name: &str| {
        !matches!(std::fs::symlink_metadata(d.join(name)), Err(e) if e.kind() == io::ErrorKind::NotFound)
    };
    dir.ancestors().any(|d| has(d, ".git") || ["HEAD", "objects", "refs"].iter().all(|n| has(d, n)))
}

/// Check the place of `l` and say what is at its target. Creates nothing.
/// [`CloneError::Place`] when the data folder or `<data>/clone` is a symbolic
/// link or not a folder, or is in a repository; [`CloneError::InRepo`] when
/// the target would be; [`CloneError::NotEmpty`] for a file, a link, a folder
/// with anything in it or another room's copy there;
/// [`CloneError::OtherDisk`] when a rename could not reach it.
pub fn look(l: &CloneLayout, limits: &CloneLimits) -> Result<Look, CloneError> {
    for dir in [&l.data_dir, &l.clone_dir] {
        real_dir_or_absent(dir).map_err(from_fault)?;
    }
    if in_repository(&l.clone_dir) {
        return Err(CloneError::Place);
    }
    let parent = l.path.parent().ok_or(CloneError::BadFolder)?;
    if in_repository(parent) {
        return Err(CloneError::InRepo);
    }
    let empty = match std::fs::symlink_metadata(&l.path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
        Ok(md) if !md.is_dir() => return Err(CloneError::NotEmpty),
        Ok(_) => {
            if let Some(m) = read_marker(&l.path).filter(|m| m.room == l.room) {
                return Ok(Look::Made(m));
            }
            if std::fs::read_dir(&l.path)?.next().is_some() {
                return Err(CloneError::NotEmpty);
            }
            true
        }
    };
    let staged_on = l.clone_dir.ancestors().find(|d| d.is_dir()).ok_or(CloneError::Place)?;
    if (limits.device)(parent)? != (limits.device)(staged_on)? {
        return Err(CloneError::OtherDisk);
    }
    Ok(Look::Free { empty })
}

/// Open `room`'s finished copy at `path`, to fetch into or offer from:
/// `None` when no copy made for this room is there. Opened with the copy's
/// own configuration only (no user or system configuration).
pub fn open_copy(path: &Path, room: &RoomId) -> Result<Option<Repo>, CloneError> {
    if read_marker(path).is_none_or(|m| m.room != *room) {
        return Ok(None);
    }
    let repo = open_scoped(path, None, Scope::Isolated).map_err(|u| CloneError::Io(io::Error::other(u.code())))?;
    Ok(Some(repo))
}

/// What [`begin`] found.
#[derive(Debug)]
pub enum Begun {
    /// The target was free: a copy is being made.
    Making(Box<Making>),
    /// A copy for this room is already there (made meanwhile, say).
    Existing(Marker),
}

/// Start making the copy of `l`: make `<data>` and `<data>/clone` (0700) if
/// missing, take the room's lock, delete stale staging folders of every
/// room, check free disk, and create the staging repository.
pub fn begin(l: &CloneLayout, limits: &CloneLimits) -> Result<Begun, CloneError> {
    if let Look::Made(m) = look(l, limits)? {
        return Ok(Begun::Existing(m));
    }
    ensure_dir(&l.data_dir).map_err(from_fault)?;
    ensure_dir(&l.clone_dir).map_err(from_fault)?;
    let lock = lock_briefly(&l.clone_dir, &l.lock_file())?;
    sweep_dir(&l.clone_dir, l.room.short())?;
    // Again: the folders were made and the lock waited for.
    let empty = match look(l, limits)? {
        Look::Free { empty } => empty,
        Look::Made(m) => return Ok(Begun::Existing(m)),
    };
    // Unmeasurable counts as full.
    if (limits.free_disk)(&l.clone_dir).unwrap_or(0) < limits.disk_floor {
        return Err(CloneError::LowDisk);
    }
    let (staging_name, staging) = make_staging(l)?;
    let mut making = Making {
        layout: l.clone(),
        limits: limits.clone(),
        empty,
        staging_name,
        staging,
        repo: None,
        finished: false,
        _lock: lock,
    };
    making.repo = Some(init(&making.staging, &l.room)?);
    Ok(Begun::Making(Box::new(making)))
}

/// The room's lock, waiting a moment for it: another room's run may hold
/// it for an instant while it sweeps. [`CloneError::Busy`] after that.
fn lock_briefly(clone_dir: &Path, file: &str) -> Result<Lock, CloneError> {
    for _ in 0..10 {
        match lock_in(clone_dir, file) {
            Err(DirFault::Busy) => std::thread::sleep(Duration::from_millis(20)),
            r => return r.map_err(from_fault),
        }
    }
    lock_in(clone_dir, file).map_err(from_fault)
}

fn make_staging(l: &CloneLayout) -> Result<(String, PathBuf), CloneError> {
    use std::hash::{BuildHasher, RandomState};
    for attempt in 0u32..16 {
        let since_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let n = RandomState::new().hash_one((std::process::id(), since_epoch, attempt));
        let name = format!("{STAGING_PREFIX}{}-{n:016x}", l.room.short());
        let path = l.clone_dir.join(&name);
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok((name, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(io::Error::other("no staging folder").into())
}

/// `.git/config` of a copy, exactly, for the capabilities probed in its
/// staging folder.
pub(crate) fn config_template(caps: &gix::fs::Capabilities) -> String {
    let mut s = String::from("[core]\n\trepositoryformatversion = 0\n");
    s.push_str(&format!("\tfilemode = {}\n", caps.executable_bit));
    s.push_str("\tbare = false\n\tlogallrefupdates = true\n\tsymlinks = false\n");
    s.push_str(&format!("\tignorecase = {}\n", caps.ignore_case));
    if cfg!(target_os = "macos") {
        s.push_str(&format!("\tprecomposeunicode = {}\n", caps.precompose_unicode));
    }
    s
}

/// Create the repository in the (empty) staging folder and make its `.git`
/// coroh's: fixed `config`, no `hooks/`, `HEAD` on the guest branch.
fn init(staging: &Path, room: &RoomId) -> Result<Repo, CloneError> {
    let caps = gix::fs::Capabilities::probe_dir(staging);
    let create = gix::create::Options {
        destination_must_be_empty: Some(true),
        fs_capabilities: Some(caps),
        object_hash: Some(gix::hash::Kind::Sha1),
    };
    drop(gix::ThreadSafeRepository::init_opts(
        staging,
        gix::create::Kind::WithWorktree,
        create,
        options(Scope::Isolated),
    )?);
    let dot_git = staging.join(".git");
    std::fs::remove_dir_all(dot_git.join("hooks"))?;
    std::fs::write(dot_git.join("config"), config_template(&caps))?;
    let head = refs::guest_branch(room);
    std::fs::write(dot_git.join("HEAD"), format!("ref: {}\n", head.as_bstr()))?;
    open_checkout(staging, Scope::Isolated).map_err(|u| io::Error::other(u.code()).into())
}

// ---- making it ------------------------------------------------------------------

/// A copy being made: the room's lock and the staging repository. Dropped
/// before [`Making::finish`] succeeds, it deletes the staging folder.
pub struct Making {
    layout: CloneLayout,
    limits: CloneLimits,
    /// The target was an empty folder, which the rename replaces.
    empty: bool,
    staging_name: String,
    staging: PathBuf,
    repo: Option<Repo>,
    finished: bool,
    // Last: let go after the staging folder is gone.
    _lock: Lock,
}

impl std::fmt::Debug for Making {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Making").field("staging", &self.staging).finish()
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        self.repo = None;
        if !self.finished {
            let _ = std::fs::remove_dir_all(&self.staging);
        }
    }
}

/// A finished copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    pub path: PathBuf,
    pub tip: ObjectId,
    /// Objects in the pack it was made from.
    pub objects: u32,
    /// Files written to the working tree.
    pub files: u64,
    /// Their bytes in all.
    pub bytes: u64,
}

/// Points a test can stop at.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    BeforeCheckout,
    /// The checkout returned (stopped or not); nothing checked yet.
    AfterCheckout,
    BeforeRename,
}

#[cfg(test)]
type Hook = Box<dyn FnMut(Stage, &CloneLayout, &Path)>;

#[cfg(test)]
thread_local! {
    /// Called at each [`Stage`] on the thread making the copy.
    pub(crate) static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn hook(stage: Stage, l: &CloneLayout, staging: &Path) {
    HOOK.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f(stage, l, staging);
        }
    });
}

impl Making {
    /// The staging repository, to receive the pack into
    /// ([`Repo::ingest`]).
    pub fn repo(&self) -> &Repo {
        self.repo.as_ref().expect("BUG: a Making always holds its repository")
    }

    /// The staging folder.
    pub fn staging(&self) -> &Path {
        &self.staging
    }

    /// Finish the copy from a checked pack: the refs, the index, the
    /// checkout, the marker, and the one rename into place. Any failure (and `interrupt`, checked before the
    /// checkout, during it and before the rename) deletes the staging
    /// folder and leaves the target as it was.
    pub fn finish(self, fetched: Quarantined, interrupt: &AtomicBool) -> Result<Made, CloneError> {
        Box::new(self).try_finish(fetched, interrupt).map_err(|(e, m)| {
            drop(m);
            e
        })
    }

    /// [`Making::finish`], but a failure hands the copy back with its
    /// staging folder still there, so the caller chooses when (and with
    /// which locks let go) the folder is deleted, by dropping it.
    pub fn try_finish(
        mut self: Box<Self>,
        fetched: Quarantined,
        interrupt: &AtomicBool,
    ) -> Result<Made, (CloneError, Box<Making>)> {
        match self.make(fetched, interrupt) {
            Ok(made) => Ok(made),
            Err(e) => Err((e, self)),
        }
    }

    fn make(&mut self, fetched: Quarantined, interrupt: &AtomicBool) -> Result<Made, CloneError> {
        if fetched.wip().is_some() {
            return Err(io::Error::other("a copy takes no uncommitted work").into());
        }
        let room = self.layout.room.clone();
        let tip = fetched.tip();
        let objects = fetched.objects();
        let lock_path = self.layout.clone_dir.join(self.layout.lock_file());
        let repo = self.repo();
        // With no snapshot this writes no ledger entry.
        repo.set_fetched_refs(&room, &lock_path, fetched)?;
        let local = repo.local();
        local.reference(refs::guest_branch(&room), tip, PreviousValue::MustNotExist, REFLOG_MESSAGE)?;
        let tree = local.find_commit(tip).map_err(git)?.tree_id().map_err(git)?.detach();
        // Counted from the trees, each read once, before the index (which
        // holds every path) is built: a small pack can name a huge tree.
        let Counted { size, paths, longest } = count_tree(&local, tree, interrupt)?;
        if paths > limits::TREE_PATH_BYTES || longest > limits::PATH_BYTES as u64 {
            return Err(CloneError::TreeWithoutEnd);
        }
        size.check(&self.limits)?;
        let free = (self.limits.free_disk)(&self.layout.clone_dir).unwrap_or(0);
        if free < self.limits.disk_floor.saturating_add(size.bytes.saturating_add(paths).saturating_mul(2)) {
            return Err(CloneError::LowDisk);
        }
        let index = local.index_from_tree(&tree)?;
        let files = index.entries().len();
        let gitlinks: Vec<_> = index
            .entries()
            .iter()
            .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
            .map(|e| e.path(&index).to_owned())
            .collect();
        if interrupt.load(Ordering::Relaxed) {
            return Err(CloneError::Cancelled);
        }
        let dot_git = self.staging.join(".git");
        #[cfg(test)]
        hook(Stage::BeforeCheckout, &self.layout, &self.staging);

        // The blobs are written as they are: no `.gitattributes` conversion
        // (`ident`, `eol`, `working-tree-encoding`, a filter), so what is
        // written is what was counted. The checkout reads attributes only
        // from the index's `.gitattributes` entries, so it is given the
        // index without them, and they are written here after it.
        let mut checkout_index = index.clone();
        let mut attribute_files = Vec::new();
        checkout_index.remove_entries(|_, path, e| {
            let attrs = is_attributes_file(path, e.mode);
            if attrs {
                attribute_files.push((path.to_owned(), e.id, e.mode, e.flags));
            }
            attrs
        });
        if checkout_index.entries().is_empty() {
            // gix's checkout wants no path storage left by removed entries.
            let state = gix::index::State::new(local.object_hash());
            checkout_index = gix::index::File::from_state(state, index.path().to_owned());
        }
        let mut opts = local.checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)?;
        opts.attributes = gix::worktree::stack::state::Attributes::new(
            Default::default(),
            None,
            gix::worktree::stack::state::attributes::Source::IdMapping,
            Default::default(),
        );
        opts.destination_is_initially_empty = true;
        opts.overwrite_existing = false;
        opts.keep_going = true;
        // As the copy's configuration says; set here too so no probe or
        // default can turn it on.
        opts.fs.symlink = false;
        let odb = local.objects.clone().into_arc()?;
        let deadline = self.limits.checkout_wall_clock.and_then(|w| Instant::now().checked_add(w));
        let late = || deadline.is_some_and(|d| Instant::now() >= d);
        let stop = AtomicBool::new(false);
        let done = AtomicBool::new(false);
        let staging = self.staging.clone();
        let outcome = std::thread::scope(|s| {
            let watchdog = s.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if interrupt.load(Ordering::Relaxed) || late() {
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            });
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                gix::worktree::state::checkout(
                    &mut checkout_index,
                    &staging,
                    odb,
                    &gix::progress::Discard,
                    &gix::progress::Discard,
                    &stop,
                    opts,
                )
            }));
            done.store(true, Ordering::Release);
            watchdog.thread().unpark();
            run
        });

        #[cfg(test)]
        hook(Stage::AfterCheckout, &self.layout, &self.staging);

        if interrupt.load(Ordering::Relaxed) {
            return Err(CloneError::Cancelled);
        }
        if stop.load(Ordering::Relaxed) || late() {
            return Err(CloneError::Timeout);
        }
        let outcome = match outcome {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => return Err(io::Error::other("the checkout failed").into()),
        };
        if !outcome.collisions.is_empty() {
            return Err(CloneError::Collision);
        }
        if !outcome.errors.is_empty()
            || !outcome.delayed_paths_unknown.is_empty()
            || !outcome.delayed_paths_unprocessed.is_empty()
        {
            return Err(io::Error::other("the checkout did not write every file").into());
        }
        for (path, id, mode, flags) in attribute_files {
            let blob = local.find_blob(id).map_err(git)?;
            let written = write_new_file(&self.staging, path.as_ref(), &blob.data)?;
            let md = gix::index::fs::Metadata::from_path_no_follow(&written)?;
            let stat = gix::index::entry::Stat::from_fs(&md).map_err(io::Error::other)?;
            checkout_index.dangerously_push_entry(stat, id, flags, mode, path.as_ref());
        }
        checkout_index.sort_entries();
        drop(index);
        for g in &gitlinks {
            empty_folder(&self.staging, g.as_ref())?;
        }
        checkout_index.write(Default::default()).map_err(git)?;

        let marker = Marker { room: room.clone(), tip };
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .custom_flags(libc_nofollow())
            .open(dot_git.join(MARKER))?;
        f.write_all(marker_line(&marker).as_bytes())?;
        f.sync_all()?;
        drop(f);
        drop(local);
        self.repo = None;

        #[cfg(test)]
        hook(Stage::BeforeRename, &self.layout, &self.staging);

        if interrupt.load(Ordering::Relaxed) {
            return Err(CloneError::Cancelled);
        }
        self.rename_into_place()?;
        self.finished = true;
        Ok(Made {
            path: self.layout.path.clone(),
            tip,
            objects,
            files: (files - gitlinks.len()) as u64,
            bytes: size.bytes,
        })
    }

    /// One rename of the staging folder to the target, each named in its
    /// parent folder opened without following a link. A target that was
    /// absent is never replaced: where the file system refuses the
    /// no-replace flag, the name is checked to be absent and a plain rename
    /// is used. One that was an empty folder is replaced by a plain rename,
    /// which the system refuses if it is anything else by now.
    fn rename_into_place(&self) -> Result<(), CloneError> {
        use rustix::io::Errno;
        let (Some(parent), Some(to)) = (self.layout.path.parent(), self.layout.path.file_name()) else {
            return Err(CloneError::BadFolder);
        };
        let from_dir = open_dir(&self.layout.clone_dir).map_err(from_fault)?;
        let to_dir = open_dir(parent).map_err(|e| match e {
            DirFault::Io(e) => CloneError::Io(e),
            _ => CloneError::NoParent,
        })?;
        let from = self.staging_name.as_str();
        let refused = |e: Errno| match e {
            Errno::EXIST | Errno::NOTEMPTY | Errno::NOTDIR => CloneError::NotEmpty,
            Errno::XDEV => CloneError::OtherDisk,
            e => io::Error::from(e).into(),
        };
        if !self.empty {
            match rustix::fs::renameat_with(&from_dir, from, &to_dir, to, RenameFlags::NOREPLACE) {
                Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => {
                    match rustix::fs::statat(&to_dir, to, AtFlags::SYMLINK_NOFOLLOW) {
                        Err(Errno::NOENT) => {}
                        Ok(_) => return Err(CloneError::NotEmpty),
                        Err(e) => return Err(refused(e)),
                    }
                }
                r => return r.map_err(refused),
            }
        }
        rustix::fs::renameat(&from_dir, from, &to_dir, to).map_err(refused)
    }
}

/// `O_NOFOLLOW` for [`OpenOptionsExt::custom_flags`].
fn libc_nofollow() -> i32 {
    OFlags::NOFOLLOW.bits() as i32
}

/// Whether an index entry is one the checkout would read attributes from:
/// a plain file named `.gitattributes` (in any ASCII case, as a checkout on
/// a case-insensitive file system matches it).
fn is_attributes_file(path: &BStr, mode: gix::index::entry::Mode) -> bool {
    let base = path.rsplit(|b| *b == b'/').next().unwrap_or(path);
    mode == gix::index::entry::Mode::FILE && base.eq_ignore_ascii_case(b".gitattributes")
}

/// Write `data` to the new file `path` in `staging` (0644), its parents made
/// as needed, each a real folder; a name already there is a collision.
fn write_new_file(staging: &Path, path: &BStr, data: &[u8]) -> Result<PathBuf, CloneError> {
    let rel = Path::new(std::ffi::OsStr::from_bytes(path));
    let mut at = staging.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    let Some((last, parents)) = parts.split_last() else {
        return Err(io::Error::other("an empty path").into());
    };
    for part in parents {
        at.push(part);
        match std::fs::DirBuilder::new().mode(0o755).create(&at) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let md = std::fs::symlink_metadata(&at)?;
        if !md.is_dir() || md.file_type().is_symlink() {
            return Err(CloneError::Collision);
        }
    }
    at.push(last);
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(libc_nofollow())
        .open(&at)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(CloneError::Collision),
        Err(e) => return Err(e.into()),
    };
    f.write_all(data)?;
    Ok(at)
}

/// What a tree holds once checked out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeSize {
    /// Files written (gitlinks included).
    pub files: u64,
    /// Folders made.
    pub folders: u64,
    /// The files' object sizes, summed.
    pub bytes: u64,
}

impl TreeSize {
    fn add(&mut self, o: &TreeSize) {
        self.files = self.files.saturating_add(o.files);
        self.folders = self.folders.saturating_add(o.folders);
        self.bytes = self.bytes.saturating_add(o.bytes);
    }

    fn check(&self, l: &CloneLimits) -> Result<(), CloneError> {
        if self.files.saturating_add(self.folders) > limits::TREE_ENTRIES {
            return Err(CloneError::TreeWithoutEnd);
        }
        let bounds = [
            (TreeOver::Bytes, self.bytes, l.tree_bytes),
            (TreeOver::Files, self.files, l.tree_files.map(|n| n as u64)),
            (TreeOver::Folders, self.folders, l.tree_folders.map(|n| n as u64)),
        ];
        match bounds.into_iter().find(|(_, n, max)| max.is_some_and(|m| *n > m)) {
            Some((over, _, max)) => {
                Err(CloneError::TreeTooBig { over, size: *self, threshold: max.expect("BUG: found over a bound") })
            }
            None => Ok(()),
        }
    }
}

/// What [`count_tree`] counts.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Counted {
    pub(crate) size: TreeSize,
    /// Bytes of the full paths of all that `size` counts, from the tree
    /// counted.
    pub(crate) paths: u64,
    /// Bytes of the longest of them.
    pub(crate) longest: u64,
}

impl Counted {
    /// Add a tree named `name` bytes long, with the folder it is.
    fn add(&mut self, name: u64, o: &Counted) {
        let inside = o.size.files.saturating_add(o.size.folders);
        self.size.add(&o.size);
        self.size.folders = self.size.folders.saturating_add(1);
        self.paths = self.paths.saturating_add(name).saturating_add(o.paths).saturating_add((name + 1).saturating_mul(inside));
        let below = if inside == 0 { 0 } else { o.longest.saturating_add(1) };
        self.longest = self.longest.max(name.saturating_add(below));
    }
}

/// Count what the tree `root` expands to, without building it: each tree
/// is read once however many times it is named, and its count reused. The
/// interrupt is checked at each tree. The ingest walk has bounded the
/// trees' number, size and depth.
pub(crate) fn count_tree(repo: &gix::Repository, root: ObjectId, interrupt: &AtomicBool) -> Result<Counted, CloneError> {
    struct Frame {
        id: ObjectId,
        /// Each with its name's length.
        subtrees: Vec<(ObjectId, u64)>,
        next: usize,
        count: Counted,
    }
    let open = |id: ObjectId| -> Result<Frame, CloneError> {
        if interrupt.load(Ordering::Relaxed) {
            return Err(CloneError::Cancelled);
        }
        let obj = repo.find_object(id).map_err(git)?;
        if obj.kind != gix::object::Kind::Tree {
            return Err(io::Error::other("a tree is not a tree").into());
        }
        let mut f = Frame { id, subtrees: Vec::new(), next: 0, count: Counted::default() };
        for entry in gix::objs::TreeRefIter::from_bytes(&obj.data, repo.object_hash()) {
            let entry = entry.map_err(git)?;
            let name = entry.filename.len() as u64;
            if entry.mode.is_tree() {
                f.subtrees.push((entry.oid.to_owned(), name));
                continue;
            }
            let c = &mut f.count;
            (c.size.files, c.paths, c.longest) = (c.size.files + 1, c.paths + name, c.longest.max(name));
            if entry.mode.is_commit() {
                (c.size.folders, c.paths) = (c.size.folders + 1, c.paths + name);
            } else {
                let size = repo.find_header(entry.oid).map_err(git)?.size();
                c.size.bytes = c.size.bytes.saturating_add(size);
            }
        }
        Ok(f)
    };
    let mut done: std::collections::HashMap<ObjectId, Counted> = std::collections::HashMap::new();
    let mut stack = vec![open(root)?];
    while let Some(top) = stack.last_mut() {
        if let Some(&(id, name)) = top.subtrees.get(top.next) {
            top.next += 1;
            if let Some(c) = done.get(&id) {
                top.count.add(name, c);
                continue;
            }
            let frame = open(id)?;
            stack.push(frame);
            continue;
        }
        let f = stack.pop().expect("BUG: the frame just looked at");
        match stack.last_mut() {
            Some(parent) => {
                let (_, name) = parent.subtrees[parent.next - 1];
                parent.count.add(name, &f.count);
            }
            None => return Ok(f.count),
        }
        done.insert(f.id, f.count);
    }
    unreachable!("BUG: the root is popped last")
}

/// The empty folder a gitlink at `path` becomes: its parents made as
/// needed, each a real folder (the checkout may have made the folder
/// itself, which must then be empty).
fn empty_folder(staging: &Path, path: &BStr) -> Result<(), CloneError> {
    let rel = Path::new(std::ffi::OsStr::from_bytes(path));
    let mut at = staging.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    for (i, part) in parts.iter().enumerate() {
        at.push(part);
        match std::fs::DirBuilder::new().mode(0o755).create(&at) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let md = std::fs::symlink_metadata(&at)?;
        if !md.is_dir() || md.file_type().is_symlink() {
            return Err(CloneError::Collision);
        }
        if i + 1 == parts.len() && std::fs::read_dir(&at)?.next().is_some() {
            return Err(CloneError::Collision);
        }
    }
    Ok(())
}

// ---- stale staging folders ----------------------------------------------------------

/// Delete the staging folders killed runs left in `clone_dir`, for every
/// room: each entry named exactly `.making-coroh-<8 hex>-<16 hex>` that is
/// a real folder, when that room's lock can be taken without waiting
/// (never following a link). `held` is the room8 whose lock the caller
/// holds already: its folders are deleted without taking it again. Answers
/// how many were deleted.
pub(crate) fn sweep_dir(clone_dir: &Path, held: &str) -> Result<usize, CloneError> {
    let mut n = 0;
    for entry in std::fs::read_dir(clone_dir)?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(room8) = lock_room(name) {
            // A lock file a killed run left (between taking the lock and
            // making its staging folder): taken and let go, which removes
            // it. A link of that name is left; its open fails.
            if held != room8
                && let Ok(lock) = lock_in(clone_dir, name)
            {
                drop(lock);
            }
            continue;
        }
        let Some(room8) = staging_room(name) else {
            continue;
        };
        let path = entry.path();
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_dir() || md.file_type().is_symlink() {
            continue;
        }
        if held == room8 {
            if std::fs::remove_dir_all(&path).is_ok() {
                n += 1;
            }
            continue;
        }
        match lock_in(clone_dir, &lock_file(room8)) {
            Ok(lock) => {
                if std::fs::remove_dir_all(&path).is_ok() {
                    n += 1;
                }
                drop(lock);
            }
            Err(DirFault::Busy) => {}
            Err(e) => return Err(from_fault(e)),
        }
    }
    Ok(n)
}
