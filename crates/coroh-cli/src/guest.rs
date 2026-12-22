//! `coroh join`: dial the host, wait to be let in, then chat in line mode
//! (stdin lines in, chat lines out on stdout; formats in `lineio`).
//!
//! The connection itself is [`connect`]: a task that dials, checks the
//! host's proof and that its Welcome names this guest's own endpoint as
//! `you` (else [`FailKind::UnexpectedFrame`]), every chat entry's
//! signature and counter, and every row frame against the protocol's
//! bounds ([`RowGate`]: per-row checks, seqs that only go up, a bounded
//! backlog, nothing after its last chunk, no rows in a chat room; a bad
//! frame ends the connection with [`FailKind::BadRows`]), and every code
//! grant (`CoClaude` rooms only; else [`FailKind::BadCode`]), and every port list
//! ([`ports_from_frame`]: a list breaking its bounds, or one in a chat
//! room, is taken as empty and logged; it never ends the connection), and
//! every offer frame and `RowsAck` (`Offers`, `OfferState` and `RowsAck`:
//! only in a `CoClaude` room; `OfferList`, which a host sends only to its own client, never; else
//! [`FailKind::UnexpectedFrame`]), and talks to its
//! client through [`GuestCmd`]s in and [`GuestEvent`]s out. A failure
//! carries a fixed [`FailKind`] next to its message, so a client can say
//! why without repeating host text.
//! `run` is that plus the line client, which refuses `CoClaude` rooms.
//!
//! Stdin EOF stops input but keeps the session; Ctrl-C or SIGTERM leaves
//! (a polite `Bye`), exit 0, including while waiting to be let in. Being
//! kicked or refused ends with an error (exit 1), as does the host ending
//! the session before letting you in; the host ending it after ends with
//! exit 0.

use anyhow::{Context, Result, bail};
use coroh_net::{CorohTicket, GuestConn, NetOptions, dial};
use std::collections::HashMap;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

use coroh_proto::crypto::{Verified, verify_entry};
use coroh_proto::text::clean_chat;
use coroh_proto::{
    Activity, ChatEntry, CodeGrant, EndpointId, GuestMsg, HostMsg, IdentityId, IdentityProof, Member, MsgSig, Oid,
    PROTO_VERSION, RoomKind, Row, RowDraft, Watch,
};
use tokio::sync::mpsc;

use crate::lineio::{self, clean};
use crate::{JoinArgs, identity};

/// Everything [`connect`] needs, already resolved.
pub(crate) struct GuestSetup {
    pub ticket: CorohTicket,
    pub me_id: identity::Identity,
    pub name: String,
    /// A join code, for a host that uses one.
    pub code: Option<String>,
    pub no_relay: bool,
}

/// What the guest's own client asks of the connection.
#[derive(Debug)]
pub(crate) enum GuestCmd {
    /// Clean, sign and send a chat line.
    Say(String),
    /// The join code asked for by [`GuestEvent::NeedCode`]: connect again
    /// with it.
    Code(String),
    /// Leave politely (`Bye`), also while waiting to be let in. Dropping the
    /// sender instead hangs up without a `Bye`.
    Leave,
    /// Offer the host a commit (`GuestMsg::Offer`); dropped until let in.
    Offer { n: u32, tip: Oid, base: Oid, commits: u32, objects: u32 },
    /// Withdraw an offer (`GuestMsg::OfferWithdraw`); dropped until let in.
    OfferWithdraw { n: u32 },
    /// Rows of this guest's own session (`GuestMsg::Rows`), already within
    /// [`coroh_proto::check_drafts`]; dropped until let in.
    Rows(Vec<RowDraft>),
    /// What this guest's Claude is doing (`GuestMsg::Activity`); dropped
    /// until let in.
    Activity(Activity),
    /// What this guest's Claude watches, the whole list, already within
    /// [`coroh_proto::check_watches`] (`GuestMsg::Watch`); dropped until
    /// let in.
    Watch(Vec<Watch>),
    /// New commits here touch paths the member `to` watches
    /// (`GuestMsg::Commits`), already within [`coroh_proto::check_commits`].
    Commits { to: EndpointId, count: u32, paths: Vec<String>, more: bool },
    /// There are changes here in the file the Claude of `with` is editing
    /// (`GuestMsg::Overlap`).
    Overlap { with: EndpointId, path: String },
}

/// What happened on the connection, for the guest's own client. The last
/// event is always [`GuestEvent::Closed`], sent once everything is closed.
#[derive(Debug)]
#[allow(clippy::large_enum_variant, reason = "a short queue of events")]
pub(crate) enum GuestEvent {
    /// Waiting to be let in: tell the host `code`.
    Pending { code: String, host_name: String },
    /// The host wants a join code: answer with [`GuestCmd::Code`].
    NeedCode,
    /// Refused before being let in.
    Denied(String),
    /// Let in. `host` is the hosting identity, proven for this connection;
    /// `you` is this guest's own endpoint (a Welcome naming anyone else is
    /// refused). `conn` is the connection, for the guest's own SYNC streams
    /// (`coroh_net::open_sync`); it is closed when the session ends.
    Welcome { kind: RoomKind, you: EndpointId, host: IdentityId, conn: iroh::endpoint::Connection },
    /// Chat so far, each entry with whether it checks out.
    History(Vec<(ChatEntry, bool)>),
    /// One chat entry and whether its signature and counter check out.
    Chat(ChatEntry, bool),
    Presence(Vec<Member>),
    RoomState { locked: bool },
    Notice(String),
    /// Live transcript rows, one host batch (already checked with
    /// [`coroh_proto::check_rows`]).
    Rows(Vec<Row>),
    /// Backlog rows, one chunk (the connection already checked the chunks
    /// as a whole: [`RowGate`]).
    RowHistory {
        rows: Vec<Row>,
        #[allow(dead_code, reason = "the connection enforces it; clients only keep the rows")]
        done: bool,
    },
    /// What the Claude of `from` is doing now (`CoClaude` rooms only; already
    /// checked with [`Activity::check`]).
    Activity { from: EndpointId, activity: Activity },
    /// What the Claude of `from` watches now, the whole list (`CoClaude`
    /// rooms only; already checked with [`coroh_proto::check_watches`]).
    Watches { from: EndpointId, watches: Vec<Watch> },
    /// New commits of `from` touch paths this guest asked about (`CoClaude`
    /// rooms only; already checked with [`coroh_proto::check_commits`]).
    Commits { from: EndpointId, count: u32, paths: Vec<String>, more: bool },
    /// The Claude of `editor` is editing `path`, in which `other` has changes
    /// (`CoClaude` rooms only; a [`coroh_proto::check_path`] path).
    Overlap { editor: EndpointId, other: EndpointId, path: String },
    /// What the host shares of its code. Sent again when the commit it is
    /// on moves; which commit that is comes only in the answer to
    /// [`coroh_proto::SyncReq::Info`].
    Code { grant: CodeGrant },
    /// The ports the host offers now ([`ports_from_frame`]: sorted, at
    /// most `PORTS_MAX`, no 0; empty for a list that broke a bound).
    Ports(Vec<u16>),
    /// Whether the host takes offers now (`CoClaude` rooms only).
    Offers { open: bool },
    /// What became of this connection's offer `n` (`CoClaude` rooms only).
    OfferState { n: u32, state: coroh_proto::OfferState },
    /// What the room did with the oldest [`GuestCmd::Rows`] frame not yet
    /// answered for (`CoClaude` rooms only).
    RowsAck { taken: u16, duplicates: u16 },
    /// Removed (kicked, or refused after being let in).
    Kicked(String),
    /// The connection is closed: `None` when it ended cleanly (either side),
    /// else why it failed.
    Closed(Option<Failure>),
}

/// A connection to a room, driven by its own task.
pub(crate) struct GuestHandle {
    pub cmd_tx: mpsc::Sender<GuestCmd>,
    pub events: mpsc::Receiver<GuestEvent>,
}

/// Dial the room and hand the connection to a task. A failure to dial at
/// all is the error; everything after that arrives as events.
pub(crate) async fn connect(setup: GuestSetup) -> Result<GuestHandle> {
    // A fresh endpoint every session: who you are is the identity, proven
    // for this connection to this room only.
    let secret_key = iroh::SecretKey::generate();
    let me = EndpointId(*secret_key.public().as_bytes());
    let room = EndpointId(*setup.ticket.addr.id.as_bytes());
    let conn = dial_once(&setup, &secret_key, &me, &room, setup.code.clone()).await.context("connecting to host")?;
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let (ev_tx, events) = mpsc::channel(1024);
    tokio::spawn(async move {
        let mut s = Session { setup, secret_key, me, room, cmd_rx, ev_tx };
        let end = s.drive(conn).await;
        let _ = s.ev_tx.send(GuestEvent::Closed(end)).await;
    });
    Ok(GuestHandle { cmd_tx, events })
}

async fn dial_once(
    setup: &GuestSetup,
    secret_key: &iroh::SecretKey,
    me: &EndpointId,
    room: &EndpointId,
    code: Option<String>,
) -> Result<GuestConn> {
    let identity = IdentityProof::sign(&setup.me_id.key, setup.me_id.kind, me, room);
    let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: setup.name.clone(), code, identity };
    Ok(dial(&setup.ticket, hello, NetOptions { secret_key: Some(secret_key.clone()), no_relay: setup.no_relay }).await?)
}

/// The connection task's state.
struct Session {
    setup: GuestSetup,
    secret_key: iroh::SecretKey,
    me: EndpointId,
    room: EndpointId,
    cmd_rx: mpsc::Receiver<GuestCmd>,
    ev_tx: mpsc::Sender<GuestEvent>,
}

/// How waiting for the host ended.
#[allow(clippy::large_enum_variant, reason = "one value, held briefly on the stack")]
enum Wait {
    Frame(Option<HostMsg>),
    Failed(String),
    Leave,
    HangUp,
}

/// Wait for the host's answer to a pending join, or for the client to leave
/// (`Leave`) or hang up (its sender dropped). Other commands mean nothing yet
/// and are dropped. The frame read is not cancel-safe (a length, then a
/// body), so the one read is kept across those commands, never restarted.
async fn wait_let_in<R>(rx: &mut R, cmd_rx: &mut mpsc::Receiver<GuestCmd>) -> Wait
where
    R: FrameRead,
{
    let read = rx.read();
    tokio::pin!(read);
    loop {
        tokio::select! {
            r = &mut read => {
                return match r {
                    Ok(f) => Wait::Frame(f),
                    Err(e) => Wait::Failed(e),
                };
            }
            c = cmd_rx.recv() => match c {
                Some(GuestCmd::Leave) => return Wait::Leave,
                Some(_) => {}
                None => return Wait::HangUp,
            },
        }
    }
}

/// One host frame from a pending connection (a seam for tests).
trait FrameRead {
    fn read(&mut self) -> impl std::future::Future<Output = Result<Option<HostMsg>, String>> + Send;
}

impl FrameRead for coroh_net::FrameReceiver<HostMsg> {
    async fn read(&mut self) -> Result<Option<HostMsg>, String> {
        self.recv().await.map_err(|e| e.to_string())
    }
}

impl Session {
    async fn emit(&self, e: GuestEvent) {
        let _ = self.ev_tx.send(e).await;
    }

    /// Run the connection to its end; `None` if it ended cleanly.
    async fn drive(&mut self, first_conn: GuestConn) -> Option<Failure> {
        let mut code = self.setup.code.clone();
        let mut next_conn = Some(first_conn);
        // Most hosts let you in by approval (you read them the code you're
        // shown); a host using a join code asks for one, and we connect
        // again with it.
        let (conn, kind) = loop {
            let mut conn = match next_conn.take() {
                Some(c) => c,
                None => match dial_once(&self.setup, &self.secret_key, &self.me, &self.room, code.clone()).await {
                    Ok(c) => c,
                    Err(e) => return Some(Failure::new(FailKind::Connection, format!("connecting to host: {e:#}"))),
                },
            };
            let mut first = match conn.rx.recv().await {
                Ok(f) => f,
                Err(e) => return Some(Failure::new(FailKind::Connection, format!("waiting for the host: {e}"))),
            };
            if let Some(HostMsg::Pending { code: pair, host_name }) = &first {
                self.emit(GuestEvent::Pending { code: pair.clone(), host_name: host_name.clone() }).await;
                // Leaving while waiting withdraws properly, so the host's
                // list clears now rather than at the connection's idle
                // timeout. The host hanging up is not ours to withdraw from.
                let wait = wait_let_in(&mut conn.rx, &mut self.cmd_rx).await;
                match wait {
                    Wait::Frame(f) => first = f,
                    Wait::Failed(e) => {
                        conn.endpoint.close().await;
                        return Some(Failure::new(FailKind::Connection, format!("waiting for the host: {e}")));
                    }
                    Wait::Leave => {
                        let _ = conn.tx.send(&GuestMsg::Bye).await;
                        let _ = tokio::time::timeout(Duration::from_secs(1), conn.tx.finish()).await;
                        conn.conn.close(0u32.into(), b"bye");
                        conn.endpoint.close().await;
                        return None;
                    }
                    Wait::HangUp => {
                        conn.conn.close(0u32.into(), b"bye");
                        conn.endpoint.close().await;
                        return None;
                    }
                }
                if first.is_none() {
                    conn.endpoint.close().await;
                    return None;
                }
            }
            match first {
                Some(HostMsg::Welcome { proto, host_proof, kind, you, .. }) => {
                    if proto != PROTO_VERSION {
                        conn.endpoint.close().await;
                        return Some(Failure::new(FailKind::Protocol, format!("host speaks protocol {proto}, we speak {PROTO_VERSION}")));
                    }
                    // Who's hosting, proven to this connection. Without it, hang up.
                    if !host_proof.verify(&self.room, &self.me) {
                        conn.conn.close(0u32.into(), b"bad host proof");
                        conn.endpoint.close().await;
                        return Some(Failure::new(FailKind::HostProof, "the host's identity proof doesn't check out; disconnected"));
                    }
                    // `you` is the host's word for who we are; we know it
                    // ourselves. A host that names anyone else is broken or
                    // lying (it would make another member's lines pass for
                    // ours): hang up.
                    if you != self.me {
                        conn.conn.close(0u32.into(), b"wrong you");
                        conn.endpoint.close().await;
                        return Some(Failure::new(FailKind::UnexpectedFrame, "the host's Welcome names another member as us; disconnected"));
                    }
                    self.emit(GuestEvent::Welcome { kind, you: self.me, host: host_proof.identity, conn: conn.conn.clone() })
                        .await;
                    break (conn, kind);
                }
                Some(HostMsg::NeedCode) if code.is_none() => {
                    conn.endpoint.close().await;
                    self.emit(GuestEvent::NeedCode).await;
                    // Only a code (or leaving) answers; a chat line can't
                    // be sent yet and is dropped.
                    loop {
                        match self.cmd_rx.recv().await {
                            Some(GuestCmd::Code(c)) => {
                                code = Some(c);
                                break;
                            }
                            Some(GuestCmd::Leave) | None => return None,
                            Some(_) => {}
                        }
                    }
                }
                Some(HostMsg::Denied { reason }) => {
                    conn.endpoint.close().await;
                    self.emit(GuestEvent::Denied(reason)).await;
                    return None;
                }
                Some(other) => {
                    conn.endpoint.close().await;
                    // The frame's name only: never its (host-written) contents.
                    return Some(Failure::new(FailKind::UnexpectedFrame, format!("unexpected frame from host: {}", frame_name(&other))));
                }
                None => {
                    conn.endpoint.close().await;
                    return Some(Failure::new(FailKind::Connection, "host closed the connection"));
                }
            }
        };
        self.joined(conn, kind).await
    }

    /// In the room: relay frames as events and commands as frames.
    async fn joined(&mut self, conn: GuestConn, kind: RoomKind) -> Option<Failure> {
        let GuestConn { mut tx, mut rx, conn, endpoint, .. } = conn;
        let mut checker = EntryChecker { room: self.room, last: HashMap::new() };
        let mut gate = RowGate::new(kind);

        // FrameReceiver::recv is not cancel-safe; give it its own task.
        let (net_tx, mut net_rx) = mpsc::channel::<Result<HostMsg, String>>(1024);
        let reader = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(Some(m)) => {
                        if net_tx.send(Ok(m)).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = net_tx.send(Err(e.to_string())).await;
                        break;
                    }
                }
            }
        });

        let mut client_ref = 0u64;
        let mut polite = false;
        let end: Option<Failure> = loop {
            tokio::select! {
                cmd = self.cmd_rx.recv() => {
                    let msg = match cmd {
                        Some(GuestCmd::Say(text)) => {
                            signed_chat(&self.setup.me_id.key, &self.room, &self.me, &mut client_ref, &text)
                        }
                        Some(GuestCmd::Code(_)) => None,
                        Some(GuestCmd::Offer { n, tip, base, commits, objects }) => {
                            Some(GuestMsg::Offer { n, tip, base, commits, objects })
                        }
                        Some(GuestCmd::OfferWithdraw { n }) => Some(GuestMsg::OfferWithdraw { n }),
                        Some(GuestCmd::Rows(rows)) => Some(GuestMsg::Rows(rows)),
                        Some(GuestCmd::Activity(a)) => Some(GuestMsg::Activity(a)),
                        Some(GuestCmd::Watch(list)) => Some(GuestMsg::Watch(list)),
                        Some(GuestCmd::Commits { to, count, paths, more }) => {
                            Some(GuestMsg::Commits { to, count, paths, more })
                        }
                        Some(GuestCmd::Overlap { with, path }) => Some(GuestMsg::Overlap { with, path }),
                        Some(GuestCmd::Leave) => {
                            polite = true;
                            break None;
                        }
                        None => break None,
                    };
                    if let Some(msg) = msg
                        && let Err(e) = tx.send(&msg).await
                    {
                        break Some(Failure::new(FailKind::Connection, format!("send failed: {e}")));
                    }
                }
                msg = net_rx.recv() => match msg {
                    None => break None,
                    Some(Err(e)) => break Some(Failure::new(FailKind::Connection, e)),
                    Some(Ok(m)) => match m {
                        HostMsg::Kicked { reason } | HostMsg::Denied { reason } => {
                            self.emit(GuestEvent::Kicked(reason)).await;
                            break None;
                        }
                        HostMsg::Chat(e) => {
                            let ok = checker.check(&e);
                            self.emit(GuestEvent::Chat(e, ok)).await;
                        }
                        HostMsg::ChatHistory(h) => {
                            let h = h.into_iter().map(|e| { let ok = checker.check(&e); (e, ok) }).collect();
                            self.emit(GuestEvent::History(h)).await;
                        }
                        HostMsg::Notice(text) => self.emit(GuestEvent::Notice(text)).await,
                        HostMsg::Presence(m) => self.emit(GuestEvent::Presence(m)).await,
                        HostMsg::RoomState { locked } => self.emit(GuestEvent::RoomState { locked }).await,
                        HostMsg::Activity { from, activity } => {
                            if kind != RoomKind::CoClaude || activity.check().is_err() {
                                break Some(Failure::new(FailKind::BadActivity, "the host sent activity out of bounds"));
                            }
                            self.emit(GuestEvent::Activity { from, activity }).await
                        }
                        HostMsg::Watches { from, watches } => {
                            if kind != RoomKind::CoClaude || coroh_proto::check_watches(&watches).is_err() {
                                break Some(Failure::new(FailKind::BadWatches, "the host sent watches out of bounds"));
                            }
                            self.emit(GuestEvent::Watches { from, watches }).await
                        }
                        HostMsg::Commits { from, count, paths, more } => {
                            if kind != RoomKind::CoClaude || !coroh_proto::check_commits(count, &paths) {
                                break Some(Failure::new(FailKind::BadUpdate, "the host sent commits out of bounds"));
                            }
                            self.emit(GuestEvent::Commits { from, count, paths, more }).await
                        }
                        HostMsg::Overlap { editor, other, path } => {
                            if kind != RoomKind::CoClaude || !coroh_proto::check_path(&path) {
                                break Some(Failure::new(FailKind::BadUpdate, "the host sent an overlap out of bounds"));
                            }
                            self.emit(GuestEvent::Overlap { editor, other, path }).await
                        }
                        // Rows are as trustworthy as the host, but must be in
                        // bounds: a host sending a bad one is broken.
                        HostMsg::Rows(rows) => match gate.live(&rows) {
                            Ok(()) => self.emit(GuestEvent::Rows(rows)).await,
                            Err(e) => break Some(Failure::new(FailKind::BadRows, format!("the host sent bad rows: {e}"))),
                        },
                        HostMsg::RowHistory { rows, done } => match gate.history(&rows, done) {
                            Ok(()) => self.emit(GuestEvent::RowHistory { rows, done }).await,
                            Err(e) => break Some(Failure::new(FailKind::BadRows, format!("the host sent bad rows: {e}"))),
                        },
                        HostMsg::Code { grant, rev: _ } if kind == RoomKind::CoClaude => {
                            self.emit(GuestEvent::Code { grant }).await
                        }
                        HostMsg::Code { .. } => {
                            break Some(Failure::new(FailKind::BadCode, "the host sent a code grant in a chat room"));
                        }
                        HostMsg::Ports { ports } => self.emit(GuestEvent::Ports(ports_from_frame(kind, ports))).await,
                        // Offer frames: only in a room that shares a
                        // session. The list is the host's own; a host that
                        // sends it to a guest is broken.
                        HostMsg::Offers { open } if kind == RoomKind::CoClaude => {
                            self.emit(GuestEvent::Offers { open }).await
                        }
                        HostMsg::OfferState { n, state } if kind == RoomKind::CoClaude => {
                            self.emit(GuestEvent::OfferState { n, state }).await
                        }
                        HostMsg::RowsAck { taken, duplicates } if kind == RoomKind::CoClaude => {
                            self.emit(GuestEvent::RowsAck { taken, duplicates }).await
                        }
                        m @ (HostMsg::Offers { .. }
                        | HostMsg::OfferState { .. }
                        | HostMsg::OfferList(_)
                        | HostMsg::RowsAck { .. }) => {
                            break Some(Failure::new(
                                FailKind::UnexpectedFrame,
                                format!("unexpected frame from host: {}", frame_name(&m)),
                            ));
                        }
                        _ => {}
                    },
                },
            }
        };

        if polite {
            let _ = tx.send(&GuestMsg::Bye).await;
            let _ = tokio::time::timeout(Duration::from_secs(1), tx.finish()).await;
        }
        reader.abort();
        conn.close(0u32.into(), b"bye");
        endpoint.close().await;
        end
    }
}

/// Why a connection failed: a fixed kind, which a caller may show without
/// repeating anything the host wrote, and the full message (which can carry
/// network error text, so it is for logs and the terminal client).
#[derive(Debug)]
pub(crate) struct Failure {
    pub kind: FailKind,
    pub msg: String,
}

impl Failure {
    fn new(kind: FailKind, msg: impl Into<String>) -> Self {
        Failure { kind, msg: msg.into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailKind {
    /// Dialing, reading or writing failed, or the host hung up early.
    Connection,
    /// The host speaks another protocol version.
    Protocol,
    /// The host's identity proof didn't check out.
    HostProof,
    /// The host sent rows outside the protocol's bounds ([`RowGate`]).
    BadRows,
    /// The host sent a member's activity outside the protocol's bounds, or
    /// in a chat room.
    BadActivity,
    /// The host sent a member's watches outside the protocol's bounds, or
    /// in a chat room.
    BadWatches,
    /// The host sent word of commits or of an overlap outside the
    /// protocol's bounds, or in a chat room.
    BadUpdate,
    /// The host sent a code grant outside the protocol's bounds, or in a
    /// chat room.
    BadCode,
    /// A frame that has no place where it came.
    UnexpectedFrame,
}

impl FailKind {
    /// A fixed sentence for this kind (no host text).
    pub fn detail(self) -> &'static str {
        match self {
            FailKind::Connection => "the connection to the host failed",
            FailKind::Protocol => "the host speaks another protocol version",
            FailKind::HostProof => "the host's identity proof didn't check out",
            FailKind::BadRows => "the host sent rows outside the protocol's bounds",
            FailKind::BadActivity => "the host sent session activity outside the protocol's bounds",
            FailKind::BadWatches => "the host sent a watch list outside the protocol's bounds",
            FailKind::BadUpdate => "the host sent an update outside the protocol's bounds",
            FailKind::BadCode => "the host sent a code grant outside the protocol's bounds",
            FailKind::UnexpectedFrame => "the host sent an unexpected frame",
        }
    }
}

/// A frame's variant name (never its contents).
fn frame_name(m: &HostMsg) -> &'static str {
    match m {
        HostMsg::Welcome { .. } => "Welcome",
        HostMsg::Denied { .. } => "Denied",
        HostMsg::ChatHistory(_) => "ChatHistory",
        HostMsg::Chat(_) => "Chat",
        HostMsg::Presence(_) => "Presence",
        HostMsg::Notice(_) => "Notice",
        HostMsg::Kicked { .. } => "Kicked",
        HostMsg::RoomState { .. } => "RoomState",
        HostMsg::Typing { .. } => "Typing",
        HostMsg::Pending { .. } => "Pending",
        HostMsg::NeedCode => "NeedCode",
        HostMsg::JoinRequests(_) => "JoinRequests",
        HostMsg::Rows(_) => "Rows",
        HostMsg::RowHistory { .. } => "RowHistory",
        HostMsg::Activity { .. } => "Activity",
        HostMsg::Code { .. } => "Code",
        HostMsg::Ports { .. } => "Ports",
        HostMsg::Offers { .. } => "Offers",
        HostMsg::OfferState { .. } => "OfferState",
        HostMsg::OfferList(_) => "OfferList",
        HostMsg::RowsAck { .. } => "RowsAck",
        HostMsg::Watches { .. } => "Watches",
        HostMsg::Commits { .. } => "Commits",
        HostMsg::Overlap { .. } => "Overlap",
    }
}

/// A `Ports` frame's list as the guest takes it: checked with
/// [`coroh_proto::forward::check_ports`] (at most `PORTS_MAX`, strictly
/// ascending, no 0) in a `CoClaude` room; anything else is taken as empty
/// (nothing offered) and logged, without the list's contents.
pub(crate) fn ports_from_frame(kind: RoomKind, ports: Vec<u16>) -> Vec<u16> {
    if kind != RoomKind::CoClaude {
        tracing::warn!(entries = ports.len(), "the host sent a port list in a chat room; taken as empty");
        return Vec::new();
    }
    match coroh_proto::forward::check_ports(&ports) {
        Ok(()) => ports,
        Err(_) => {
            tracing::warn!(entries = ports.len(), "the host sent a port list outside the protocol's bounds; taken as empty");
            Vec::new()
        }
    }
}

/// The row frames of one joined connection, checked against the protocol's
/// bounds (everything a host sends is untrusted on the guest's machine):
/// - a `Rows` frame passes [`coroh_proto::check_rows`]; a `RowHistory` chunk
///   has every row passing [`Row::check`];
/// - every row's seq is above every seq seen before on this connection
///   (live and backlog alike), so seqs only go up;
/// - across the `RowHistory` chunks, at most [`ROW_BACKLOG`] rows and
///   [`ROW_BACKLOG_BYTES`] plus one chunk ([`ROW_HISTORY_CHUNK_BYTES`]) of
///   text, and no chunk after the `done` one;
/// - a `Chat` room sends no rows at all.
///
/// [`ROW_BACKLOG`]: coroh_room::ROW_BACKLOG
/// [`ROW_BACKLOG_BYTES`]: coroh_room::ROW_BACKLOG_BYTES
/// [`ROW_HISTORY_CHUNK_BYTES`]: coroh_proto::ROW_HISTORY_CHUNK_BYTES
#[derive(Clone)]
struct RowGate {
    kind: RoomKind,
    max_seq: u64,
    hist_rows: usize,
    hist_bytes: usize,
    hist_done: bool,
}

impl RowGate {
    fn new(kind: RoomKind) -> Self {
        RowGate { kind, max_seq: 0, hist_rows: 0, hist_bytes: 0, hist_done: false }
    }

    fn rows_allowed(&self) -> Result<(), &'static str> {
        match self.kind {
            RoomKind::CoClaude => Ok(()),
            RoomKind::Chat => Err("transcript rows in a chat room"),
        }
    }

    /// Seqs strictly ascending and above everything seen; then remember the
    /// newest.
    fn ascend(&mut self, rows: &[Row]) -> Result<(), &'static str> {
        let mut last = self.max_seq;
        for r in rows {
            if r.seq <= last {
                return Err("a row seq that doesn't go up");
            }
            last = r.seq;
        }
        self.max_seq = last;
        Ok(())
    }

    fn live(&mut self, rows: &[Row]) -> Result<(), &'static str> {
        self.rows_allowed()?;
        coroh_proto::check_rows(rows).map_err(|_| "a row batch out of bounds")?;
        self.ascend(rows)
    }

    fn history(&mut self, rows: &[Row], done: bool) -> Result<(), &'static str> {
        self.rows_allowed()?;
        if self.hist_done {
            return Err("row history after its last chunk");
        }
        rows.iter().try_for_each(Row::check).map_err(|_| "a row out of bounds")?;
        let rows_n = self.hist_rows + rows.len();
        let bytes = self.hist_bytes + rows.iter().map(|r| r.text.len()).sum::<usize>();
        if rows_n > coroh_room::ROW_BACKLOG
            || bytes > coroh_room::ROW_BACKLOG_BYTES + coroh_proto::ROW_HISTORY_CHUNK_BYTES
        {
            return Err("a row history over its bounds");
        }
        self.ascend(rows)?;
        (self.hist_rows, self.hist_bytes, self.hist_done) = (rows_n, bytes, done);
        Ok(())
    }
}

/// Why the session ended.
enum End {
    Quit,
    HostClosed,
    Kicked(String),
    Error(String),
}

pub async fn run(a: JoinArgs) -> Result<()> {
    let ticket: CorohTicket = a.ticket.trim().parse().context("invalid ticket")?;
    let me_id = identity::resolve(a.identity.as_deref(), a.key.as_deref())?;
    let name = a.name.clone().unwrap_or_else(|| me_id.display.clone());
    // Listen before connecting, so Ctrl-C always leaves politely.
    let mut sigint = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut sigterm = signal(SignalKind::terminate()).context("listening for SIGTERM")?;

    if let Some(c) = &a.code {
        check_code(c)?;
    }
    eprintln!("coroh: connecting…");
    let GuestHandle { cmd_tx, mut events } =
        connect(GuestSetup { ticket, me_id, name: name.clone(), code: a.code.clone(), no_relay: a.no_relay }).await?;
    let mut cmd_tx = Some(cmd_tx);

    // Until let in: waiting, asked for a code, refused, or a room this
    // client can't show.
    let mut pending = false;
    let mut quit = false;
    let mut refused: Option<String> = None;
    let host_identity = loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Some(GuestEvent::Pending { code: pair, host_name }) => {
                    pending = true;
                    eprintln!(
                        "coroh: waiting for {} to let you in. Tell them this code: {}",
                        clean(&host_name),
                        clean(&pair)
                    );
                }
                Some(GuestEvent::NeedCode) => {
                    eprintln!("coroh: this host lets guests in with a join code.");
                    let c = prompt_code()?;
                    check_code(&c)?;
                    eprintln!("coroh: connecting…");
                    if let Some(tx) = &cmd_tx {
                        let _ = tx.send(GuestCmd::Code(c)).await;
                    }
                }
                Some(GuestEvent::Denied(reason)) => refused = Some(reason),
                Some(GuestEvent::Welcome { kind, host, .. }) => {
                    if kind != RoomKind::Chat {
                        if let Some(tx) = cmd_tx.take() {
                            let _ = tx.send(GuestCmd::Leave).await;
                        }
                        wait_closed(&mut events).await;
                        bail!("this room shares a Claude Code session; this build can only join chat rooms");
                    }
                    break host;
                }
                ev @ (Some(GuestEvent::Closed(_)) | None) => {
                    let err = match ev { Some(GuestEvent::Closed(e)) => e.map(|f| f.msg), _ => None };
                    if let Some(reason) = refused {
                        bail!("host refused: {}", clean(&reason));
                    }
                    if quit {
                        eprintln!("coroh: stopped waiting");
                        return Ok(());
                    }
                    if let Some(e) = err {
                        bail!("{e}");
                    }
                    if pending {
                        bail!("the host ended the session before letting you in");
                    }
                    bail!("host closed the connection");
                }
                Some(_) => {}
            },
            _ = sigint.recv(), if !quit => {
                quit = true;
                if let Some(tx) = cmd_tx.take() {
                    let _ = tx.send(GuestCmd::Leave).await;
                }
            }
            _ = sigterm.recv(), if !quit => {
                quit = true;
                if let Some(tx) = cmd_tx.take() {
                    let _ = tx.send(GuestCmd::Leave).await;
                }
            }
        }
    };
    let known = identity::peers().unwrap_or_default();
    match known.iter().find(|p| p.id == host_identity) {
        Some(p) => eprintln!("coroh: joined as {name} · {} ✓ is hosting", p.label),
        None => eprintln!("coroh: joined as {name}"),
    }

    let mut lines = Some(lineio::stdin_lines());
    // Ctrl-C before we were let in: we already said Bye.
    let mut end: Option<End> = quit.then_some(End::Quit);
    let closed = loop {
        tokio::select! {
            line = next_line(&mut lines), if end.is_none() => match line {
                Some(text) => {
                    if let Some(tx) = &cmd_tx {
                        let _ = tx.send(GuestCmd::Say(text)).await;
                    }
                }
                None => lines = None,
            },
            ev = events.recv() => match ev {
                None => break None,
                Some(GuestEvent::Closed(err)) => break err.map(|f| f.msg),
                Some(GuestEvent::Kicked(reason)) => end = Some(End::Kicked(reason)),
                Some(GuestEvent::Chat(e, ok)) => show_entry(&e, ok),
                Some(GuestEvent::History(h)) => h.iter().for_each(|(e, ok)| show_entry(e, *ok)),
                Some(GuestEvent::Notice(text)) => lineio::print_notice(&text),
                // Transcript frames belong to CoClaude rooms, which this
                // client refused at Welcome: a host sending them is broken.
                Some(GuestEvent::Rows(_) | GuestEvent::RowHistory { .. } | GuestEvent::Activity { .. } | GuestEvent::Watches { .. } | GuestEvent::Commits { .. } | GuestEvent::Overlap { .. } | GuestEvent::Code { .. }) => {
                    if end.is_none() {
                        end = Some(End::Error("unexpected frame from host (transcript rows in a chat room)".into()));
                        // Hang up without a Bye.
                        cmd_tx = None;
                    }
                }
                // System lines already say who came and went.
                Some(_) => {}
            },
            _ = sigint.recv(), if end.is_none() => {
                end = Some(End::Quit);
                if let Some(tx) = cmd_tx.take() {
                    let _ = tx.send(GuestCmd::Leave).await;
                }
            }
            _ = sigterm.recv(), if end.is_none() => {
                end = Some(End::Quit);
                if let Some(tx) = cmd_tx.take() {
                    let _ = tx.send(GuestCmd::Leave).await;
                }
            }
        }
    };
    let end = match (end, closed) {
        (Some(e), _) => e,
        (None, Some(err)) => End::Error(err),
        (None, None) => End::HostClosed,
    };

    match end {
        End::Quit => Ok(()),
        End::HostClosed => {
            eprintln!("coroh: the host ended the session");
            Ok(())
        }
        End::Kicked(r) => bail!("removed from the room: {}", clean(&r)),
        End::Error(e) => bail!("connection lost: {e}"),
    }
}

/// A join code as typed must look like one.
fn check_code(c: &str) -> Result<()> {
    if coroh_room::JoinCode::parse(c).is_none() {
        bail!("that doesn't look like a join code (8 letters/digits, e.g. K7QM-3XPD)");
    }
    Ok(())
}

/// Drain events until the connection task says it's closed.
async fn wait_closed(events: &mut mpsc::Receiver<GuestEvent>) {
    while let Some(ev) = events.recv().await {
        if matches!(ev, GuestEvent::Closed(_)) {
            break;
        }
    }
}

/// The next stdin line; pending forever once stdin is closed.
async fn next_line(lines: &mut Option<mpsc::Receiver<String>>) -> Option<String> {
    match lines {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Print an entry, flagged first if its signature or counter is off.
fn show_entry(e: &ChatEntry, verified: bool) {
    if !verified {
        lineio::print_notice(&format!(
            "unverified message shown as from {}: the host may have changed or made it up",
            clean(&e.from_name)
        ));
    }
    lineio::print_entry(e);
}

/// Clean, number and sign a chat line, as the room expects it (it refuses
/// text that isn't already clean, since it can't change signed text).
/// `None` if nothing's left to send.
fn signed_chat(
    key: &coroh_proto::crypto::SigningKey,
    room: &EndpointId,
    me: &EndpointId,
    client_ref: &mut u64,
    raw: &str,
) -> Option<GuestMsg> {
    let text = clean_chat(raw);
    if text.is_empty() {
        return None;
    }
    *client_ref += 1;
    let sig = MsgSig::sign(key, room, me, *client_ref, &text);
    Some(GuestMsg::Chat { client_ref: *client_ref, text, sig })
}

/// Checks every chat entry's signature, and that each sender's counter goes
/// up (a repeat is a replay). The host relays every line, so a bad one can
/// only be flagged beside it.
struct EntryChecker {
    room: EndpointId,
    last: HashMap<EndpointId, u64>,
}

impl EntryChecker {
    /// Whether `e` checks out: a system line, or a signed line whose
    /// sender's counter went up.
    fn check(&mut self, e: &ChatEntry) -> bool {
        match verify_entry(e, &self.room) {
            Verified::System => true,
            Verified::Bad => false,
            Verified::By(_) => {
                let s = e.signed.as_ref().expect("verified entries are signed");
                let fresh = self.last.get(&s.endpoint).is_none_or(|l| s.seq > *l);
                if fresh {
                    self.last.insert(s.endpoint, s.seq);
                }
                fresh
            }
        }
    }
}

fn prompt_code() -> Result<String> {
    use std::io::{BufRead, Write};
    eprint!("join code: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).context("reading join code")?;
    Ok(line.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use coroh_proto::crypto::SigningKey;
    use coroh_proto::{ChatKind, Signed};

    fn row(seq: u64, text: &str) -> Row {
        Row {
            seq,
            ts_ms: 0,
            from: EndpointId([7; 32]),
            from_name: "hana".into(),
            id: [0; 16],
            idx: 0,
            kind: coroh_proto::RowKind::Reply,
            text: text.into(),
            truncated: false,
            to: None,
        }
    }

    /// A port list breaking a bound, or one in a chat room, offers nothing.
    #[test]
    fn port_lists_out_of_bounds_offer_nothing() {
        let co = RoomKind::CoClaude;
        assert_eq!(ports_from_frame(co, vec![3000, 5173]), vec![3000, 5173]);
        assert_eq!(ports_from_frame(co, vec![]), Vec::<u16>::new());
        assert_eq!(ports_from_frame(co, (1..=1000).collect()), Vec::<u16>::new(), "1000 entries");
        assert_eq!(ports_from_frame(co, (3001..=3009).collect()), Vec::<u16>::new(), "9 entries");
        assert_eq!(ports_from_frame(co, vec![0, 3000]), Vec::<u16>::new(), "a 0");
        assert_eq!(ports_from_frame(co, vec![3000, 3000]), Vec::<u16>::new(), "a duplicate");
        assert_eq!(ports_from_frame(co, vec![5173, 3000]), Vec::<u16>::new(), "unsorted");
        assert_eq!(ports_from_frame(RoomKind::Chat, vec![3000]), Vec::<u16>::new(), "a chat room");
    }

    #[test]
    fn history_chunks_must_ascend_and_check() {
        let r = row;
        let gate = || RowGate::new(RoomKind::CoClaude);
        assert_eq!(gate().history(&[], true), Ok(()));
        assert_eq!(gate().history(&[r(1, "a"), r(3, "b")], false), Ok(()));
        assert!(gate().history(&[r(2, "a"), r(2, "b")], false).is_err());
        assert!(gate().history(&[r(3, "a"), r(2, "b")], false).is_err());
        assert!(gate().history(&[r(1, "a\u{1b}")], false).is_err());
        // Across chunks too, and nothing after `done`.
        let mut g = gate();
        assert_eq!(g.history(&[r(1, "a"), r(2, "b")], false), Ok(()));
        assert!(g.clone().history(&[r(2, "c")], false).is_err());
        assert_eq!(g.history(&[r(3, "c")], true), Ok(()));
        assert!(g.history(&[], true).is_err(), "a chunk after done");
    }

    #[test]
    fn row_gate_bounds_the_backlog_and_live_seqs() {
        let r = row;
        // Row count: ROW_BACKLOG in all, however it is chunked.
        let mut g = RowGate::new(RoomKind::CoClaude);
        let half: Vec<Row> = (1..=coroh_room::ROW_BACKLOG as u64 / 2).map(|s| r(s, "x")).collect();
        assert_eq!(g.history(&half, false), Ok(()));
        let rest: Vec<Row> = (half.len() as u64 + 1..=coroh_room::ROW_BACKLOG as u64).map(|s| r(s, "x")).collect();
        assert_eq!(g.clone().history(&rest, false), Ok(()));
        let over: Vec<Row> = (half.len() as u64 + 1..=coroh_room::ROW_BACKLOG as u64 + 1).map(|s| r(s, "x")).collect();
        assert!(g.history(&over, false).is_err());
        // Bytes: the backlog bound plus one chunk.
        let mut g = RowGate::new(RoomKind::CoClaude);
        let big = "b".repeat(coroh_proto::ROW_TEXT_MAX);
        let fits = (coroh_room::ROW_BACKLOG_BYTES + coroh_proto::ROW_HISTORY_CHUNK_BYTES) / big.len();
        for s in 1..=fits as u64 {
            assert_eq!(g.history(&[r(s, &big)], false), Ok(()), "row {s}");
        }
        assert!(g.history(&[r(fits as u64 + 1, &big)], false).is_err());
        // Live rows go above every seq seen, the backlog's included.
        let mut g = RowGate::new(RoomKind::CoClaude);
        assert_eq!(g.history(&[r(4, "a"), r(5, "b")], true), Ok(()));
        assert!(g.clone().live(&[r(5, "c")]).is_err());
        assert!(g.clone().live(&[r(7, "c"), r(6, "d")]).is_err());
        assert!(g.clone().live(&[]).is_err(), "an empty batch");
        assert!(g.clone().live(&[r(6, "bad\u{7}")]).is_err());
        assert_eq!(g.live(&[r(6, "c")]), Ok(()));
        assert!(g.live(&[r(6, "c")]).is_err(), "the same seq again");
        assert_eq!(g.live(&[r(9, "d")]), Ok(()));
        // A chat room sends no rows.
        let mut g = RowGate::new(RoomKind::Chat);
        assert!(g.live(&[r(1, "a")]).is_err());
        assert!(g.history(&[], true).is_err());
    }

    const ROOM: EndpointId = EndpointId([1; 32]);
    const ME: EndpointId = EndpointId([2; 32]);

    /// A chat entry as the room relays `msg` from `ME`.
    fn relayed(key: &SigningKey, msg: &GuestMsg, seq: u64) -> ChatEntry {
        let GuestMsg::Chat { client_ref, text, sig } = msg.clone() else { panic!("{msg:?}") };
        ChatEntry {
            seq,
            ts_ms: 0,
            from: Some(ME),
            from_name: "gus".into(),
            kind: ChatKind::Human,
            text,
            signed: Some(Signed { identity: key.identity(), endpoint: ME, seq: client_ref, sig }),
        }
    }

    /// A frame read that, like the real one, must not be restarted: a second
    /// `read` while the first was in flight is a lost frame.
    struct OneRead {
        reads: usize,
        frame: Option<tokio::sync::oneshot::Receiver<Result<Option<HostMsg>, String>>>,
    }

    impl FrameRead for OneRead {
        async fn read(&mut self) -> Result<Option<HostMsg>, String> {
            self.reads += 1;
            match self.frame.take() {
                Some(rx) => rx.await.unwrap_or(Ok(None)),
                None => Err("read restarted: the frame in flight was lost".into()),
            }
        }
    }

    fn one_read() -> (OneRead, tokio::sync::oneshot::Sender<Result<Option<HostMsg>, String>>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (OneRead { reads: 0, frame: Some(rx) }, tx)
    }

    #[tokio::test]
    async fn pending_wait_keeps_its_read_across_commands() {
        let (mut rx, frame) = one_read();
        let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
        cmd_tx.send(GuestCmd::Say("early".into())).await.unwrap();
        cmd_tx.send(GuestCmd::Code("K7QM-3XPD".into())).await.unwrap();
        cmd_tx.send(GuestCmd::Say("again".into())).await.unwrap();
        let wait = tokio::spawn(async move {
            let w = wait_let_in(&mut rx, &mut cmd_rx).await;
            (w, rx.reads, cmd_rx)
        });
        // The commands are drained (and dropped) before the frame arrives.
        tokio::time::sleep(Duration::from_millis(50)).await;
        frame.send(Ok(Some(HostMsg::NeedCode))).unwrap();
        let (w, reads, mut cmd_rx) = wait.await.unwrap();
        assert!(matches!(w, Wait::Frame(Some(HostMsg::NeedCode))), "the frame came through");
        assert_eq!(reads, 1, "one read, never restarted");
        assert!(cmd_rx.try_recv().is_err(), "the commands were consumed");
    }

    #[tokio::test]
    async fn pending_wait_reports_errors_leave_and_hang_up() {
        // A read error is a failure, not a clean close.
        let (mut rx, frame) = one_read();
        let (_cmd_tx, mut cmd_rx) = mpsc::channel(8);
        frame.send(Err("stream reset".into())).unwrap();
        assert!(matches!(wait_let_in(&mut rx, &mut cmd_rx).await, Wait::Failed(e) if e == "stream reset"));
        // Leave, after something that means nothing yet.
        let (mut rx, _frame) = one_read();
        let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
        cmd_tx.send(GuestCmd::Say("hi".into())).await.unwrap();
        cmd_tx.send(GuestCmd::Leave).await.unwrap();
        assert!(matches!(wait_let_in(&mut rx, &mut cmd_rx).await, Wait::Leave));
        assert!(rx.reads <= 1);
        // The client's sender dropped: hang up.
        let (mut rx, _frame) = one_read();
        let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
        drop(cmd_tx);
        assert!(matches!(wait_let_in(&mut rx, &mut cmd_rx).await, Wait::HangUp));
    }

    #[test]
    fn signed_chat_cleans_and_counts() {
        let key = SigningKey::from_bytes(&[5; 32]);
        let mut n = 0;
        assert!(signed_chat(&key, &ROOM, &ME, &mut n, " \u{202E} \t").is_none());
        assert_eq!(n, 0, "nothing sent, nothing counted");
        let m = signed_chat(&key, &ROOM, &ME, &mut n, "  hi\x1b[31m  there \n\n\nyou ").unwrap();
        let GuestMsg::Chat { client_ref, text, sig } = &m else { panic!("{m:?}") };
        assert_eq!((*client_ref, text.as_str()), (1, "hi [31m there\n\nyou"));
        assert!(sig.verify(&key.identity(), &ROOM, &ME, 1, text));
        // A command is one line.
        let GuestMsg::Chat { client_ref, text, .. } = signed_chat(&key, &ROOM, &ME, &mut n, "/who\nnow").unwrap() else {
            panic!()
        };
        assert_eq!((client_ref, text.as_str()), (2, "/who now"));
    }

    #[test]
    fn entry_checker_flags_replays_and_bad_signatures() {
        let key = SigningKey::from_bytes(&[5; 32]);
        let mut n = 0;
        let mut c = EntryChecker { room: ROOM, last: HashMap::new() };
        let first = relayed(&key, &signed_chat(&key, &ROOM, &ME, &mut n, "one").unwrap(), 1);
        let second = relayed(&key, &signed_chat(&key, &ROOM, &ME, &mut n, "two").unwrap(), 2);
        assert!(c.check(&first));
        assert!(c.check(&second));
        // The same line again (a replay), or an older one: flagged.
        assert!(!c.check(&second));
        assert!(!c.check(&first));
        // Edited by the host: flagged.
        let mut edited = relayed(&key, &signed_chat(&key, &ROOM, &ME, &mut n, "three").unwrap(), 3);
        edited.text.push('!');
        assert!(!c.check(&edited));
        // Unsigned: fine for a system line, flagged for a chat line.
        let mut sys = first.clone();
        sys.signed = None;
        assert!(!c.check(&sys));
        sys.kind = ChatKind::System;
        sys.from = None;
        assert!(c.check(&sys));
        // Signed for another room: flagged.
        let mut other = EntryChecker { room: EndpointId([9; 32]), last: HashMap::new() };
        assert!(!other.check(&first));
    }
}
