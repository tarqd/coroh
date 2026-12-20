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
//! [`HELLO_MAX`] bytes; later guest frames are capped at [`GUEST_FRAME_MAX`];
//! at most [`MAX_PENDING`] connections may be pre-Hello at once; every write
//! to a guest has [`SEND_TIMEOUT`]; each guest's outbound queue is bounded
//! by [`GUEST_QUEUE`] frames and a byte budget of frame cost
//! ([`GUEST_QUEUE_BYTES`] by default, [`frame_cost`]), and a guest whose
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
//! have no other SYNC stream open, from any of its instances ([`OneStream`];
//! else `SYNC_BUSY`, as coroh-net already answers a second stream on one
//! connection), and be within its rate ([`SyncRate`]; else `SYNC_RATE`).
//! Only then does a task read the request ([`serve_sync`]: at most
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
//! on the other end of a channel bounded in bytes, [`BODY_CHUNKS`] pieces
//! of at most [`BODY_CHUNK`]): dropping the body sets the build's
//! interrupt flag and makes its next write fail, so revoke, kick and stop
//! never wait on it. Every write to the guest has [`HostSetup::sync_idle`]
//! ([`sync::IDLE`] outside tests) without a byte moving, and the guest must
//! take the body at [`HostSetup::sync_min_rate`] or better once it has had
//! that long (both `SYNC_TIMEOUT`); a body is cut at
//! [`HostSetup::sync_pack_bytes`] (`SYNC_ABORTED`, as when the build fails
//! part way).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use coroh_net::{FrameSender, HostEndpoint, NetOptions, STREAM_REFUSED, SyncStream};
use coroh_proto::sync::{
    self, SYNC_ABORTED, SYNC_BAD_REQUEST, SYNC_BUSY, SYNC_RATE, SYNC_REVOKED, SYNC_TIMEOUT, SyncRefusal,
};
use coroh_proto::{
    CodeGrant, EndpointId, GuestMsg, HostMsg, IdentityId, JoinRequest, Member, RoomKind, Seq, SessionInfo,
    SessionStatus, SyncReq, SyncResp, TimestampMs,
};
use coroh_room::{
    Effect, HostAction, HostActionError, JoinCode, KnownPeer, Room, RoomConfig, RoomInput, RowDraft, RowsError,
    RowsOutcome, Target,
};
use iroh::endpoint::Connection;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot, watch};

use crate::{HostArgs, identity, keyfile, lineio};

/// Per-guest outbound queue (frames). A guest that falls this far behind on
/// room frames is evicted.
pub(crate) const GUEST_QUEUE: usize = 256;
/// Per-guest outbound budget of queued [`frame_cost`] (the default for
/// [`HostSetup::guest_queue_bytes`]). A guest whose next frame would take it
/// past this is evicted; 8 MiB is the whole row log, and a guest further
/// behind than that does better to rejoin and take the backlog.
pub(crate) const GUEST_QUEUE_BYTES: usize = 8 * 1024 * 1024;
/// Max time for one frame write to a guest before we give up on it.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// After `Disconnect`, how long the writer gets to flush before we close.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// A connection must send Hello within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Max encoded size of a guest's Hello.
const HELLO_MAX: usize = 4 * 1024;
/// Max encoded size of any later guest frame (chat lines are ≤ 2000 chars).
const GUEST_FRAME_MAX: usize = 64 * 1024;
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
        rows: Vec<RowDraft>,
        reply: oneshot::Sender<Result<RowsOutcome, RowsError>>,
    },
    /// Merge the given fields into the room's session state, apply it
    /// ([`RoomInput::HostSession`]) and answer with the result.
    Session {
        status: Option<SessionStatus>,
        tool_results: Option<bool>,
        reply: oneshot::Sender<SessionInfo>,
    },
    /// A SYNC stream a guest opened (kind byte read, nothing else): let it
    /// through to [`serve_sync`] or refuse it, before its request is read.
    Sync(SyncStream),
}

/// The room's state, read inside the room loop.
#[derive(Clone, Debug)]
pub(crate) struct RoomSnapshot {
    pub locked: bool,
    pub members: Vec<Member>,
    /// Seq of the newest chat entry (0 before the first).
    pub chat_seq: Seq,
    pub row_seq: Seq,
    pub last_row: Option<([u8; 16], u16)>,
    pub session: SessionInfo,
}

/// Into a guest writer task.
pub(crate) enum Out {
    /// A frame (shared between guests for a broadcast) and its
    /// [`frame_cost`], given back to the queue once written.
    Msg(Arc<HostMsg>, usize),
    /// Finish the stream and close.
    Close,
}

/// What a frame counts against a guest's byte budget: summed row text plus
/// 64 a row for `Rows` and `RowHistory`, summed text plus 256 an entry for
/// `ChatHistory`, 512 for anything else.
pub(crate) fn frame_cost(m: &HostMsg) -> usize {
    match m {
        HostMsg::Rows(rows) | HostMsg::RowHistory { rows, .. } => rows.iter().map(|r| r.text.len() + 64).sum(),
        HostMsg::ChatHistory(entries) => entries.iter().map(|e| e.text.len() + 256).sum(),
        _ => 512,
    }
}

/// One guest's outbound queue: at most [`GUEST_QUEUE`] frames (the channel)
/// and `budget` bytes of [`frame_cost`] queued or being written.
#[derive(Clone)]
pub(crate) struct GuestQueue {
    tx: mpsc::Sender<Out>,
    /// Cost of the frames queued and not yet written; the writer lowers it.
    held: Arc<AtomicUsize>,
    budget: usize,
}

impl GuestQueue {
    /// A queue and the receiving half its writer reads.
    pub(crate) fn new(budget: usize) -> (GuestQueue, mpsc::Receiver<Out>, Arc<AtomicUsize>) {
        let (tx, rx) = mpsc::channel(GUEST_QUEUE);
        let held = Arc::new(AtomicUsize::new(0));
        (GuestQueue { tx, held: held.clone(), budget }, rx, held)
    }

    /// Queue a frame, or `Err` if it would pass either bound (the guest is
    /// too slow). A frame into an empty queue is always taken.
    pub(crate) fn push(&self, msg: Arc<HostMsg>) -> Result<(), ()> {
        let cost = frame_cost(&msg);
        let held = self.held.load(Ordering::SeqCst);
        if held > 0 && held + cost > self.budget {
            return Err(());
        }
        self.held.fetch_add(cost, Ordering::SeqCst);
        if self.tx.try_send(Out::Msg(msg, cost)).is_err() {
            self.held.fetch_sub(cost, Ordering::SeqCst);
            return Err(());
        }
        Ok(())
    }
}

struct GuestSlot {
    generation: u64,
    out: GuestQueue,
    conn: Connection,
}

/// An answer being made for one SYNC request.
pub(crate) type SyncAnswer = Pin<Box<dyn Future<Output = Answer> + Send>>;

/// What answers the SYNC requests a room lets through: called only for a
/// request that passed its bounds (`SyncReq::check`) from a joined guest,
/// while the grant covers it. `grant` follows the room's grant, for checks
/// the server makes itself (before it writes a snapshot ref). The future,
/// and the answer's body, may be dropped at any point (the grant was
/// narrowed, the guest left, the room ended); they must leave nothing
/// behind that matters then. The response must pass `SyncResp::check`, or
/// the guest gets `Refused(unavailable)` instead.
pub(crate) trait SyncServer: Send + Sync + 'static {
    fn answer(self: Arc<Self>, guest: IdentityId, req: SyncReq, grant: watch::Receiver<CodeGrant>) -> SyncAnswer;
}

/// A SYNC answer: the response header and, for `SyncResp::Pack` only, the
/// raw bytes that follow it.
pub(crate) struct Answer {
    pub resp: SyncResp,
    pub body: Option<Body>,
}

impl From<SyncResp> for Answer {
    fn from(resp: SyncResp) -> Answer {
        Answer { resp, body: None }
    }
}

/// One piece of a [`Body`].
enum Chunk {
    Bytes(Vec<u8>),
    /// Everything was written.
    End,
}

/// How many chunks a [`BodyWriter`] may be ahead of the guest.
const BODY_CHUNKS: usize = 8;
/// A [`BodyWriter`] hands its bytes on in pieces of at most this size, so
/// a body holds at most `BODY_CHUNKS + 1` of them however large one write
/// is (a pack entry is written whole, and may be a large object).
const BODY_CHUNK: usize = 64 * 1024;

/// The bytes after a response header, made by a [`BodyWriter`] on a
/// blocking thread. Dropping it sets `stop` (the maker's interrupt flag)
/// and makes the writer's next write fail with an I/O error.
pub(crate) struct Body {
    chunks: mpsc::Receiver<Chunk>,
    stop: Arc<AtomicBool>,
    done: Option<Box<dyn FnOnce() + Send>>,
    /// Held until the body is dropped (a pack build's permit).
    _kept: Vec<Box<dyn std::any::Any + Send>>,
}

impl Body {
    /// A body and the writer that fills it; `stop` is set when the body is
    /// dropped (sent or not).
    pub fn channel(stop: Arc<AtomicBool>) -> (Body, BodyWriter) {
        let (tx, chunks) = mpsc::channel(BODY_CHUNKS);
        let body = Body { chunks, stop, done: None, _kept: Vec::new() };
        (body, BodyWriter { tx, buf: Vec::with_capacity(BODY_CHUNK) })
    }

    /// Call `f` once the whole body was handed to the guest's stream.
    pub fn on_done(mut self, f: impl FnOnce() + Send + 'static) -> Body {
        self.done = Some(Box::new(f));
        self
    }

    /// Keep `x` until the body is dropped: after it was sent whole, or cut.
    pub fn keep(mut self, x: impl Send + 'static) -> Body {
        self._kept.push(Box::new(x));
        self
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The blocking end of a [`Body`] (`std::io::Write`; call it only off the
/// runtime, as in `spawn_blocking`). A write is handed on in pieces of at
/// most [`BODY_CHUNK`] bytes and blocks while the guest is [`BODY_CHUNKS`]
/// pieces behind, so a large write returns only once all but those last
/// pieces have gone to the guest. It fails once the body is dropped.
/// Dropped without [`BodyWriter::finish`], the body ends incomplete.
pub(crate) struct BodyWriter {
    tx: mpsc::Sender<Chunk>,
    buf: Vec<u8>,
}

impl BodyWriter {
    fn hand_on(&mut self, chunk: Chunk) -> std::io::Result<()> {
        self.tx
            .blocking_send(chunk)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the answer is no longer wanted"))
    }

    /// Hand on what is buffered, then mark the body complete.
    pub fn finish(mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self)?;
        self.hand_on(Chunk::End)
    }
}

impl std::io::Write for BodyWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut rest = data;
        while !rest.is_empty() {
            let n = (BODY_CHUNK - self.buf.len()).min(rest.len());
            self.buf.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if self.buf.len() >= BODY_CHUNK {
                self.flush()?;
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(BODY_CHUNK));
        self.hand_on(Chunk::Bytes(chunk))
    }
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
    /// ([`sync::REQUEST_TIMEOUT`] outside tests).
    pub sync_request_timeout: Duration,
    /// What answers granted SYNC requests (`None`: every one is answered
    /// `Refused(unavailable)`).
    pub sync_server: Option<Arc<dyn SyncServer>>,
    /// How long a write to a guest's SYNC stream may go without a byte
    /// moving ([`sync::IDLE`] outside tests).
    pub sync_idle: Duration,
    /// The most bytes of one answer's body (a pack) sent to a guest
    /// ([`sync::PACK_BYTES_DEFAULT`] outside tests).
    pub sync_pack_bytes: u64,
    /// The slowest a guest may take a body, in bytes a second of time spent
    /// waiting on it, once it has had `sync_idle` of such time
    /// ([`SYNC_MIN_RATE`] outside tests).
    pub sync_min_rate: u64,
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
        sync_request_timeout: sync::REQUEST_TIMEOUT,
        sync_server: None,
        sync_idle: sync::IDLE,
        sync_pack_bytes: sync::PACK_BYTES_DEFAULT,
        sync_min_rate: SYNC_MIN_RATE,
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

    let ctx = Ctx {
        guests: HashMap::new(),
        host_tx,
        ticket: ticket.clone(),
        ticket_file,
        grant: watch::channel(CodeGrant::NONE).0,
        joined: watch::channel(Arc::new(HashSet::new())).0,
        sync_rate: SyncRate::default(),
        sync_open: Arc::default(),
        sync_server,
        sync_limits: SyncLimits {
            wait: sync_request_timeout,
            idle: sync_idle,
            pack_bytes: sync_pack_bytes,
            min_rate: sync_min_rate,
        },
    };
    let tasks = vec![
        tokio::spawn(accept_loop(endpoint.clone(), loop_tx.clone(), guest_queue_bytes)),
        tokio::spawn(sync_accept_loop(endpoint.clone(), loop_tx.clone())),
        tokio::spawn(room_loop(room, loop_rx, ctx)),
    ];

    Ok(HostHandle {
        loop_tx,
        host_rx,
        ticket,
        me,
        host_name,
        code,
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
    sync_rate: SyncRate,
    /// The identities with a SYNC stream open (one each, whichever
    /// instance opened it).
    sync_open: Arc<std::sync::Mutex<HashSet<IdentityId>>>,
    sync_server: Option<Arc<dyn SyncServer>>,
    sync_limits: SyncLimits,
}

async fn room_loop(mut room: Room, mut rx: mpsc::UnboundedReceiver<LoopIn>, mut ctx: Ctx) {
    while let Some(inp) = rx.recv().await {
        step(&mut room, inp, &mut ctx);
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
    }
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
                session: room.session(),
            });
            return;
        }
        LoopIn::Rows { rows, reply } => {
            let (result, effects) = room.host_rows(rows);
            execute(room, effects, ctx);
            let _ = reply.send(result);
            return;
        }
        LoopIn::Session { status, tool_results, reply } => {
            let mut info = room.session();
            if let Some(s) = status {
                info.status = s;
            }
            if let Some(t) = tool_results {
                info.tool_results = t;
            }
            apply(room, RoomInput::HostSession(info), ctx);
            let _ = reply.send(room.session());
            return;
        }
        LoopIn::Sync(stream) => return let_sync_in(room, stream, ctx),
    };
    apply(room, input, ctx);
}

// ---------------------------------------------------------------- SYNC streams

/// The checks made before a SYNC stream's request is read (module docs).
fn let_sync_in(room: &Room, stream: SyncStream, ctx: &mut Ctx) {
    let peer = stream.peer;
    let Some(identity) = room.guest_identity(peer) else {
        tracing::debug!(%peer, "SYNC stream from someone not in the room");
        return stream.refuse(STREAM_REFUSED);
    };
    if room.code_grant().is_empty() {
        tracing::debug!(%peer, "SYNC stream while nothing is shared");
        return stream.refuse(STREAM_REFUSED);
    }
    // One at a time per guest: an identity's instances (endpoints) share
    // it, as they share the rate.
    let Some(one) = OneStream::take(&ctx.sync_open, identity) else {
        tracing::debug!(%peer, "a second SYNC stream for one guest");
        return stream.refuse(SYNC_BUSY);
    };
    if !ctx.sync_rate.take(identity, lineio::now_ms()) {
        tracing::debug!(%peer, "SYNC stream over the rate");
        return stream.refuse(SYNC_RATE);
    }
    tokio::spawn(serve_sync(
        stream,
        identity,
        one,
        Watch { grant: ctx.grant.subscribe(), joined: ctx.joined.subscribe() },
        ctx.sync_limits,
        ctx.sync_server.clone(),
    ));
}

/// An identity's one open SYNC stream: taken in the room loop, given back
/// when dropped.
struct OneStream {
    open: Arc<std::sync::Mutex<HashSet<IdentityId>>>,
    identity: IdentityId,
}

impl OneStream {
    /// `None` while `identity` already has one.
    fn take(open: &Arc<std::sync::Mutex<HashSet<IdentityId>>>, identity: IdentityId) -> Option<OneStream> {
        let fresh = open.lock().unwrap_or_else(|e| e.into_inner()).insert(identity);
        fresh.then(|| OneStream { open: open.clone(), identity })
    }
}

impl Drop for OneStream {
    fn drop(&mut self) {
        self.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.identity);
    }
}

/// What a SYNC stream being served watches.
struct Watch {
    grant: watch::Receiver<CodeGrant>,
    joined: watch::Receiver<Arc<HashSet<EndpointId>>>,
}

/// The time and size bounds of one SYNC stream.
#[derive(Clone, Copy)]
struct SyncLimits {
    /// For the request.
    wait: Duration,
    /// For each write.
    idle: Duration,
    /// Of a body.
    pack_bytes: u64,
    /// Bytes a second of waiting on the guest, after `idle` of it.
    min_rate: u64,
}

/// The slowest a guest may take a pack (16 KiB a second, 128 kbit/s),
/// counted over the time the host waited on it to take more and after a
/// grace of [`sync::IDLE`] of such time: a guest reading a little now and
/// then never meets the idle bound, and would otherwise hold a pack build
/// (and the memory it holds) for as long as it liked.
pub(crate) const SYNC_MIN_RATE: u64 = 16 * 1024;

/// Whether `written` bytes in `waited` (time spent waiting on the guest to
/// take them) is under `min_rate`, past a grace of `grace`.
fn too_slow(written: u64, waited: Duration, grace: Duration, min_rate: u64) -> bool {
    let Some(over) = waited.checked_sub(grace) else {
        return false;
    };
    u128::from(written) < u128::from(min_rate).saturating_mul(over.as_millis()) / 1000
}

/// SYNC streams per identity: a token bucket of [`sync::RATE_BURST`],
/// refilled at [`sync::RATE_PER_SEC`], in milli-streams so integer refill is
/// exact. Instances of one identity share it.
#[derive(Default)]
struct SyncRate {
    buckets: HashMap<IdentityId, (u64, TimestampMs)>,
}

impl SyncRate {
    const CAP: u64 = sync::RATE_BURST * 1000;
    /// Forget full buckets once the map reaches this size.
    const PRUNE_AT: usize = 4096;

    fn level(milli: u64, last: TimestampMs, now: TimestampMs) -> u64 {
        // RATE_PER_SEC streams/s == RATE_PER_SEC milli-streams/ms.
        milli.saturating_add(now.saturating_sub(last).saturating_mul(sync::RATE_PER_SEC)).min(Self::CAP)
    }

    /// Take one stream's worth for `identity`, if there is one.
    fn take(&mut self, identity: IdentityId, now: TimestampMs) -> bool {
        if self.buckets.len() >= Self::PRUNE_AT && !self.buckets.contains_key(&identity) {
            self.buckets.retain(|_, (m, last)| Self::level(*m, *last, now) < Self::CAP);
        }
        let (milli, last) = self.buckets.entry(identity).or_insert((Self::CAP, now));
        *milli = Self::level(*milli, *last, now);
        *last = (*last).max(now);
        if *milli >= 1000 {
            *milli -= 1000;
            true
        } else {
            false
        }
    }
}

/// Hand the endpoint's SYNC streams to the room loop.
async fn sync_accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>) {
    while let Some(stream) = endpoint.accept_sync().await {
        if let Err(mpsc::error::SendError(LoopIn::Sync(s))) = loop_tx.send(LoopIn::Sync(stream)) {
            s.refuse(STREAM_REFUSED);
            break;
        }
    }
}

/// Returns once `grant` is empty (or the room loop is gone).
async fn emptied(grant: &mut watch::Receiver<CodeGrant>) {
    loop {
        if grant.borrow_and_update().is_empty() {
            return;
        }
        if grant.changed().await.is_err() {
            return;
        }
    }
}

/// Whether `grant` still covers answering `req` with `resp`: a `Pack`
/// carrying a snapshot needs `uncommitted` too.
fn covers(grant: CodeGrant, req: &SyncReq, resp: Option<&SyncResp>) -> bool {
    let wip = matches!(resp, Some(SyncResp::Pack { wip: Some(_), .. }));
    grant.allows(req) && (!wip || grant.uncommitted)
}

/// Returns once `grant` no longer covers answering `req` with `resp` (or
/// the room loop is gone).
async fn uncovered(grant: &mut watch::Receiver<CodeGrant>, req: &SyncReq, resp: Option<&SyncResp>) {
    loop {
        if !covers(*grant.borrow_and_update(), req, resp) {
            return;
        }
        if grant.changed().await.is_err() {
            return;
        }
    }
}

/// Returns once `peer` is no longer a joined member (kicked, gone), or the
/// room loop is gone.
async fn left(joined: &mut watch::Receiver<Arc<HashSet<EndpointId>>>, peer: EndpointId) {
    loop {
        if !joined.borrow_and_update().contains(&peer) {
            return;
        }
        if joined.changed().await.is_err() {
            return;
        }
    }
}

/// Returns once the answer may no longer go on: the grant stopped covering
/// it, the guest left, or the room ended.
async fn withdrawn(w: &mut Watch, peer: EndpointId, req: &SyncReq, resp: Option<&SyncResp>) {
    let Watch { grant, joined } = w;
    tokio::select! {
        () = uncovered(grant, req, resp) => {}
        () = left(joined, peer) => {}
    }
}

/// How sending a body ended.
enum Pumped {
    /// All of it went into the stream.
    Done,
    /// A write moved no byte for the idle bound, or the guest took the
    /// body more slowly than the minimum rate.
    Stalled,
    /// The maker failed part way, or the body passed the byte cap.
    Aborted,
    /// The stream or connection is gone.
    Gone,
}

/// Copy `body` into `send`: each write within `idle` of the last byte
/// moving, the guest taking at least `min_rate` (see [`too_slow`]), at most
/// `pack_bytes` in all. Waiting on the maker has no bound here (it is the
/// host's own work; revoke, kick and stop still end it).
async fn pump(send: &mut iroh::endpoint::SendStream, body: &mut Body, limits: SyncLimits) -> Pumped {
    let (mut taken, mut written) = (0u64, 0u64);
    let mut waited = Duration::ZERO;
    loop {
        let chunk = match body.chunks.recv().await {
            Some(Chunk::Bytes(b)) => b,
            Some(Chunk::End) => return Pumped::Done,
            None => return Pumped::Aborted,
        };
        taken = taken.saturating_add(chunk.len() as u64);
        if taken > limits.pack_bytes {
            tracing::warn!(cap = limits.pack_bytes, "a SYNC answer passed the byte cap; cut");
            return Pumped::Aborted;
        }
        let mut rest = chunk.as_slice();
        while !rest.is_empty() {
            let t = tokio::time::Instant::now();
            match tokio::time::timeout(limits.idle, send.write(rest)).await {
                Ok(Ok(0)) | Ok(Err(_)) => return Pumped::Gone,
                Ok(Ok(n)) => {
                    rest = &rest[n..];
                    written += n as u64;
                }
                Err(_) => return Pumped::Stalled,
            }
            waited += t.elapsed();
            if too_slow(written, waited, limits.idle, limits.min_rate) {
                tracing::debug!(written, ?waited, "a guest took a SYNC answer too slowly; cut");
                return Pumped::Stalled;
            }
        }
    }
}

/// Read one request (bounded in size and time), check it, and answer it.
/// The stream is reset with a fixed code on anything else.
async fn serve_sync(
    mut stream: SyncStream,
    guest: IdentityId,
    one: OneStream,
    mut w: Watch,
    limits: SyncLimits,
    server: Option<Arc<dyn SyncServer>>,
) {
    enum Got {
        Read(Result<Result<Option<SyncReq>, coroh_proto::codec::CodecError>, tokio::time::error::Elapsed>),
        Revoked,
    }
    let peer = stream.peer;
    let got = {
        let read = tokio::time::timeout(
            limits.wait,
            coroh_proto::codec::read_frame_max::<SyncReq, _>(&mut stream.recv, sync::REQ_MAX),
        );
        tokio::select! {
            r = read => Got::Read(r),
            () = emptied(&mut w.grant) => Got::Revoked,
            () = left(&mut w.joined, peer) => Got::Revoked,
        }
    };
    let req = match got {
        Got::Revoked => return stream.refuse(SYNC_REVOKED),
        Got::Read(Err(_)) => return stream.refuse(SYNC_TIMEOUT),
        Got::Read(Ok(Ok(Some(req)))) if req.check().is_ok() => req,
        // Finished without a request, too big, not a request, or out of
        // bounds.
        Got::Read(Ok(_)) => return stream.refuse(SYNC_BAD_REQUEST),
    };
    // Checked again before answering.
    let now = *w.grant.borrow_and_update();
    if now.is_empty() {
        return stream.refuse(SYNC_REVOKED);
    }
    let covered = now.allows(&req);
    let Answer { resp, body } = match (&server, covered) {
        (_, false) => SyncResp::Refused(SyncRefusal::NotGranted).into(),
        (None, true) => SyncResp::Refused(SyncRefusal::Unavailable).into(),
        (Some(server), true) => {
            let made = server.clone().answer(guest, req.clone(), w.grant.clone());
            tokio::select! {
                answer = made => answer,
                () = withdrawn(&mut w, peer, &req, None) => return stream.refuse(SYNC_REVOKED),
            }
        }
    };
    let (resp, body) = if resp.check().is_ok() && matches!(resp, SyncResp::Pack { .. }) == body.is_some() {
        (resp, body)
    } else {
        tracing::warn!("a SYNC answer out of bounds was not sent");
        // Dropped now: its maker stops.
        drop(body);
        (SyncResp::Refused(SyncRefusal::Unavailable), None)
    };
    // And before the answer goes out, and while it does.
    if covered && !covers(*w.grant.borrow_and_update(), &req, Some(&resp)) {
        return stream.refuse(SYNC_REVOKED);
    }
    let wrote = {
        let write = tokio::time::timeout(limits.idle, coroh_proto::codec::write_frame(&mut stream.send, &resp));
        if covered {
            tokio::select! {
                biased;
                () = withdrawn(&mut w, peer, &req, Some(&resp)) => None,
                w = write => Some(w),
            }
        } else {
            Some(write.await)
        }
    };
    match wrote {
        Some(Ok(Ok(()))) => {}
        None => return stream.refuse(SYNC_REVOKED),
        Some(_) => return stream.refuse(SYNC_TIMEOUT),
    }
    let mut done = None;
    if let Some(mut body) = body {
        let pumped = tokio::select! {
            biased;
            () = withdrawn(&mut w, peer, &req, Some(&resp)) => None,
            p = pump(&mut stream.send, &mut body, limits) => Some(p),
        };
        match pumped {
            Some(Pumped::Done) => done = body.done.take(),
            None => return stream.refuse(SYNC_REVOKED),
            Some(Pumped::Stalled) => return stream.refuse(SYNC_TIMEOUT),
            Some(Pumped::Aborted) => return stream.refuse(SYNC_ABORTED),
            Some(Pumped::Gone) => return,
        }
        // Dropping the body here sets its flag; the maker is done.
    }
    // Free the guest's slots before it can see the end of the answer, so
    // its next request never meets this one.
    drop(one);
    let (mut send, _recv) = stream.release();
    if send.finish().is_ok() {
        if let Some(done) = done {
            done();
        }
        let _ = tokio::time::timeout(coroh_net::FINISH_TIMEOUT, send.stopped()).await;
    }
}

/// Ask the writer to flush + finish; force-close after a grace period in case
/// it's stuck on a non-reading peer.
fn close_slot(slot: GuestSlot) {
    let GuestSlot { out, conn, .. } = slot;
    tokio::spawn(async move {
        let _ = tokio::time::timeout(CLOSE_GRACE, out.tx.send(Out::Close)).await;
        tokio::time::sleep(CLOSE_GRACE).await;
        conn.close(0u32.into(), b"bye");
    });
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
                // Rows come from the host's own client, which hears the
                // outcome from `LoopIn::Rows`; they are never echoed to it.
                let for_host = (!matches!(msg, HostMsg::Rows(_))).then(|| msg.clone());
                let msg = Arc::new(msg);
                for p in ctx.guests.keys().filter(|p| joined.contains(p)) {
                    send(*p, &msg, &ctx.guests);
                }
                if let Some(m) = for_host {
                    let _ = ctx.host_tx.send(m);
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

// ---------------------------------------------------------------- network

async fn accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>, queue_bytes: usize) {
    let pending = Arc::new(AtomicUsize::new(0));
    let mut generation = 0u64;
    while let Some(conn) = endpoint.accept().await {
        let peer = conn.peer;
        if pending.load(Ordering::SeqCst) >= MAX_PENDING {
            tracing::warn!(%peer, "too many pending connections; refusing");
            conn.conn.close(2u32.into(), b"busy");
            continue;
        }
        pending.fetch_add(1, Ordering::SeqCst);
        generation += 1;
        tracing::info!(%peer, generation, "guest connected");
        let (out_tx, out_rx, held) = GuestQueue::new(queue_bytes);
        let coroh_net::HostConn {
            tx, mut rx, conn, ..
        } = conn;
        // Register before the reader can forward anything (same channel ⇒ ordered).
        if loop_tx
            .send(LoopIn::Connected {
                peer,
                generation,
                out: out_tx,
                conn: conn.clone(),
            })
            .is_err()
        {
            break;
        }
        tokio::spawn(guest_writer(peer, tx, out_rx, held, conn.clone()));
        let loop_tx = loop_tx.clone();
        let pending = pending.clone();
        tokio::spawn(async move {
            // First frame: small, and on a deadline.
            let first = tokio::time::timeout(HELLO_TIMEOUT, rx.recv_max(HELLO_MAX)).await;
            pending.fetch_sub(1, Ordering::SeqCst);
            let mut next = match first {
                Ok(Ok(Some(msg))) => Some(msg),
                Ok(Ok(None)) => None,
                Ok(Err(e)) => {
                    tracing::debug!(%peer, "bad first frame: {e}");
                    None
                }
                Err(_) => {
                    tracing::debug!(%peer, "no Hello within {HELLO_TIMEOUT:?}");
                    None
                }
            };
            while let Some(msg) = next.take() {
                if loop_tx
                    .send(LoopIn::Guest {
                        peer,
                        generation,
                        msg,
                    })
                    .is_err()
                {
                    break;
                }
                match rx.recv_max(GUEST_FRAME_MAX).await {
                    Ok(m) => next = m,
                    Err(e) => tracing::debug!(%peer, "read ended: {e}"),
                }
            }
            let _ = loop_tx.send(LoopIn::Disconnected { peer, generation });
            conn.close(0u32.into(), b"bye");
        });
    }
}

/// Where a guest writer puts frames (the guest's stream; a stub in tests).
trait FrameSink {
    /// One frame, with a deadline.
    async fn send(&mut self, m: &HostMsg) -> Result<(), String>;
    async fn finish(&mut self);
}

impl FrameSink for FrameSender<HostMsg> {
    /// A deadline, so a non-reading peer can't pin the writer.
    async fn send(&mut self, m: &HostMsg) -> Result<(), String> {
        match tokio::time::timeout(SEND_TIMEOUT, FrameSender::send(self, m)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("send timed out".into()),
        }
    }

    async fn finish(&mut self) {
        let _ = tokio::time::timeout(SEND_TIMEOUT, FrameSender::finish(self)).await;
    }
}

/// Writes room frames to one guest.
async fn guest_writer(
    peer: EndpointId,
    tx: FrameSender<HostMsg>,
    rx: mpsc::Receiver<Out>,
    held: Arc<AtomicUsize>,
    conn: Connection,
) {
    if let Err(e) = write_frames(tx, rx, &held).await {
        tracing::debug!(%peer, "write ended: {e}");
    }
    conn.close(0u32.into(), b"bye");
}

/// The writer's loop: each frame's cost leaves `held` once it is written.
async fn write_frames(mut tx: impl FrameSink, mut rx: mpsc::Receiver<Out>, held: &AtomicUsize) -> Result<(), String> {
    loop {
        match rx.recv().await {
            None | Some(Out::Close) => {
                tx.finish().await;
                return Ok(());
            }
            Some(Out::Msg(m, cost)) => {
                tx.send(&m).await?;
                held.fetch_sub(cost, Ordering::SeqCst);
            }
        }
    }
}

// ---------------------------------------------------------------- host client

/// The host's own line-mode client. Returns on Ctrl-C or SIGTERM (or if the
/// room loop is gone). Stdin EOF only stops input.
async fn line_loop(
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    mut host_rx: mpsc::UnboundedReceiver<HostMsg>,
    sigint: &mut tokio::signal::unix::Signal,
    sigterm: &mut tokio::signal::unix::Signal,
) {
    let mut lines = Some(lineio::stdin_lines());
    loop {
        tokio::select! {
            line = next_line(&mut lines) => match line {
                Some(text) => {
                    if loop_tx.send(LoopIn::Input(RoomInput::HostLine { text })).is_err() {
                        break;
                    }
                }
                None => lines = None,
            },
            msg = host_rx.recv() => match msg {
                Some(m) => show(m),
                None => break,
            },
            _ = sigint.recv() => break,
            _ = sigterm.recv() => break,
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

/// Print a frame meant for the host.
fn show(m: HostMsg) {
    match m {
        HostMsg::Chat(e) => lineio::print_entry(&e),
        HostMsg::ChatHistory(h) => h.iter().for_each(lineio::print_entry),
        HostMsg::Notice(text) => lineio::print_notice(&text),
        HostMsg::JoinRequests(list) if !list.is_empty() => lineio::print_notice(&join_requests_text(&list)),
        // System lines already say who came and went, and what changed.
        _ => {}
    }
}

/// `asking to join: alice ✓ (1a2b3c4d), bob (5e6f7a8b) · /admit the code their screen shows`
fn join_requests_text(list: &[JoinRequest]) -> String {
    let who: Vec<String> = list
        .iter()
        .map(|r| {
            let known = if r.known { " ✓" } else { "" };
            let bot = if r.kind == coroh_proto::Kind::Bot { " (bot)" } else { "" };
            format!("{}{known}{bot} ({})", lineio::clean(&r.name), r.identity.short())
        })
        .collect();
    format!("asking to join: {} · /admit the code their screen shows", who.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use coroh_proto::{ChatEntry, ChatKind, IdentityId, Kind, Row, RowKind};

    fn row(seq: u64, text: &str) -> Row {
        Row { seq, ts_ms: 0, id: [0; 16], idx: 0, kind: RowKind::Reply, text: text.into(), truncated: false }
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

/// SYNC streams against a real room on loopback: a raw guest plays the
/// hostile peer.
#[cfg(test)]
mod sync_tests {
    use super::*;
    use coroh_net::{CorohTicket, GuestConn, STREAM_SYNC, dial};
    use coroh_proto::crypto::SigningKey;
    use coroh_proto::{IdentityProof, Kind, PROTO_VERSION};
    use iroh::endpoint::{ReadError, RecvStream, SendStream, VarInt};
    use std::time::Instant;

    const T: Duration = Duration::from_secs(20);
    const COMMITS: CodeGrant = CodeGrant { commits: true, uncommitted: false };
    const UNCOMMITTED: CodeGrant = CodeGrant { commits: false, uncommitted: true };

    async fn timed<F: std::future::Future>(f: F) -> F::Output {
        tokio::time::timeout(T, f).await.expect("test step timed out")
    }

    /// A room like the daemon's (`CoClaude`, approval) unless told
    /// otherwise.
    async fn room_with(join_code: bool, allow: HashSet<IdentityId>, wait: Duration) -> HostHandle {
        room_serving(join_code, allow, wait, None).await
    }

    async fn room_serving(
        join_code: bool,
        allow: HashSet<IdentityId>,
        wait: Duration,
        sync_server: Option<Arc<dyn SyncServer>>,
    ) -> HostHandle {
        room_bounded(join_code, allow, wait, sync_server, sync::IDLE, sync::PACK_BYTES_DEFAULT).await
    }

    async fn room_bounded(
        join_code: bool,
        allow: HashSet<IdentityId>,
        wait: Duration,
        sync_server: Option<Arc<dyn SyncServer>>,
        sync_idle: Duration,
        sync_pack_bytes: u64,
    ) -> HostHandle {
        room_limited(join_code, allow, wait, sync_server, sync_idle, sync_pack_bytes, SYNC_MIN_RATE).await
    }

    async fn room_limited(
        join_code: bool,
        allow: HashSet<IdentityId>,
        wait: Duration,
        sync_server: Option<Arc<dyn SyncServer>>,
        sync_idle: Duration,
        sync_pack_bytes: u64,
        sync_min_rate: u64,
    ) -> HostHandle {
        let key = SigningKey::from_bytes(&[0x11; 32]);
        let me_id = identity::Identity { name: "hana".into(), key, kind: Kind::Person, display: "hana".into() };
        start(HostSetup {
            me_id,
            room_key: None,
            room_lock: None,
            host_name: "hana".into(),
            allow,
            known: HashMap::new(),
            join_code,
            no_relay: true,
            ticket_file: None,
            kind: RoomKind::CoClaude,
            guest_queue_bytes: GUEST_QUEUE_BYTES,
            sync_request_timeout: wait,
            sync_server,
            sync_idle,
            sync_pack_bytes,
            sync_min_rate,
        })
        .await
        .unwrap()
    }

    async fn room() -> HostHandle {
        room_with(false, HashSet::new(), sync::REQUEST_TIMEOUT).await
    }

    async fn act(h: &HostHandle, action: HostAction) -> Result<(), HostActionError> {
        let (reply, rx) = oneshot::channel();
        h.loop_tx.send(LoopIn::Action { action, reply }).unwrap();
        timed(rx).await.unwrap()
    }

    async fn set_grant(h: &HostHandle, g: CodeGrant) -> Result<(), HostActionError> {
        act(h, HostAction::CodeGrant(g)).await
    }

    /// A guest whose Hello is waiting for the host: its connection and the
    /// pairing code it was shown.
    async fn ask(h: &HostHandle, seed: u8) -> (GuestConn, String) {
        let ticket: CorohTicket = h.ticket.parse().unwrap();
        let key = iroh::SecretKey::generate();
        let me = EndpointId(*key.public().as_bytes());
        let identity = IdentityProof::sign(&SigningKey::from_bytes(&[seed; 32]), Kind::Person, &me, &h.me);
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: format!("g{seed}"), code: None, identity };
        let mut c = timed(dial(&ticket, hello, NetOptions { secret_key: Some(key), no_relay: true })).await.unwrap();
        match timed(c.rx.recv()).await.unwrap() {
            Some(HostMsg::Pending { code, .. }) => (c, code),
            other => panic!("want Pending, got {other:?}"),
        }
    }

    /// A guest the host let in.
    async fn joined(h: &HostHandle, seed: u8) -> GuestConn {
        let (c, pair) = ask(h, seed).await;
        act(h, HostAction::Admit { code: pair }).await.unwrap();
        c
    }

    /// Another instance (endpoint) of a guest identity the host already
    /// let in: welcomed without asking.
    async fn instance(h: &HostHandle, seed: u8) -> GuestConn {
        let ticket: CorohTicket = h.ticket.parse().unwrap();
        let key = iroh::SecretKey::generate();
        let me = EndpointId(*key.public().as_bytes());
        let identity = IdentityProof::sign(&SigningKey::from_bytes(&[seed; 32]), Kind::Person, &me, &h.me);
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: format!("g{seed}"), code: None, identity };
        let mut c = timed(dial(&ticket, hello, NetOptions { secret_key: Some(key), no_relay: true })).await.unwrap();
        match timed(c.rx.recv()).await.unwrap() {
            Some(HostMsg::Welcome { .. }) => c,
            other => panic!("want Welcome, got {other:?}"),
        }
    }

    /// Open a SYNC stream and write the kind byte and `then`.
    async fn open_sync(c: &GuestConn, then: &[u8]) -> (SendStream, RecvStream) {
        let (mut send, recv) = timed(c.conn.open_bi()).await.unwrap();
        send.write_all(&[STREAM_SYNC]).await.unwrap();
        send.write_all(then).await.unwrap();
        (send, recv)
    }

    fn req(r: &SyncReq) -> Vec<u8> {
        coroh_proto::codec::encode(r).unwrap()
    }

    /// The host reset our receiving half with `code`, and stopped our
    /// sending half with it (a half we finished and the host already
    /// acknowledged can't be stopped any more).
    async fn assert_reset_as(send: &mut SendStream, recv: &mut RecvStream, code: u32, finished: bool) {
        let want = VarInt::from_u32(code);
        let mut buf = [0u8; 16];
        match timed(recv.read(&mut buf)).await {
            Err(ReadError::Reset(got)) => assert_eq!(got, want),
            other => panic!("expected a reset with {code}, got {other:?}"),
        }
        match timed(send.stopped()).await.unwrap() {
            Some(got) => assert_eq!(got, want),
            None => assert!(finished, "not stopped with {code}"),
        }
    }

    async fn assert_reset(send: &mut SendStream, recv: &mut RecvStream, code: u32) {
        assert_reset_as(send, recv, code, false).await
    }

    /// A SYNC stream carrying `then` is reset with `code`; the guest then
    /// closes its side (a refused stream counts against its streams until
    /// it does).
    async fn refused(c: &GuestConn, then: &[u8], finish: bool, code: u32) {
        let (mut send, mut recv) = open_sync(c, then).await;
        if finish {
            send.finish().unwrap();
        }
        assert_reset_as(&mut send, &mut recv, code, finish).await;
    }

    /// One request, one answer.
    async fn ask_sync(c: &GuestConn, r: &SyncReq) -> SyncResp {
        let (resp, rest) = ask_sync_body(c, r).await;
        // Nothing follows anything but a pack.
        if !matches!(resp, SyncResp::Pack { .. }) {
            assert_eq!(rest, b"");
        }
        resp
    }

    /// One request: the answer and every byte after it.
    async fn ask_sync_body(c: &GuestConn, r: &SyncReq) -> (SyncResp, Vec<u8>) {
        let (mut send, mut recv) = open_sync(c, &req(r)).await;
        send.finish().unwrap();
        let resp: SyncResp = timed(coroh_proto::codec::read_frame(&mut recv)).await.unwrap().unwrap();
        assert_eq!(resp.check(), Ok(()));
        let rest = timed(recv.read_to_end(64 * 1024 * 1024)).await.unwrap();
        (resp, rest)
    }

    fn ops() -> [SyncReq; 4] {
        [
            SyncReq::Info,
            SyncReq::Status,
            SyncReq::Diff { path: Some(b"../etc/passwd".to_vec()) },
            SyncReq::Fetch { haves: vec![[1; 20]], uncommitted: true },
        ]
    }

    /// Plan 2.4 (5): before admission nothing is read. The reset comes at
    /// once with `STREAM_REFUSED`; a host that read first would wait out
    /// the request timeout and answer `SYNC_TIMEOUT`.
    #[tokio::test]
    async fn a_waiting_guest_is_refused_before_its_request_is_read() {
        let h = room().await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        let (c, _pair) = ask(&h, 1).await;
        let start = Instant::now();
        refused(&c, &[], false, STREAM_REFUSED).await;
        assert!(start.elapsed() < sync::REQUEST_TIMEOUT / 2, "{:?}", start.elapsed());
        refused(&c, &req(&SyncReq::Status), true, STREAM_REFUSED).await;
        h.shutdown().await;
    }

    #[tokio::test]
    async fn nothing_shared_means_refused_unread() {
        let h = room().await;
        let c = joined(&h, 1).await;
        let start = Instant::now();
        refused(&c, &[], false, STREAM_REFUSED).await;
        assert!(start.elapsed() < sync::REQUEST_TIMEOUT / 2, "{:?}", start.elapsed());
        // Shared, then not: refused again.
        set_grant(&h, COMMITS).await.unwrap();
        assert_eq!(ask_sync(&c, &SyncReq::Info).await, SyncResp::Refused(SyncRefusal::Unavailable));
        set_grant(&h, CodeGrant::NONE).await.unwrap();
        refused(&c, &req(&SyncReq::Info), true, STREAM_REFUSED).await;
        h.shutdown().await;
    }

    /// No repository behind the wire yet: what the grant covers is
    /// `unavailable`, the rest `not_granted`.
    #[tokio::test]
    async fn every_op_is_refused_by_what_the_grant_covers() {
        let h = room().await;
        for (seed, g, want) in [
            (1, CodeGrant::ALL, [true, true, true, true]),
            (2, COMMITS, [true, false, false, true]),
            (3, UNCOMMITTED, [false, true, true, false]),
        ] {
            // A guest per grant: each has its own rate.
            let c = joined(&h, seed).await;
            set_grant(&h, g).await.unwrap();
            for (op, covered) in ops().iter().zip(want) {
                let refusal = if covered { SyncRefusal::Unavailable } else { SyncRefusal::NotGranted };
                assert_eq!(ask_sync(&c, op).await, SyncResp::Refused(refusal), "{g:?} {op:?}");
            }
        }
        h.shutdown().await;
    }

    #[tokio::test]
    async fn a_guest_hears_the_grant() {
        let h = room().await;
        let mut c = joined(&h, 1).await;
        set_grant(&h, UNCOMMITTED).await.unwrap();
        loop {
            match timed(c.rx.recv()).await.unwrap().unwrap() {
                HostMsg::Code { grant, head, branch } => {
                    assert_eq!((grant, head, branch.as_str()), (UNCOMMITTED, None, ""));
                    break;
                }
                _ => continue,
            }
        }
        h.shutdown().await;
    }

    #[tokio::test]
    async fn a_second_concurrent_stream_is_busy() {
        let h = room().await;
        let c = joined(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        // The first waits for its request.
        let (mut first_tx, mut first_rx) = open_sync(&c, &[]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (mut send, mut recv) = open_sync(&c, &req(&SyncReq::Status)).await;
        assert_reset(&mut send, &mut recv, SYNC_BUSY).await;
        // The first still works.
        first_tx.write_all(&req(&SyncReq::Status)).await.unwrap();
        first_tx.finish().unwrap();
        let resp: SyncResp = timed(coroh_proto::codec::read_frame(&mut first_rx)).await.unwrap().unwrap();
        assert_eq!(resp, SyncResp::Refused(SyncRefusal::Unavailable));
        h.shutdown().await;
    }

    /// One SYNC stream per guest, not per connection: a second instance
    /// (endpoint) of one identity is busy while the first has one open, and
    /// served once it has finished.
    #[tokio::test]
    async fn a_second_instance_of_one_guest_is_busy() {
        let h = room().await;
        let a = joined(&h, 1).await;
        let b = instance(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        let (mut first_tx, mut first_rx) = open_sync(&a, &[]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (mut send, mut recv) = open_sync(&b, &req(&SyncReq::Status)).await;
        assert_reset(&mut send, &mut recv, SYNC_BUSY).await;
        // Another identity is not held up.
        let other = joined(&h, 2).await;
        assert_eq!(ask_sync(&other, &SyncReq::Status).await, SyncResp::Refused(SyncRefusal::Unavailable));
        // The first finishes; then the second instance is served.
        first_tx.write_all(&req(&SyncReq::Status)).await.unwrap();
        first_tx.finish().unwrap();
        let resp: SyncResp = timed(coroh_proto::codec::read_frame(&mut first_rx)).await.unwrap().unwrap();
        assert_eq!(resp, SyncResp::Refused(SyncRefusal::Unavailable));
        assert_eq!(timed(first_rx.read_to_end(1024)).await.unwrap(), b"");
        assert_eq!(ask_sync(&b, &SyncReq::Status).await, SyncResp::Refused(SyncRefusal::Unavailable));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn streams_are_rate_limited_per_identity() {
        let h = room().await;
        let c = joined(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        let mut answered = 0;
        loop {
            // Not finished, so a refusal also stops our sending half.
            let (send, mut recv) = open_sync(&c, &req(&SyncReq::Status)).await;
            match timed(coroh_proto::codec::read_frame::<SyncResp, _>(&mut recv)).await {
                Ok(Some(_)) => answered += 1,
                other => {
                    let code = timed(send.stopped()).await.unwrap();
                    assert_eq!(code, Some(VarInt::from_u32(SYNC_RATE)), "after {answered}: {other:?}");
                    break;
                }
            }
            assert!(answered <= 2 * sync::RATE_BURST, "no rate limit after {answered}");
        }
        assert!(answered >= sync::RATE_BURST, "only {answered} before the limit");
        // Another identity has its own bucket.
        let other = joined(&h, 2).await;
        assert_eq!(ask_sync(&other, &SyncReq::Status).await, SyncResp::Refused(SyncRefusal::Unavailable));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn oversize_garbled_or_out_of_bounds_requests_are_refused() {
        let h = room().await;
        let c = joined(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        // A length past REQ_MAX: refused before the body is read.
        let too_long = ((sync::REQ_MAX + 1) as u32).to_be_bytes();
        refused(&c, &too_long, false, SYNC_BAD_REQUEST).await;
        // Not a request.
        refused(&c, &[0, 0, 0, 2, 0xff, 0xff], false, SYNC_BAD_REQUEST).await;
        // Decodes, but past a bound.
        let many = SyncReq::Fetch { haves: vec![[0; 20]; sync::HAVES_MAX + 1], uncommitted: false };
        refused(&c, &req(&many), false, SYNC_BAD_REQUEST).await;
        let nul = SyncReq::Diff { path: Some(b"a\0b".to_vec()) };
        refused(&c, &req(&nul), false, SYNC_BAD_REQUEST).await;
        // Finished with no request at all.
        refused(&c, &[], true, SYNC_BAD_REQUEST).await;
        // The guest is still served.
        assert_eq!(ask_sync(&c, &SyncReq::Info).await, SyncResp::Refused(SyncRefusal::Unavailable));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn a_request_that_never_arrives_times_out() {
        let wait = Duration::from_millis(500);
        let h = room_with(false, HashSet::new(), wait).await;
        let c = joined(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        let start = Instant::now();
        // Half a request, then nothing.
        let (mut send, mut recv) = open_sync(&c, &[0, 0, 0, 9, 3]).await;
        assert_reset(&mut send, &mut recv, SYNC_TIMEOUT).await;
        assert!(start.elapsed() >= wait, "{:?}", start.elapsed());
        h.shutdown().await;
    }

    #[tokio::test]
    async fn turning_the_grant_off_resets_an_open_stream() {
        let h = room().await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        let (mut send, mut recv) = open_sync(&c, &[]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        set_grant(&h, CodeGrant::NONE).await.unwrap();
        assert_reset(&mut send, &mut recv, SYNC_REVOKED).await;
        h.shutdown().await;
    }

    /// Plan 2.4 (4): a room with a join code or an allow list refuses to
    /// turn code sharing on.
    #[tokio::test]
    async fn rooms_anyone_can_enter_refuse_the_grant() {
        let h = room_with(true, HashSet::new(), sync::REQUEST_TIMEOUT).await;
        assert_eq!(set_grant(&h, COMMITS).await, Err(HostActionError::OpenRoom));
        assert_eq!(set_grant(&h, CodeGrant::NONE).await, Ok(()));
        h.shutdown().await;
        let allow = HashSet::from([SigningKey::from_bytes(&[9; 32]).identity()]);
        let h = room_with(false, allow, sync::REQUEST_TIMEOUT).await;
        assert_eq!(set_grant(&h, UNCOMMITTED).await, Err(HostActionError::OpenRoom));
        h.shutdown().await;
        let h = room().await;
        assert_eq!(set_grant(&h, CodeGrant::ALL).await, Ok(()));
        h.shutdown().await;
    }

    /// A stand-in repository: fixed answers after `delay`, counting calls
    /// and answers dropped before they were made. `Fetch` answers a `Pack`
    /// whose body is `pack_len` bytes of 0xab written on a blocking thread
    /// (dropped part way without finishing when `pack_fails`), with a
    /// snapshot when `wip`.
    struct Fake {
        delay: Duration,
        calls: AtomicUsize,
        dropped: Arc<AtomicUsize>,
        info: SyncResp,
        pack_len: usize,
        pack_fails: bool,
        wip: bool,
        /// Pack writers that returned, and those that found their stop
        /// flag set when they did.
        writers_ended: Arc<AtomicUsize>,
        writers_stopped: Arc<AtomicUsize>,
        /// Bodies handed whole to the stream.
        done: Arc<AtomicUsize>,
    }

    impl Fake {
        fn new(delay: Duration) -> Arc<Fake> {
            Arc::new(Fake::plain(delay))
        }

        fn plain(delay: Duration) -> Fake {
            let info = SyncResp::Info { head: [1; 20], branch: "main".into(), roots: vec![], ancestors: vec![] };
            Fake {
                delay,
                calls: AtomicUsize::new(0),
                dropped: Default::default(),
                info,
                pack_len: 1000,
                pack_fails: false,
                wip: false,
                writers_ended: Default::default(),
                writers_stopped: Default::default(),
                done: Default::default(),
            }
        }

        fn packing(len: usize, fails: bool, wip: bool) -> Arc<Fake> {
            Arc::new(Fake { pack_len: len, pack_fails: fails, wip, ..Fake::plain(Duration::ZERO) })
        }

        fn pack(&self) -> Answer {
            let stop = Arc::new(AtomicBool::new(false));
            let (body, mut out) = Body::channel(stop.clone());
            let (len, fails) = (self.pack_len, self.pack_fails);
            let (ended, stopped) = (self.writers_ended.clone(), self.writers_stopped.clone());
            tokio::task::spawn_blocking(move || {
                let chunk = vec![0xab; 4096];
                let mut left = len;
                let mut ok = true;
                while left > 0 {
                    let k = left.min(chunk.len());
                    if std::io::Write::write_all(&mut out, &chunk[..k]).is_err() {
                        ok = false;
                        break;
                    }
                    left -= k;
                }
                if ok && !fails {
                    let _ = out.finish();
                }
                if stop.load(Ordering::SeqCst) {
                    stopped.fetch_add(1, Ordering::SeqCst);
                }
                ended.fetch_add(1, Ordering::SeqCst);
            });
            let done = self.done.clone();
            Answer {
                resp: SyncResp::Pack { tip: [1; 20], wip: self.wip.then_some([2; 20]), objects: 1 },
                body: Some(body.on_done(move || {
                    done.fetch_add(1, Ordering::SeqCst);
                })),
            }
        }
    }

    struct CountDrop(Arc<AtomicUsize>, bool);

    impl Drop for CountDrop {
        fn drop(&mut self) {
            if !self.1 {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    impl SyncServer for Fake {
        fn answer(self: Arc<Self>, _guest: IdentityId, req: SyncReq, _grant: watch::Receiver<CodeGrant>) -> SyncAnswer {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let mut guard = CountDrop(self.dropped.clone(), false);
                tokio::time::sleep(self.delay).await;
                guard.1 = true;
                match req {
                    SyncReq::Info => self.info.clone().into(),
                    SyncReq::Status => SyncResp::Status { entries: vec![], truncated: false }.into(),
                    SyncReq::Diff { .. } => {
                        SyncResp::Diff { text: "d".into(), truncated: false, binary: vec![], left_out: vec![] }.into()
                    }
                    SyncReq::Fetch { .. } => self.pack(),
                }
            })
        }
    }

    async fn serving(fake: &Arc<Fake>) -> HostHandle {
        let server: Arc<dyn SyncServer> = fake.clone();
        room_serving(false, HashSet::new(), sync::REQUEST_TIMEOUT, Some(server)).await
    }

    /// What the grant doesn't cover is `not_granted` and never reaches the
    /// repository; what it covers is the repository's answer.
    #[tokio::test]
    async fn only_granted_ops_reach_the_server() {
        let fake = Fake::new(Duration::ZERO);
        let h = serving(&fake).await;
        let mut covered_count = 0;
        for (seed, g, want) in [
            (1, COMMITS, [true, false, false, true]),
            (2, UNCOMMITTED, [false, true, true, false]),
            (3, CodeGrant::ALL, [true, true, true, true]),
        ] {
            let c = joined(&h, seed).await;
            set_grant(&h, g).await.unwrap();
            for (op, covered) in ops().iter().zip(want) {
                let got = ask_sync(&c, op).await;
                if covered {
                    covered_count += 1;
                    assert!(got != SyncResp::Refused(SyncRefusal::NotGranted), "{g:?} {op:?}: {got:?}");
                } else {
                    assert_eq!(got, SyncResp::Refused(SyncRefusal::NotGranted), "{g:?} {op:?}");
                }
            }
        }
        assert_eq!(fake.calls.load(Ordering::SeqCst), covered_count);
        h.shutdown().await;
    }

    /// Narrowing the grant so it no longer covers the op while the answer
    /// is being made resets the stream and drops the answer; narrowing to a
    /// grant that still covers it does not.
    #[tokio::test]
    async fn narrowing_the_grant_mid_answer_resets_the_stream() {
        let fake = Fake::new(Duration::from_millis(800));
        let h = serving(&fake).await;
        let c = joined(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        let (mut send, mut recv) = open_sync(&c, &req(&SyncReq::Diff { path: None })).await;
        send.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        set_grant(&h, COMMITS).await.unwrap();
        assert_reset_as(&mut send, &mut recv, SYNC_REVOKED, true).await;
        assert_eq!(fake.dropped.load(Ordering::SeqCst), 1, "the answer was not dropped");

        let (mut send, mut recv) = open_sync(&c, &req(&SyncReq::Info)).await;
        send.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        set_grant(&h, COMMITS).await.unwrap();
        let resp: SyncResp = timed(coroh_proto::codec::read_frame(&mut recv)).await.unwrap().unwrap();
        assert_eq!(resp, fake.info);
        h.shutdown().await;
    }

    /// An answer past the protocol's bounds is never sent.
    #[tokio::test]
    async fn an_answer_out_of_bounds_is_not_sent() {
        let mut fake = Fake::new(Duration::ZERO);
        Arc::get_mut(&mut fake).unwrap().info =
            SyncResp::Info { head: [1; 20], branch: "main".into(), roots: vec![[2; 20]; 9], ancestors: vec![] };
        let h = serving(&fake).await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        assert_eq!(ask_sync(&c, &SyncReq::Info).await, SyncResp::Refused(SyncRefusal::Unavailable));
        h.shutdown().await;
    }

    /// Wait for `n` to reach `want` (a blocking thread finishing).
    async fn reaches(n: &AtomicUsize, want: usize) {
        let deadline = Instant::now() + T;
        while n.load(Ordering::SeqCst) < want {
            assert!(Instant::now() < deadline, "stuck at {}", n.load(Ordering::SeqCst));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A fetch the guest reads the header of and then stops reading: the
    /// stream, and the pack's header.
    async fn stalled_fetch(c: &GuestConn, uncommitted: bool) -> (SendStream, RecvStream, SyncResp) {
        let (mut send, mut recv) = open_sync(c, &req(&SyncReq::Fetch { haves: vec![], uncommitted })).await;
        send.finish().unwrap();
        let resp: SyncResp = timed(coroh_proto::codec::read_frame(&mut recv)).await.unwrap().unwrap();
        assert!(matches!(resp, SyncResp::Pack { .. }), "{resp:?}");
        // Long enough for the host to fill the stream's window and block.
        tokio::time::sleep(Duration::from_millis(300)).await;
        (send, recv, resp)
    }

    /// Read on until the stream ends: the code it was reset with, if it was.
    async fn reset_code(recv: &mut RecvStream) -> Option<u32> {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match timed(recv.read(&mut buf)).await {
                Ok(Some(_)) => continue,
                Ok(None) => return None,
                Err(ReadError::Reset(code)) => return Some(code.into_inner() as u32),
                Err(e) => panic!("the stream ended with {e:?}"),
            }
        }
    }

    /// A `Pack` header is followed by its body, then the end of the stream;
    /// the body's done hook runs once.
    #[tokio::test]
    async fn a_pack_body_follows_its_header() {
        let fake = Fake::packing(300 * 1024 + 7, false, false);
        let h = serving(&fake).await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        let (resp, rest) = ask_sync_body(&c, &SyncReq::Fetch { haves: vec![], uncommitted: false }).await;
        assert_eq!(resp, SyncResp::Pack { tip: [1; 20], wip: None, objects: 1 });
        assert_eq!(rest.len(), 300 * 1024 + 7);
        assert!(rest.iter().all(|b| *b == 0xab));
        reaches(&fake.done, 1).await;
        reaches(&fake.writers_ended, 1).await;
        h.shutdown().await;
    }

    /// Revoking mid-pack resets the stream and stops the pack writer, which
    /// was blocked on the guest. A pack with a snapshot needs `uncommitted`
    /// too: dropping just that level stops it.
    #[tokio::test]
    async fn revoking_mid_pack_resets_and_stops_the_writer() {
        for (seed, wip, narrowed) in [(1, false, UNCOMMITTED), (2, true, COMMITS)] {
            let fake = Fake::packing(32 * 1024 * 1024, false, wip);
            let h = serving(&fake).await;
            let c = joined(&h, seed).await;
            set_grant(&h, CodeGrant::ALL).await.unwrap();
            let (_send, mut recv, _) = stalled_fetch(&c, wip).await;
            assert_eq!(fake.writers_ended.load(Ordering::SeqCst), 0, "the writer is blocked on the guest");
            set_grant(&h, narrowed).await.unwrap();
            assert_eq!(reset_code(&mut recv).await, Some(SYNC_REVOKED), "wip {wip}");
            reaches(&fake.writers_ended, 1).await;
            assert_eq!(fake.writers_stopped.load(Ordering::SeqCst), 1);
            assert_eq!(fake.done.load(Ordering::SeqCst), 0);
            h.shutdown().await;
        }
        // Narrowed to a grant that still covers a pack with no snapshot:
        // it goes on to the end.
        let fake = Fake::packing(4 * 1024 * 1024, false, false);
        let h = serving(&fake).await;
        let c = joined(&h, 1).await;
        set_grant(&h, CodeGrant::ALL).await.unwrap();
        let (_send, mut recv, _) = stalled_fetch(&c, true).await;
        set_grant(&h, COMMITS).await.unwrap();
        assert_eq!(reset_code(&mut recv).await, None);
        reaches(&fake.done, 1).await;
        h.shutdown().await;
    }

    /// A guest kicked mid-pack: its stream is reset at once (not after the
    /// connection's close grace) and the writer stops.
    #[tokio::test]
    async fn a_kicked_guest_mid_pack_is_cut() {
        let fake = Fake::packing(32 * 1024 * 1024, false, false);
        let h = serving(&fake).await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        let (_send, mut recv, _) = stalled_fetch(&c, false).await;
        let start = Instant::now();
        act(&h, HostAction::Kick(c.me)).await.unwrap();
        reaches(&fake.writers_ended, 1).await;
        assert!(start.elapsed() < CLOSE_GRACE, "{:?}", start.elapsed());
        assert_eq!(fake.writers_stopped.load(Ordering::SeqCst), 1);
        // Reset, or the connection already closed under it.
        let mut buf = vec![0u8; 64 * 1024];
        let ended = loop {
            match timed(recv.read(&mut buf)).await {
                Ok(Some(_)) => continue,
                other => break other,
            }
        };
        assert!(
            matches!(ended, Err(ReadError::Reset(c)) if c == VarInt::from_u32(SYNC_REVOKED))
                || matches!(ended, Err(ReadError::ConnectionLost(_))),
            "{ended:?}"
        );
        h.shutdown().await;
    }

    /// The room ending mid-pack (daemon stop, lease) stops the writer.
    #[tokio::test]
    async fn the_room_ending_mid_pack_stops_the_writer() {
        let fake = Fake::packing(32 * 1024 * 1024, false, false);
        let h = serving(&fake).await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        let (_send, _recv, _) = stalled_fetch(&c, false).await;
        h.shutdown().await;
        reaches(&fake.writers_ended, 1).await;
        assert_eq!(fake.writers_stopped.load(Ordering::SeqCst), 1);
        assert_eq!(fake.done.load(Ordering::SeqCst), 0);
    }

    /// A guest that stops reading meets the idle bound: `SYNC_TIMEOUT`, and
    /// the writer stops.
    #[tokio::test]
    async fn a_stalled_reader_meets_the_idle_bound() {
        let fake = Fake::packing(32 * 1024 * 1024, false, false);
        let server: Arc<dyn SyncServer> = fake.clone();
        let idle = Duration::from_millis(400);
        let h = room_bounded(false, HashSet::new(), sync::REQUEST_TIMEOUT, Some(server), idle, u64::MAX).await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        let start = Instant::now();
        let (_send, mut recv, _) = stalled_fetch(&c, false).await;
        reaches(&fake.writers_ended, 1).await;
        assert!(start.elapsed() >= idle, "{:?}", start.elapsed());
        assert_eq!(fake.writers_stopped.load(Ordering::SeqCst), 1);
        assert_eq!(reset_code(&mut recv).await, Some(SYNC_TIMEOUT));
        h.shutdown().await;
    }

    /// A body past the byte cap, or one its maker abandons, ends with
    /// `SYNC_ABORTED` after the header.
    #[tokio::test]
    async fn a_pack_past_the_cap_or_abandoned_is_aborted() {
        for (seed, len, fails, cap) in [(1, 1024 * 1024, false, 200_000u64), (2, 100_000, true, u64::MAX)] {
            let fake = Fake::packing(len, fails, false);
            let server: Arc<dyn SyncServer> = fake.clone();
            let h = room_bounded(false, HashSet::new(), sync::REQUEST_TIMEOUT, Some(server), sync::IDLE, cap).await;
            let c = joined(&h, seed).await;
            set_grant(&h, COMMITS).await.unwrap();
            let (mut send, mut recv) = open_sync(&c, &req(&SyncReq::Fetch { haves: vec![], uncommitted: false })).await;
            send.finish().unwrap();
            // (A reset may overtake the header, so it is not read alone.)
            assert_eq!(reset_code(&mut recv).await, Some(SYNC_ABORTED), "{len} {fails} {cap}");
            reaches(&fake.writers_ended, 1).await;
            assert_eq!(fake.done.load(Ordering::SeqCst), 0);
            h.shutdown().await;
        }
    }

    /// A guest that reads a little now and then never meets the idle
    /// bound, but is cut once it takes the body more slowly than the
    /// minimum rate: `SYNC_TIMEOUT`, and the writer stops.
    #[tokio::test]
    async fn a_trickling_reader_meets_the_minimum_rate() {
        let fake = Fake::packing(64 * 1024 * 1024, false, false);
        let server: Arc<dyn SyncServer> = fake.clone();
        let idle = Duration::from_millis(500);
        let h = room_limited(false, HashSet::new(), sync::REQUEST_TIMEOUT, Some(server), idle, u64::MAX, 4 << 20).await;
        let c = joined(&h, 1).await;
        set_grant(&h, COMMITS).await.unwrap();
        let (mut send, mut recv) = open_sync(&c, &req(&SyncReq::Fetch { haves: vec![], uncommitted: false })).await;
        send.finish().unwrap();
        let resp: SyncResp = timed(coroh_proto::codec::read_frame(&mut recv)).await.unwrap().unwrap();
        assert!(matches!(resp, SyncResp::Pack { .. }), "{resp:?}");
        let start = Instant::now();
        // 8 KiB every 20 ms: a byte moves far more often than the idle
        // bound, at about a tenth of the minimum rate.
        let mut buf = vec![0u8; 8 * 1024];
        let code = loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            match timed(recv.read(&mut buf)).await {
                Ok(Some(_)) => assert!(start.elapsed() < Duration::from_secs(10), "still served after 10 s"),
                Ok(None) => panic!("the whole pack arrived"),
                Err(ReadError::Reset(code)) => break code,
                Err(e) => panic!("the stream ended with {e:?}"),
            }
        };
        assert_eq!(code, VarInt::from_u32(SYNC_TIMEOUT));
        reaches(&fake.writers_ended, 1).await;
        assert_eq!(fake.writers_stopped.load(Ordering::SeqCst), 1);
        assert_eq!(fake.done.load(Ordering::SeqCst), 0);
        h.shutdown().await;
    }

    #[test]
    fn the_minimum_rate_counts_after_its_grace() {
        let grace = Duration::from_secs(30);
        assert!(!too_slow(0, Duration::from_secs(30), grace, 1000));
        assert!(!too_slow(1000, Duration::from_secs(31), grace, 1000));
        assert!(too_slow(999, Duration::from_secs(31), grace, 1000));
        // No overflow at the extremes.
        assert!(too_slow(0, Duration::MAX, grace, u64::MAX));
        assert!(!too_slow(u64::MAX, Duration::MAX, grace, 0));
    }

    /// However large one write, a body hands it on in bounded pieces and
    /// holds only a few of them: the write returns once all but those have
    /// gone to the guest.
    #[tokio::test]
    async fn a_body_holds_a_bounded_number_of_bytes() {
        const LEN: usize = 4 * 1024 * 1024;
        let (mut body, mut out) = Body::channel(Arc::new(AtomicBool::new(false)));
        let returned = Arc::new(AtomicBool::new(false));
        let r = returned.clone();
        let writer = tokio::task::spawn_blocking(move || {
            std::io::Write::write_all(&mut out, &vec![7u8; LEN]).unwrap();
            r.store(true, Ordering::SeqCst);
            out.finish().unwrap();
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!returned.load(Ordering::SeqCst), "one large write was taken whole with nobody reading");
        let mut total = 0;
        loop {
            match timed(body.chunks.recv()).await {
                Some(Chunk::Bytes(b)) => {
                    assert!(b.len() <= BODY_CHUNK, "a piece of {}", b.len());
                    total += b.len();
                }
                Some(Chunk::End) => break,
                None => panic!("ended early"),
            }
        }
        assert_eq!(total, LEN);
        timed(writer).await.unwrap();
    }

    /// What a body keeps (a build's permit) goes when the body does.
    #[test]
    fn a_body_keeps_until_dropped() {
        let (body, _out) = Body::channel(Arc::new(AtomicBool::new(false)));
        let kept = Arc::new(());
        let body = body.keep(kept.clone());
        assert_eq!(Arc::strong_count(&kept), 2);
        drop(body);
        assert_eq!(Arc::strong_count(&kept), 1);
    }

    #[test]
    fn the_rate_is_a_burst_then_a_trickle() {
        let mut r = SyncRate::default();
        let a = IdentityId([1; 32]);
        for _ in 0..sync::RATE_BURST {
            assert!(r.take(a, 1000));
        }
        assert!(!r.take(a, 1000));
        assert!(r.take(IdentityId([2; 32]), 1000), "per identity");
        // 2 a second: one more after 500 ms.
        assert!(!r.take(a, 1499));
        assert!(r.take(a, 1500));
        assert!(!r.take(a, 1500));
        // Full again after long enough, never past the burst.
        for _ in 0..sync::RATE_BURST {
            assert!(r.take(a, 100_000));
        }
        assert!(!r.take(a, 100_000));
    }
}
