//! PUSH streams against a real room on loopback, with a raw (hostile)
//! guest: what the room lets through, and when it cuts.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use coroh_net::{CorohTicket, GuestConn, NetOptions, STREAM_PUSH, dial};
use coroh_proto::crypto::SigningKey;
use coroh_proto::offer::{OFFER_PACK_OBJECTS, OfferState, PUSH_HEAD_MAX};
use coroh_proto::{GuestMsg, HostMsg, IdentityProof, Kind, PROTO_VERSION, RoomKind};
use coroh_room::{HostAction, HostActionError};
use iroh::endpoint::{ReadError, RecvStream, SendStream, VarInt};
use tokio::sync::oneshot;

use super::*;
use crate::host::{GUEST_QUEUE_BYTES, HostHandle, HostSetup, start};
use crate::identity;

const T: Duration = Duration::from_secs(20);
const TIP: Oid = [0xaa; 20];
const BASE: Oid = [0xbb; 20];

async fn timed<F: Future>(f: F) -> F::Output {
    tokio::time::timeout(T, f).await.expect("test step timed out")
}

/// What the fake server does with a body.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Read it whole; `Ok` on a clean end.
    Keep,
    /// Read it whole, then refuse.
    Refuse,
    /// Read it whole, ask the room to keep it, then take this long (ms)
    /// before answering.
    ConfirmFirst(u64),
    /// Read it whole, take this long (ms), then ask the room to keep it.
    ConfirmLast(u64),
}

struct Fake {
    mode: Mode,
    calls: AtomicUsize,
    ended: AtomicUsize,
    /// The bytes of each body read whole (a failed read: `None`).
    bodies: Mutex<Vec<Option<Vec<u8>>>>,
    /// Whether each call saw its interrupt flag set.
    interrupted: Mutex<Vec<bool>>,
    takes: Mutex<Vec<PushTake>>,
    /// The room's answer to each ask to keep.
    confirmed: Mutex<Vec<bool>>,
}

impl Fake {
    fn new(mode: Mode) -> Arc<Fake> {
        Arc::new(Fake {
            mode,
            calls: AtomicUsize::new(0),
            ended: AtomicUsize::new(0),
            bodies: Mutex::default(),
            interrupted: Mutex::default(),
            takes: Mutex::default(),
            confirmed: Mutex::default(),
        })
    }
}

impl PushServer for Fake {
    fn receive(self: Arc<Self>, take: PushTake, mut body: PushBody) -> PushAnswer {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.takes.lock().unwrap().push(take);
        Box::pin(async move {
            let flag = body.interrupt();
            let confirm = body.confirm();
            let read = tokio::task::spawn_blocking(move || {
                let mut all = Vec::new();
                body.read_to_end(&mut all).map(|_| all).ok()
            })
            .await
            .unwrap();
            let ok = read.is_some();
            self.bodies.lock().unwrap().push(read);
            self.interrupted.lock().unwrap().push(flag.load(Ordering::SeqCst));
            self.ended.fetch_add(1, Ordering::SeqCst);
            let ask = async |this: &Fake| {
                let kept = confirm.taken().await;
                this.confirmed.lock().unwrap().push(kept);
                kept
            };
            match (ok, self.mode) {
                (true, Mode::ConfirmFirst(ms)) => {
                    let kept = ask(&self).await;
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    if kept { Ok(()) } else { Err(PushFail::Revoked) }
                }
                (true, Mode::ConfirmLast(ms)) => {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    if ask(&self).await { Ok(()) } else { Err(PushFail::Revoked) }
                }
                (true, Mode::Keep) => Ok(()),
                _ if flag.load(Ordering::SeqCst) => Err(PushFail::Revoked),
                _ => Err(PushFail::Rejected),
            }
        })
    }
}

fn limits(head_ms: u64, idle_ms: u64) -> PushLimits {
    PushLimits {
        head: Duration::from_millis(head_ms),
        idle: Duration::from_millis(idle_ms),
        wall: Duration::from_secs(60),
        min_rate: crate::host::SYNC_MIN_RATE,
    }
}

async fn room(fake: Option<Arc<Fake>>, push_limits: PushLimits) -> HostHandle {
    let key = SigningKey::from_bytes(&[0x11; 32]);
    let me_id = identity::Identity { name: "hana".into(), key, kind: Kind::Person, display: "hana".into() };
    start(HostSetup {
        me_id,
        room_key: None,
        room_lock: None,
        host_name: "hana".into(),
        allow: HashSet::new(),
        known: HashMap::new(),
        join_code: false,
        no_relay: true,
        ticket_file: None,
        kind: RoomKind::CoClaude,
        guest_queue_bytes: GUEST_QUEUE_BYTES,
        sync_request_timeout: coroh_proto::sync::REQUEST_TIMEOUT,
        sync_server: None,
        sync_idle: coroh_proto::sync::IDLE,
        sync_pack_bytes: coroh_proto::sync::PACK_BYTES_DEFAULT,
        sync_min_rate: crate::host::SYNC_MIN_RATE,
        fwd_limits: crate::host::FwdLimits::DEFAULT,
        fwd_notify: None,
        push_server: fake.map(|f| f as Arc<dyn PushServer>),
        push_limits,
    })
    .await
    .unwrap()
}

async fn act(h: &HostHandle, action: HostAction) -> Result<(), HostActionError> {
    let (reply, rx) = oneshot::channel();
    h.loop_tx.send(LoopIn::Action { action, reply }).unwrap();
    timed(rx).await.unwrap()
}

async fn hello(h: &HostHandle, seed: u8) -> GuestConn {
    let ticket: CorohTicket = h.ticket.parse().unwrap();
    let key = iroh::SecretKey::generate();
    let me = EndpointId(*key.public().as_bytes());
    let identity = IdentityProof::sign(&SigningKey::from_bytes(&[seed; 32]), Kind::Person, &me, &h.me);
    let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: format!("g{seed}"), code: None, identity };
    timed(dial(&ticket, hello, NetOptions { secret_key: Some(key), no_relay: true })).await.unwrap()
}

/// A guest the host let in.
async fn joined(h: &HostHandle, seed: u8) -> GuestConn {
    let mut c = hello(h, seed).await;
    let code = match timed(c.rx.recv()).await.unwrap() {
        Some(HostMsg::Pending { code, .. }) => code,
        other => panic!("want Pending, got {other:?}"),
    };
    act(h, HostAction::Admit { code }).await.unwrap();
    c
}

/// Another instance of a guest identity already let in.
async fn instance(h: &HostHandle, seed: u8) -> GuestConn {
    let mut c = hello(h, seed).await;
    match timed(c.rx.recv()).await.unwrap() {
        Some(HostMsg::Welcome { .. }) => c,
        other => panic!("want Welcome, got {other:?}"),
    }
}

/// The next `OfferState` for this guest.
async fn state(c: &mut GuestConn) -> (u32, OfferState) {
    loop {
        match timed(c.rx.recv()).await.unwrap() {
            Some(HostMsg::OfferState { n, state }) => return (n, state),
            Some(_) => continue,
            None => panic!("the host hung up"),
        }
    }
}

async fn offer(c: &mut GuestConn, n: u32) {
    c.tx.send(&GuestMsg::Offer { n, tip: TIP, base: BASE, commits: 2 }).await.unwrap();
    assert_eq!(state(c).await, (n, OfferState::Listed));
}

/// A joined guest with offer `n = 1` listed (room id 1), the switch on.
async fn listed(h: &HostHandle, seed: u8) -> GuestConn {
    act(h, HostAction::AcceptOffers(true)).await.unwrap();
    let mut c = joined(h, seed).await;
    offer(&mut c, 1).await;
    c
}

/// [`listed`], then the host asks for it.
async fn asked(h: &HostHandle, seed: u8) -> GuestConn {
    let mut c = listed(h, seed).await;
    act(h, HostAction::TakeOffer(1)).await.unwrap();
    assert_eq!(state(&mut c).await, (1, OfferState::Take));
    c
}

async fn open_push(c: &GuestConn, then: &[u8]) -> (SendStream, RecvStream) {
    let (mut send, recv) = timed(c.conn.open_bi()).await.unwrap();
    send.write_all(&[STREAM_PUSH]).await.unwrap();
    send.write_all(then).await.unwrap();
    (send, recv)
}

fn head(n: u32, objects: u32) -> Vec<u8> {
    coroh_proto::codec::encode(&PushHead { n, objects }).unwrap()
}

/// A pack header claiming `objects`, then some bytes.
fn pack(objects: u32, extra: usize) -> Vec<u8> {
    let mut p = b"PACK\0\0\0\x02".to_vec();
    p.extend(objects.to_be_bytes());
    p.extend(std::iter::repeat_n(7u8, extra));
    p
}

async fn reset_code(recv: &mut RecvStream) -> Option<u32> {
    let mut buf = [0u8; 64];
    match timed(recv.read(&mut buf)).await {
        Ok(Some(_)) => panic!("the host sent bytes on a PUSH stream"),
        Ok(None) => None,
        Err(ReadError::Reset(c)) => Some(c.into_inner() as u32),
        Err(e) => panic!("unexpected end {e:?}"),
    }
}

async fn assert_reset(recv: &mut RecvStream, code: u32) {
    assert_eq!(reset_code(recv).await, Some(code));
}

async fn reaches(n: &AtomicUsize, want: usize) {
    timed(async {
        while n.load(Ordering::SeqCst) < want {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

#[tokio::test]
async fn a_push_while_offers_are_off_is_refused_unread() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let c = joined(&h, 1).await;
    let start = Instant::now();
    let (_s, mut r) = open_push(&c, &[]).await;
    assert_reset(&mut r, STREAM_REFUSED).await;
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    // No server: refused even with the switch on and a take.
    let h2 = room(None, PushLimits::DEFAULT).await;
    let c2 = asked(&h2, 2).await;
    let (_s, mut r) = open_push(&c2, &head(1, 3)).await;
    assert_reset(&mut r, STREAM_REFUSED).await;
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.shutdown().await;
    h2.shutdown().await;
}

#[tokio::test]
async fn a_push_nobody_asked_for_is_not_asked() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let c = listed(&h, 1).await;
    let (_s, mut r) = open_push(&c, &head(1, 3)).await;
    assert_reset(&mut r, PUSH_NOT_ASKED).await;
    // Asked, but of someone else: another guest, another instance of the
    // offering identity.
    let other = joined(&h, 2).await;
    act(&h, HostAction::TakeOffer(1)).await.unwrap();
    let (_s, mut r) = open_push(&other, &head(1, 3)).await;
    assert_reset(&mut r, PUSH_NOT_ASKED).await;
    let twin = instance(&h, 1).await;
    let (_s, mut r) = open_push(&twin, &head(1, 3)).await;
    assert_reset(&mut r, PUSH_NOT_ASKED).await;
    // A guest still waiting to be let in.
    let mut waiting = hello(&h, 3).await;
    assert!(matches!(timed(waiting.rx.recv()).await.unwrap(), Some(HostMsg::Pending { .. })));
    let (_s, mut r) = open_push(&waiting, &head(1, 3)).await;
    assert_reset(&mut r, STREAM_REFUSED).await;
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.shutdown().await;
}

#[tokio::test]
async fn a_whole_pack_is_taken_and_the_entry_settled() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let mut c = asked(&h, 1).await;
    let body = pack(3, 5000);
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&body).await.unwrap();
    s.finish().unwrap();
    assert_eq!(reset_code(&mut r).await, None, "a clean finish");
    assert_eq!(state(&mut c).await, (1, OfferState::Taken));
    assert_eq!(fake.bodies.lock().unwrap().as_slice(), &[Some(body)]);
    let take = fake.takes.lock().unwrap()[0];
    assert_eq!((take.id, take.n, take.tip, take.base, take.commits, take.objects), (1, 1, TIP, BASE, 2, 3));
    assert_eq!(take.peer, c.me);
    // Taken: a second stream is not asked for.
    let (_s, mut r) = open_push(&c, &head(1, 3)).await;
    assert_reset(&mut r, PUSH_NOT_ASKED).await;
    h.shutdown().await;
}

#[tokio::test]
async fn a_refused_pack_is_rejected_and_counted_as_a_failure() {
    let fake = Fake::new(Mode::Refuse);
    let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let mut c = asked(&h, 1).await;
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&pack(3, 100)).await.unwrap();
    s.finish().unwrap();
    assert_reset(&mut r, PUSH_REJECTED).await;
    assert_eq!(state(&mut c).await, (1, OfferState::Failed));
    // Two more failed takes drop the offer.
    for k in 2..=3 {
        act(&h, HostAction::TakeOffer(1)).await.unwrap();
        assert_eq!(state(&mut c).await, (1, OfferState::Take));
        let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
        s.write_all(&pack(3, 100)).await.unwrap();
        s.finish().unwrap();
        assert_reset(&mut r, PUSH_REJECTED).await;
        let want = if k == 3 { OfferState::Dropped } else { OfferState::Failed };
        assert_eq!(state(&mut c).await, (1, want));
    }
    assert_eq!(act(&h, HostAction::TakeOffer(1)).await, Err(HostActionError::NoSuchOffer));
    h.shutdown().await;
}

#[tokio::test]
async fn a_pack_whose_header_differs_from_its_head_fails() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let c = asked(&h, 1).await;
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&pack(4, 100)).await.unwrap();
    s.finish().unwrap();
    assert_reset(&mut r, PUSH_REJECTED).await;
    assert_eq!(fake.bodies.lock().unwrap().as_slice(), &[None]);
    h.shutdown().await;
}

#[tokio::test]
async fn a_second_stream_is_busy() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let mut c = asked(&h, 1).await;
    let (mut s1, mut r1) = open_push(&c, &head(1, 3)).await;
    s1.write_all(&pack(3, 10)).await.unwrap();
    reaches(&fake.calls, 1).await;
    for _ in 0..3 {
        let (_s, mut r) = open_push(&c, &head(1, 3)).await;
        assert_reset(&mut r, PUSH_BUSY).await;
    }
    // The first is still served, and the control stream still works.
    s1.finish().unwrap();
    assert_eq!(reset_code(&mut r1).await, None);
    assert_eq!(state(&mut c).await, (1, OfferState::Taken));
    h.shutdown().await;
}

#[tokio::test]
async fn bad_heads_are_bad_requests() {
    let over = {
        let mut f = (PUSH_HEAD_MAX as u32 + 1).to_be_bytes().to_vec();
        f.extend(std::iter::repeat_n(1u8, PUSH_HEAD_MAX + 1));
        f
    };
    for bytes in [head(2, 3), head(1, OFFER_PACK_OBJECTS + 1), over, vec![0, 0, 0, 2, 0xff, 0xff]] {
        let fake = Fake::new(Mode::Keep);
        let h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
        let mut c = asked(&h, 1).await;
        let (_s, mut r) = open_push(&c, &bytes).await;
        assert_reset(&mut r, PUSH_BAD_REQUEST).await;
        assert_eq!(state(&mut c).await, (1, OfferState::Failed));
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        h.shutdown().await;
    }
}

#[tokio::test]
async fn no_head_or_a_stalled_body_times_out() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), limits(300, 300)).await;
    let mut c = asked(&h, 1).await;
    let start = Instant::now();
    let (_s, mut r) = open_push(&c, &[]).await;
    assert_reset(&mut r, PUSH_TIMEOUT).await;
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(state(&mut c).await, (1, OfferState::Failed));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    act(&h, HostAction::TakeOffer(1)).await.unwrap();
    assert_eq!(state(&mut c).await, (1, OfferState::Take));
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&pack(3, 10)).await.unwrap();
    // Nothing more: the idle bound ends the body, nothing is kept.
    assert_reset(&mut r, PUSH_REJECTED).await;
    assert_eq!(fake.bodies.lock().unwrap().as_slice(), &[None]);
    h.shutdown().await;
}

/// Once the server has asked the room to keep the take, a revoke no longer
/// cuts the stream (the room said yes: it is kept, and the guest hears a
/// clean finish); asked after a revoke, the room says no.
#[tokio::test]
async fn the_rooms_word_on_keeping_settles_a_take() {
    // Asked first, then the switch goes off while the server finishes.
    let fake = Fake::new(Mode::ConfirmFirst(1500));
    let mut h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let mut host_rx = h.take_host_rx();
    let mut c = asked(&h, 1).await;
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&pack(3, 10)).await.unwrap();
    s.finish().unwrap();
    assert_eq!(state(&mut c).await, (1, OfferState::Taken));
    act(&h, HostAction::AcceptOffers(false)).await.unwrap();
    assert_eq!(reset_code(&mut r).await, None, "not cut once kept");
    assert_eq!(fake.confirmed.lock().unwrap().as_slice(), &[true]);
    assert_eq!(last_list(&mut host_rx).await, vec![(1, OfferPhase::Taken)]);
    h.shutdown().await;

    // Withdrawn while the server works: asked after, the room says no.
    let fake = Fake::new(Mode::ConfirmLast(800));
    let mut h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
    let mut host_rx = h.take_host_rx();
    let mut c = asked(&h, 1).await;
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&pack(3, 10)).await.unwrap();
    s.finish().unwrap();
    reaches(&fake.calls, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.tx.send(&GuestMsg::OfferWithdraw { n: 1 }).await.unwrap();
    assert_eq!(state(&mut c).await, (1, OfferState::Dropped));
    assert_reset(&mut r, PUSH_REVOKED).await;
    reaches(&fake.ended, 1).await;
    timed(async {
        while fake.confirmed.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(fake.confirmed.lock().unwrap().as_slice(), &[false]);
    assert!(last_list(&mut host_rx).await.is_empty());
    h.shutdown().await;
}

/// The last offer list the host's client got, as (id, phase).
async fn last_list(host_rx: &mut mpsc::UnboundedReceiver<HostMsg>) -> Vec<(u32, OfferPhase)> {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut last = Vec::new();
    while let Ok(m) = host_rx.try_recv() {
        if let HostMsg::OfferList(l) = m {
            last = l.iter().map(|e| (e.id, e.phase)).collect();
        }
    }
    last
}

/// A guest that trickles its pack, each byte well within the idle bound,
/// is cut once its average past the grace is under the floor: it can't
/// hold the room's one PUSH slot for the wall clock.
#[tokio::test]
async fn a_trickled_body_is_cut_by_the_rate_floor() {
    let fake = Fake::new(Mode::Keep);
    let h = room(Some(fake.clone()), PushLimits { min_rate: 10_000, ..limits(5000, 400) }).await;
    let c = asked(&h, 1).await;
    let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
    s.write_all(&pack(3, 0)).await.unwrap();
    let start = Instant::now();
    let drip = tokio::spawn(async move {
        for _ in 0..400 {
            if s.write_all(&[7]).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    assert_reset(&mut r, PUSH_REJECTED).await;
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(fake.bodies.lock().unwrap().as_slice(), &[None]);
    drip.abort();
    h.shutdown().await;
}

/// The switch off, a kick, a drop, a withdraw, the room's end mid-body:
/// cut with `PUSH_REVOKED` within a second, the server's flag set, nothing
/// read whole.
#[tokio::test]
async fn cuts_mid_body_are_revoked_at_once() {
    for cut in 0..5 {
        let fake = Fake::new(Mode::Keep);
        let mut h = room(Some(fake.clone()), PushLimits::DEFAULT).await;
        let mut c = asked(&h, 1).await;
        let (mut s, mut r) = open_push(&c, &head(1, 3)).await;
        s.write_all(&pack(3, 1000)).await.unwrap();
        reaches(&fake.calls, 1).await;
        let start = Instant::now();
        match cut {
            0 => act(&h, HostAction::AcceptOffers(false)).await.unwrap(),
            1 => act(&h, HostAction::Kick(c.me)).await.unwrap(),
            2 => act(&h, HostAction::DropOffer(1)).await.unwrap(),
            3 => c.tx.send(&GuestMsg::OfferWithdraw { n: 1 }).await.unwrap(),
            _ => {
                let handle = std::mem::replace(&mut h, room(None, PushLimits::DEFAULT).await);
                handle.shutdown().await;
            }
        }
        reaches(&fake.ended, 1).await;
        assert!(start.elapsed() < Duration::from_secs(1), "cut {cut}: {:?}", start.elapsed());
        assert_eq!(fake.interrupted.lock().unwrap().as_slice(), &[true], "cut {cut}");
        assert_eq!(fake.bodies.lock().unwrap().as_slice(), &[None], "cut {cut}");
        let mut buf = [0u8; 16];
        let ended = timed(r.read(&mut buf)).await;
        assert!(
            matches!(ended, Err(ReadError::Reset(code)) if code == VarInt::from_u32(PUSH_REVOKED))
                || matches!(ended, Err(ReadError::ConnectionLost(_))),
            "cut {cut}: {ended:?}"
        );
        if cut == 3 {
            assert_eq!(state(&mut c).await, (1, OfferState::Dropped));
        }
        h.shutdown().await;
    }
}

/// A flood of offers: the rate and the caps hold, and the host's list
/// stays bounded.
#[tokio::test]
async fn an_offers_flood_is_bounded() {
    let mut h = room(None, PushLimits::DEFAULT).await;
    let mut host_rx = h.take_host_rx();
    act(&h, HostAction::AcceptOffers(true)).await.unwrap();
    let mut c = joined(&h, 1).await;
    for n in 1..=200 {
        c.tx.send(&GuestMsg::Offer { n, tip: [n as u8; 20], base: BASE, commits: 1 }).await.unwrap();
    }
    // Withdrawing the first (listed) offer marks the end of the answers.
    c.tx.send(&GuestMsg::OfferWithdraw { n: 1 }).await.unwrap();
    let mut states = Vec::new();
    loop {
        let (n, s) = state(&mut c).await;
        if (n, s) == (1, OfferState::Dropped) {
            break;
        }
        states.push((n, s));
    }
    let listed = states.iter().filter(|(_, s)| *s == OfferState::Listed).count();
    assert!(listed <= coroh_proto::offer::OFFERS_PER_GUEST, "{listed}");
    // Over the rate: dropped silently, so far fewer answers than offers.
    assert!(states.len() <= coroh_proto::offer::OFFER_RATE_BURST as usize + 1, "{}", states.len());
    let mut longest = 0;
    while let Ok(m) = host_rx.try_recv() {
        if let HostMsg::OfferList(l) = m {
            longest = longest.max(l.len());
        }
    }
    assert!(longest <= coroh_proto::offer::OFFERS_PER_GUEST, "{longest}");
    h.shutdown().await;
}
