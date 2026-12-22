//! A guest's clone of the host's repository, for a guest whose session has
//! no checkout of it. The repository rules (where it may go, its fixed
//! `.git`, the staging folder and the one rename) are coroh-git's
//! [`coroh_git::clone`]; this is the daemon's side: the route's checks and
//! the job.
//!
//! - **Who may start one, and where.** `POST /v1/sync/clone` widens what
//!   this machine holds of the host's, so it needs the join's key (constant
//!   time; a join made without one never may) and a join the host let in by
//!   its person's press ([`GuestCtl::can_widen`]); the route checks both, the
//!   state and the body's shape, then [`start`] checks the rest in a fixed
//!   order (the grant, a running clone, a running fetch, a folder known to
//!   share the host's history, the place, what is at the folder, whether
//!   the room has room left under the size warning). Nothing is created before the last check passes. The folder is
//!   the one the caller names: this guest's own Claude, whose person the
//!   engine asks about the call.
//! - **The job is its own type in its own slot** ([`Fetcher::clone`]), so
//!   no reader of a fetch job can be handed a clone. One clone or one fetch
//!   at a time (the host takes one SYNC stream per guest): while a clone
//!   runs, `fetch_running` is set (the code reads answer their fixed
//!   sentence), a fetch start answers `clone_running`, and so does a clone
//!   into another folder (the same folder answers the running job). The job
//!   holds the SYNC lock like a fetch.
//! - **Steps.** `checking` (a guest whose own repository opened asks what
//!   it is to the host's once more: a folder that shares the host's history
//!   fetches instead, `same_repo`), `preparing` (the staging repository, under
//!   the room's lock), `waiting` (one `Fetch` with no haves and never the
//!   uncommitted snapshot: a header naming one is `bad_answer`; `not_allowed`
//!   at once when the host does not allow full clones, whose person that
//!   `Fetch` told), `receiving` (the fetch's own receive), `storing` (refused
//!   once the room ended or on a cancel, then the checkout and the one rename
//!   into place). An accepted pack counts for the room with the fetches'. The
//!   size warning ([`super::limit`]) holds for the pack as for a fetch's and
//!   for the files, counted before one is written ([`CloneFailure::Over`]).
//! - **A finished clone, or one of this room's found at the folder, is this
//!   join's code repository** ([`Fetcher::copy`]): while the session's own
//!   folder is not the host's repository, fetches go into it and offers come
//!   from it ([`super::fetch_guest::code_repo`]).
//! - **Nothing is left behind** by a failure, a cancel, a revoke, the room
//!   ending or the daemon stopping: the staging folder is deleted (off the
//!   async threads) before the job records its outcome, and the role's end
//!   waits for that. A finished clone is never deleted.
//! - **What anyone sees** of a clone (the route's answers, the job, state's
//!   `code.clone` and `code.copy`, the `clone` feed event) is the guest's own
//!   path, counts, hex ids and fixed codes and sentences ([`CloneFailure`]):
//!   no host text, no branch, no summary, and no frame, ever.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coroh_git::clone::{self, Begun, CloneError, CloneLayout, Look, Making};
use coroh_git::{ObjectId, RoomId};
use coroh_proto::SyncReq;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::feed::{Feed, event};
use super::fetch_guest::{
    Copy, FetchFailure, Fetcher, REVOKED_SETTLE, Relation, Xfer, after_job, oid, open_fetch, or_cancel, own_repo, receive,
    look_for_head, relate, relate_soon, room_id, stopped,
};
use super::guest_role::{GuestCtl, GuestState};
use super::limit::{Over, failure_json, wall_clock_message};

/// Why a copy was not made: a fixed code and sentence each, none carrying
/// a byte of the host's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloneFailure {
    JoinKey,
    Rejoin,
    BadRequest,
    WrongState,
    NotGranted,
    FetchRunning,
    SameRepo,
    CloneRunning,
    NotAllowed,
    BadFolder,
    NoParent,
    InRepo,
    OtherDisk,
    NotEmpty,
    ClonePlace,
    CloneBusy,
    Busy,
    Unavailable,
    /// It stopped at this person's size warning, or has more objects than
    /// any may.
    Over(Over),
    Collision,
    Revoked,
    Timeout,
    /// The ingest's or the checkout's wall clock, which hold at the default
    /// warning only.
    WallClock,
    Connection,
    BadAnswer,
    BadPack,
    LowDisk,
    Cancelled,
    Ended,
    Local,
}

impl CloneFailure {
    /// One failure of every code (the mod's `CLONE_SENTENCES` holds the same
    /// codes).
    #[cfg(test)]
    pub const ALL: [CloneFailure; 30] = [
        CloneFailure::JoinKey,
        CloneFailure::Rejoin,
        CloneFailure::BadRequest,
        CloneFailure::WrongState,
        CloneFailure::NotGranted,
        CloneFailure::FetchRunning,
        CloneFailure::SameRepo,
        CloneFailure::CloneRunning,
        CloneFailure::NotAllowed,
        CloneFailure::BadFolder,
        CloneFailure::NoParent,
        CloneFailure::InRepo,
        CloneFailure::OtherDisk,
        CloneFailure::NotEmpty,
        CloneFailure::ClonePlace,
        CloneFailure::CloneBusy,
        CloneFailure::Busy,
        CloneFailure::Unavailable,
        CloneFailure::Over(Over::RoomBytes { size: 0, kept: 1, threshold: 1 }),
        CloneFailure::Over(Over::HardObjects { offer: None, objects: u32::MAX }),
        CloneFailure::Collision,
        CloneFailure::Revoked,
        CloneFailure::Timeout,
        CloneFailure::Connection,
        CloneFailure::BadAnswer,
        CloneFailure::BadPack,
        CloneFailure::LowDisk,
        CloneFailure::Cancelled,
        CloneFailure::Ended,
        CloneFailure::Local,
    ];

    pub fn code(self) -> &'static str {
        match self {
            CloneFailure::JoinKey => "join_key",
            CloneFailure::Rejoin => "rejoin",
            CloneFailure::BadRequest => "bad_request",
            CloneFailure::WrongState => "wrong_state",
            CloneFailure::NotGranted => "not_granted",
            CloneFailure::FetchRunning => "fetch_running",
            CloneFailure::SameRepo => "same_repo",
            CloneFailure::CloneRunning => "clone_running",
            CloneFailure::NotAllowed => "not_allowed",
            CloneFailure::BadFolder => "bad_folder",
            CloneFailure::NoParent => "no_parent",
            CloneFailure::InRepo => "in_repo",
            CloneFailure::OtherDisk => "other_disk",
            CloneFailure::NotEmpty => "not_empty",
            CloneFailure::ClonePlace => "clone_place",
            CloneFailure::CloneBusy => "clone_busy",
            CloneFailure::Busy => "busy",
            CloneFailure::Unavailable => "unavailable",
            CloneFailure::Over(o) => o.code(),
            CloneFailure::Collision => "collision",
            CloneFailure::Revoked => "revoked",
            CloneFailure::Timeout | CloneFailure::WallClock => "timeout",
            CloneFailure::Connection => "connection",
            CloneFailure::BadAnswer => "bad_answer",
            CloneFailure::BadPack => "bad_pack",
            CloneFailure::LowDisk => "low_disk",
            CloneFailure::Cancelled => "cancelled",
            CloneFailure::Ended => "ended",
            CloneFailure::Local => "local",
        }
    }

    /// A fixed sentence (the mod's, without its advice). The mod shows its
    /// own sentence for the code, never this one.
    pub fn message(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            CloneFailure::Over(o) => return o.message().into(),
            CloneFailure::WallClock => return wall_clock_message(&CloneFailure::Timeout.message()).into(),
            CloneFailure::JoinKey => {
                "making a copy needs the key the join was made with; only the session that joined holds it; nothing was made"
            }
            CloneFailure::Rejoin => "the host let this join in without asking its person; nothing was made",
            CloneFailure::BadRequest => "data_dir: an absolute path with no . or .. part; nothing was made",
            CloneFailure::WrongState => "not in a room, or not let in yet; nothing was made",
            CloneFailure::NotGranted => "the host is not sharing its commits; nothing was made",
            CloneFailure::FetchRunning => "a fetch from the host is running; nothing was made",
            CloneFailure::SameRepo => {
                "this session's folder already shares history with the host's, so its commits can be fetched into it; nothing was made"
            }
            CloneFailure::CloneRunning => "a copy into another folder is still being made; nothing was made",
            CloneFailure::NotAllowed => "the host has not allowed full clones; nothing was made",
            CloneFailure::BadFolder => "folder: an absolute path with no . or .. part; nothing was made",
            CloneFailure::NoParent => "the folder's parent does not exist or is not a folder; nothing was made",
            CloneFailure::InRepo => "the folder is inside a git repository; nothing was made",
            CloneFailure::OtherDisk => "the folder is on another disk than coroh's data folder; nothing was made",
            CloneFailure::NotEmpty => "the folder exists and is not empty; nothing was made",
            CloneFailure::ClonePlace => {
                "coroh's data folder is inside a git repository or is not a plain folder; nothing was made"
            }
            CloneFailure::CloneBusy => "another coroh is making this copy; nothing was made",
            CloneFailure::Busy => "the host is busy; try again shortly",
            CloneFailure::Unavailable => "the host's repository can't share its commits right now; nothing was made",
            CloneFailure::Collision => "the host's code has file names this file system cannot tell apart; nothing was made",
            CloneFailure::Revoked => "the host stopped the copy; nothing was made",
            CloneFailure::Timeout => "the link to the host was too slow, or the copy took too long; nothing was made",
            CloneFailure::Connection => "the connection to the host failed during the copy; nothing was made",
            CloneFailure::BadAnswer => "the host sent an answer outside the protocol's bounds; nothing was made",
            CloneFailure::BadPack => "the host sent a pack that failed coroh's checks; nothing was made",
            CloneFailure::LowDisk => "there is not enough free disk space for the copy; nothing was made",
            CloneFailure::Cancelled => "the copy was cancelled; nothing was made",
            CloneFailure::Ended => "the room ended during the copy; nothing was made",
            CloneFailure::Local => "the copy failed on this machine (its folder or disk); nothing was made",
        })
    }

    /// `error` of a job or a refused start.
    pub fn json(self) -> Value {
        let (over, late) = match self {
            CloneFailure::Over(o) => (Some(o), false),
            f => (None, matches!(f, CloneFailure::WallClock)),
        };
        failure_json(self.code(), &self.message(), over, late)
    }

    /// The HTTP status of a refused start.
    pub fn status(self) -> u16 {
        match self {
            CloneFailure::JoinKey | CloneFailure::Rejoin => 403,
            CloneFailure::BadRequest | CloneFailure::BadFolder => 400,
            CloneFailure::Busy => 503,
            CloneFailure::Timeout | CloneFailure::Connection | CloneFailure::BadAnswer | CloneFailure::BadPack => 502,
            CloneFailure::Local => 500,
            _ => 409,
        }
    }
}

impl From<FetchFailure> for CloneFailure {
    fn from(f: FetchFailure) -> Self {
        match f {
            FetchFailure::NotJoined => CloneFailure::WrongState,
            FetchFailure::NotGranted => CloneFailure::NotGranted,
            FetchFailure::NotSame => CloneFailure::NotAllowed,
            FetchFailure::Busy => CloneFailure::Busy,
            FetchFailure::Unavailable => CloneFailure::Unavailable,
            FetchFailure::Over(o) => CloneFailure::Over(o),
            FetchFailure::Revoked => CloneFailure::Revoked,
            FetchFailure::Timeout => CloneFailure::Timeout,
            FetchFailure::WallClock => CloneFailure::WallClock,
            FetchFailure::Connection => CloneFailure::Connection,
            FetchFailure::BadAnswer => CloneFailure::BadAnswer,
            FetchFailure::BadPack => CloneFailure::BadPack,
            FetchFailure::LowDisk => CloneFailure::LowDisk,
            FetchFailure::Cancelled => CloneFailure::Cancelled,
            FetchFailure::Ended => CloneFailure::Ended,
            // The staging repository is new and full: none of these can
            // be its state; and a copy never runs beside a fetch.
            FetchFailure::NoRepository
            | FetchFailure::Shallow
            | FetchFailure::Partial
            | FetchFailure::DifferentRepo
            | FetchFailure::CloneRunning
            | FetchFailure::Local => CloneFailure::Local,
        }
    }
}

impl From<CloneError> for CloneFailure {
    fn from(e: CloneError) -> Self {
        match e {
            CloneError::Place => CloneFailure::ClonePlace,
            CloneError::Busy => CloneFailure::CloneBusy,
            CloneError::BadFolder => CloneFailure::BadFolder,
            CloneError::NoParent => CloneFailure::NoParent,
            CloneError::InRepo => CloneFailure::InRepo,
            CloneError::OtherDisk => CloneFailure::OtherDisk,
            CloneError::NotEmpty => CloneFailure::NotEmpty,
            CloneError::LowDisk => CloneFailure::LowDisk,
            CloneError::TreeTooBig { over, size, threshold } => CloneFailure::Over(Over::Tree { over, size, threshold }),
            // A small pack whose trees name each other over and over.
            CloneError::TreeWithoutEnd => CloneFailure::BadPack,
            CloneError::Collision => CloneFailure::Collision,
            CloneError::Cancelled => CloneFailure::Cancelled,
            CloneError::Timeout => CloneFailure::WallClock,
            // Their text can name a path of the host's tree: logged by
            // kind only.
            CloneError::Io(e) => {
                tracing::warn!(kind = ?e.kind(), "the copy failed on this machine");
                CloneFailure::Local
            }
            CloneError::Git(_) => {
                tracing::warn!("the copy failed on this machine (a repository error)");
                CloneFailure::Local
            }
        }
    }
}

/// A finished copy, as the job shows it.
#[derive(Clone, Debug)]
struct Done {
    path: PathBuf,
    tip: ObjectId,
    /// Files written and their bytes (`None`: another run made it).
    files: Option<(u64, u64)>,
}

struct CloneState {
    phase: &'static str,
    outcome: Option<Result<Done, CloneFailure>>,
}

/// One copy.
pub(crate) struct CloneJob {
    pub id: u64,
    /// The transfer: cancel, interrupt, bytes received (shared code with a
    /// fetch).
    pub(super) xfer: Arc<Xfer>,
    /// Where the clone goes.
    path: PathBuf,
    done_tx: watch::Sender<bool>,
    state: Mutex<CloneState>,
}

impl CloneJob {
    fn new(id: u64, path: PathBuf, xfer: Xfer) -> Self {
        CloneJob {
            id,
            xfer: Arc::new(xfer),
            path,
            done_tx: watch::channel(false).0,
            state: Mutex::new(CloneState { phase: "starting", outcome: None }),
        }
    }

    fn phase(&self, p: &'static str) {
        self.state.lock().unwrap().phase = p;
    }

    pub fn running(&self) -> bool {
        self.state.lock().unwrap().outcome.is_none()
    }

    /// Until the job has finished, or `d` passed.
    pub async fn wait(&self, d: Duration) {
        let mut rx = self.done_tx.subscribe();
        let _ = tokio::time::timeout(d, rx.wait_for(|done| *done)).await;
    }

    /// `code.clone` in `/v1/state` and `GET /v1/sync/clone`: `{id, state,
    /// phase, path, tip?, files?, disk_bytes?, error?}` and
    /// [`Xfer::sizes`].
    pub fn json(&self) -> Value {
        let st = self.state.lock().unwrap();
        let mut v = json!({
            "id": self.id,
            "state": match &st.outcome { None => "running", Some(Ok(_)) => "done", Some(Err(_)) => "failed" },
            "phase": st.phase,
            "path": self.path,
        });
        self.xfer.sizes(&mut v, matches!(&st.outcome, Some(Ok(d)) if d.files.is_some()));
        match &st.outcome {
            Some(Ok(d)) => {
                v["path"] = json!(d.path);
                v["tip"] = json!(d.tip.to_string());
                v["files"] = json!(d.files.map(|f| f.0));
                v["disk_bytes"] = json!(d.files.map(|f| f.1));
            }
            Some(Err(f)) => v["error"] = f.json(),
            None => {}
        }
        v
    }
}

/// What a start found.
pub(crate) enum Started {
    /// A clone into this folder is running already.
    Running(Arc<CloneJob>),
    /// A clone this room made is at the folder: never made again.
    Exists { path: PathBuf, tip: ObjectId },
    /// A new clone started.
    New(Arc<CloneJob>),
}

/// The checks after the route's (key, state, press, body), in order, and
/// the job's start. Holds the fetch slot, then the clone slot, from the
/// first look at either until its own is filled.
pub(crate) async fn start(ctl: &GuestCtl, data_dir: &Path, folder: &Path) -> Result<Started, CloneFailure> {
    let f = ctl.fetch.clone();
    // The place and what is at the folder are read first, off the async
    // threads (it is file-system work up to the root) and with no slot
    // locked; the answer is used at its turn below. `begin` reads both
    // again under the room's lock before anything is made.
    let room = room_id(ctl).ok_or(CloneFailure::Local)?;
    let (d, to, r, limits) = (data_dir.to_path_buf(), folder.to_path_buf(), room.clone(), f.cfg.clone.clone());
    let (layout, looked) = tokio::task::spawn_blocking(move || {
        let layout = CloneLayout::to(&d, &r, &to)?;
        let looked = clone::look(&layout, &limits).map(|l| match l {
            Look::Free { .. } => None,
            Look::Made(m) => Some((m.tip, open(&layout.path, &r, m.tip))),
        });
        Ok::<_, CloneError>((layout, looked))
    })
    .await
    .map_err(|_| CloneFailure::Local)?
    .map_or_else(|e| (None, Err(e)), |(l, looked)| (Some(l), looked));

    let fetch = f.job.lock().unwrap();
    let mut slot = f.clone.lock().unwrap();
    let same = {
        let m = ctl.mirror.lock().unwrap();
        if m.state != GuestState::Joined {
            return Err(CloneFailure::WrongState);
        }
        if !m.code.grant.commits {
            return Err(CloneFailure::NotGranted);
        }
        m.same_repo
    };
    if let Some(j) = slot.as_ref().filter(|j| j.running()) {
        return match &layout {
            Some(l) if l.path == j.path => Ok(Started::Running(j.clone())),
            _ => Err(CloneFailure::CloneRunning),
        };
    }
    if fetch.as_ref().is_some_and(|j| j.running()) {
        return Err(CloneFailure::FetchRunning);
    }
    // A shallow or partial folder can't be fetched into: it may clone.
    if same == Some(Relation::Same) && own_repo(ctl).is_ok() {
        return Err(CloneFailure::SameRepo);
    }
    let found = looked?;
    let layout = layout.expect("BUG: a place looked at has a layout");
    if let Some((tip, copy)) = found {
        // An earlier run's: its tip is something to name.
        let known = match copy {
            Some(c) => !f.found_copy(c, &ctl.mirror),
            None => true,
        };
        f.feed.push(event("clone", done_event(&layout.path, tip, None)));
        if !known && same != Some(Relation::Copy) {
            relate_soon(ctl);
        }
        if !known {
            // After an `Info` being answered now, which may not have seen
            // the clone.
            let ctl = ctl.clone();
            tokio::spawn(async move {
                let _one = ctl.sync_lock.lock().await;
                look_for_head(&ctl).await;
            });
        }
        return Ok(Started::Exists { path: layout.path, tip });
    }
    let limit = f.limit.get();
    f.room_full(limit)?;
    let xfer = Xfer::new(limit, f.kept.load(Ordering::SeqCst));
    let job = Arc::new(CloneJob::new(f.next_id.fetch_add(1, Ordering::Relaxed), layout.path.clone(), xfer));
    *slot = Some(job.clone());
    drop(slot);
    drop(fetch);
    ctl.fetch_running.store(true, Ordering::SeqCst);
    f.feed.push(event("clone", json!({ "id": job.id, "state": "running" })));
    tokio::spawn(run(ctl.clone(), job.clone(), layout));
    Ok(Started::New(job))
}

/// `room`'s clone at `path`, opened to fetch into and offer from
/// (blocking). `None` (logged) when it does not open: the clone stays, and
/// a later call for the same folder tries again.
fn open(path: &Path, room: &RoomId, tip: ObjectId) -> Option<Copy> {
    match clone::open_copy(path, room) {
        Ok(Some(repo)) => {
            let refs = repo.fetched_refs(room).unwrap_or_default();
            let fetched = (oid(refs.host.unwrap_or(tip)), refs.host_wip.map(oid));
            Some(Copy { path: path.to_path_buf(), tip: oid(tip), fetched, repo: Arc::new(repo) })
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(code = e.code(), "opening the clone just made or found");
            None
        }
    }
}

/// The `clone` event of a clone that is there.
fn done_event(path: &Path, tip: ObjectId, files: Option<u64>) -> Value {
    json!({ "state": "done", "path": path, "tip": tip.to_string(), "files": files })
}

/// Cancel the running copy; `false` if none was running.
pub(crate) fn cancel(ctl: &GuestCtl) -> bool {
    match ctl.fetch.current_clone().filter(|j| j.running()) {
        Some(j) => {
            j.xfer.cancel();
            true
        }
        None => false,
    }
}

async fn run(ctl: GuestCtl, job: Arc<CloneJob>, layout: CloneLayout) {
    let f = ctl.fetch.clone();
    let work = async {
        let mut making = None;
        let r = steps(&ctl, &job, &layout, &mut making).await;
        // The staging folder goes before the outcome is recorded, off the
        // async threads, so whoever waits for the job (the role's end)
        // finds it gone.
        if let Some(m) = making.take() {
            let _ = tokio::task::spawn_blocking(move || drop(m)).await;
        }
        if r.is_ok() {
            look_for_head(&ctl).await;
        }
        match r {
            Err(CloneFailure::Revoked) => {
                let _ = tokio::time::timeout(REVOKED_SETTLE, job.xfer.cancelled()).await;
                Err(if job.xfer.interrupted() { stopped(&f).into() } else { CloneFailure::Revoked })
            }
            r => r.map_err(|e| settle(&f, &job, e)),
        }
    };
    drive(job.clone(), ctl.fetch_running.clone(), f.feed.clone(), work).await;
    after_job(&ctl);
}

/// A cancel that raced a failure reports the cancel (or the room's end).
fn settle(f: &Fetcher, job: &CloneJob, e: CloneFailure) -> CloneFailure {
    let stoppable = matches!(e, CloneFailure::Cancelled | CloneFailure::Connection | CloneFailure::Timeout);
    if stoppable && job.xfer.interrupted() { stopped(f).into() } else { e }
}

async fn steps(
    ctl: &GuestCtl,
    job: &Arc<CloneJob>,
    layout: &CloneLayout,
    making: &mut Option<Box<Making>>,
) -> Result<Done, CloneFailure> {
    let f = ctl.fetch.clone();
    let t = f.timing;
    let xfer = job.xfer.clone();
    let _one = or_cancel(&xfer, async { Ok(ctl.sync_lock.lock().await) }).await?;

    // A folder that shares the host's history fetches instead. Only a
    // repository that opened asks (no `Info` otherwise).
    job.phase("checking");
    if own_repo(ctl).is_ok() && or_cancel(&xfer, relate(ctl, t)).await? == Relation::Same {
        return Err(CloneFailure::SameRepo);
    }

    job.phase("preparing");
    let (l, limits) = (layout.clone(), xfer.limit.clone_tree(&f.cfg.clone));
    let begun = tokio::task::spawn_blocking(move || clone::begin(&l, &limits))
        .await
        .map_err(|_| CloneFailure::Local)??;
    match begun {
        Begun::Making(m) => *making = Some(m),
        // Another run made it meanwhile.
        Begun::Existing(m) => {
            let (l, tip) = (layout.clone(), m.tip);
            let copy = tokio::task::spawn_blocking(move || open(&l.path, l.room(), tip)).await.ok().flatten();
            if let Some(c) = copy {
                f.found_copy(c, &ctl.mirror);
            }
            return Ok(Done { path: layout.path.clone(), tip, files: None });
        }
    }
    if xfer.interrupted() {
        return Err(CloneFailure::Cancelled);
    }

    // The host's HEAD with its whole history, never the snapshot.
    job.phase("waiting");
    let req = SyncReq::Fetch { haves: vec![], uncommitted: false };
    let (call, pack) = or_cancel(&xfer, open_fetch(ctl, &f.cfg, t, &req, false)).await?;
    if pack.wip.is_some() {
        // `open_fetch` refuses a snapshot not asked for; never reached.
        drop(call);
        return Err(CloneFailure::BadAnswer);
    }

    job.phase("receiving");
    let m = making.take().expect("BUG: preparing left the staging repository");
    let (m, q) = receive(&f, &xfer, m, call, &pack).await?;

    // Only now is the copy written and moved into place: not after the
    // room ended or a cancel.
    job.phase("storing");
    let f2 = f.clone();
    let x2 = xfer.clone();
    let (room, mirror) = (layout.room().clone(), ctl.mirror.clone());
    let made = tokio::task::spawn_blocking(move || {
        let refs = f2.refs.lock().unwrap_or_else(|e| e.into_inner());
        let refused = if refs.ended {
            Some(CloneFailure::Ended)
        } else if x2.interrupted() {
            Some(CloneFailure::Cancelled)
        } else {
            None
        };
        if let Some(r) = refused {
            // The refs first (the room's end waits on them), then the
            // pack's quarantine, then the staging folder.
            drop(refs);
            drop(q);
            drop(m);
            return Err(r);
        }
        let made = m.try_finish(q, &x2.interrupt);
        if let Ok(m) = &made {
            if let Some(c) = open(&m.path, &room, m.tip) {
                f2.found_copy(c, &mirror);
            }
            x2.keep(&f2);
        }
        drop(refs);
        // A failed copy's staging folder is deleted with the refs let go.
        made.map_err(|(e, m)| {
            drop(m);
            CloneFailure::from(e)
        })
    })
    .await
    .map_err(|_| CloneFailure::Local)??;
    Ok(Done { path: made.path, tip: made.tip, files: Some((made.files, made.bytes)) })
}

/// Run a copy's work and record how it ended: the outcome, the flag reads
/// check, the `clone` feed event and the wake-up for waiters. If the work
/// panics (or its task is dropped), a guard records `local` instead, so the
/// job never stays running and reads never answer `fetch_running` for good.
async fn drive(
    job: Arc<CloneJob>,
    running: Arc<AtomicBool>,
    feed: Arc<Feed>,
    work: impl std::future::Future<Output = Result<Done, CloneFailure>>,
) {
    let unfinished = Unfinished { job: &job, running: &running, feed: &feed };
    let outcome = work.await;
    finish(&job, &running, &feed, outcome);
    drop(unfinished);
}

/// Records a `local` failure for a job left with no outcome when dropped.
struct Unfinished<'a> {
    job: &'a CloneJob,
    running: &'a AtomicBool,
    feed: &'a Feed,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        let open = self.job.state.lock().map(|st| st.outcome.is_none()).unwrap_or(true);
        if open {
            tracing::error!("the copy job stopped without an outcome (a bug); it is recorded as a local failure");
            finish(self.job, self.running, self.feed, Err(CloneFailure::Local));
        }
    }
}

/// Record a job's outcome (once: a job that already has one is left alone).
fn finish(job: &CloneJob, running: &AtomicBool, feed: &Feed, outcome: Result<Done, CloneFailure>) {
    let mut ev = match &outcome {
        Ok(d) => done_event(&d.path, d.tip, d.files.map(|f| f.0)),
        Err(e) => {
            tracing::info!(code = e.code(), "the copy of the host's code failed");
            // The error's numbers, for the person; its sentence is in state.
            let mut ev = e.json();
            ev.as_object_mut().expect("an object").remove("message");
            ev["state"] = json!("failed");
            ev
        }
    };
    ev["id"] = json!(job.id);
    {
        let mut st = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.outcome.is_some() {
            return;
        }
        st.phase = "finished";
        st.outcome = Some(outcome);
    }
    running.store(false, Ordering::SeqCst);
    feed.push(event("clone", ev));
    job.done_tx.send_replace(true);
}

/// How long the role's end waits for a running copy to delete its staging
/// folder.
pub(crate) const END_WAIT: Duration = Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::limit::Limit;

    fn job(id: u64, path: &str) -> CloneJob {
        CloneJob::new(id, PathBuf::from(path), Xfer::new(Limit::Default, 0))
    }

    #[tokio::test]
    async fn a_copy_whose_work_panics_still_finishes_as_local() {
        let job = Arc::new(job(3, "/work/copy"));
        let running = Arc::new(AtomicBool::new(true));
        let feed = Arc::new(Feed::new(super::super::feed::Limits::default()));
        let t = tokio::spawn(drive(job.clone(), running.clone(), feed.clone(), async {
            tokio::task::yield_now().await;
            panic!("a bug in the copy");
        }));
        assert!(t.await.unwrap_err().is_panic());
        assert!(!job.running(), "the job has an outcome");
        assert!(!running.load(Ordering::SeqCst), "reads stop answering fetch_running");
        let v = job.json();
        assert_eq!((v["state"].as_str(), v["error"]["code"].as_str()), (Some("failed"), Some("local")), "{v}");
        assert_eq!(v["phase"], "finished");
        assert_eq!(v["path"], "/work/copy");
        tokio::time::timeout(Duration::from_secs(1), job.wait(Duration::from_secs(5))).await.expect("waiters are woken");
        let (events, _) = feed.poll(Some(0), Duration::ZERO).await;
        let events: Value = serde_json::from_str(&events).unwrap();
        let last = events["events"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((last["t"].as_str(), last["state"].as_str(), last["code"].as_str()), (Some("clone"), Some("failed"), Some("local")), "{last}");
    }

    #[tokio::test]
    async fn a_copy_records_one_outcome_only() {
        let job = job(1, "/p");
        let running = AtomicBool::new(true);
        let feed = Feed::new(super::super::feed::Limits::default());
        finish(&job, &running, &feed, Err(CloneFailure::Cancelled));
        running.store(true, Ordering::SeqCst);
        finish(&job, &running, &feed, Err(CloneFailure::Local));
        assert_eq!(job.json()["error"]["code"], "cancelled");
        assert_eq!(feed.newest(), 1, "one event");
    }

    #[test]
    fn codes_are_fixed_unique_and_their_sentences_say_nothing_was_made() {
        let mut seen = std::collections::HashSet::new();
        for f in CloneFailure::ALL {
            assert!(seen.insert(f.code()), "{} twice", f.code());
            assert!(f.code().bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{}", f.code());
            let m = f.message();
            assert!(m.is_ascii() && !m.contains("<coroh") && !m.contains('\n'), "{m}");
            match f {
                CloneFailure::Busy => {}
                CloneFailure::Over(_) => assert!(m.contains(". Nothing was kept. "), "{m}"),
                _ => assert!(m.ends_with("nothing was made"), "{}: {m}", f.code()),
            }
        }
        assert_eq!(seen.len(), CloneFailure::ALL.len());
    }

    /// The mod's `CLONE_SENTENCES` (plugin/coroh/hooks/clone.ts) has a
    /// sentence for every code a copy can answer, and no other, but
    /// `bad_request` (the mod never sends a malformed body).
    #[test]
    fn the_mods_clone_sentences_are_pinned_to_these_codes() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh/hooks/clone.ts");
        let src = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let start = src.find("export const CLONE_SENTENCES").expect("CLONE_SENTENCES in clone.ts");
        let body = &src[start..];
        let body = &body[body.find('{').expect("its table") + 1..];
        let body = &body[..body.find("\n}").expect("the table's end")];
        let mut keys: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter_map(|l| l.split_once(':').map(|(k, _)| k.trim()))
            .filter(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .collect();
        keys.sort();
        let mut ours: Vec<&str> = CloneFailure::ALL.iter().map(|f| f.code()).filter(|c| *c != "bad_request").collect();
        ours.sort();
        assert_eq!(keys, ours, "clone.ts's CLONE_SENTENCES against CloneFailure");
    }

    #[test]
    fn a_done_job_shows_only_the_guests_own_values() {
        let job = job(9, "/work/copy");
        let tip = ObjectId::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap();
        let running = AtomicBool::new(true);
        let feed = Feed::new(super::super::feed::Limits::default());
        let done = Done { path: PathBuf::from("/work/copy"), tip, files: Some((3, 40)) };
        finish(&job, &running, &feed, Ok(done));
        let v = job.json();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["bytes", "disk_bytes", "files", "id", "objects", "path", "phase", "received", "room_bytes", "state", "tip"], "{v}");
        assert_eq!(v["tip"], "0123456789abcdef0123456789abcdef01234567");
    }
}
