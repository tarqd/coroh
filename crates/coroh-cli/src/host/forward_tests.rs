//! Forward streams against a real room on loopback: raw guests play the
//! hostile peer, test TCP servers on the host's loopback stand in for the
//! host's dev server. (A separate `*_tests.rs` file: `transport_only` skips
//! these, so they may open sockets of their own.)

use super::*;
use crate::host::{HostHandle, HostSetup, LoopIn, CLOSE_GRACE, GUEST_QUEUE_BYTES, SYNC_MIN_RATE, start};
use crate::identity;
use coroh_net::{
    CorohTicket, FwdCall, FwdError, FwdReset, GuestConn, NetOptions, STREAM_FORWARD, STREAM_RECV_WINDOW, STREAM_SYNC,
    dial, open_fwd,
};
use coroh_proto::crypto::SigningKey;
use coroh_proto::forward::FWD_RATE_BURST;
use coroh_proto::sync::SyncRefusal;
use coroh_proto::{CodeGrant, GuestMsg, HostMsg, IdentityProof, Kind, MsgSig, PROTO_VERSION, RoomKind, SyncReq, SyncResp};
use coroh_room::{HostAction, HostActionError, RoomInput};
use iroh::endpoint::ReadError;
use std::time::Instant as Clock;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// Bound on any one test step.
const T: Duration = Duration::from_secs(20);
/// How soon a cut must reach both ends.
const CUT: Duration = Duration::from_secs(1);

async fn timed<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(T, f).await.expect("test step timed out")
}

fn by(deadline: Clock) -> tokio::time::Instant {
    tokio::time::Instant::from_std(deadline)
}

// ---------------------------------------------------------------- the room

/// A room like the daemon's (`CoClaude`, approval, no join code).
async fn room_with(limits: FwdLimits) -> HostHandle {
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
        sync_min_rate: SYNC_MIN_RATE,
        fwd_limits: limits,
        fwd_notify: None,
        push_server: None,
        push_limits: crate::host::PushLimits::DEFAULT,
    })
    .await
    .unwrap()
}

async fn room() -> HostHandle {
    room_with(FwdLimits::DEFAULT).await
}

async fn act(h: &HostHandle, action: HostAction) -> Result<(), HostActionError> {
    let (reply, rx) = oneshot::channel();
    h.loop_tx.send(LoopIn::Action { action, reply }).unwrap();
    timed(rx).await.unwrap()
}

async fn share(h: &HostHandle, port: u16) {
    act(h, HostAction::SharePort(port)).await.unwrap();
}

async fn stop(h: &HostHandle, port: u16) {
    act(h, HostAction::StopPort(Some(port))).await.unwrap();
}

fn key_of(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

/// A guest identity's connection, with its Hello answered by `want`.
async fn dial_as(h: &HostHandle, seed: u8) -> (GuestConn, HostMsg) {
    let ticket: CorohTicket = h.ticket.parse().unwrap();
    let key = iroh::SecretKey::generate();
    let me = EndpointId(*key.public().as_bytes());
    let identity = IdentityProof::sign(&key_of(seed), Kind::Person, &me, &h.me);
    let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: format!("g{seed}"), code: None, identity };
    let mut c = timed(dial(&ticket, hello, NetOptions { secret_key: Some(key), no_relay: true })).await.unwrap();
    let first = timed(c.rx.recv()).await.unwrap().unwrap();
    (c, first)
}

/// A guest waiting for the host: its connection and the pairing code.
async fn ask(h: &HostHandle, seed: u8) -> (GuestConn, String) {
    match dial_as(h, seed).await {
        (c, HostMsg::Pending { code, .. }) => (c, code),
        (_, other) => panic!("want Pending, got {other:?}"),
    }
}

/// A guest the host let in.
async fn joined(h: &HostHandle, seed: u8) -> GuestConn {
    let (c, pair) = ask(h, seed).await;
    act(h, HostAction::Admit { code: pair }).await.unwrap();
    c
}

/// Another instance (endpoint) of a guest identity already let in.
async fn instance(h: &HostHandle, seed: u8) -> GuestConn {
    match dial_as(h, seed).await {
        (c, HostMsg::Welcome { .. }) => c,
        (_, other) => panic!("want Welcome, got {other:?}"),
    }
}

/// Wait until no forward stream is being served in the room (every task
/// ended, every slot given back).
async fn drained(fwd: &FwdShared, deadline: Clock) {
    while fwd.streams() != 0 {
        assert!(Clock::now() < deadline, "{} forward streams still served", fwd.streams());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait until `f` holds.
async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Clock::now() + T;
    while !f() {
        assert!(Clock::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------- servers

/// A test server on the host's loopback; accepted connections come out of
/// `accepted`, for the test to serve.
struct Server {
    port: u16,
    accepted: mpsc::UnboundedReceiver<TcpStream>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    async fn on(addr: &str) -> std::io::Result<Server> {
        let l = TcpListener::bind(addr).await?;
        let port = l.local_addr()?.port();
        let (tx, accepted) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                if tx.send(s).is_err() {
                    break;
                }
            }
        });
        Ok(Server { port, accepted, task })
    }

    async fn v4() -> Server {
        Server::on("127.0.0.1:0").await.unwrap()
    }

    async fn next(&mut self) -> TcpStream {
        timed(self.accepted.recv()).await.unwrap()
    }

    /// Nothing connects within `d`.
    async fn no_accept_within(&mut self, d: Duration) {
        if let Ok(Some(s)) = tokio::time::timeout(d, self.accepted.recv()).await {
            panic!("the server saw a connection from {:?}", s.peer_addr());
        }
    }
}

/// A port nothing listens on, on either loopback.
async fn free_port() -> u16 {
    loop {
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        if TcpStream::connect(("::1", port)).await.is_err() {
            return port;
        }
    }
}

/// Read until the connection ends (end of file or an error); it must by
/// `deadline`.
async fn closed_by(tcp: &mut TcpStream, deadline: Clock) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match tokio::time::timeout_at(by(deadline), tcp.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return,
            Ok(Ok(_)) => continue,
            Err(_) => panic!("the host's connection to the server is still open"),
        }
    }
}

// ---------------------------------------------------------------- the guest

fn req(port: u16) -> Vec<u8> {
    coroh_proto::codec::encode(&FwdReq { port }).unwrap()
}

/// A forward stream the host opened for us.
async fn open(c: &GuestConn, port: u16) -> FwdCall {
    timed(open_fwd(&c.conn, port)).await.unwrap()
}

/// How the host refused a forward stream for `port`.
async fn refused(c: &GuestConn, port: u16) -> FwdReset {
    match timed(open_fwd(&c.conn, port)).await {
        Err(FwdError::Reset(r)) => r,
        other => panic!("want a reset, got {other:?}"),
    }
}

/// A forward stream carrying the kind byte and `then`, nothing more.
async fn raw(c: &GuestConn, then: &[u8]) -> (SendStream, RecvStream) {
    let (mut send, recv) = timed(c.conn.open_bi()).await.unwrap();
    send.write_all(&[STREAM_FORWARD]).await.unwrap();
    send.write_all(then).await.unwrap();
    (send, recv)
}

/// The code the host reset our receiving half with, before any byte and
/// by `deadline`.
async fn reset_by(recv: &mut RecvStream, deadline: Clock) -> u32 {
    let mut buf = [0u8; 64];
    match tokio::time::timeout_at(by(deadline), recv.read(&mut buf)).await {
        Ok(Err(ReadError::Reset(code))) => code.into_inner() as u32,
        other => panic!("want a reset by the deadline, got {other:?}"),
    }
}

async fn round_trip(call: &mut FwdCall, tcp: &mut TcpStream) {
    call.send.write_all(b"ping").await.unwrap();
    let mut b = [0u8; 4];
    timed(tcp.read_exact(&mut b)).await.unwrap();
    assert_eq!(&b, b"ping");
    tcp.write_all(b"pong").await.unwrap();
    timed(call.recv.read_exact(&mut b)).await.unwrap();
    assert_eq!(&b, b"pong");
}

/// The next chat line with `text` a guest hears (other frames skipped).
async fn hears_chat(c: &mut GuestConn, text: &str, deadline: Clock) {
    loop {
        match tokio::time::timeout_at(by(deadline), c.rx.recv()).await {
            Ok(Ok(Some(HostMsg::Chat(e)))) if e.text == text => return,
            Ok(Ok(Some(_))) => continue,
            other => panic!("no chat line {text:?} in time: {other:?}"),
        }
    }
}

/// The next frame `pick` takes that a guest hears (other frames skipped).
async fn hears<R>(c: &mut GuestConn, deadline: Clock, mut pick: impl FnMut(HostMsg) -> Option<R>) -> R {
    loop {
        match tokio::time::timeout_at(by(deadline), c.rx.recv()).await {
            Ok(Ok(Some(m))) => {
                if let Some(r) = pick(m) {
                    return r;
                }
            }
            other => panic!("not heard in time: {other:?}"),
        }
    }
}

/// The host's own client hears a chat line with `text`.
async fn host_hears_chat(rx: &mut mpsc::UnboundedReceiver<HostMsg>, text: &str, deadline: Clock) {
    loop {
        match tokio::time::timeout_at(by(deadline), rx.recv()).await {
            Ok(Some(HostMsg::Chat(e))) if e.text == text => return,
            Ok(Some(_)) => continue,
            other => panic!("the host heard no chat line {text:?} in time: {other:?}"),
        }
    }
}

/// A guest sends a signed chat line (its `seq`th).
async fn guest_says(h: &HostHandle, c: &mut GuestConn, seed: u8, seq: u64, text: &str) {
    let sig = MsgSig::sign(&key_of(seed), &h.me, &c.me, seq, text);
    timed(c.tx.send(&GuestMsg::Chat { client_ref: seq, text: text.into(), sig })).await.unwrap();
}

fn host_says(h: &HostHandle, text: &str) {
    h.loop_tx.send(LoopIn::Input(RoomInput::HostLine { text: text.into() })).unwrap();
}

/// One SYNC request: with no repository behind the room, a covered op is
/// answered `unavailable`.
async fn sync_info(c: &GuestConn) -> SyncResp {
    let (mut send, mut recv) = timed(c.conn.open_bi()).await.unwrap();
    send.write_all(&[STREAM_SYNC]).await.unwrap();
    send.write_all(&coroh_proto::codec::encode(&SyncReq::Info { ids: vec![] }).unwrap()).await.unwrap();
    send.finish().unwrap();
    timed(coroh_proto::codec::read_frame(&mut recv)).await.unwrap().unwrap()
}

/// Write until a write moves nothing for 300 ms: the stream is stalled at
/// its window. Returns the bytes written.
async fn fill(send: &mut SendStream) -> u64 {
    let chunk = vec![0x5a; 64 * 1024];
    let mut written = 0u64;
    loop {
        match tokio::time::timeout(Duration::from_millis(300), send.write(&chunk)).await {
            Ok(Ok(n)) => written += n as u64,
            Ok(Err(e)) => panic!("write failed after {written}: {e}"),
            Err(_) => return written,
        }
        assert!(written < 512 * 1024 * 1024, "never stalled");
    }
}

// ---------------------------------------------------------------- cuts

/// Stopping a port mid-stream resets the guest's stream and closes the
/// host's connection to its server within a second.
#[tokio::test]
async fn stopping_the_port_mid_stream_cuts_both_ends_within_a_second() {
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    assert_eq!(h.fwd.counts(srv.port).unwrap().open, 1);
    let deadline = Clock::now() + CUT;
    stop(&h, srv.port).await;
    assert_eq!(reset_by(&mut call.recv, deadline).await, FWD_REVOKED);
    closed_by(&mut tcp, deadline).await;
    drained(&h.fwd, deadline).await;
    h.shutdown().await;
}

/// Stopped while the host's loopback connect is under way (a slow
/// connect): reset within a second, the connect never made, the task gone.
#[tokio::test]
async fn stopping_during_a_slow_connect_cuts_within_a_second() {
    let h = room().await;
    let mut srv = Server::v4().await;
    TEST_DELAYS.lock().unwrap().insert(srv.port, TestDelays { connect: Duration::from_secs(5), ..Default::default() });
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let (_send, mut recv) = raw(&c, &req(srv.port)).await;
    eventually("the stream is being served", || h.fwd.streams() == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let deadline = Clock::now() + CUT;
    stop(&h, srv.port).await;
    assert_eq!(reset_by(&mut recv, deadline).await, FWD_REVOKED);
    drained(&h.fwd, deadline).await;
    srv.no_accept_within(Duration::from_millis(500)).await;
    h.shutdown().await;
}

/// Stopped while the host waits for the request: reset within a second,
/// the task gone.
#[tokio::test]
async fn stopping_during_the_request_read_cuts_within_a_second() {
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let (_send, mut recv) = raw(&c, &[]).await;
    eventually("the stream is being served", || h.fwd.streams() == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let deadline = Clock::now() + CUT;
    stop(&h, srv.port).await;
    assert_eq!(reset_by(&mut recv, deadline).await, FWD_REVOKED);
    drained(&h.fwd, deadline).await;
    srv.no_accept_within(Duration::from_millis(300)).await;
    h.shutdown().await;
}

/// Stopped after the loopback connect, before `FWD_OPEN` is written: no
/// open byte reaches the guest, the stream is reset and the server's
/// connection closed within a second, the task gone.
#[tokio::test]
async fn stopping_before_the_open_is_written_cuts_within_a_second() {
    let h = room().await;
    let mut srv = Server::v4().await;
    TEST_DELAYS.lock().unwrap().insert(srv.port, TestDelays { open: Duration::from_secs(5), ..Default::default() });
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let (_send, mut recv) = raw(&c, &req(srv.port)).await;
    let mut tcp = srv.next().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let deadline = Clock::now() + CUT;
    stop(&h, srv.port).await;
    assert_eq!(reset_by(&mut recv, deadline).await, FWD_REVOKED);
    closed_by(&mut tcp, deadline).await;
    drained(&h.fwd, deadline).await;
    h.shutdown().await;
}

/// A kicked guest's forwards end within a second, without waiting for its
/// connection to close. The guest stops reading its control stream and the
/// host talks until the guest's window is full, so the host's writer is
/// stuck and the connection closes only after the close grace (3 s), as a
/// kick took before forward streams watched the joined members.
#[tokio::test]
async fn a_kicked_guest_is_cut_within_a_second() {
    const { assert!(CLOSE_GRACE.as_millis() > CUT.as_millis()) };
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    // Well past the guest's stream window, well under the guest's queue.
    for i in 0..200 {
        host_says(&h, &format!("{i} {}", "x".repeat(1500)));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let deadline = Clock::now() + CUT;
    act(&h, HostAction::Kick(c.me)).await.unwrap();
    assert_eq!(reset_by(&mut call.recv, deadline).await, FWD_REVOKED);
    closed_by(&mut tcp, deadline).await;
    drained(&h.fwd, deadline).await;
    assert!(c.conn.close_reason().is_none(), "the connection closed first: {:?}", c.conn.close_reason());
    h.shutdown().await;
}

/// The room ending (daemon stop, the lease) closes every forwarded
/// connection within a second.
#[tokio::test]
async fn the_room_ending_cuts_every_forward() {
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let d = joined(&h, 2).await;
    let mut a = open(&c, srv.port).await;
    let mut ta = srv.next().await;
    let mut b = open(&d, srv.port).await;
    let mut tb = srv.next().await;
    round_trip(&mut a, &mut ta).await;
    round_trip(&mut b, &mut tb).await;
    let fwd = h.fwd.clone();
    let deadline = Clock::now() + CUT;
    let ending = tokio::spawn(h.shutdown());
    closed_by(&mut ta, deadline).await;
    closed_by(&mut tb, deadline).await;
    drained(&fwd, deadline).await;
    timed(ending).await.unwrap();
}

/// A guest that ignores the `Ports` frame gains nothing: its open streams
/// to the stopped port are reset, and every new one is `FWD_NOT_SHARED`.
#[tokio::test]
async fn a_guest_ignoring_ports_gets_not_shared_every_time() {
    let h = room().await;
    let mut a = Server::v4().await;
    let mut b = Server::v4().await;
    share(&h, a.port).await;
    share(&h, b.port).await;
    let c = joined(&h, 1).await;
    let mut open_a = Vec::new();
    for _ in 0..3 {
        let mut call = open(&c, a.port).await;
        let mut tcp = a.next().await;
        round_trip(&mut call, &mut tcp).await;
        open_a.push((call, tcp));
    }
    let deadline = Clock::now() + CUT;
    stop(&h, a.port).await;
    for (call, tcp) in &mut open_a {
        assert_eq!(reset_by(&mut call.recv, deadline).await, FWD_REVOKED);
        closed_by(tcp, deadline).await;
    }
    for _ in 0..10 {
        assert_eq!(refused(&c, a.port).await, FwdReset::NotShared);
    }
    a.no_accept_within(Duration::from_millis(200)).await;
    // The port still shared still works.
    let mut call = open(&c, b.port).await;
    let mut tcp = b.next().await;
    round_trip(&mut call, &mut tcp).await;
    h.shutdown().await;
}

// ---------------------------------------------------------------- refusals

/// A port that isn't shared is never connected to: a decoy listener on it
/// sees no connection.
#[tokio::test]
async fn an_unlisted_port_is_not_shared_and_never_connected_to() {
    let h = room().await;
    let shared = Server::v4().await;
    let mut decoy = Server::v4().await;
    share(&h, shared.port).await;
    let c = joined(&h, 1).await;
    for _ in 0..3 {
        assert_eq!(refused(&c, decoy.port).await, FwdReset::NotShared);
    }
    decoy.no_accept_within(Duration::from_millis(500)).await;
    h.shutdown().await;
}

/// Someone not in the room, and a room sharing no port: refused before
/// the request is read (at once, not after the request timeout), and
/// nothing is connected to.
#[tokio::test]
async fn not_joined_or_nothing_shared_is_refused_unread() {
    let h = room().await;
    let mut srv = Server::v4().await;
    let (waiting, _pair) = ask(&h, 1).await;
    let c = joined(&h, 2).await;
    // Nothing shared yet.
    let start = Clock::now();
    let (_s, mut r) = raw(&c, &[]).await;
    assert_eq!(reset_by(&mut r, start + FWD_REQUEST_TIMEOUT / 2).await, STREAM_REFUSED);
    assert_eq!(refused(&c, srv.port).await, FwdReset::Refused);
    share(&h, srv.port).await;
    // Waiting for the host's admission: refused unread.
    let start = Clock::now();
    let (_s, mut r) = raw(&waiting, &[]).await;
    assert_eq!(reset_by(&mut r, start + FWD_REQUEST_TIMEOUT / 2).await, STREAM_REFUSED);
    assert_eq!(refused(&waiting, srv.port).await, FwdReset::Refused);
    srv.no_accept_within(Duration::from_millis(300)).await;
    assert_eq!(h.fwd.streams(), 0);
    h.shutdown().await;
}

/// Port 0, an oversized, garbled or missing request: `FWD_BAD_REQUEST`; a
/// request that never arrives: `FWD_TIMEOUT` after the request timeout.
/// None of them is connected anywhere.
#[tokio::test]
async fn bad_and_silent_requests_are_refused() {
    let wait = Duration::from_millis(500);
    let h = room_with(FwdLimits { request_timeout: wait, ..FwdLimits::DEFAULT }).await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    assert_eq!(refused(&c, 0).await, FwdReset::BadRequest);
    let deadline = Clock::now() + T;
    // A length past FWD_REQ_MAX: refused before the body is read.
    let (_s, mut r) = raw(&c, &((FWD_REQ_MAX as u32 + 1).to_be_bytes())).await;
    assert_eq!(reset_by(&mut r, deadline).await, FWD_BAD_REQUEST);
    // A number past u16.
    let (_s, mut r) = raw(&c, &[0, 0, 0, 3, 0xff, 0xff, 0x04]).await;
    assert_eq!(reset_by(&mut r, deadline).await, FWD_BAD_REQUEST);
    // Finished with no request at all.
    let (mut s, mut r) = raw(&c, &[]).await;
    s.finish().unwrap();
    assert_eq!(reset_by(&mut r, deadline).await, FWD_BAD_REQUEST);
    // Half a request, then nothing.
    let start = Clock::now();
    let (_s, mut r) = raw(&c, &[0, 0, 0, 2, 0xb8]).await;
    assert_eq!(reset_by(&mut r, deadline).await, FWD_TIMEOUT);
    assert!(start.elapsed() >= wait, "{:?}", start.elapsed());
    srv.no_accept_within(Duration::from_millis(200)).await;
    // The guest is still served.
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    h.shutdown().await;
}

/// `FWD_STREAMS_PER_GUEST` per identity across its instances, and
/// `FWD_STREAMS_PER_ROOM` in the room: one past either is `FWD_BUSY`, and
/// a stream ending frees its place.
#[tokio::test]
async fn caps_per_guest_and_per_room() {
    assert_eq!((FWD_STREAMS_PER_GUEST, FWD_STREAMS_PER_ROOM), (32, 128));
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let a = joined(&h, 1).await;
    let b = instance(&h, 1).await;
    let mut held = Vec::new();
    for (conn, n) in [(&a, 20), (&b, 12)] {
        for _ in 0..n {
            held.push((open(conn, srv.port).await, srv.next().await));
        }
    }
    assert_eq!(h.fwd.streams_of(key_of(1).identity()), 32);
    // The second instance has 12 on its connection: the identity's cap.
    assert_eq!(refused(&b, srv.port).await, FwdReset::Busy);
    // One ends: its place is free again.
    let (call, _tcp) = held.pop().unwrap();
    call.cancel();
    eventually("a place frees up", || h.fwd.streams_of(key_of(1).identity()) == 31).await;
    held.push((open(&b, srv.port).await, srv.next().await));
    // Three more identities fill the room.
    let mut guests = Vec::new();
    for seed in 2..=4 {
        let g = joined(&h, seed).await;
        for _ in 0..FWD_STREAMS_PER_GUEST {
            held.push((open(&g, srv.port).await, srv.next().await));
        }
        guests.push(g);
    }
    assert_eq!(h.fwd.streams(), FWD_STREAMS_PER_ROOM);
    let late = joined(&h, 5).await;
    assert_eq!(refused(&late, srv.port).await, FwdReset::Busy);
    let (call, _tcp) = held.pop().unwrap();
    call.cancel();
    eventually("a place frees up", || h.fwd.streams() == FWD_STREAMS_PER_ROOM - 1).await;
    let _last = open(&late, srv.port).await;
    h.shutdown().await;
}

/// The host's backstop rate: never before `FWD_RATE_BURST` streams, then
/// `FWD_RATE`.
#[tokio::test]
async fn the_backstop_rate_answers_only_past_its_burst() {
    let h = room().await;
    let srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let unlisted = free_port().await;
    let mut answered = 0u64;
    loop {
        match refused(&c, unlisted).await {
            FwdReset::NotShared => answered += 1,
            FwdReset::Rate => break,
            other => panic!("after {answered}: {other:?}"),
        }
        assert!(answered <= 2 * FWD_RATE_BURST, "no rate limit after {answered}");
    }
    assert!(answered >= FWD_RATE_BURST, "only {answered} before the limit");
    // Another identity has its own bucket.
    let other = joined(&h, 2).await;
    assert_eq!(refused(&other, unlisted).await, FwdReset::NotShared);
    h.shutdown().await;
}

#[test]
fn the_backstop_rate_is_a_burst_then_a_trickle() {
    let mut r = FwdRate::default();
    let a = IdentityId([1; 32]);
    for _ in 0..FWD_RATE_BURST {
        assert!(r.take(a, Mono::at(1000)));
    }
    assert!(!r.take(a, Mono::at(1000)));
    assert!(r.take(IdentityId([2; 32]), Mono::at(1000)), "per identity");
    // 64 a second: one more after 15.625 ms.
    assert!(!r.take(a, Mono::at(1015)));
    assert!(r.take(a, Mono::at(1016)));
    assert!(!r.take(a, Mono::at(1016)));
}

/// A shared port nothing listens on: `FWD_CONNECT`, distinct from
/// `FWD_NOT_SHARED`.
#[tokio::test]
async fn a_shared_port_nothing_listens_on_is_fwd_connect() {
    let h = room().await;
    let port = free_port().await;
    share(&h, port).await;
    let c = joined(&h, 1).await;
    assert_eq!(refused(&c, port).await, FwdReset::Connect);
    let counts = h.fwd.counts(port).unwrap();
    assert_eq!((counts.open, counts.family), (0, None));
    h.shutdown().await;
}

// ---------------------------------------------------------------- families

/// A server on `::1` only is reached, and reported as `::1`.
#[tokio::test]
async fn a_server_on_v6_only_is_reached_and_reported() {
    let h = room().await;
    let mut srv = Server::on("[::1]:0").await.unwrap();
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    assert_eq!(h.fwd.counts(srv.port).unwrap().family, Some(Family::V6));
    h.shutdown().await;
}

/// Different servers on the two families of one port: the `127.0.0.1` one
/// is always the one reached, and reported.
#[tokio::test]
async fn with_servers_on_both_families_v4_is_always_reached() {
    let (mut v6, mut v4) = loop {
        let v6 = Server::on("[::1]:0").await.unwrap();
        if let Ok(v4) = Server::on(&format!("127.0.0.1:{}", v6.port)).await {
            break (v6, v4);
        }
    };
    let h = room().await;
    share(&h, v4.port).await;
    let c = joined(&h, 1).await;
    for _ in 0..5 {
        let mut call = open(&c, v4.port).await;
        let mut tcp = v4.next().await;
        round_trip(&mut call, &mut tcp).await;
    }
    v6.no_accept_within(Duration::from_millis(300)).await;
    assert_eq!(h.fwd.counts(v4.port).unwrap().family, Some(Family::V4));
    h.shutdown().await;
}

// ---------------------------------------------------------------- copying

/// A half-close passes through both ways (the guest's finish is the
/// server's end of file, and the other way round), and the bytes and
/// connections are counted.
#[tokio::test]
async fn half_close_passes_through_and_bytes_are_counted() {
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;

    // The guest finishes first.
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    assert_eq!(h.fwd.counts(srv.port).unwrap().open, 1);
    call.send.write_all(b"hello").await.unwrap();
    call.send.finish().unwrap();
    let mut got = Vec::new();
    timed(tcp.read_to_end(&mut got)).await.unwrap();
    assert_eq!(got, b"hello");
    tcp.write_all(b"bye").await.unwrap();
    tcp.shutdown().await.unwrap();
    assert_eq!(timed(call.recv.read_to_end(1024)).await.unwrap(), b"bye");

    // The server finishes first.
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    tcp.write_all(b"first").await.unwrap();
    tcp.shutdown().await.unwrap();
    assert_eq!(timed(call.recv.read_to_end(1024)).await.unwrap(), b"first");
    call.send.write_all(b"after").await.unwrap();
    call.send.finish().unwrap();
    let mut got = Vec::new();
    timed(tcp.read_to_end(&mut got)).await.unwrap();
    assert_eq!(got, b"after");

    eventually("both counted and closed", || {
        h.fwd.counts(srv.port) == Some(PortCounts { open: 0, bytes_in: 10, bytes_out: 8, family: Some(Family::V4), listening: Some(true) })
    })
    .await;
    drained(&h.fwd, Clock::now() + T).await;
    h.shutdown().await;
}

/// A forwarded connection with no byte moving for the idle bound is reset
/// with `FWD_TIMEOUT`; bytes moving keep it open.
#[tokio::test]
async fn the_idle_bound_resets_a_quiet_stream() {
    let idle = Duration::from_millis(400);
    let h = room_with(FwdLimits { idle, ..FwdLimits::DEFAULT }).await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    // Talking every 150 ms for over 1 s: not idle.
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        round_trip(&mut call, &mut tcp).await;
    }
    // The last byte moved just now.
    let quiet = Clock::now();
    assert_eq!(reset_by(&mut call.recv, quiet + T).await, FWD_TIMEOUT);
    assert!(quiet.elapsed() >= idle, "{:?}", quiet.elapsed());
    closed_by(&mut tcp, Clock::now() + CUT).await;
    h.shutdown().await;
}

/// A server that never reads holds the guest at the stream's window: the
/// host reads from the stream only as fast as it writes to the server, so
/// what it holds of the stream stays within one window and its copy
/// buffer.
#[tokio::test]
async fn a_non_reading_server_holds_the_guest_at_the_window() {
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, srv.port).await;
    let _tcp = srv.next().await;
    let written = fill(&mut call.send).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let moved = h.fwd.counts(srv.port).unwrap().bytes_in;
    assert!(moved > 0, "the server's socket took nothing");
    let held = written - moved;
    assert!(held <= (STREAM_RECV_WINDOW as usize + COPY_BUF) as u64, "the host took {held} bytes past the server");
    // And it stays stalled.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.fwd.counts(srv.port).unwrap().bytes_in, moved);
    h.shutdown().await;
}

/// Chat goes both ways within a second while a forward moves bytes as fast
/// as it can both ways.
#[tokio::test]
async fn chat_flows_while_a_forward_is_saturated() {
    let mut h = room().await;
    let mut host_rx = h.take_host_rx();
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let mut c = joined(&h, 1).await;
    let call = open(&c, srv.port).await;
    let tcp = srv.next().await;
    // The server reads everything and writes as fast as it can.
    let server = tokio::spawn(async move {
        let (mut r, mut w) = tcp.into_split();
        let sink = tokio::spawn(async move { tokio::io::copy(&mut r, &mut tokio::io::sink()).await });
        let chunk = vec![0xc3; 64 * 1024];
        while w.write_all(&chunk).await.is_ok() {}
        sink.abort();
    });
    // So does the guest.
    let FwdCall { mut send, mut recv } = call;
    let up = tokio::spawn(async move {
        let chunk = vec![0x3c; 64 * 1024];
        while send.write_all(&chunk).await.is_ok() {}
    });
    let down = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(Some(_)) = recv.read(&mut buf).await {}
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = h.fwd.counts(srv.port).unwrap();
    for i in 1..=3u64 {
        let line = format!("host line {i}");
        let deadline = Clock::now() + CUT;
        host_says(&h, &line);
        hears_chat(&mut c, &line, deadline).await;
        let line = format!("guest line {i}");
        let deadline = Clock::now() + CUT;
        guest_says(&h, &mut c, 1, i, &line).await;
        host_hears_chat(&mut host_rx, &line, deadline).await;
    }
    let after = h.fwd.counts(srv.port).unwrap();
    assert!(after.bytes_in > before.bytes_in && after.bytes_out > before.bytes_out, "{before:?} {after:?}");
    for t in [server, up, down] {
        t.abort();
    }
    h.shutdown().await;
}

/// After stalling, the control stream and SYNC still work: a chat line
/// each way, a `Ports` frame and a `Kicked` frame each within a second,
/// and a SYNC answer. Nothing before the kick drops the guest.
async fn control_survives(h: &mut HostHandle, host_rx: &mut mpsc::UnboundedReceiver<HostMsg>, c: &mut GuestConn, port: u16) {
    let deadline = Clock::now() + CUT;
    host_says(h, "still here?");
    hears_chat(c, "still here?", deadline).await;
    let deadline = Clock::now() + CUT;
    guest_says(h, c, 1, 1, "yes").await;
    host_hears_chat(host_rx, "yes", deadline).await;
    let other = free_port().await;
    let deadline = Clock::now() + CUT;
    share(h, other).await;
    let mut want = vec![port, other];
    want.sort();
    let got = hears(c, deadline, |m| match m {
        HostMsg::Ports { ports } => Some(ports),
        _ => None,
    })
    .await;
    assert_eq!(got, want);
    act(h, HostAction::CodeGrant(CodeGrant::ALL)).await.unwrap();
    assert_eq!(sync_info(c).await, SyncResp::Refused(SyncRefusal::Unavailable));
    let deadline = Clock::now() + CUT;
    act(h, HostAction::Kick(c.me)).await.unwrap();
    hears(c, deadline, |m| matches!(m, HostMsg::Kicked { .. }).then_some(())).await;
}

/// 32 forward streams to a server that never reads, each stalled at its
/// window: the control stream and SYNC are not held up.
#[tokio::test]
async fn stalled_forwards_to_a_non_reading_server_leave_control_alone() {
    let mut h = room().await;
    let mut host_rx = h.take_host_rx();
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let mut c = joined(&h, 1).await;
    let mut tcps = Vec::new();
    let mut fills = tokio::task::JoinSet::new();
    for _ in 0..FWD_STREAMS_PER_GUEST {
        let mut call = open(&c, srv.port).await;
        tcps.push(srv.next().await);
        fills.spawn(async move {
            let n = fill(&mut call.send).await;
            (call, n)
        });
    }
    let mut calls = Vec::new();
    while let Some(r) = timed(fills.join_next()).await {
        let (call, n) = r.unwrap();
        assert!(n >= STREAM_RECV_WINDOW as u64, "stalled after {n}");
        calls.push(call);
    }
    control_survives(&mut h, &mut host_rx, &mut c, srv.port).await;
    h.shutdown().await;
}

/// 32 forward streams whose guest never reads the server's answer, each
/// stalled at its window: the control stream and SYNC are not held up.
#[tokio::test]
async fn stalled_forwards_the_guest_does_not_read_leave_control_alone() {
    let mut h = room().await;
    let mut host_rx = h.take_host_rx();
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let mut c = joined(&h, 1).await;
    let mut calls = Vec::new();
    let mut writers = Vec::new();
    for _ in 0..FWD_STREAMS_PER_GUEST {
        calls.push(open(&c, srv.port).await);
        let mut tcp = srv.next().await;
        writers.push(tokio::spawn(async move {
            let chunk = vec![0x77; 64 * 1024];
            while tcp.write_all(&chunk).await.is_ok() {}
        }));
    }
    // Until the host's copies are stalled: nothing more goes out.
    let mut last = u64::MAX;
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let now = h.fwd.counts(srv.port).unwrap().bytes_out;
        if now == last {
            break;
        }
        last = now;
    }
    assert!(
        last >= FWD_STREAMS_PER_GUEST as u64 * (STREAM_RECV_WINDOW as usize - COPY_BUF) as u64,
        "only {last} went out"
    );
    control_survives(&mut h, &mut host_rx, &mut c, srv.port).await;
    for w in writers {
        w.abort();
    }
    h.shutdown().await;
}

// ---------------------------------------------------------------- review fixes

/// Send a host action to the room loop without waiting for its answer.
fn queue(h: &HostHandle, action: HostAction) -> oneshot::Receiver<Result<(), HostActionError>> {
    let (reply, rx) = oneshot::channel();
    h.loop_tx.send(LoopIn::Action { action, reply }).unwrap();
    rx
}

/// A stop and a share of the same port queued back to back, before the
/// serving task looks: the watch keeps only the latest list (the port on
/// it), but the stop still cuts the open forward within a second, and the
/// new share's counters start at zero with nothing left uncounted.
async fn stop_then_reshare_cuts() {
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    let deadline = Clock::now() + CUT;
    let stopped = queue(&h, HostAction::StopPort(Some(srv.port)));
    let shared = queue(&h, HostAction::SharePort(srv.port));
    timed(stopped).await.unwrap().unwrap();
    timed(shared).await.unwrap().unwrap();
    assert_eq!(reset_by(&mut call.recv, deadline).await, FWD_REVOKED);
    closed_by(&mut tcp, deadline).await;
    drained(&h.fwd, deadline).await;
    let counts = h.fwd.counts(srv.port).unwrap();
    assert_eq!((counts.open, counts.bytes_in, counts.bytes_out), (0, 0, 0));
    // The new share works.
    let mut call = open(&c, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    assert_eq!(h.fwd.counts(srv.port).unwrap().open, 1);
    h.shutdown().await;
}

#[tokio::test]
async fn a_stop_then_reshare_queued_together_still_cuts() {
    stop_then_reshare_cuts().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_then_reshare_queued_together_still_cuts_multi_thread() {
    stop_then_reshare_cuts().await;
}

/// The host consented to the loopback that answered: once a share has its
/// family, a server that comes up later on the other family of the same
/// number is never reached, even while the first one runs; once the first
/// one is gone the stream is `FWD_CONNECT` and the port shows nothing
/// listening.
#[tokio::test]
async fn a_shared_port_keeps_to_the_family_that_answered() {
    // Without a consented family (an in-process share): the first connect
    // that succeeds fixes it.
    let mut six = loop {
        let s = Server::on("[::1]:0").await.unwrap();
        if TcpStream::connect(("127.0.0.1", s.port)).await.is_err() {
            break s;
        }
    };
    let port = six.port;
    let h = room().await;
    share(&h, port).await;
    let c = joined(&h, 1).await;
    let mut call = open(&c, port).await;
    let mut tcp = six.next().await;
    round_trip(&mut call, &mut tcp).await;
    assert_eq!(h.fwd.counts(port).unwrap().family, Some(Family::V6));
    let mut squatter = Server::on(&format!("127.0.0.1:{port}")).await.expect("127.0.0.1 next to [::1] on one port");
    for _ in 0..3 {
        let mut call = open(&c, port).await;
        let mut tcp = six.next().await;
        round_trip(&mut call, &mut tcp).await;
    }
    squatter.no_accept_within(Duration::from_millis(300)).await;
    drop(six);
    assert_eq!(refused(&c, port).await, FwdReset::Connect);
    squatter.no_accept_within(Duration::from_millis(300)).await;
    let counts = h.fwd.counts(port).unwrap();
    assert_eq!((counts.family, counts.listening), (Some(Family::V6), Some(false)));

    // With a consented family (the daemon's share): fixed before any
    // stream, even if the other family answers first.
    let (mut six, mut squatter) = loop {
        let six = Server::on("[::1]:0").await.unwrap();
        if let Ok(v4) = Server::on(&format!("127.0.0.1:{}", six.port)).await {
            break (six, v4);
        }
    };
    h.fwd.consent(six.port, Family::V6);
    share(&h, six.port).await;
    assert_eq!(h.fwd.counts(six.port).unwrap().family, Some(Family::V6));
    for _ in 0..3 {
        let mut call = open(&c, six.port).await;
        let mut tcp = six.next().await;
        round_trip(&mut call, &mut tcp).await;
    }
    squatter.no_accept_within(Duration::from_millis(300)).await;
    h.shutdown().await;
}

/// A guest that never lets the answer through (no stream credit, here a
/// pause before the write) holds nothing past the connect bound: the
/// stream is reset with `FWD_TIMEOUT` and the server's connection closed.
#[tokio::test]
async fn an_answer_that_cannot_be_written_is_bounded() {
    let bound = Duration::from_millis(400);
    let h = room_with(FwdLimits { connect_timeout: bound, ..FwdLimits::DEFAULT }).await;
    let mut srv = Server::v4().await;
    TEST_DELAYS.lock().unwrap().insert(srv.port, TestDelays { open: Duration::from_secs(30), ..Default::default() });
    share(&h, srv.port).await;
    let c = joined(&h, 1).await;
    let start = Clock::now();
    let (_send, mut recv) = raw(&c, &req(srv.port)).await;
    let mut tcp = srv.next().await;
    assert_eq!(reset_by(&mut recv, start + bound + CUT).await, FWD_TIMEOUT);
    assert!(start.elapsed() >= bound, "{:?}", start.elapsed());
    closed_by(&mut tcp, Clock::now() + CUT).await;
    drained(&h.fwd, Clock::now() + CUT).await;
    assert_eq!(h.fwd.counts(srv.port).unwrap().open, 0);
    h.shutdown().await;
}

/// At most `FWD_INSTANCES_PER_GUEST` instances (connections) of one
/// identity hold forward streams at once, so what the host can be made to
/// hold toward one identity is that many connections' send windows: one
/// more instance is `FWD_BUSY` until one of them has none open.
#[tokio::test]
async fn forward_streams_of_one_identity_come_from_a_few_instances() {
    assert_eq!(FWD_INSTANCES_PER_GUEST, 4);
    let h = room().await;
    let mut srv = Server::v4().await;
    share(&h, srv.port).await;
    let first = joined(&h, 1).await;
    let mut conns = vec![first];
    for _ in 1..=FWD_INSTANCES_PER_GUEST {
        conns.push(instance(&h, 1).await);
    }
    let mut held = Vec::new();
    for c in &conns[..FWD_INSTANCES_PER_GUEST] {
        held.push((open(c, srv.port).await, srv.next().await));
        // A second stream on an instance already counted is fine.
        held.push((open(c, srv.port).await, srv.next().await));
    }
    let extra = &conns[FWD_INSTANCES_PER_GUEST];
    assert_eq!(refused(extra, srv.port).await, FwdReset::Busy);
    // Another identity is not held to this one's instances.
    let other = joined(&h, 2).await;
    let _o = (open(&other, srv.port).await, srv.next().await);
    // The first instance's streams end: the extra one may open.
    let (a, _) = held.remove(0);
    let (b, _) = held.remove(0);
    a.cancel();
    b.cancel();
    eventually("the first instance holds none", || h.fwd.streams_of(key_of(1).identity()) == 2 * (FWD_INSTANCES_PER_GUEST - 1)).await;
    let mut call = open(extra, srv.port).await;
    let mut tcp = srv.next().await;
    round_trip(&mut call, &mut tcp).await;
    h.shutdown().await;
}
