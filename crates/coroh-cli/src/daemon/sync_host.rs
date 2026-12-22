//! The host's repository behind the SYNC stream (protocol v9, plan C5a):
//! opened once at share, read to answer `Info`, `Status` and `Diff`.
//!
//! - **Opened exactly once, exactly there.** `POST /v1/share` names
//!   `repo_root` (and maybe `work_tree`); [`open`] opens that folder with
//!   `coroh_git::open`: no upward search, no `GIT_*` variables, `work_tree`
//!   honoured only when it is one of that repository's own linked
//!   worktrees. A folder that is not itself the top of a repository, or
//!   none, is [`Code::Unavailable`] with a fixed reason; the share still
//!   succeeds. No later route takes a folder.
//! - **The stale sweep** (`coroh_git::sweep_root`) runs once at share,
//!   before the checks that may refuse the repository (a repository that
//!   became shallow or partial still has a dead daemon's snapshot ref
//!   removed); a failure is logged and changes nothing else.
//! - **Configuration changes** after open are noticed by the stamps of the
//!   configuration files (`coroh_git::Repo::config_changed`); the repository
//!   is then opened again the same way before it answers anything (and may
//!   become unavailable, if the change makes it so; it is tried again every
//!   [`RETRY_OPEN`] after that, so undoing the change brings it back). Files
//!   reached through `include.path` are not watched: a change there needs a
//!   new share. The last repository that opened is kept for room end, so
//!   the room's snapshot ref is deleted even while the repository is
//!   unavailable.
//! - **No peer path is opened.** `Diff.path` is only compared, byte for
//!   byte, with the host's own list of changed paths (`coroh_git::Repo::diff`);
//!   `Status` takes nothing and `Info` only commit ids. Nothing here writes to the
//!   repository: status, diff and info are reads (coroh-git's tests pin
//!   it, and `tests/daemon.rs` checks it end to end).
//! - **Blocking work** runs in `spawn_blocking` with an interrupt flag that
//!   is set when the answer is no longer wanted (the grant was narrowed, the
//!   room ended), so revoke never waits on it.
//! - `Status` answers are cached for 2 s per (HEAD, index stamp), and
//!   `Diff` answers per (HEAD, index stamp, path), so a guest asking again
//!   and again doesn't pin a core. One not in the cache needs one of the
//!   room's [`READS`] permits for as long as it is made (a status walk, and
//!   for a diff the files it reads), else it is answered `Refused(busy)`:
//!   guests together can't make the host walk the tree, or hold files in
//!   memory, more than [`READS`] times at once. A diff's text follows its
//!   header as a body, up to `sync::DIFF_TEXT_HARD`; the cache holds at most
//!   [`DIFF_CACHE_BYTES`] of it.
//! - **Who is answered** ([`Relation`]): the room's grant says what is
//!   shared, this says with whom. A guest that named a commit with history
//!   in common with HEAD (`Info { ids }`, `coroh_git::Repo::related`; one
//!   merely in the object store, another remote's say, does not count) is
//!   in the same repository for the room's life; while the person's box
//!   "allow full clones" is ticked ([`CodeHost::set_clones`],
//!   `POST /v1/sync/clones`) every other guest is answered too; anyone else
//!   gets `Refused(not_same)` to everything, and learns no id. The proof is
//!   knowledge of one commit id and no more than that: DESIGN.md section 10
//!   says what it is worth. A guest refused a `Fetch` has asked for a clone:
//!   the person is told once. Unticking cuts every answer to an outside
//!   guest still being made or sent ([`SyncServer::taken_back`]), and a
//!   guest that was told a commit id while it was ticked (by an `Info`
//!   answer or a pack) is never `same` in this room by naming commits: the
//!   box, not what it learned through it, decides what that guest gets.
//! - Reads put an activity notice on the feed (not an exposure): "a guest
//!   read your uncommitted changes", at most once a minute per guest
//!   identity.
//!
//! **`Fetch`** (plan C5b): a pack of HEAD and its history less what the
//! guest's `haves` reach (only ids that name a commit here count; unknown
//! ids, blobs and trees are ignored), plus, when the guest asked for
//! `uncommitted` and the grant has both levels, a snapshot commit of the
//! working tree whose only parent is HEAD (`wip`; none when the tree equals
//! HEAD's, or the level is refused here now).
//! - The snapshot is written, and `refs/coroh/<room>/wip` pointed at it
//!   (the ledger entry first, coroh-git's `set_wip`), under one mutex per
//!   repository: two guests fetching at once would otherwise race the
//!   ref's compare-and-set. It takes in new files up to the host's own size
//!   warning ([`super::limit`]) and one file up to 64 MiB; the header lists
//!   what it left out, with sizes (also when that left nothing to
//!   snapshot). The grant is read again, and the interrupt flag
//!   looked at, just before the ref is set. Room end deletes the ref and
//!   the ledger entry under the same mutex, and no ref is set after it.
//! - At most [`PACK_BUILDS`] builds run at once in a room; another `Fetch`
//!   meanwhile is answered `Refused(busy)`. The permit is held until the
//!   build thread has returned and its body was sent whole or cut, so the
//!   memory a build holds is bounded by the permits even when a guest
//!   takes the last bytes slowly. How big a pack may be is its receiver's
//!   to say: nothing here bounds it.
//! - The build runs in `spawn_blocking`, writing through the room's
//!   [`Body`] bridge, with an interrupt flag set when the answer is dropped
//!   (revoke, kick, stop, lease, a stalled guest): the snapshot, the count
//!   and the write all stop, and a blocked write fails at once.
//! - A served `Fetch` puts up an activity notice with the commit count: "a
//!   guest copied 3 commits" (and "and your uncommitted changes" with a
//!   snapshot). The snapshot commit is not counted.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use coroh_git::{NewFiles, Refusal, Repo, RoomId, Unavailable};
use coroh_proto::sync::{
    self, ChangeState, LeftOut, LeftOutReason, StatusEntry, SyncRefusal, STATUS_BYTES_MAX, STATUS_ENTRIES_MAX,
};
use coroh_proto::text::clean_line;
use coroh_proto::{CodeGrant, EndpointId, IdentityId, Member, Oid, Role, SyncReq, SyncResp};
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use super::feed::{Feed, event};
use super::limit::SizeWarning;
use crate::host::{Answer, Body, BodyWriter, SyncAnswer, SyncServer, TakenBack};

/// Pack builds that may run at once in one room.
pub(crate) const PACK_BUILDS: usize = 2;
/// `Status` and `Diff` answers that may be made at once in one room (not
/// counting those answered from the cache).
pub(crate) const READS: usize = 2;
/// `Diff` answers kept in the cache.
const DIFF_CACHE: usize = 8;
/// Most bytes of diff text the cache holds.
const DIFF_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// The feed notice a read puts up (activity, not exposure).
pub(crate) const READ_NOTICE: &str = "a guest read your uncommitted changes";
/// The feed notice a guest's first refused `Fetch` puts up.
pub(crate) const ASK_NOTICE: &str = "a guest asked for a full clone of this repository";
/// At most one [`READ_NOTICE`] per guest identity in this long.
const READ_NOTICE_EVERY: Duration = Duration::from_secs(60);
/// How long a `Status` answer is reused for the same HEAD and index.
const STATUS_CACHE: Duration = Duration::from_secs(2);
/// While the repository is unavailable after a reopen, how often opening
/// it is tried again.
const RETRY_OPEN: Duration = Duration::from_secs(5);

/// Whether code sharing can work in this room at all.
#[derive(Clone)]
pub(crate) enum Code {
    Available(Arc<CodeHost>),
    /// Every level is refused, for this fixed reason.
    Unavailable(Unavailable),
}

impl Code {
    pub fn host(&self) -> Option<&Arc<CodeHost>> {
        match self {
            Code::Available(h) => Some(h),
            Code::Unavailable(_) => None,
        }
    }
}

/// HEAD and its branch (`None`: no commit yet, or detached).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Head {
    pub head: Option<Oid>,
    pub branch: Option<String>,
}

/// What one guest is to this repository, as the host decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relation {
    /// It named a commit with history in common with this repository's HEAD.
    Same,
    /// Not that, while full clones are allowed (the person's box).
    Copy,
    /// Neither: nothing is answered.
    Other,
}

impl Relation {
    pub fn code(self) -> &'static str {
        match self {
            Relation::Same => "same",
            Relation::Copy => "copy",
            Relation::Other => "other",
        }
    }
}

/// The room's guests as this repository knows them, by identity.
#[derive(Default)]
struct People {
    /// Named a commit related to HEAD.
    same: HashSet<IdentityId>,
    /// The person's box: every guest may take a full clone.
    clones: bool,
    /// Refused a `Fetch` since the box was last unticked.
    asked: HashSet<IdentityId>,
    /// Told a commit id while the box, not a proof of theirs, let them in:
    /// ids don't count for them.
    told: HashSet<IdentityId>,
    /// Sent a whole pack that way.
    cloned: HashSet<IdentityId>,
}

impl People {
    fn relation(&self, who: &IdentityId) -> Relation {
        if self.same.contains(who) {
            Relation::Same
        } else if self.clones {
            Relation::Copy
        } else {
            Relation::Other
        }
    }
}

/// Called (with no lock held) when what a guest is to the repository, or
/// whether one asked for a clone or took one, or the box, has changed.
type OnChange = Box<dyn Fn(&CodeHost) + Send + Sync>;

/// What a host's answers are made with.
#[derive(Clone, Debug)]
pub(crate) struct CodeConfig {
    /// Test only (`COROH_SYNC_DELAY_MS`): a pause before each answer.
    pub delay: Duration,
    /// The default warning for a snapshot's new files (tests may lower one
    /// file's).
    pub new_files: NewFiles,
    /// Most bytes of one diff's text (tests may lower it).
    pub diff_bytes: usize,
}

impl Default for CodeConfig {
    fn default() -> Self {
        CodeConfig { delay: Duration::ZERO, new_files: NewFiles::default(), diff_bytes: sync::DIFF_TEXT_HARD }
    }
}

/// Open the folder the share named (blocking). Never fails the share.
/// `lock` is the daemon's lock file, held for its whole life: the ledger
/// entry written before a snapshot ref names it. `limit` is the daemon's
/// size warning.
pub(crate) fn open(
    repo_root: Option<&str>,
    work_tree: Option<&str>,
    feed: Arc<Feed>,
    lock: PathBuf,
    cfg: CodeConfig,
    limit: Arc<SizeWarning>,
) -> Code {
    let Some(root) = repo_root.map(Path::new).filter(|p| p.is_absolute()) else {
        return Code::Unavailable(Unavailable::NoRepo);
    };
    let work_tree = work_tree.map(Path::new).filter(|p| p.is_absolute());
    // First, and whatever `open` decides: the sweep needs no level.
    match coroh_git::sweep_root(root) {
        Ok(s) if !s.refs.is_empty() || s.incoming > 0 => {
            tracing::info!(refs = s.refs.len(), incoming = s.incoming, "swept what dead daemons left");
        }
        Ok(_) | Err(coroh_git::Error::Unavailable(_)) => {}
        Err(e) => tracing::warn!("sweeping stale coroh refs: {e}"),
    }
    let repo = match coroh_git::open(root, work_tree) {
        Ok(r) => r,
        Err(u) => return Code::Unavailable(u),
    };
    let reason = repo.uncommitted_refusal().ok().flatten();
    Code::Available(Arc::new(CodeHost {
        root: repo.work_tree().to_path_buf(),
        repo: Mutex::new(Slot { last: Arc::new(repo), now: Ok(()), tried: Instant::now() }),
        feed,
        people: Mutex::default(),
        stops: watch::Sender::default(),
        on_change: OnceLock::new(),
        read_notices: Mutex::new(HashMap::new()),
        status_cache: Mutex::new(None),
        diff_cache: Mutex::new(Vec::new()),
        reads: tokio::sync::Semaphore::new(READS),
        uncommitted_reason: Mutex::new(reason),
        cfg,
        limit,
        lock,
        room: OnceLock::new(),
        snapshots: Mutex::new(Snapshots::default()),
        builds: Arc::new(tokio::sync::Semaphore::new(PACK_BUILDS)),
    }))
}

/// The repository a share named, and what serving it needs.
pub(crate) struct CodeHost {
    /// The working copy in use (canonical; display only).
    root: PathBuf,
    /// Reopened when its configuration changes; unavailable if that fails.
    repo: Mutex<Slot>,
    feed: Arc<Feed>,
    people: Mutex<People>,
    /// How many times the box was unticked, for [`SyncServer::taken_back`].
    stops: watch::Sender<u64>,
    on_change: OnceLock<OnChange>,
    read_notices: Mutex<HashMap<IdentityId, Instant>>,
    status_cache: Mutex<Option<CachedStatus>>,
    /// The newest last.
    diff_cache: Mutex<Vec<CachedDiff>>,
    /// [`READS`] permits.
    reads: tokio::sync::Semaphore,
    /// Why the uncommitted level is refused, as last found.
    uncommitted_reason: Mutex<Option<Refusal>>,
    cfg: CodeConfig,
    /// This person's size warning (a snapshot's new files).
    limit: Arc<SizeWarning>,
    /// The daemon's lock file (named in the ledger).
    lock: PathBuf,
    /// The room, once it is open (its snapshot ref's name).
    room: OnceLock<RoomId>,
    /// Held from a snapshot to its ref being set, and to delete the ref at
    /// room end.
    snapshots: Mutex<Snapshots>,
    /// [`PACK_BUILDS`] permits.
    builds: Arc<tokio::sync::Semaphore>,
}

/// The repository as last opened, and whether it can be served now.
struct Slot {
    /// The last open that succeeded (for room end, and to open again).
    last: Arc<Repo>,
    /// Why the last reopen failed, if it did: then nothing is served.
    now: Result<(), Unavailable>,
    /// When opening was last tried.
    tried: Instant,
}

#[derive(Default)]
struct Snapshots {
    /// The room ended: no ref is set any more.
    ended: bool,
    /// A `wip` ref was set in this room.
    set: bool,
}

/// What a cached read answer was made from.
#[derive(Clone, PartialEq, Eq)]
struct ReadKey {
    head: Option<coroh_git::ObjectId>,
    index: Option<(SystemTime, u64)>,
}

struct CachedStatus {
    key: ReadKey,
    at: Instant,
    status: Arc<coroh_git::Status>,
}

struct CachedDiff {
    key: ReadKey,
    path: Option<Vec<u8>>,
    at: Instant,
    /// A `Diff` or `Refused(not_changed)`.
    made: Made,
}

/// An answer and, of a `Diff`, its text.
#[derive(Clone)]
struct Made {
    resp: SyncResp,
    text: Option<Arc<str>>,
}

impl From<SyncResp> for Made {
    fn from(resp: SyncResp) -> Made {
        Made { resp, text: None }
    }
}

/// A snapshot for a `Fetch`: its HEAD and commit (`None`: nothing to
/// carry), and what it left out.
#[derive(Default)]
struct Snapped {
    at: Option<(coroh_git::ObjectId, coroh_git::ObjectId)>,
    left_out: Vec<coroh_git::LeftOut>,
}

/// Sets its flag when dropped: the answer is no longer wanted.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn oid(id: coroh_git::ObjectId) -> Oid {
    let mut out = [0u8; 20];
    out.copy_from_slice(id.as_bytes());
    out
}

/// A branch name as guests and the host's feed see it: one clean line, at
/// most `sync::BRANCH_MAX` bytes (the room cuts it the same way).
pub(crate) fn clean_branch(raw: &str) -> String {
    let mut b = clean_line(raw);
    if b.len() > sync::BRANCH_MAX {
        let mut end = sync::BRANCH_MAX;
        while !b.is_char_boundary(end) {
            end -= 1;
        }
        b.truncate(end);
        b = clean_line(&b);
    }
    b
}

fn change_state(s: coroh_git::State) -> ChangeState {
    match s {
        coroh_git::State::Modified => ChangeState::Modified,
        coroh_git::State::TypeChange => ChangeState::TypeChange,
        coroh_git::State::Deleted => ChangeState::Deleted,
        coroh_git::State::Added => ChangeState::Added,
        coroh_git::State::Untracked => ChangeState::Untracked,
    }
}

fn left_out_reason(r: coroh_git::LeftOutReason) -> LeftOutReason {
    match r {
        coroh_git::LeftOutReason::TooLarge { size } => LeftOutReason::TooLarge { size },
        coroh_git::LeftOutReason::TotalTooLarge { size } => LeftOutReason::TotalTooLarge { size },
        coroh_git::LeftOutReason::OverWarning { size, threshold } => LeftOutReason::OverWarning { size, threshold },
        coroh_git::LeftOutReason::OverWarningTotal { size, threshold } => {
            LeftOutReason::OverWarningTotal { size, threshold }
        }
        coroh_git::LeftOutReason::ChangedWhileReading => LeftOutReason::ChangedWhileReading,
        coroh_git::LeftOutReason::Unreadable => LeftOutReason::Unreadable,
    }
}

fn unavailable() -> SyncResp {
    SyncResp::Refused(SyncRefusal::Unavailable)
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let md = std::fs::metadata(path).ok()?;
    Some((md.modified().ok()?, md.len()))
}

impl CodeHost {
    /// The working copy being shared (display only).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Name the room (the first 16 hex characters of the host's endpoint
    /// id), once it is open.
    pub fn set_room(&self, me: EndpointId) {
        let hex = hex::encode(me.0);
        if let Some(room) = RoomId::parse(&hex[..16]) {
            let _ = self.room.set(room);
        }
    }

    /// The room ended (blocking): delete its `wip` ref and ledger entry,
    /// and set no ref after this. Done with the last repository that
    /// opened, so it works while the repository is unavailable (its refs
    /// are still where they were). A failure is logged; the next share of
    /// this repository sweeps what is left.
    pub fn end_room(&self) {
        *self.people.lock().unwrap() = People::default();
        let mut snaps = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        snaps.ended = true;
        let (Some(room), true) = (self.room.get(), snaps.set) else {
            return;
        };
        let repo = self.repo.lock().unwrap_or_else(|e| e.into_inner()).last.clone();
        if let Err(e) = repo.delete_wip(room) {
            tracing::warn!("couldn't delete the room's snapshot ref (the next share sweeps it): {e}");
        }
    }

    /// Name what to call when a guest's standing changes (once).
    pub fn on_change(&self, f: impl Fn(&CodeHost) + Send + Sync + 'static) {
        let _ = self.on_change.set(Box::new(f));
    }

    fn changed(&self) {
        if let Some(f) = self.on_change.get() {
            f(self);
        }
    }

    pub fn relation(&self, who: &IdentityId) -> Relation {
        self.people.lock().unwrap().relation(who)
    }

    /// Whether full clones are allowed.
    pub fn clones(&self) -> bool {
        self.people.lock().unwrap().clones
    }

    /// Tick or untick the box. `false`: it already was so.
    pub fn set_clones(&self, allow: bool) -> bool {
        {
            let mut p = self.people.lock().unwrap();
            if p.clones == allow {
                return false;
            }
            p.clones = allow;
            if allow {
                p.asked.clear();
            }
        }
        if !allow {
            self.stops.send_modify(|n| *n += 1);
        }
        self.changed();
        true
    }

    /// `who` was removed: let in again, it proves itself again. What it
    /// took and learned stays known.
    pub fn forget(&self, who: &IdentityId) {
        {
            let mut p = self.people.lock().unwrap();
            p.same.remove(who);
            p.asked.remove(who);
        }
        self.changed();
    }

    /// `guests` of the host's `code`: each guest in the room, and each that
    /// left having asked for a clone or taken one.
    pub fn guests_json(&self, members: &[Member]) -> Vec<Value> {
        let p = self.people.lock().unwrap();
        let mut who: Vec<IdentityId> = Vec::new();
        for m in members.iter().filter(|m| m.role == Role::Guest) {
            if !who.contains(&m.identity) {
                who.push(m.identity);
            }
        }
        let mut gone: Vec<IdentityId> = p.asked.union(&p.cloned).filter(|i| !who.contains(i)).copied().collect();
        gone.sort_by_key(|i| i.0);
        who.extend(gone);
        who.iter()
            .map(|i| {
                json!({
                    "identity": hex::encode(i.0),
                    "relation": p.relation(i).code(),
                    "asked": p.asked.contains(i),
                    "cloned": p.cloned.contains(i),
                })
            })
            .collect()
    }

    /// `who` may not have the `Fetch` it asked for: tell the person, once.
    fn ask(&self, who: IdentityId) {
        if !self.people.lock().unwrap().asked.insert(who) {
            return;
        }
        self.feed.push(event(
            "notice",
            json!({ "text": ASK_NOTICE, "activity": "copy_asked", "identity": hex::encode(who.0) }),
        ));
        self.changed();
    }

    /// Why the uncommitted level is refused, as last found.
    pub fn uncommitted_reason(&self) -> Option<Refusal> {
        *self.uncommitted_reason.lock().unwrap()
    }

    fn set_reason(&self, r: Option<Refusal>) {
        *self.uncommitted_reason.lock().unwrap() = r;
    }

    /// The repository, opened again first if its configuration changed
    /// (or, while it is unavailable, every [`RETRY_OPEN`]) (blocking).
    pub fn current(&self) -> Result<Arc<Repo>, Unavailable> {
        let mut slot = self.repo.lock().unwrap_or_else(|e| e.into_inner());
        let again = match slot.now {
            Ok(()) => slot.last.config_changed(),
            Err(_) => slot.tried.elapsed() >= RETRY_OPEN,
        };
        if again {
            if slot.now.is_ok() {
                tracing::info!("the repository's configuration changed; opening it again");
            }
            slot.tried = Instant::now();
            slot.now = match slot.last.reopen() {
                Ok(r) => {
                    slot.last = Arc::new(r);
                    Ok(())
                }
                Err(u) => Err(u),
            };
            *self.status_cache.lock().unwrap() = None;
            self.diff_cache.lock().unwrap().clear();
        }
        slot.now.map(|()| slot.last.clone())
    }

    /// Why nothing can be shared now, if so (the last open's answer; no
    /// reopen).
    pub fn unavailable(&self) -> Option<Unavailable> {
        self.repo.lock().unwrap_or_else(|e| e.into_inner()).now.err()
    }

    /// HEAD and its branch now (blocking).
    pub fn head(&self) -> Head {
        let Ok(repo) = self.current() else {
            return Head::default();
        };
        Head {
            head: repo.head().ok().flatten().map(oid),
            branch: repo.branch().ok().flatten().map(|b| clean_branch(&b.to_string())),
        }
    }

    /// Whether the uncommitted level is refused now, and why (blocking).
    pub fn check_uncommitted(&self) -> Result<Option<Refusal>, Unavailable> {
        let repo = self.current()?;
        let r = repo.uncommitted_refusal().ok().flatten();
        self.set_reason(r);
        Ok(r)
    }

    fn read_key(repo: &Repo) -> coroh_git::Result<ReadKey> {
        Ok(ReadKey { head: repo.head()?, index: stamp(&repo.index_path()) })
    }

    /// The `Status` answer, from the cache when HEAD and the index are as
    /// they were under [`STATUS_CACHE`] ago; else made under a read permit
    /// (`Refused(busy)` without one).
    fn status(&self, repo: &Repo, stop: &Arc<AtomicBool>) -> coroh_git::Result<SyncResp> {
        let key = Self::read_key(repo)?;
        if let Some(c) = &*self.status_cache.lock().unwrap()
            && c.key == key
            && c.at.elapsed() < STATUS_CACHE
        {
            return Ok(status_resp(&c.status));
        }
        let Ok(_permit) = self.reads.try_acquire() else {
            return Ok(SyncResp::Refused(SyncRefusal::Busy));
        };
        // The refusal is checked on every request made afresh.
        if let Some(r) = repo.uncommitted_refusal()? {
            return Err(coroh_git::Error::Refused(r));
        }
        let status = Arc::new(repo.status_interruptible(stop)?);
        let resp = status_resp(&status);
        *self.status_cache.lock().unwrap() = Some(CachedStatus { key, at: Instant::now(), status });
        Ok(resp)
    }

    /// The `Diff` answer, from the cache as a `Status` is; else made under
    /// a read permit (`Refused(busy)` without one).
    fn diff(&self, repo: &Repo, path: Option<&[u8]>, stop: &Arc<AtomicBool>) -> coroh_git::Result<Made> {
        let key = Self::read_key(repo)?;
        {
            let mut cache = self.diff_cache.lock().unwrap();
            cache.retain(|c| c.at.elapsed() < STATUS_CACHE);
            if let Some(c) = cache.iter().find(|c| c.key == key && c.path.as_deref() == path) {
                return Ok(c.made.clone());
            }
        }
        let Ok(_permit) = self.reads.try_acquire() else {
            return Ok(SyncResp::Refused(SyncRefusal::Busy).into());
        };
        let made: Made = match repo.diff_interruptible(path, self.cfg.diff_bytes, stop) {
            Ok(d) => diff_resp(d),
            Err(coroh_git::Error::NotChanged) => SyncResp::Refused(SyncRefusal::NotChanged).into(),
            Err(e) => return Err(e),
        };
        let mut cache = self.diff_cache.lock().unwrap();
        cache.retain(|c| !(c.key == key && c.path.as_deref() == path));
        cache.push(CachedDiff { key, path: path.map(<[u8]>::to_vec), at: Instant::now(), made: made.clone() });
        trim(&mut cache);
        Ok(made)
    }

    /// Answer one granted request (blocking). Anything that goes wrong is
    /// `Refused(unavailable)`; no error text reaches the guest.
    fn serve(&self, guest: IdentityId, req: &SyncReq, stop: &Arc<AtomicBool>) -> Made {
        let repo = match self.current() {
            Ok(r) => r,
            Err(_) => return unavailable().into(),
        };
        let out = match req {
            SyncReq::Info { ids } => self.info(&repo, guest, ids, stop).map(Made::from),
            SyncReq::Status => self.status(&repo, stop).map(Made::from),
            SyncReq::Diff { path } => self.diff(&repo, path.as_deref(), stop),
            // Served by `fetch`.
            SyncReq::Fetch { .. } => return unavailable().into(),
        };
        match out {
            Ok(made) => {
                let read = matches!(req, SyncReq::Status | SyncReq::Diff { .. });
                if read && !matches!(made.resp, SyncResp::Refused(SyncRefusal::Busy)) {
                    self.set_reason(None);
                }
                made
            }
            // Unmerged entries clear by themselves: the guest is told to
            // ask again later. Any other refusal stands until the
            // repository's settings change.
            Err(coroh_git::Error::Refused(r)) => {
                self.set_reason(Some(r));
                match r {
                    Refusal::Unmerged => SyncResp::Refused(SyncRefusal::Unmerged).into(),
                    _ => unavailable().into(),
                }
            }
            Err(coroh_git::Error::NoHead | coroh_git::Error::Interrupted | coroh_git::Error::Unavailable(_)) => {
                unavailable().into()
            }
            Err(e) => {
                tracing::warn!("serving a SYNC request: {e}");
                unavailable().into()
            }
        }
    }

    /// Make the `Fetch` answer (blocking): the header goes to `header`
    /// once the pack is counted, then the pack into `out`. Returns early,
    /// with nothing more written, once `stop` is set.
    fn fetch(
        &self,
        haves: &[Oid],
        uncommitted: bool,
        grant: &watch::Receiver<CodeGrant>,
        stop: &Arc<AtomicBool>,
        header: oneshot::Sender<(SyncResp, u32)>,
        mut out: BodyWriter,
    ) {
        let (build, resp, commits) = match self.count(haves, uncommitted, grant, stop) {
            Ok(counted) => counted,
            Err(Some(r)) => {
                let _ = header.send((SyncResp::Refused(r), 0));
                return;
            }
            Err(None) => return,
        };
        if header.send((resp, commits)).is_err() {
            return;
        }
        match build.write_to(&mut out, stop) {
            Ok(_) => {
                let _ = out.finish();
            }
            Err(coroh_git::Error::Interrupted) => {}
            Err(e) => tracing::debug!("writing a pack ended: {e}"),
        }
    }

    /// The snapshot (when asked and granted) and the counted pack, with its
    /// header and the commits it carries (the snapshot not counted). `Err`:
    /// the refusal to answer, or `None` once `stop` is set.
    fn count(
        &self,
        haves: &[Oid],
        uncommitted: bool,
        grant: &watch::Receiver<CodeGrant>,
        stop: &Arc<AtomicBool>,
    ) -> Result<(coroh_git::PackBuild, SyncResp, u32), Option<SyncRefusal>> {
        let (repo, room) = match (self.current(), self.room.get()) {
            (Ok(r), Some(room)) => (r, room.clone()),
            _ => return Err(Some(SyncRefusal::Unavailable)),
        };
        let mut tip = match repo.head() {
            Ok(Some(h)) => h,
            Ok(None) => return Err(Some(SyncRefusal::Unavailable)),
            Err(e) => {
                tracing::warn!("reading HEAD for a fetch: {e}");
                return Err(Some(SyncRefusal::Unavailable));
            }
        };
        let both = |g: CodeGrant| g.commits && g.uncommitted;
        let (mut wip, mut left) = (None, Vec::new());
        if uncommitted && both(*grant.borrow()) {
            match self.snapshot(&repo, &room, grant, stop) {
                Ok(s) => {
                    if let Some((head, commit)) = s.at {
                        tip = head;
                        wip = Some(commit);
                    }
                    left = s.left_out;
                }
                Err(coroh_git::Error::Interrupted) => return Err(None),
                Err(e) => {
                    tracing::warn!("snapshot for a fetch: {e}");
                    return Err(Some(SyncRefusal::Unavailable));
                }
            }
        }
        let haves: Vec<coroh_git::ObjectId> = haves.iter().map(|h| coroh_git::ObjectId::from(*h)).collect();
        let wants: Vec<coroh_git::ObjectId> = std::iter::once(tip).chain(wip).collect();
        let build = match repo.build_pack(&wants, &haves, stop) {
            Ok(b) => b,
            Err(coroh_git::Error::Interrupted) => return Err(None),
            Err(e) => {
                tracing::warn!("counting a pack: {e}");
                return Err(Some(SyncRefusal::Unavailable));
            }
        };
        let commits = build.commits().saturating_sub(u32::from(wip.is_some()));
        let (left_out, left_out_more) = list_left_out(left, &mut PathRoom::default());
        let resp = SyncResp::Pack { tip: oid(tip), wip: wip.map(oid), objects: build.objects(), left_out, left_out_more };
        Ok((build, resp, commits))
    }

    /// The snapshot for a fetch and its ref, under the repository's mutex:
    /// none when there is nothing uncommitted it can carry (what it left out
    /// is told all the same), the level is refused here now, or the grant
    /// lost a level before the ref was set.
    fn snapshot(
        &self,
        repo: &Repo,
        room: &RoomId,
        grant: &watch::Receiver<CodeGrant>,
        stop: &Arc<AtomicBool>,
    ) -> coroh_git::Result<Snapped> {
        let mut snaps = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        if snaps.ended {
            return Err(coroh_git::Error::Interrupted);
        }
        let new_files = self.limit.get().new_files(&self.cfg.new_files);
        let snap = match repo.snapshot_interruptible(room, new_files, stop) {
            Ok(s) => s,
            Err(coroh_git::Error::Refused(r)) => {
                self.set_reason(Some(r));
                return Ok(Snapped::default());
            }
            Err(e) => return Err(e),
        };
        // Looked at again just before the ref moves.
        if stop.load(Ordering::SeqCst) {
            return Err(coroh_git::Error::Interrupted);
        }
        let g = *grant.borrow();
        if !(g.commits && g.uncommitted) {
            return Ok(Snapped::default());
        }
        if snap.clean {
            return Ok(Snapped { at: None, left_out: snap.left_out });
        }
        repo.set_wip(room, &self.lock, snap.commit)?;
        snaps.set = true;
        Ok(Snapped { at: Some((snap.head, snap.commit)), left_out: snap.left_out })
    }

    /// Put up the notice a served `Fetch` earns.
    fn fetch_notice(&self, guest: IdentityId, commits: u32, wip: bool) {
        self.feed.push(event(
            "notice",
            json!({
                "text": fetch_text(commits, wip),
                "activity": "code_fetch",
                "identity": hex::encode(guest.0),
                "commits": commits,
                "uncommitted": wip,
            }),
        ));
    }

    /// The `Info` answer, once the guest has named a commit related to HEAD
    /// (which makes it `same`) or while full clones are allowed; no id
    /// before that. The walk this can take needs a read permit, as a read
    /// does.
    fn info(&self, repo: &Repo, guest: IdentityId, ids: &[Oid], stop: &AtomicBool) -> coroh_git::Result<SyncResp> {
        let may_prove = {
            let p = self.people.lock().unwrap();
            !p.same.contains(&guest) && !p.told.contains(&guest)
        };
        if may_prove {
            let ids: Vec<_> = ids.iter().map(|id| coroh_git::ObjectId::from(*id)).filter(|id| repo.has_commit(*id)).collect();
            let proved = !ids.is_empty() && {
                let Ok(_permit) = self.reads.try_acquire() else {
                    return Ok(SyncResp::Refused(SyncRefusal::Busy));
                };
                repo.related(&ids, stop)?
            };
            let new = proved && {
                let mut p = self.people.lock().unwrap();
                p.asked.remove(&guest);
                !p.told.contains(&guest) && p.same.insert(guest)
            };
            if new {
                self.changed();
            }
        }
        if !self.tell(guest) {
            return Ok(SyncResp::Refused(SyncRefusal::NotSame));
        }
        let i = repo.info(stop)?;
        Ok(SyncResp::Info {
            head: oid(i.head),
            branch: i.branch.map(|b| clean_branch(&b.to_string())).unwrap_or_default(),
            roots: i.roots.into_iter().take(sync::INFO_ROOTS_MAX).map(oid).collect(),
            ancestors: i.ancestors.into_iter().take(sync::INFO_ANCESTORS_MAX).map(oid).collect(),
            same: self.relation(&guest) == Relation::Same,
        })
    }

    /// `guest` is about to be told commit ids: remembered if only the box
    /// lets it in. `false`: nothing does.
    fn tell(&self, guest: IdentityId) -> bool {
        let mut p = self.people.lock().unwrap();
        let relation = p.relation(&guest);
        if relation == Relation::Copy {
            p.told.insert(guest);
        }
        relation != Relation::Other
    }

    /// `guest` was sent a whole pack: a clone, unless it is in this
    /// repository.
    fn note_clone(&self, guest: IdentityId) {
        let new = {
            let mut p = self.people.lock().unwrap();
            !p.same.contains(&guest) && p.cloned.insert(guest)
        };
        if new {
            self.changed();
        }
    }

    /// Put up [`READ_NOTICE`] unless this guest had one under a minute ago.
    fn read_notice(&self, guest: IdentityId) {
        let now = Instant::now();
        {
            let mut seen = self.read_notices.lock().unwrap();
            if seen.get(&guest).is_some_and(|t| now.duration_since(*t) < READ_NOTICE_EVERY) {
                return;
            }
            seen.retain(|_, t| now.duration_since(*t) < READ_NOTICE_EVERY);
            seen.insert(guest, now);
        }
        self.feed.push(event(
            "notice",
            json!({ "text": READ_NOTICE, "activity": "code_read", "identity": hex::encode(guest.0) }),
        ));
    }
}

/// What the host is told a fetch took.
fn fetch_text(commits: u32, wip: bool) -> String {
    let n = match commits {
        0 => "no new commits".to_string(),
        1 => "1 commit".to_string(),
        n => format!("{n} commits"),
    };
    match (commits, wip) {
        (0, true) => "a guest copied your uncommitted changes".into(),
        (_, true) => format!("a guest copied {n} and your uncommitted changes"),
        (_, false) => format!("a guest copied {n}"),
    }
}

/// Drop the oldest diffs until the cache is within its bounds.
fn trim(cache: &mut Vec<CachedDiff>) {
    let bytes = |c: &[CachedDiff]| c.iter().filter_map(|c| c.made.text.as_ref()).map(|t| t.len()).sum::<usize>();
    while cache.len() > DIFF_CACHE || bytes(cache) > DIFF_CACHE_BYTES {
        cache.remove(0);
    }
}

fn status_resp(s: &coroh_git::Status) -> SyncResp {
    let omitted = s.total.saturating_sub(s.entries.len());
    SyncResp::Status {
        entries: s
            .entries
            .iter()
            .map(|e| StatusEntry { state: change_state(e.state), path: e.path.to_vec() })
            .collect(),
        truncated: omitted > 0,
        omitted: count(omitted),
    }
}

/// A count for the wire.
fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// What is left of a path list's two bounds.
#[derive(Default)]
struct PathRoom {
    n: usize,
    bytes: usize,
}

impl PathRoom {
    fn fits(&mut self, p: &[u8]) -> bool {
        let ok = sync::check_path(p).is_ok() && self.n < STATUS_ENTRIES_MAX && self.bytes + p.len() < STATUS_BYTES_MAX;
        if ok {
            self.n += 1;
            self.bytes += p.len() + 1;
        }
        ok
    }
}

/// The left-out files there is room for, and how many more.
fn list_left_out(all: Vec<coroh_git::LeftOut>, room: &mut PathRoom) -> (Vec<LeftOut>, u32) {
    let total = all.len();
    let listed: Vec<LeftOut> = all
        .into_iter()
        .filter(|l| room.fits(&l.path))
        .map(|l| LeftOut { path: l.path.to_vec(), reason: left_out_reason(l.reason) })
        .collect();
    let more = count(total - listed.len());
    (listed, more)
}

/// The diff as the wire carries it: the binary and left-out lists cut to
/// the bounds of a path list, with how many more there are of each. A
/// changed path that can't be named counts as left out.
fn diff_resp(d: coroh_git::Diff) -> Made {
    let mut room = PathRoom::default();
    let binaries = d.binary.len();
    let binary: Vec<Vec<u8>> = d.binary.into_iter().filter(|p| room.fits(p)).map(|p| p.to_vec()).collect();
    let binary_more = count(binaries - binary.len());
    let (left_out, more) = list_left_out(d.left_out, &mut room);
    let left_out_more = more.saturating_add(count(d.omitted));
    let resp = SyncResp::Diff {
        text_len: d.text.len() as u64,
        truncated: d.not_sent_bytes > 0 || binary_more > 0 || left_out_more > 0,
        not_sent_files: count(d.not_sent_files),
        not_sent_bytes: d.not_sent_bytes,
        binary,
        binary_more,
        left_out,
        left_out_more,
    };
    Made { resp, text: Some(d.text.into()) }
}

impl SyncServer for CodeHost {
    fn answer(self: Arc<Self>, guest: IdentityId, req: SyncReq, grant: watch::Receiver<CodeGrant>) -> SyncAnswer {
        Box::pin(async move {
            if !self.cfg.delay.is_zero() {
                tokio::time::sleep(self.cfg.delay).await;
            }
            // `Info` is where a guest proves itself, so it goes on.
            if !matches!(req, SyncReq::Info { .. }) && self.relation(&guest) == Relation::Other {
                if matches!(req, SyncReq::Fetch { .. }) {
                    self.ask(guest);
                }
                return SyncResp::Refused(SyncRefusal::NotSame).into();
            }
            if let SyncReq::Fetch { haves, uncommitted } = req {
                return self.answer_fetch(guest, haves, uncommitted, grant).await;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let _stop = StopOnDrop(stop.clone());
            let host = self.clone();
            let is_read = matches!(req, SyncReq::Status | SyncReq::Diff { .. });
            let Made { resp, text } = match tokio::task::spawn_blocking(move || host.serve(guest, &req, &stop)).await {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!("a SYNC answer failed: {e}");
                    unavailable().into()
                }
            };
            if is_read && !matches!(resp, SyncResp::Refused(_)) {
                self.read_notice(guest);
            }
            Answer { resp, body: text.map(Body::text) }
        })
    }

    fn taken_back(&self, guest: IdentityId) -> TakenBack {
        let mut stops = self.stops.subscribe();
        let now = *stops.borrow();
        let same = self.relation(&guest) == Relation::Same;
        Box::pin(async move {
            // A guest in this repository needs no box; and when the wait
            // fails, the repository is gone with the room, which ends the
            // stream itself.
            if same || stops.wait_for(|n| *n != now).await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }
}

impl CodeHost {
    /// `Fetch`: a build permit, then the snapshot, count and write on a
    /// blocking thread. The answer's body (or, before the header, this
    /// future) dropped sets the build's flag.
    async fn answer_fetch(
        self: Arc<Self>,
        guest: IdentityId,
        haves: Vec<Oid>,
        uncommitted: bool,
        grant: watch::Receiver<CodeGrant>,
    ) -> Answer {
        let Ok(permit) = self.builds.clone().try_acquire_owned() else {
            return SyncResp::Refused(SyncRefusal::Busy).into();
        };
        // Held by the build and by its body: free once the build thread
        // has returned and the body was sent whole or cut, not before (a
        // finished build's last bytes may still be waiting on the guest).
        let permit = Arc::new(permit);
        let stop = Arc::new(AtomicBool::new(false));
        let (body, out) = Body::channel(stop.clone());
        let (header_tx, header_rx) = oneshot::channel();
        let host = self.clone();
        let held = permit.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = held;
            host.fetch(&haves, uncommitted, &grant, &stop, header_tx, out);
        });
        match header_rx.await {
            Ok((resp @ SyncResp::Pack { wip, .. }, commits)) => {
                if !self.tell(guest) {
                    // Unticked while the pack was counted.
                    return SyncResp::Refused(SyncRefusal::NotSame).into();
                }
                let host = self.clone();
                let body = body
                    .on_done(move || {
                        host.note_clone(guest);
                        host.fetch_notice(guest, commits, wip.is_some());
                    })
                    .keep(permit);
                Answer { resp, body: Some(body) }
            }
            Ok((resp, _)) => resp.into(),
            // The build stopped or failed before its header.
            Err(_) => unavailable().into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::Chunk;
    use std::process::Command;

    /// A repository made with git in a temp folder (`None` without git):
    /// `a.txt` committed, then changed.
    fn repo() -> Option<(tempfile::TempDir, PathBuf)> {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let git = |args: &[&str]| {
            Command::new("git")
                .current_dir(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("HOME", &root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !git(&["init", "-q"]) {
            eprintln!("skipped: no git");
            return None;
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        assert!(git(&["add", "a.txt"]) && git(&["commit", "-q", "-m", "first"]));
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        Some((tmp, root))
    }

    const GUEST: IdentityId = IdentityId([1; 32]);
    const OTHER: IdentityId = IdentityId([2; 32]);

    async fn ask(h: &Arc<CodeHost>, req: SyncReq) -> SyncResp {
        ask_as(h, GUEST, req).await
    }

    async fn ask_as(h: &Arc<CodeHost>, who: IdentityId, req: SyncReq) -> SyncResp {
        let (_tx, grant) = watch::channel(CodeGrant::ALL);
        h.clone().answer(who, req, grant).await.resp
    }

    /// The text after a diff's header, or the answer that is none.
    async fn ask_diff(h: &Arc<CodeHost>, path: &str) -> Result<String, SyncResp> {
        let (_tx, grant) = watch::channel(CodeGrant::ALL);
        let a = h.clone().answer(GUEST, SyncReq::Diff { path: Some(path.into()) }, grant).await;
        let SyncResp::Diff { text_len, .. } = a.resp else { return Err(a.resp) };
        let (mut body, mut text) = (a.body.expect("a diff has a body"), Vec::new());
        while let Some(Chunk::Bytes(b)) = body.chunks.recv().await {
            text.extend(b);
        }
        assert_eq!(text.len() as u64, text_len);
        Ok(String::from_utf8(text).unwrap())
    }

    fn opened(root: &Path) -> (Arc<Feed>, Arc<CodeHost>) {
        let feed = Arc::new(Feed::new(super::super::feed::Limits::default()));
        let limit = SizeWarning::new(feed.clone());
        let code = open(root.to_str(), None, feed.clone(), root.join("lock"), CodeConfig::default(), limit);
        let h = code.host().expect("available").clone();
        h.set_room(EndpointId([7; 32]));
        (feed, h)
    }

    async fn asks(feed: &Feed) -> usize {
        feed.poll(Some(0), Duration::ZERO).await.0.matches("copy_asked").count()
    }

    const NOT_SAME: SyncResp = SyncResp::Refused(SyncRefusal::NotSame);

    /// The host answers only a guest that named one of its commits; to
    /// anyone else every request is the same refusal, which holds no id.
    #[tokio::test]
    async fn a_guest_is_answered_once_it_names_a_commit() {
        let Some((_tmp, root)) = repo() else { return };
        let (_feed, h) = opened(&root);
        let head = h.head().head.unwrap();
        let every = [
            SyncReq::Info { ids: vec![] },
            SyncReq::Info { ids: vec![[9; 20], [0; 20]] },
            SyncReq::Status,
            SyncReq::Diff { path: None },
            SyncReq::Fetch { haves: vec![head], uncommitted: true },
        ];
        for req in &every {
            let resp = ask(&h, req.clone()).await;
            assert_eq!(resp, NOT_SAME, "{req:?}");
            let bytes = coroh_proto::codec::encode(&resp).unwrap();
            assert!(!bytes.windows(4).any(|w| w == &head[..4]));
        }
        assert_eq!(h.relation(&GUEST), Relation::Other);
        match ask(&h, SyncReq::Info { ids: vec![[9; 20], head] }).await {
            SyncResp::Info { head: got, .. } => assert_eq!(got, head),
            other => panic!("{other:?}"),
        }
        assert_eq!(h.relation(&GUEST), Relation::Same);
        // For the room's life, and for that guest only.
        assert!(matches!(ask(&h, SyncReq::Info { ids: vec![] }).await, SyncResp::Info { .. }));
        assert!(matches!(ask(&h, SyncReq::Status).await, SyncResp::Status { .. }));
        assert_eq!(ask_as(&h, OTHER, SyncReq::Status).await, NOT_SAME);
        // An id of something that is no commit proves nothing.
        let tree = Command::new("git").current_dir(&root).args(["rev-parse", "HEAD^{tree}"]).output().unwrap();
        let mut id = [0u8; 20];
        hex::decode_to_slice(String::from_utf8(tree.stdout).unwrap().trim(), &mut id).unwrap();
        assert_eq!(ask_as(&h, OTHER, SyncReq::Info { ids: vec![id] }).await, NOT_SAME);
    }

    /// The box is for every outside guest, one who comes later too, and
    /// unticked none of them gets anything, whatever ids it taught them.
    #[tokio::test]
    async fn full_clones_are_allowed_for_the_room_and_stopped() {
        let Some((_tmp, root)) = repo() else { return };
        let (feed, h) = opened(&root);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = calls.clone();
        h.on_change(move |_| {
            n.fetch_add(1, Ordering::SeqCst);
        });
        let head = h.head().head.unwrap();
        let fetch = SyncReq::Fetch { haves: vec![], uncommitted: false };
        // Asking again and again is told once.
        for _ in 0..3 {
            assert_eq!(ask(&h, fetch.clone()).await, NOT_SAME);
        }
        assert_eq!((asks(&feed).await, calls.load(Ordering::SeqCst)), (1, 1));
        let me = hex::encode(GUEST.0);
        assert_eq!(h.guests_json(&[]), [json!({ "identity": me, "relation": "other", "asked": true, "cloned": false })]);

        assert!(h.set_clones(true));
        assert!(!h.set_clones(true), "already so");
        assert!(h.clones());
        assert_eq!(h.guests_json(&[]), Vec::<Value>::new(), "asked no more");
        for who in [GUEST, OTHER] {
            assert_eq!(h.relation(&who), Relation::Copy);
            assert!(matches!(ask_as(&h, who, SyncReq::Info { ids: vec![] }).await, SyncResp::Info { same: false, .. }));
            assert!(matches!(ask_as(&h, who, SyncReq::Status).await, SyncResp::Status { .. }));
            // An id learned that way proves nothing.
            assert!(matches!(ask_as(&h, who, SyncReq::Info { ids: vec![head] }).await, SyncResp::Info { same: false, .. }));
            assert_eq!(h.relation(&who), Relation::Copy);
        }
        // A guest in this repository proves itself all the same.
        let insider = IdentityId([3; 32]);
        assert!(matches!(ask_as(&h, insider, SyncReq::Info { ids: vec![head] }).await, SyncResp::Info { same: true, .. }));

        // Sent a whole pack: cloned.
        let (_tx, grant) = watch::channel(CodeGrant::ALL);
        let answer = h.clone().answer(GUEST, fetch.clone(), grant).await;
        assert!(matches!(answer.resp, SyncResp::Pack { .. }));
        assert_eq!(h.guests_json(&[]), Vec::<Value>::new(), "not before it was sent");
        h.note_clone(GUEST);
        h.note_clone(insider);
        assert_eq!(h.guests_json(&[]), [json!({ "identity": me, "relation": "copy", "asked": false, "cloned": true })]);
        drop(answer);

        assert!(h.set_clones(false));
        assert!(!h.set_clones(false), "nothing left to stop");
        h.forget(&GUEST);
        for who in [GUEST, OTHER] {
            for req in [SyncReq::Info { ids: vec![head] }, SyncReq::Status, fetch.clone()] {
                assert_eq!(ask_as(&h, who, req).await, NOT_SAME);
            }
        }
        assert!(matches!(ask_as(&h, insider, SyncReq::Status).await, SyncResp::Status { .. }));
        assert_eq!(asks(&feed).await, 3, "each asked again after the untick, once");
        h.set_clones(true);
        h.end_room();
        assert_eq!((h.relation(&GUEST), h.relation(&insider), h.clones()), (Relation::Other, Relation::Other, false));
    }

    /// Unticking tells what is being answered then to every outside guest,
    /// and nothing asked afterwards, nor to a guest in this repository.
    #[tokio::test]
    async fn unticking_tells_the_answers_to_every_outside_guest() {
        let Some((_tmp, root)) = repo() else { return };
        let (_feed, h) = opened(&root);
        let insider = IdentityId([3; 32]);
        ask_as(&h, insider, SyncReq::Info { ids: vec![h.head().head.unwrap()] }).await;
        h.set_clones(true);
        let (mine, other, inside) = (h.taken_back(GUEST), h.taken_back(OTHER), h.taken_back(insider));
        let soon = Duration::from_millis(100);
        h.set_clones(false);
        // Ticked again at once: what ran then is cut all the same.
        h.set_clones(true);
        tokio::time::timeout(soon, mine).await.expect("told");
        tokio::time::timeout(soon, other).await.expect("told");
        assert!(tokio::time::timeout(soon, inside).await.is_err());
        assert!(tokio::time::timeout(soon, h.taken_back(GUEST)).await.is_err());
    }

    /// A read the cache can't answer needs one of the room's permits, and
    /// is `busy` without one; the same read again within the cache's time
    /// is answered from it, with or without a permit.
    #[tokio::test]
    async fn reads_past_the_permits_are_busy_and_repeats_come_from_the_cache() {
        let Some((_tmp, root)) = repo() else { return };
        let (_feed, h) = opened(&root);
        h.set_clones(true);
        let first = ask_diff(&h, "a.txt").await.unwrap();
        assert!(first.contains("+two"), "{first}");
        // Changed on disk (the index is as it was): the cache answers.
        std::fs::write(root.join("a.txt"), "three\n").unwrap();
        assert_eq!(ask_diff(&h, "a.txt").await.unwrap(), first);
        assert!(matches!(ask(&h, SyncReq::Status).await, SyncResp::Status { .. }));

        // Every permit taken: what the cache has is served, the rest is busy.
        let held = h.reads.try_acquire_many(READS as u32).unwrap();
        assert_eq!(ask_diff(&h, "a.txt").await.unwrap(), first);
        assert!(matches!(ask(&h, SyncReq::Status).await, SyncResp::Status { .. }));
        let busy = SyncResp::Refused(SyncRefusal::Busy);
        assert_eq!(ask(&h, SyncReq::Diff { path: None }).await, busy);
        assert_eq!(ask_diff(&h, "nope").await, Err(busy.clone()));
        drop(held);
        assert_eq!(ask_diff(&h, "nope").await, Err(SyncResp::Refused(SyncRefusal::NotChanged)));

        // Past the cache's time, made afresh.
        tokio::time::sleep(STATUS_CACHE + Duration::from_millis(100)).await;
        let held = h.reads.try_acquire_many(READS as u32).unwrap();
        assert_eq!(ask_diff(&h, "a.txt").await, Err(busy.clone()));
        assert_eq!(ask(&h, SyncReq::Status).await, busy);
        drop(held);
        assert!(ask_diff(&h, "a.txt").await.unwrap().contains("+three"));
    }

    /// The cache is bounded in answers and in bytes, the oldest going
    /// first.
    #[test]
    fn the_diff_cache_is_bounded_in_bytes_too() {
        let cached = |n: u8, bytes: usize| CachedDiff {
            key: ReadKey { head: None, index: None },
            path: Some(vec![n]),
            at: Instant::now(),
            made: Made { resp: unavailable(), text: Some("x".repeat(bytes).into()) },
        };
        let left = |c: &[CachedDiff]| c.iter().map(|c| c.path.as_ref().unwrap()[0]).collect::<Vec<_>>();
        let mut c: Vec<_> = (0..10).map(|n| cached(n, 1)).collect();
        trim(&mut c);
        assert_eq!(left(&c), (2..10).collect::<Vec<_>>());
        c.push(cached(10, DIFF_CACHE_BYTES - 2));
        trim(&mut c);
        assert_eq!(left(&c), [8, 9, 10]);
    }

    #[test]
    fn branch_names_are_cleaned_and_cut() {
        assert_eq!(clean_branch("main"), "main");
        assert_eq!(clean_branch("a\u{1b}[31mb\nc"), clean_line("a\u{1b}[31mb\nc"));
        let long = "é".repeat(sync::BRANCH_MAX);
        let b = clean_branch(&long);
        assert!(b.len() <= sync::BRANCH_MAX && b.chars().all(|c| c == 'é'), "{}", b.len());
    }

    #[test]
    fn fetch_notices_count_commits() {
        assert_eq!(fetch_text(0, false), "a guest copied no new commits");
        assert_eq!(fetch_text(1, false), "a guest copied 1 commit");
        assert_eq!(fetch_text(12, false), "a guest copied 12 commits");
        assert_eq!(fetch_text(0, true), "a guest copied your uncommitted changes");
        assert_eq!(fetch_text(3, true), "a guest copied 3 commits and your uncommitted changes");
    }

    #[test]
    fn a_diff_with_too_many_named_files_is_cut_to_fit() {
        let many: Vec<_> = (0..STATUS_ENTRIES_MAX + 10).map(|i| format!("bin/{i:05}").into_bytes().into()).collect();
        let left_out = vec![coroh_git::LeftOut { path: "big".into(), reason: coroh_git::LeftOutReason::Unreadable }];
        let d = coroh_git::Diff { text: "x".into(), binary: many, left_out, omitted: 4, ..Default::default() };
        let made = diff_resp(d);
        assert_eq!(made.resp.check(), Ok(()));
        match made.resp {
            SyncResp::Diff { binary, binary_more, left_out, left_out_more, truncated, text_len, .. } => {
                assert_eq!((truncated, text_len, made.text.as_deref()), (true, 1, Some("x")));
                assert_eq!((binary.len(), binary_more), (STATUS_ENTRIES_MAX, 10));
                assert_eq!((left_out.len(), left_out_more), (0, 5));
            }
            other => panic!("{other:?}"),
        }
    }
}
