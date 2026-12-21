//! The guest's side of offers (protocol v11): offering the host commits
//! made on top of the host's own.
//!
//! - **The switch** (`POST /v1/offer/allow`): on needs the join's
//!   `join_key`, a joined room and a join the host person pressed
//!   ([`GuestCtl::can_widen`]); off needs the token only and withdraws every
//!   open offer.
//! - **An offer** ([`offer()`]) names a commit of the source repository (the
//!   join's when usable, else this room's coroh copy in `data_dir`, never
//!   both) and the host commit it builds on (the room's
//!   `refs/coroh/<room>/host`, or the copy's recorded tip). With the join's
//!   repository the session's folder (`work_tree`) picks the checkout: the
//!   main one or one of the repository's own linked worktrees; with no
//!   commit given the offer is of that checkout's HEAD, and a folder in
//!   neither is [`OfferFail::OtherFolder`]. coroh-git's `offer_plan` counts
//!   what it would send (only a commit on a branch; a tip the host already
//!   took is [`OfferFail::AlreadyTaken`]); then `GuestMsg::Offer { n, tip,
//!   base, commits }` goes (no text). One the host has not answered within
//!   [`PushConfig::answer_wait`] is withdrawn, code `no_answer`.
//! - **A push** happens only when the host sends `OfferState { n, Take }`
//!   for an offer of this table that is listed (or failed before), the
//!   switch is on, the room joined, the offer pushed fewer than
//!   `OFFER_TAKES_MAX` times, and no push runs; anything else is ignored.
//!   The pack is built again from the recorded tip and base (a different
//!   count withdraws the offer, state `withdrawn`, code `local`), sent on a PUSH stream with
//!   [`PushConfig::idle`] per write, and the host's clean finish is the
//!   only success.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coroh_git::clone::{CloneLayout, open_copy};
use coroh_git::{Checkout, OfferRefusal, Repo};
use coroh_net::{PushError, PushReset};
use coroh_proto::offer::{self, OfferState};
use coroh_proto::{Oid, PushHead};
use serde_json::{Value, json};

use super::feed::{Feed, event};
use super::fetch_guest::{object_id, oid, room_id};
use super::guest_role::{GuestCtl, GuestState};
use crate::body::{Body, Chunk};
use crate::guest::GuestCmd;

/// A guest's bounds on pushing an offer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PushConfig {
    /// For each write of the pack (the host reading too slowly).
    pub idle: Duration,
    /// For the PUSH stream to open (the host's stream limit).
    pub open_wait: Duration,
    /// For the host's verdict once the pack was sent whole.
    pub verdict: Duration,
    /// For the host's first answer to an offer: one still `sent` after it
    /// (the room dropped it over the rate, or never got it) is withdrawn.
    pub answer_wait: Duration,
}

impl Default for PushConfig {
    fn default() -> Self {
        PushConfig {
            idle: offer::PUSH_IDLE,
            open_wait: offer::PUSH_HEAD_TIMEOUT,
            verdict: offer::PUSH_WALL_CLOCK,
            answer_wait: Duration::from_secs(60),
        }
    }
}

/// Why an offer (or its preview) was not made: a fixed code and sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OfferFail {
    WrongState,
    NotAllowed,
    HostClosed,
    NoRepository,
    Shallow,
    Partial,
    NoBase,
    BadCommit,
    NothingNew,
    TooMany,
    Unrelated,
    TooBig,
    OffersFull,
    NotOnBranch,
    OtherFolder,
    AlreadyTaken,
    Local,
}

impl OfferFail {
    pub fn code(self) -> &'static str {
        match self {
            OfferFail::WrongState => "wrong_state",
            OfferFail::NotAllowed => "not_allowed",
            OfferFail::HostClosed => "host_closed",
            OfferFail::NoRepository => "no_repository",
            OfferFail::Shallow => "shallow",
            OfferFail::Partial => "partial",
            OfferFail::NoBase => "no_base",
            OfferFail::BadCommit => "bad_commit",
            OfferFail::NothingNew => "nothing_new",
            OfferFail::TooMany => "too_many",
            OfferFail::Unrelated => "unrelated",
            OfferFail::TooBig => "too_big",
            OfferFail::OffersFull => "offers_full",
            OfferFail::NotOnBranch => "not_on_branch",
            OfferFail::OtherFolder => "other_folder",
            OfferFail::AlreadyTaken => "already_taken",
            OfferFail::Local => "local",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            OfferFail::WrongState => "not in the room; nothing was offered",
            OfferFail::NotAllowed => "offering work is off in this session; nothing was offered",
            OfferFail::HostClosed => "the host is not taking offers right now; nothing was offered",
            OfferFail::NoRepository => {
                "this session has no git repository or coroh copy to offer from; nothing was offered"
            }
            OfferFail::Shallow => "this clone is shallow; nothing was offered",
            OfferFail::Partial => "this clone is partial; nothing was offered",
            OfferFail::NoBase => {
                "coroh does not know which commits the host has: fetch the host's commits first (mcp__coroh__code_fetch), then offer again"
            }
            OfferFail::BadCommit => {
                "that is not a commit in this repository; give the full 40-character id, or leave it out for the current HEAD"
            }
            OfferFail::NothingNew => "the host already has that commit; nothing was offered",
            OfferFail::TooMany => "that would send more than 1000 commits the host does not have; nothing was offered",
            OfferFail::Unrelated => "that commit does not build on the host's history; nothing was offered",
            OfferFail::TooBig => "that offer is over coroh's bounds for one offer; nothing was offered",
            OfferFail::OffersFull => "four of your offers are still open; withdraw one first",
            OfferFail::NotOnBranch => {
                "that commit is not on a branch here (a stash, or a commit no branch holds); only committed work on a branch is offered, so commit it first"
            }
            OfferFail::OtherFolder => {
                "this session's folder is not in this repository or one of its worktrees; give the full 40-character id of the commit to offer"
            }
            OfferFail::AlreadyTaken => "the host already took that commit; nothing was offered",
            OfferFail::Local => "the offer failed on this machine (its repository or disk); nothing was offered",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            OfferFail::BadCommit => 400,
            OfferFail::Local => 500,
            _ => 409,
        }
    }
}

impl From<OfferRefusal> for OfferFail {
    fn from(r: OfferRefusal) -> Self {
        match r {
            OfferRefusal::BadCommit => OfferFail::BadCommit,
            OfferRefusal::NoBase => OfferFail::NoBase,
            OfferRefusal::NothingNew => OfferFail::NothingNew,
            OfferRefusal::TooMany => OfferFail::TooMany,
            OfferRefusal::Unrelated => OfferFail::Unrelated,
            OfferRefusal::TooBig => OfferFail::TooBig,
            OfferRefusal::NotOnBranch => OfferFail::NotOnBranch,
            OfferRefusal::Interrupted | OfferRefusal::Local(_) => OfferFail::Local,
        }
    }
}

/// What an offer would send, counted on this machine.
#[derive(Clone)]
pub(crate) struct Plan {
    pub source: &'static str,
    pub root: String,
    pub tip: Oid,
    pub base: Oid,
    pub commits: u32,
    pub objects: u32,
    pub settings: usize,
    repo: Arc<Repo>,
}

impl Plan {
    pub fn json(&self) -> Value {
        json!({
            "source": self.source,
            "root": self.root,
            "tip": hex::encode(self.tip),
            "base": hex::encode(self.base),
            "commits": self.commits,
            "objects": self.objects,
            "settings": self.settings,
        })
    }
}

/// One of this guest's offers.
struct Mine {
    tip: Oid,
    base: Oid,
    commits: u32,
    objects: u32,
    settings: usize,
    source: Arc<Repo>,
    /// `sent`, `listed`, `pushing`, `taken`, `failed`, `dropped`,
    /// `refused`, `withdrawn`.
    state: &'static str,
    pushes: u8,
    code: Option<&'static str>,
}

impl Mine {
    /// Still open on the host's side (or about to be).
    fn open(&self) -> bool {
        matches!(self.state, "sent" | "listed" | "pushing" | "failed")
    }
}

#[derive(Default)]
struct Inner {
    allow: bool,
    host_open: bool,
    next_n: u32,
    table: BTreeMap<u32, Mine>,
    /// The offer being pushed, and the push's stop flag.
    pushing: Option<(u32, Arc<AtomicBool>)>,
    /// The source of the last offer or preview.
    source: Option<&'static str>,
}

/// Most rows the table keeps (the oldest settled ones go first).
const TABLE_MAX: usize = 64;

/// The guest role's offers.
#[derive(Default)]
pub(crate) struct GuestOffers {
    inner: Mutex<Inner>,
    last_event: Mutex<Option<Value>>,
}

impl GuestOffers {
    /// `offer` in a guest's `/v1/state`, and the `offer` event's body.
    pub fn json(&self, can_allow: bool) -> Value {
        let g = self.inner.lock().unwrap();
        // Oldest first, as the host's list and the transcript run.
        let list: Vec<Value> = g
            .table
            .iter()
            .map(|(n, m)| {
                let mut v = json!({
                    "n": n,
                    "tip": hex::encode(m.tip),
                    "base": hex::encode(m.base),
                    "commits": m.commits,
                    "settings": m.settings,
                    "state": m.state,
                });
                if let Some(c) = m.code {
                    v["code"] = json!(c);
                }
                v
            })
            .collect();
        json!({
            "allow": g.allow,
            "host_open": g.host_open,
            "can_allow": can_allow,
            "source": g.source,
            "list": list,
        })
    }

    /// Drop settled rows past [`TABLE_MAX`].
    fn trim(g: &mut Inner) {
        while g.table.len() > TABLE_MAX {
            let Some(old) = g.table.iter().find(|(_, m)| !m.open()).map(|(n, _)| *n) else { break };
            g.table.remove(&old);
        }
    }
}

/// The `offer` event, unless the last one showed the same.
pub(crate) fn push_event(ctl: &GuestCtl, feed: &Feed) {
    let body = ctl.offers.json(ctl.can_widen());
    {
        let mut last = ctl.offers.last_event.lock().unwrap();
        if last.as_ref() == Some(&body) {
            return;
        }
        *last = Some(body.clone());
    }
    feed.push(event("offer", body));
}

/// Turn the switch (the route has checked the key and the press for on).
/// Off withdraws every open offer and stops a push.
pub(crate) async fn allow(ctl: &GuestCtl, feed: &Feed, on: bool) {
    let withdraw: Vec<u32> = {
        let mut g = ctl.offers.inner.lock().unwrap();
        g.allow = on;
        if on {
            Vec::new()
        } else {
            if let Some((_, stop)) = g.pushing.take() {
                stop.store(true, Ordering::SeqCst);
            }
            let open: Vec<u32> = g.table.iter().filter(|(_, m)| m.open()).map(|(n, _)| *n).collect();
            for n in &open {
                if let Some(m) = g.table.get_mut(n) {
                    m.state = "withdrawn";
                }
            }
            open
        }
    };
    for n in withdraw {
        ctl.send(GuestCmd::OfferWithdraw { n }).await;
    }
    push_event(ctl, feed);
}

/// The source repository and the host commit it builds on (blocking).
/// With the join's repository, `work_tree` (the folder the session works
/// in) picks which of its checkouts: one of its own linked worktrees, or
/// the main checkout ([`coroh_git::Repo::checkout_of`]); a folder in
/// neither is [`Checkout::Elsewhere`]. The base is the room's fetched host
/// ref, shared by every checkout.
fn source(ctl: &GuestCtl, work_tree: Option<&str>, data_dir: Option<&str>) -> Result<(&'static str, Arc<Repo>, Oid, bool), OfferFail> {
    let room = room_id(ctl).ok_or(OfferFail::Local)?;
    match (ctl.repo.state, &ctl.repo.repo) {
        ("ok", Some(r)) => {
            let host = r.fetched_refs(&room).map_err(|_| OfferFail::Local)?.host.ok_or(OfferFail::NoBase)?;
            let (repo, here) = match work_tree.map(|w| r.checkout_of(Path::new(w))) {
                None | Some(Ok(Checkout::This)) => (r.clone(), true),
                Some(Ok(Checkout::Other(linked))) => (Arc::new(*linked), true),
                Some(Ok(Checkout::Elsewhere)) => (r.clone(), false),
                Some(Err(u)) => {
                    return Err(match u {
                        coroh_git::Unavailable::Shallow => OfferFail::Shallow,
                        coroh_git::Unavailable::Partial => OfferFail::Partial,
                        _ => OfferFail::Local,
                    });
                }
            };
            return Ok(("repo", repo, oid(host), here));
        }
        ("shallow", _) => return Err(OfferFail::Shallow),
        ("partial", _) => return Err(OfferFail::Partial),
        _ => {}
    }
    let Some(dir) = data_dir else { return Err(OfferFail::NoRepository) };
    let layout = CloneLayout::derive(Path::new(dir), &room).map_err(|_| OfferFail::NoRepository)?;
    match open_copy(&layout) {
        Ok(Some((repo, marker))) => Ok(("copy", Arc::new(repo), oid(marker.tip), true)),
        Ok(None) => Err(OfferFail::NoRepository),
        Err(e) => {
            tracing::warn!("opening this room's copy: {e}");
            Err(OfferFail::Local)
        }
    }
}

/// The source an offer would come from and its folder, when there is one
/// (blocking): what a refused preview still names, so the switch's consent
/// can say which repository it is about. `None` for no source.
pub(crate) fn source_root(ctl: &GuestCtl, work_tree: Option<&str>, data_dir: Option<&str>) -> Option<(&'static str, String)> {
    match (ctl.repo.state, &ctl.repo.repo) {
        ("ok", Some(r)) => {
            let root = match work_tree.map(|w| r.checkout_of(Path::new(w))) {
                Some(Ok(Checkout::Other(linked))) => linked.work_tree().to_path_buf(),
                _ => r.work_tree().to_path_buf(),
            };
            return Some(("repo", root.to_string_lossy().into_owned()));
        }
        ("shallow" | "partial", _) => return None,
        _ => {}
    }
    let room = room_id(ctl)?;
    let layout = CloneLayout::derive(Path::new(data_dir?), &room).ok()?;
    match open_copy(&layout) {
        Ok(Some((repo, _))) => Some(("copy", repo.work_tree().to_string_lossy().into_owned())),
        _ => None,
    }
}

/// Count what offering `commit` (else HEAD of the session's checkout)
/// would send (blocking). With no commit, a session folder outside the
/// repository's checkouts is [`OfferFail::OtherFolder`]: coroh does not
/// guess which commit is meant.
fn plan_blocking(ctl: &GuestCtl, commit: Option<Oid>, work_tree: Option<&str>, data_dir: Option<&str>) -> Result<Plan, OfferFail> {
    let (kind, repo, base, here) = source(ctl, work_tree, data_dir)?;
    let tip = match commit {
        Some(c) => object_id(&c),
        None if !here => return Err(OfferFail::OtherFolder),
        None => repo.head().map_err(|_| OfferFail::Local)?.ok_or(OfferFail::BadCommit)?,
    };
    let never = AtomicBool::new(false);
    let p = repo.offer_plan(tip, object_id(&base), &never).map_err(|r| {
        if let OfferRefusal::Local(e) = &r {
            tracing::warn!("counting an offer: {e}");
        }
        OfferFail::from(r)
    })?;
    Ok(Plan {
        source: kind,
        root: repo.work_tree().to_string_lossy().into_owned(),
        tip: oid(tip),
        base,
        commits: p.commits,
        objects: p.objects,
        settings: p.settings,
        repo,
    })
}

/// What an offer of `commit` would send; sends nothing.
pub(crate) async fn preview(ctl: &GuestCtl, commit: Option<Oid>, (work_tree, data_dir): (Option<String>, Option<String>)) -> Result<Plan, OfferFail> {
    if ctl.state() != GuestState::Joined {
        return Err(OfferFail::WrongState);
    }
    let c = ctl.clone();
    let plan = tokio::task::spawn_blocking(move || plan_blocking(&c, commit, work_tree.as_deref(), data_dir.as_deref()))
        .await
        .map_err(|_| OfferFail::Local)??;
    ctl.offers.inner.lock().unwrap().source = Some(plan.source);
    Ok(plan)
}

/// Offer `commit` (else HEAD): `(n, plan, new)`; the same tip already open
/// answers that offer, one the host already took is refused.
pub(crate) async fn offer(
    ctl: &GuestCtl,
    feed: &Arc<Feed>,
    commit: Option<Oid>,
    folders: (Option<String>, Option<String>),
) -> Result<(u32, Plan, bool), OfferFail> {
    {
        let g = ctl.offers.inner.lock().unwrap();
        if !g.allow {
            return Err(OfferFail::NotAllowed);
        }
        if !g.host_open {
            return Err(OfferFail::HostClosed);
        }
    }
    let plan = preview(ctl, commit, folders).await?;
    let n = {
        let mut g = ctl.offers.inner.lock().unwrap();
        if !g.allow {
            return Err(OfferFail::NotAllowed);
        }
        if !g.host_open {
            return Err(OfferFail::HostClosed);
        }
        if let Some((n, _)) = g.table.iter().find(|(_, m)| m.open() && m.tip == plan.tip && m.base == plan.base) {
            return Ok((*n, plan, false));
        }
        if g.table.values().any(|m| m.state == "taken" && m.tip == plan.tip) {
            return Err(OfferFail::AlreadyTaken);
        }
        if g.table.values().filter(|m| m.open()).count() >= offer::OFFERS_PER_GUEST {
            return Err(OfferFail::OffersFull);
        }
        g.next_n += 1;
        let n = g.next_n;
        g.table.insert(
            n,
            Mine {
                tip: plan.tip,
                base: plan.base,
                commits: plan.commits,
                objects: plan.objects,
                settings: plan.settings,
                source: plan.repo.clone(),
                state: "sent",
                pushes: 0,
                code: None,
            },
        );
        GuestOffers::trim(&mut g);
        n
    };
    let sent = ctl.send(GuestCmd::Offer { n, tip: plan.tip, base: plan.base, commits: plan.commits }).await;
    if !sent {
        ctl.offers.inner.lock().unwrap().table.remove(&n);
        return Err(OfferFail::WrongState);
    }
    push_event(ctl, feed);
    let (c, f, wait) = (ctl.clone(), feed.clone(), ctl.push_cfg.answer_wait);
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        let stale = {
            let mut g = c.offers.inner.lock().unwrap();
            match g.table.get_mut(&n) {
                Some(m) if m.state == "sent" => {
                    m.state = "withdrawn";
                    m.code = Some("no_answer");
                    true
                }
                _ => false,
            }
        };
        if stale {
            c.send(GuestCmd::OfferWithdraw { n }).await;
            push_event(&c, &f);
        }
    });
    Ok((n, plan, true))
}

/// Withdraw offer `n`, or every open one: the numbers withdrawn.
pub(crate) async fn withdraw(ctl: &GuestCtl, feed: &Feed, n: Option<u32>) -> Vec<u32> {
    let gone: Vec<u32> = {
        let mut g = ctl.offers.inner.lock().unwrap();
        let which: Vec<u32> =
            g.table.iter().filter(|(k, m)| m.open() && n.is_none_or(|n| n == **k)).map(|(k, _)| *k).collect();
        for k in &which {
            if let Some(m) = g.table.get_mut(k) {
                m.state = "withdrawn";
            }
            if g.pushing.as_ref().is_some_and(|(p, _)| p == k)
                && let Some((_, stop)) = g.pushing.take()
            {
                stop.store(true, Ordering::SeqCst);
            }
        }
        which
    };
    for k in &gone {
        ctl.send(GuestCmd::OfferWithdraw { n: *k }).await;
    }
    push_event(ctl, feed);
    gone
}

/// `HostMsg::Offers` (from the pump): closed marks every open offer
/// dropped.
pub(crate) fn on_open(ctl: &GuestCtl, feed: &Feed, open: bool) {
    {
        let mut g = ctl.offers.inner.lock().unwrap();
        g.host_open = open;
        if !open {
            for m in g.table.values_mut().filter(|m| m.open()) {
                m.state = "dropped";
            }
            if let Some((_, stop)) = g.pushing.take() {
                stop.store(true, Ordering::SeqCst);
            }
        }
    }
    push_event(ctl, feed);
}

/// `HostMsg::OfferState` (from the pump). An `n` not in the table, or a
/// row this side already closed, is ignored.
pub(crate) fn on_state(ctl: &GuestCtl, feed: &Arc<Feed>, n: u32, state: OfferState) {
    // Read before the table is locked: state reads lock the mirror, then
    // the table.
    let joined = ctl.state() == GuestState::Joined;
    let start = {
        let mut g = ctl.offers.inner.lock().unwrap();
        let allow = g.allow;
        let busy = g.pushing.is_some();
        let Some(m) = g.table.get_mut(&n) else { return };
        if matches!(m.state, "withdrawn" | "dropped" | "refused" | "taken") {
            return;
        }
        match state {
            OfferState::Listed => {
                if m.state == "sent" {
                    m.state = "listed";
                }
                None
            }
            OfferState::Refused(r) => {
                m.state = "refused";
                m.code = Some(r.code());
                None
            }
            OfferState::Taken => {
                m.state = "taken";
                m.code = None;
                None
            }
            OfferState::Failed => {
                if m.state != "pushing" {
                    m.state = "failed";
                }
                None
            }
            OfferState::Dropped => {
                m.state = "dropped";
                None
            }
            OfferState::Take => {
                let ok = allow
                    && !busy
                    && matches!(m.state, "listed" | "failed")
                    && m.pushes < offer::OFFER_TAKES_MAX
                    && joined;
                if !ok {
                    tracing::debug!("a take this guest does not answer");
                    return;
                }
                m.pushes += 1;
                m.state = "pushing";
                m.code = None;
                let stop = Arc::new(AtomicBool::new(false));
                let job = (m.source.clone(), m.tip, m.base, m.commits, m.objects, stop.clone());
                g.pushing = Some((n, stop));
                Some(job)
            }
        }
    };
    push_event(ctl, feed);
    if let Some((repo, tip, base, commits, objects, stop)) = start {
        let (ctl, feed) = (ctl.clone(), feed.clone());
        tokio::spawn(async move {
            let out = push(&ctl, n, (repo, tip, base, commits, objects), stop.clone()).await;
            settle(&ctl, &feed, n, &stop, out).await;
        });
    }
}

/// How a push ended.
enum Pushed {
    Taken,
    /// The pack built here differs from the offer, or failed: withdrawn.
    Local,
    Failed(&'static str),
    Stopped,
}

fn reset_code(r: PushReset) -> &'static str {
    match r {
        PushReset::Refused => "refused",
        PushReset::NotAsked => "not_asked",
        PushReset::Busy => "busy",
        PushReset::BadRequest => "bad_request",
        PushReset::Timeout => "timeout",
        PushReset::Revoked => "revoked",
        PushReset::Rejected => "rejected",
        PushReset::Other(_) => "other",
    }
}

fn push_code(e: &PushError) -> &'static str {
    match e {
        PushError::Reset(r) => reset_code(*r),
        PushError::Closed => "connection",
        PushError::BadAnswer => "other",
    }
}

/// Build the offer's pack again and send it.
async fn push(ctl: &GuestCtl, n: u32, (repo, tip, base, commits, objects): (Arc<Repo>, Oid, Oid, u32, u32), stop: Arc<AtomicBool>) -> Pushed {
    let cfg = ctl.push_cfg;
    let (r2, s2) = (repo.clone(), stop.clone());
    let built = tokio::task::spawn_blocking(move || r2.build_pack(&[object_id(&tip)], &[object_id(&base)], &s2)).await;
    let pack = match built {
        Ok(Ok(p)) if p.objects() == objects && p.commits() == commits => p,
        Ok(Ok(_)) => {
            tracing::info!("an offer's pack no longer matches what was offered");
            return Pushed::Local;
        }
        _ if stop.load(Ordering::SeqCst) => return Pushed::Stopped,
        Ok(Err(e)) => {
            tracing::warn!("building an offer's pack: {e}");
            return Pushed::Local;
        }
        Err(_) => return Pushed::Local,
    };
    let Some(conn) = ctl.conn.lock().unwrap().clone() else { return Pushed::Stopped };
    let head = PushHead { n, objects };
    let mut call = match tokio::time::timeout(cfg.open_wait, coroh_net::open_push(&conn, &head)).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return Pushed::Failed(push_code(&e)),
        Err(_) => return Pushed::Failed("timeout"),
    };
    // The body's own flag: dropping the body (sent whole, or given up)
    // sets it, which must not read as the push being stopped.
    let (body, mut writer) = Body::channel(Arc::new(AtomicBool::new(false)));
    let s3 = stop.clone();
    let writing = tokio::task::spawn_blocking(move || {
        pack.write_to(&mut writer, &s3).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())
    });
    let mut chunks = body;
    let sent: Result<(), Pushed> = async {
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(Pushed::Stopped);
            }
            match chunks.chunks.recv().await {
                Some(Chunk::Bytes(b)) => {
                    let mut at = 0;
                    while at < b.len() {
                        match tokio::time::timeout(cfg.idle, call.write(&b[at..])).await {
                            Ok(Ok(k)) => at += k,
                            Ok(Err(e)) => return Err(Pushed::Failed(push_code(&e))),
                            Err(_) => return Err(Pushed::Failed("timeout")),
                        }
                    }
                }
                Some(Chunk::End) => return Ok(()),
                None => return Err(if stop.load(Ordering::SeqCst) { Pushed::Stopped } else { Pushed::Local }),
            }
        }
    }
    .await;
    drop(chunks);
    let _ = writing.await;
    if let Err(p) = sent {
        call.cancel();
        return p;
    }
    if call.finish().is_err() {
        return Pushed::Failed("connection");
    }
    let verdict = tokio::select! {
        r = tokio::time::timeout(cfg.verdict, call.ended()) => r,
        () = async { while !stop.load(Ordering::SeqCst) { tokio::time::sleep(Duration::from_millis(50)).await } } => {
            call.cancel();
            return Pushed::Stopped;
        }
    };
    match verdict {
        Ok(Ok(())) => Pushed::Taken,
        Ok(Err(e)) => Pushed::Failed(push_code(&e)),
        Err(_) => {
            call.cancel();
            Pushed::Failed("timeout")
        }
    }
}

async fn settle(ctl: &GuestCtl, feed: &Feed, n: u32, stop: &Arc<AtomicBool>, out: Pushed) {
    let withdraw = {
        let mut g = ctl.offers.inner.lock().unwrap();
        if g.pushing.as_ref().is_some_and(|(p, s)| *p == n && Arc::ptr_eq(s, stop)) {
            g.pushing = None;
        }
        let Some(m) = g.table.get_mut(&n) else { return };
        let mut withdraw = false;
        if m.state == "pushing" {
            match out {
                Pushed::Taken => {
                    m.state = "taken";
                    m.code = None;
                }
                Pushed::Local => {
                    // Withdrawn (D15): no longer open here either.
                    m.state = "withdrawn";
                    m.code = Some("local");
                    withdraw = true;
                }
                Pushed::Failed(code) => {
                    m.state = "failed";
                    m.code = Some(code);
                }
                Pushed::Stopped => {
                    m.state = "failed";
                    m.code = Some("stopped");
                }
            }
        }
        withdraw
    };
    if withdraw {
        ctl.send(GuestCmd::OfferWithdraw { n }).await;
    }
    push_event(ctl, feed);
}

/// The role ended: a push stops, the switch goes off.
pub(crate) fn end_room(ctl: &GuestCtl) {
    let mut g = ctl.offers.inner.lock().unwrap();
    g.allow = false;
    g.host_open = false;
    if let Some((_, stop)) = g.pushing.take() {
        stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offer_failures_have_fixed_distinct_codes() {
        use OfferFail::*;
        let all = [
            WrongState, NotAllowed, HostClosed, NoRepository, Shallow, Partial, NoBase, BadCommit, NothingNew, TooMany,
            Unrelated, TooBig, OffersFull, NotOnBranch, OtherFolder, AlreadyTaken, Local,
        ];
        let codes: std::collections::HashSet<_> = all.iter().map(|f| f.code()).collect();
        assert_eq!(codes.len(), all.len());
        assert_eq!(BadCommit.status(), 400);
        assert_eq!(Local.status(), 500);
        assert_eq!(NoBase.status(), 409);
        assert!(NoBase.message().contains("mcp__coroh__code_fetch"));
        assert_eq!(OfferFail::from(OfferRefusal::Unrelated), Unrelated);
        assert_eq!(OfferFail::from(OfferRefusal::NotOnBranch), NotOnBranch);
    }

    #[test]
    fn reset_codes_name_each_reset() {
        let codes: std::collections::HashSet<_> = [
            PushReset::Refused,
            PushReset::NotAsked,
            PushReset::Busy,
            PushReset::BadRequest,
            PushReset::Timeout,
            PushReset::Revoked,
            PushReset::Rejected,
            PushReset::Other(99),
        ]
        .into_iter()
        .map(reset_code)
        .collect();
        assert_eq!(codes.len(), 8);
    }
}
