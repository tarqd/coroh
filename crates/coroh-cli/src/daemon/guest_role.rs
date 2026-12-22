//! The guest role: one connection to someone else's room through
//! [`crate::guest::connect`], and a pump that turns its [`GuestEvent`]s into
//! the mirror `/v1/state` serves, the chat and row stores, and feed events.
//!
//! Everything the host sends is untrusted input on this machine (the
//! guest-side hardening; [`crate::guest`] checks the frames themselves):
//! - host-chosen short strings are [`clean_line`]d and capped before they
//!   enter state or the feed: names at [`MAX_NAME_CHARS`], the pairing code
//!   at [`CODE_MAX_CHARS`], notices at [`SHORT_MAX_CHARS`]; chat text is
//!   cleaned like any chat line;
//! - a refusal's reason (`Denied`) is classified against the room's own
//!   texts ([`coroh_room::deny`]) and only the code is kept (`ended.code`,
//!   with the parsed numbers for a protocol mismatch); a kick's reason is
//!   dropped. Neither text is kept in state, put on the feed or logged;
//! - chat entries keep the `verified` flag [`crate::guest`]'s checker gave
//!   them; an unverified line is delivered, flagged;
//! - a failure is reported with a fixed sentence
//!   ([`crate::guest::FailKind::detail`]),
//!   never the error text (which can carry what the host wrote);
//! - rows are kept in memory (and, when an answer is cut, in its file until
//!   the room ends: [`super::spill`]) and nothing in them is run or followed;
//!   this guest's own come back from the room the same way (`POST /v1/rows`
//!   sends them and waits for the room's count of each frame, and keeps none);
//! - the code grant (`HostMsg::Code`, checked by the connection) is kept
//!   with its HEAD and cleaned branch and goes on the feed as a `code`
//!   event, so the mod can register the code tools by level; what the host
//!   answers on the guest's own SYNC streams is checked and framed by
//!   [`super::sync_guest`];
//! - the host's port list (`HostMsg::Ports`, checked by the connection:
//!   a list breaking a bound offers nothing) opens nothing: the ports are
//!   only offered, in state and on the feed (`ports`, with `role:
//!   "guest"`), until the guest person opens one with the join's key
//!   ([`super::forward_guest`]); the role's end closes every one. A frame
//!   that changes nothing does nothing (no probe, no event); a changed list
//!   asks for one bounded probe round, and an event goes on the feed only
//!   when what it shows changed. Only a join the host let in after asking
//!   it to wait (`Pending`, then the host person's press) may open a port:
//!   one let in straight away (an identity the host admitted before,
//!   dialing again) may close ports but never open one. The links
//!   shown for an open port are built here from host-owned values only:
//!   the host's port number and `host8`, the first 8 hex digits of the
//!   identity the host proved, never a host-written string.
//! - the same press, and the join's key, are what a copy of the host's
//!   code needs ([`super::clone_guest`]): [`GuestCtl::can_widen`].

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coroh_net::CorohTicket;
use coroh_proto::text::{clean_chat, clean_line};
use coroh_proto::{
    Activity, ChatEntry, ChatKind, CodeGrant, Doing, EndpointId, IdentityId, Member, Oid, Role, RoomKind, Row, RowDraft,
    RowKind, SessionStatus,
};
use coroh_room::{DenyCode, MAX_LINE_CHARS, MAX_NAME_CHARS, RowKey};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use super::changes::{Changes, May, Tips};
use super::feed::{Feed, event};
use super::fetch_guest::{self, Fetcher};
use super::forward_guest::{GuestPorts, PortView, PortsConfig};
use super::host_role::{HEAD_POLL, grant_json, member_json};
use super::offer_guest::{self, GuestOffers, PushConfig};
use super::spill::Spill;
use super::store::{ChatStore, RowStore, activity_event, keep_rows, last_row_json, sessions_json, status_json};
use super::watch::{Room, Sender, Watching, overlap_event, watches_event};
use crate::guest::{self, GuestCmd, GuestEvent, GuestHandle, GuestSetup};
use crate::identity::Identity;

/// Longest pairing code kept, in characters.
pub(crate) const CODE_MAX_CHARS: usize = 16;
/// Longest notice kept, in characters.
pub(crate) const SHORT_MAX_CHARS: usize = 200;

/// Least time between two activity frames (the room takes
/// [`coroh_room::ACTIVITY_PER_SEC`] a second).
const ACTIVITY_GAP: Duration = Duration::from_millis(1000 / coroh_room::ACTIVITY_PER_SEC);

/// Where the guest is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GuestState {
    #[default]
    Connecting,
    Pending,
    NeedCode,
    Joined,
    Ended,
}

impl GuestState {
    pub fn as_str(self) -> &'static str {
        match self {
            GuestState::Connecting => "connecting",
            GuestState::Pending => "pending",
            GuestState::NeedCode => "need_code",
            GuestState::Joined => "joined",
            GuestState::Ended => "ended",
        }
    }
}

/// Longest wait for the room's `RowsAck` of one frame. A frame with none by
/// then counts as not taken.
const ROWS_ACK_WAIT: Duration = Duration::from_secs(5);

/// Most rows remembered as sent and not yet echoed ([`GuestMirror::sent`]);
/// more than a guest's rate lets through at once.
const SENT_MAX: usize = 1024;

/// A row that stands for a place in its transcript: capture can go on after it.
fn is_place(kind: RowKind) -> bool {
    matches!(kind, RowKind::Prompt | RowKind::Reply)
}

/// What `/v1/state` serves for a guest.
#[derive(Debug, Default)]
pub(crate) struct GuestMirror {
    pub state: GuestState,
    pub kind: Option<RoomKind>,
    pub locked: bool,
    /// This connection's endpoint, once let in.
    pub me: Option<EndpointId>,
    /// The hosting identity, proven at `Welcome`.
    pub host_identity: Option<IdentityId>,
    /// The host's name (from `Pending`, then the host's presence entry).
    pub host_name: Option<String>,
    /// While pending: the pairing code and the host's name.
    pub join: Option<(String, String)>,
    pub members: Vec<Member>,
    pub chat_seq: u64,
    /// What each member's Claude is doing (none: the default). A member's
    /// entry goes with them; the host's stays.
    pub sessions: HashMap<EndpointId, Activity>,
    /// This guest's own newest `Prompt` or `Reply` row as the room echoed
    /// it: what the client resumes capture after. Only ever one of `sent`,
    /// so the host can't name an older row of the conversation and be sent
    /// what came after it.
    pub last_row: Option<RowKey>,
    /// The `Prompt` and `Reply` rows sent on this connection and newer than
    /// `last_row`, in order; the newest [`SENT_MAX`].
    pub sent: VecDeque<RowKey>,
    /// Who waits for the `RowsAck` of each `Rows` frame sent and not yet
    /// answered for, oldest first. One who stopped waiting keeps its place,
    /// so a late ack is never taken for the next frame's.
    pub acks: VecDeque<oneshot::Sender<(u16, u16)>>,
    /// Why it ended.
    pub ended: Option<Ended>,
    /// The daemon is ending: a connection made now leaves at once.
    pub leaving: bool,
    /// What the host shares of its code, as its last `Code` frame said
    /// (nothing until one arrives, and again once the role ended).
    pub code: HostCode,
    /// What this guest is to the host's repository (the last `Info`
    /// answered, [`fetch_guest::relate`]; `None` until one was).
    pub same_repo: Option<fetch_guest::Relation>,
    /// The host asked this join to wait (`Pending`).
    pub asked: bool,
    /// Let in after waiting, so by the host person's press: only then may
    /// a port be opened.
    pub pressed: bool,
    /// What the room's refs name: the host commit, its snapshot, and when
    /// this role fetched them (`None`: left by an earlier session).
    pub fetched: Option<(Oid, Option<Oid>, Option<u64>)>,
}

impl GuestMirror {
    /// Who is here, for the watches; `None` until let in.
    fn room(&self) -> Option<Room<'_>> {
        self.me.map(|me| Room { me, members: &self.members })
    }
}

/// Why a guest role ended: no host-written text in it.
#[derive(Debug)]
pub(crate) struct Ended {
    pub reason: String,
    /// A fixed sentence, for `failed` only.
    pub detail: Option<&'static str>,
    /// For `denied`: the refusal's code ([`DenyCode::classify`]).
    pub deny: Option<DenyCode>,
}

/// The host's code grant and, while `commits` is on, its HEAD, whether this
/// guest holds that commit, and the cleaned branch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostCode {
    pub grant: CodeGrant,
    pub head: Option<Oid>,
    /// The repository this guest holds the host's code in
    /// ([`fetch_guest::code_repo`]) has the commit `head`. `None` with no
    /// `head` or no such repository.
    pub has_head: Option<bool>,
    pub branch: String,
}

impl HostCode {
    /// A guest's `code` feed event.
    pub fn json(&self) -> Value {
        json!({
            "grant": grant_json(self.grant),
            "head": self.head.map(hex::encode),
            "has_head": self.has_head,
            "branch": (!self.branch.is_empty()).then_some(&self.branch),
        })
    }
}

/// The guest's own repository, as `POST /v1/join` named it (`repo_root`,
/// `work_tree`), opened the way the host opens its own: exactly that
/// folder, no upward search, no `GIT_*` variables. Fixed for the role's
/// life; a guest with none still lists and diffs the host's changes.
pub(crate) struct GuestRepo {
    /// `ok`, `none` (no folder given), or why it can't be used: `no_repo`,
    /// `bare`, `sha256`, `shallow`, `partial`.
    pub state: &'static str,
    /// Only while `ok`.
    pub repo: Option<Arc<coroh_git::Repo>>,
    /// A `shallow` or `partial` one, opened to name the commits it has to
    /// the host (`coroh_git::open_cut`) and for nothing else.
    pub cut: Option<Arc<coroh_git::Repo>>,
}

impl GuestRepo {
    /// Open what the join named (blocking). A relative folder is `no_repo`.
    /// The stale-ref sweep runs first (a dead daemon's `host-wip` and old
    /// quarantine folders), whatever `open` then decides; a failure is
    /// logged and changes nothing else.
    pub fn open(repo_root: Option<&str>, work_tree: Option<&str>) -> GuestRepo {
        let Some(root) = repo_root else {
            return GuestRepo { state: "none", repo: None, cut: None };
        };
        let root = Path::new(root);
        if !root.is_absolute() {
            return GuestRepo { state: coroh_git::Unavailable::NoRepo.code(), repo: None, cut: None };
        }
        match coroh_git::sweep_root(root) {
            Ok(s) if !s.refs.is_empty() || s.incoming > 0 => {
                tracing::info!(refs = s.refs.len(), incoming = s.incoming, "swept what dead daemons left");
            }
            Ok(_) | Err(coroh_git::Error::Unavailable(_)) => {}
            Err(e) => tracing::warn!("sweeping stale coroh refs: {e}"),
        }
        let work_tree = work_tree.map(Path::new).filter(|p| p.is_absolute());
        match coroh_git::open(root, work_tree) {
            Ok(r) => GuestRepo { state: "ok", repo: Some(Arc::new(r)), cut: None },
            Err(u) => {
                let short = matches!(u, coroh_git::Unavailable::Shallow | coroh_git::Unavailable::Partial);
                let cut = short.then(|| coroh_git::open_cut(root, work_tree).ok().map(Arc::new)).flatten();
                GuestRepo { state: u.code(), repo: None, cut }
            }
        }
    }
}

/// What a request handler needs to act on the connection (cheap to clone).
#[derive(Clone)]
pub(crate) struct GuestCtl {
    /// The room's endpoint (from the ticket).
    pub room: EndpointId,
    /// The name of this person's own identity the join runs as (an
    /// identity label: own-machine, strict charset).
    pub identity_name: Arc<str>,
    pub mirror: Arc<Mutex<GuestMirror>>,
    pub chat: Arc<Mutex<ChatStore>>,
    pub rows: Arc<Mutex<RowStore>>,
    cmd: Arc<Mutex<Option<mpsc::Sender<GuestCmd>>>>,
    /// Held for one `POST /v1/rows`: its frames go one at a time.
    rows_lock: Arc<tokio::sync::Mutex<()>>,
    /// What this guest's Claude is doing, as `POST /v1/session` last set it
    /// ([`send_activity`] sends it on).
    doing: Arc<watch::Sender<Activity>>,
    /// The connection once let in, for the guest's own SYNC streams;
    /// dropped when the role ends.
    pub conn: Arc<Mutex<Option<iroh::endpoint::Connection>>>,
    /// Held for one SYNC call (retries included): the host takes one SYNC
    /// stream per guest at a time, so this daemon never opens two.
    pub sync_lock: Arc<tokio::sync::Mutex<()>>,
    /// A fetch job is running: reads answer a fixed sentence meanwhile
    /// rather than waiting behind it.
    pub fetch_running: Arc<AtomicBool>,
    pub repo: Arc<GuestRepo>,
    /// The fetch job and the room's refs ([`fetch_guest`]).
    pub fetch: Arc<Fetcher>,
    /// The ports the host offers and those open here
    /// ([`super::forward_guest`]).
    pub ports: Arc<GuestPorts>,
    /// The key the join was made with (`join_key`): opening a port needs
    /// it. In memory only; in no answer, state, file or log.
    pub join_key: Option<Arc<str>>,
    /// The last `ports` event's body: an event that would show the same
    /// is not pushed again.
    last_ports: Arc<Mutex<Option<Value>>>,
    /// This guest's offers back to the host ([`super::offer_guest`]).
    pub offers: Arc<GuestOffers>,
    /// The bounds on pushing an offer.
    pub push_cfg: PushConfig,
    /// This guest's own watches, everyone else's, and the updates that wait.
    pub watching: Arc<Watching>,
    /// What this session changed in the repository.
    pub changes: Arc<Changes>,
    /// This daemon's files: they go with the room.
    spill: Arc<Spill>,
}

impl GuestCtl {
    pub fn state(&self) -> GuestState {
        self.mirror.lock().unwrap().state
    }

    /// Set what this guest's Claude is doing (`None` leaves that part as it
    /// is) and answer with it; an idle one names no tool.
    pub fn set_session(&self, status: Option<SessionStatus>, doing: Option<Option<Doing>>) -> Activity {
        let was = self.doing.borrow().clone();
        let mut now = Activity { status: status.unwrap_or(was.status), doing: doing.unwrap_or(was.doing) };
        if now.status == SessionStatus::Idle {
            now.doing = None;
        }
        self.doing.send_if_modified(|held| *held != now && {
            *held = now.clone();
            true
        });
        now
    }

    /// Send `frames` one at a time, each after the room answered for the one
    /// before: how many of their rows it took, and how many it held already.
    /// `None` if the connection is gone before a frame goes. Once one frame has waited out
    /// [`ROWS_ACK_WAIT`], the rest of the call is sent without waiting.
    pub async fn send_rows(&self, frames: Vec<Vec<RowDraft>>) -> Option<(usize, usize)> {
        let _one = self.rows_lock.lock().await;
        let (mut taken, mut duplicates, mut wait) = (0, 0, ROWS_ACK_WAIT);
        for frame in frames {
            let tx = self.cmd.lock().unwrap().clone()?;
            // A place first: from here to the send nothing waits, so every
            // ack asked for is of a frame that goes.
            let place = tx.reserve().await.ok()?;
            let ack = self.note_sent(&frame)?;
            place.send(GuestCmd::Rows(frame));
            match tokio::time::timeout(wait, ack).await {
                Ok(Ok((t, d))) => {
                    taken += usize::from(t);
                    duplicates += usize::from(d);
                }
                // The role ended: never answered for.
                Ok(Err(_)) => {}
                Err(_) => wait = Duration::ZERO,
            }
        }
        Some((taken, duplicates))
    }

    /// Queue for the ack of a frame about to go, and remember its `Prompt`
    /// and `Reply` rows: only their echo moves `last_row`. `None` once the
    /// role has ended.
    fn note_sent(&self, drafts: &[RowDraft]) -> Option<oneshot::Receiver<(u16, u16)>> {
        let mut m = self.mirror.lock().unwrap();
        if m.ended.is_some() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        m.acks.push_back(tx);
        for d in drafts.iter().filter(|d| is_place(d.kind)) {
            if m.sent.len() == SENT_MAX {
                m.sent.pop_front();
            }
            m.sent.push_back((d.id, d.idx));
        }
        Some(rx)
    }

    /// Whether this join may widen what it reaches of the host's (open a
    /// port, make a copy of its code): let in by the host person's press,
    /// and made with a join key. (State's key is still `can_open_ports`.)
    pub fn can_widen(&self) -> bool {
        self.join_key.is_some() && self.mirror.lock().unwrap().pressed
    }

    /// Hand the connection a command; `false` if it is gone.
    pub async fn send(&self, c: GuestCmd) -> bool {
        let tx = self.cmd.lock().unwrap().clone();
        match tx {
            Some(tx) => tx.send(c).await.is_ok(),
            None => false,
        }
    }

    /// `GET /v1/state` for a guest.
    pub fn state_json(&self, cursor: u64) -> Value {
        let (row_first, row_seq) = self.rows.lock().unwrap().bounds();
        // Read before the mirror is locked: a job start locks its slot,
        // then the mirror.
        let job = self.fetch.current().map(|j| j.json());
        let clone = self.fetch.current_clone().map(|j| j.json());
        let copy = self.fetch.copy_json();
        let m = self.mirror.lock().unwrap();
        let joined = m.host_identity.is_some();
        json!({
            "role": "guest",
            "state": m.state.as_str(),
            "identity_name": &*self.identity_name,
            "room": m.kind.map(|k| json!({ "kind": kind_str(k), "locked": m.locked })),
            "me": m.me.map(|p| hex::encode(p.0)),
            "host": joined.then(|| json!({
                "id": hex::encode(self.room.0),
                "identity": m.host_identity.map(|i| hex::encode(i.0)),
                "name": m.host_name,
            })),
            "join": m.join.as_ref().map(|(code, host_name)| json!({ "code": code, "host_name": host_name })),
            "members": m.members.iter().map(member_json).collect::<Vec<_>>(),
            "requests": [],
            "cursor": cursor,
            "chat_seq": m.chat_seq,
            "exposure": [],
            "session": status_json(m.sessions.get(&self.room)),
            "sessions": sessions_json(m.members.iter().map(|x| (x.peer, m.sessions.get(&x.peer)))),
            "row_first": row_first,
            "row_seq": row_seq,
            "last_row": last_row_json(m.last_row),
            "ports": ports_json(&self.ports.view(), m.host_identity),
            "offer": self.offers.json(),
            "watches": self.watching.json(Room { me: m.me.unwrap_or(self.room), members: &m.members }),
            "limit": self.fetch.limit.get().json(),
            "can_open_ports": self.join_key.is_some() && m.pressed,
            "code": {
                "grant": grant_json(m.code.grant),
                "host_head": m.code.head.map(hex::encode),
                "has_head": m.code.has_head,
                "host_branch": (!m.code.branch.is_empty()).then_some(&m.code.branch),
                "fetched": m.fetched.map(|(head, wip, ts)| json!({
                    "head": hex::encode(head),
                    "wip": wip.map(hex::encode),
                    "ts": ts,
                })),
                "same_repo": m.same_repo.map(|r| r.code()),
                "repo": self.repo.state,
                "job": job,
                "clone": clone,
                "copy": copy,
            },
            "ended": m.ended.as_ref().map(ended_json),
        })
    }
}

/// `ended` in a guest's `/v1/state`: the reason, a fixed detail for
/// `failed`, and for `denied` the code (with both protocol numbers for a
/// mismatch: the host's as parsed, and this build's).
fn ended_json(e: &Ended) -> Value {
    let mut v = json!({ "reason": e.reason });
    if let Some(d) = e.detail {
        v["detail"] = json!(d);
    }
    if let Some(code) = e.deny {
        v["code"] = json!(code.as_str());
        if let DenyCode::ProtoMismatch { host } = code {
            v["host_proto"] = json!(host);
            v["own_proto"] = json!(coroh_proto::PROTO_VERSION);
        }
    }
    v
}

/// The running guest role.
pub(crate) struct GuestRole {
    pub ctl: GuestCtl,
    feed: Arc<Feed>,
    task: tokio::task::JoinHandle<()>,
}

/// Become a guest of the room `ticket` names, as `me_id` (the join route
/// picked it: `as`, else the default identity): state `connecting` now, the
/// dial and everything after in a task of its own. `on_end` is called if
/// the role ends by itself (refused, kicked, the host closing, a failure).
#[allow(clippy::too_many_arguments)]
pub(crate) fn start(
    feed: Arc<Feed>,
    ticket: CorohTicket,
    me_id: Identity,
    name: Option<String>,
    no_relay: bool,
    repo: GuestRepo,
    fetch: Fetcher,
    spill: Arc<Spill>,
    (join_key, ports, push_cfg): (Option<String>, PortsConfig, PushConfig),
    on_end: impl FnOnce() + Send + 'static,
) -> GuestRole {
    let conn: Arc<Mutex<Option<iroh::endpoint::Connection>>> = Default::default();
    let room = EndpointId(*ticket.addr.id.as_bytes());
    let ctl = GuestCtl {
        room,
        identity_name: Arc::from(me_id.name.as_str()),
        mirror: Default::default(),
        chat: Default::default(),
        rows: Default::default(),
        cmd: Default::default(),
        rows_lock: Default::default(),
        doing: Default::default(),
        ports: Arc::new(GuestPorts::new(ports, conn.clone())),
        conn,
        sync_lock: Default::default(),
        fetch_running: Default::default(),
        repo: Arc::new(repo),
        fetch: Arc::new(fetch),
        join_key: join_key.map(Arc::from),
        last_ports: Default::default(),
        offers: Default::default(),
        push_cfg,
        watching: Default::default(),
        changes: Arc::new(Changes::of(room)),
        spill,
    };
    let task = tokio::spawn(run(ctl.clone(), feed.clone(), ticket, me_id, name, no_relay, on_end));
    GuestRole { ctl, feed, task }
}

impl GuestRole {
    /// Leave (a polite `Bye`, also while pending) and stop the pump. The
    /// `ended` event, with `reason`, goes on the feed first unless the role
    /// had already ended.
    pub async fn end(&mut self, reason: &str) {
        self.ctl.mirror.lock().unwrap().leaving = true;
        let cmd = self.ctl.cmd.lock().unwrap().take();
        finish(&self.ctl, &self.feed, reason, None, None);
        let wait = match cmd {
            Some(tx) => {
                let _ = tx.send(GuestCmd::Leave).await;
                Duration::from_secs(3)
            }
            // Still dialing (or already over): a dial that lands now leaves
            // by itself (`leaving`).
            None => Duration::from_secs(1),
        };
        let _ = tokio::time::timeout(wait, &mut self.task).await;
        self.task.abort();
        // Room end's deletion of `host-wip`, before the daemon exits.
        if let Some(t) = self.ctl.fetch.take_end_task() {
            let _ = tokio::time::timeout(Duration::from_secs(3), t).await;
        }
        // A copy the room's end stopped deletes its staging folder first.
        if let Some(c) = self.ctl.fetch.current_clone().filter(|c| c.running()) {
            c.wait(super::clone_guest::END_WAIT).await;
        }
    }
}

/// End the role once: state `ended`, the reason kept (with a fixed detail,
/// or a refusal's code), the `ended` event on the feed, the connection's
/// command sender dropped. `false` if it had already ended.
fn finish(ctl: &GuestCtl, feed: &Feed, reason: &str, detail: Option<&'static str>, deny: Option<DenyCode>) -> bool {
    {
        let mut m = ctl.mirror.lock().unwrap();
        if m.ended.is_some() {
            return false;
        }
        m.state = GuestState::Ended;
        m.ended = Some(Ended { reason: reason.to_string(), detail, deny });
        m.join = None;
        m.members.clear();
        m.code = HostCode::default();
        m.same_repo = None;
        m.acks.clear();
        // Every listener closed and every forwarded connection cut, under
        // the same lock: a state that says `ended` never has a port still
        // listening. (Mirror, then ports: the order state reads take.)
        ctl.ports.end();
    }
    ctl.cmd.lock().unwrap().take();
    ctl.conn.lock().unwrap().take();
    fetch_guest::end_room(ctl);
    offer_guest::end_room(ctl);
    ctl.watching.end();
    ctl.changes.end();
    ctl.spill.clear();
    ctl.fetch.limit.reset();
    feed.push(event("ended", json!({ "reason": reason })));
    true
}

async fn run(
    ctl: GuestCtl,
    feed: Arc<Feed>,
    ticket: CorohTicket,
    me_id: Identity,
    name: Option<String>,
    no_relay: bool,
    on_end: impl FnOnce() + Send + 'static,
) {
    let mut on_end = Some(on_end);
    let mut end = |e: End| {
        if finish(&ctl, &feed, e.reason, e.detail, e.deny)
            && let Some(f) = on_end.take()
        {
            f();
        }
    };
    let name = name.unwrap_or_else(|| me_id.display.clone());
    let GuestHandle { cmd_tx, mut events } =
        match guest::connect(GuestSetup { ticket, me_id, name, code: None, no_relay }).await {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("guest: dial failed: {e:#}");
                end(End::failed("couldn't reach the host"));
                return;
            }
        };
    {
        let mut cmd = ctl.cmd.lock().unwrap();
        if ctl.mirror.lock().unwrap().leaving {
            let _ = cmd_tx.try_send(GuestCmd::Leave);
        } else {
            *cmd = Some(cmd_tx);
        }
    }
    let pump = Pump { ctl: &ctl, feed: &feed };
    let sender = send_activity(&ctl);
    let commits = tell_commits(&ctl);
    tokio::pin!(sender, commits);
    let mut sending = true;
    loop {
        // Polled side by side: a full command queue never holds up events.
        let ev = tokio::select! {
            ev = events.recv() => ev,
            () = &mut commits => continue,
            () = &mut sender, if sending => {
                sending = false;
                continue;
            }
        };
        let over = matches!(ev, None | Some(GuestEvent::Closed(_)));
        if let Some(e) = pump.on(ev) {
            end(e);
        }
        if over {
            break;
        }
    }
}

/// Send each change of what this guest's Claude is doing, at most one every
/// [`ACTIVITY_GAP`]: the newest is always sent, ones it replaced meanwhile
/// are not. Ends when the connection has.
async fn send_activity(ctl: &GuestCtl) {
    let mut rx = ctl.doing.subscribe();
    while rx.changed().await.is_ok() {
        let now = rx.borrow_and_update().clone();
        if !ctl.send(GuestCmd::Activity(now)).await {
            return;
        }
        tokio::time::sleep(ACTIVITY_GAP).await;
    }
}

/// Every [`HEAD_POLL`], tell the members that watch for them of the commits
/// made here on any local branch since the last look, in the host's
/// repository as this guest has it ([`fetch_guest::room_repo`]). Never ends.
async fn tell_commits(ctl: &GuestCtl) {
    loop {
        let repo = fetch_guest::room_repo(ctl);
        let looked = repo.clone();
        for c in ctl.changes.poll(move || looked, Tips::Branches, ctl.watching.commit_globs()).await {
            // The host may have said meanwhile that it is another.
            if !repo.as_ref().is_some_and(|r| still(ctl, r)) {
                break;
            }
            ctl.send(GuestCmd::Commits { to: c.to, count: c.count, paths: c.paths, more: c.more }).await;
        }
        tokio::time::sleep(HEAD_POLL).await;
    }
}

/// Whether `repo` is still the one the room may be told about.
fn still(ctl: &GuestCtl, repo: &Arc<coroh_git::Repo>) -> bool {
    fetch_guest::room_repo(ctl).is_some_and(|now| Arc::ptr_eq(&now, repo))
}

/// How [`Pump::on`] ends the role.
struct End {
    reason: &'static str,
    detail: Option<&'static str>,
    deny: Option<DenyCode>,
}

impl End {
    fn plain(reason: &'static str) -> End {
        End { reason, detail: None, deny: None }
    }

    fn failed(detail: &'static str) -> End {
        End { reason: "failed", detail: Some(detail), deny: None }
    }
}

struct Pump<'a> {
    ctl: &'a GuestCtl,
    feed: &'a Arc<Feed>,
}

impl Pump<'_> {
    /// Apply one event; `Some` when it ends the role.
    fn on(&self, ev: Option<GuestEvent>) -> Option<End> {
        let ev = match ev {
            // The connection task is gone without a word: a clean end.
            None => GuestEvent::Closed(None),
            Some(ev) => ev,
        };
        if self.ctl.mirror.lock().unwrap().ended.is_some() {
            return None;
        }
        match ev {
            GuestEvent::Pending { code, host_name } => {
                let code = short(&code, CODE_MAX_CHARS);
                let host_name = short(&host_name, MAX_NAME_CHARS);
                {
                    let mut m = self.ctl.mirror.lock().unwrap();
                    m.state = GuestState::Pending;
                    m.asked = true;
                    m.join = Some((code.clone(), host_name.clone()));
                    m.host_name = Some(host_name.clone());
                }
                self.feed.push(event(
                    "join",
                    json!({ "state": "pending", "code": code, "host_name": host_name }),
                ));
            }
            GuestEvent::NeedCode => {
                {
                    let mut m = self.ctl.mirror.lock().unwrap();
                    m.state = GuestState::NeedCode;
                    m.join = None;
                }
                self.feed.push(event("join", json!({ "state": "need_code" })));
            }
            GuestEvent::Welcome { kind, you, host, conn } => {
                {
                    let mut m = self.ctl.mirror.lock().unwrap();
                    m.state = GuestState::Joined;
                    m.pressed = m.asked;
                    m.join = None;
                    m.kind = Some(kind);
                    m.me = Some(you);
                    m.host_identity = Some(host);
                }
                *self.ctl.conn.lock().unwrap() = Some(conn);
                self.feed.push(event("join", json!({ "state": "joined", "me": hex::encode(you.0) })));
            }
            GuestEvent::History(h) => h.iter().for_each(|(e, ok)| self.chat(e, *ok)),
            GuestEvent::Chat(e, ok) => self.chat(&e, ok),
            GuestEvent::Presence(mut members) => {
                for m in &mut members {
                    m.name = short(&m.name, MAX_NAME_CHARS);
                }
                let v = members.iter().map(member_json).collect::<Vec<_>>();
                {
                    let mut m = self.ctl.mirror.lock().unwrap();
                    if let Some(h) = members.iter().find(|x| x.role == Role::Host) {
                        m.host_name = Some(h.name.clone());
                    }
                    let room = self.ctl.room;
                    m.sessions.retain(|p, _| *p == room || members.iter().any(|x| x.peer == *p));
                    m.members = members;
                    if let Some(room) = m.room() {
                        self.ctl.watching.on_presence(room);
                    }
                }
                self.feed.push(event("presence", json!({ "members": v })));
            }
            GuestEvent::RoomState { locked } => {
                self.ctl.mirror.lock().unwrap().locked = locked;
                self.feed.push(event("room", json!({ "locked": locked })));
            }
            GuestEvent::Notice(text) => {
                let text = short(&text, SHORT_MAX_CHARS);
                self.feed.push(event("notice", json!({ "text": text })));
            }
            // Already checked by the connection. Members only, so the host
            // can't grow this without a bound.
            GuestEvent::Activity { from, activity } => {
                let ev = activity_event(from, &activity);
                let is_me = {
                    let mut m = self.ctl.mirror.lock().unwrap();
                    if !m.members.iter().any(|x| x.peer == from) {
                        return None;
                    }
                    if let Some(room) = m.room() {
                        self.ctl.watching.on_activity(room, from, &activity, Instant::now());
                    }
                    m.sessions.insert(from, activity.clone());
                    m.me == Some(from)
                };
                if !is_me && let Some(repo) = fetch_guest::room_repo(self.ctl) {
                    let (ctl, asked, looked) = (self.ctl.clone(), self.ctl.clone(), repo.clone());
                    let may = move || if still(&asked, &looked) { May::ALL } else { May::default() };
                    self.ctl.changes.on_activity(from, &activity, move || Some(repo), may, move |path| async move {
                        ctl.send(GuestCmd::Overlap { with: from, path }).await;
                    });
                }
                self.feed.push(ev);
            }
            GuestEvent::Watches { from, watches } => {
                let kept = {
                    let m = self.ctl.mirror.lock().unwrap();
                    m.room().is_some_and(|room| self.ctl.watching.on_watches(room, from, &watches, Instant::now()))
                };
                if kept {
                    self.feed.push(watches_event(from, &watches));
                }
            }
            GuestEvent::Commits { from, count, paths, more } => {
                if let Some(room) = self.ctl.mirror.lock().unwrap().room() {
                    self.ctl.watching.on_commits(room, from, count, &paths, more);
                }
            }
            GuestEvent::Overlap { editor, other, path } => {
                let shown = {
                    let m = self.ctl.mirror.lock().unwrap();
                    m.room().is_some_and(|room| self.ctl.watching.on_overlap(room, editor, other, &path))
                };
                if shown {
                    self.feed.push(overlap_event(editor, other, &path));
                }
            }
            GuestEvent::Rows(rows) => {
                if let Some(room) = self.ctl.mirror.lock().unwrap().room() {
                    self.ctl.watching.on_rows(room, &rows);
                }
                self.rows(rows);
            }
            // What was said before this guest came is no update.
            GuestEvent::RowHistory { rows, .. } => self.rows(rows),
            // Which commit the host is on comes with the answer to the
            // question asked here; until then the last one stands.
            GuestEvent::Code { grant } => {
                let ev = {
                    let mut m = self.ctl.mirror.lock().unwrap();
                    m.code.grant = grant;
                    if !grant.commits {
                        m.code = HostCode { grant, ..HostCode::default() };
                    }
                    m.code.json()
                };
                self.feed.push(event("code", ev));
                if grant.commits {
                    fetch_guest::relate_soon(self.ctl);
                }
            }
            // Already checked by the connection. Offers only; a port no
            // longer listed is closed here. The same list again changes
            // nothing. The numbers each would take are probed off the
            // pump, one bounded round at a time.
            // Already checked by the connection (a `CoClaude` room only).
            GuestEvent::Offers { open } => offer_guest::on_open(self.ctl, self.feed, open),
            GuestEvent::OfferState { n, state } => offer_guest::on_state(self.ctl, self.feed, n, state),
            GuestEvent::RowsAck { taken, duplicates } => {
                // None waiting: a host answering more than it was asked.
                if let Some(tx) = self.ctl.mirror.lock().unwrap().acks.pop_front() {
                    let _ = tx.send((taken, duplicates));
                }
            }
            GuestEvent::Ports(list) => {
                let was: Vec<u16> = self.ctl.ports.view().iter().map(|p| p.port).collect();
                if self.ctl.ports.offer(list.clone()) {
                    let host = self.ctl.mirror.lock().unwrap().host_identity;
                    if let Some(identity) = host {
                        self.ctl.watching.on_ports(Sender { peer: self.ctl.room, identity }, &was, &list);
                    }
                    push_ports(self.ctl, self.feed);
                    predict_soon(self.ctl, self.feed);
                }
            }
            // The host's words are dropped here: not kept, not on the
            // feed, not logged.
            GuestEvent::Kicked(_) => {
                self.feed.push(event("kicked", json!({})));
                return Some(End::plain("kicked"));
            }
            GuestEvent::Denied(reason) => {
                let code = DenyCode::classify(&reason, coroh_proto::PROTO_VERSION);
                tracing::info!(code = code.as_str(), "guest: join refused");
                return Some(End { reason: "denied", detail: None, deny: Some(code) });
            }
            GuestEvent::Closed(None) => {
                let left = self.ctl.mirror.lock().unwrap().leaving;
                return Some(End::plain(if left { "left" } else { "host_closed" }));
            }
            GuestEvent::Closed(Some(f)) => {
                tracing::warn!("guest: connection failed: {}", f.msg);
                return Some(End::failed(f.kind.detail()));
            }
        }
        None
    }

    /// Rows of the room into the store and onto the feed; this guest's own
    /// among them say where its capture stands.
    fn rows(&self, rows: Vec<Row>) {
        let me = {
            let mut m = self.ctl.mirror.lock().unwrap();
            let me = m.me;
            for r in rows.iter().filter(|r| Some(r.from) == me && is_place(r.kind)) {
                // Forward only: an echo said again names nothing.
                if let Some(at) = m.sent.iter().position(|k| *k == (r.id, r.idx)) {
                    m.sent.drain(..=at);
                    m.last_row = Some((r.id, r.idx));
                }
            }
            me
        };
        for v in keep_rows(&self.ctl.rows, rows, me) {
            self.feed.push(event("row", json!({ "row": v })));
        }
    }

    /// One chat entry into the store and onto the feed (an entry the store
    /// already has is dropped).
    fn chat(&self, e: &ChatEntry, verified: bool) {
        let ev = event(
            "chat",
            json!({
                "seq": e.seq,
                "ts": e.ts_ms,
                "who": short(&e.from_name, MAX_NAME_CHARS),
                "from": e.from.map(|p| hex::encode(p.0)),
                "kind": match e.kind { ChatKind::Human => "human", ChatKind::System => "system" },
                "text": clean_chat(&e.text).chars().take(MAX_LINE_CHARS).collect::<String>(),
                "verified": verified,
            }),
        );
        if self.ctl.chat.lock().unwrap().push(e.seq, &ev) {
            {
                let mut m = self.ctl.mirror.lock().unwrap();
                m.chat_seq = m.chat_seq.max(e.seq);
            }
            self.feed.push(ev);
        }
    }
}

/// A host-chosen short string, made one clean line of at most `max`
/// characters.
pub(crate) fn short(raw: &str, max: usize) -> String {
    let line = clean_line(raw);
    match line.char_indices().nth(max) {
        // Clean again: a cut can leave a trailing space.
        Some((at, _)) => clean_line(&line[..at]),
        None => line,
    }
}

/// The 8 lowercase hex digits a guest's links name the host by: the start
/// of the identity it proved (host-owned, never host-written text).
pub(crate) fn host8(identity: IdentityId) -> String {
    hex::encode(&identity.0[..4])
}

/// The links an open port is shown with (display only): the per-host name
/// first (its own host name, so its own origin, in browsers that map
/// `*.localhost` to loopback; not a cookie jar of its own: a page there
/// can set a cookie for `coroh.localhost` that every other host's port
/// receives, and `host8` is 32 bits), the plain one second, `127.0.0.1`
/// when only that family is bound.
pub(crate) fn port_links(port: u16, local: u16, v6: bool, host8: &str) -> (String, String) {
    let named = format!("http://{port}.{host8}.coroh.localhost:{local}/");
    let plain = if v6 { format!("http://localhost:{local}/") } else { format!("http://127.0.0.1:{local}/") };
    (named, plain)
}

/// One offered port as state and the feed show it.
pub(crate) fn port_json(p: &PortView, host: Option<IdentityId>) -> Value {
    let links = match (p.opened, p.local, host) {
        (true, Some(local), Some(h)) => {
            let (named, plain) = port_links(p.port, local, p.v6, &host8(h));
            json!({ "named": named, "plain": plain })
        }
        _ => Value::Null,
    };
    json!({
        "port": p.port,
        "local": p.local,
        "opened": p.opened,
        "loopback": p.opened.then_some(if p.v6 { "both" } else { "127.0.0.1" }),
        "links": links,
        "conns": p.conns,
        "bytes_sent": p.sent,
        "bytes_received": p.received,
        "last_error": p.last.map(|r| json!({ "code": r.code(), "message": r.message() })),
    })
}

pub(crate) fn ports_json(ports: &[PortView], host: Option<IdentityId>) -> Value {
    json!(ports.iter().map(|p| port_json(p, host)).collect::<Vec<_>>())
}

/// The guest's `ports` event: every offered port as state shows it now,
/// unless the last one showed the same.
pub(crate) fn push_ports(ctl: &GuestCtl, feed: &Feed) {
    let host = {
        let m = ctl.mirror.lock().unwrap();
        if m.ended.is_some() {
            return;
        }
        m.host_identity
    };
    let body = json!({ "role": "guest", "ports": ports_json(&ctl.ports.view(), host) });
    {
        let mut last = ctl.last_ports.lock().unwrap();
        if last.as_ref() == Some(&body) {
            return;
        }
        *last = Some(body.clone());
    }
    feed.push(event("ports", body));
}

/// Ask for a probe round of the offered ports
/// ([`GuestPorts::predict_soon`]); a changed prediction goes on the feed.
pub(crate) fn predict_soon(ctl: &GuestCtl, feed: &Arc<Feed>) {
    let (c, f) = (ctl.clone(), feed.clone());
    ctl.ports.predict_soon(move || push_ports(&c, &f));
}

/// From a state read ([`GuestPorts::refresh_soon`]): never waits.
pub(crate) fn refresh_soon(ctl: &GuestCtl, feed: &Arc<Feed>) {
    let (c, f) = (ctl.clone(), feed.clone());
    ctl.ports.refresh_soon(move || push_ports(&c, &f));
}

pub(crate) fn kind_str(k: RoomKind) -> &'static str {
    match k {
        RoomKind::Chat => "chat",
        RoomKind::CoClaude => "co_claude",
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_strings_are_cleaned_and_capped() {
        assert_eq!(short("  ha\u{1b}[31mna\u{202e} \n x ", 32), "ha [31mna x");
        let long = format!("{} {}", "a".repeat(9), "b".repeat(300));
        assert_eq!(short(&long, 10), "a".repeat(9), "cut, and the trailing space gone");
        assert_eq!(short(&"é".repeat(300), 200).chars().count(), 200);
        assert_eq!(short("1234-5678-9abc-def0-zzzz", CODE_MAX_CHARS), "1234-5678-9abc-d");
    }
}
