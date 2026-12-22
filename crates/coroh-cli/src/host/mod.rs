//! `coroh host`: the room, the iroh accept loop, and a line-mode client
//! for the host.
//!
//! Task layout:
//! - **room loop** (one task) owns the [`Room`] state machine and the map of
//!   guest connections; every input funnels through one channel so ordering
//!   is total. It executes the room's effects and never blocks.
//! - **accept loop** turns each iroh connection into a reader task (frames →
//!   room loop) and a writer task (room frames → guest).
//! - **line loop** (this task) is the host's own client: stdin lines become
//!   [`RoomInput::HostLine`], frames for the host are printed (`lineio`).
//!
//! The room and accept loops do no line IO: a client talks to them only
//! through channels (`LoopIn` in, `HostMsg` out). [`start`] runs them and
//! returns a [`HostHandle`]; `coroh host` adds the line loop, and the daemon
//! (`daemon/host_role.rs`) uses the handle without it,
//! acting through [`LoopIn::Action`] (typed host actions, never slash
//! strings), [`LoopIn::Rows`] and [`LoopIn::Session`] (transcript rows and
//! session state, answered with their outcome), and reading
//! [`LoopIn::Snapshot`]. The room loop never hands a `Rows` frame to the
//! host's own client: the host is their source, and the `LoopIn::Rows` reply
//! is its acknowledgement. Stdin EOF stops input but keeps hosting; Ctrl-C or
//! SIGTERM ends the session.
//!
//! Hostile-guest bounds: Hello must arrive within [`HELLO_TIMEOUT`] and fit in
//! [`HELLO_MAX`] bytes; later guest frames are capped at [`WAITING_FRAME_MAX`],
//! and once the guest was sent the `Welcome` of a `CoClaude` room at [`coroh_proto::GUEST_FRAME_MAX`];
//! at most [`MAX_PENDING`] connections may be pre-Hello at once; a write
//! to a guest that takes no byte for [`SEND_TIMEOUT`] ends it (a deadline
//! on progress, not on the whole frame, so a large frame read steadily over
//! a slow link is not cut); each guest's outbound queue is bounded
//! by [`GUEST_QUEUE`] frames and a byte budget of frame cost
//! ([`GUEST_QUEUE_BYTES`] by default, [`net::frame_cost`]), and a guest whose
//! next frame would pass either bound is evicted and its connection closed
//! (a frame into an empty queue is always taken); broadcast frames are
//! shared between guests, not copied; a disconnected guest's connection is force-closed
//! after [`CLOSE_GRACE`] even if its writer is stuck.
//!
//! Connection generations guard against a peer reconnecting: stale readers'
//! frames and disconnects from an older connection are ignored.
//!
//! **SYNC streams** (code sync, protocol v9) arrive from the endpoint
//! ([`HostEndpoint::accept_sync`], kind byte read, nothing else) as
//! [`LoopIn::Sync`]. The room loop decides before one request byte is
//! read: the peer must be a joined guest and the grant not empty (else
//! the stream is reset with `STREAM_REFUSED`), the guest's identity must
//! have no other SYNC stream open, from any of its instances ([`sync::OneStream`];
//! else `SYNC_BUSY`, as coroh-net already answers a second stream on one
//! connection), and be within its rate ([`SyncRate`]; else `SYNC_RATE`).
//! Only then does a task read the request ([`sync::serve_sync`]: at most
//! `sync::REQ_MAX` bytes, within [`HostSetup::sync_request_timeout`]),
//! re-check the grant, and answer. An op the grant doesn't cover is
//! answered `Refused(not_granted)` and never reaches the repository; one it
//! covers goes to the room's [`SyncServer`] (the daemon's repository), or
//! is answered `Refused(unavailable)` when there is none (`coroh host`).
//! Turning the grant off while a stream waits for its request, or narrowing
//! it so it no longer covers the op while the answer is being made or
//! written, resets the stream with `SYNC_REVOKED`; nothing more is sent. A
//! `Pack` that carries a snapshot (`wip`) needs `uncommitted` as well as
//! `commits` for as long as it is being sent. The guest leaving the room
//! (kicked, gone) and the room ending (stop, lease) reset it the same way.
//! A `Pack`'s bytes come from the server's [`Body`] (a blocking pack build
//! on the other end of a channel bounded in bytes, [`crate::body::BODY_CHUNKS`] pieces
//! of at most [`crate::body::BODY_CHUNK`]): dropping the body sets the build's
//! interrupt flag and makes its next write fail, so revoke, kick and stop
//! never wait on it. Every write to the guest has [`HostSetup::sync_idle`]
//! ([`coroh_proto::sync::IDLE`] outside tests) without a byte moving, and the guest must
//! take the body at [`HostSetup::sync_min_rate`] or better once it has had
//! that long (both `SYNC_TIMEOUT`); a body is cut at
//! [`HostSetup::sync_pack_bytes`] (`SYNC_ABORTED`, as when the build fails
//! part way).
//!
//! **Forward streams** (port forwarding, protocol v10) arrive the same way
//! ([`HostEndpoint::accept_fwd`]) as [`LoopIn::Fwd`] and are let in or
//! refused by the room loop before their request is read, then served by
//! a task that connects to the host's own loopback and copies bytes;
//! `forward.rs` has the checks, the limits and the cuts. The room loop
//! publishes the room's port list on a third watch channel for them, next
//! to the grant and the joined members, after every input and before it
//! answers a host action: a stop is in force (and its cuts begun) by the
//! time its caller hears back, and [`FwdShared::listed`] already shows the
//! new list.
//!
//! **PUSH streams** (offers back, protocol v11) arrive the same way
//! ([`HostEndpoint::accept_push`]) as [`LoopIn::Push`]; the room loop lets
//! one in only from the instance whose offer the room is taking, while it
//! takes offers, one at a time in the room, and the room's
//! [`PushServer`] (the daemon) takes the pack; `push.rs` has the checks,
//! the bounds and the cuts. The room loop publishes whether it takes offers
//! and which entry it is taking on a fourth watch channel for them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use coroh_net::{FwdStream, HostEndpoint, NetOptions, PushStream, SyncStream};
use coroh_proto::{
    Activity, CodeGrant, Doing, EndpointId, GuestMsg, HostMsg, IdentityId, Member, RoomKind, Seq, SessionStatus,
};
use coroh_room::{
    Effect, HostAction, HostActionError, JoinCode, KnownPeer, NewRow, Room, RoomConfig, RoomInput, RowKey, RowsError,
    RowsOutcome, Target,
};
use iroh::endpoint::Connection;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot, watch};

use crate::{HostArgs, identity, keyfile, lineio};

mod client;
mod forward;
mod net;
mod push;
mod sync;

use client::line_loop;
use forward::{FwdCtx, FwdRate, fwd_accept_loop, let_fwd_in};
pub(crate) use forward::{Family, FwdLimits, FwdNotify, FwdShared, connect_to, loopback, probe_loopback};
use net::{GuestQueue, GuestSlot, accept_loop, close_slot};
pub(crate) use push::{PushAnswer, PushBody, PushFail, PushLimits, PushServer, PushTake};
use push::{OfferWatch, let_push_in, push_accept_loop};
pub(crate) use sync::{Answer, Body, BodyWriter, SYNC_MIN_RATE, SyncAnswer, SyncServer, TakenBack};
use sync::{SyncLimits, SyncRate, let_sync_in, sync_accept_loop};

/// Per-guest outbound queue (frames). A guest that falls this far behind on
/// room frames is evicted.
pub(crate) const GUEST_QUEUE: usize = 256;
/// Per-guest outbound budget of queued [`net::frame_cost`] (the default for
/// [`HostSetup::guest_queue_bytes`]). A guest whose next frame would take it
/// past this is evicted; 8 MiB is the whole row log, and a guest further
/// behind than that does better to rejoin and take the backlog.
pub(crate) const GUEST_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// How long a frame write to a guest may go with no byte taken before we
/// give up on the guest.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// After `Disconnect`, how long the writer gets to flush before we close.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// A connection must send Hello within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Max encoded size of a guest's Hello.
const HELLO_MAX: usize = 4 * 1024;
/// Max encoded size of any later guest frame (chat lines are ≤ 2000 chars).
/// Once a guest is let into a `CoClaude` room it is
/// [`coroh_proto::GUEST_FRAME_MAX`], which its rows need.
const WAITING_FRAME_MAX: usize = 64 * 1024;
/// Max connections that haven't sent Hello yet.
const MAX_PENDING: usize = 32;

/// Into the room loop.
pub(crate) enum LoopIn {
    Connected {
        peer: EndpointId,
        generation: u64,
        out: GuestQueue,
        conn: Connection,
    },
    Guest {
        peer: EndpointId,
        generation: u64,
        msg: GuestMsg,
    },
    Disconnected {
        peer: EndpointId,
        generation: u64,
    },
    Input(RoomInput),
    /// A typed host action (the daemon's HTTP API): the same effects as its
    /// slash command, and whether it found its target.
    Action {
        action: HostAction,
        reply: oneshot::Sender<Result<(), HostActionError>>,
    },
    /// What the room looks like now (what a mirror of `HostMsg`s can't know
    /// when it starts).
    Snapshot(oneshot::Sender<RoomSnapshot>),
    /// A batch of transcript rows ([`Room::host_rows`]): its effects are
    /// executed and the outcome answered.
    Rows {
        rows: Vec<NewRow>,
        reply: oneshot::Sender<Result<RowsOutcome, RowsError>>,
    },
    /// Set what the host's Claude is doing ([`RoomInput::HostSession`]) and
    /// answer with the result. `None` leaves that part as it is.
    Session {
        status: Option<SessionStatus>,
        doing: Option<Option<Doing>>,
        reply: oneshot::Sender<Activity>,
    },
    /// A SYNC stream a guest opened (kind byte read, nothing else): let it
    /// through to [`sync::serve_sync`] or refuse it, before its request is read.
    Sync(SyncStream),
    /// A forward stream a guest opened (kind byte read, nothing else): let
    /// it through to the task that serves it or refuse it, before its
    /// request is read (`forward.rs`).
    Fwd(FwdStream),
    /// A PUSH stream a guest opened (kind byte read, nothing else): let it
    /// through to the task that serves it or refuse it, before its head is
    /// read (`push.rs`).
    Push(PushStream),
}

/// The room's state, read inside the room loop.
#[derive(Clone, Debug)]
pub(crate) struct RoomSnapshot {
    pub locked: bool,
    pub members: Vec<Member>,
    /// Seq of the newest chat entry (0 before the first).
    pub chat_seq: Seq,
    pub row_seq: Seq,
    pub last_row: Option<RowKey>,
    /// What each member's Claude is doing, host first.
    pub sessions: Vec<(EndpointId, Activity)>,
    /// Whether every guest needs the host's admit (code can be shared).
    pub admits_every_guest: bool,
    /// What the room shares and takes, for tests that hold the mirror
    /// against it.
    #[cfg(test)]
    pub code_grant: coroh_proto::CodeGrant,
    #[cfg(test)]
    pub accepts_offers: bool,
}

/// Everything a hosted room needs, already resolved (identity, saved room,
/// allow list, known peers).
pub(crate) struct HostSetup {
    pub me_id: identity::Identity,
    /// A saved room's key (keeps its ticket); `None`: a fresh endpoint.
    pub room_key: Option<iroh::SecretKey>,
    /// Held for the session (one host per saved room).
    pub room_lock: Option<std::fs::File>,
    pub host_name: String,
    pub allow: HashSet<IdentityId>,
    pub known: HashMap<IdentityId, KnownPeer>,
    /// Admit with a shared join code instead of by approval.
    pub join_code: bool,
    pub no_relay: bool,
    pub ticket_file: Option<PathBuf>,
    pub kind: RoomKind,
    /// Each guest's outbound byte budget ([`GUEST_QUEUE_BYTES`] outside
    /// tests).
    pub guest_queue_bytes: usize,
    /// How long a SYNC stream's request may take to arrive
    /// ([`coroh_proto::sync::REQUEST_TIMEOUT`] outside tests).
    pub sync_request_timeout: Duration,
    /// What answers granted SYNC requests (`None`: every one is answered
    /// `Refused(unavailable)`).
    pub sync_server: Option<Arc<dyn SyncServer>>,
    /// How long a write to a guest's SYNC stream may go without a byte
    /// moving ([`coroh_proto::sync::IDLE`] outside tests).
    pub sync_idle: Duration,
    /// The most bytes of one answer's body (a pack) sent to a guest
    /// ([`coroh_proto::sync::PACK_BYTES_DEFAULT`] outside tests).
    pub sync_pack_bytes: u64,
    /// The slowest a guest may take a body, in bytes a second of time spent
    /// waiting on it, once it has had `sync_idle` of such time
    /// ([`SYNC_MIN_RATE`] outside tests).
    pub sync_min_rate: u64,
    /// The time bounds of a forward stream ([`FwdLimits::DEFAULT`] outside
    /// tests).
    pub fwd_limits: FwdLimits,
    /// Told of each forwarded connection that opens (the host daemon's
    /// activity notice); `None`: nobody is.
    pub fwd_notify: Option<FwdNotify>,
    /// What takes the offered packs the room lets through (`None`: every
    /// PUSH stream is refused unread).
    pub push_server: Option<Arc<dyn PushServer>>,
    /// The time bounds of a PUSH stream ([`PushLimits::DEFAULT`] outside
    /// tests).
    pub push_limits: PushLimits,
}

/// A running room: its loops and endpoint.
pub(crate) struct HostHandle {
    pub loop_tx: mpsc::UnboundedSender<LoopIn>,
    /// Frames for the host's own client. Take it with [`HostHandle::take_host_rx`]
    /// to read it elsewhere.
    pub host_rx: mpsc::UnboundedReceiver<HostMsg>,
    pub ticket: String,
    pub me: EndpointId,
    pub host_name: String,
    /// The join code, for a room that uses one.
    pub code: Option<JoinCode>,
    /// The room's forward counters (open streams, and per shared port).
    pub fwd: Arc<FwdShared>,
    endpoint: Arc<HostEndpoint>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    _room_lock: Option<std::fs::File>,
}

impl HostHandle {
    /// Move the host's frame receiver out (leaves a closed one behind).
    pub fn take_host_rx(&mut self) -> mpsc::UnboundedReceiver<HostMsg> {
        std::mem::replace(&mut self.host_rx, mpsc::unbounded_channel().1)
    }

    /// End the room: stop the loops, close the endpoint (bounded to 3 s).
    pub async fn shutdown(self) {
        let HostHandle { endpoint, tasks, .. } = self;
        for t in &tasks {
            t.abort();
        }
        if tokio::time::timeout(Duration::from_secs(3), endpoint.close())
            .await
            .is_err()
        {
            tracing::warn!("endpoint close timed out");
        }
    }
}

pub async fn run(a: HostArgs) -> Result<()> {
    // Who's hosting (signs for each guest, and the host's chat lines), and
    // where: a saved room keeps its address (ticket); otherwise a fresh one
    // every session. A saved room is held for the whole session.
    let me_id = identity::resolve(a.identity.as_deref(), a.key.as_deref())?;
    let (room_key, room_lock) = match &a.room {
        Some(name) => {
            let r = identity::room_load(name)?;
            let lock = identity::lock_for_hosting(&r.key_path, &format!("room {name}"))?;
            (Some(r.key), Some(lock))
        }
        None => (None, None),
    };
    let host_name = a.name.clone().unwrap_or_else(|| me_id.display.clone());
    let known_peers = identity::peers()?;
    let mut allow: HashSet<IdentityId> = HashSet::new();
    for spec in &a.allow {
        allow.insert(identity::resolve_peer(spec, &known_peers).context("--allow")?);
    }
    if let Some(f) = &a.allow_from_file {
        let text = std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        allow.extend(identity::parse_allow_file(&text, &known_peers).with_context(|| f.display().to_string())?);
    }
    let known: HashMap<IdentityId, KnownPeer> =
        known_peers.into_iter().map(|p| (p.id, KnownPeer { label: p.label, kind: p.kind })).collect();

    // Ctrl-C and SIGTERM end the session. Listen before announcing
    // anything, so a signal can't arrive before we handle it.
    let mut sigint = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut sigterm = signal(SignalKind::terminate()).context("listening for SIGTERM")?;

    eprintln!("coroh: starting iroh endpoint…");
    let mut handle = start(HostSetup {
        me_id,
        room_key,
        room_lock,
        host_name,
        allow,
        known,
        join_code: a.join_code,
        no_relay: a.no_relay,
        ticket_file: a.ticket_file.clone(),
        kind: RoomKind::Chat,
        guest_queue_bytes: GUEST_QUEUE_BYTES,
        sync_request_timeout: coroh_proto::sync::REQUEST_TIMEOUT,
        sync_server: None,
        sync_idle: coroh_proto::sync::IDLE,
        sync_pack_bytes: coroh_proto::sync::PACK_BYTES_DEFAULT,
        sync_min_rate: SYNC_MIN_RATE,
        fwd_limits: FwdLimits::DEFAULT,
        fwd_notify: None,
        push_server: None,
        push_limits: PushLimits::DEFAULT,
    })
    .await?;
    let ticket = &handle.ticket;
    match &handle.code {
        Some(code) => {
            eprintln!("coroh: share the ticket and the join code (ideally over different channels):\n");
            eprintln!("  ticket: {ticket}\n  code:   {code}\n");
        }
        None => {
            eprintln!("coroh: share this; guests show you a code, and you /admit it:\n");
            eprintln!("  coroh join {ticket}\n");
        }
    }
    eprintln!("coroh: hosting as {}. Type to chat; /help lists commands; Ctrl-C ends the session.", handle.host_name);
    let host_rx = handle.take_host_rx();
    line_loop(handle.loop_tx.clone(), host_rx, &mut sigint, &mut sigterm).await;

    handle.shutdown().await;
    eprintln!("coroh: session ended.");
    Ok(())
}

/// Bind the endpoint, make the room and start its loops. Prints nothing.
pub(crate) async fn start(setup: HostSetup) -> Result<HostHandle> {
    let HostSetup {
        me_id,
        room_key,
        room_lock,
        host_name,
        allow,
        known,
        join_code,
        no_relay,
        ticket_file,
        kind,
        guest_queue_bytes,
        sync_request_timeout,
        sync_server,
        sync_idle,
        sync_pack_bytes,
        sync_min_rate,
        fwd_limits,
        fwd_notify,
        push_server,
        push_limits,
    } = setup;

    let endpoint = Arc::new(
        HostEndpoint::bind(NetOptions {
            secret_key: room_key,
            no_relay,
        })
        .await
        .context("binding iroh endpoint")?,
    );
    let me = endpoint.peer_id();
    let ticket = endpoint
        .ticket()
        .await
        .context("building ticket")?
        .to_string();
    let code = join_code.then(JoinCode::random);
    write_ticket_file(ticket_file.as_deref(), &ticket, code.as_ref())?;

    let room = Room::new(RoomConfig {
        host: me,
        host_key: me_id.key.clone(),
        host_kind: me_id.kind,
        host_name: host_name.clone(),
        code: code.clone(),
        approve: code.is_none(),
        ticket: Some(ticket.clone()),
        allow,
        known,
        kind,
    });

    let (loop_tx, loop_rx) = mpsc::unbounded_channel::<LoopIn>();
    let (host_tx, host_rx) = mpsc::unbounded_channel::<HostMsg>();
    let fwd = Arc::new(FwdShared::default());

    let ctx = Ctx {
        me,
        guests: HashMap::new(),
        host_tx,
        ticket: ticket.clone(),
        ticket_file,
        grant: watch::channel(CodeGrant::NONE).0,
        joined: watch::channel(Arc::new(HashSet::new())).0,
        ports: watch::channel(Arc::new(BTreeSet::new())).0,
        sync_rate: SyncRate::default(),
        sync_open: Arc::default(),
        sync_server,
        sync_limits: SyncLimits {
            wait: sync_request_timeout,
            idle: sync_idle,
            pack_bytes: sync_pack_bytes,
            min_rate: sync_min_rate,
        },
        fwd: FwdCtx { shared: fwd.clone(), rate: FwdRate::default(), limits: fwd_limits, notify: fwd_notify },
        offers: watch::channel(OfferWatch::default()).0,
        push_server,
        push_limits,
        push_open: Arc::default(),
        loop_tx: loop_tx.clone(),
    };
    let tasks = vec![
        tokio::spawn(accept_loop(endpoint.clone(), loop_tx.clone(), guest_queue_bytes)),
        tokio::spawn(sync_accept_loop(endpoint.clone(), loop_tx.clone())),
        tokio::spawn(fwd_accept_loop(endpoint.clone(), loop_tx.clone())),
        tokio::spawn(push_accept_loop(endpoint.clone(), loop_tx.clone())),
        tokio::spawn(room_loop(room, loop_rx, ctx)),
    ];

    Ok(HostHandle {
        loop_tx,
        host_rx,
        ticket,
        me,
        host_name,
        code,
        fwd,
        endpoint,
        tasks,
        _room_lock: room_lock,
    })
}

/// `--ticket-file`: ticket on line 1, current join code on line 2.
fn write_ticket_file(path: Option<&std::path::Path>, ticket: &str, code: Option<&JoinCode>) -> Result<()> {
    match (path, code) {
        (Some(p), Some(code)) => keyfile::write_private(p, &format!("{ticket}\n{code}\n")),
        (Some(p), None) => keyfile::write_private(p, &format!("{ticket}\n")),
        (None, _) => Ok(()),
    }
}

// ---------------------------------------------------------------- room loop

struct Ctx {
    /// The room's endpoint, which is the host's member id.
    me: EndpointId,
    guests: HashMap<EndpointId, GuestSlot>,
    /// Frames for the host's own client.
    host_tx: mpsc::UnboundedSender<HostMsg>,
    ticket: String,
    ticket_file: Option<PathBuf>,
    /// The room's code grant, published after every input for the SYNC
    /// streams being served.
    grant: watch::Sender<CodeGrant>,
    /// The room's joined members, published the same way: a SYNC stream
    /// ends when its guest is no longer among them.
    joined: watch::Sender<Arc<HashSet<EndpointId>>>,
    /// The room's shared ports, published the same way: a forward stream
    /// ends when its port is no longer among them.
    ports: watch::Sender<Arc<BTreeSet<u16>>>,
    sync_rate: SyncRate,
    /// The identities with a SYNC stream open (one each, whichever
    /// instance opened it).
    sync_open: Arc<std::sync::Mutex<HashSet<IdentityId>>>,
    sync_server: Option<Arc<dyn SyncServer>>,
    sync_limits: SyncLimits,
    fwd: FwdCtx,
    /// Whether the room takes offers and the entry it is taking, published
    /// the same way: a PUSH stream ends when its entry is no longer that.
    offers: watch::Sender<OfferWatch>,
    push_server: Option<Arc<dyn PushServer>>,
    push_limits: PushLimits,
    /// The room's one PUSH stream is being served.
    push_open: Arc<std::sync::atomic::AtomicBool>,
    /// Into this loop (a PUSH stream settles its take through it).
    loop_tx: mpsc::UnboundedSender<LoopIn>,
}

async fn room_loop(mut room: Room, mut rx: mpsc::UnboundedReceiver<LoopIn>, mut ctx: Ctx) {
    while let Some(inp) = rx.recv().await {
        step(&mut room, inp, &mut ctx);
        publish(&room, &ctx);
    }
}

/// Publish the room's grant, joined members and ports to the streams being
/// served (and the port counters), where they changed. After every input,
/// and before a host action is answered, so whoever asked for a change
/// finds it in force (and the open streams it cuts already being cut).
fn publish(room: &Room, ctx: &Ctx) {
    let now = room.code_grant();
    ctx.grant.send_if_modified(|g| std::mem::replace(g, now) != now);
    let members = room.members();
    ctx.joined.send_if_modified(|j| {
        let same = j.len() == members.len() && members.iter().all(|m| j.contains(&m.peer));
        if !same {
            *j = Arc::new(members.iter().map(|m| m.peer).collect());
        }
        !same
    });
    let ports = room.ports();
    let fwd = &ctx.fwd.shared;
    fwd.set_audience(room.admitted_identities());
    ctx.ports.send_if_modified(|p| {
        let changed = **p != *ports;
        if changed {
            *p = Arc::new(ports.clone());
            fwd.track(ports);
        }
        changed
    });
    let offers = OfferWatch::of(room);
    ctx.offers.send_if_modified(|o| std::mem::replace(o, offers) != offers);
}

/// One input to the room loop.
fn step(room: &mut Room, inp: LoopIn, ctx: &mut Ctx) {
    let input = match inp {
        LoopIn::Connected {
            peer,
            generation,
            out,
            conn,
        } => {
            if let Some(old) = ctx.guests.insert(
                peer,
                GuestSlot {
                    generation,
                    out,
                    conn,
                },
            ) {
                tracing::info!(%peer, "peer reconnected; closing older connection");
                close_slot(old);
                // Let the room forget the old session before the new one.
                apply(room, RoomInput::Disconnected { peer }, ctx);
            }
            RoomInput::Connected { peer }
        }
        LoopIn::Guest {
            peer,
            generation,
            msg,
        } => {
            if ctx.guests.get(&peer).map(|g| g.generation) != Some(generation) {
                return;
            }
            RoomInput::Guest { peer, msg }
        }
        LoopIn::Disconnected { peer, generation } => {
            if ctx.guests.get(&peer).map(|g| g.generation) != Some(generation) {
                return;
            }
            ctx.guests.remove(&peer);
            RoomInput::Disconnected { peer }
        }
        LoopIn::Input(i) => i,
        LoopIn::Action { action, reply } => {
            let (result, effects) = room.host_action(action, lineio::now_ms());
            execute(room, effects, ctx);
            publish(room, ctx);
            let _ = reply.send(result);
            return;
        }
        LoopIn::Snapshot(reply) => {
            let _ = reply.send(RoomSnapshot {
                locked: room.locked(),
                members: room.members(),
                chat_seq: room.chat_log().last().map_or(0, |e| e.seq),
                row_seq: room.row_seq(),
                last_row: room.last_row(),
                sessions: room.sessions(),
                admits_every_guest: room.admits_every_guest(),
                #[cfg(test)]
                code_grant: room.code_grant(),
                #[cfg(test)]
                accepts_offers: room.accepts_offers(),
            });
            return;
        }
        LoopIn::Rows { rows, reply } => {
            let (result, effects) = room.host_rows(rows, lineio::now_ms());
            execute(room, effects, ctx);
            let _ = reply.send(result);
            return;
        }
        LoopIn::Session { status, doing, reply } => {
            let was = room.session(ctx.me);
            let now = Activity { status: status.unwrap_or(was.status), doing: doing.unwrap_or(was.doing) };
            apply(room, RoomInput::HostSession(now), ctx);
            let _ = reply.send(room.session(ctx.me));
            return;
        }
        LoopIn::Sync(stream) => return let_sync_in(room, stream, ctx),
        LoopIn::Fwd(stream) => return let_fwd_in(room, stream, ctx),
        LoopIn::Push(stream) => {
            let_push_in(room, stream, ctx);
            return;
        }
    };
    apply(room, input, ctx);
}

/// Feed one input to the room and execute its effects.
fn apply(room: &mut Room, input: RoomInput, ctx: &mut Ctx) {
    let effects = room.handle(input, lineio::now_ms());
    execute(room, effects, ctx);
}

/// Execute the room's effects, in order.
fn execute(room: &mut Room, effects: Vec<Effect>, ctx: &mut Ctx) {
    // Broadcasts go to *joined* guests only; pending (pre-Hello) connections
    // are in `guests` too but must not see room traffic.
    let joined: HashSet<EndpointId> = room.members().into_iter().map(|m| m.peer).collect();
    let mut overflowed = Vec::new();

    let mut send = |peer: EndpointId, msg: &Arc<HostMsg>, guests: &HashMap<EndpointId, GuestSlot>| {
        if let Some(slot) = guests.get(&peer)
            && slot.out.push(msg.clone()).is_err()
        {
            overflowed.push(peer);
        }
    };

    for eff in effects {
        match eff {
            Effect::Broadcast(msg) => {
                let _ = ctx.host_tx.send(msg.clone());
                let msg = Arc::new(msg);
                for p in ctx.guests.keys().filter(|p| joined.contains(p)) {
                    send(*p, &msg, &ctx.guests);
                }
            }
            Effect::SendTo(Target::Host, msg) => {
                let _ = ctx.host_tx.send(msg);
            }
            Effect::SendTo(Target::Peer(p), msg) => send(p, &Arc::new(msg), &ctx.guests),
            Effect::Disconnect(p) => {
                if let Some(slot) = ctx.guests.remove(&p) {
                    close_slot(slot);
                }
            }
            Effect::RotateCode => {
                // Answer inline: the room denies every join until it has a
                // new code, so there's no window where the old one works.
                // The room tells the host the new code.
                let code = JoinCode::random();
                if let Err(e) = write_ticket_file(ctx.ticket_file.as_deref(), &ctx.ticket, Some(&code)) {
                    tracing::warn!("updating ticket file: {e:#}");
                }
                apply(room, RoomInput::SetJoinCode(code), ctx);
            }
            Effect::SavePeer { label, identity: id, replace } => {
                let text = match identity::add_peer(&label, id, replace) {
                    Ok(()) => format!("saved {id} as {label}: they show as {label} from now on"),
                    Err(e) => format!("couldn't save {label}: {e:#}"),
                };
                let _ = ctx.host_tx.send(HostMsg::Notice(text));
            }
        }
    }

    // Slow consumers: evict now, through the room, so a reconnect that's
    // already queued sees a consistent state.
    overflowed.sort();
    overflowed.dedup();
    for p in overflowed {
        if let Some(slot) = ctx.guests.remove(&p) {
            tracing::warn!(%p, "guest outbound queue full; evicting");
            slot.conn.close(1u32.into(), b"too slow");
            apply(room, RoomInput::Disconnected { peer: p }, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::client::join_requests_text;
    use super::net::{FrameSink, Out, frame_cost, write_frames};
    use super::*;
    use coroh_proto::JoinRequest;
    use std::sync::atomic::Ordering;
    use coroh_proto::{ChatEntry, ChatKind, IdentityId, Kind, Row, RowKind};

    fn row(seq: u64, text: &str) -> Row {
        Row {
            seq,
            ts_ms: 0,
            from: EndpointId([1; 32]),
            from_name: "hana".into(),
            id: [0; 16],
            idx: 0,
            kind: RowKind::Reply,
            text: text.into(),
            truncated: false,
            to: None,
        }
    }

    fn entry(text: &str) -> ChatEntry {
        ChatEntry {
            seq: 1,
            ts_ms: 0,
            from: None,
            from_name: "coroh".into(),
            kind: ChatKind::System,
            text: text.into(),
            signed: None,
        }
    }

    /// A frame of exactly `bytes` cost (one row).
    fn rows_of_cost(bytes: usize) -> Arc<HostMsg> {
        Arc::new(HostMsg::Rows(vec![row(1, &"x".repeat(bytes - 64))]))
    }

    #[test]
    fn frame_cost_counts_text_and_a_per_item_overhead() {
        assert_eq!(frame_cost(&HostMsg::Rows(vec![row(1, "abc"), row(2, "")])), 3 + 64 + 64);
        let hist = HostMsg::RowHistory { rows: vec![row(1, &"y".repeat(1000))], done: true };
        assert_eq!(frame_cost(&hist), 1064);
        assert_eq!(frame_cost(&HostMsg::RowHistory { rows: vec![], done: true }), 0);
        assert_eq!(frame_cost(&HostMsg::ChatHistory(vec![entry("hello"), entry("")])), 5 + 256 + 256);
        assert_eq!(frame_cost(&HostMsg::Chat(entry(&"z".repeat(5000)))), 512);
        assert_eq!(frame_cost(&HostMsg::Notice("n".into())), 512);
        assert_eq!(frame_cost(&HostMsg::RoomState { locked: true }), 512);
    }

    #[test]
    fn guest_queue_budget_evicts_over_budget_frames() {
        let (q, mut rx, held) = GuestQueue::new(10_000);
        // Into an empty queue: always taken, even past the budget.
        assert!(q.push(rows_of_cost(50_000)).is_ok());
        assert_eq!(held.load(Ordering::SeqCst), 50_000);
        // Anything more is over the budget.
        assert!(q.push(Arc::new(HostMsg::Notice("n".into()))).is_err());
        assert_eq!(held.load(Ordering::SeqCst), 50_000, "a refused frame isn't counted");
        assert!(matches!(rx.try_recv(), Ok(Out::Msg(_, 50_000))));
        assert!(rx.try_recv().is_err(), "the refused frame wasn't queued");

        // Fill up to the budget exactly, then one byte more fails.
        let (q, _rx, held) = GuestQueue::new(10_000);
        for _ in 0..4 {
            assert!(q.push(rows_of_cost(2_500)).is_ok());
        }
        assert_eq!(held.load(Ordering::SeqCst), 10_000);
        assert!(q.push(rows_of_cost(64)).is_err());
    }

    #[test]
    fn guest_queue_bounds_frames_too() {
        let (q, _rx, _held) = GuestQueue::new(usize::MAX / 2);
        let small = Arc::new(HostMsg::Notice("n".into()));
        for _ in 0..GUEST_QUEUE {
            assert!(q.push(small.clone()).is_ok());
        }
        assert!(q.push(small).is_err(), "frame {} passes GUEST_QUEUE", GUEST_QUEUE + 1);
    }

    /// Records what the writer wrote.
    struct Sink(mpsc::UnboundedSender<usize>);

    impl FrameSink for Sink {
        async fn send(&mut self, m: &HostMsg) -> Result<(), String> {
            self.0.send(frame_cost(m)).map_err(|_| "gone".to_string())
        }
        async fn finish(&mut self) {}
    }

    #[tokio::test]
    async fn the_count_comes_down_as_the_writer_writes() {
        let (q, rx, held) = GuestQueue::new(10_000);
        for _ in 0..3 {
            q.push(rows_of_cost(3_000)).unwrap();
        }
        assert!(q.push(rows_of_cost(3_000)).is_err(), "12000 is over the budget");
        assert_eq!(held.load(Ordering::SeqCst), 9_000);
        let (wrote_tx, mut wrote) = mpsc::unbounded_channel();
        let writer = tokio::spawn({
            let held = held.clone();
            async move { write_frames(Sink(wrote_tx), rx, &held).await }
        });
        for _ in 0..3 {
            assert_eq!(wrote.recv().await, Some(3_000));
        }
        // Once written, the budget is free again.
        for _ in 0..100 {
            if held.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(held.load(Ordering::SeqCst), 0);
        assert!(q.push(rows_of_cost(9_000)).is_ok());
        assert_eq!(wrote.recv().await, Some(9_000));
        q.tx.send(Out::Close).await.unwrap();
        assert_eq!(writer.await.unwrap(), Ok(()));
    }

    #[test]
    fn join_requests_name_who_and_how_to_admit() {
        let r = |name: &str, known, kind| JoinRequest {
            peer: EndpointId([9; 32]),
            identity: IdentityId([0x1a; 32]),
            kind,
            name: name.into(),
            known,
        };
        let text = join_requests_text(&[r("alice", true, Kind::Person), r("ci", false, Kind::Bot)]);
        assert_eq!(
            text,
            "asking to join: alice ✓ (1a1a1a1a), ci (bot) (1a1a1a1a) · /admit the code their screen shows"
        );
    }
}
