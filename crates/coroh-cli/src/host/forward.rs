//! Forward streams (protocol v10, port forwarding): the host's local end.
//!
//! A forward stream arrives from the endpoint ([`HostEndpoint::accept_fwd`],
//! kind byte read, nothing else) as [`LoopIn::Fwd`]. The room loop decides
//! before one request byte is read ([`let_fwd_in`]): the peer must be a
//! joined guest and the room must share at least one port (else
//! `STREAM_REFUSED`); the guest's identity must have fewer than
//! [`FWD_STREAMS_PER_GUEST`] forward streams open, from all of its
//! instances, from at most [`FWD_INSTANCES_PER_GUEST`] instances at once,
//! and the room fewer than [`FWD_STREAMS_PER_ROOM`] (else `FWD_BUSY`); and the identity must be within the backstop rate
//! ([`FWD_RATE_BURST`], [`FWD_RATE_PER_SEC`]; else `FWD_RATE`). The guest
//! paces its own opens well under that rate, so a well-behaved guest never
//! meets it.
//!
//! Then a task serves the stream ([`serve_fwd`]): it reads the request
//! (at most [`FWD_REQ_MAX`] bytes, within [`FwdLimits::request_timeout`];
//! else `FWD_BAD_REQUEST` or `FWD_TIMEOUT`), checks that the port is on the
//! room's list *now* (else `FWD_NOT_SHARED`: a port that isn't shared is
//! never connected to), connects to the port's loopback (else
//! `FWD_CONNECT`; within [`FwdLimits::connect_timeout`]), writes
//! [`FWD_OPEN`] (within the same bound again, else `FWD_TIMEOUT`: a guest
//! that never gives the answer stream credit holds nothing), and copies
//! bytes both ways, a half-close passing through (the guest finishing its
//! side shuts down the TCP write half; the server's end of file finishes
//! the stream). A stream with no byte moving either way for
//! [`FwdLimits::idle`] is reset with `FWD_TIMEOUT`; the TCP connection
//! failing after the open resets it with `FWD_CONNECT`.
//!
//! Which loopback. Each shared port keeps to one family, the address the
//! host consented to: the one the daemon's share found answering
//! ([`FwdShared::consent`], fixed before the port is on the list), or, for
//! a share made without that check, the first a stream found answering
//! ([`connect_loopback`]: `127.0.0.1`, then `::1`). Every later stream
//! connects to that address only ([`connect_to`]), never a name and never
//! another address: a server that comes up on the other family of the same
//! number later (another local user's, say) is never reached, and once the
//! consented one is gone the stream is `FWD_CONNECT` and the port shows
//! nothing listening until the host shares it again.
//!
//! Cuts. The room loop publishes its port list on a watch channel after
//! every input, next to the grant and the joined members, and marks a
//! port's counters stopped as it drops them ([`FwdShared::track`]; a share
//! again makes new ones). From spawn on, in every phase (request read,
//! connect, the answer's write, the copy), the task watches its port
//! leaving the list (the list emptying, before the request names a port),
//! its port's counters being stopped (a stop the watch's latest value no
//! longer shows, because a share of the same port followed it), its peer
//! leaving the joined members, and either sender going away (the room
//! ended). Any of them resets the stream with `FWD_REVOKED` and drops the
//! TCP socket at once, without waiting for a kicked guest's connection to
//! close. The host's cut is the authority: a guest that ignores a `Ports`
//! frame gains nothing.
//!
//! Counters ([`FwdShared`]): open streams per identity and per room (RAII
//! slots held by the serving task, so they come down when it ends, however
//! it ends), and per shared port the connections open, the bytes each way,
//! the address family it keeps to and whether the last connect found
//! anything listening. Each forwarded connection that opens is reported to
//! the room's [`FwdNotify`], if it has one (the host daemon's activity
//! notice), with the guest's identity and the port: never a byte of it.
//!
//! Forwarded bytes never pass through the room or any frame: socket to
//! stream and back, in this file only. This file and the guest's listener
//! are the only places coroh opens a TCP socket (`transport_only`), and
//! both name loopback literals only.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coroh_net::{FwdStream, HostEndpoint, STREAM_REFUSED};
use coroh_proto::forward::{
    FWD_BAD_REQUEST, FWD_BUSY, FWD_CONNECT, FWD_CONNECT_TIMEOUT, FWD_IDLE, FWD_NOT_SHARED, FWD_OPEN, FWD_RATE,
    FWD_RATE_BURST, FWD_RATE_PER_SEC, FWD_REQ_MAX, FWD_REQUEST_TIMEOUT, FWD_REVOKED, FWD_STREAMS_PER_GUEST,
    FWD_STREAMS_PER_ROOM, FWD_TIMEOUT,
};
use coroh_proto::{EndpointId, FwdReq, IdentityId};
use coroh_room::Room;
use iroh::endpoint::{RecvStream, SendStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::sync::{Mono, Rate, left};
use super::{Ctx, LoopIn};

/// At most this many instances (connections) of one identity hold forward
/// streams at once. What the host holds toward a guest is bounded per
/// connection ([`coroh_net::SEND_WINDOW`]) even if the guest advertises
/// huge windows and reads slowly, so this bounds it per identity: four
/// connections' worth, not one per forward stream.
pub(crate) const FWD_INSTANCES_PER_GUEST: usize = 4;

/// Each direction of a forwarded connection copies through a buffer of
/// this size: what the host holds of one stream beyond the stream's
/// flow-control window.
const COPY_BUF: usize = 16 * 1024;

/// The time bounds of one forward stream.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FwdLimits {
    /// For the request, after the kind byte.
    pub request_timeout: Duration,
    /// For the loopback connect, and again for writing the answer.
    pub connect_timeout: Duration,
    /// With no byte moving either way.
    pub idle: Duration,
}

impl FwdLimits {
    /// The protocol's values.
    pub(crate) const DEFAULT: FwdLimits =
        FwdLimits { request_timeout: FWD_REQUEST_TIMEOUT, connect_timeout: FWD_CONNECT_TIMEOUT, idle: FWD_IDLE };
}

/// Which loopback answered a connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    /// `127.0.0.1`.
    V4,
    /// `::1`.
    V6,
}

impl Family {
    /// The loopback literal, as the consent and the host's state show it.
    pub(crate) fn address(self) -> &'static str {
        match self {
            Family::V4 => "127.0.0.1",
            Family::V6 => "::1",
        }
    }

    fn code(self) -> u8 {
        match self {
            Family::V4 => 4,
            Family::V6 => 6,
        }
    }

    fn from_code(c: u8) -> Option<Family> {
        match c {
            4 => Some(Family::V4),
            6 => Some(Family::V6),
            _ => None,
        }
    }
}

/// `port` on `family`'s loopback: the only addresses coroh's local ends
/// connect to or listen on (`transport_only` holds them to it).
pub(crate) fn loopback(family: Family, port: u16) -> SocketAddr {
    match family {
        Family::V4 => SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
        Family::V6 => SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port),
    }
}

/// Connect to `port` on `family`'s loopback, and nothing else.
pub(crate) async fn connect_to(family: Family, port: u16) -> std::io::Result<TcpStream> {
    let tcp = TcpStream::connect(loopback(family, port)).await?;
    // Interactive traffic (websockets, keystrokes) goes out at once.
    let _ = tcp.set_nodelay(true);
    Ok(tcp)
}

/// Connect to `port` on this machine's loopback: `127.0.0.1` first, then
/// `::1`, always in that order, never a name and never another address.
/// The error is the `127.0.0.1` one when both fail.
pub(crate) async fn connect_loopback(port: u16) -> std::io::Result<(TcpStream, Family)> {
    match connect_to(Family::V4, port).await {
        Ok(s) => Ok((s, Family::V4)),
        Err(e4) => match connect_to(Family::V6, port).await {
            Ok(s) => Ok((s, Family::V6)),
            Err(_) => Err(e4),
        },
    }
}

/// Whether anything listens on `port` on this machine's loopback, and on
/// which family: a [`connect_loopback`] (the same order the forward streams
/// use), bounded by `within`, and the connection dropped at once.
pub(crate) async fn probe_loopback(port: u16, within: Duration) -> Option<Family> {
    match tokio::time::timeout(within, connect_loopback(port)).await {
        Ok(Ok((_tcp, family))) => Some(family),
        _ => None,
    }
}

/// Told of each forwarded connection that opens: the guest's identity and
/// the port. Called on the serving task; it must not block.
pub(crate) type FwdNotify = Arc<dyn Fn(IdentityId, u16) + Send + Sync>;

// ---------------------------------------------------------------- counters

/// The room's forward counters, shared by the room loop and the serving
/// tasks.
#[derive(Default)]
pub(crate) struct FwdShared {
    counts: Mutex<Counts>,
    /// One entry per shared port, kept in step with the room's list.
    ports: Mutex<BTreeMap<u16, Arc<PortStats>>>,
    /// The family a share about to be made consented to, by port: taken
    /// into the port's entry when the room adds it ([`FwdShared::consent`]).
    consented: Mutex<HashMap<u16, Family>>,
    /// Identities the room has admitted and not kicked, online or not:
    /// who gets a shared port. Kept by the room loop.
    audience: AtomicUsize,
}

/// Open forward streams: the room's, each identity's, and each identity's
/// by instance.
#[derive(Default)]
struct Counts {
    room: usize,
    by_identity: HashMap<IdentityId, usize>,
    instances: HashMap<IdentityId, HashMap<EndpointId, usize>>,
}

/// One shared port's counters.
#[derive(Default)]
pub(crate) struct PortStats {
    /// Forwarded connections open now (loopback connect made, not ended).
    open: AtomicUsize,
    /// Bytes from guests to the host's server.
    bytes_in: AtomicU64,
    /// Bytes from the host's server to guests.
    bytes_out: AtomicU64,
    /// [`Family::code`] of the loopback this share keeps to (module doc);
    /// 0 before it has one. Set once, never changed.
    family: AtomicU8,
    /// What the last connect (or the share's check) found: 0 before one,
    /// [`LISTENING`] or [`NOT_LISTENING`].
    listening: AtomicU8,
    /// Becomes `true` when the port leaves the list. An entry is never
    /// reused (a share again makes a new one), so a stream holding it sees
    /// the stop even if a share of the same port follows before it looks.
    stopped: watch::Sender<bool>,
}

const LISTENING: u8 = 1;
const NOT_LISTENING: u8 = 2;

impl PortStats {
    /// The family this share keeps to, if it has one yet.
    fn family(&self) -> Option<Family> {
        Family::from_code(self.family.load(Ordering::SeqCst))
    }

    /// Keep to `f` unless the share keeps to a family already; the family
    /// it keeps to now.
    fn keep_to(&self, f: Family) -> Family {
        match self.family.compare_exchange(0, f.code(), Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => f,
            Err(had) => Family::from_code(had).unwrap_or(f),
        }
    }

    /// Whether the last connect found a server.
    fn found(&self, listening: bool) {
        self.listening.store(if listening { LISTENING } else { NOT_LISTENING }, Ordering::SeqCst);
    }
}

/// A shared port's counters at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PortCounts {
    pub open: usize,
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// The family the share keeps to (`None` before it has one).
    pub family: Option<Family>,
    /// Whether the last connect found a server (`None` before one).
    pub listening: Option<bool>,
}

impl FwdShared {
    fn lock_counts(&self) -> std::sync::MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_ports(&self) -> std::sync::MutexGuard<'_, BTreeMap<u16, Arc<PortStats>>> {
        self.ports.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take a stream slot for `identity`'s instance `peer`, unless the
    /// identity, its instances or the room is at its cap.
    fn take(self: &Arc<Self>, identity: IdentityId, peer: EndpointId) -> Option<FwdSlot> {
        let mut c = self.lock_counts();
        let mine = c.by_identity.get(&identity).copied().unwrap_or(0);
        let new_instance = c
            .instances
            .get(&identity)
            .map_or(Some(0), |m| (!m.contains_key(&peer)).then_some(m.len()));
        if mine >= FWD_STREAMS_PER_GUEST
            || c.room >= FWD_STREAMS_PER_ROOM
            || new_instance.is_some_and(|n| n >= FWD_INSTANCES_PER_GUEST)
        {
            return None;
        }
        c.room += 1;
        c.by_identity.insert(identity, mine + 1);
        *c.instances.entry(identity).or_default().entry(peer).or_default() += 1;
        Some(FwdSlot { shared: self.clone(), identity, peer })
    }

    /// Keep one counter entry per port on `listed`: a new port starts at
    /// zero (keeping to the family its share consented to, if any), a
    /// stopped one is marked stopped and forgotten.
    pub(super) fn track(&self, listed: &BTreeSet<u16>) {
        let mut ports = self.lock_ports();
        ports.retain(|p, s| {
            let keep = listed.contains(p);
            if !keep {
                s.stopped.send_replace(true);
            }
            keep
        });
        for p in listed {
            ports.entry(*p).or_insert_with(|| {
                let s = PortStats::default();
                let consented = self.consented.lock().unwrap_or_else(|e| e.into_inner()).remove(p);
                if let Some(f) = consented {
                    s.keep_to(f);
                    s.found(true);
                }
                Arc::new(s)
            });
        }
    }

    /// The share about to be made of `port` consented to `family`: the
    /// port keeps to it from the moment it is on the list, before any
    /// stream can connect. Call before the room's `SharePort`; take it back
    /// with [`FwdShared::withdraw`] if the room refuses.
    pub(crate) fn consent(&self, port: u16, family: Family) {
        self.consented.lock().unwrap_or_else(|e| e.into_inner()).insert(port, family);
    }

    /// Forget a consent the room did not act on.
    pub(crate) fn withdraw(&self, port: u16) {
        self.consented.lock().unwrap_or_else(|e| e.into_inner()).remove(&port);
    }

    /// Identities the room has admitted and not kicked, online or not.
    pub(crate) fn audience(&self) -> usize {
        self.audience.load(Ordering::SeqCst)
    }

    pub(super) fn set_audience(&self, n: usize) {
        self.audience.store(n, Ordering::SeqCst);
    }

    fn port(&self, port: u16) -> Option<Arc<PortStats>> {
        self.lock_ports().get(&port).cloned()
    }

    /// The room's shared ports, ascending. The room loop keeps this in step
    /// with the room's list before it answers the action that changed it.
    pub(crate) fn listed(&self) -> Vec<u16> {
        self.lock_ports().keys().copied().collect()
    }

    /// A shared port's counters (`None`: the port isn't shared).
    pub(crate) fn counts(&self, port: u16) -> Option<PortCounts> {
        self.port(port).map(|s| PortCounts {
            open: s.open.load(Ordering::SeqCst),
            bytes_in: s.bytes_in.load(Ordering::SeqCst),
            bytes_out: s.bytes_out.load(Ordering::SeqCst),
            family: Family::from_code(s.family.load(Ordering::SeqCst)),
            listening: match s.listening.load(Ordering::SeqCst) {
                LISTENING => Some(true),
                NOT_LISTENING => Some(false),
                _ => None,
            },
        })
    }

    /// Record what a check outside the forward streams found on a shared
    /// port (the share's own connect). A port that isn't shared is left
    /// alone; the family a share keeps to never changes.
    pub(crate) fn note(&self, port: u16, family: Option<Family>) {
        if let Some(s) = self.port(port) {
            if let Some(f) = family {
                s.keep_to(f);
            }
            s.found(family.is_some());
        }
    }
}

#[cfg_attr(not(test), allow(dead_code, reason = "only tests read the stream counts"))]
impl FwdShared {
    /// Forward streams open in the room, all guests together.
    pub(crate) fn streams(&self) -> usize {
        self.lock_counts().room
    }

    /// Forward streams `identity` has open, from all of its instances.
    pub(crate) fn streams_of(&self, identity: IdentityId) -> usize {
        self.lock_counts().by_identity.get(&identity).copied().unwrap_or(0)
    }
}

/// One forward stream's place in the per-identity and per-room counts;
/// given back when dropped.
pub(super) struct FwdSlot {
    shared: Arc<FwdShared>,
    identity: IdentityId,
    peer: EndpointId,
}

impl Drop for FwdSlot {
    fn drop(&mut self) {
        let mut c = self.shared.lock_counts();
        c.room = c.room.saturating_sub(1);
        if let Some(n) = c.by_identity.get_mut(&self.identity) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                c.by_identity.remove(&self.identity);
            }
        }
        if let Some(m) = c.instances.get_mut(&self.identity) {
            if let Some(n) = m.get_mut(&self.peer) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.peer);
                }
            }
            if m.is_empty() {
                c.instances.remove(&self.identity);
            }
        }
    }
}

/// One open forwarded connection in its port's count; given back when
/// dropped.
struct OpenConn(Arc<PortStats>);

impl OpenConn {
    fn new(stats: Arc<PortStats>) -> OpenConn {
        stats.open.fetch_add(1, Ordering::SeqCst);
        OpenConn(stats)
    }
}

impl Drop for OpenConn {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Forward streams per identity, the host's backstop
/// ([`FWD_RATE_BURST`], refilled at [`FWD_RATE_PER_SEC`]).
pub(super) type FwdRate = Rate<FWD_RATE_BURST, FWD_RATE_PER_SEC>;

/// What the room loop keeps for forward streams.
pub(super) struct FwdCtx {
    pub(super) shared: Arc<FwdShared>,
    pub(super) rate: FwdRate,
    pub(super) limits: FwdLimits,
    pub(super) notify: Option<FwdNotify>,
}

// ---------------------------------------------------------------- streams

/// Hand the endpoint's forward streams to the room loop.
pub(super) async fn fwd_accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>) {
    while let Some(stream) = endpoint.accept_fwd().await {
        if let Err(mpsc::error::SendError(LoopIn::Fwd(s))) = loop_tx.send(LoopIn::Fwd(stream)) {
            s.refuse(STREAM_REFUSED);
            break;
        }
    }
}

/// The checks made before a forward stream's request is read (module
/// docs).
pub(super) fn let_fwd_in(room: &Room, stream: FwdStream, ctx: &mut Ctx) {
    let peer = stream.peer;
    let Some(identity) = room.guest_identity(peer) else {
        tracing::debug!(%peer, "forward stream from someone not in the room");
        return stream.refuse(STREAM_REFUSED);
    };
    if room.ports().is_empty() {
        tracing::debug!(%peer, "forward stream while no port is shared");
        return stream.refuse(STREAM_REFUSED);
    }
    let Some(slot) = ctx.fwd.shared.take(identity, peer) else {
        tracing::debug!(%peer, "forward stream past the guest's, its instances' or the room's cap");
        return stream.refuse(FWD_BUSY);
    };
    if !ctx.fwd.rate.take(identity, Mono::now()) {
        tracing::debug!(%peer, "forward stream over the backstop rate");
        return stream.refuse(FWD_RATE);
    }
    let w = FwdWatch { ports: ctx.ports.subscribe(), joined: ctx.joined.subscribe(), stopped: None };
    let told = ctx.fwd.notify.clone().map(|f| (f, identity));
    tokio::spawn(serve_fwd(stream, slot, w, ctx.fwd.limits, ctx.fwd.shared.clone(), told));
}

/// What a forward stream being served watches.
struct FwdWatch {
    ports: watch::Receiver<Arc<BTreeSet<u16>>>,
    joined: watch::Receiver<Arc<HashSet<EndpointId>>>,
    /// Its port's counters being stopped, once the request names the port.
    stopped: Option<watch::Receiver<bool>>,
}

/// Returns once `port` is off the list (`None`: once the list is empty),
/// or the room loop is gone.
async fn unlisted(ports: &mut watch::Receiver<Arc<BTreeSet<u16>>>, port: Option<u16>) {
    loop {
        let gone = {
            let now = ports.borrow_and_update();
            match port {
                Some(p) => !now.contains(&p),
                None => now.is_empty(),
            }
        };
        if gone || ports.changed().await.is_err() {
            return;
        }
    }
}

/// Returns once the port's counters are marked stopped (never, before the
/// request names a port).
async fn stopped(s: &mut Option<watch::Receiver<bool>>) {
    match s {
        Some(rx) => {
            let _ = rx.wait_for(|stopped| *stopped).await;
        }
        None => std::future::pending().await,
    }
}

/// Returns once the stream may no longer go on: its port stopped (see
/// [`unlisted`] and [`stopped`]), its guest left, or the room ended.
async fn revoked(w: &mut FwdWatch, peer: EndpointId, port: Option<u16>) {
    let FwdWatch { ports, joined, stopped: s } = w;
    tokio::select! {
        () = unlisted(ports, port) => {}
        () = stopped(s) => {}
        () = left(joined, peer) => {}
    }
}

/// When the last byte moved, either way.
struct Activity {
    start: Instant,
    last_ms: AtomicU64,
}

impl Activity {
    fn new() -> Activity {
        Activity { start: Instant::now(), last_ms: AtomicU64::new(0) }
    }

    fn touch(&self) {
        self.last_ms.store(self.start.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// Returns once no byte has moved for `limit`.
    async fn idle(&self, limit: Duration) {
        loop {
            let seen = self.last_ms.load(Ordering::Relaxed);
            tokio::time::sleep_until(self.start + Duration::from_millis(seen) + limit).await;
            if self.last_ms.load(Ordering::Relaxed) == seen {
                return;
            }
        }
    }
}

/// How copying ended.
enum Copied {
    /// Both sides finished.
    Done,
    /// The guest reset or stopped the stream, or the connection is gone:
    /// the TCP connection is dropped.
    Gone,
    /// The host's TCP connection failed.
    Local,
}

/// Guest to server: stream bytes into the TCP write half; the stream's
/// finish shuts the write half down.
async fn up(recv: &mut RecvStream, tcp: &mut OwnedWriteHalf, act: &Activity, bytes: &AtomicU64) -> Result<(), Copied> {
    let mut buf = vec![0u8; COPY_BUF];
    loop {
        match recv.read(&mut buf).await {
            Ok(Some(n)) => {
                act.touch();
                tcp.write_all(&buf[..n]).await.map_err(|_| Copied::Local)?;
                bytes.fetch_add(n as u64, Ordering::Relaxed);
                act.touch();
            }
            Ok(None) => {
                tcp.shutdown().await.map_err(|_| Copied::Local)?;
                return Ok(());
            }
            Err(_) => return Err(Copied::Gone),
        }
    }
}

/// Server to guest: TCP bytes into the stream; the server's end of file
/// finishes the stream.
async fn down(tcp: &mut OwnedReadHalf, send: &mut SendStream, act: &Activity, bytes: &AtomicU64) -> Result<(), Copied> {
    let mut buf = vec![0u8; COPY_BUF];
    loop {
        let n = tcp.read(&mut buf).await.map_err(|_| Copied::Local)?;
        if n == 0 {
            send.finish().map_err(|_| Copied::Gone)?;
            return Ok(());
        }
        act.touch();
        send.write_all(&buf[..n]).await.map_err(|_| Copied::Gone)?;
        bytes.fetch_add(n as u64, Ordering::Relaxed);
        act.touch();
    }
}

/// Serve one forward stream the room loop let in (module docs). Every
/// failure resets the stream with a fixed code; `_slot` is held until the
/// task ends. `told` hears of the connection once it is open.
async fn serve_fwd(
    mut stream: FwdStream,
    _slot: FwdSlot,
    mut w: FwdWatch,
    limits: FwdLimits,
    shared: Arc<FwdShared>,
    told: Option<(FwdNotify, IdentityId)>,
) {
    let peer = stream.peer;

    // The request. No port is named yet: only the list emptying revokes.
    let got = {
        let read = tokio::time::timeout(
            limits.request_timeout,
            coroh_proto::codec::read_frame_max::<FwdReq, _>(&mut stream.recv, FWD_REQ_MAX),
        );
        tokio::select! {
            biased;
            () = revoked(&mut w, peer, None) => None,
            r = read => Some(r),
        }
    };
    let port = match got {
        None => return stream.refuse(FWD_REVOKED),
        Some(Err(_)) => return stream.refuse(FWD_TIMEOUT),
        Some(Ok(Ok(Some(req)))) if req.check().is_ok() => req.port,
        // Finished without a request, too big, not a request, or port 0.
        Some(Ok(_)) => return stream.refuse(FWD_BAD_REQUEST),
    };

    // On the list now, or never connected to.
    let listed = w.ports.borrow_and_update().contains(&port);
    let Some(stats) = shared.port(port).filter(|_| listed) else {
        tracing::debug!(%peer, port, "forward stream for a port that isn't shared");
        return stream.refuse(FWD_NOT_SHARED);
    };
    w.stopped = Some(stats.stopped.subscribe());

    // The loopback connect: the family the share keeps to, or (none yet)
    // the first that answers.
    let connected = {
        let connect = async {
            test_delay(port, Phase::Connect).await;
            let to = stats.family();
            tokio::time::timeout(limits.connect_timeout, async move {
                match to {
                    Some(f) => connect_to(f, port).await.map(|tcp| (tcp, f)),
                    None => connect_loopback(port).await,
                }
            })
            .await
        };
        tokio::select! {
            biased;
            () = revoked(&mut w, peer, Some(port)) => None,
            r = connect => Some(r),
        }
    };
    let tcp = match connected {
        None => return stream.refuse(FWD_REVOKED),
        // Another stream fixed the other family first: this server isn't
        // the one the share keeps to.
        Some(Ok(Ok((_, family)))) if stats.keep_to(family) != family => {
            tracing::debug!(port, "forwarded port: the other loopback answered");
            return stream.refuse(FWD_CONNECT);
        }
        Some(Ok(Ok((tcp, _)))) => {
            stats.found(true);
            tcp
        }
        Some(_) => {
            tracing::debug!(port, "forwarded port: nothing answered on loopback");
            stats.found(false);
            return stream.refuse(FWD_CONNECT);
        }
    };
    let _open = OpenConn::new(stats.clone());

    // The answer, bounded: a guest that gives the stream no credit holds
    // nothing.
    let wrote = {
        let write = tokio::time::timeout(limits.connect_timeout, async {
            test_delay(port, Phase::Open).await;
            stream.send.write_all(&[FWD_OPEN]).await
        });
        tokio::select! {
            biased;
            () = revoked(&mut w, peer, Some(port)) => None,
            r = write => Some(r),
        }
    };
    match wrote {
        None => return stream.refuse(FWD_REVOKED),
        Some(Err(_)) => return stream.refuse(FWD_TIMEOUT),
        Some(Ok(Err(_))) => return,
        Some(Ok(Ok(()))) => {}
    }
    if let Some((notify, identity)) = told {
        notify(identity, port);
    }

    // Raw bytes both ways.
    let (mut tcp_r, mut tcp_w) = tcp.into_split();
    let act = Activity::new();
    let copied = {
        let both = async {
            let up = up(&mut stream.recv, &mut tcp_w, &act, &stats.bytes_in);
            let down = down(&mut tcp_r, &mut stream.send, &act, &stats.bytes_out);
            match tokio::try_join!(up, down) {
                Ok(_) => Copied::Done,
                Err(e) => e,
            }
        };
        tokio::select! {
            biased;
            () = revoked(&mut w, peer, Some(port)) => Err(FWD_REVOKED),
            () = act.idle(limits.idle) => Err(FWD_TIMEOUT),
            c = both => Ok(c),
        }
    };
    // The TCP socket goes now, whatever happened.
    drop((tcp_r, tcp_w));
    match copied {
        Ok(Copied::Done) => {}
        // Answered in kind (code 0, as the guest's own cancel), so the
        // guest never takes it for the server's end of file.
        Ok(Copied::Gone) => stream.refuse(0),
        Ok(Copied::Local) => stream.refuse(FWD_CONNECT),
        Err(code) => stream.refuse(code),
    }
}

// ---------------------------------------------------------------- test hooks

/// A phase of [`serve_fwd`] the tests can pause before.
#[derive(Clone, Copy)]
enum Phase {
    /// Before the loopback connect: a slow connect.
    Connect,
    /// Before the answer is written.
    Open,
}

/// Pauses the tests put into a stream's phases, by port.
#[cfg(test)]
#[derive(Clone, Copy, Default)]
pub(super) struct TestDelays {
    pub(super) connect: Duration,
    pub(super) open: Duration,
}

/// By port; each test uses ports of its own.
#[cfg(test)]
pub(super) static TEST_DELAYS: Mutex<BTreeMap<u16, TestDelays>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
async fn test_delay(port: u16, phase: Phase) {
    let d = TEST_DELAYS.lock().unwrap_or_else(|e| e.into_inner()).get(&port).copied().unwrap_or_default();
    let d = match phase {
        Phase::Connect => d.connect,
        Phase::Open => d.open,
    };
    if !d.is_zero() {
        tokio::time::sleep(d).await;
    }
}

#[cfg(not(test))]
async fn test_delay(_port: u16, _phase: Phase) {}

#[cfg(test)]
#[path = "forward_tests.rs"]
mod tests;
