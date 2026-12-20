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
//! - **Later bidi streams** start with one **stream-kind byte**, for later
//!   phases (code sync, port forwarding). Protocol v8 defines no kinds: the
//!   host reads the byte (at most [`STREAM_KIND_TIMEOUT`]), then resets the
//!   send half and stops the receive half with [`STREAM_REFUSED`], whatever
//!   the byte was. A per-connection task does this, so a hostile stream never
//!   holds up the control stream or other guests.
//! - **Explicit limits**: the host's endpoint lets a guest hold at most
//!   [`MAX_BIDI_STREAMS`] bidi streams open at once (control included) and
//!   no uni streams: **uni streams are never accepted**. A guest's endpoint
//!   accepts no streams of either kind (the host never opens one).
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
//! - The task refusing a guest's later streams holds a connection handle; it
//!   is tied to [`HostConn::rx`] (the control stream's receiving half) and
//!   aborted when that is dropped, so it never keeps a connection alive on
//!   its own. A refused stream frees its slot once the guest closes its
//!   side; a guest that never does only uses up its own
//!   [`MAX_BIDI_STREAMS`].

use std::{
    marker::PhantomData,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use coroh_proto::{
    GuestMsg, HostMsg, EndpointId,
    codec::{CodecError, write_frame},
};
use iroh::{
    Endpoint,
    endpoint::{
        Connection, ConnectionError, PortmapperConfig, QuicTransportConfig, ReadError, RecvStream, SendStream, VarInt,
        presets,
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
/// stream included (QUIC transport limit).
pub const MAX_BIDI_STREAMS: u32 = 4;
/// Application error code the host resets and stops a refused stream with.
pub const STREAM_REFUSED: u32 = 2;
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

async fn bind_endpoint(opts: &NetOptions, alpns: Vec<Vec<u8>>, limits: StreamLimits) -> Result<Endpoint, NetError> {
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(limits.bidi))
        .max_concurrent_uni_streams(VarInt::from_u32(limits.uni))
        .build();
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

/// Receiving half: reads `T` frames.
pub struct FrameReceiver<T> {
    stream: RecvStream,
    /// Host side: the task refusing the connection's later streams. It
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
        match coroh_proto::codec::read_frame_max(&mut self.stream, max).await {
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
        let accept_task = tokio::spawn(accept_loop(endpoint.clone(), tx, kind_timeout));
        Ok(Self {
            endpoint,
            no_relay: opts.no_relay,
            incoming: Mutex::new(rx),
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

async fn accept_loop(endpoint: Endpoint, tx: mpsc::Sender<HostConn>, kind_timeout: Duration) {
    while let Some(incoming) = endpoint.accept().await {
        let tx = tx.clone();
        tokio::spawn(async move {
            let remote = incoming.remote_addr();
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(incoming, kind_timeout)).await {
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

async fn handshake(incoming: iroh::endpoint::Incoming, kind_timeout: Duration) -> Result<HostConn, NetError> {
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
    let mut rx = FrameReceiver::new(recv);
    rx._streams = Some(AbortOnDrop(tokio::spawn(refuse_streams(conn.clone(), peer, kind_timeout))));
    Ok(HostConn {
        peer,
        tx: FrameSender::new(send),
        rx,
        conn,
    })
}

/// Every bidi stream after the control stream: read its kind byte (or give
/// up after `kind_timeout`), then refuse it (see the contract). Each stream
/// is handled on its own, so a silent one doesn't delay the next. Ends when
/// the connection closes.
async fn refuse_streams(conn: Connection, peer: EndpointId, kind_timeout: Duration) {
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            accepted = conn.accept_bi() => match accepted {
                Ok((send, recv)) => {
                    streams.spawn(refuse_stream(send, recv, kind_timeout));
                }
                Err(e) => {
                    debug!(%peer, "no more streams: {e}");
                    break;
                }
            },
            // Reap finished refusals so the set stays small.
            Some(_) = streams.join_next(), if !streams.is_empty() => {}
        }
    }
}

async fn refuse_stream(mut send: SendStream, mut recv: RecvStream, kind_timeout: Duration) {
    let mut kind = [0u8; 1];
    let kind = match tokio::time::timeout(kind_timeout, recv.read(&mut kind)).await {
        Ok(Ok(Some(1))) => Some(kind[0]),
        _ => None,
    };
    debug!(?kind, "refusing stream (v8 defines no stream kinds)");
    let code = VarInt::from_u32(STREAM_REFUSED);
    let _ = send.reset(code);
    let _ = recv.stop(code);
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
    let mut tx = FrameSender::new(send);
    // The stream is only announced to the host once data is written.
    tx.send(hello).await?;
    Ok((conn, tx, FrameReceiver::new(recv)))
}

/// Convert an iroh public key to a [`EndpointId`].
pub fn peer_id(key: &iroh::PublicKey) -> EndpointId {
    EndpointId(*key.as_bytes())
}
