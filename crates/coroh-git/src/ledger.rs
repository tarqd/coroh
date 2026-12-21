//! Writing and removing the room's snapshot refs, the ledger that records
//! them, and the sweep that removes those of daemons that died.
//!
//! Before a daemon first writes a `wip` (host) or `host-wip` (guest) ref, it
//! writes `<git common dir>/coroh/rooms/<room>.<role>`: its role, the path
//! of its lock file and the time. A clean room end deletes the ref and the
//! entry. The sweep deletes, for each entry whose lock is not held, exactly
//! that one ref and the entry: never by pattern, never a room with no entry.
//! The ledger lives in the repository because the runtime directory holding
//! the lock files may be cleared at reboot.
//!
//! The entry is keyed by role as well as room: the host and a guest of one
//! room may work in one repository (two worktrees of it, say), and each
//! must neither overwrite nor remove the other's entry.

use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gix::refs::transaction::{Change, PreviousValue, RefEdit, RefLog};
use gix::refs::{FullName, Target};

use crate::open::Repo;
use crate::{ObjectId, Result, RoomId, refs};

/// Which side of a room a daemon was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Owns `refs/coroh/<room>/wip`.
    Host,
    /// Owns `refs/coroh/<room>/host-wip`.
    Guest,
}

impl Role {
    fn word(self) -> &'static str {
        match self {
            Role::Host => "host",
            Role::Guest => "guest",
        }
    }

    fn from_word(w: &[u8]) -> Option<Role> {
        match w {
            b"host" => Some(Role::Host),
            b"guest" => Some(Role::Guest),
            _ => None,
        }
    }

    /// The one ref an entry of this role may lead the sweep to delete.
    fn owned_ref(self, room: &RoomId) -> FullName {
        match self {
            Role::Host => refs::wip(room),
            Role::Guest => refs::host_wip(room),
        }
    }
}

/// What a sweep removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sweep {
    /// Refs deleted, one per dead daemon's ledger entry.
    pub refs: Vec<FullName>,
    /// Ledger entries removed.
    pub rooms: Vec<RoomId>,
    /// Quarantine folders removed (older than [`INCOMING_MAX_AGE`]).
    pub incoming: usize,
}

/// Quarantine folders older than this are an interrupted ingest's.
pub const INCOMING_MAX_AGE: Duration = Duration::from_secs(60 * 60);

const LEDGER_MAX_BYTES: u64 = 16 * 1024;

struct Entry {
    role: Role,
    lock: PathBuf,
}

impl Repo {
    fn coroh_dir(&self) -> PathBuf {
        self.common_dir().join("coroh")
    }

    fn rooms_dir(&self) -> PathBuf {
        self.coroh_dir().join("rooms")
    }

    /// The ledger entry of `role` in `room`.
    pub(crate) fn ledger_entry(&self, room: &RoomId, role: Role) -> PathBuf {
        self.rooms_dir().join(entry_name(room, role))
    }

    /// Where ingests are quarantined (one random folder each).
    pub fn incoming_dir(&self) -> PathBuf {
        self.coroh_dir().join("incoming")
    }

    /// Record that this daemon (`role`, holding the lock file `lock` for its
    /// whole life) is about to write the room's snapshot ref. Written whole
    /// (temp file and rename), so a reader never sees half an entry.
    pub fn record_room(&self, room: &RoomId, role: Role, lock: &Path) -> Result<()> {
        let dir = self.rooms_dir();
        std::fs::create_dir_all(&dir)?;
        let since_epoch = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let now = since_epoch.as_secs();
        let mut body = Vec::new();
        body.extend_from_slice(b"role=");
        body.extend_from_slice(role.word().as_bytes());
        body.extend_from_slice(b"\nlock=");
        body.extend_from_slice(lock.as_os_str().as_bytes());
        body.extend_from_slice(format!("\ntime={now}\n").as_bytes());

        // Unique per writer and per call; not a room name, so the sweep
        // never reads one.
        let tmp = dir.join(format!(
            ".{room}.{}.{}.tmp",
            std::process::id(),
            since_epoch.as_nanos()
        ));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let written = f.write_all(&body).and_then(|()| f.sync_all());
        drop(f);
        if let Err(e) =
            written.and_then(|()| std::fs::rename(&tmp, dir.join(entry_name(room, role))))
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// Point `refs/coroh/<room>/wip` at `commit` (a snapshot), recording the
    /// room in the ledger first. The update is compare-and-set against the
    /// value read just before.
    pub fn set_wip(&self, room: &RoomId, lock: &Path, commit: ObjectId) -> Result<()> {
        self.record_room(room, Role::Host, lock)?;
        let expected = match self.wip(room)? {
            Some(prev) if prev == commit => return Ok(()),
            Some(prev) => PreviousValue::ExistingMustMatch(Target::Object(prev)),
            None => PreviousValue::MustNotExist,
        };
        let repo = self.local();
        repo.reference(refs::wip(room), commit, expected, "coroh: snapshot")?;
        Ok(())
    }

    /// Delete `refs/coroh/<room>/wip`, then the room's host ledger entry.
    /// The entry stays if the ref could not be deleted, for a later sweep.
    pub fn delete_wip(&self, room: &RoomId) -> Result<()> {
        delete_ref(&self.local(), refs::wip(room))?;
        remove_entry(&self.ledger_entry(room, Role::Host))?;
        Ok(())
    }

    /// Guest: delete `refs/coroh/<room>/host-wip`, then the room's guest
    /// ledger entry (the entry stays if the ref could not be deleted).
    pub fn delete_host_wip(&self, room: &RoomId) -> Result<()> {
        delete_ref(&self.local(), refs::host_wip(room))?;
        remove_entry(&self.ledger_entry(room, Role::Guest))?;
        Ok(())
    }

    /// The commit a ref of ours names, if the ref exists.
    pub(crate) fn read_ref(&self, name: FullName) -> Result<Option<ObjectId>> {
        let repo = self.local();
        let Some(mut r) = repo.try_find_reference(name.as_ref())? else {
            return Ok(None);
        };
        Ok(Some(r.peel_to_id()?.detach()))
    }

    /// Remove what dead daemons left: for each ledger entry whose lock file
    /// is missing or not held, its one ref and the entry; and quarantine
    /// folders older than [`INCOMING_MAX_AGE`].
    pub fn sweep(&self) -> Result<Sweep> {
        let mut out = Sweep::default();
        let rooms = self.rooms_dir();
        let listing = match std::fs::read_dir(&rooms) {
            Ok(l) => Some(l),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let repo = self.local();
        for dirent in listing.into_iter().flatten().flatten() {
            let Some((room, role)) = parse_entry_name(&dirent.file_name()) else {
                continue;
            };
            // The role inside must be the one the name says.
            let Some(entry) = read_entry(&dirent.path()).filter(|e| e.role == role) else {
                continue;
            };
            if lock_held(&entry.lock) {
                continue;
            }
            let name = role.owned_ref(&room);
            if delete_ref(&repo, name.clone())? {
                out.refs.push(name);
            }
            remove_entry(&dirent.path())?;
            out.rooms.push(room);
        }
        out.incoming = sweep_incoming(&self.incoming_dir())?;
        Ok(out)
    }
}

/// [`Repo::sweep`] for the repository whose working copy is `repo_root`,
/// opened with no history checks: a repository [`open`](crate::open)
/// refuses for a level reason (it became shallow or partial, say) is
/// still swept, since the sweep only deletes refs coroh recorded. Opened
/// exactly as `open` opens it otherwise (no upward search, no `GIT_*`
/// variables).
pub fn sweep_root(repo_root: &Path) -> Result<Sweep> {
    let repo = crate::open::open_checkout(repo_root, crate::open::Scope::User)
        .map_err(crate::Error::Unavailable)?;
    repo.sweep()
}

/// Delete `name` if it exists; `true` if it did.
pub(crate) fn delete_ref(repo: &gix::Repository, name: FullName) -> Result<bool> {
    if repo.try_find_reference(name.as_ref())?.is_none() {
        return Ok(false);
    }
    repo.edit_reference(RefEdit {
        change: Change::Delete {
            expected: PreviousValue::MustExist,
            log: RefLog::AndReference,
        },
        name,
        deref: false,
    })?;
    Ok(true)
}

/// `<room>.<role>`.
fn entry_name(room: &RoomId, role: Role) -> String {
    format!("{room}.{}", role.word())
}

/// The room and role an entry's file name says, or `None` (left alone).
fn parse_entry_name(name: &OsStr) -> Option<(RoomId, Role)> {
    let name = name.to_str()?;
    let (room, role) = name.rsplit_once('.')?;
    Some((RoomId::parse(room)?, Role::from_word(role.as_bytes())?))
}

fn remove_entry(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A well-formed entry, or `None` (left alone) for anything else.
fn read_entry(path: &Path) -> Option<Entry> {
    use std::io::Read;
    let md = std::fs::symlink_metadata(path).ok()?;
    if !md.is_file() || md.len() > LEDGER_MAX_BYTES {
        return None;
    }
    let mut body = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(LEDGER_MAX_BYTES)
        .read_to_end(&mut body)
        .ok()?;
    let (mut role, mut lock) = (None, None);
    for line in body.split(|b| *b == b'\n') {
        if let Some(v) = line.strip_prefix(b"role=") {
            role = Some(Role::from_word(v)?);
        } else if let Some(v) = line.strip_prefix(b"lock=") {
            let p = PathBuf::from(OsStr::from_bytes(v));
            if !p.is_absolute() {
                return None;
            }
            lock = Some(p);
        }
    }
    Some(Entry {
        role: role?,
        lock: lock?,
    })
}

/// Whether a live process holds `lock` (the daemon's `<sid>.lock`, flocked
/// for its whole life). Missing means dead. Anything we can't check (not a
/// regular file, unreadable) counts as live, so nothing is deleted.
fn lock_held(lock: &Path) -> bool {
    let f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(lock)
    {
        Ok(f) => f,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    match f.metadata() {
        Ok(md) if md.is_file() => {}
        _ => return true,
    }
    match f.try_lock() {
        // Ours now, so no one else's: dropping `f` releases it.
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(_)) => true,
    }
}

fn sweep_incoming(dir: &Path) -> Result<usize> {
    let listing = match std::fs::read_dir(dir) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for dirent in listing.flatten() {
        let path = dirent.path();
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let old = md
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > INCOMING_MAX_AGE);
        if !old {
            continue;
        }
        // A link is removed itself, never followed.
        let gone = if md.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if gone.is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}
