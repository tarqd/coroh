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
//!   memory, more than [`READS`] times at once.
//! - **Who is answered** ([`Relation`]): the room's grant says what is
//!   shared, this says with whom. A guest that named a commit with history
//!   in common with HEAD (`Info { ids }`, `coroh_git::Repo::related`; one
//!   merely in the object store, another remote's say, does not count) is
//!   in the same repository for the room's life; one a person allowed a full copy ([`CodeHost::allow_copy`],
//!   `POST /v1/sync/copy`) is answered too; anyone else gets
//!   `Refused(not_same)` to everything, and learns no id. The proof is
//!   knowledge of one commit id and no more than that: DESIGN.md section 10
//!   says what it is worth. A guest refused a `Fetch` has asked for a copy:
//!   the person is told once, and not again for [`QUIET_AFTER_DENY`] after
//!   they said no: until then its `Fetch` is `Refused(copy_denied)`. An
//!   allowance taken back stays taken back: ids no longer count for that
//!   guest (the copy it made would prove them), and an answer to it still
//!   being made or sent is cut ([`SyncServer::taken_back`]).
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
//!   ref's compare-and-set. The grant is read again, and the interrupt flag
//!   looked at, just before the ref is set. Room end deletes the ref and
//!   the ledger entry under the same mutex, and no ref is set after it.
//! - At most [`PACK_BUILDS`] builds run at once in a room; another `Fetch`
//!   meanwhile is answered `Refused(busy)`. The permit is held until the
//!   build thread has returned and its body was sent whole or cut, so the
//!   memory a build holds is bounded by the permits even when a guest
//!   takes the last bytes slowly.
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

use coroh_git::{Refusal, Repo, RoomId, Unavailable};
use coroh_proto::sync::{
    self, ChangeState, LeftOut, LeftOutReason, StatusEntry, SyncRefusal, STATUS_BYTES_MAX, STATUS_ENTRIES_MAX,
};
use coroh_proto::text::clean_line;
use coroh_proto::{CodeGrant, EndpointId, IdentityId, Member, Oid, Role, SyncReq, SyncResp};
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use super::feed::{Feed, event};
use crate::host::{Answer, Body, BodyWriter, SyncAnswer, SyncServer, TakenBack};

/// Pack builds that may run at once in one room.
pub(crate) const PACK_BUILDS: usize = 2;
/// `Status` and `Diff` answers that may be made at once in one room (not
/// counting those answered from the cache).
pub(crate) const READS: usize = 2;
/// `Diff` answers kept in the cache.
const DIFF_CACHE: usize = 8;

/// The feed notice a read puts up (activity, not exposure).
pub(crate) const READ_NOTICE: &str = "a guest read your uncommitted changes";
/// The feed notice a guest's first refused `Fetch` puts up.
pub(crate) const ASK_NOTICE: &str = "a guest asked for a full copy of this repository";
/// How long a guest's asking changes nothing after a person said no (longer
/// than a guest's copy waits for an answer).
pub(crate) const QUIET_AFTER_DENY: Duration = Duration::from_secs(180);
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
    /// A person allowed it a full copy.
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
    same: HashSet<IdentityId>,
    copy: HashSet<IdentityId>,
    /// Refused a `Fetch`, with no answer from the person yet.
    asked: HashSet<IdentityId>,
    /// Had a copy allowed and taken back: ids don't count for them.
    stopped: HashSet<IdentityId>,
    /// Until when asking changes nothing (a person said no).
    quiet: HashMap<IdentityId, Instant>,
}

impl People {
    fn relation(&self, who: &IdentityId) -> Relation {
        if self.same.contains(who) {
            Relation::Same
        } else if self.copy.contains(who) {
            Relation::Copy
        } else {
            Relation::Other
        }
    }
}

/// Called (with no lock held) when what a guest is to the repository, or
/// whether one asks for a copy, has changed.
type OnChange = Box<dyn Fn(&CodeHost) + Send + Sync>;

/// Open the folder the share named (blocking). Never fails the share.
/// `lock` is the daemon's lock file, held for its whole life: the ledger
/// entry written before a snapshot ref names it.
pub(crate) fn open(
    repo_root: Option<&str>,
    work_tree: Option<&str>,
    feed: Arc<Feed>,
    lock: PathBuf,
    delay: Duration,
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
        delay,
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
    /// How many times each guest had its copy taken back, for
    /// [`SyncServer::taken_back`].
    stops: watch::Sender<HashMap<IdentityId, u64>>,
    on_change: OnceLock<OnChange>,
    read_notices: Mutex<HashMap<IdentityId, Instant>>,
    status_cache: Mutex<Option<CachedStatus>>,
    /// The newest last.
    diff_cache: Mutex<Vec<CachedDiff>>,
    /// [`READS`] permits.
    reads: tokio::sync::Semaphore,
    /// Why the uncommitted level is refused, as last found.
    uncommitted_reason: Mutex<Option<Refusal>>,
    /// Test only (`COROH_SYNC_DELAY_MS`): a pause before each answer.
    delay: Duration,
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
    resp: SyncResp,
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
        coroh_git::LeftOutReason::TooLarge { .. } => LeftOutReason::TooLarge,
        coroh_git::LeftOutReason::TotalTooLarge => LeftOutReason::TotalTooLarge,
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

    /// Whether any guest may take a full copy.
    pub fn any_copy(&self) -> bool {
        !self.people.lock().unwrap().copy.is_empty()
    }

    /// Allow `who` a full copy, or refuse it (an ask answered no, or an
    /// allowance taken back). `false`: nothing changed, as for a guest that
    /// is in the same repository, which needs none.
    pub fn allow_copy(&self, who: IdentityId, allow: bool) -> bool {
        let mut stopped = false;
        let changed = {
            let mut p = self.people.lock().unwrap();
            let asked = p.asked.remove(&who);
            if allow {
                p.stopped.remove(&who);
                p.quiet.remove(&who);
                (p.relation(&who) == Relation::Other && p.copy.insert(who)) || asked
            } else {
                let had = p.copy.remove(&who);
                if had {
                    p.stopped.insert(who);
                    stopped = true;
                }
                if had || asked {
                    p.quiet.insert(who, Instant::now() + QUIET_AFTER_DENY);
                }
                had || asked
            }
        };
        if stopped {
            self.stops.send_modify(|s| *s.entry(who).or_default() += 1);
        }
        if changed {
            self.changed();
        }
        changed
    }

    /// `who` was removed: everything known about it goes.
    pub fn forget(&self, who: &IdentityId) {
        {
            let mut p = self.people.lock().unwrap();
            p.same.remove(who);
            p.copy.remove(who);
            p.asked.remove(who);
            p.stopped.remove(who);
            p.quiet.remove(who);
        }
        self.changed();
    }

    /// `guests` of the host's `code`: each guest in the room, and each that
    /// left with a copy still allowed.
    pub fn guests_json(&self, members: &[Member]) -> Vec<Value> {
        let p = self.people.lock().unwrap();
        let mut who: Vec<IdentityId> = Vec::new();
        for m in members.iter().filter(|m| m.role == Role::Guest) {
            if !who.contains(&m.identity) {
                who.push(m.identity);
            }
        }
        let mut gone: Vec<IdentityId> = p.copy.iter().filter(|i| !who.contains(i)).copied().collect();
        gone.sort_by_key(|i| i.0);
        who.extend(gone);
        who.iter()
            .map(|i| {
                json!({
                    "identity": hex::encode(i.0),
                    "relation": p.relation(i).code(),
                    "asked": p.asked.contains(i),
                })
            })
            .collect()
    }

    /// `who` may not have the `Fetch` it asked for: tell the person, once,
    /// and answer why. Not while a no of theirs still stands.
    fn ask(&self, who: IdentityId) -> SyncRefusal {
        {
            let mut p = self.people.lock().unwrap();
            if p.quiet.get(&who).is_some_and(|t| Instant::now() < *t) {
                return SyncRefusal::CopyDenied;
            }
            if !p.asked.insert(who) {
                return SyncRefusal::NotSame;
            }
            p.quiet.remove(&who);
        }
        self.feed.push(event(
            "notice",
            json!({ "text": ASK_NOTICE, "activity": "copy_asked", "identity": hex::encode(who.0) }),
        ));
        self.changed();
        SyncRefusal::NotSame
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
    fn diff(&self, repo: &Repo, path: Option<&[u8]>, stop: &Arc<AtomicBool>) -> coroh_git::Result<SyncResp> {
        let key = Self::read_key(repo)?;
        {
            let mut cache = self.diff_cache.lock().unwrap();
            cache.retain(|c| c.at.elapsed() < STATUS_CACHE);
            if let Some(c) = cache.iter().find(|c| c.key == key && c.path.as_deref() == path) {
                return Ok(c.resp.clone());
            }
        }
        let Ok(_permit) = self.reads.try_acquire() else {
            return Ok(SyncResp::Refused(SyncRefusal::Busy));
        };
        let resp = match repo.diff_interruptible(path, stop) {
            Ok(d) => diff_resp(d),
            Err(coroh_git::Error::NotChanged) => SyncResp::Refused(SyncRefusal::NotChanged),
            Err(e) => return Err(e),
        };
        let mut cache = self.diff_cache.lock().unwrap();
        cache.retain(|c| !(c.key == key && c.path.as_deref() == path));
        if cache.len() >= DIFF_CACHE {
            cache.remove(0);
        }
        cache.push(CachedDiff { key, path: path.map(<[u8]>::to_vec), at: Instant::now(), resp: resp.clone() });
        Ok(resp)
    }

    /// Answer one granted request (blocking). Anything that goes wrong is
    /// `Refused(unavailable)`; no error text reaches the guest.
    fn serve(&self, guest: IdentityId, req: &SyncReq, stop: &Arc<AtomicBool>) -> SyncResp {
        let repo = match self.current() {
            Ok(r) => r,
            Err(_) => return unavailable(),
        };
        let out = match req {
            SyncReq::Info { ids } => self.info(&repo, guest, ids, stop),
            SyncReq::Status => self.status(&repo, stop),
            SyncReq::Diff { path } => self.diff(&repo, path.as_deref(), stop),
            // Served by `fetch`.
            SyncReq::Fetch { .. } => return unavailable(),
        };
        match out {
            Ok(resp) => {
                let read = matches!(req, SyncReq::Status | SyncReq::Diff { .. });
                if read && !matches!(resp, SyncResp::Refused(SyncRefusal::Busy)) {
                    self.set_reason(None);
                }
                resp
            }
            // Unmerged entries clear by themselves: the guest is told to
            // ask again later. Any other refusal stands until the
            // repository's settings change.
            Err(coroh_git::Error::Refused(r)) => {
                self.set_reason(Some(r));
                match r {
                    Refusal::Unmerged => SyncResp::Refused(SyncRefusal::Unmerged),
                    _ => unavailable(),
                }
            }
            Err(coroh_git::Error::NoHead | coroh_git::Error::Interrupted | coroh_git::Error::Unavailable(_)) => {
                unavailable()
            }
            Err(e) => {
                tracing::warn!("serving a SYNC request: {e}");
                unavailable()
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
        let mut wip = None;
        if uncommitted && both(*grant.borrow()) {
            match self.snapshot(&repo, &room, grant, stop) {
                Ok(Some(s)) => {
                    tip = s.head;
                    wip = Some(s.commit);
                }
                Ok(None) => {}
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
            Err(coroh_git::Error::TooBig) => return Err(Some(SyncRefusal::TooBig)),
            Err(e) => {
                tracing::warn!("counting a pack: {e}");
                return Err(Some(SyncRefusal::Unavailable));
            }
        };
        let commits = build.commits().saturating_sub(u32::from(wip.is_some()));
        let resp = SyncResp::Pack { tip: oid(tip), wip: wip.map(oid), objects: build.objects() };
        Ok((build, resp, commits))
    }

    /// The snapshot for a fetch and its ref, under the repository's mutex:
    /// `None` when there is nothing uncommitted, the level is refused here
    /// now, or the grant lost a level before the ref was set.
    fn snapshot(
        &self,
        repo: &Repo,
        room: &RoomId,
        grant: &watch::Receiver<CodeGrant>,
        stop: &Arc<AtomicBool>,
    ) -> coroh_git::Result<Option<coroh_git::Snapshot>> {
        let mut snaps = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        if snaps.ended {
            return Err(coroh_git::Error::Interrupted);
        }
        let snap = match repo.snapshot_interruptible(room, stop) {
            Ok(s) => s,
            Err(coroh_git::Error::Refused(r)) => {
                self.set_reason(Some(r));
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if snap.clean {
            return Ok(None);
        }
        // Looked at again just before the ref moves.
        if stop.load(Ordering::SeqCst) {
            return Err(coroh_git::Error::Interrupted);
        }
        let g = *grant.borrow();
        if !(g.commits && g.uncommitted) {
            return Ok(None);
        }
        repo.set_wip(room, &self.lock, snap.commit)?;
        snaps.set = true;
        Ok(Some(snap))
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
    /// (which makes it `same`) or may take a copy; no id before that. The
    /// walk this can take needs a read permit, as a read does.
    fn info(&self, repo: &Repo, guest: IdentityId, ids: &[Oid], stop: &AtomicBool) -> coroh_git::Result<SyncResp> {
        if self.relation(&guest) == Relation::Other {
            let ids: Vec<_> = ids.iter().map(|id| coroh_git::ObjectId::from(*id)).filter(|id| repo.has_commit(*id)).collect();
            let proved = !ids.is_empty() && {
                let Ok(_permit) = self.reads.try_acquire() else {
                    return Ok(SyncResp::Refused(SyncRefusal::Busy));
                };
                repo.related(&ids, stop)?
            };
            let new = proved && {
                let mut p = self.people.lock().unwrap();
                let counts = !p.stopped.contains(&guest);
                counts && {
                    p.asked.remove(&guest);
                    p.same.insert(guest)
                }
            };
            if new {
                self.changed();
            }
            if self.relation(&guest) == Relation::Other {
                return Ok(SyncResp::Refused(SyncRefusal::NotSame));
            }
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

fn status_resp(s: &coroh_git::Status) -> SyncResp {
    SyncResp::Status {
        entries: s
            .entries
            .iter()
            .map(|e| StatusEntry { state: change_state(e.state), path: e.path.to_vec() })
            .collect(),
        truncated: s.truncated || s.omitted > 0,
    }
}

/// The diff as the wire carries it: the binary and left-out lists cut to
/// the bounds of a path list (marked `truncated`).
fn diff_resp(d: coroh_git::Diff) -> SyncResp {
    let mut truncated = d.truncated || d.omitted > 0;
    let (mut n, mut bytes) = (0usize, 0usize);
    let mut fits = |p: &[u8]| {
        let ok = sync::check_path(p).is_ok() && n < STATUS_ENTRIES_MAX && bytes + p.len() < STATUS_BYTES_MAX;
        if ok {
            n += 1;
            bytes += p.len() + 1;
        }
        ok
    };
    let mut binary = Vec::new();
    for p in d.binary {
        if fits(&p) {
            binary.push(p.to_vec());
        } else {
            truncated = true;
        }
    }
    let mut left_out = Vec::new();
    for l in d.left_out {
        if fits(&l.path) {
            left_out.push(LeftOut { path: l.path.to_vec(), reason: left_out_reason(l.reason) });
        } else {
            truncated = true;
        }
    }
    SyncResp::Diff { text: d.text, truncated, binary, left_out }
}

impl SyncServer for CodeHost {
    fn answer(self: Arc<Self>, guest: IdentityId, req: SyncReq, grant: watch::Receiver<CodeGrant>) -> SyncAnswer {
        Box::pin(async move {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            // `Info` is where a guest proves itself, so it goes on.
            if !matches!(req, SyncReq::Info { .. }) && self.relation(&guest) == Relation::Other {
                let asks = matches!(req, SyncReq::Fetch { .. });
                return SyncResp::Refused(if asks { self.ask(guest) } else { SyncRefusal::NotSame }).into();
            }
            if let SyncReq::Fetch { haves, uncommitted } = req {
                return self.answer_fetch(guest, haves, uncommitted, grant).await;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let _stop = StopOnDrop(stop.clone());
            let host = self.clone();
            let is_read = matches!(req, SyncReq::Status | SyncReq::Diff { .. });
            let resp = match tokio::task::spawn_blocking(move || host.serve(guest, &req, &stop)).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("a SYNC answer failed: {e}");
                    unavailable()
                }
            };
            if is_read && !matches!(resp, SyncResp::Refused(_)) {
                self.read_notice(guest);
            }
            resp.into()
        })
    }

    fn taken_back(&self, guest: IdentityId) -> TakenBack {
        let mut stops = self.stops.subscribe();
        let count = move |s: &HashMap<IdentityId, u64>| s.get(&guest).copied().unwrap_or(0);
        let now = count(&stops.borrow());
        Box::pin(async move {
            if stops.wait_for(|s| count(s) != now).await.is_err() {
                // The repository is gone with the room, which ends the
                // stream itself.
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
                let host = self.clone();
                let body = body
                    .on_done(move || host.fetch_notice(guest, commits, wip.is_some()))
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

    fn opened(root: &Path) -> (Arc<Feed>, Arc<CodeHost>) {
        let feed = Arc::new(Feed::new(super::super::feed::Limits::default()));
        let code = open(root.to_str(), None, feed.clone(), root.join("lock"), Duration::ZERO);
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

    /// A copy allowed is for that guest only, and taken back it stays so,
    /// whatever ids the copy taught the guest; a kick forgets everything.
    #[tokio::test]
    async fn a_full_copy_is_allowed_per_guest_and_taken_back() {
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
        assert_eq!(h.guests_json(&[]), Vec::<Value>::new());

        assert!(h.allow_copy(GUEST, true));
        assert!(h.any_copy());
        assert_eq!(h.guests_json(&[])[0]["relation"], "copy");
        assert!(matches!(ask(&h, SyncReq::Info { ids: vec![] }).await, SyncResp::Info { .. }));
        assert!(matches!(ask(&h, SyncReq::Status).await, SyncResp::Status { .. }));
        assert!(matches!(ask(&h, fetch.clone()).await, SyncResp::Pack { .. }));
        assert_eq!(ask_as(&h, OTHER, SyncReq::Info { ids: vec![] }).await, NOT_SAME);
        // Naming a commit doesn't make an allowed guest `same`.
        ask(&h, SyncReq::Info { ids: vec![head] }).await;
        assert_eq!(h.relation(&GUEST), Relation::Copy);

        assert!(h.allow_copy(GUEST, false));
        assert!(!h.allow_copy(GUEST, false), "nothing left to take back");
        for req in [SyncReq::Info { ids: vec![head] }, SyncReq::Status] {
            assert_eq!(ask(&h, req).await, NOT_SAME);
        }
        assert_eq!(ask(&h, fetch.clone()).await, SyncResp::Refused(SyncRefusal::CopyDenied));
        assert_eq!(asks(&feed).await, 1, "no new ask right after a no");

        h.allow_copy(GUEST, true);
        h.forget(&GUEST);
        assert_eq!(ask(&h, SyncReq::Status).await, NOT_SAME);
        // A guest in this repository needs no allowance.
        ask(&h, SyncReq::Info { ids: vec![head] }).await;
        assert!(!h.allow_copy(GUEST, true));
        assert_eq!(h.relation(&GUEST), Relation::Same);
        h.end_room();
        assert_eq!(h.relation(&GUEST), Relation::Other);
    }

    /// Taking a copy back tells what is being answered then, for that guest
    /// only, and nothing asked afterwards.
    #[tokio::test]
    async fn a_copy_taken_back_tells_the_answers_to_that_guest() {
        let Some((_tmp, root)) = repo() else { return };
        let (_feed, h) = opened(&root);
        h.allow_copy(GUEST, true);
        h.allow_copy(OTHER, true);
        let (mine, other) = (h.taken_back(GUEST), h.taken_back(OTHER));
        let soon = Duration::from_millis(100);
        h.allow_copy(GUEST, false);
        // Allowed again at once: what ran then is cut all the same.
        h.allow_copy(GUEST, true);
        tokio::time::timeout(soon, mine).await.expect("told");
        assert!(tokio::time::timeout(soon, other).await.is_err());
        assert!(tokio::time::timeout(soon, h.taken_back(GUEST)).await.is_err());
    }

    fn diff_text(r: &SyncResp) -> &str {
        match r {
            SyncResp::Diff { text, .. } => text,
            other => panic!("{other:?}"),
        }
    }

    /// A read the cache can't answer needs one of the room's permits, and
    /// is `busy` without one; the same read again within the cache's time
    /// is answered from it, with or without a permit.
    #[tokio::test]
    async fn reads_past_the_permits_are_busy_and_repeats_come_from_the_cache() {
        let Some((_tmp, root)) = repo() else { return };
        let (_feed, h) = opened(&root);
        h.allow_copy(GUEST, true);
        let one = SyncReq::Diff { path: Some(b"a.txt".to_vec()) };
        let first = ask(&h, one.clone()).await;
        assert!(diff_text(&first).contains("+two"), "{first:?}");
        // Changed on disk (the index is as it was): the cache answers.
        std::fs::write(root.join("a.txt"), "three\n").unwrap();
        assert_eq!(ask(&h, one.clone()).await, first);
        assert!(matches!(ask(&h, SyncReq::Status).await, SyncResp::Status { .. }));

        // Every permit taken: what the cache has is served, the rest is busy.
        let held = h.reads.try_acquire_many(READS as u32).unwrap();
        assert_eq!(ask(&h, one.clone()).await, first);
        assert!(matches!(ask(&h, SyncReq::Status).await, SyncResp::Status { .. }));
        let busy = SyncResp::Refused(SyncRefusal::Busy);
        assert_eq!(ask(&h, SyncReq::Diff { path: None }).await, busy);
        assert_eq!(ask(&h, SyncReq::Diff { path: Some(b"nope".to_vec()) }).await, busy);
        drop(held);
        assert_eq!(
            ask(&h, SyncReq::Diff { path: Some(b"nope".to_vec()) }).await,
            SyncResp::Refused(SyncRefusal::NotChanged)
        );

        // Past the cache's time, made afresh.
        tokio::time::sleep(STATUS_CACHE + Duration::from_millis(100)).await;
        let held = h.reads.try_acquire_many(READS as u32).unwrap();
        assert_eq!(ask(&h, one.clone()).await, busy);
        assert_eq!(ask(&h, SyncReq::Status).await, busy);
        drop(held);
        assert!(diff_text(&ask(&h, one).await).contains("+three"));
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
        let many = (0..STATUS_ENTRIES_MAX + 10).map(|i| format!("bin/{i:05}").into_bytes().into()).collect();
        let d = coroh_git::Diff { text: "x".into(), truncated: false, binary: many, left_out: vec![], omitted: 0 };
        let resp = diff_resp(d);
        assert_eq!(resp.check(), Ok(()));
        match resp {
            SyncResp::Diff { binary, truncated, .. } => {
                assert!(truncated);
                assert_eq!(binary.len(), STATUS_ENTRIES_MAX);
            }
            other => panic!("{other:?}"),
        }
    }
}
