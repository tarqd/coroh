//! The host role: a `CoClaude` approval room run through
//! [`crate::host::start`], and a pump that turns the host's frames into
//! feed events, keeps the mirror `/v1/state` serves and fills the chat store
//! `/v1/chat` serves.
//!
//! The pump puts no `row` and no `session` event on the feed: the host's
//! client is the source of both, and `/v1/rows` and `/v1/session` answer
//! them (the room loop doesn't even hand `Rows` frames to the host).
//!
//! Exposure notices ([`Exposure`]) are feed `notice`s with `exposure: true`
//! and a `code`, and stand in [`Mirror::exposure`] (one entry per code, the
//! newest `ts`) until what they announce is undone or the room ends.
//!
//! Code sharing ([`set_grant`], [`sync_host`](super::sync_host)): the
//! room's grant, mirrored with the host's HEAD and branch for `/v1/state`;
//! each level turned on puts up its exposure notice (`code_commits`,
//! `code_uncommitted`) and turning it off takes it down. While `commits` is
//! on, HEAD is read every [`HEAD_POLL`] and handed to the room, which tells
//! guests when it changes. Every `HostMsg::Code` the room broadcasts becomes
//! a `code` feed event with the host's own HEAD and branch. Ending the role
//! deletes the room's snapshot ref (`refs/coroh/<room>/wip`) and its ledger
//! entry, after the room's transfers are cut.
//!
//! Shared ports ([`forward_host`](super::forward_host)): every
//! `HostMsg::Ports` the room broadcasts becomes a `ports` feed event; the
//! list itself, with each port's counters, is read from the room's forward
//! counters ([`HostCtl::fwd`]), which the room loop keeps in step with it.
//! While ports are shared, each join request in state and in the
//! `requests` event names them (what admitting gives; while anyone waits,
//! each change of the list sends the `requests` event again, after the
//! `ports` event, so the latest one is never stale), and the `admitted`
//! notice says the guest got them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use coroh_proto::crypto::{Verified, verify_entry};
use coroh_proto::{
    ChatEntry, ChatKind, CodeGrant, EndpointId, HostMsg, IdentityId, JoinRequest, Member, Role,
    RoomKind, SessionInfo, SessionStatus,
};
use coroh_room::{
    HostAction, HostActionError, KnownPeer, RoomInput, RowDraft, RowsError, RowsOutcome,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::feed::{Feed, event};
use super::forward_host;
use super::offer_host::{OfferHost, TakeConfig};
use super::store::ChatStore;
use super::sync_host::{Code, Head};
use crate::host::{self, FwdShared, HostHandle, HostSetup, LoopIn, RoomSnapshot, SyncServer};
use crate::identity;

/// Exposure notice texts (each widens what guests can read).
pub(crate) const SHARED: &str = "sharing this session: anyone you admit can read this conversation from this point on, including the rest of a turn that is running now";
pub(crate) const ADMITTED: &str =
    "a guest was let in: they can read this conversation since you started sharing";
/// [`ADMITTED`] while any code sharing level is on.
pub(crate) const ADMITTED_CODE: &str = "a guest was let in: they can read this conversation since you started sharing, and the code you share";
pub(crate) const CODE_COMMITS: &str =
    "guests can copy the commits your checkout is on, with their history, each time they ask";
pub(crate) const CODE_UNCOMMITTED: &str = "guests can list and read your uncommitted changes, including new files that .gitignore does not exclude; they are not checked for secrets";

/// How often HEAD is read while `commits` is shared.
pub(crate) const HEAD_POLL: Duration = Duration::from_secs(5);
pub(crate) const UNLOCKED: &str =
    "the room is unlocked: anyone with the ticket can ask to join again";
pub(crate) const TOOL_RESULTS: &str = "tool results are now shared with guests";
pub(crate) const OFFERS: &str = "guests can offer commits; taking an offer copies them into this repository under refs/coroh/, nothing more";
/// What [`ADMITTED`] gains while the host takes offers.
pub(crate) const ADMITTED_OFFERS: &str = ", and may offer you commits";

/// A change that widens what guests can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Exposure {
    /// `POST /v1/share` succeeded; stands until the room ends.
    Shared,
    /// `POST /v1/admit` succeeded; stands until the room ends. `code`:
    /// while code was shared; `ports`: the ports shared then; `offers`:
    /// while the host took offers (the text says so).
    Admitted { code: bool, ports: Vec<u16>, offers: bool },
    /// The room went from locked to unlocked; stands until it is locked.
    Unlocked,
    /// Tool results went from off to on; stands until they are turned off.
    ToolResults,
    /// Code sharing's `commits` level went on; stands until it goes off.
    CodeCommits,
    /// Code sharing's `uncommitted` level went on; stands until it goes off.
    CodeUncommitted,
    /// Ports are shared, these now (`POST /v1/forward`); each port added
    /// announces it again, stopping one corrects the standing text, and it
    /// stands until the last is stopped.
    Ports(Vec<u16>),
    /// Taking offers went on (`POST /v1/offers/accept`); stands until it
    /// goes off.
    Offers,
}

impl Exposure {
    pub fn code(&self) -> &'static str {
        match self {
            Exposure::Shared => "shared",
            Exposure::Admitted { .. } => "admitted",
            Exposure::Unlocked => "unlocked",
            Exposure::ToolResults => "tool_results",
            Exposure::CodeCommits => "code_commits",
            Exposure::CodeUncommitted => "code_uncommitted",
            Exposure::Ports(_) => "ports",
            Exposure::Offers => "offers",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Exposure::Shared => SHARED.into(),
            Exposure::Admitted { code, ports, offers } => {
                let base = match (code, ports.is_empty()) {
                    (false, true) => ADMITTED.to_string(),
                    (true, true) => ADMITTED_CODE.to_string(),
                    (false, false) => format!("{ADMITTED}, and your local {}", forward_host::list_text(ports)),
                    (true, false) => {
                        format!("{ADMITTED}, the code you share, and your local {}", forward_host::list_text(ports))
                    }
                };
                if *offers { format!("{base}{ADMITTED_OFFERS}") } else { base }
            }
            Exposure::Unlocked => UNLOCKED.into(),
            Exposure::ToolResults => TOOL_RESULTS.into(),
            Exposure::CodeCommits => CODE_COMMITS.into(),
            Exposure::CodeUncommitted => CODE_UNCOMMITTED.into(),
            Exposure::Ports(ports) => forward_host::exposure_text(ports),
            Exposure::Offers => OFFERS.into(),
        }
    }
}

/// What `/v1/state` serves, kept from the host's frames and the room loop's
/// answers.
#[derive(Debug, Default)]
pub(crate) struct Mirror {
    pub locked: bool,
    pub members: Vec<Member>,
    pub requests: Vec<JoinRequest>,
    pub chat_seq: u64,
    /// The room is over (stopped, lease, or its loop ended).
    pub ended: bool,
    /// The standing exposure notices, oldest first, one per kind, with the
    /// time (ms) of the newest.
    pub exposure: Vec<(Exposure, u64)>,
    /// The last session state, row seq and last row read from the room loop.
    pub session: SessionInfo,
    pub row_seq: u64,
    pub last_row: Option<([u8; 16], u16)>,
    /// The room's code grant.
    pub grant: CodeGrant,
    /// The host's HEAD and branch, as last read.
    pub head: Head,
}

impl Mirror {
    /// `exposure` as `/v1/state` serves it.
    pub fn exposure_json(&self) -> Vec<Value> {
        self.exposure
            .iter()
            .map(|(x, ts)| json!({ "code": x.code(), "text": x.text(), "ts": ts }))
            .collect()
    }
}

/// What a request handler needs to act on the room (cheap to clone).
#[derive(Clone)]
pub(crate) struct HostCtl {
    pub loop_tx: mpsc::UnboundedSender<LoopIn>,
    pub ticket: String,
    pub me: EndpointId,
    pub identity: IdentityId,
    /// The name of this person's own identity the room runs as (an
    /// identity label: own-machine, strict charset).
    pub identity_name: Arc<str>,
    pub mirror: Arc<Mutex<Mirror>>,
    pub chat: Arc<Mutex<ChatStore>>,
    /// The share point the client gave `POST /v1/share` (opaque: the
    /// newest transcript id at share time), fixed for the room's life and
    /// served by `/v1/state`; never sent to guests.
    pub anchor: Option<String>,
    feed: Arc<Feed>,
    /// Held across a `/v1/session` round trip, so the exposure it decides on
    /// follows the order the room applied the changes in.
    session_lock: Arc<tokio::sync::Mutex<()>>,
    /// The same for `/v1/sync/grant`.
    grant_lock: Arc<tokio::sync::Mutex<()>>,
    /// The same for the port routes (and an admit, whose notice names the
    /// ports shared).
    pub(super) ports_lock: Arc<tokio::sync::Mutex<()>>,
    /// The room's forward counters: the shared ports (kept in step with
    /// the room's list by the room loop), each with its connections, bytes
    /// and the family it keeps to.
    pub fwd: Arc<FwdShared>,
    /// The repository the share named, or why there is none.
    pub code: Code,
    /// The key the share was made with (`grant_key`): turning a code level
    /// on needs it, turning one off does not. Only the client that shared
    /// holds it (the mod, in memory); it is in no answer, no state, no file
    /// and no log, so the token the info file gives every process of this
    /// user is not enough to widen the grant. `None`: no level can go on.
    pub grant_key: Option<Arc<str>>,
    /// Guests' offers back, and taking them (`offer_host`).
    pub offers: Arc<OfferHost>,
}

impl HostCtl {
    /// The shared ports now, ascending (none once the room has ended).
    pub fn ports(&self) -> Vec<u16> {
        if self.mirror.lock().unwrap().ended {
            return Vec::new();
        }
        self.fwd.listed()
    }

    /// Announce `x` on the feed and keep it in the standing list.
    pub fn expose(&self, x: Exposure) {
        expose(&self.feed, &self.mirror, x);
    }

    /// Take down the standing notice `code`.
    pub fn unexpose(&self, code: &str) {
        self.mirror.lock().unwrap().exposure.retain(|(x, _)| x.code() != code);
    }
}

/// The running host role.
pub(crate) struct HostRole {
    pub ctl: HostCtl,
    handle: Option<HostHandle>,
    pump: tokio::task::JoinHandle<()>,
    head_poll: Option<tokio::task::JoinHandle<()>>,
}

/// Open the room as `me_id` (the share route picked it: `as`, else the
/// default identity): approval, `CoClaude`, with the repository the share
/// named and its grant key ([`HostCtl::grant_key`]), each guest's outbound
/// byte budget, the forward and PUSH streams' time bounds and a take's
/// bounds. `on_end` is called if the room loop ends by itself.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start(
    feed: Arc<Feed>,
    me_id: identity::Identity,
    name: Option<String>,
    anchor: Option<String>,
    no_relay: bool,
    (guest_queue_bytes, fwd_limits, push_limits, take_cfg): (usize, host::FwdLimits, host::PushLimits, TakeConfig),
    (code, grant_key): (Code, Option<String>),
    on_end: impl FnOnce() + Send + 'static,
) -> Result<HostRole> {
    let identity = me_id.id();
    let offers = OfferHost::new(take_cfg, feed.clone(), code.clone());
    let identity_name = me_id.name.clone();
    let host_name = name.unwrap_or_else(|| me_id.display.clone());
    let known: HashMap<IdentityId, KnownPeer> = identity::peers()?
        .into_iter()
        .map(|p| {
            (
                p.id,
                KnownPeer {
                    label: p.label,
                    kind: p.kind,
                },
            )
        })
        .collect();
    let handle = host::start(HostSetup {
        me_id,
        room_key: None,
        room_lock: None,
        host_name,
        allow: Default::default(),
        known,
        join_code: false,
        no_relay,
        ticket_file: None,
        kind: RoomKind::CoClaude,
        guest_queue_bytes,
        sync_request_timeout: coroh_proto::sync::REQUEST_TIMEOUT,
        sync_server: code
            .host()
            .map(|h| h.clone() as Arc<dyn SyncServer>),
        sync_idle: coroh_proto::sync::IDLE,
        sync_pack_bytes: coroh_proto::sync::PACK_BYTES_DEFAULT,
        sync_min_rate: host::SYNC_MIN_RATE,
        fwd_limits,
        fwd_notify: Some(forward_host::notifier(feed.clone())),
        push_server: code.host().map(|_| offers.clone() as Arc<dyn host::PushServer>),
        push_limits,
    })
    .await?;
    attach(feed, handle, (identity, identity_name), anchor, (code, grant_key, offers), on_end).await
}

/// The rest of [`start`] once the room is open: the mirror, the pump and
/// the HEAD poll around `handle`, a room hosted by `identity` (saved here
/// as `identity_name`), whose PUSH server is `offers`.
pub(crate) async fn attach(
    feed: Arc<Feed>,
    mut handle: HostHandle,
    (identity, identity_name): (IdentityId, String),
    anchor: Option<String>,
    (code, grant_key, offers): (Code, Option<String>, Arc<OfferHost>),
    on_end: impl FnOnce() + Send + 'static,
) -> Result<HostRole> {
    if let Some(h) = code.host() {
        h.set_room(handle.me);
    }
    offers.set_room(handle.me);
    let head = match code.host() {
        Some(h) => read_head(h).await,
        None => Head::default(),
    };
    let snap = snapshot(&handle.loop_tx)
        .await
        .context("reading the new room")?;
    let mirror = Arc::new(Mutex::new(Mirror {
        locked: snap.locked,
        members: snap.members,
        requests: Vec::new(),
        chat_seq: snap.chat_seq,
        ended: false,
        exposure: Vec::new(),
        session: snap.session,
        row_seq: snap.row_seq,
        last_row: snap.last_row,
        grant: CodeGrant::NONE,
        head: head.clone(),
    }));
    if code.host().is_some() {
        let _ = handle.loop_tx.send(LoopIn::Input(head_input(&head)));
    }
    let chat = Arc::new(Mutex::new(ChatStore::default()));
    let ctl = HostCtl {
        loop_tx: handle.loop_tx.clone(),
        ticket: handle.ticket.clone(),
        me: handle.me,
        identity,
        identity_name: Arc::from(identity_name),
        mirror: mirror.clone(),
        chat: chat.clone(),
        anchor,
        feed: feed.clone(),
        session_lock: Default::default(),
        grant_lock: Default::default(),
        ports_lock: Default::default(),
        fwd: handle.fwd.clone(),
        code: code.clone(),
        grant_key: grant_key.map(Arc::from),
        offers: offers.clone(),
    };
    let host_rx = handle.take_host_rx();
    let pump = tokio::spawn(pump(host_rx, feed, mirror, chat, (handle.fwd.clone(), offers), handle.me, on_end));
    let head_poll = code.host().is_some().then(|| tokio::spawn(poll_head(ctl.clone())));
    Ok(HostRole {
        ctl,
        handle: Some(handle),
        pump,
        head_poll,
    })
}

/// HEAD and its branch, read off the runtime.
pub(crate) async fn read_head(h: &Arc<super::sync_host::CodeHost>) -> Head {
    let h = h.clone();
    tokio::task::spawn_blocking(move || h.head())
        .await
        .unwrap_or_default()
}

fn head_input(head: &Head) -> RoomInput {
    RoomInput::HostHead {
        head: head.head,
        branch: head.branch.clone().unwrap_or_default(),
    }
}

/// Keep the mirror's HEAD fresh, and the room's (which tells guests). The
/// mirror is only ever set here, so it always equals what the room was
/// last told.
pub(crate) fn note_head(ctl: &HostCtl, head: Head) {
    let changed = {
        let mut m = ctl.mirror.lock().unwrap();
        std::mem::replace(&mut m.head, head.clone()) != head
    };
    if changed {
        let _ = ctl.loop_tx.send(LoopIn::Input(head_input(&head)));
    }
}

/// While `commits` is shared, read HEAD every [`HEAD_POLL`].
async fn poll_head(ctl: HostCtl) {
    let Some(h) = ctl.code.host().cloned() else {
        return;
    };
    loop {
        tokio::time::sleep(HEAD_POLL).await;
        let commits = {
            let m = ctl.mirror.lock().unwrap();
            if m.ended {
                return;
            }
            m.grant.commits
        };
        if commits {
            note_head(&ctl, read_head(&h).await);
        }
    }
}

/// Why `POST /v1/sync/grant` refused to turn a level on: a fixed reason
/// code (`open_room`, a `coroh_git::Unavailable` or `Refusal` code).
pub(crate) type GrantRefused = &'static str;

/// Merge the given levels into the room's code grant; `Err` if the room
/// loop is gone. Turning a level on is refused when the repository can't
/// be shared (or, for `uncommitted`, when that level is refused there now),
/// or the room is not one where the host admits every guest. Each level
/// going on puts up its exposure notice; going off takes it down.
pub(crate) async fn set_grant(
    ctl: &HostCtl,
    commits: Option<bool>,
    uncommitted: Option<bool>,
) -> Result<std::result::Result<CodeGrant, GrantRefused>> {
    let _order = ctl.grant_lock.lock().await;
    let before = ctl.mirror.lock().unwrap().grant;
    let want = CodeGrant {
        commits: commits.unwrap_or(before.commits),
        uncommitted: uncommitted.unwrap_or(before.uncommitted),
    };
    if want.widens(before) {
        let h = match &ctl.code {
            Code::Available(h) => h.clone(),
            Code::Unavailable(u) => return Ok(Err(u.code())),
        };
        let check = h.clone();
        let refused = tokio::task::spawn_blocking(move || check.check_uncommitted())
            .await
            .map_err(|e| anyhow!("checking the repository: {e}"))?;
        match refused {
            Err(u) => return Ok(Err(u.code())),
            Ok(Some(r)) if want.uncommitted && !before.uncommitted => return Ok(Err(r.code())),
            Ok(_) => {}
        }
        if want.commits {
            // Before the grant, so the room's `Code` carries it.
            note_head(ctl, read_head(&h).await);
        }
    }
    match action(ctl, HostAction::CodeGrant(want)).await? {
        Ok(()) => {}
        Err(HostActionError::OpenRoom) => return Ok(Err("open_room")),
        Err(e) => return Err(anyhow!("the room refused the grant: {e}")),
    }
    let mut on = Vec::new();
    {
        let mut m = ctl.mirror.lock().unwrap();
        m.grant = want;
        for (level, was, now) in [
            (Exposure::CodeCommits, before.commits, want.commits),
            (Exposure::CodeUncommitted, before.uncommitted, want.uncommitted),
        ] {
            let standing = m.exposure.iter().any(|(x, _)| *x == level);
            if !now {
                m.exposure.retain(|(x, _)| *x != level);
            } else if !was || !standing {
                on.push(level);
            }
        }
    }
    for x in on {
        ctl.expose(x);
    }
    Ok(Ok(want))
}

impl HostRole {
    /// End the room (guests get a clean close). The caller has already put
    /// the `ended` event on the feed.
    pub async fn end(&mut self) {
        {
            let mut m = self.ctl.mirror.lock().unwrap();
            m.ended = true;
            m.exposure.clear();
        }
        self.pump.abort();
        if let Some(p) = self.head_poll.take() {
            p.abort();
        }
        // A running take stops and sets no ref; taken refs stay.
        self.ctl.offers.end_room();
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
        }
        // Transfers are cut; now the room's snapshot ref goes.
        if let Some(h) = self.ctl.code.host().cloned() {
            let _ = tokio::task::spawn_blocking(move || h.end_room()).await;
        }
    }
}

async fn snapshot(loop_tx: &mpsc::UnboundedSender<LoopIn>) -> Result<RoomSnapshot> {
    let (tx, rx) = oneshot::channel();
    loop_tx
        .send(LoopIn::Snapshot(tx))
        .map_err(|_| anyhow!("the room loop is gone"))?;
    Ok(rx.await?)
}

/// Do a host action; `Err` if the room loop is gone.
pub(crate) async fn action(
    ctl: &HostCtl,
    action: HostAction,
) -> Result<Result<(), HostActionError>> {
    let (reply, rx) = oneshot::channel();
    ctl.loop_tx
        .send(LoopIn::Action { action, reply })
        .map_err(|_| anyhow!("the room loop is gone"))?;
    Ok(rx.await?)
}

/// Hand the room a batch of rows; `Err` if the room loop is gone. The
/// mirror's row seq and last row follow an accepted batch.
pub(crate) async fn rows(
    ctl: &HostCtl,
    rows: Vec<RowDraft>,
) -> Result<Result<RowsOutcome, RowsError>> {
    let (reply, rx) = oneshot::channel();
    ctl.loop_tx
        .send(LoopIn::Rows { rows, reply })
        .map_err(|_| anyhow!("the room loop is gone"))?;
    let out = rx.await?;
    if let Ok(o) = &out {
        let mut m = ctl.mirror.lock().unwrap();
        m.row_seq = o.row_seq;
        m.last_row = o.last_row;
    }
    Ok(out)
}

/// Merge the given fields into the room's session state; `Err` if the room
/// loop is gone. Tool results going on puts up the `tool_results` exposure
/// notice; going off takes it down.
pub(crate) async fn set_session(
    ctl: &HostCtl,
    status: Option<SessionStatus>,
    tool_results: Option<bool>,
) -> Result<SessionInfo> {
    let _order = ctl.session_lock.lock().await;
    let (reply, rx) = oneshot::channel();
    ctl.loop_tx
        .send(LoopIn::Session {
            status,
            tool_results,
            reply,
        })
        .map_err(|_| anyhow!("the room loop is gone"))?;
    let info = rx.await?;
    let standing = {
        let mut m = ctl.mirror.lock().unwrap();
        m.session = info;
        let standing = m.exposure.iter().any(|(x, _)| *x == Exposure::ToolResults);
        if standing && !info.tool_results {
            m.exposure.retain(|(x, _)| *x != Exposure::ToolResults);
        }
        standing
    };
    if info.tool_results && !standing {
        ctl.expose(Exposure::ToolResults);
    }
    Ok(info)
}

/// Bring the mirror's session state, row seq and last row up to date from
/// the room loop (a no-op once the room has ended: the last values stay).
pub(crate) async fn refresh(ctl: &HostCtl) {
    if ctl.mirror.lock().unwrap().ended {
        return;
    }
    let read = tokio::time::timeout(std::time::Duration::from_secs(2), snapshot(&ctl.loop_tx));
    if let Ok(Ok(snap)) = read.await {
        let mut m = ctl.mirror.lock().unwrap();
        m.session = snap.session;
        m.row_seq = snap.row_seq;
        m.last_row = snap.last_row;
    }
}

/// Announce `x` on the feed and keep it in the mirror's standing list (the
/// list first, so a reader that sees the event finds it in `/v1/state`).
fn expose(feed: &Feed, mirror: &Mutex<Mirror>, x: Exposure) {
    let ev = exposure_event(&x);
    {
        let mut m = mirror.lock().unwrap();
        m.exposure.retain(|(y, _)| y.code() != x.code());
        m.exposure.push((x, crate::lineio::now_ms()));
    }
    feed.push(ev);
}

async fn pump(
    mut host_rx: mpsc::UnboundedReceiver<HostMsg>,
    feed: Arc<Feed>,
    mirror: Arc<Mutex<Mirror>>,
    chat: Arc<Mutex<ChatStore>>,
    (fwd, offers): (Arc<FwdShared>, Arc<OfferHost>),
    me: EndpointId,
    on_end: impl FnOnce(),
) {
    let keep_chat = |e: &ChatEntry| {
        let ev = chat_event(e, &me);
        mirror.lock().unwrap().chat_seq = e.seq;
        chat.lock().unwrap().push(e.seq, &ev);
        feed.push(ev);
    };
    while let Some(msg) = host_rx.recv().await {
        match msg {
            HostMsg::Chat(e) => keep_chat(&e),
            HostMsg::ChatHistory(h) => h.iter().for_each(keep_chat),
            HostMsg::Presence(members) => {
                let v = members.iter().map(member_json).collect::<Vec<_>>();
                mirror.lock().unwrap().members = members;
                feed.push(event("presence", json!({ "members": v })));
            }
            HostMsg::JoinRequests(list) => {
                let ports = fwd.listed();
                let v = list.iter().map(|r| request_json(r, &ports)).collect::<Vec<_>>();
                mirror.lock().unwrap().requests = list;
                feed.push(event("requests", json!({ "requests": v })));
            }
            HostMsg::RoomState { locked } => {
                let was = {
                    let mut m = mirror.lock().unwrap();
                    if locked {
                        m.exposure.retain(|(x, _)| *x != Exposure::Unlocked);
                    }
                    std::mem::replace(&mut m.locked, locked)
                };
                feed.push(event("room", json!({ "locked": locked })));
                if was && !locked {
                    expose(&feed, &mirror, Exposure::Unlocked);
                }
            }
            HostMsg::Notice(text) => {
                feed.push(event("notice", json!({ "text": text })));
            }
            HostMsg::Code { grant, .. } => {
                let ev = {
                    let mut m = mirror.lock().unwrap();
                    m.grant = grant;
                    code_event(grant, &m.head)
                };
                feed.push(ev);
            }
            HostMsg::Ports { ports } => {
                // The standing exposure follows the room's list as it is
                // now (this frame may be older than a route's change).
                let now = fwd.listed();
                forward_host::restate(&mirror, &now);
                feed.push(event("ports", json!({ "role": "host", "ports": ports })));
                // What admitting a waiting guest gives changed: their
                // requests again, naming the list now.
                let waiting = {
                    let m = mirror.lock().unwrap();
                    m.requests.iter().map(|r| request_json(r, &now)).collect::<Vec<_>>()
                };
                if !waiting.is_empty() {
                    feed.push(event("requests", json!({ "requests": waiting })));
                }
            }
            HostMsg::Offers { open } => {
                if !open {
                    mirror.lock().unwrap().exposure.retain(|(x, _)| *x != Exposure::Offers);
                }
                offers.on_open(open);
            }
            HostMsg::OfferList(list) => offers.on_list(list).await,
            // No row or session events on the host feed (the module doc);
            // typing isn't fed.
            _ => {}
        }
    }
    offers.end_room();
    // The room loop ended by itself.
    let first = {
        let mut m = mirror.lock().unwrap();
        m.exposure.clear();
        !std::mem::replace(&mut m.ended, true)
    };
    if first {
        feed.push(event("ended", json!({ "reason": "room_closed" })));
        on_end();
    }
}

/// The `code` feed event: the grant, and the host's own HEAD and branch.
fn code_event(grant: CodeGrant, head: &Head) -> serde_json::Map<String, Value> {
    event(
        "code",
        json!({
            "grant": grant_json(grant),
            "head": head.head.map(hex::encode),
            "branch": head.branch,
        }),
    )
}

pub(crate) fn grant_json(g: CodeGrant) -> Value {
    json!({ "commits": g.commits, "uncommitted": g.uncommitted })
}

/// An exposure notice event: something now lets guests read more.
fn exposure_event(x: &Exposure) -> serde_json::Map<String, Value> {
    event(
        "notice",
        json!({ "text": x.text(), "exposure": true, "code": x.code() }),
    )
}

fn chat_event(e: &ChatEntry, room: &EndpointId) -> serde_json::Map<String, Value> {
    let verified = matches!(verify_entry(e, room), Verified::By(_));
    event(
        "chat",
        json!({
            "seq": e.seq,
            "ts": e.ts_ms,
            "who": e.from_name,
            "from": e.from.map(|p| hex::encode(p.0)),
            "kind": match e.kind { ChatKind::Human => "human", ChatKind::System => "system" },
            "text": e.text,
            "verified": verified,
        }),
    )
}

pub(crate) fn member_json(m: &Member) -> Value {
    json!({
        "peer": hex::encode(m.peer.0),
        "identity": hex::encode(m.identity.0),
        "kind": m.kind.as_str(),
        "name": m.name,
        "role": match m.role { Role::Host => "host", Role::Guest => "guest" },
    })
}

/// A join request as state and the feed show it; `ports` are the ports
/// shared now, which admitting gives the guest.
pub(crate) fn request_json(r: &JoinRequest, ports: &[u16]) -> Value {
    json!({
        "peer": hex::encode(r.peer.0),
        "identity": hex::encode(r.identity.0),
        "kind": r.kind.as_str(),
        "name": r.name,
        "known": r.known,
        "ports": ports,
    })
}
