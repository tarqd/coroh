//! SYNC streams: the `SyncServer` bridge and the serving task.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use coroh_net::{HostEndpoint, STREAM_REFUSED, SyncStream};
use coroh_proto::sync::{
    self, SYNC_ABORTED, SYNC_BAD_REQUEST, SYNC_BUSY, SYNC_RATE, SYNC_REVOKED, SYNC_TIMEOUT, SyncRefusal,
};
use coroh_proto::{CodeGrant, EndpointId, IdentityId, SyncReq, SyncResp};
use coroh_room::Room;
use tokio::sync::{mpsc, watch};


use super::{Ctx, LoopIn};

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
pub(super) const BODY_CHUNKS: usize = 8;
/// A [`BodyWriter`] hands its bytes on in pieces of at most this size, so
/// a body holds at most `BODY_CHUNKS + 1` of them however large one write
/// is (a pack entry is written whole, and may be a large object).
pub(super) const BODY_CHUNK: usize = 64 * 1024;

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

// ---------------------------------------------------------------- SYNC streams

/// The checks made before a SYNC stream's request is read (module docs).
pub(super) fn let_sync_in(room: &Room, stream: SyncStream, ctx: &mut Ctx) {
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
    if !ctx.sync_rate.take(identity, Mono::now()) {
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
pub(super) struct OneStream {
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
pub(super) struct Watch {
    grant: watch::Receiver<CodeGrant>,
    joined: watch::Receiver<Arc<HashSet<EndpointId>>>,
}

/// The time and size bounds of one SYNC stream.
#[derive(Clone, Copy)]
pub(super) struct SyncLimits {
    /// For the request.
    pub(super) wait: Duration,
    /// For each write.
    pub(super) idle: Duration,
    /// Of a body.
    pub(super) pack_bytes: u64,
    /// Bytes a second of waiting on the guest, after `idle` of it.
    pub(super) min_rate: u64,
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
/// refilled at [`sync::RATE_PER_SEC`]. Instances of one identity share it.
pub(super) type SyncRate = Rate<{ sync::RATE_BURST }, { sync::RATE_PER_SEC }>;

/// A reading of a monotonic clock, in milliseconds since the first one:
/// the time the stream buckets refill by. Not the wall clock, which can
/// step back (an NTP correction) and would stop every refill until it
/// caught up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Mono(u64);

impl Mono {
    pub(super) fn now() -> Mono {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        Mono(START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64)
    }

    #[cfg(test)]
    pub(super) const fn at(ms: u64) -> Mono {
        Mono(ms)
    }
}

/// Streams per identity: a token bucket of `BURST`, refilled at `PER_SEC`
/// a second, in milli-streams so integer refill is exact.
#[derive(Default)]
pub(super) struct Rate<const BURST: u64, const PER_SEC: u64> {
    buckets: HashMap<IdentityId, (u64, Mono)>,
}

impl<const BURST: u64, const PER_SEC: u64> Rate<BURST, PER_SEC> {
    const CAP: u64 = BURST * 1000;
    /// Forget full buckets once the map reaches this size.
    const PRUNE_AT: usize = 4096;

    fn level(milli: u64, last: Mono, now: Mono) -> u64 {
        // PER_SEC streams/s == PER_SEC milli-streams/ms.
        milli.saturating_add(now.0.saturating_sub(last.0).saturating_mul(PER_SEC)).min(Self::CAP)
    }

    /// Take one stream's worth for `identity`, if there is one.
    pub(super) fn take(&mut self, identity: IdentityId, now: Mono) -> bool {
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
pub(super) async fn sync_accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>) {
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
pub(super) async fn left(joined: &mut watch::Receiver<Arc<HashSet<EndpointId>>>, peer: EndpointId) {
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
pub(super) async fn serve_sync(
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



/// SYNC streams against a real room on loopback: a raw guest plays the
/// hostile peer.
#[cfg(test)]
mod sync_tests {
    use super::*;
    use crate::host::{CLOSE_GRACE, GUEST_QUEUE_BYTES, HostHandle, HostSetup, start};
    use crate::identity;
    use coroh_net::NetOptions;
    use coroh_proto::{GuestMsg, HostMsg, RoomKind};
    use coroh_room::{HostAction, HostActionError};
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::oneshot;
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
            fwd_limits: crate::host::FwdLimits::DEFAULT,
            fwd_notify: None,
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

    /// The buckets' clock is monotonic: it only moves on, whatever the
    /// wall clock does.
    #[test]
    fn the_rate_clock_only_moves_on() {
        let a = Mono::now();
        std::thread::sleep(std::time::Duration::from_millis(3));
        let b = Mono::now();
        assert!(b > a, "{a:?} then {b:?}");
    }

    #[test]
    fn the_rate_is_a_burst_then_a_trickle() {
        let mut r = SyncRate::default();
        let a = IdentityId([1; 32]);
        for _ in 0..sync::RATE_BURST {
            assert!(r.take(a, Mono::at(1000)));
        }
        assert!(!r.take(a, Mono::at(1000)));
        assert!(r.take(IdentityId([2; 32]), Mono::at(1000)), "per identity");
        // 2 a second: one more after 500 ms.
        assert!(!r.take(a, Mono::at(1499)));
        assert!(r.take(a, Mono::at(1500)));
        assert!(!r.take(a, Mono::at(1500)));
        // Full again after long enough, never past the burst.
        for _ in 0..sync::RATE_BURST {
            assert!(r.take(a, Mono::at(100_000)));
        }
        assert!(!r.take(a, Mono::at(100_000)));
    }
}
