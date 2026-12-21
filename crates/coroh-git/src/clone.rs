//! A guest's own copy of the host's committed code, for a guest whose
//! session has no repository of its own to fetch into.
//!
//! The copy is a new repository in a folder coroh owns, derived only from
//! the data folder and a checked [`RoomId`]: `<data>/clone/coroh-<room8>`
//! ([`CloneLayout`]). No destination is ever taken from a caller or a peer.
//!
//! Rules (plan "the guest with no folder", sections 1.3 to 1.5):
//!
//! - From the data folder down, every existing folder is a real folder (not
//!   a symbolic link) whose canonical path is the derived one, and no folder
//!   from `<data>/clone` up to the file system root holds an entry named
//!   `.git`: the copy is made outside every repository ([`look`]).
//! - One run per room at a time: an exclusive lock on
//!   `<data>/clone/.coroh-<room8>.lock`, taken without waiting
//!   ([`CloneError::Busy`]). The copy is made in a staging folder
//!   `<data>/clone/.making-coroh-<room8>-<16 hex>` and moved into place
//!   with one rename that never replaces anything (`RENAME_NOREPLACE`).
//!   Dropping a [`Making`] (a failure, a cancel, the room ending) deletes
//!   the staging folder; a killed run's staging folder (and a lock file
//!   it left with no staging folder) is deleted by the next [`begin`] or
//!   [`sweep_stale`], for every room, under that room's lock. [`begin`]
//!   waits a moment for a lock another room's sweep holds.
//! - The repository is created with the repository's own configuration
//!   only (no user or system configuration, no `GIT_*` variable, no
//!   template), and its `.git` is coroh's: `config` is fixed text
//!   (`config_template`), there is no `hooks/` folder, `HEAD` names
//!   `refs/heads/coroh/<room8>`. So no filter driver, hook or setting of
//!   the guest's or of anyone else applies, and checkout starts no program.
//! - The files Claude Code loads by itself ([`is_engine_setting`]) stay in
//!   git and are not written to disk: their index entries are marked
//!   skip-worktree and `.git/info/sparse-checkout` holds fixed patterns
//!   ([`SPARSE_PATTERNS`]). A name that only imitates one of them (any
//!   difference beyond ASCII case) fails the copy ([`CloneError::OddNames`]).
//! - Symbolic links are written as small plain files holding their target
//!   (`core.symlinks=false`); gitlinks become empty folders.
//! - The files, withheld entries and folders are counted from the trees,
//!   each read once however often it is named, before the index is built
//!   (a small pack can name a huge tree), and sized before any file is
//!   written ([`CloneLimits`]); a collision of names the file system cannot
//!   tell apart fails the copy.
//! - Each file holds exactly its committed bytes: no `.gitattributes`
//!   conversion (`ident`, `eol`, `working-tree-encoding`, a filter)
//!   applies, so what is written is what was counted. The checkout is
//!   given the index without its `.gitattributes` entries (the only place
//!   it reads attributes from) and those files are written after it.
//! - The finished folder describes itself: `.git/coroh-clone` holds one
//!   JSON line ([`Marker`]). coroh never deletes, updates or re-enters a
//!   finished copy.
//!
//! [`is_engine_setting`]: crate::is_engine_setting

use std::io::{self, Read as _, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gix::bstr::BStr;
use gix::refs::transaction::PreviousValue;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};

use crate::ingest::Quarantined;
use crate::open::{Repo, Scope, open_checkout, options};
use crate::summary::{ENGINE_FILES, fold_name, is_engine_setting};
use crate::workspace::{DirFault, Lock, WsError, ensure_dir, lock_in, open_dir, real_dir_or_absent};
use crate::{ObjectId, RoomId, limits, refs};

/// The marker file in a finished copy's `.git`.
pub const MARKER: &str = "coroh-clone";
const MARKER_VERSION: u32 = 1;

/// `.git/info/sparse-checkout` of every copy, exactly. No host byte is in
/// it.
pub const SPARSE_PATTERNS: &str = "/*\n!.claude/\n!.mcp.json\n!CLAUDE.md\n!CLAUDE.local.md\n!AGENTS.md\n!.env*\n";

const STAGING_PREFIX: &str = ".making-coroh-";
const REFLOG_MESSAGE: &str = "coroh: clone";

/// The bounds a copy enforces on top of the ingest's. [`Default`] is
/// [`limits`]; tests lower them.
#[derive(Clone, Debug)]
pub struct CloneLimits {
    /// Most files (index entries not withheld) written, and most entries
    /// withheld.
    pub tree_files: usize,
    /// Most folders the checkout makes (each distinct folder path the tree
    /// names outside a `.claude` folder, gitlinks included).
    pub tree_folders: usize,
    /// Most bytes (the sum of those entries' object sizes) written.
    pub tree_bytes: u64,
    /// The checkout, wall clock.
    pub checkout_wall_clock: Duration,
    /// Free disk needed before starting; before the checkout, this plus
    /// twice the bytes to write.
    pub disk_floor: u64,
    /// How free disk is measured. Replaceable for tests.
    pub free_disk: fn(&Path) -> io::Result<u64>,
}

impl Default for CloneLimits {
    fn default() -> Self {
        CloneLimits {
            tree_files: limits::CLONE_TREE_FILES,
            tree_folders: limits::CLONE_TREE_FOLDERS,
            tree_bytes: limits::CLONE_TREE_BYTES,
            checkout_wall_clock: limits::CLONE_CHECKOUT_WALL_CLOCK,
            disk_floor: limits::DISK_FLOOR,
            free_disk: crate::ingest::free_disk,
        }
    }
}

/// Why a copy was not made. Each has a fixed code; none carries peer bytes.
#[derive(Debug, thiserror::Error)]
pub enum CloneError {
    /// The data folder is inside a git repository, or something on the way
    /// down to the copy is not a plain folder.
    #[error("coroh's data folder is inside a git repository or is not a plain folder")]
    Place,
    /// Another run holds this room's lock.
    #[error("another coroh is making this copy")]
    Busy,
    /// Something that is not a copy made for this room is at the derived
    /// path, or appeared there before the rename.
    #[error("something that is not a copy coroh made for this room is already where the copy would go")]
    Exists,
    /// Less free disk than the floor, or than the floor plus twice the
    /// bytes to write.
    #[error("there is not enough free disk space for the copy")]
    LowDisk,
    /// More files or bytes to write than [`CloneLimits`] allows.
    #[error("the host's files are more than coroh writes out")]
    TreeTooBig,
    /// A name that imitates a file Claude Code loads by itself.
    #[error("the host's code has files whose names imitate files Claude Code loads by itself")]
    OddNames,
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
            CloneError::Exists => "exists",
            CloneError::LowDisk => "low_disk",
            CloneError::TreeTooBig => "tree_too_big",
            CloneError::OddNames => "odd_names",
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

fn from_ws(e: WsError) -> CloneError {
    match e {
        WsError::Busy => CloneError::Busy,
        WsError::Symlink | WsError::BadDataDir | WsError::Escape => CloneError::Place,
        WsError::Io(e) => CloneError::Io(e),
        WsError::Git(e) => CloneError::Git(e),
        other => CloneError::Io(io::Error::other(other.code())),
    }
}

fn from_fault(f: DirFault) -> CloneError {
    match f {
        DirFault::Io(e) => CloneError::Io(e),
        DirFault::Symlink | DirFault::NotADir | DirFault::Escape => CloneError::Place,
    }
}

// ---- paths ------------------------------------------------------------------

/// Every path of one room's copy, derived from the data folder and the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneLayout {
    room: RoomId,
    /// The data folder: its parent resolved, its own last component not.
    pub data_dir: PathBuf,
    /// `<data>/clone`.
    pub clone_dir: PathBuf,
    /// The copy, `<data>/clone/coroh-<room8>`.
    pub path: PathBuf,
    /// `coroh-<room8>`.
    name: String,
}

/// The clone folder of a data folder: `<data>/clone`, the data folder's
/// parent resolved. `None` for a data folder that is not an absolute UTF-8
/// path with no `.` or `..` part, or whose parent does not resolve.
fn clone_dir_of(data_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    if !data_dir.is_absolute() || data_dir.to_str().is_none() {
        return None;
    }
    let dots = data_dir
        .as_os_str()
        .as_bytes()
        .split(|b| *b == b'/')
        .any(|p| p == b"." || p == b"..");
    if dots {
        return None;
    }
    let (parent, last) = (data_dir.parent()?, data_dir.file_name()?);
    let data = std::fs::canonicalize(parent).ok()?.join(last);
    data.to_str()?;
    let clone = data.join("clone");
    Some((data, clone))
}

impl CloneLayout {
    /// Derive the paths. Creates nothing and needs nothing to exist but the
    /// data folder's parent; [`CloneError::Place`] otherwise.
    pub fn derive(data_dir: &Path, room: &RoomId) -> Result<CloneLayout, CloneError> {
        let (data_dir, clone_dir) = clone_dir_of(data_dir).ok_or(CloneError::Place)?;
        let name = format!("coroh-{}", room.short());
        Ok(CloneLayout {
            path: clone_dir.join(&name),
            room: room.clone(),
            data_dir,
            clone_dir,
            name,
        })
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
    /// Files left out of the working tree.
    pub withheld: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkerFile {
    v: u32,
    room: String,
    tip: String,
    withheld: u64,
}

fn marker_line(m: &Marker) -> String {
    let body = MarkerFile {
        v: MARKER_VERSION,
        room: m.room.as_str().to_owned(),
        tip: m.tip.to_string(),
        withheld: m.withheld,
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
        withheld: f.withheld,
    })
}

// ---- where the copy goes ---------------------------------------------------------

/// What is at a room's derived path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Look {
    /// Nothing.
    Free,
    /// A copy made for this room.
    Made(Marker),
    /// Anything else: a file, a link, a folder (empty or not) without a
    /// readable marker, another room's copy.
    Foreign,
}

/// Check the place of `l` and say what is at its path. Creates nothing.
/// [`CloneError::Place`] when a folder from the data folder down is a
/// symbolic link or not a folder, or when a folder from `<data>/clone` up to
/// the root holds an entry named `.git`.
pub fn look(l: &CloneLayout) -> Result<Look, CloneError> {
    for dir in [&l.data_dir, &l.clone_dir] {
        real_dir_or_absent(dir).map_err(from_fault)?;
    }
    for dir in l.clone_dir.ancestors() {
        match std::fs::symlink_metadata(dir.join(".git")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // A `.git` of any kind, or one that can't be ruled out.
            _ => return Err(CloneError::Place),
        }
    }
    match std::fs::symlink_metadata(&l.path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Look::Free),
        Err(e) => Err(e.into()),
        Ok(md) if md.is_dir() && !md.file_type().is_symlink() => Ok(read_marker(&l.path)
            .filter(|m| m.room == l.room)
            .map_or(Look::Foreign, Look::Made)),
        Ok(_) => Ok(Look::Foreign),
    }
}

/// Open this room's finished copy at `l`, to read from (a guest offering
/// work made in it): `None` when no copy made for this room is there.
/// Opened with the copy's own configuration only ([`Scope::Isolated`]).
/// The place is checked as [`look`] checks it.
pub fn open_copy(l: &CloneLayout) -> Result<Option<(Repo, Marker)>, CloneError> {
    match look(l)? {
        Look::Made(m) => {
            let repo = open_checkout(&l.path, Scope::Isolated).map_err(|u| CloneError::Io(io::Error::other(u.code())))?;
            Ok(Some((repo, m)))
        }
        Look::Free | Look::Foreign => Ok(None),
    }
}

/// What [`begin`] found.
#[derive(Debug)]
pub enum Begun {
    /// Nothing was there: a copy is being made.
    Making(Box<Making>),
    /// A copy for this room is already there (made meanwhile, say).
    Existing(Marker),
    /// Something else is there; nothing was made.
    Foreign,
}

/// Start making the copy of `l`: make `<data>` and `<data>/clone` (0700) if
/// missing, take the room's lock, delete stale staging folders of every
/// room, check free disk, and create the staging repository.
pub fn begin(l: &CloneLayout, limits: &CloneLimits) -> Result<Begun, CloneError> {
    match look(l)? {
        Look::Free => {}
        Look::Made(m) => return Ok(Begun::Existing(m)),
        Look::Foreign => return Ok(Begun::Foreign),
    }
    ensure_dir(&l.data_dir).map_err(from_ws)?;
    ensure_dir(&l.clone_dir).map_err(from_ws)?;
    match look(l)? {
        Look::Free => {}
        Look::Made(m) => return Ok(Begun::Existing(m)),
        Look::Foreign => return Ok(Begun::Foreign),
    }
    let lock = lock_briefly(&l.clone_dir, &l.lock_file())?;
    sweep_dir(&l.clone_dir, Some(l.room.short()))?;
    match look(l)? {
        Look::Free => {}
        Look::Made(m) => return Ok(Begun::Existing(m)),
        Look::Foreign => return Ok(Begun::Foreign),
    }
    // Unmeasurable counts as full.
    if (limits.free_disk)(&l.clone_dir).unwrap_or(0) < limits.disk_floor {
        return Err(CloneError::LowDisk);
    }
    let (staging_name, staging) = make_staging(l)?;
    let mut making = Making {
        layout: l.clone(),
        limits: limits.clone(),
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
            Err(WsError::Busy) => std::thread::sleep(Duration::from_millis(20)),
            r => return r.map_err(from_ws),
        }
    }
    lock_in(clone_dir, file).map_err(from_ws)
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
    s.push_str("\tsparseCheckout = true\n\tsparseCheckoutCone = false\n");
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
    let head = refs::guest_branch(room, 1);
    std::fs::write(dot_git.join("HEAD"), format!("ref: {}\n", head.as_bstr()))?;
    open_checkout(staging, Scope::Isolated).map_err(|u| io::Error::other(u.code()).into())
}

// ---- making it ------------------------------------------------------------------

/// A copy being made: the room's lock and the staging repository. Dropped
/// before [`Making::finish`] succeeds, it deletes the staging folder.
pub struct Making {
    layout: CloneLayout,
    limits: CloneLimits,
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
    /// Files left out of the working tree.
    pub withheld: u64,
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

/// Whether every part of `path` that makes it an engine setting is the
/// plain name in some ASCII case (`.claude`, `CLAUDE.md`, a last part
/// starting `.env`). Anything else (dots or spaces at the end, ignored code
/// points, non-ASCII case folds) is a disguise the fixed sparse patterns
/// could not keep out of a later `git checkout`.
fn plain_engine_name(path: &BStr) -> bool {
    let parts: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
    let last = parts.len().saturating_sub(1);
    for (i, raw) in parts.iter().enumerate() {
        let folded = fold_name(raw);
        if folded == ".claude" && !raw.eq_ignore_ascii_case(b".claude") {
            return false;
        }
        if i != last {
            continue;
        }
        if ENGINE_FILES.contains(&folded.as_str()) && !ENGINE_FILES.iter().any(|n| raw.eq_ignore_ascii_case(n.as_bytes()))
        {
            return false;
        }
        if folded.starts_with(".env") && !(raw.len() >= 4 && raw[..4].eq_ignore_ascii_case(b".env")) {
            return false;
        }
    }
    true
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

    /// Finish the copy from a checked pack: the refs, the index with the
    /// engine settings withheld, the checkout, the marker, and the one
    /// rename into place. Any failure (and `interrupt`, checked before the
    /// checkout, during it and before the rename) deletes the staging
    /// folder and leaves nothing at the derived path.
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
        local.reference(refs::guest_branch(&room, 1), tip, PreviousValue::MustNotExist, REFLOG_MESSAGE)?;
        let tree = local.find_commit(tip).map_err(git)?.tree_id().map_err(git)?.detach();
        // Counted from the trees, each read once, before the index (which
        // holds every path) is built: a small pack can name a huge tree.
        count_tree(&local, tree, &self.limits, interrupt)?;
        let mut index = local.index_from_tree(&tree)?;

        // What is withheld, and the size of the rest, before any file is
        // written.
        let mut withheld = 0u64;
        let mut files = 0usize;
        let mut bytes = 0u64;
        let mut gitlinks = Vec::new();
        let mode_commit = gix::index::entry::Mode::COMMIT;
        let skip = gix::index::entry::Flags::SKIP_WORKTREE | gix::index::entry::Flags::EXTENDED;
        for (entry, path) in index.entries_mut_with_paths() {
            if is_engine_setting(path) {
                if !plain_engine_name(path) {
                    return Err(CloneError::OddNames);
                }
                entry.flags.insert(skip);
                withheld += 1;
                continue;
            }
            files += 1;
            if entry.mode == mode_commit {
                gitlinks.push(path.to_owned());
                continue;
            }
            let size = local.find_header(entry.id).map_err(git)?.size();
            bytes = bytes.saturating_add(size);
        }
        if files > self.limits.tree_files || bytes > self.limits.tree_bytes {
            return Err(CloneError::TreeTooBig);
        }
        let free = (self.limits.free_disk)(&self.layout.clone_dir).unwrap_or(0);
        if free < self.limits.disk_floor.saturating_add(bytes.saturating_mul(2)) {
            return Err(CloneError::LowDisk);
        }
        if interrupt.load(Ordering::Relaxed) {
            return Err(CloneError::Cancelled);
        }
        let dot_git = self.staging.join(".git");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc_nofollow())
            .open(dot_git.join("info").join("sparse-checkout"))?
            .write_all(SPARSE_PATTERNS.as_bytes())?;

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
        let wall = self.limits.checkout_wall_clock;
        let deadline = Instant::now()
            .checked_add(wall)
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(365 * 24 * 3600));
        let stop = AtomicBool::new(false);
        let done = AtomicBool::new(false);
        let staging = self.staging.clone();
        let outcome = std::thread::scope(|s| {
            let watchdog = s.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if interrupt.load(Ordering::Relaxed) || Instant::now() >= deadline {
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
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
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
            let stat = if flags.contains(gix::index::entry::Flags::SKIP_WORKTREE) {
                gix::index::entry::Stat::default()
            } else {
                let blob = local.find_blob(id).map_err(git)?;
                let written = write_new_file(&self.staging, path.as_ref(), &blob.data)?;
                let md = gix::index::fs::Metadata::from_path_no_follow(&written)?;
                gix::index::entry::Stat::from_fs(&md).map_err(io::Error::other)?
            };
            checkout_index.dangerously_push_entry(stat, id, flags, mode, path.as_ref());
        }
        checkout_index.sort_entries();
        drop(index);
        for g in &gitlinks {
            empty_folder(&self.staging, g.as_ref())?;
        }
        checkout_index.write(Default::default()).map_err(git)?;

        let marker = Marker {
            room: room.clone(),
            tip,
            withheld,
        };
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
            withheld,
        })
    }

    /// One rename of the staging folder to the derived name, both relative
    /// to `<data>/clone` opened without following a link, never replacing
    /// anything there. Where the file system refuses the no-replace flag,
    /// the name is checked to be absent (under the room's lock) and a plain
    /// rename is used.
    fn rename_into_place(&self) -> Result<(), CloneError> {
        use rustix::io::Errno;
        let dir = open_dir(&self.layout.clone_dir).map_err(from_ws)?;
        let (from, to) = (self.staging_name.as_str(), self.layout.name.as_str());
        match rustix::fs::renameat_with(&dir, from, &dir, to, RenameFlags::NOREPLACE) {
            Ok(()) => Ok(()),
            Err(Errno::EXIST | Errno::NOTEMPTY) => Err(CloneError::Exists),
            Err(e) if [Errno::INVAL, Errno::NOTSUP, Errno::NOSYS].contains(&e) => {
                match rustix::fs::statat(&dir, to, AtFlags::SYMLINK_NOFOLLOW) {
                    Err(Errno::NOENT) => {}
                    Ok(_) => return Err(CloneError::Exists),
                    Err(e) => return Err(io::Error::from(e).into()),
                }
                rustix::fs::renameat(&dir, from, &dir, to).map_err(|e| io::Error::from(e).into())
            }
            Err(e) => Err(io::Error::from(e).into()),
        }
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
#[derive(Clone, Copy, Debug, Default)]
struct Count {
    /// Files written (gitlinks included).
    files: u64,
    /// Files withheld.
    withheld: u64,
    /// Folders made: an upper bound, as a folder holding only withheld
    /// files is counted though not made.
    folders: u64,
}

impl Count {
    fn add(&mut self, o: &Count) {
        self.files = self.files.saturating_add(o.files);
        self.withheld = self.withheld.saturating_add(o.withheld);
        self.folders = self.folders.saturating_add(o.folders);
    }

    fn over(&self, l: &CloneLimits) -> bool {
        self.files > l.tree_files as u64 || self.withheld > l.tree_files as u64 || self.folders > l.tree_folders as u64
    }
}

/// Count what the tree `root` expands to, without building it: each tree
/// is read once per side of a `.claude` folder however many times it is
/// named, and its count reused. [`CloneError::TreeTooBig`] as soon as a
/// part of it is over `limits` (a tree's count is never more than its
/// parent's); the interrupt is checked at each tree. The ingest walk has
/// bounded the trees' number, size and depth.
fn count_tree(repo: &gix::Repository, root: ObjectId, l: &CloneLimits, interrupt: &AtomicBool) -> Result<(), CloneError> {
    struct Frame {
        key: (ObjectId, bool),
        subtrees: Vec<(ObjectId, bool)>,
        next: usize,
        count: Count,
    }
    let open = |id: ObjectId, inside: bool| -> Result<Frame, CloneError> {
        if interrupt.load(Ordering::Relaxed) {
            return Err(CloneError::Cancelled);
        }
        let obj = repo.find_object(id).map_err(git)?;
        if obj.kind != gix::object::Kind::Tree {
            return Err(io::Error::other("a tree is not a tree").into());
        }
        let mut f = Frame {
            key: (id, inside),
            subtrees: Vec::new(),
            next: 0,
            count: Count::default(),
        };
        for entry in gix::objs::TreeRefIter::from_bytes(&obj.data, repo.object_hash()) {
            let entry = entry.map_err(git)?;
            let name = fold_name(entry.filename);
            let claude = inside || name == ".claude";
            if entry.mode.is_tree() {
                if !claude {
                    f.count.folders += 1;
                }
                f.subtrees.push((entry.oid.to_owned(), claude));
            } else if claude || ENGINE_FILES.contains(&name.as_str()) || name.starts_with(".env") {
                f.count.withheld += 1;
            } else {
                f.count.files += 1;
                if entry.mode.is_commit() {
                    f.count.folders += 1;
                }
            }
        }
        if f.count.over(l) {
            return Err(CloneError::TreeTooBig);
        }
        Ok(f)
    };
    let mut done: std::collections::HashMap<(ObjectId, bool), Count> = std::collections::HashMap::new();
    let mut stack = vec![open(root, false)?];
    while let Some(top) = stack.last_mut() {
        if let Some(&key) = top.subtrees.get(top.next) {
            top.next += 1;
            if let Some(c) = done.get(&key) {
                top.count.add(c);
                if top.count.over(l) {
                    return Err(CloneError::TreeTooBig);
                }
                continue;
            }
            let frame = open(key.0, key.1)?;
            stack.push(frame);
            continue;
        }
        let f = stack.pop().expect("BUG: the frame just looked at");
        if let Some(parent) = stack.last_mut() {
            parent.count.add(&f.count);
            if parent.count.over(l) {
                return Err(CloneError::TreeTooBig);
            }
        }
        done.insert(f.key, f.count);
    }
    Ok(())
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

/// Delete the staging folders killed runs left in `<data>/clone`, for every
/// room: each entry named exactly `.making-coroh-<8 hex>-<16 hex>` that is
/// a real folder, when that room's lock can be taken without waiting
/// (never following a link). Answers how many were deleted.
pub fn sweep_stale(data_dir: &Path) -> Result<usize, CloneError> {
    let (data, clone_dir) = clone_dir_of(data_dir).ok_or(CloneError::Place)?;
    real_dir_or_absent(&data).map_err(from_fault)?;
    if !real_dir_or_absent(&clone_dir).map_err(from_fault)? {
        return Ok(0);
    }
    sweep_dir(&clone_dir, None)
}

/// [`sweep_stale`] in `clone_dir`; `held` is a room8 whose lock the caller
/// holds already (its folders are deleted without taking it again).
fn sweep_dir(clone_dir: &Path, held: Option<&str>) -> Result<usize, CloneError> {
    let mut n = 0;
    for entry in std::fs::read_dir(clone_dir)?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(room8) = lock_room(name) {
            // A lock file a killed run left (between taking the lock and
            // making its staging folder): taken and let go, which removes
            // it. A link of that name is left; its open fails.
            if held != Some(room8)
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
        if held == Some(room8) {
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
            Err(WsError::Busy) => {}
            Err(e) => return Err(from_ws(e)),
        }
    }
    Ok(n)
}
