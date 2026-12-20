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

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use coroh_proto::crypto::{Verified, verify_entry};
use coroh_proto::{
    ChatEntry, ChatKind, EndpointId, HostMsg, IdentityId, JoinRequest, Member, Role, RoomKind,
    SessionInfo, SessionStatus,
};
use coroh_room::{HostAction, HostActionError, KnownPeer, RowDraft, RowsError, RowsOutcome};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::feed::{Feed, event};
use super::store::ChatStore;
use crate::host::{self, HostHandle, HostSetup, LoopIn, RoomSnapshot};
use crate::identity;

/// Exposure notice texts (each widens what guests can read).
pub(crate) const SHARED: &str = "sharing this session: anyone you admit can read this conversation from this point on, including the rest of a turn that is running now";
pub(crate) const ADMITTED: &str =
    "a guest was let in: they can read this conversation since you started sharing";
pub(crate) const UNLOCKED: &str =
    "the room is unlocked: anyone with the ticket can ask to join again";
pub(crate) const TOOL_RESULTS: &str = "tool results are now shared with guests";

/// A change that widens what guests can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exposure {
    /// `POST /v1/share` succeeded; stands until the room ends.
    Shared,
    /// `POST /v1/admit` succeeded; stands until the room ends.
    Admitted,
    /// The room went from locked to unlocked; stands until it is locked.
    Unlocked,
    /// Tool results went from off to on; stands until they are turned off.
    ToolResults,
}

impl Exposure {
    pub fn code(self) -> &'static str {
        match self {
            Exposure::Shared => "shared",
            Exposure::Admitted => "admitted",
            Exposure::Unlocked => "unlocked",
            Exposure::ToolResults => "tool_results",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Exposure::Shared => SHARED,
            Exposure::Admitted => ADMITTED,
            Exposure::Unlocked => UNLOCKED,
            Exposure::ToolResults => TOOL_RESULTS,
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
}

impl HostCtl {
    /// Announce `x` on the feed and keep it in the standing list.
    pub fn expose(&self, x: Exposure) {
        expose(&self.feed, &self.mirror, x);
    }
}

/// The running host role.
pub(crate) struct HostRole {
    pub ctl: HostCtl,
    handle: Option<HostHandle>,
    pump: tokio::task::JoinHandle<()>,
}

/// Open the room: the default identity, approval, `CoClaude`.
/// `on_end` is called if the room loop ends by itself.
pub(crate) async fn start(
    feed: Arc<Feed>,
    name: Option<String>,
    anchor: Option<String>,
    no_relay: bool,
    guest_queue_bytes: usize,
    on_end: impl FnOnce() + Send + 'static,
) -> Result<HostRole> {
    let me_id = identity::resolve(None, None)?;
    let identity = me_id.id();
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
    let mut handle = host::start(HostSetup {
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
    })
    .await?;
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
    }));
    let chat = Arc::new(Mutex::new(ChatStore::default()));
    let ctl = HostCtl {
        loop_tx: handle.loop_tx.clone(),
        ticket: handle.ticket.clone(),
        me: handle.me,
        identity,
        mirror: mirror.clone(),
        chat: chat.clone(),
        anchor,
        feed: feed.clone(),
        session_lock: Default::default(),
    };
    let host_rx = handle.take_host_rx();
    let pump = tokio::spawn(pump(host_rx, feed, mirror, chat, handle.me, on_end));
    Ok(HostRole {
        ctl,
        handle: Some(handle),
        pump,
    })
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
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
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
    {
        let mut m = mirror.lock().unwrap();
        m.exposure.retain(|(y, _)| *y != x);
        m.exposure.push((x, crate::lineio::now_ms()));
    }
    feed.push(exposure_event(x));
}

async fn pump(
    mut host_rx: mpsc::UnboundedReceiver<HostMsg>,
    feed: Arc<Feed>,
    mirror: Arc<Mutex<Mirror>>,
    chat: Arc<Mutex<ChatStore>>,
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
                let v = list.iter().map(request_json).collect::<Vec<_>>();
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
            // No row or session events on the host feed (the module doc);
            // typing isn't fed.
            _ => {}
        }
    }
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

/// An exposure notice event: something now lets guests read more.
fn exposure_event(x: Exposure) -> serde_json::Map<String, Value> {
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

pub(crate) fn request_json(r: &JoinRequest) -> Value {
    json!({
        "peer": hex::encode(r.peer.0),
        "identity": hex::encode(r.identity.0),
        "kind": r.kind.as_str(),
        "name": r.name,
        "known": r.known,
    })
}
