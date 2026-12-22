//! coroh-net: iroh transport.
//!
//! Host binds an endpoint and accepts guests; guests dial a [`CorohTicket`].
//! Each connection's first bidirectional QUIC stream is its **control
//! stream**, carrying length-prefixed postcard frames
//! ([`coroh_proto::codec`]): guest writes [`GuestMsg`], host writes
//! [`HostMsg`]. ALPN [`ALPN`].
//!
//! ## Contract
//! - **Identity**: [`HostConn::peer`] is the remote iroh public key as a
//!   [`EndpointId`] — authenticated by QUIC/TLS, never taken from a frame.
//! - **Control stream first**: the guest opens a bi stream and immediately
//!   writes its `Hello` (QUIC streams are only announced to the acceptor
//!   once data is sent). The host takes the first bi stream as the control
//!   stream. It has no kind byte: `Hello`'s frame is its first bytes, so any
//!   version can still read a refusal (coroh-proto's pinned frames).
//! - **Later bidi streams** start with one **stream-kind byte**. A
//!   per-connection dispatcher reads that byte (at most
//!   [`STREAM_KIND_TIMEOUT`]) and nothing more, so a hostile stream never
//!   holds up the control stream or other guests:
//!   - [`STREAM_SYNC`] (protocol v9, code sync): the stream is handed,
//!     unread past the kind byte, with the peer's id, to a bounded queue
//!     the host reads with [`HostEndpoint::accept_sync`]. One SYNC stream
//!     per connection at a time: while one is held (until its
//!     [`SyncStream`] is dropped), another is reset with
//!     [`coroh_proto::sync::SYNC_BUSY`], as is one that finds the queue
//!     full. Whether the peer may use it at all (admitted, a grant on) is
//!     the host's decision, made before it reads the request. The guest
//!     opens one with [`open_sync`], which also writes the kind byte, and
//!     reads how the host ended it as a [`SyncReset`].
//!   - [`STREAM_FORWARD`] (protocol v10, port forwarding): the stream is
//!     handed, unread past the kind byte, with the peer's id, to a bounded
//!     queue ([`FWD_QUEUE`]) the host reads with
//!     [`HostEndpoint::accept_fwd`]. At most [`FWD_STREAMS_PER_CONN`] per
//!     connection at a time (each held until its [`FwdStream`] is
//!     dropped); one past that, or one that finds the queue full, is reset
//!     with [`coroh_proto::forward::FWD_BUSY`]. Whether the peer may use it
//!     (joined, the port shared) is the host's decision, made before it
//!     reads the request. The guest opens one with [`open_fwd`], which
//!     writes the kind byte and the request and waits for the host's
//!     answer, and reads how the host ended it as a [`FwdReset`].
//!   - [`STREAM_PUSH`] (protocol v11, offering work back): the stream is
//!     handed, unread past the kind byte, with the peer's id, to a bounded
//!     queue ([`PUSH_QUEUE`]) the host reads with
//!     [`HostEndpoint::accept_push`]. One PUSH stream per connection at a
//!     time (held until its [`PushStream`] is dropped); another, or one that
//!     finds the queue full, is reset with
//!     [`coroh_proto::offer::PUSH_BUSY`]. Whether the peer may push at all
//!     (joined, a take outstanding for it) is the host's decision, made
//!     before it reads the head. The guest opens one with [`open_push`],
//!     which writes the kind byte and the head, and reads how the host
//!     ended it as a [`PushReset`].
//!   - Every other byte, or none in time: the send half is reset and the
//!     receive half stopped with [`STREAM_REFUSED`].
//! - **Explicit limits**: the host's endpoint lets a guest hold at most
//!   [`MAX_BIDI_STREAMS`] bidi streams open at once (control included) and
//!   no uni streams: **uni streams are never accepted**. A guest's endpoint
//!   accepts no streams of either kind (the host never opens one; the
//!   guest opens every SYNC, forward and PUSH stream).
//! - **Flow control**: both endpoints give their peer
//!   [`STREAM_RECV_WINDOW`] of credit per stream and [`CONN_RECV_WINDOW`]
//!   per connection, sized so that every stream stalled at a full window
//!   still leaves the control stream [`CONTROL_HEADROOM`]: a peer that
//!   stops reading its forward streams never blocks the control stream.
//!   The control stream also sends first ([`CONTROL_PRIORITY`]); that is
//!   ordering only and grants no credit. A frame larger than a stream
//!   window is written only as fast as the peer reads it, so a sender's
//!   deadline is on progress, not on the whole frame
//!   ([`FrameSender::send_within`]). What an endpoint holds unacknowledged
//!   toward its peer is capped per connection ([`SEND_WINDOW`]) whatever
//!   windows the peer advertises.
//! - **Halves are independent**: `FrameSender`/`FrameReceiver` can be moved to
//!   separate tasks.
//! - **Close**: [`FrameSender::finish`] flushes and finishes the send stream;
//!   integration calls it on `Effect::Disconnect` before dropping the
//!   connection. `FrameReceiver::recv` returns `Ok(None)` on clean close.
//! - **Ticket**: `CorohTicket` = host `EndpointAddr` only — the room's *address*.
//!   With relays it is the bare endpoint ID (addresses resolve via n0 DNS);
//!   with `no_relay` it carries the direct addrs.
//!   Admission is separate (coroh-room: the host's approval, or a join code
//!   shared out of band that rotates on kick); a ticket alone never admits
//!   anyone.
//!   serialized via `iroh-tickets` (`Ticket` trait, kind `"coroh"`), so it
//!   round-trips through `Display`/`FromStr`.
//! - **Relays**: default iroh discovery/relays are acceptable (they only help
//!   hole-punching; payloads are e2e encrypted). Expose a constructor option
//!   to disable relays for LAN/tests.
//! - **Host key persistence**: [`HostEndpoint::bind`] takes an optional secret
//!   key so a host can keep a stable identity across restarts (allowlists are
//!   by key). Same for guests ([`dial`]).

//!
//! ## Lifetimes / integration notes
//! - [`HostEndpoint`] owns a background accept task; dropping it aborts that
//!   task. Call [`HostEndpoint::close`] for a graceful shutdown (pending
//!   connections get a proper CONNECTION_CLOSE).
//! - A connection lives as long as its `conn` handle (or any stream half) is
//!   alive. Dropping every handle closes it implicitly; unsent data may be
//!   lost, so call [`FrameSender::finish`] first (it waits, bounded, for the
//!   peer to acknowledge everything written).
//! - [`GuestConn::endpoint`] must outlive the guest's connection.
//! - The task dispatching a guest's later streams holds a connection handle; it
//!   is tied to [`HostConn::rx`] (the control stream's receiving half) and
//!   aborted when that is dropped, so it never keeps a connection alive on
//!   its own. A refused stream frees its slot once the guest closes its
//!   side; a guest that never does only uses up its own
//!   [`MAX_BIDI_STREAMS`]. A [`SyncStream`] the host holds keeps its
//!   connection's SYNC slot until it is dropped, a [`FwdStream`] one of
//!   its forward slots, and a [`PushStream`] its PUSH slot.

use std::{
    marker::PhantomData,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use coroh_proto::{
    GuestMsg, HostMsg, EndpointId,
    codec::{CodecError, write_frame},
    sync::SYNC_BUSY,
};
use iroh::{
    Endpoint,
    endpoint::{
        Connection, ConnectionError, PortmapperConfig, QuicTransportConfig, ReadError, RecvStream, SendStream, VarInt,
        WriteError, presets,
    },
};
use iroh_tickets::{ParseError, Ticket};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Mutex, mpsc},
    task::{JoinHandle, JoinSet},
};
use tracing::{debug, warn};

pub const ALPN: &[u8] = b"coroh/0";

/// Most bidi streams a guest may hold open on the host at once, the control
/// stream included (QUIC transport limit): control 1, SYNC 1, PUSH 1,
/// [`FWD_STREAMS_PER_CONN`], and 6 of slack for streams being refused.
/// noq hands closed streams' credit back only once more than an eighth of
/// this is free, so a guest can always reopen up to 36 at once, which
/// covers control, SYNC, PUSH and every forward slot. The host's counters
/// are the rule; this limit is the backstop.
pub const MAX_BIDI_STREAMS: u32 = 41;
/// Flow-control credit an endpoint gives its peer on each stream
/// (`stream_receive_window`): what one stalled stream can hold.
pub const STREAM_RECV_WINDOW: u32 = 256 * 1024;
/// Flow-control credit an endpoint gives its peer across a whole
/// connection (`receive_window`). At least [`MAX_BIDI_STREAMS`] full
/// stream windows plus [`CONTROL_HEADROOM`], so that every stream stalled
/// at a full window still leaves the control stream credit.
pub const CONN_RECV_WINDOW: u32 = 16 * 1024 * 1024;
/// Connection credit left over when every stream is stalled at a full
/// window (see [`CONN_RECV_WINDOW`]).
pub const CONTROL_HEADROOM: u32 = 4 * 1024 * 1024;
/// What an endpoint holds written but unacknowledged toward its peer, per
/// connection (`send_window`), whatever windows the peer advertises. A
/// well-behaved peer's own windows bound it already (one stream window per
/// stream); this bounds one that gives itself huge windows and then reads
/// slowly: a forward stream's copy waits once it is reached, so the host
/// holds at most this much toward one guest connection, across all of its
/// streams. Every stream the host lets a guest hold, at a full window, fits
/// under it, so a well-behaved guest never meets it and the control stream
/// never waits behind stalled streams to have a frame taken (a smaller value
/// does make streams wait their turn: the stalled-stream tests show it).
/// Set explicitly so a noq default change can't move it.
pub const SEND_WINDOW: u64 = MAX_BIDI_STREAMS as u64 * STREAM_RECV_WINDOW as u64;
/// Send priority of the control stream on both ends; SYNC, forward and
/// PUSH streams keep noq's default, 0. Ordering only: it decides whose data is
/// sent first when several streams have data and credit, and grants no
/// credit (the windows above do that).
pub const CONTROL_PRIORITY: i32 = 1;
/// Stream-kind byte of a forward stream (protocol v10, port forwarding;
/// coroh-proto's [`coroh_proto::forward`] says what it carries).
pub const STREAM_FORWARD: u8 = 2;
/// Application error code the host resets and stops a refused stream with.
pub const STREAM_REFUSED: u32 = 2;
/// Stream-kind byte of a code-sync stream (protocol v9; coroh-proto's
/// [`coroh_proto::sync`] says what it carries).
pub const STREAM_SYNC: u8 = 1;
/// Stream-kind byte of a PUSH stream (protocol v11, a taken offer's pack;
/// coroh-proto's [`coroh_proto::offer`] says what it carries).
pub const STREAM_PUSH: u8 = 3;
/// PUSH streams (all connections together) waiting for
/// [`HostEndpoint::accept_push`]; one past this is reset with
/// [`coroh_proto::offer::PUSH_BUSY`].
pub const PUSH_QUEUE: usize = 4;
/// SYNC streams (all connections together) waiting for
/// [`HostEndpoint::accept_sync`]; one past this is refused with
/// [`SYNC_BUSY`].
pub const SYNC_QUEUE: usize = 8;
/// Forward streams one connection may hold at once (handed over and not
/// yet dropped, or waiting in the queue); one past this is reset with
/// [`coroh_proto::forward::FWD_BUSY`]. A guest's whole allowance: the
/// host's room loop counts per identity across connections on top.
pub const FWD_STREAMS_PER_CONN: usize = coroh_proto::forward::FWD_STREAMS_PER_GUEST;
/// Forward streams (all connections together) waiting for
/// [`HostEndpoint::accept_fwd`]; one past this is reset with
/// [`coroh_proto::forward::FWD_BUSY`].
pub const FWD_QUEUE: usize = coroh_proto::forward::FWD_QUEUE;
/// How long the host waits for a later stream's kind byte before refusing
/// it anyway.
pub const STREAM_KIND_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a new guest gets to complete the QUIC handshake and open its
/// stream (i.e. send `Hello`) before the host gives up on it.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on how long [`HostEndpoint::ticket`] waits for a relay
/// connection when relays are enabled.
pub const TICKET_ONLINE_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound on how long [`FrameSender::finish`] waits for the peer to
/// acknowledge all written data.
pub const FINISH_TIMEOUT: Duration = Duration::from_secs(3);

/// Completed guest connections buffered between the accept task and
/// [`HostEndpoint::accept`].
const ACCEPT_QUEUE: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("bind: {0}")]
    Bind(String),
    #[error("connect: {0}")]
    Connect(String),
    #[error("ticket: {0}")]
    Ticket(String),
    #[error("codec: {0}")]
    Codec(#[from] coroh_proto::codec::CodecError),
    #[error("{0}")]
    Other(String),
}

// ---------------------------------------------------------------- ticket

/// Join ticket: how to reach the host. Carries no secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorohTicket {
    pub addr: iroh::EndpointAddr,
}

/// Private wire format. The postcard enum discriminant is the first byte and
/// doubles as the format version: append variants, never reorder.
#[derive(Serialize, Deserialize)]
enum TicketWire {
    /// Pre-join-code tickets (embedded a room secret). Decoded, secret ignored.
    V0 {
        addr: iroh::EndpointAddr,
        secret: [u8; 16],
    },
    /// Address only.
    V1 { addr: iroh::EndpointAddr },
}

impl Ticket for CorohTicket {
    const KIND: &'static str = "coroh";

    fn encode_bytes(&self) -> Vec<u8> {
        let wire = TicketWire::V1 { addr: self.addr.clone() };
        postcard::to_stdvec(&wire).expect("postcard serialization of ticket cannot fail")
    }

    fn decode_bytes(bytes: &[u8]) -> Result<Self, ParseError> {
        let (TicketWire::V0 { addr, .. } | TicketWire::V1 { addr }) = postcard::from_bytes(bytes)?;
        Ok(Self { addr })
    }
}

impl std::fmt::Display for CorohTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.encode_string())
    }
}
impl std::str::FromStr for CorohTicket {
    type Err = NetError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::decode_string(s.trim()).map_err(|e| NetError::Ticket(e.to_string()))
    }
}

// ---------------------------------------------------------------- options

/// Transport options.
#[derive(Clone, Debug, Default)]
pub struct NetOptions {
    /// Stable identity; `None` = generate a fresh key.
    pub secret_key: Option<iroh::SecretKey>,
    /// Disable relays + discovery (direct addrs only; LAN / tests).
    pub no_relay: bool,
}

/// How many streams the remote side may open on an endpoint.
struct StreamLimits {
    bidi: u32,
    uni: u32,
}

/// The host's endpoint: a control stream plus a few refused extras; no uni.
const HOST_STREAMS: StreamLimits = StreamLimits { bidi: MAX_BIDI_STREAMS, uni: 0 };
/// A guest's endpoint: the host never opens streams.
const GUEST_STREAMS: StreamLimits = StreamLimits { bidi: 0, uni: 0 };

// The control stream keeps credit with every stream stalled at a full
// window (see CONN_RECV_WINDOW); a guest may hold a SYNC stream and all of
// its forward streams at once.
const _: () = assert!(
    CONN_RECV_WINDOW as u64 >= MAX_BIDI_STREAMS as u64 * STREAM_RECV_WINDOW as u64 + CONTROL_HEADROOM as u64
);
// A well-behaved peer never meets the send window: every stream at a full
// window fits under it.
const _: () = assert!(SEND_WINDOW >= MAX_BIDI_STREAMS as u64 * STREAM_RECV_WINDOW as u64);
// noq hands closed streams' credit back in batches: it announces a new
// MAX_STREAMS only once more than an eighth of the limit is free. A guest
// holding its control stream, a SYNC stream and every forward slot must
// still be able to replace a closed stream without waiting for a batch.
const _: () = assert!((MAX_BIDI_STREAMS - MAX_BIDI_STREAMS / 8) as usize >= 3 + FWD_STREAMS_PER_CONN);

/// The QUIC transport both endpoints use (`limits`: what the peer may
/// open).
fn transport_config(limits: &StreamLimits) -> QuicTransportConfig {
    // Both receive windows explicitly, on both endpoints: what the peer may
    // send us before we read.
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(limits.bidi))
        .max_concurrent_uni_streams(VarInt::from_u32(limits.uni))
        .stream_receive_window(VarInt::from_u32(STREAM_RECV_WINDOW))
        .receive_window(VarInt::from_u32(CONN_RECV_WINDOW))
        .send_window(SEND_WINDOW)
        .build()
}

async fn bind_endpoint(opts: &NetOptions, alpns: Vec<Vec<u8>>, limits: StreamLimits) -> Result<Endpoint, NetError> {
    let transport = transport_config(&limits);
    let mut builder = if opts.no_relay {
        // Minimal = crypto provider only: no relays, no address lookup.
        Endpoint::builder(presets::Minimal).portmapper_config(PortmapperConfig::Disabled)
    } else {
        Endpoint::builder(presets::N0)
    };
    if let Some(key) = &opts.secret_key {
        builder = builder.secret_key(key.clone());
    }
    builder
        .alpns(alpns)
        .transport_config(transport)
        .bind()
        .await
        .map_err(|e| NetError::Bind(e.to_string()))
}

// ---------------------------------------------------------------- frames

/// Sending half: writes `T` frames.
pub struct FrameSender<T> {
    stream: SendStream,
    _t: PhantomData<fn(T)>,
}

impl<T> FrameSender<T> {
    fn new(stream: SendStream) -> Self {
        Self {
            stream,
            _t: PhantomData,
        }
    }
}

impl<T: serde::Serialize> FrameSender<T> {
    pub async fn send(&mut self, msg: &T) -> Result<(), NetError> {
        write_frame(&mut self.stream, msg).await?;
        Ok(())
    }

    /// One frame, failing only once `stall` passes with no byte of it
    /// taken. A deadline on the whole frame would depend on the link: a
    /// frame larger than the peer's stream window goes one window per round
    /// trip, so on a slow link a peer reading steadily would miss it.
    pub async fn send_within(&mut self, msg: &T, stall: Duration) -> Result<(), NetError> {
        let frame = coroh_proto::codec::encode(msg)?;
        write_progressing(&mut self.stream, &frame, stall).await
    }
    /// Flush and finish the stream. Further sends error.
    ///
    /// Waits (at most [`FINISH_TIMEOUT`]) for the peer to acknowledge all
    /// written data, so dropping the connection right after is safe.
    pub async fn finish(&mut self) -> Result<(), NetError> {
        self.stream
            .finish()
            .map_err(|e| NetError::Other(format!("finish: {e}")))?;
        match tokio::time::timeout(FINISH_TIMEOUT, self.stream.stopped()).await {
            Ok(Ok(None)) => Ok(()),
            // Peer sent STOP_SENDING: it no longer wants our data. Not an
            // error for a closing sender.
            Ok(Ok(Some(code))) => {
                debug!(%code, "peer stopped stream during finish");
                Ok(())
            }
            Ok(Err(e)) => Err(NetError::Other(format!("finish: {e}"))),
            Err(_) => {
                debug!("finish: peer did not acknowledge within {FINISH_TIMEOUT:?}");
                Ok(())
            }
        }
    }
}

/// Write all of `bytes`, failing once `stall` passes with none of them
/// taken (see [`FrameSender::send_within`]).
async fn write_progressing<W: tokio::io::AsyncWrite + Unpin>(w: &mut W, bytes: &[u8], stall: Duration) -> Result<(), NetError> {
    use tokio::io::AsyncWriteExt;
    let mut done = 0;
    while done < bytes.len() {
        match tokio::time::timeout(stall, w.write(&bytes[done..])).await {
            Ok(Ok(0)) => return Err(NetError::Other("write: closed".into())),
            Ok(Ok(n)) => done += n,
            Ok(Err(e)) => return Err(NetError::Other(format!("write: {e}"))),
            Err(_) => return Err(NetError::Other(format!("write: nothing taken in {stall:?}"))),
        }
    }
    Ok(())
}

/// Receiving half: reads `T` frames.
pub struct FrameReceiver<T> {
    stream: RecvStream,
    /// Host side: the task dispatching the connection's later streams. It
    /// holds a connection handle, so it lives only as long as this half.
    _streams: Option<AbortOnDrop>,
    _t: PhantomData<fn() -> T>,
}

impl<T> FrameReceiver<T> {
    fn new(stream: RecvStream) -> Self {
        Self {
            stream,
            _streams: None,
            _t: PhantomData,
        }
    }
}

/// Aborts a task when dropped.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T: serde::de::DeserializeOwned> FrameReceiver<T> {
    /// `Ok(None)` on clean close: the peer finished its stream, or the
    /// connection was closed deliberately by the application on either side.
    pub async fn recv(&mut self) -> Result<Option<T>, NetError> {
        self.recv_max(coroh_proto::MAX_FRAME).await
    }

    /// Like [`recv`](Self::recv) but rejects frames longer than `max` bytes
    /// before reading their body (use a small cap for untrusted peers' frames,
    /// e.g. guest → host).
    pub async fn recv_max(&mut self, max: usize) -> Result<Option<T>, NetError> {
        self.recv_within(|| max).await
    }

    /// Like [`recv_max`](Self::recv_max), with the cap asked for only once a
    /// frame's length has arrived: it may change while this waits.
    pub async fn recv_within(&mut self, max: impl FnOnce() -> usize) -> Result<Option<T>, NetError> {
        match coroh_proto::codec::read_frame_within(&mut self.stream, max).await {
            Ok(v) => Ok(v),
            Err(CodecError::Io(e)) if is_clean_close(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

fn is_clean_close(e: &std::io::Error) -> bool {
    matches!(
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<ReadError>()),
        Some(ReadError::ConnectionLost(
            ConnectionError::ApplicationClosed(_) | ConnectionError::LocallyClosed
        ))
    )
}

// ---------------------------------------------------------------- host

/// Host side.
pub struct HostEndpoint {
    endpoint: Endpoint,
    no_relay: bool,
    incoming: Mutex<mpsc::Receiver<HostConn>>,
    sync: Mutex<mpsc::Receiver<SyncStream>>,
    fwd: Mutex<mpsc::Receiver<FwdStream>>,
    push: Mutex<mpsc::Receiver<PushStream>>,
    accept_task: JoinHandle<()>,
}

impl Drop for HostEndpoint {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl HostEndpoint {
    pub async fn bind(opts: NetOptions) -> Result<Self, NetError> {
        Self::bind_with_stream_kind_timeout(opts, STREAM_KIND_TIMEOUT).await
    }

    /// [`bind`](Self::bind) with another wait for a later stream's kind
    /// byte. For tests; everything else uses [`STREAM_KIND_TIMEOUT`].
    #[doc(hidden)]
    pub async fn bind_with_stream_kind_timeout(opts: NetOptions, kind_timeout: Duration) -> Result<Self, NetError> {
        let endpoint = bind_endpoint(&opts, vec![ALPN.to_vec()], HOST_STREAMS).await?;
        let (tx, rx) = mpsc::channel(ACCEPT_QUEUE);
        let (sync_tx, sync_rx) = mpsc::channel(SYNC_QUEUE);
        let (fwd_tx, fwd_rx) = mpsc::channel(FWD_QUEUE);
        let (push_tx, push_rx) = mpsc::channel(PUSH_QUEUE);
        let streams = Streams { kind_timeout, sync: sync_tx, fwd: fwd_tx, push: push_tx };
        let accept_task = tokio::spawn(accept_loop(endpoint.clone(), tx, streams));
        Ok(Self {
            endpoint,
            no_relay: opts.no_relay,
            incoming: Mutex::new(rx),
            sync: Mutex::new(sync_rx),
            fwd: Mutex::new(fwd_rx),
            push: Mutex::new(push_rx),
            accept_task,
        })
    }

    pub fn peer_id(&self) -> EndpointId {
        peer_id(&self.endpoint.id())
    }

    /// The underlying iroh endpoint (for diagnostics; do not accept on it).
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Ticket (address) for this endpoint. May wait briefly for the
    /// endpoint to learn its addresses (relay / direct).
    ///
    /// With relays: waits up to [`TICKET_ONLINE_TIMEOUT`] for a home relay
    /// connection (so our address is published to n0 DNS), then returns the
    /// endpoint ID alone (~60 chars); guests resolve the rest on dial. With
    /// `no_relay` (no DNS lookup): returns immediately with the direct addrs
    /// plus loopback addrs for the bound ports (same-host guests).
    pub async fn ticket(&self) -> Result<CorohTicket, NetError> {
        if !self.no_relay
            && tokio::time::timeout(TICKET_ONLINE_TIMEOUT, self.endpoint.online())
                .await
                .is_err()
        {
            warn!(
                "endpoint not online after {TICKET_ONLINE_TIMEOUT:?}; guests may not find it until it is"
            );
        }
        if !self.no_relay {
            // ID only: the N0 preset publishes our relay URL + direct addrs
            // to n0 DNS (pkarr) and the guest's endpoint resolves them on
            // dial. Embedding them made tickets hundreds of characters long.
            return Ok(CorohTicket { addr: iroh::EndpointAddr::new(self.endpoint.id()) });
        }
        let mut addr = self.endpoint.addr();
        for sock in self.endpoint.bound_sockets() {
            addr = addr.with_ip_addr(loopback_for(sock));
        }
        if addr.is_empty() {
            return Err(NetError::Ticket("endpoint has no known addresses".into()));
        }
        Ok(CorohTicket { addr })
    }

    /// Next incoming guest (connection established + bi stream accepted).
    /// Returns `None` once the endpoint is closed. Failed handshakes are
    /// logged and skipped, not returned.
    ///
    /// Cancel-safe. Handshakes run concurrently in background tasks, so a
    /// slow guest never blocks others.
    pub async fn accept(&self) -> Option<HostConn> {
        self.incoming.lock().await.recv().await
    }

    /// Next SYNC stream a guest opened (see the contract), its kind byte
    /// read and nothing else. Returns `None` once the endpoint is closed.
    /// Cancel-safe. Nothing here checks that the peer may use it.
    pub async fn accept_sync(&self) -> Option<SyncStream> {
        self.sync.lock().await.recv().await
    }

    /// Next forward stream a guest opened (see the contract), its kind
    /// byte read and nothing else. Returns `None` once the endpoint is
    /// closed. Cancel-safe. Nothing here checks that the peer may use it.
    pub async fn accept_fwd(&self) -> Option<FwdStream> {
        self.fwd.lock().await.recv().await
    }

    /// Next PUSH stream a guest opened (see the contract), its kind byte
    /// read and nothing else. Returns `None` once the endpoint is closed.
    /// Cancel-safe. Nothing here checks that the peer may use it.
    pub async fn accept_push(&self) -> Option<PushStream> {
        self.push.lock().await.recv().await
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
        self.accept_task.abort();
    }
}

fn loopback_for(sock: SocketAddr) -> SocketAddr {
    let ip = match sock.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, sock.port())
}

/// What a connection's stream dispatcher needs.
#[derive(Clone)]
struct Streams {
    kind_timeout: Duration,
    sync: mpsc::Sender<SyncStream>,
    fwd: mpsc::Sender<FwdStream>,
    push: mpsc::Sender<PushStream>,
}

async fn accept_loop(endpoint: Endpoint, tx: mpsc::Sender<HostConn>, streams: Streams) {
    while let Some(incoming) = endpoint.accept().await {
        let tx = tx.clone();
        let streams = streams.clone();
        tokio::spawn(async move {
            let remote = incoming.remote_addr();
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(incoming, streams)).await {
                Ok(Ok(conn)) => {
                    debug!(peer = %conn.peer, "guest connected");
                    // Receiver gone = host shutting down; dropping closes it.
                    let _ = tx.send(conn).await;
                }
                Ok(Err(e)) => warn!(?remote, "guest handshake failed: {e}"),
                Err(_) => warn!(?remote, "guest handshake timed out"),
            }
        });
    }
    debug!("accept loop ended (endpoint closed)");
}

async fn handshake(incoming: iroh::endpoint::Incoming, streams: Streams) -> Result<HostConn, NetError> {
    let conn = incoming
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    if conn.alpn() != ALPN {
        conn.close(1u32.into(), b"bad alpn");
        return Err(NetError::Connect(format!(
            "unexpected alpn {:?}",
            String::from_utf8_lossy(conn.alpn())
        )));
    }
    let peer = peer_id(&conn.remote_id());
    let (send, recv) = conn
        .accept_bi()
        .await
        .map_err(|e| NetError::Connect(format!("accept_bi from {peer}: {e}")))?;
    control_priority(&send);
    let mut rx = FrameReceiver::new(recv);
    rx._streams = Some(AbortOnDrop(tokio::spawn(dispatch_streams(conn.clone(), peer, streams))));
    Ok(HostConn {
        peer,
        tx: FrameSender::new(send),
        rx,
        conn,
    })
}

/// Give a control stream's sending half [`CONTROL_PRIORITY`].
fn control_priority(send: &SendStream) {
    if let Err(e) = send.set_priority(CONTROL_PRIORITY) {
        debug!("control stream priority: {e}");
    }
}

/// A connection's slots for the later streams it may hold.
#[derive(Clone, Default)]
struct Slots {
    /// Set while a handed-over SYNC stream is held.
    sync: Arc<AtomicBool>,
    /// Forward streams handed over (or queued) and not yet dropped.
    fwd: Arc<AtomicUsize>,
    /// Set while a handed-over PUSH stream is held.
    push: Arc<AtomicBool>,
}

/// Every bidi stream after the control stream: read its kind byte (or give
/// up after the timeout), then hand it over or refuse it (see the
/// contract). Each stream is handled on its own, so a silent one doesn't
/// delay the next. Ends when the connection closes.
async fn dispatch_streams(conn: Connection, peer: EndpointId, streams: Streams) {
    let mut tasks = JoinSet::new();
    let slots = Slots::default();
    loop {
        tokio::select! {
            accepted = conn.accept_bi() => match accepted {
                Ok((send, recv)) => {
                    tasks.spawn(dispatch_stream(send, recv, peer, streams.clone(), slots.clone()));
                }
                Err(e) => {
                    debug!(%peer, "no more streams: {e}");
                    break;
                }
            },
            // Reap finished dispatches so the set stays small.
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
}

async fn dispatch_stream(
    send: SendStream,
    mut recv: RecvStream,
    peer: EndpointId,
    streams: Streams,
    slots: Slots,
) {
    let mut kind = [0u8; 1];
    let kind = match tokio::time::timeout(streams.kind_timeout, recv.read(&mut kind)).await {
        Ok(Ok(Some(1))) => Some(kind[0]),
        _ => None,
    };
    match kind {
        Some(STREAM_SYNC) => hand_sync(send, recv, peer, &streams, slots.sync),
        Some(STREAM_FORWARD) => hand_fwd(send, recv, peer, &streams, &slots.fwd),
        Some(STREAM_PUSH) => hand_push(send, recv, peer, &streams, slots.push),
        _ => {
            debug!(%peer, ?kind, "refusing stream (not a known stream kind)");
            refuse(send, recv, STREAM_REFUSED);
        }
    }
}

/// A SYNC stream: hand it over if the connection's slot is free and the
/// queue has room, else reset it with [`SYNC_BUSY`].
fn hand_sync(send: SendStream, recv: RecvStream, peer: EndpointId, streams: &Streams, slot: Arc<AtomicBool>) {
    if slot.swap(true, Ordering::SeqCst) {
        debug!(%peer, "refusing a second SYNC stream");
        return refuse(send, recv, SYNC_BUSY);
    }
    let stream = SyncStream { peer, send, recv, _slot: SyncSlot(slot) };
    match streams.sync.try_send(stream) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(s)) => {
            debug!(%peer, "SYNC queue full");
            s.refuse(SYNC_BUSY);
        }
        // The host is shutting down.
        Err(mpsc::error::TrySendError::Closed(s)) => s.refuse(STREAM_REFUSED),
    }
}

/// A forward stream: hand it over if the connection has a forward slot
/// left and the queue has room, else reset it with `FWD_BUSY`.
fn hand_fwd(send: SendStream, recv: RecvStream, peer: EndpointId, streams: &Streams, count: &Arc<AtomicUsize>) {
    use coroh_proto::forward::FWD_BUSY;
    let Some(slot) = FwdSlot::take(count) else {
        debug!(%peer, "refusing a forward stream past the connection's cap");
        return refuse(send, recv, FWD_BUSY);
    };
    let stream = FwdStream { peer, send, recv, _slot: slot };
    match streams.fwd.try_send(stream) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(s)) => {
            debug!(%peer, "forward queue full");
            s.refuse(FWD_BUSY);
        }
        // The host is shutting down.
        Err(mpsc::error::TrySendError::Closed(s)) => s.refuse(STREAM_REFUSED),
    }
}

/// A PUSH stream: hand it over if the connection's slot is free and the
/// queue has room, else reset it with `PUSH_BUSY`.
fn hand_push(send: SendStream, recv: RecvStream, peer: EndpointId, streams: &Streams, slot: Arc<AtomicBool>) {
    use coroh_proto::offer::PUSH_BUSY;
    if slot.swap(true, Ordering::SeqCst) {
        debug!(%peer, "refusing a second PUSH stream");
        return refuse(send, recv, PUSH_BUSY);
    }
    let stream = PushStream { peer, send, recv, _slot: SyncSlot(slot) };
    match streams.push.try_send(stream) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(s)) => {
            debug!(%peer, "PUSH queue full");
            s.refuse(PUSH_BUSY);
        }
        // The host is shutting down.
        Err(mpsc::error::TrySendError::Closed(s)) => s.refuse(STREAM_REFUSED),
    }
}

/// Reset the send half and stop the receive half with `code`.
fn refuse(mut send: SendStream, mut recv: RecvStream, code: u32) {
    let code = VarInt::from_u32(code);
    let _ = send.reset(code);
    let _ = recv.stop(code);
}

/// A code-sync stream a guest opened, its kind byte read and nothing else.
/// Holding it holds the connection's one SYNC slot; dropping it,
/// [`refuse`](Self::refuse) or [`release`](Self::release) frees the slot.
pub struct SyncStream {
    /// Who opened it (authenticated by QUIC/TLS).
    pub peer: EndpointId,
    pub send: SendStream,
    pub recv: RecvStream,
    _slot: SyncSlot,
}

impl SyncStream {
    /// Reset the send half and stop the receive half with `code`, and free
    /// the slot.
    pub fn refuse(self, code: u32) {
        let SyncStream { send, recv, .. } = self;
        refuse(send, recv, code);
    }

    /// Free the connection's SYNC slot and keep the stream. Do it just
    /// before finishing the send half: the guest sees the end of the
    /// answer only after the slot is free, so its next SYNC stream is never
    /// refused as busy because of this one.
    pub fn release(self) -> (SendStream, RecvStream) {
        let SyncStream { send, recv, .. } = self;
        (send, recv)
    }
}

impl std::fmt::Debug for SyncStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncStream").field("peer", &self.peer).finish_non_exhaustive()
    }
}

/// Frees a connection's SYNC (or PUSH) slot when dropped.
struct SyncSlot(Arc<AtomicBool>);

impl Drop for SyncSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// A forward stream a guest opened, its kind byte read and nothing else
/// (the [`coroh_proto::FwdReq`] is still unread). Holding it holds one of
/// its connection's [`FWD_STREAMS_PER_CONN`] forward slots; dropping it or
/// [`refuse`](Self::refuse) frees the slot. Keep it for as long as the
/// forwarded connection lives (the halves are public fields, so they can be
/// borrowed apart).
pub struct FwdStream {
    /// Who opened it (authenticated by QUIC/TLS).
    pub peer: EndpointId,
    pub send: SendStream,
    pub recv: RecvStream,
    _slot: FwdSlot,
}

impl FwdStream {
    /// Reset the send half and stop the receive half with `code`, and free
    /// the slot.
    pub fn refuse(self, code: u32) {
        let FwdStream { send, recv, .. } = self;
        refuse(send, recv, code);
    }
}

impl std::fmt::Debug for FwdStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FwdStream").field("peer", &self.peer).finish_non_exhaustive()
    }
}

/// One of a connection's forward slots; frees it when dropped.
struct FwdSlot(Arc<AtomicUsize>);

impl FwdSlot {
    /// Take a slot from `count`, unless [`FWD_STREAMS_PER_CONN`] are taken.
    fn take(count: &Arc<AtomicUsize>) -> Option<Self> {
        count
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < FWD_STREAMS_PER_CONN).then_some(n + 1))
            .ok()
            .map(|_| FwdSlot(count.clone()))
    }
}

impl Drop for FwdSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A PUSH stream a guest opened, its kind byte read and nothing else (the
/// [`coroh_proto::PushHead`] is still unread). Holding it holds the
/// connection's one PUSH slot; dropping it, [`refuse`](Self::refuse) or
/// [`release`](Self::release) frees the slot.
pub struct PushStream {
    /// Who opened it (authenticated by QUIC/TLS).
    pub peer: EndpointId,
    pub send: SendStream,
    pub recv: RecvStream,
    _slot: SyncSlot,
}

impl PushStream {
    /// Reset the send half and stop the receive half with `code`, and free
    /// the slot.
    pub fn refuse(self, code: u32) {
        let PushStream { send, recv, .. } = self;
        refuse(send, recv, code);
    }

    /// Free the connection's PUSH slot and keep the stream (just before
    /// finishing the send half, as [`SyncStream::release`]).
    pub fn release(self) -> (SendStream, RecvStream) {
        let PushStream { send, recv, .. } = self;
        (send, recv)
    }
}

impl std::fmt::Debug for PushStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushStream").field("peer", &self.peer).finish_non_exhaustive()
    }
}

/// One accepted guest connection, host's view.
pub struct HostConn {
    pub peer: EndpointId,
    pub tx: FrameSender<HostMsg>,
    pub rx: FrameReceiver<GuestMsg>,
    /// Keep the connection alive while either half is in use.
    pub conn: iroh::endpoint::Connection,
}

// ---------------------------------------------------------------- guest

/// Guest side: a dialed connection.
pub struct GuestConn {
    pub me: EndpointId,
    pub host: EndpointId,
    pub tx: FrameSender<GuestMsg>,
    pub rx: FrameReceiver<HostMsg>,
    pub conn: iroh::endpoint::Connection,
    /// Keep the endpoint alive for the connection's lifetime.
    pub endpoint: iroh::Endpoint,
}

/// Dial the host and send `hello` as the first frame (see contract).
pub async fn dial(
    ticket: &CorohTicket,
    hello: GuestMsg,
    opts: NetOptions,
) -> Result<GuestConn, NetError> {
    // Guests accept nothing; no ALPNs needed on their endpoint, and the
    // host may open no streams.
    let endpoint = bind_endpoint(&opts, vec![], GUEST_STREAMS).await?;
    match dial_on(&endpoint, ticket, &hello).await {
        Ok((conn, tx, rx)) => Ok(GuestConn {
            me: peer_id(&endpoint.id()),
            host: peer_id(&conn.remote_id()),
            tx,
            rx,
            conn,
            endpoint,
        }),
        Err(e) => {
            endpoint.close().await;
            Err(e)
        }
    }
}

type Dialed = (
    iroh::endpoint::Connection,
    FrameSender<GuestMsg>,
    FrameReceiver<HostMsg>,
);

async fn dial_on(
    endpoint: &Endpoint,
    ticket: &CorohTicket,
    hello: &GuestMsg,
) -> Result<Dialed, NetError> {
    let conn = endpoint
        .connect(ticket.addr.clone(), ALPN)
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    if conn.remote_id() != ticket.addr.id {
        // TLS already authenticates the dialed id; belt and braces.
        return Err(NetError::Connect("host identity mismatch".into()));
    }
    let (send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| NetError::Connect(format!("open_bi: {e}")))?;
    control_priority(&send);
    let mut tx = FrameSender::new(send);
    // The stream is only announced to the host once data is written.
    tx.send(hello).await?;
    Ok((conn, tx, FrameReceiver::new(recv)))
}

// ---------------------------------------------------------------- guest SYNC

/// How the host ended a SYNC stream, from the application error code it
/// reset (or stopped) the stream with. [`STREAM_REFUSED`] and the codes in
/// [`coroh_proto::sync`] each have a variant; anything else is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncReset {
    /// [`STREAM_REFUSED`]: not an admitted guest, or nothing is shared; the
    /// host read no request byte.
    Refused,
    /// [`coroh_proto::sync::SYNC_BUSY`]: another SYNC stream of this guest
    /// is open, or the host's queue is full. Try again shortly.
    Busy,
    /// [`coroh_proto::sync::SYNC_REVOKED`]: the grant was narrowed or the
    /// guest removed while the stream was open.
    Revoked,
    /// [`coroh_proto::sync::SYNC_RATE`]: over the per-guest rate. Try
    /// again shortly.
    Rate,
    /// [`coroh_proto::sync::SYNC_BAD_REQUEST`].
    BadRequest,
    /// [`coroh_proto::sync::SYNC_TIMEOUT`]: the request was late, or the
    /// answer stalled (the link too slow).
    Timeout,
    /// [`coroh_proto::sync::SYNC_ABORTED`]: the host could not finish a
    /// pack; what arrived must be thrown away.
    Aborted,
    /// A code coroh does not use.
    Other(u32),
}

impl SyncReset {
    pub fn from_code(code: u32) -> Self {
        use coroh_proto::sync::{SYNC_ABORTED, SYNC_BAD_REQUEST, SYNC_RATE, SYNC_REVOKED, SYNC_TIMEOUT};
        match code {
            STREAM_REFUSED => SyncReset::Refused,
            SYNC_BUSY => SyncReset::Busy,
            SYNC_REVOKED => SyncReset::Revoked,
            SYNC_RATE => SyncReset::Rate,
            SYNC_BAD_REQUEST => SyncReset::BadRequest,
            SYNC_TIMEOUT => SyncReset::Timeout,
            SYNC_ABORTED => SyncReset::Aborted,
            other => SyncReset::Other(other),
        }
    }

    /// Whether asking again shortly may work (busy or over the rate).
    pub fn try_again(self) -> bool {
        matches!(self, SyncReset::Busy | SyncReset::Rate)
    }
}

/// Why a guest's SYNC stream failed. Carries no peer text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    /// The host reset or stopped the stream with this code.
    #[error("the host ended the stream ({0:?})")]
    Reset(SyncReset),
    /// The connection is gone (or the stream was already closed here).
    #[error("the connection is closed")]
    Closed,
    /// The host finished its side early: before a whole answer arrived.
    #[error("the answer ended early")]
    Truncated,
}

impl From<ReadError> for SyncError {
    fn from(e: ReadError) -> Self {
        match e {
            ReadError::Reset(code) => SyncError::Reset(SyncReset::from_code(code.into_inner() as u32)),
            _ => SyncError::Closed,
        }
    }
}

impl From<WriteError> for SyncError {
    fn from(e: WriteError) -> Self {
        match e {
            WriteError::Stopped(code) => SyncError::Reset(SyncReset::from_code(code.into_inner() as u32)),
            _ => SyncError::Closed,
        }
    }
}

/// A SYNC stream this guest opened on its connection to the host
/// ([`open_sync`]): one request out, one answer (and for a pack, its bytes)
/// in. Every failure is a [`SyncError`]: a reset or stop is mapped to its
/// [`SyncReset`].
#[derive(Debug)]
pub struct SyncCall {
    pub send: SendStream,
    pub recv: RecvStream,
}

/// Guest side: open a SYNC stream on `conn` and write its kind byte
/// ([`STREAM_SYNC`]). Waits while the host's stream limit is reached; put a
/// bound around it.
pub async fn open_sync(conn: &Connection) -> Result<SyncCall, SyncError> {
    let (mut send, recv) = conn.open_bi().await.map_err(|_| SyncError::Closed)?;
    send.write_all(&[STREAM_SYNC]).await?;
    Ok(SyncCall { send, recv })
}

impl SyncCall {
    /// Write the one request (a length-prefixed postcard frame) and finish
    /// the send side.
    pub async fn request(&mut self, req: &coroh_proto::SyncReq) -> Result<(), SyncError> {
        let frame = coroh_proto::codec::encode(req).map_err(|_| SyncError::Closed)?;
        self.send.write_all(&frame).await?;
        // Already closed by the host: the read says how.
        let _ = self.send.finish();
        Ok(())
    }

    /// Read some answer bytes: `Ok(None)` when the host finished its side.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>, SyncError> {
        Ok(self.recv.read(buf).await?)
    }

    /// Give up on the stream (both halves, code 0).
    pub fn cancel(mut self) {
        let _ = self.send.reset(VarInt::from_u32(0));
        let _ = self.recv.stop(VarInt::from_u32(0));
    }
}

// ---------------------------------------------------------------- guest forward

/// How the host ended a forward stream, from the application error code
/// it reset (or stopped) the stream with. [`STREAM_REFUSED`] and the codes
/// in [`coroh_proto::forward`] each have a variant; anything else is
/// `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FwdReset {
    /// [`STREAM_REFUSED`]: not a joined guest, or no port is shared; the
    /// host read no request byte.
    Refused,
    /// [`coroh_proto::forward::FWD_NOT_SHARED`]: the port is not on the
    /// host's list.
    NotShared,
    /// [`coroh_proto::forward::FWD_BUSY`]: a limit of open forward streams
    /// (this connection's, this guest's, the room's) or the host's queue
    /// is full. Try again shortly.
    Busy,
    /// [`coroh_proto::forward::FWD_RATE`]: over the host's backstop rate.
    /// Try again shortly.
    Rate,
    /// [`coroh_proto::forward::FWD_REVOKED`]: the port was stopped, the
    /// guest removed, or the room ended.
    Revoked,
    /// [`coroh_proto::forward::FWD_BAD_REQUEST`].
    BadRequest,
    /// [`coroh_proto::forward::FWD_TIMEOUT`]: the request was late, or the
    /// stream sat idle too long.
    Timeout,
    /// [`coroh_proto::forward::FWD_CONNECT`]: the port is shared, but the
    /// host could not connect to it (or its connection to it failed after
    /// the open).
    Connect,
    /// A code coroh does not use.
    Other(u32),
}

impl FwdReset {
    pub fn from_code(code: u32) -> Self {
        use coroh_proto::forward::{
            FWD_BAD_REQUEST, FWD_BUSY, FWD_CONNECT, FWD_NOT_SHARED, FWD_RATE, FWD_REVOKED, FWD_TIMEOUT,
        };
        match code {
            STREAM_REFUSED => FwdReset::Refused,
            FWD_NOT_SHARED => FwdReset::NotShared,
            FWD_BUSY => FwdReset::Busy,
            FWD_RATE => FwdReset::Rate,
            FWD_REVOKED => FwdReset::Revoked,
            FWD_BAD_REQUEST => FwdReset::BadRequest,
            FWD_TIMEOUT => FwdReset::Timeout,
            FWD_CONNECT => FwdReset::Connect,
            other => FwdReset::Other(other),
        }
    }

    /// Whether opening again shortly may work (busy or over the rate).
    pub fn try_again(self) -> bool {
        matches!(self, FwdReset::Busy | FwdReset::Rate)
    }
}

/// Why a guest's forward stream failed. Carries no peer text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FwdError {
    /// The host reset or stopped the stream with this code.
    #[error("the host ended the stream ({0:?})")]
    Reset(FwdReset),
    /// The connection is gone (or the stream was already closed here).
    #[error("the connection is closed")]
    Closed,
    /// The host finished its side, or answered something other than
    /// [`coroh_proto::forward::FWD_OPEN`], before the stream opened.
    #[error("the host's answer was not an open")]
    BadAnswer,
}

impl From<ReadError> for FwdError {
    fn from(e: ReadError) -> Self {
        match e {
            ReadError::Reset(code) => FwdError::Reset(FwdReset::from_code(code.into_inner() as u32)),
            _ => FwdError::Closed,
        }
    }
}

impl From<WriteError> for FwdError {
    fn from(e: WriteError) -> Self {
        match e {
            WriteError::Stopped(code) => FwdError::Reset(FwdReset::from_code(code.into_inner() as u32)),
            _ => FwdError::Closed,
        }
    }
}

/// An open forward stream on the guest's side ([`open_fwd`]): the host
/// answered [`coroh_proto::forward::FWD_OPEN`], so both halves now carry
/// the raw bytes of one TCP connection to the host's port. A reset read
/// or written later maps to a [`FwdReset`] through [`FwdError`]'s `From`
/// impls.
#[derive(Debug)]
pub struct FwdCall {
    pub send: SendStream,
    pub recv: RecvStream,
}

impl FwdCall {
    /// Give up on the stream (both halves, code 0).
    pub fn cancel(mut self) {
        let _ = self.send.reset(VarInt::from_u32(0));
        let _ = self.recv.stop(VarInt::from_u32(0));
    }
}

/// Guest side: open a forward stream on `conn` to the host's shared
/// `port`: write the kind byte ([`STREAM_FORWARD`]) and the request
/// ([`coroh_proto::FwdReq`]), then wait for the host's one answer byte.
/// The request is sent as given (port 0 included; the host refuses it):
/// checking it is the caller's job. Waits while the host's stream limit is
/// reached and while the host connects; put a bound around it
/// ([`coroh_proto::forward::FWD_OPEN_WAIT`]). Dropping the future drops
/// the stream.
pub async fn open_fwd(conn: &Connection, port: u16) -> Result<FwdCall, FwdError> {
    let (mut send, mut recv) = conn.open_bi().await.map_err(|_| FwdError::Closed)?;
    let mut head = vec![STREAM_FORWARD];
    head.extend(coroh_proto::codec::encode(&coroh_proto::FwdReq { port }).map_err(|_| FwdError::Closed)?);
    send.write_all(&head).await?;
    let mut answer = [0u8; 1];
    match recv.read(&mut answer).await? {
        Some(1) if answer[0] == coroh_proto::forward::FWD_OPEN => Ok(FwdCall { send, recv }),
        _ => {
            FwdCall { send, recv }.cancel();
            Err(FwdError::BadAnswer)
        }
    }
}

// ---------------------------------------------------------------- guest PUSH

/// How the host ended a PUSH stream, from the application error code it
/// reset (or stopped) the stream with. [`STREAM_REFUSED`] and the codes in
/// [`coroh_proto::offer`] each have a variant; anything else is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushReset {
    /// [`STREAM_REFUSED`]: not a joined guest, or the host is not taking
    /// offers; nothing was read.
    Refused,
    /// [`coroh_proto::offer::PUSH_NOT_ASKED`].
    NotAsked,
    /// [`coroh_proto::offer::PUSH_BUSY`].
    Busy,
    /// [`coroh_proto::offer::PUSH_BAD_REQUEST`].
    BadRequest,
    /// [`coroh_proto::offer::PUSH_TIMEOUT`].
    Timeout,
    /// [`coroh_proto::offer::PUSH_REVOKED`].
    Revoked,
    /// [`coroh_proto::offer::PUSH_REJECTED`].
    Rejected,
    /// A code coroh does not use.
    Other(u32),
}

impl PushReset {
    pub fn from_code(code: u32) -> Self {
        use coroh_proto::offer::{PUSH_BAD_REQUEST, PUSH_BUSY, PUSH_NOT_ASKED, PUSH_REJECTED, PUSH_REVOKED, PUSH_TIMEOUT};
        match code {
            STREAM_REFUSED => PushReset::Refused,
            PUSH_NOT_ASKED => PushReset::NotAsked,
            PUSH_BUSY => PushReset::Busy,
            PUSH_BAD_REQUEST => PushReset::BadRequest,
            PUSH_TIMEOUT => PushReset::Timeout,
            PUSH_REVOKED => PushReset::Revoked,
            PUSH_REJECTED => PushReset::Rejected,
            other => PushReset::Other(other),
        }
    }

    /// A short fixed code (never peer text).
    pub fn code(self) -> &'static str {
        match self {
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
}

/// Why a guest's PUSH stream failed. Carries no peer text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    /// The host reset or stopped the stream with this code.
    #[error("the host ended the stream ({0:?})")]
    Reset(PushReset),
    /// The connection is gone (or the stream was already closed here).
    #[error("the connection is closed")]
    Closed,
    /// The host sent bytes; it never does.
    #[error("the host sent something on a PUSH stream")]
    BadAnswer,
}

impl From<ReadError> for PushError {
    fn from(e: ReadError) -> Self {
        match e {
            ReadError::Reset(code) => PushError::Reset(PushReset::from_code(code.into_inner() as u32)),
            _ => PushError::Closed,
        }
    }
}

impl From<WriteError> for PushError {
    fn from(e: WriteError) -> Self {
        match e {
            WriteError::Stopped(code) => PushError::Reset(PushReset::from_code(code.into_inner() as u32)),
            _ => PushError::Closed,
        }
    }
}

/// A PUSH stream this guest opened ([`open_push`]): the kind byte and the
/// head are written; the pack's bytes follow ([`PushCall::write`]), then
/// [`PushCall::finish`] and [`PushCall::ended`] for the host's verdict.
#[derive(Debug)]
pub struct PushCall {
    pub send: SendStream,
    pub recv: RecvStream,
}

/// Guest side: open a PUSH stream on `conn` and write its kind byte
/// ([`STREAM_PUSH`]) and `head`. Waits while the host's stream limit is
/// reached; put a bound around it.
pub async fn open_push(conn: &Connection, head: &coroh_proto::PushHead) -> Result<PushCall, PushError> {
    let (mut send, recv) = conn.open_bi().await.map_err(|_| PushError::Closed)?;
    let mut bytes = vec![STREAM_PUSH];
    bytes.extend(coroh_proto::codec::encode(head).map_err(|_| PushError::Closed)?);
    send.write_all(&bytes).await?;
    Ok(PushCall { send, recv })
}

impl PushCall {
    /// Write some pack bytes: how many were taken.
    pub async fn write(&mut self, bytes: &[u8]) -> Result<usize, PushError> {
        Ok(self.send.write(bytes).await?)
    }

    /// Finish the send side: the whole pack was written.
    pub fn finish(&mut self) -> Result<(), PushError> {
        self.send.finish().map_err(|_| PushError::Closed)
    }

    /// Wait for the host's verdict: a clean finish of its side (with no
    /// byte) is success; a reset or a stop carries its code.
    pub async fn ended(&mut self) -> Result<(), PushError> {
        let mut buf = [0u8; 1];
        match self.recv.read(&mut buf).await? {
            None => Ok(()),
            Some(_) => Err(PushError::BadAnswer),
        }
    }

    /// Give up on the stream (both halves, code 0).
    pub fn cancel(mut self) {
        let _ = self.send.reset(VarInt::from_u32(0));
        let _ = self.recv.stop(VarInt::from_u32(0));
    }
}

/// Convert an iroh public key to a [`EndpointId`].
pub fn peer_id(key: &iroh::PublicKey) -> EndpointId {
    EndpointId(*key.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every stream the host lets a guest hold, stalled at a full stream
    /// window, still leaves the control stream [`CONTROL_HEADROOM`] of
    /// connection credit (and the same on the guest's endpoint, which sets
    /// the same windows).
    #[test]
    fn windows_leave_the_control_stream_credit() {
        assert_eq!((STREAM_RECV_WINDOW, CONN_RECV_WINDOW, CONTROL_HEADROOM), (256 << 10, 16 << 20, 4 << 20));
        let stalled = MAX_BIDI_STREAMS as u64 * STREAM_RECV_WINDOW as u64;
        assert_eq!(stalled, (10 << 20) + (256 << 10), "41 x 256 KiB");
        assert!(CONN_RECV_WINDOW as u64 >= stalled + CONTROL_HEADROOM as u64);
        // Control, SYNC, PUSH and every forward slot fit under the stream
        // limit, less the credit noq may hold back (up to an eighth of it).
        const { assert!((MAX_BIDI_STREAMS - MAX_BIDI_STREAMS / 8) as usize >= 1 + 1 + 1 + FWD_STREAMS_PER_CONN) };
        // Above SYNC's and forward's default, 0.
        const { assert!(CONTROL_PRIORITY > 0) };
    }

    /// What an endpoint holds unacknowledged toward its peer, per
    /// connection, is bounded by [`SEND_WINDOW`] whatever windows the peer
    /// advertises (set, not left to noq's default), and every stream a
    /// guest may hold at a full window fits under it.
    #[test]
    fn the_send_window_is_set_on_both_endpoints() {
        for limits in [&HOST_STREAMS, &GUEST_STREAMS] {
            let cfg = format!("{:?}", transport_config(limits));
            assert!(cfg.contains(&format!("send_window: {}", 41u64 << 18)), "{cfg}");
            assert_eq!(SEND_WINDOW, 41 << 18);
        }
    }

    /// A frame many times the peer's window, read steadily but slowly, is
    /// written as long as each piece is taken within the stall bound, where
    /// a deadline of that length on the whole frame fails; a peer that
    /// stops reading fails it once the bound passes.
    #[tokio::test]
    async fn a_frame_sender_times_progress_not_the_whole_frame() {
        let stall = Duration::from_millis(300);
        let frame = vec![0x5a; 1 << 20];
        let slow_reader = |mut r: tokio::io::DuplexStream| async move {
            use tokio::io::AsyncReadExt;
            let mut buf = vec![0u8; 64 << 10];
            let mut got = 0;
            while got < (1 << 20) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                match r.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
            }
            got
        };
        // The whole-frame deadline the host had: missed.
        let (mut w, r) = tokio::io::duplex(64 << 10);
        let reader = tokio::spawn(slow_reader(r));
        let whole = tokio::time::timeout(stall, tokio::io::AsyncWriteExt::write_all(&mut w, &frame)).await;
        assert!(whole.is_err(), "the whole frame went within {stall:?}");
        drop(w);
        reader.abort();
        // On progress: written, and all of it read.
        let (mut w, r) = tokio::io::duplex(64 << 10);
        let reader = tokio::spawn(slow_reader(r));
        let start = std::time::Instant::now();
        write_progressing(&mut w, &frame, stall).await.unwrap();
        assert!(start.elapsed() > stall * 2, "{:?}", start.elapsed());
        assert_eq!(reader.await.unwrap(), 1 << 20);
        // A reader that stops: an error once the bound passes.
        let (mut w, _r) = tokio::io::duplex(64 << 10);
        let start = std::time::Instant::now();
        assert!(write_progressing(&mut w, &frame, stall).await.is_err());
        assert!(start.elapsed() >= stall, "{:?}", start.elapsed());
    }

    /// The stream-kind bytes are wire values: a renumbering breaks every
    /// older peer.
    #[test]
    fn stream_kind_bytes_are_pinned() {
        assert_eq!((STREAM_SYNC, STREAM_FORWARD, STREAM_PUSH, STREAM_REFUSED), (1, 2, 3, 2));
    }
}
