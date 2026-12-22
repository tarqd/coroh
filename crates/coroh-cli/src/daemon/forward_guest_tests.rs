//! The guest's local end against a real room on loopback (bytes round
//! trip) and against a scripted host (the bind rule, caps, pacing, the
//! host's answers). Test listeners of the guest's "own" stand for its own
//! servers. (A separate `*_tests.rs` file: `transport_only` skips these, so
//! they may open sockets of their own.)

use std::collections::{HashMap, HashSet};
use std::time::Instant as Clock;

use coroh_net::{FwdStream, GuestConn, HostConn, HostEndpoint, NetOptions, dial};
use coroh_proto::crypto::SigningKey;
use coroh_proto::forward::{
    FWD_BAD_REQUEST, FWD_BUSY, FWD_CONNECT, FWD_NOT_SHARED, FWD_OPEN, FWD_RATE, FWD_REQ_MAX, FWD_REVOKED, FWD_TIMEOUT,
};
use coroh_proto::{EndpointId, FwdReq, GuestMsg, HostMsg, IdentityProof, Kind, PROTO_VERSION, RoomKind};
use coroh_room::HostAction;
use iroh::endpoint::ReadError;
use tokio::sync::oneshot;

use super::*;
use crate::daemon::guest_role::port_links;
use crate::host::{FwdLimits, GUEST_QUEUE_BYTES, HostHandle, HostSetup, LoopIn, SYNC_MIN_RATE, start};
use crate::identity;

/// Written while a test needs a port it closed to be closed at once, read by
/// `changes_tests` around each `git` it starts: on macOS a child started just
/// as a listener is made inherits it, and keeps it open until it ends.
pub(crate) static NO_CHILDREN: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// Bound on any one test step.
const T: Duration = Duration::from_secs(20);
/// How soon a cut must reach the local client.
const CUT: Duration = Duration::from_secs(1);

async fn timed<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(T, f).await.expect("test step timed out")
}

/// Whether this machine has IPv6 loopback; a family case without it is
/// skipped (unless `COROH_REQUIRE_IPV6` is set).
fn have_v6(case: &str) -> bool {
    if v6_loopback() {
        return true;
    }
    assert!(std::env::var_os("COROH_REQUIRE_IPV6").is_none(), "{case}: no ::1 here, and COROH_REQUIRE_IPV6 is set");
    eprintln!("skipped: {case} (no ::1 here)");
    false
}

/// A port nothing listens on, on either loopback.
async fn free_port() -> u16 {
    loop {
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        if TcpStream::connect(("127.0.0.1", port)).await.is_err() && TcpStream::connect(("::1", port)).await.is_err() {
            return port;
        }
    }
}

async fn connect(port: u16) -> std::io::Result<TcpStream> {
    TcpStream::connect(("127.0.0.1", port)).await
}

/// The local client's connection ends (end of file or an error) by `within`.
async fn closed_within(tcp: &mut TcpStream, within: Duration) {
    let deadline = tokio::time::Instant::now() + within;
    let mut buf = [0u8; 4096];
    loop {
        match tokio::time::timeout_at(deadline, tcp.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return,
            Ok(Ok(_)) => continue,
            Err(_) => panic!("the local connection is still open after {within:?}"),
        }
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

fn last(ports: &GuestPorts, port: u16) -> Option<Reason> {
    ports.view().into_iter().find(|p| p.port == port).and_then(|p| p.last)
}

fn local_of(ports: &GuestPorts, port: u16) -> Option<u16> {
    ports.view().into_iter().find(|p| p.port == port).and_then(|p| p.local)
}

// ---------------------------------------------------------------- a scripted host

/// A host endpoint driven by hand, and one guest connection to it.
struct Fake {
    ep: HostEndpoint,
    _host: HostConn,
    guest: GuestConn,
}

impl Fake {
    async fn new() -> Fake {
        let ep = HostEndpoint::bind(NetOptions { secret_key: None, no_relay: true }).await.unwrap();
        let ticket = ep.ticket().await.unwrap();
        let key = iroh::SecretKey::generate();
        let me = EndpointId(*key.public().as_bytes());
        let identity = IdentityProof::sign(&SigningKey::from_bytes(&[7; 32]), Kind::Person, &me, &ep.peer_id());
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: "gus".into(), code: None, identity };
        let guest = timed(dial(&ticket, hello, NetOptions { secret_key: Some(key), no_relay: true })).await.unwrap();
        let host = timed(ep.accept()).await.unwrap();
        Fake { ep, _host: host, guest }
    }

    fn ports(&self, cfg: PortsConfig) -> GuestPorts {
        GuestPorts::new(cfg, Arc::new(Mutex::new(Some(self.guest.conn.clone()))))
    }

    /// The next forward stream and the port its request names.
    async fn next(&self) -> (FwdStream, u16) {
        let mut s = timed(self.ep.accept_fwd()).await.unwrap();
        let req = timed(coroh_proto::codec::read_frame_max::<FwdReq, _>(&mut s.recv, FWD_REQ_MAX)).await.unwrap().unwrap();
        (s, req.port)
    }

    /// No forward stream arrives within `d`.
    async fn none_within(&self, d: Duration) {
        if let Ok(Some(s)) = tokio::time::timeout(d, self.ep.accept_fwd()).await {
            panic!("a forward stream arrived: {s:?}");
        }
    }

    /// The next forward stream, answered with `FWD_OPEN`.
    async fn opened(&self) -> FwdStream {
        let (mut s, _) = self.next().await;
        s.send.write_all(&[FWD_OPEN]).await.unwrap();
        s
    }
}

/// Offer `port` and open it.
async fn opened(ports: &GuestPorts, port: u16) -> u16 {
    ports.offer(vec![port]);
    let v = ports.open(port, None).await.unwrap();
    assert!(v.opened);
    v.local.unwrap()
}

// ---------------------------------------------------------------- a real room

/// A room like the daemon's, and a guest let in.
async fn room_and_guest() -> (HostHandle, GuestConn) {
    let me_id = identity::Identity { name: "hana".into(), key: SigningKey::from_bytes(&[0x11; 32]), kind: Kind::Person, display: "hana".into() };
    let h = start(HostSetup {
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
        fwd_limits: FwdLimits::DEFAULT,
        fwd_notify: None,
        push_server: None,
        push_limits: crate::host::PushLimits::DEFAULT,
    })
    .await
    .unwrap();
    let ticket: coroh_net::CorohTicket = h.ticket.parse().unwrap();
    let key = iroh::SecretKey::generate();
    let me = EndpointId(*key.public().as_bytes());
    let identity = IdentityProof::sign(&SigningKey::from_bytes(&[0x22; 32]), Kind::Person, &me, &h.me);
    let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: "gus".into(), code: None, identity };
    let mut c = timed(dial(&ticket, hello, NetOptions { secret_key: Some(key), no_relay: true })).await.unwrap();
    let Some(HostMsg::Pending { code, .. }) = timed(c.rx.recv()).await.unwrap() else { panic!("not pending") };
    act(&h, HostAction::Admit { code }).await;
    (h, c)
}

async fn act(h: &HostHandle, action: HostAction) {
    let (reply, rx) = oneshot::channel();
    h.loop_tx.send(LoopIn::Action { action, reply }).unwrap();
    timed(rx).await.unwrap().unwrap();
}

/// Bytes both ways through a real room to a test server on the host's
/// loopback, a half-close passing through each way, and the counters.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bytes_round_trip_through_a_real_room() {
    let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s_port = srv.local_addr().unwrap().port();
    let (h, guest) = room_and_guest().await;
    act(&h, HostAction::SharePort(s_port)).await;
    let ports = GuestPorts::new(PortsConfig::default(), Arc::new(Mutex::new(Some(guest.conn.clone()))));
    ports.offer(vec![s_port]);
    // The host's server holds that number on this machine's 127.0.0.1: the
    // guest would take another.
    ports.predict().await;
    assert_eq!(local_of(&ports, s_port), None);
    let local = ports.open(s_port, None).await.unwrap().local.unwrap();
    assert_ne!(local, s_port);
    assert!(local >= PORT_MIN);

    let mut client = connect(local).await.unwrap();
    client.write_all(b"GET / marker-from-guest").await.unwrap();
    // The guest's probes (the prediction's and the open's) connected and
    // hung up without a byte: skip them.
    let (mut server, buf) = loop {
        let (mut server, _) = timed(srv.accept()).await.unwrap();
        let mut buf = vec![0u8; 23];
        if timed(server.read_exact(&mut buf)).await.is_ok() {
            break (server, buf);
        }
    };
    assert_eq!(buf, b"GET / marker-from-guest");
    server.write_all(b"body-from-host").await.unwrap();
    let mut back = vec![0u8; 14];
    timed(client.read_exact(&mut back)).await.unwrap();
    assert_eq!(back, b"body-from-host");
    // The guest's half-close reaches the server; the server can still answer.
    client.shutdown().await.unwrap();
    let mut rest = Vec::new();
    timed(server.read_to_end(&mut rest)).await.unwrap();
    assert!(rest.is_empty());
    server.write_all(b"bye").await.unwrap();
    drop(server);
    let mut tail = Vec::new();
    timed(client.read_to_end(&mut tail)).await.unwrap();
    assert_eq!(tail, b"bye");
    let v = ports.view().pop().unwrap();
    assert_eq!((v.sent, v.received), (23, 17));
    eventually("the connection given back", || ports.conns() == 0).await;
    assert_eq!(v.last, None, "an ordinary close leaves no reason");
    drop(h);
}

// ---------------------------------------------------------------- the bind rule

/// Nothing listens before the press; with both families free the host's
/// number is taken, on both loopbacks and nothing else; the state shows the
/// number before and after; a close refuses at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_number_when_both_families_are_free() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig::default());
    let p = free_port().await;
    ports.offer(vec![p]);
    assert!(connect(p).await.is_err(), "nothing listens before the press");
    assert!(TcpStream::connect(("::1", p)).await.is_err());
    ports.predict().await;
    let before = ports.view();
    assert_eq!((before[0].local, before[0].opened), (Some(p), false));
    assert_eq!(ports.open(p, Some(p)).await.unwrap().local, Some(p));
    let after = ports.view();
    assert_eq!((after[0].local, after[0].opened), (Some(p), true));
    let bound = ports.bound(p);
    assert!(bound.iter().all(|a| a.ip().is_loopback() && a.port() == p), "{bound:?}");
    if v6_loopback() {
        assert_eq!(bound.len(), 2, "{bound:?}");
        assert!(bound[0].is_ipv4() && bound[1].is_ipv6(), "{bound:?}");
        assert!(after[0].v6);
    } else {
        assert_eq!(bound.len(), 1);
    }
    let _c = connect(p).await.unwrap();
    // Opening again is no change.
    assert_eq!(ports.open(p, Some(p)).await.unwrap().local, Some(p));
    assert_eq!(ports.close(Some(p)), Vec::<u16>::new());
    assert!(connect(p).await.is_err(), "a closed port refuses at once");
}

/// A listener of the guest's own already on the port, on the wildcard
/// address of either family: a press for the host's number is refused as
/// changed, the guest takes another number, and the listener still gets
/// its own traffic.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wildcard_listener_keeps_its_port() {
    let fake = Fake::new().await;
    let mut wild = vec!["0.0.0.0:0"];
    if have_v6("a listener on the v6 wildcard") {
        wild.push("[::]:0");
    }
    for addr in wild {
        let own = TcpListener::bind(addr).await.unwrap();
        let p = own.local_addr().unwrap().port();
        let ports = fake.ports(PortsConfig::default());
        ports.offer(vec![p]);
        ports.predict().await;
        assert_eq!(local_of(&ports, p), None, "{addr}: the prediction says another number");
        assert_eq!(ports.open(p, Some(p)).await, Err(OpenError::Changed(None)), "{addr}: the host's number is taken");
        let local = ports.open(p, None).await.unwrap().local.unwrap();
        assert!(local != p && local >= PORT_MIN, "{addr}: {local}");
        assert_eq!(local_of(&ports, p), Some(local), "the state shows the number taken");
        assert!(ports.bound(p).iter().all(|a| a.ip().is_loopback() && a.port() == local));
        // The guest's own server still gets its own traffic: the probes'
        // connections (sent nothing) drained first, then a marker.
        while let Ok(Ok((mut probe, _))) = tokio::time::timeout(Duration::from_millis(200), own.accept()).await {
            let mut b = [0u8; 1];
            assert_eq!(timed(probe.read(&mut b)).await.unwrap_or(0), 0, "a probe sent a byte");
        }
        let mut c = connect(p).await.unwrap();
        c.write_all(b"own-marker").await.unwrap();
        let (mut mine, _) = timed(own.accept()).await.unwrap();
        let mut got = [0u8; 10];
        timed(mine.read_exact(&mut got)).await.unwrap();
        assert_eq!(&got, b"own-marker", "{addr}");
        ports.end();
    }
}

/// A listener of the guest's own on one family of the port only: the guest
/// takes another number, on both families (never the other family of
/// the host's number).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listener_on_one_family_keeps_its_port() {
    if !have_v6("listeners on one family") {
        return;
    }
    let fake = Fake::new().await;
    for addr in ["[::1]:0", "127.0.0.1:0"] {
        let own = TcpListener::bind(addr).await.unwrap();
        let p = own.local_addr().unwrap().port();
        let ports = fake.ports(PortsConfig::default());
        ports.offer(vec![p]);
        ports.predict().await;
        assert_eq!(local_of(&ports, p), None, "{addr}: the prediction says another number");
        assert_eq!(ports.open(p, Some(p)).await, Err(OpenError::Changed(None)), "{addr}: never one family of the host's number");
        let local = ports.open(p, None).await.unwrap().local.unwrap();
        assert!(local != p && local >= PORT_MIN, "{addr}: {local}");
        let bound = ports.bound(p);
        assert_eq!(bound.len(), 2, "{addr}: {bound:?}");
        assert!(bound.iter().all(|a| a.ip().is_loopback() && a.port() == local), "{bound:?}");
        ports.end();
        drop(own);
    }
}

/// A port below 1024 is never taken, whatever the host offers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn never_below_1024() {
    let fake = Fake::new().await;
    for p in [1, 80, 443, 1023] {
        let ports = fake.ports(PortsConfig::default());
        ports.offer(vec![p]);
        ports.predict().await;
        assert_eq!(local_of(&ports, p), None, "{p}");
        assert_eq!(ports.open(p, Some(p)).await, Err(OpenError::Changed(None)), "{p}");
        let local = ports.open(p, None).await.unwrap().local.unwrap();
        assert!(local >= PORT_MIN, "{p}: {local}");
        ports.end();
    }
}

/// Without IPv6 loopback (the test knob), `127.0.0.1` alone is bound and
/// the plain link names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_v6_only_127_0_0_1_is_bound() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig { no_v6: true, ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let bound = ports.bound(p);
    assert_eq!(bound.len(), 1, "{bound:?}");
    assert!(bound[0].is_ipv4() && bound[0].ip().is_loopback(), "{bound:?}");
    let v = ports.view().pop().unwrap();
    assert!(!v.v6);
    let (named, plain) = port_links(p, local, v.v6, "0a1b2c3d");
    assert_eq!(plain, format!("http://127.0.0.1:{local}/"));
    assert_eq!(named, format!("http://{p}.0a1b2c3d.coroh.localhost:{local}/"));
    assert_eq!(port_links(p, local, true, "0a1b2c3d").1, format!("http://localhost:{local}/"));
}

// ---------------------------------------------------------------- caps and pacing

/// At the connection cap the listener accepts and closes at once; a slot
/// given back lets the next one through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn at_the_cap_a_connection_is_closed_at_once() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig { conn_cap: 2, ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let a = connect(local).await.unwrap();
    let mut sa = fake.opened().await;
    let _b = connect(local).await.unwrap();
    let _sb = fake.opened().await;
    let t0 = Clock::now();
    let mut c = connect(local).await.unwrap();
    closed_within(&mut c, Duration::from_millis(500)).await;
    assert!(t0.elapsed() < Duration::from_millis(500));
    fake.none_within(Duration::from_millis(300)).await;
    assert_eq!(last(&ports, p), Some(Reason::Full));
    // A local client gone and the host's side finished: the slot is free.
    drop(a);
    sa.send.finish().unwrap();
    eventually("a slot given back", || ports.conns() == 1).await;
    let _d = connect(local).await.unwrap();
    let _sd = fake.opened().await;
}

/// Past the pacing burst a connection waits for a token, and is closed
/// after about 2 s when none comes; one that gets a token goes through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn past_the_burst_a_connection_waits_for_a_token() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig { burst: 1, per_sec: 0, ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let _a = connect(local).await.unwrap();
    let _sa = fake.opened().await;
    let t0 = Clock::now();
    let mut b = connect(local).await.unwrap();
    closed_within(&mut b, Duration::from_secs(4)).await;
    let waited = t0.elapsed();
    assert!(waited >= Duration::from_millis(1800) && waited < Duration::from_millis(3500), "{waited:?}");
    fake.none_within(Duration::from_millis(200)).await;
    assert_eq!(last(&ports, p), Some(Reason::Paced));

    // A refill within the wait: the waiting connection goes through.
    let ports = fake.ports(PortsConfig { burst: 1, per_sec: 2, ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let _c = connect(local).await.unwrap();
    let _sc = fake.opened().await;
    let t0 = Clock::now();
    let _d = connect(local).await.unwrap();
    let _sd = fake.opened().await;
    assert!(t0.elapsed() >= Duration::from_millis(300), "{:?}", t0.elapsed());
}

/// The pacing serves waiting connections in the order they came: with the
/// burst gone, five connections that wait are not starved by a sixth that
/// asks again each time it gets a token (a browser's six connections to a
/// server without keep-alive). Each of the five gets a token within the
/// wait, in order. (P4-9: polling a shared count let the late asker take
/// every token, because tokio wakes the timers of one millisecond last in,
/// first out.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pacing_serves_waiting_connections_in_order() {
    let bucket = Arc::new(Bucket::new(1, 20));
    assert!(bucket.take(Duration::ZERO).await, "the burst");
    let order = Arc::new(Mutex::new(Vec::new()));
    // The five come one after another, a few milliseconds apart.
    let mut waiters = Vec::new();
    for i in 0..5 {
        let (b, o) = (bucket.clone(), order.clone());
        waiters.push(tokio::spawn(async move {
            let got = b.take(Duration::from_secs(2)).await;
            o.lock().unwrap().push(i);
            got
        }));
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    let asker = {
        let bucket = bucket.clone();
        tokio::spawn(async move {
            let mut got = 0;
            let t0 = Clock::now();
            while t0.elapsed() < Duration::from_millis(2500) {
                if bucket.take(Duration::from_secs(2)).await {
                    got += 1;
                }
            }
            got
        })
    };
    for w in waiters {
        assert!(timed(w).await.unwrap(), "a waiting connection got no token within the wait: {:?}", order.lock().unwrap());
    }
    assert_eq!(*order.lock().unwrap(), vec![0, 1, 2, 3, 4]);
    assert!(timed(asker).await.unwrap() > 0);
}

// ---------------------------------------------------------------- the host's answers

/// A host that never answers holds the local connection for the open wait
/// only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_that_never_answers() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig { open_wait: Duration::from_millis(600), ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let t0 = Clock::now();
    let mut c = connect(local).await.unwrap();
    let (_silent, asked) = fake.next().await;
    assert_eq!(asked, p, "the request names the host's number");
    closed_within(&mut c, Duration::from_secs(3)).await;
    assert!(t0.elapsed() >= Duration::from_millis(500), "{:?}", t0.elapsed());
    assert_eq!(last(&ports, p), Some(Reason::NoAnswer));
    eventually("the connection given back", || ports.conns() == 0).await;
}

/// Each code the host can reset a stream with maps to a fixed reason; the
/// local connection is closed. `FWD_BUSY` and `FWD_RATE` are tried again a
/// bounded number of times first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_reset_code_maps_to_a_fixed_reason() {
    let fake = Fake::new().await;
    let cases = [
        (coroh_net::STREAM_REFUSED, Reason::Refused, 1),
        (FWD_NOT_SHARED, Reason::NotShared, 1),
        (FWD_BUSY, Reason::Busy, 4),
        (FWD_RATE, Reason::Rate, 4),
        (FWD_REVOKED, Reason::Revoked, 1),
        (FWD_BAD_REQUEST, Reason::BadRequest, 1),
        (FWD_TIMEOUT, Reason::Timeout, 1),
        (FWD_CONNECT, Reason::HostConnect, 1),
        (99, Reason::Other, 1),
        // Code 0 as the answer to an open: the guest gave nothing up, so
        // it is a failure with a reason, never a silent close.
        (0, Reason::Other, 1),
    ];
    for (code, reason, tries) in cases {
        let ports = fake.ports(PortsConfig::default());
        let p = free_port().await;
        let local = opened(&ports, p).await;
        let mut c = connect(local).await.unwrap();
        for _ in 0..tries {
            let (s, _) = fake.next().await;
            s.refuse(code);
        }
        closed_within(&mut c, Duration::from_secs(3)).await;
        fake.none_within(Duration::from_millis(100)).await;
        assert_eq!(last(&ports, p), Some(reason), "code {code}");
        assert!(!reason.message().is_empty() && reason.message().is_ascii());
        ports.end();
    }
    // A busy host that frees up within the retries: the connection goes
    // through.
    let ports = fake.ports(PortsConfig::default());
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let mut c = connect(local).await.unwrap();
    fake.next().await.0.refuse(FWD_BUSY);
    let mut s = fake.opened().await;
    c.write_all(b"hi").await.unwrap();
    let mut two = [0u8; 2];
    timed(s.recv.read_exact(&mut two)).await.unwrap();
    assert_eq!(&two, b"hi");
    // Reset after the open: code 0 is an ordinary close, 19 is revoked.
    let _ = s.send.reset(0u32.into());
    closed_within(&mut c, CUT).await;
    eventually("closed", || ports.conns() == 0).await;
    assert_eq!(last(&ports, p), None, "a reset with 0 is an ordinary close");
    let mut c = connect(local).await.unwrap();
    let mut s = fake.opened().await;
    let _ = s.send.reset(FWD_REVOKED.into());
    closed_within(&mut c, CUT).await;
    eventually("revoked", || last(&ports, p) == Some(Reason::Revoked)).await;
    let _ = s.recv.stop(0u32.into());
}

// ---------------------------------------------------------------- cuts

/// Closing a port, a list without it, and the role's end each refuse new
/// connections at once and cut the open ones (both ends).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_a_list_without_the_port_and_the_end_cut() {
    let _alone = NO_CHILDREN.write().await;
    let fake = Fake::new().await;
    for how in ["close", "offer", "end"] {
        let ports = fake.ports(PortsConfig::default());
        let p = free_port().await;
        let local = opened(&ports, p).await;
        let mut c = connect(local).await.unwrap();
        let mut s = fake.opened().await;
        c.write_all(b"x").await.unwrap();
        let mut one = [0u8; 1];
        timed(s.recv.read_exact(&mut one)).await.unwrap();
        let t0 = Clock::now();
        match how {
            "close" => assert_eq!(ports.close(None), Vec::<u16>::new()),
            "offer" => assert!(ports.offer(vec![])),
            _ => ports.end(),
        }
        assert!(connect(local).await.is_err(), "{how}: new connections are refused at once");
        closed_within(&mut c, CUT).await;
        // The host's end sees the stream reset (code 0).
        let mut buf = [0u8; 64];
        loop {
            match timed(s.recv.read(&mut buf)).await {
                Err(ReadError::Reset(code)) => {
                    assert_eq!(code.into_inner(), 0, "{how}");
                    break;
                }
                Ok(Some(_)) => continue,
                other => panic!("{how}: want a reset, got {other:?}"),
            }
        }
        assert!(t0.elapsed() < CUT, "{how}: {:?}", t0.elapsed());
        eventually("given back", || ports.conns() == 0).await;
        if how == "end" {
            ports.offer(vec![p]);
            assert!(ports.view().is_empty(), "nothing is offered after the end");
            assert_eq!(ports.open(p, None).await, Err(OpenError::NotJoined));
        }
    }
    // Not offered, and not let in.
    let ports = fake.ports(PortsConfig::default());
    assert_eq!(ports.open(3000, None).await, Err(OpenError::NotOffered));
    let alone = GuestPorts::new(PortsConfig::default(), Arc::default());
    alone.offer(vec![3000]);
    assert_eq!(alone.open(3000, None).await, Err(OpenError::NotJoined));
}

/// A cut has closed the port's listeners by the time it returns: a
/// connect made before this task yields once is refused. (On one thread,
/// so the accept tasks cannot run in between: aborting them alone leaves
/// the listener open until a worker drops the task.)
#[tokio::test(flavor = "current_thread")]
async fn a_cut_closes_the_listener_before_it_returns() {
    let _alone = NO_CHILDREN.write().await;
    let fake = Fake::new().await;
    for how in ["close", "offer", "end"] {
        let ports = fake.ports(PortsConfig::default());
        let p = free_port().await;
        let local = opened(&ports, p).await;
        let v6 = ports.view()[0].v6;
        match how {
            "close" => {
                ports.close(Some(p));
            }
            "offer" => {
                ports.offer(vec![]);
            }
            _ => ports.end(),
        }
        // Blocking connects on purpose: nothing else runs meanwhile.
        assert!(std::net::TcpStream::connect(("127.0.0.1", local)).is_err(), "{how}: 127.0.0.1:{local} still listens");
        if v6 {
            assert!(std::net::TcpStream::connect(("::1", local)).is_err(), "{how}: [::1]:{local} still listens");
        }
    }
}

/// The number the Open button named is the only one the press takes: the
/// host's number only when the button said so and it is still free on
/// both families (else `Changed` with the fresh prediction, nothing
/// bound); another number when the button said another, even if the
/// host's number has come free meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_press_takes_the_number_the_button_named() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig::default());
    let p = free_port().await;
    ports.offer(vec![p]);
    ports.predict().await;
    assert_eq!(local_of(&ports, p), Some(p), "free on both: the button names the host's number");
    // A server of the guest's own takes the number before the press.
    let own = TcpListener::bind(("127.0.0.1", p)).await.unwrap();
    assert_eq!(ports.open(p, Some(p)).await, Err(OpenError::Changed(None)));
    assert!(!ports.view()[0].opened, "nothing opened");
    assert_eq!(local_of(&ports, p), None, "the state shows the fresh prediction");
    // The guest's server stops; the button still says another number.
    drop(own);
    let local = ports.open(p, None).await.unwrap().local.unwrap();
    assert!(local != p && local >= PORT_MIN, "the button said another number: {local}");
    ports.close(Some(p));
    // A number the button can't have named.
    let other = if p == u16::MAX { p - 1 } else { p + 1 };
    assert!(matches!(ports.open(p, Some(other)).await, Err(OpenError::Changed(_))));
}

/// A retry after `FWD_RATE` or `FWD_BUSY` waits for a token of this
/// daemon's own pacing like a first try: one token opens one stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_takes_a_pacing_token() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig { burst: 1, per_sec: 0, ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let mut c = connect(local).await.unwrap();
    fake.next().await.0.refuse(FWD_RATE);
    fake.none_within(Duration::from_millis(1500)).await;
    closed_within(&mut c, Duration::from_secs(4)).await;
    assert_eq!(last(&ports, p), Some(Reason::Rate));
}

/// Without IPv6 loopback by the knob only, `::1` is still probed: a
/// server of the guest's own on `[::1]:P` keeps `P`, though only
/// `127.0.0.1` is bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_no_v6_knob_still_probes_v6() {
    if !have_v6("a listener on ::1 with the knob") {
        return;
    }
    let fake = Fake::new().await;
    let own = TcpListener::bind("[::1]:0").await.unwrap();
    let p = own.local_addr().unwrap().port();
    let ports = fake.ports(PortsConfig { no_v6: true, ..PortsConfig::default() });
    ports.offer(vec![p]);
    ports.predict().await;
    assert_eq!(local_of(&ports, p), None, "the guest's own server holds [::1]:{p}");
    assert_eq!(ports.open(p, Some(p)).await, Err(OpenError::Changed(None)));
    let local = ports.open(p, None).await.unwrap().local.unwrap();
    assert_ne!(local, p);
    assert_eq!(ports.bound(p).len(), 1);
}

/// A host that answers and then goes silent holds a local connection the
/// client has finished with for the grace only: the stream is reset with
/// 0 and the slot given back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_host_does_not_hold_a_finished_connection() {
    let fake = Fake::new().await;
    let ports = fake.ports(PortsConfig { done_idle: Duration::from_millis(400), ..PortsConfig::default() });
    let p = free_port().await;
    let local = opened(&ports, p).await;
    let c = connect(local).await.unwrap();
    let mut s = fake.opened().await;
    eventually("one connection", || ports.conns() == 1).await;
    drop(c);
    let t0 = Clock::now();
    let mut buf = [0u8; 16];
    // The client's end of file reaches the host as the stream's finish.
    assert!(matches!(timed(s.recv.read(&mut buf)).await, Ok(None)));
    eventually("the slot given back", || ports.conns() == 0).await;
    assert!(t0.elapsed() >= Duration::from_millis(300), "{:?}", t0.elapsed());
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(last(&ports, p), None, "the guest's own bound, not the host's failure");
    // A connection still sending is not cut by it.
    let mut c = connect(local).await.unwrap();
    let mut s = fake.opened().await;
    for _ in 0..8 {
        c.write_all(b"x").await.unwrap();
        timed(s.recv.read_exact(&mut buf[..1])).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(ports.conns(), 1);
}
