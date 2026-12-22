//! A guest's own copy of the host's committed code, for a guest whose
//! session has no repository to fetch into (plan "the guest with no
//! folder", NF-2). The repository rules (where the copy goes, its fixed
//! `.git`, what is left out of the checkout, the staging folder and the
//! one rename) are coroh-git's [`coroh_git::clone`]; this is the daemon's
//! side: the route's checks and the job.
//!
//! - **Who may start one.** `POST /v1/sync/clone` widens what this machine
//!   holds of the host's, so it needs the join's key (constant time; a join
//!   made without one never may) and a join the host let in by its person's
//!   press ([`GuestCtl::can_widen`]); the route checks both, the state and
//!   the body's shape, then [`start`] checks the rest in a fixed order
//!   (the grant, a running copy, a running fetch, a folder known to share
//!   the host's history, the place, what is at the path, the room's
//!   budget). Nothing is created before the last check passes, and the
//!   first step (`dry`) never creates anything. The path is derived from
//!   the data folder and the room only.
//! - **The job is its own type in its own slot** ([`Fetcher::clone`]), so
//!   no reader of a fetch job can be handed a copy. One copy or one fetch at
//!   a time (the host takes one SYNC stream per guest): while a copy runs,
//!   `fetch_running` is set (the code reads answer their fixed sentence)
//!   and a fetch start answers `clone_running`. The job holds the SYNC lock
//!   like a fetch.
//! - **Steps.** `checking` (a guest whose own repository opened asks what
//!   it is to the host's once more: a folder that shares the host's history
//!   fetches instead, `same_repo`), `preparing` (the staging repository, under the room's
//!   lock), `waiting` (one `Fetch` with no haves and never the uncommitted
//!   snapshot: a header naming one is `bad_answer`), `asking_host` (only when
//!   the host answers `not_same`: that `Fetch` told its person this guest
//!   asks for a copy, and it is sent again every [`FetchConfig::ask_every`]
//!   until they allow it, they say no (`copy_denied`), a cancel, or [`FetchConfig::ask_wait`], which
//!   fails as `not_same`; entering and leaving it is a `clone` feed event),
//!   `receiving` (the
//!   fetch's own receive, byte cap the smaller of the pack cap and what the
//!   room may still keep), `storing` (refused once the room ended or on a
//!   cancel, then the checkout and the one rename into place). An accepted
//!   pack counts against the room's budget, shared with fetches.
//! - **Nothing is left behind** by a failure, a cancel, a revoke, the room
//!   ending or the daemon stopping: the staging folder is deleted (off the
//!   async threads) before the job records its outcome, and the role's end
//!   waits for that. A finished copy is never deleted or changed.
//! - **What anyone sees** of a copy (the route's answers, the job, state's
//!   `code.clone`, the `clone` feed event) is the guest's own path, counts,
//!   hex ids and fixed codes and sentences ([`CloneFailure`]): no host
//!   text, no branch, no summary, and no frame, ever.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coroh_git::clone::{self, Begun, CloneError, CloneLayout, Look, Making};
use coroh_git::ObjectId;
use coroh_proto::SyncReq;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::feed::{Feed, event};
use super::fetch_guest::{
    FetchFailure, Fetcher, REVOKED_SETTLE, Relation, Xfer, after_job, oid, open_fetch, or_cancel, receive, relate,
    relate_soon, repo_of, room_id, stopped,
};
#[cfg(doc)]
use super::fetch_guest::FetchConfig;
use super::guest_role::{GuestCtl, GuestState};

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
    NotSame,
    CopyDenied,
    ClonePlace,
    Exists,
    CloneBusy,
    RoomLimit,
    Busy,
    Unavailable,
    TooBig,
    TreeTooBig,
    OddNames,
    Collision,
    Revoked,
    Timeout,
    Connection,
    BadAnswer,
    BadPack,
    LowDisk,
    Cancelled,
    Ended,
    Local,
}

impl CloneFailure {
    /// Every failure, in the order the plan lists them (the mod's
    /// `CLONE_SENTENCES` holds the same codes).
    #[cfg(test)]
    pub const ALL: [CloneFailure; 28] = [
        CloneFailure::JoinKey,
        CloneFailure::Rejoin,
        CloneFailure::BadRequest,
        CloneFailure::WrongState,
        CloneFailure::NotGranted,
        CloneFailure::FetchRunning,
        CloneFailure::SameRepo,
        CloneFailure::NotSame,
        CloneFailure::CopyDenied,
        CloneFailure::ClonePlace,
        CloneFailure::Exists,
        CloneFailure::CloneBusy,
        CloneFailure::RoomLimit,
        CloneFailure::Busy,
        CloneFailure::Unavailable,
        CloneFailure::TooBig,
        CloneFailure::TreeTooBig,
        CloneFailure::OddNames,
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
            CloneFailure::NotSame => "not_same",
            CloneFailure::CopyDenied => "copy_denied",
            CloneFailure::ClonePlace => "clone_place",
            CloneFailure::Exists => "exists",
            CloneFailure::CloneBusy => "clone_busy",
            CloneFailure::RoomLimit => "room_limit",
            CloneFailure::Busy => "busy",
            CloneFailure::Unavailable => "unavailable",
            CloneFailure::TooBig => "too_big",
            CloneFailure::TreeTooBig => "tree_too_big",
            CloneFailure::OddNames => "odd_names",
            CloneFailure::Collision => "collision",
            CloneFailure::Revoked => "revoked",
            CloneFailure::Timeout => "timeout",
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
    pub fn message(self) -> &'static str {
        match self {
            CloneFailure::JoinKey => {
                "making a copy needs the key the join was made with; only the session that joined holds it; nothing was made"
            }
            CloneFailure::Rejoin => "the host let this join in without asking its person; nothing was made",
            CloneFailure::BadRequest => {
                "data_dir: an absolute path with no . or .. part; dry: true or false; nothing was made"
            }
            CloneFailure::WrongState => "not in a room, or not let in yet; nothing was made",
            CloneFailure::NotGranted => "the host is not sharing its commits; nothing was made",
            CloneFailure::FetchRunning => "a fetch from the host is running; nothing was made",
            CloneFailure::SameRepo => {
                "this session's folder already shares history with the host's, so its commits can be fetched into it; nothing was made"
            }
            CloneFailure::NotSame => "the host has not allowed a full copy; nothing was made",
            CloneFailure::CopyDenied => "the host said no to a full copy; nothing was made",
            CloneFailure::ClonePlace => {
                "coroh's data folder is inside a git repository or is not a plain folder; nothing was made"
            }
            CloneFailure::Exists => {
                "something that is not a copy coroh made for this room is already where the copy would go; coroh did not touch it"
            }
            CloneFailure::CloneBusy => "another coroh is making this copy; nothing was made",
            CloneFailure::RoomLimit => {
                "this room's fetches have already kept as much on disk as coroh allows for one room; nothing was made"
            }
            CloneFailure::Busy => "the host is busy; try again shortly",
            CloneFailure::Unavailable => "the host's repository can't share its commits right now; nothing was made",
            CloneFailure::TooBig => "the host's history is over coroh's pack bounds (512 MiB); nothing was made",
            CloneFailure::TreeTooBig => {
                "the host's files are more than coroh writes out (2 GiB, 200,000 files or 200,000 folders); nothing was made"
            }
            CloneFailure::OddNames => {
                "the host's code has files whose names imitate files Claude Code loads by itself; nothing was made"
            }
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
        }
    }

    /// The HTTP status of a refused start.
    pub fn status(self) -> u16 {
        match self {
            CloneFailure::JoinKey | CloneFailure::Rejoin => 403,
            CloneFailure::BadRequest => 400,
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
            FetchFailure::NotSame => CloneFailure::NotSame,
            FetchFailure::CopyDenied => CloneFailure::CopyDenied,
            FetchFailure::Busy => CloneFailure::Busy,
            FetchFailure::Unavailable => CloneFailure::Unavailable,
            FetchFailure::TooBig => CloneFailure::TooBig,
            FetchFailure::RoomLimit => CloneFailure::RoomLimit,
            FetchFailure::Revoked => CloneFailure::Revoked,
            FetchFailure::Timeout => CloneFailure::Timeout,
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
            CloneError::Exists => CloneFailure::Exists,
            CloneError::LowDisk => CloneFailure::LowDisk,
            CloneError::TreeTooBig => CloneFailure::TreeTooBig,
            CloneError::OddNames => CloneFailure::OddNames,
            CloneError::Collision => CloneFailure::Collision,
            CloneError::Cancelled => CloneFailure::Cancelled,
            CloneError::Timeout => CloneFailure::Timeout,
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
    /// Objects in the pack it was made from (`None`: another run made it).
    objects: Option<u32>,
    withheld: u64,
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
    /// The derived path.
    path: PathBuf,
    done_tx: watch::Sender<bool>,
    state: Mutex<CloneState>,
}

impl CloneJob {
    fn new(id: u64, path: PathBuf) -> Self {
        CloneJob {
            id,
            xfer: Arc::new(Xfer::new()),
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

    /// The code of a failed job.
    fn failed(&self) -> Option<&'static str> {
        match &self.state.lock().unwrap().outcome {
            Some(Err(f)) => Some(f.code()),
            _ => None,
        }
    }

    /// Until the job has finished, or `d` passed.
    pub async fn wait(&self, d: Duration) {
        let mut rx = self.done_tx.subscribe();
        let _ = tokio::time::timeout(d, rx.wait_for(|done| *done)).await;
    }

    /// `code.clone` in `/v1/state` and `GET /v1/sync/clone`: `{id, state,
    /// phase, received, path, tip?, objects?, withheld?, error?}`.
    pub fn json(&self) -> Value {
        let st = self.state.lock().unwrap();
        let mut v = json!({
            "id": self.id,
            "state": match &st.outcome { None => "running", Some(Ok(_)) => "done", Some(Err(_)) => "failed" },
            "phase": st.phase,
            "received": self.xfer.received(),
            "path": self.path,
        });
        match &st.outcome {
            Some(Ok(d)) => {
                v["path"] = json!(d.path);
                v["tip"] = json!(d.tip.to_string());
                v["objects"] = json!(d.objects);
                v["withheld"] = json!(d.withheld);
            }
            Some(Err(f)) => v["error"] = json!({ "code": f.code(), "message": f.message() }),
            None => {}
        }
        v
    }
}

/// What a start found.
pub(crate) enum Started {
    /// A copy is running (the first step: `{running: true, path}`; the
    /// second: 202 with `new: false`).
    Running(Arc<CloneJob>),
    /// A copy this room made is at the path: never made again.
    Exists { path: PathBuf, tip: ObjectId, withheld: u64 },
    /// The first step: nothing is there, nothing was made.
    Free { path: PathBuf, last_error: Option<&'static str> },
    /// A new copy started.
    New(Arc<CloneJob>),
}

/// The checks after the route's (key, state, press, body), in order, and
/// the job's start unless `dry`. Holds the fetch slot, then the copy slot,
/// from the first look at either until its own is filled.
pub(crate) async fn start(ctl: &GuestCtl, data_dir: &Path, dry: bool) -> Result<Started, CloneFailure> {
    // The place and what is at the path are read first, off the async
    // threads (it is file-system work up to the root) and with no slot
    // locked; the answer is used at its turn below. `begin` reads both
    // again under the room's lock before anything is made.
    let looked = match room_id(ctl) {
        None => Err(CloneFailure::Local),
        Some(room) => {
            let d = data_dir.to_path_buf();
            tokio::task::spawn_blocking(move || -> Result<(CloneLayout, Look), CloneFailure> {
                let layout = CloneLayout::derive(&d, &room)?;
                let look = clone::look(&layout)?;
                Ok((layout, look))
            })
            .await
            .unwrap_or(Err(CloneFailure::Local))
        }
    };
    let f = ctl.fetch.clone();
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
        return Ok(Started::Running(j.clone()));
    }
    if fetch.as_ref().is_some_and(|j| j.running()) {
        return Err(CloneFailure::FetchRunning);
    }
    // A shallow or partial folder can't be fetched into: it may copy.
    if same == Some(Relation::Same) && repo_of(ctl).is_ok() {
        return Err(CloneFailure::SameRepo);
    }
    let (layout, look) = looked?;
    match look {
        Look::Free => {}
        Look::Made(m) => {
            // An earlier session's copy: its tip is something to name.
            let known = f.copy_tip.lock().unwrap().replace(oid(m.tip));
            if known.is_none() && same != Some(Relation::Copy) {
                relate_soon(ctl);
            }
            return Ok(Started::Exists { path: layout.path, tip: m.tip, withheld: m.withheld });
        }
        Look::Foreign => return Err(CloneFailure::Exists),
    }
    if f.room_left() == 0 {
        return Err(CloneFailure::RoomLimit);
    }
    if dry {
        let last_error = slot.as_ref().and_then(|j| j.failed());
        return Ok(Started::Free { path: layout.path, last_error });
    }
    let job = Arc::new(CloneJob::new(f.next_id.fetch_add(1, Ordering::Relaxed), layout.path.clone()));
    *slot = Some(job.clone());
    drop(slot);
    drop(fetch);
    ctl.fetch_running.store(true, Ordering::SeqCst);
    f.feed.push(event("clone", json!({ "id": job.id, "state": "running" })));
    tokio::spawn(run(ctl.clone(), job.clone(), layout));
    Ok(Started::New(job))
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
    if repo_of(ctl).is_ok() && or_cancel(&xfer, relate(ctl, t)).await? == Relation::Same {
        return Err(CloneFailure::SameRepo);
    }

    job.phase("preparing");
    let (l, limits) = (layout.clone(), f.cfg.clone.clone());
    let begun = tokio::task::spawn_blocking(move || clone::begin(&l, &limits))
        .await
        .map_err(|_| CloneFailure::Local)??;
    match begun {
        Begun::Making(m) => *making = Some(m),
        // Another run made it meanwhile.
        Begun::Existing(m) => {
            return Ok(Done { path: layout.path.clone(), tip: m.tip, objects: None, withheld: m.withheld });
        }
        Begun::Foreign => return Err(CloneFailure::Exists),
    }
    if xfer.interrupted() {
        return Err(CloneFailure::Cancelled);
    }

    // The host's HEAD with its whole history, never the snapshot.
    job.phase("waiting");
    let req = SyncReq::Fetch { haves: vec![], uncommitted: false };
    let (call, tip, wip, objects) = or_cancel(&xfer, async {
        let mut asking = false;
        let until = tokio::time::Instant::now() + f.cfg.ask_wait;
        loop {
            let got = open_fetch(ctl, &f.cfg, t, &req, false).await;
            if !matches!(got, Err(FetchFailure::NotSame)) || tokio::time::Instant::now() >= until {
                if asking && got.is_ok() {
                    say_phase(&f, job, "waiting");
                }
                return got;
            }
            // Not in the host's repository: its person was asked.
            if !asking {
                asking = true;
                say_phase(&f, job, "asking_host");
            }
            tokio::time::sleep(f.cfg.ask_every).await;
        }
    })
    .await?;
    if wip.is_some() {
        // `open_fetch` refuses a snapshot not asked for; never reached.
        drop(call);
        return Err(CloneFailure::BadAnswer);
    }

    job.phase("receiving");
    let m = making.take().expect("BUG: preparing left the staging repository");
    let (m, q) = receive(&f.cfg, t, &xfer, m, call, tip, None, objects, f.room_left()).await?;

    // Only now is the copy written and moved into place: not after the
    // room ended or a cancel.
    job.phase("storing");
    let f2 = f.clone();
    let x2 = xfer.clone();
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
            *f2.copy_tip.lock().unwrap() = Some(oid(m.tip));
            f2.kept.fetch_add(x2.received(), Ordering::SeqCst);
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
    Ok(Done { path: made.path, tip: made.tip, objects: Some(made.objects), withheld: made.withheld })
}

/// Set the job's phase and say so on the feed.
fn say_phase(f: &Fetcher, job: &CloneJob, phase: &'static str) {
    job.phase(phase);
    f.feed.push(event("clone", json!({ "id": job.id, "state": "running", "phase": phase })));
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
    let mut ev = json!({ "id": job.id });
    match &outcome {
        Ok(_) => ev["state"] = json!("done"),
        Err(e) => {
            ev["state"] = json!("failed");
            ev["code"] = json!(e.code());
            tracing::info!(code = e.code(), "the copy of the host's code failed");
        }
    }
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

    #[tokio::test]
    async fn a_copy_whose_work_panics_still_finishes_as_local() {
        let job = Arc::new(CloneJob::new(3, PathBuf::from("/data/clone/coroh-01234567")));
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
        assert_eq!(v["path"], "/data/clone/coroh-01234567");
        tokio::time::timeout(Duration::from_secs(1), job.wait(Duration::from_secs(5))).await.expect("waiters are woken");
        let (events, _) = feed.poll(Some(0), Duration::ZERO).await;
        let events: Value = serde_json::from_str(&events).unwrap();
        let last = events["events"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((last["t"].as_str(), last["state"].as_str(), last["code"].as_str()), (Some("clone"), Some("failed"), Some("local")), "{last}");
    }

    #[tokio::test]
    async fn a_copy_records_one_outcome_only() {
        let job = CloneJob::new(1, PathBuf::from("/p"));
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
            assert!(m.is_ascii() && !m.contains('<') && !m.contains('\n'), "{m}");
            if f != CloneFailure::Busy && f != CloneFailure::Exists {
                assert!(m.ends_with("nothing was made"), "{}: {m}", f.code());
            }
        }
        assert_eq!(seen.len(), 28);
        // The codes of the mod's CLONE_SENTENCES (plan 1.6), but for
        // bad_request, which the mod never shows.
        let mod_codes = [
            "join_key", "rejoin", "wrong_state", "not_granted", "fetch_running", "same_repo", "not_same", "copy_denied", "clone_place", "exists",
            "clone_busy", "room_limit", "busy", "unavailable", "too_big", "tree_too_big", "odd_names", "collision",
            "revoked", "timeout", "connection", "bad_answer", "bad_pack", "low_disk", "cancelled", "ended", "local",
        ];
        let mut ours: Vec<&str> = CloneFailure::ALL.iter().map(|f| f.code()).filter(|c| *c != "bad_request").collect();
        ours.sort();
        let mut want = mod_codes.to_vec();
        want.sort();
        assert_eq!(ours, want);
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
        let job = CloneJob::new(9, PathBuf::from("/d/clone/coroh-01234567"));
        let tip = ObjectId::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap();
        let running = AtomicBool::new(true);
        let feed = Feed::new(super::super::feed::Limits::default());
        let done = Done { path: PathBuf::from("/d/clone/coroh-01234567"), tip, objects: Some(12), withheld: 3 };
        finish(&job, &running, &feed, Ok(done));
        let v = job.json();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["id", "objects", "path", "phase", "received", "state", "tip", "withheld"], "{v}");
        assert_eq!(v["tip"], "0123456789abcdef0123456789abcdef01234567");
    }
}
