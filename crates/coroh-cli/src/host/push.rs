//! PUSH streams (protocol v11): a guest's offered pack, sent only after the
//! host asked for that offer (`OfferState { n, Take }`).
//!
//! The room loop decides before one byte past the kind byte is read
//! ([`let_push_in`]): the peer must be a joined guest and the host taking
//! offers (else `STREAM_REFUSED`), the peer must be the instance whose
//! offer the room is taking (else `PUSH_NOT_ASKED`), and the room's one
//! PUSH slot must be free (else `PUSH_BUSY`). What is served is the room's
//! own record of the offer (id, `n`, tip, base, commit count), never the
//! stream's word for it. Then a task ([`serve_push`]) reads the [`PushHead`]
//! (at most `PUSH_HEAD_MAX` bytes within [`PushLimits::head`]; a wrong `n`
//! is `PUSH_BAD_REQUEST`, no head
//! `PUSH_TIMEOUT`) and hands the pack's bytes to the room's [`PushServer`]
//! (the daemon) through a [`PushBody`]: a bounded channel filled by a pump
//! that reads with [`PushLimits::idle`] per read, checks the pack's own
//! header claims `head.objects`, and ends cleanly only on a clean finish of
//! the guest's send half, and once the time spent waiting on the guest is
//! past [`PushLimits::idle`] the guest must have sent at least
//! [`PushLimits::min_rate`] on average (a trickle within the idle bound
//! would otherwise hold the room's one PUSH slot for the whole wall clock).
//! The whole stream has [`PushLimits::wall`] if the server says so
//! ([`PushServer::timed`]).
//!
//! Throughout, the stream is cut with `PUSH_REVOKED` (the body's interrupt
//! flag set first) when the host stops taking offers, the guest leaves the
//! room, the entry is no longer the one being taken (dropped, withdrawn) or
//! the room ends; the server's future is still awaited (it ends at once on
//! the flag) so it can record what happened. Once the server asks the room
//! to settle the take as kept ([`Confirm::taken`], after its ref is written)
//! the stream is no longer cut: the room's answer decides, and a server the
//! room said no to deletes what it wrote. On `Ok` the host finishes its
//! send half with no byte (taken); on a failure it resets with
//! `PUSH_REJECTED`, `PUSH_TIMEOUT` or `PUSH_REVOKED`. The room loop is then
//! told [`HostAction::SettleOffer`].

use std::future::Future;
use std::io::{self, Read};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use coroh_net::{HostEndpoint, PushStream, STREAM_REFUSED};
use coroh_proto::offer::{
    self, OfferPhase, PUSH_BAD_REQUEST, PUSH_BUSY, PUSH_NOT_ASKED, PUSH_REJECTED, PUSH_REVOKED, PUSH_TIMEOUT,
};
use coroh_proto::{EndpointId, IdentityId, Oid, PushHead};
use coroh_room::{HostAction, Room};
use tokio::sync::{mpsc, oneshot, watch};

use super::{Ctx, LoopIn};

/// The offer a PUSH stream carries, as the room recorded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PushTake {
    /// The room's id for the offer.
    pub id: u32,
    /// The offering instance.
    pub peer: EndpointId,
    pub identity: IdentityId,
    pub n: u32,
    pub tip: Oid,
    pub base: Oid,
    pub commits: u32,
    /// From the stream's head.
    pub objects: u32,
}

/// How a receive failed, as the guest hears it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushFail {
    /// The pack failed a check, or did not match the offer.
    Rejected,
    /// Too slow, or over the wall clock.
    Timeout,
    /// Stopped on the host's side (a cancel, the room ending).
    Revoked,
}

impl PushFail {
    fn code(self) -> u32 {
        match self {
            PushFail::Rejected => PUSH_REJECTED,
            PushFail::Timeout => PUSH_TIMEOUT,
            PushFail::Revoked => PUSH_REVOKED,
        }
    }
}

/// A receive being made.
pub(crate) type PushAnswer = Pin<Box<dyn Future<Output = Result<(), PushFail>> + Send>>;

/// What takes the packs a room lets through: called once per PUSH stream
/// that passed its checks and sent a good head. `Ok` only once the pack is
/// kept; the future may be told to stop through the body's interrupt flag
/// at any point, and must then keep nothing.
pub(crate) trait PushServer: Send + Sync + 'static {
    fn receive(self: Arc<Self>, take: PushTake, body: PushBody) -> PushAnswer;

    /// Whether [`PushLimits::wall`] holds for the stream about to be read.
    fn timed(&self) -> bool {
        true
    }
}

/// The time bounds of a PUSH stream.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PushLimits {
    /// For the head.
    pub head: Duration,
    /// For each read of the body.
    pub idle: Duration,
    /// For the whole stream.
    pub wall: Duration,
    /// The slowest average the guest may send at, in bytes a second, over
    /// the time spent waiting on it past a grace of `idle`.
    pub min_rate: u64,
}

impl PushLimits {
    pub(crate) const DEFAULT: PushLimits = PushLimits {
        head: offer::PUSH_HEAD_TIMEOUT,
        idle: offer::PUSH_IDLE,
        wall: offer::PUSH_WALL_CLOCK,
        min_rate: super::SYNC_MIN_RATE,
    };
}

/// What the pump hands the reader.
enum PushChunk {
    Data(Vec<u8>),
    /// The guest finished its send half: the only clean end.
    End,
    /// The stream failed, stalled, was cut, or broke the head's count.
    Fail,
}

/// Chunks the pump may be ahead of the reader.
const PUSH_CHUNKS: usize = 8;
/// Bytes read from the stream at a time.
const PUSH_READ: usize = 64 * 1024;

/// The pack's bytes, read on a blocking thread (`std::io::Read`; call it
/// only off the runtime). A failure of the stream, a stall or a cut is a
/// read error, never the end of the pack.
pub(crate) struct PushBody {
    rx: mpsc::Receiver<PushChunk>,
    cur: Vec<u8>,
    at: usize,
    ended: bool,
    interrupt: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    confirm: Confirm,
}

/// How a PUSH server asks the room to settle its take as kept.
#[derive(Clone)]
pub(crate) struct Confirm {
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    id: u32,
    /// Set once asked: the stream is no longer cut from then on.
    asked: Arc<AtomicBool>,
}

impl Confirm {
    /// Settle the take as taken: `true` only when the room still had this
    /// entry being taken (it now lists it taken and tells the guest). Call
    /// it once what is kept is in place; on `false` keep nothing.
    pub async fn taken(&self) -> bool {
        self.asked.store(true, Ordering::SeqCst);
        let (reply, rx) = oneshot::channel();
        let action = HostAction::SettleOffer { id: self.id, taken: true };
        if self.loop_tx.send(LoopIn::Action { action, reply }).is_err() {
            return false;
        }
        matches!(rx.await, Ok(Ok(())))
    }
}

impl PushBody {
    /// The room's word on keeping the take (see [`Confirm::taken`]).
    pub fn confirm(&self) -> Confirm {
        self.confirm.clone()
    }

    /// Set when the host cuts the stream: the ingest's interrupt flag.
    pub fn interrupt(&self) -> Arc<AtomicBool> {
        self.interrupt.clone()
    }

    /// Whether the body failed by the idle bound (rather than the stream
    /// breaking).
    pub fn stalled(&self) -> Arc<AtomicBool> {
        self.timed_out.clone()
    }
}

impl Read for PushBody {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.at < self.cur.len() {
                let n = (self.cur.len() - self.at).min(out.len());
                out[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
                self.at += n;
                return Ok(n);
            }
            if self.ended || out.is_empty() {
                return Ok(0);
            }
            match self.rx.blocking_recv() {
                Some(PushChunk::Data(d)) => {
                    self.cur = d;
                    self.at = 0;
                }
                Some(PushChunk::End) => self.ended = true,
                Some(PushChunk::Fail) | None => return Err(io::Error::other("the stream from the guest failed")),
            }
        }
    }
}

/// What the room publishes for the PUSH stream being served: whether it
/// takes offers, and the entry being taken (id and offering instance).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OfferWatch {
    pub accept: bool,
    pub taking: Option<(u32, EndpointId)>,
}

impl OfferWatch {
    pub(crate) fn of(room: &Room) -> OfferWatch {
        OfferWatch {
            accept: room.accept_offers(),
            taking: room.offers().iter().find(|e| e.phase == OfferPhase::Taking).map(|e| (e.id, e.peer)),
        }
    }
}

/// The room's one PUSH stream: taken in the room loop, given back when
/// dropped.
pub(super) struct PushSlot(Arc<AtomicBool>);

impl PushSlot {
    fn take(open: &Arc<AtomicBool>) -> Option<PushSlot> {
        (!open.swap(true, Ordering::SeqCst)).then(|| PushSlot(open.clone()))
    }
}

impl Drop for PushSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The checks made before a PUSH stream's head is read (module docs).
pub(super) fn let_push_in(room: &Room, stream: PushStream, ctx: &mut Ctx) {
    let peer = stream.peer;
    let Some(identity) = room.guest_identity(peer) else {
        tracing::debug!(%peer, "PUSH stream from someone not in the room");
        return stream.refuse(STREAM_REFUSED);
    };
    let Some(server) = ctx.push_server.clone().filter(|_| room.accept_offers()) else {
        tracing::debug!(%peer, "PUSH stream while offers are not taken");
        return stream.refuse(STREAM_REFUSED);
    };
    let Some(entry) = room.taking_for(peer).copied() else {
        tracing::debug!(%peer, "PUSH stream for no offer the host asked for");
        return stream.refuse(PUSH_NOT_ASKED);
    };
    let Some(slot) = PushSlot::take(&ctx.push_open) else {
        tracing::debug!(%peer, "a second PUSH stream in the room");
        return stream.refuse(PUSH_BUSY);
    };
    let take = PushTake {
        id: entry.id,
        peer,
        identity,
        n: entry.n,
        tip: entry.tip,
        base: entry.base,
        commits: entry.commits,
        objects: 0,
    };
    let w = PushWatchers { offers: ctx.offers.subscribe(), joined: ctx.joined.subscribe() };
    tokio::spawn(serve_push(stream, take, slot, w, ctx.push_limits, server, ctx.loop_tx.clone()));
}

/// Hand the endpoint's PUSH streams to the room loop.
pub(super) async fn push_accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>) {
    while let Some(stream) = endpoint.accept_push().await {
        if let Err(mpsc::error::SendError(LoopIn::Push(s))) = loop_tx.send(LoopIn::Push(stream)) {
            s.refuse(STREAM_REFUSED);
            break;
        }
    }
}

/// What a PUSH stream being served watches.
pub(super) struct PushWatchers {
    offers: watch::Receiver<OfferWatch>,
    joined: watch::Receiver<Arc<std::collections::HashSet<EndpointId>>>,
}

/// Returns once the entry `id` of `peer` is no longer being taken, or the
/// host stopped taking offers, or the room loop is gone.
async fn not_taking(offers: &mut watch::Receiver<OfferWatch>, id: u32, peer: EndpointId) {
    loop {
        let now = *offers.borrow_and_update();
        if !now.accept || now.taking != Some((id, peer)) {
            return;
        }
        if offers.changed().await.is_err() {
            return;
        }
    }
}

async fn revoked(w: &mut PushWatchers, id: u32, peer: EndpointId) {
    let PushWatchers { offers, joined } = w;
    tokio::select! {
        () = not_taking(offers, id, peer) => {}
        () = super::sync::left(joined, peer) => {}
    }
}

/// `cut`, unless the server has asked the room to keep the take by then:
/// from that point only the room's answer settles it.
async fn unless_asked(asked: &AtomicBool, cut: impl Future<Output = ()>) {
    cut.await;
    if asked.load(Ordering::SeqCst) {
        std::future::pending::<()>().await;
    }
}

/// Read the stream into `tx`, each read within `idle`; the pack's own
/// header must claim `objects`. Ends with [`PushChunk::End`] only on a
/// clean finish; `stop` ends it at once (the reader then sees the channel
/// close, a failure). Hands the stream back.
async fn pump(
    mut recv: iroh::endpoint::RecvStream,
    tx: mpsc::Sender<PushChunk>,
    (idle, min_rate): (Duration, u64),
    objects: u32,
    stalled: Arc<AtomicBool>,
    mut stop: watch::Receiver<bool>,
) -> iroh::endpoint::RecvStream {
    let mut header = Vec::with_capacity(12);
    let mut buf = vec![0u8; PUSH_READ];
    // Bytes from the guest, and the time spent waiting on it for them.
    let (mut got, mut waited) = (0u64, Duration::ZERO);
    loop {
        let asked = tokio::time::Instant::now();
        let read = tokio::select! {
            r = tokio::time::timeout(idle, recv.read(&mut buf)) => r,
            _ = stop.wait_for(|s| *s) => return recv,
        };
        waited += asked.elapsed();
        match read {
            Err(_) => {
                stalled.store(true, Ordering::SeqCst);
                break;
            }
            Ok(Err(_)) => break,
            Ok(Ok(None)) => {
                let _ = tx.send(PushChunk::End).await;
                return recv;
            }
            Ok(Ok(Some(n))) => {
                got += n as u64;
                if super::sync::too_slow(got, waited, idle, min_rate) {
                    tracing::debug!("an offered pack came too slowly");
                    stalled.store(true, Ordering::SeqCst);
                    break;
                }
                let data = &buf[..n];
                if header.len() < 12 {
                    let take = (12 - header.len()).min(n);
                    header.extend_from_slice(&data[..take]);
                    if header.len() == 12
                        && header.starts_with(b"PACK")
                        && u32::from_be_bytes([header[8], header[9], header[10], header[11]]) != objects
                    {
                        tracing::debug!("an offered pack's header differs from its head");
                        break;
                    }
                }
                let sent = tokio::select! {
                    r = tx.send(PushChunk::Data(data.to_vec())) => r.is_ok(),
                    _ = stop.wait_for(|s| *s) => return recv,
                };
                if !sent {
                    break;
                }
            }
        }
    }
    let _ = tx.try_send(PushChunk::Fail);
    recv
}

#[cfg(test)]
#[path = "push_tests.rs"]
mod tests;

/// Tell the room how a take went (its answer is not needed: an entry no
/// longer being taken is left as it is).
fn settle(loop_tx: &mpsc::UnboundedSender<LoopIn>, id: u32, taken: bool) {
    let (reply, _) = oneshot::channel();
    let _ = loop_tx.send(LoopIn::Action { action: HostAction::SettleOffer { id, taken }, reply });
}

/// Read the head, hand the body to the server, and answer (module docs).
pub(super) async fn serve_push(
    mut stream: PushStream,
    mut take: PushTake,
    slot: PushSlot,
    mut w: PushWatchers,
    limits: PushLimits,
    server: Arc<dyn PushServer>,
    loop_tx: mpsc::UnboundedSender<LoopIn>,
) {
    let (id, peer) = (take.id, take.peer);
    let started = tokio::time::Instant::now();
    enum Got {
        Read(Result<Result<Option<PushHead>, coroh_proto::codec::CodecError>, tokio::time::error::Elapsed>),
        Revoked,
    }
    let got = {
        let read = tokio::time::timeout(
            limits.head,
            coroh_proto::codec::read_frame_max::<PushHead, _>(&mut stream.recv, offer::PUSH_HEAD_MAX),
        );
        tokio::select! {
            r = read => Got::Read(r),
            () = revoked(&mut w, id, peer) => Got::Revoked,
        }
    };
    let head = match got {
        Got::Revoked => {
            settle(&loop_tx, id, false);
            return stream.refuse(PUSH_REVOKED);
        }
        Got::Read(Err(_)) => {
            settle(&loop_tx, id, false);
            return stream.refuse(PUSH_TIMEOUT);
        }
        Got::Read(Ok(Ok(Some(h)))) if h.n == take.n => h,
        Got::Read(Ok(_)) => {
            settle(&loop_tx, id, false);
            return stream.refuse(PUSH_BAD_REQUEST);
        }
    };
    take.objects = head.objects;
    let (send, recv) = stream.release();
    let mut send = send;
    let (tx, rx) = mpsc::channel(PUSH_CHUNKS);
    let interrupt = Arc::new(AtomicBool::new(false));
    let stalled = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(AtomicBool::new(false));
    let confirm = Confirm { loop_tx: loop_tx.clone(), id, asked: asked.clone() };
    let body = PushBody {
        rx,
        cur: Vec::new(),
        at: 0,
        ended: false,
        interrupt: interrupt.clone(),
        timed_out: stalled.clone(),
        confirm,
    };
    let (stop_tx, stop_rx) = watch::channel(false);
    let pump = tokio::spawn(pump(recv, tx, (limits.idle, limits.min_rate), head.objects, stalled, stop_rx));
    let timed = server.timed();
    let mut answer = server.receive(take, body);
    let wall = async {
        if !timed {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep_until(started + limits.wall).await;
    };
    // A cut is answered at once (the flag set, the stream reset); the
    // server's word is still heard, so a pack kept just before the cut is
    // settled as kept.
    let cut = tokio::select! {
        biased;
        r = &mut answer => Err(r),
        () = unless_asked(&asked, revoked(&mut w, id, peer)) => Ok(PushFail::Revoked),
        () = unless_asked(&asked, wall) => Ok(PushFail::Timeout),
    };
    stop_tx.send_replace(true);
    let outcome = match cut {
        Err(r) => r,
        Ok(why) => {
            interrupt.store(true, Ordering::SeqCst);
            let code = iroh::endpoint::VarInt::from_u32(why.code());
            let _ = send.reset(code);
            if let Ok(mut r) = pump.await {
                let _ = r.stop(code);
            }
            drop(slot);
            let kept = answer.await.is_ok();
            settle(&loop_tx, id, kept);
            return;
        }
    };
    let recv = pump.await.ok();
    drop(slot);
    match outcome {
        Ok(()) => {
            settle(&loop_tx, id, true);
            if send.finish().is_ok() {
                let _ = tokio::time::timeout(coroh_net::FINISH_TIMEOUT, send.stopped()).await;
            }
        }
        Err(f) => {
            settle(&loop_tx, id, false);
            let code = iroh::endpoint::VarInt::from_u32(f.code());
            let _ = send.reset(code);
            if let Some(mut r) = recv {
                let _ = r.stop(code);
            }
        }
    }
}
