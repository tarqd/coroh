//! coroh-net: iroh transport.
//!
//! Host binds an endpoint and accepts guests; guests dial a [`CorohTicket`].
//! One connection = one bidirectional QUIC stream carrying length-prefixed
//! postcard frames ([`coroh_proto::codec`]): guest writes [`GuestMsg`], host
//! writes [`HostMsg`]. ALPN [`ALPN`].
//!
//! ## Contract
//! - **Identity**: [`HostConn::peer`] is the remote iroh public key as a
//!   [`PeerId`] — authenticated by QUIC/TLS, never taken from a frame.
//! - **Stream opening**: the guest opens the bi stream and immediately writes
//!   its `Hello` (QUIC streams are only announced to the acceptor once data is
//!   sent). The host accepts the first bi stream.
//! - **Halves are independent**: `FrameSender`/`FrameReceiver` can be moved to
//!   separate tasks.
//! - **Close**: [`FrameSender::finish`] flushes and finishes the send stream;
//!   integration calls it on `Effect::Disconnect` before dropping the
//!   connection. `FrameReceiver::recv` returns `Ok(None)` on clean close.
//! - **Ticket**: `CorohTicket` = host `EndpointAddr` + 16-byte room secret,
//!   serialized via `iroh-tickets` (`Ticket` trait, kind `"coroh"`), so it
//!   round-trips through `Display`/`FromStr`.
//! - **Relays**: default iroh discovery/relays are acceptable (they only help
//!   hole-punching; payloads are e2e encrypted). Expose a constructor option
//!   to disable relays for LAN/tests.
//! - **Host key persistence**: [`HostEndpoint::bind`] takes an optional secret
//!   key so a host can keep a stable identity across restarts (allowlists are
//!   by key). Same for guests ([`dial`]).

use std::marker::PhantomData;

use coroh_proto::{GuestMsg, HostMsg, PeerId};

pub const ALPN: &[u8] = b"coroh/0";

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

/// Join ticket: how to reach the host + the room secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorohTicket {
    pub addr: iroh::EndpointAddr,
    pub secret: [u8; 16],
}

impl std::fmt::Display for CorohTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let _ = f;
        todo!()
    }
}
impl std::str::FromStr for CorohTicket {
    type Err = NetError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let _ = s;
        todo!()
    }
}

/// Transport options.
#[derive(Clone, Debug, Default)]
pub struct NetOptions {
    /// Stable identity; `None` = generate a fresh key.
    pub secret_key: Option<iroh::SecretKey>,
    /// Disable relays + discovery (direct addrs only; LAN / tests).
    pub no_relay: bool,
}

/// Sending half: writes `T` frames.
pub struct FrameSender<T> {
    _todo: (),
    _t: PhantomData<fn(T)>,
}
impl<T: serde::Serialize> FrameSender<T> {
    pub async fn send(&mut self, msg: &T) -> Result<(), NetError> {
        let _ = msg;
        todo!()
    }
    /// Flush and finish the stream. Further sends error.
    pub async fn finish(&mut self) -> Result<(), NetError> {
        todo!()
    }
}

/// Receiving half: reads `T` frames.
pub struct FrameReceiver<T> {
    _todo: (),
    _t: PhantomData<fn() -> T>,
}
impl<T: serde::de::DeserializeOwned> FrameReceiver<T> {
    /// `Ok(None)` on clean close.
    pub async fn recv(&mut self) -> Result<Option<T>, NetError> {
        todo!()
    }
}

/// Host side.
pub struct HostEndpoint {
    _todo: (),
}

impl HostEndpoint {
    pub async fn bind(opts: NetOptions) -> Result<Self, NetError> {
        let _ = opts;
        todo!()
    }
    pub fn peer_id(&self) -> PeerId {
        todo!()
    }
    /// Ticket for this endpoint with `secret`. May wait briefly for the
    /// endpoint to learn its addresses (relay / direct).
    pub async fn ticket(&self, secret: [u8; 16]) -> Result<CorohTicket, NetError> {
        let _ = secret;
        todo!()
    }
    /// Next incoming guest (connection established + bi stream accepted).
    /// Returns `None` once the endpoint is closed. Failed handshakes are
    /// logged and skipped, not returned.
    pub async fn accept(&self) -> Option<HostConn> {
        todo!()
    }
    pub async fn close(&self) {
        todo!()
    }
}

/// One accepted guest connection, host's view.
pub struct HostConn {
    pub peer: PeerId,
    pub tx: FrameSender<HostMsg>,
    pub rx: FrameReceiver<GuestMsg>,
    /// Keep the connection alive while either half is in use.
    pub conn: iroh::endpoint::Connection,
}

/// Guest side: a dialed connection.
pub struct GuestConn {
    pub me: PeerId,
    pub host: PeerId,
    pub tx: FrameSender<GuestMsg>,
    pub rx: FrameReceiver<HostMsg>,
    pub conn: iroh::endpoint::Connection,
    /// Keep the endpoint alive for the connection's lifetime.
    pub endpoint: iroh::Endpoint,
}

/// Dial the host and send `hello` as the first frame (see contract).
pub async fn dial(ticket: &CorohTicket, hello: GuestMsg, opts: NetOptions) -> Result<GuestConn, NetError> {
    let _ = (ticket, hello, opts);
    todo!()
}

/// Convert an iroh public key to a [`PeerId`].
pub fn peer_id(key: &iroh::PublicKey) -> PeerId {
    PeerId(*key.as_bytes())
}
