//! Local-only transport tests (no relays, no discovery, no internet).

use std::time::Duration;

use coroh_net::{
    CorohTicket, GuestConn, HostConn, HostEndpoint, MAX_BIDI_STREAMS, NetOptions, STREAM_REFUSED, STREAM_SYNC, SYNC_QUEUE,
    dial, peer_id,
};
use coroh_proto::sync::SYNC_BUSY;
use coroh_proto::{GuestMsg, HostMsg};
use iroh::endpoint::{ReadError, RecvStream, SendStream, VarInt};

const T: Duration = Duration::from_secs(20);

fn local() -> NetOptions {
    NetOptions {
        secret_key: None,
        no_relay: true,
    }
}

fn hello(name: &str) -> GuestMsg {
    GuestMsg::Hello {
        proto: coroh_proto::PROTO_VERSION,
        name: name.into(),
        code: Some("ABCD-1234".into()),
        // Transport only: the room checks proofs, not the net layer.
        identity: coroh_proto::IdentityProof::Direct {
            identity: coroh_proto::IdentityId([1; 32]),
            kind: coroh_proto::Kind::Person,
            sig: coroh_proto::Sig([0; 64]),
        },
    }
}

async fn timed<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(T, f)
        .await
        .expect("test step timed out")
}

#[tokio::test]
async fn ticket_roundtrip() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let ticket = host.ticket().await.unwrap();
    let s = ticket.to_string();
    assert!(s.starts_with("coroh"), "{s}");
    let back: CorohTicket = s.parse().unwrap();
    assert_eq!(back, ticket);
    assert_eq!(back.addr.id, host.endpoint().id());
    assert!(back.addr.ip_addrs().any(|a| a.ip().is_loopback()));
    assert!("endpointabc".parse::<CorohTicket>().is_err());
    assert!("corohnot-base32!".parse::<CorohTicket>().is_err());
    host.close().await;
}

#[tokio::test]
async fn host_guest_exchange() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let ticket = host.ticket().await.unwrap();

    let mut guest = timed(dial(&ticket, hello("alice"), local())).await.unwrap();
    let mut hc = timed(host.accept()).await.unwrap();

    // Identity from the transport.
    assert_eq!(hc.peer, guest.me);
    assert_eq!(hc.peer, peer_id(&guest.endpoint.id()));
    assert_eq!(guest.host, host.peer_id());

    // Hello is the first frame.
    let first = timed(hc.rx.recv()).await.unwrap().unwrap();
    assert_eq!(first, hello("alice"));

    // host -> guest, including a large frame.
    let big = HostMsg::Notice("x".repeat(1_000_000));
    hc.tx
        .send(&HostMsg::Denied { reason: "x".into() })
        .await
        .unwrap();
    hc.tx.send(&big).await.unwrap();
    assert_eq!(
        timed(guest.rx.recv()).await.unwrap().unwrap(),
        HostMsg::Denied { reason: "x".into() }
    );
    assert_eq!(timed(guest.rx.recv()).await.unwrap().unwrap(), big);

    // guest -> host.
    let chat = GuestMsg::Chat {
        client_ref: 1,
        text: "hi".into(),
        sig: coroh_proto::MsgSig::Direct(coroh_proto::Sig([0; 64])),
    };
    guest.tx.send(&chat).await.unwrap();
    assert_eq!(timed(hc.rx.recv()).await.unwrap().unwrap(), chat);

    // Clean close: guest finishes -> host sees None; host finishes -> guest sees None.
    guest.tx.send(&GuestMsg::Bye).await.unwrap();
    timed(guest.tx.finish()).await.unwrap();
    assert_eq!(timed(hc.rx.recv()).await.unwrap().unwrap(), GuestMsg::Bye);
    assert!(timed(hc.rx.recv()).await.unwrap().is_none());
    assert!(
        guest.tx.send(&GuestMsg::Bye).await.is_err(),
        "send after finish"
    );

    hc.tx.send(&big).await.unwrap();
    timed(hc.tx.finish()).await.unwrap();
    assert_eq!(timed(guest.rx.recv()).await.unwrap().unwrap(), big);
    assert!(timed(guest.rx.recv()).await.unwrap().is_none());

    guest.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn connection_close_is_clean_none() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let ticket = host.ticket().await.unwrap();
    let mut guest = timed(dial(&ticket, hello("bob"), local())).await.unwrap();
    let mut hc = timed(host.accept()).await.unwrap();
    assert!(timed(hc.rx.recv()).await.unwrap().is_some());

    // Host closes the whole connection (e.g. after Denied).
    hc.tx
        .send(&HostMsg::Denied {
            reason: "no".into(),
        })
        .await
        .unwrap();
    timed(hc.tx.finish()).await.unwrap();
    hc.conn.close(0u32.into(), b"bye");
    assert_eq!(
        timed(guest.rx.recv()).await.unwrap().unwrap(),
        HostMsg::Denied {
            reason: "no".into()
        }
    );
    assert!(timed(guest.rx.recv()).await.unwrap().is_none());
    // Host side also reads None after its own local close.
    assert!(timed(hc.rx.recv()).await.unwrap().is_none());

    guest.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn two_concurrent_guests() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let ticket = host.ticket().await.unwrap();

    let (a, b) = tokio::join!(
        dial(&ticket, hello("a"), local()),
        dial(&ticket, hello("b"), local())
    );
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.me, b.me);

    let mut c1 = timed(host.accept()).await.unwrap();
    let mut c2 = timed(host.accept()).await.unwrap();
    let mut seen = vec![];
    for hc in [&mut c1, &mut c2] {
        let GuestMsg::Hello { name, .. } = timed(hc.rx.recv()).await.unwrap().unwrap() else {
            panic!("expected Hello");
        };
        let expected = if name == "a" { a.me } else { b.me };
        assert_eq!(hc.peer, expected);
        hc.tx
            .send(&HostMsg::Denied {
                reason: name.clone(),
            })
            .await
            .unwrap();
        seen.push(name);
    }
    seen.sort();
    assert_eq!(seen, ["a", "b"]);

    assert_eq!(
        timed(a.rx.recv()).await.unwrap().unwrap(),
        HostMsg::Denied { reason: "a".into() }
    );
    assert_eq!(
        timed(b.rx.recv()).await.unwrap().unwrap(),
        HostMsg::Denied { reason: "b".into() }
    );

    a.endpoint.close().await;
    b.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn silent_client_does_not_block_others() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let ticket = host.ticket().await.unwrap();

    // A client that connects but never opens a stream.
    let silent_ep = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
        .bind()
        .await
        .unwrap();
    let _silent = timed(silent_ep.connect(ticket.addr.clone(), coroh_net::ALPN))
        .await
        .unwrap();

    let mut g = timed(dial(&ticket, hello("real"), local())).await.unwrap();
    let mut hc = timed(host.accept()).await.unwrap();
    assert_eq!(hc.peer, g.me);
    assert_eq!(timed(hc.rx.recv()).await.unwrap().unwrap(), hello("real"));
    hc.tx
        .send(&HostMsg::Denied {
            reason: "ok".into(),
        })
        .await
        .unwrap();
    assert!(timed(g.rx.recv()).await.unwrap().is_some());

    silent_ep.close().await;
    g.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn accept_returns_none_after_close() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    host.close().await;
    assert!(timed(host.accept()).await.is_none());
}

#[tokio::test]
async fn stable_identity_via_secret_key() {
    let host_key = iroh::SecretKey::generate();
    let guest_key = iroh::SecretKey::generate();
    let opts = |k: &iroh::SecretKey| NetOptions {
        secret_key: Some(k.clone()),
        no_relay: true,
    };

    let host = HostEndpoint::bind(opts(&host_key)).await.unwrap();
    assert_eq!(host.peer_id(), peer_id(&host_key.public()));
    let ticket = host.ticket().await.unwrap();
    assert_eq!(ticket.addr.id, host_key.public());
    host.close().await;
    drop(host);

    // Rebind with the same key: same identity, new ticket still dialable.
    let host = HostEndpoint::bind(opts(&host_key)).await.unwrap();
    assert_eq!(host.peer_id(), peer_id(&host_key.public()));
    let ticket = host.ticket().await.unwrap();

    let guest = timed(dial(&ticket, hello("g"), opts(&guest_key)))
        .await
        .unwrap();
    let hc = timed(host.accept()).await.unwrap();
    assert_eq!(guest.me, peer_id(&guest_key.public()));
    assert_eq!(hc.peer, peer_id(&guest_key.public()));
    assert_eq!(guest.host, peer_id(&host_key.public()));

    guest.endpoint.close().await;
    host.close().await;
}

/// Needs the internet (n0 relays + DNS): `cargo test -p coroh-net -- --ignored`.
#[tokio::test]
#[ignore = "network: n0 relays + DNS address lookup"]
async fn id_only_ticket_dials_over_n0() {
    let online = || NetOptions { secret_key: None, no_relay: false };
    let host = HostEndpoint::bind(online()).await.unwrap();
    let ticket = host.ticket().await.unwrap();
    let s = ticket.to_string();
    assert!(s.len() < 80, "ticket too long ({}): {s}", s.len());
    eprintln!("ticket ({} chars): {s}", s.len());
    assert_eq!(ticket.addr.addrs.len(), 0);

    let guest = timed(dial(&s.parse().unwrap(), hello("alice"), online())).await.unwrap();
    let hc = timed(host.accept()).await.unwrap();
    assert_eq!(hc.peer, guest.me);
    host.close().await;
}

// ---------------------------------------------------------------- hostile peers: extra streams

/// A dialed guest and the host's side of it, Hello already read.
async fn connected(host: &HostEndpoint, name: &str) -> (GuestConn, HostConn) {
    let ticket = host.ticket().await.unwrap();
    let guest = timed(dial(&ticket, hello(name), local())).await.unwrap();
    let mut hc = timed(host.accept()).await.unwrap();
    assert_eq!(timed(hc.rx.recv()).await.unwrap().unwrap(), hello(name));
    (guest, hc)
}

/// The control stream still carries frames both ways.
async fn control_flows(guest: &mut GuestConn, hc: &mut HostConn, n: u64) {
    let chat = GuestMsg::Chat { client_ref: n, text: format!("line {n}"), sig: coroh_proto::MsgSig::Direct(coroh_proto::Sig([0; 64])) };
    guest.tx.send(&chat).await.unwrap();
    assert_eq!(timed(hc.rx.recv()).await.unwrap().unwrap(), chat);
    let notice = HostMsg::Notice(format!("notice {n}"));
    hc.tx.send(&notice).await.unwrap();
    assert_eq!(timed(guest.rx.recv()).await.unwrap().unwrap(), notice);
}

/// The host refused this stream: it stopped our sending half and reset our
/// receiving half, both with `STREAM_REFUSED`.
async fn assert_refused(send: &mut SendStream, recv: &mut RecvStream) {
    assert_reset_with(send, recv, STREAM_REFUSED).await;
}

/// The host stopped our sending half and reset our receiving half with
/// `code`.
async fn assert_reset_with(send: &mut SendStream, recv: &mut RecvStream, code: u32) {
    let refused = VarInt::from_u32(code);
    assert_eq!(timed(send.stopped()).await.unwrap(), Some(refused));
    let mut buf = [0u8; 16];
    match timed(recv.read(&mut buf)).await {
        Err(ReadError::Reset(code)) => assert_eq!(code, refused),
        other => panic!("expected a reset with code {code}, got {other:?}"),
    }
}

#[tokio::test]
async fn extra_bidi_stream_is_refused() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "mallory").await;
    let (mut send, mut recv) = timed(guest.conn.open_bi()).await.unwrap();
    send.write_all(&[7, 1, 2, 3, 4, 5]).await.unwrap();
    assert_refused(&mut send, &mut recv).await;
    control_flows(&mut guest, &mut hc, 1).await;
    guest.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn many_extra_streams_are_refused_while_control_flows() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "mallory").await;
    for i in (0..=255u8).filter(|k| *k != STREAM_SYNC) {
        // Far more than MAX_BIDI_STREAMS in total: each refusal gives the
        // stream credit back. Every kind but SYNC is refused.
        let (mut send, mut recv) = timed(guest.conn.open_bi()).await.unwrap();
        send.write_all(&[i, 0xde, 0xad]).await.unwrap();
        assert_refused(&mut send, &mut recv).await;
        control_flows(&mut guest, &mut hc, i as u64).await;
    }
    guest.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn silent_stream_is_refused_after_the_timeout_without_holding_up_others() {
    let wait = Duration::from_secs(2);
    let host = HostEndpoint::bind_with_stream_kind_timeout(local(), wait).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "mallory").await;
    let start = tokio::time::Instant::now();
    // QUIC announces a stream only once data arrives on it or a later one:
    // `silent` never sends a byte, `loud` makes the host see both.
    let (mut silent_tx, mut silent_rx) = timed(guest.conn.open_bi()).await.unwrap();
    let (mut loud_tx, mut loud_rx) = timed(guest.conn.open_bi()).await.unwrap();
    loud_tx.write_all(&[2]).await.unwrap();
    assert_refused(&mut loud_tx, &mut loud_rx).await;

    // While the silent stream waits out its timeout: this guest's control
    // stream works, and a second guest connects and talks.
    control_flows(&mut guest, &mut hc, 1).await;
    let (mut other, mut other_hc) = connected(&host, "alice").await;
    control_flows(&mut other, &mut other_hc, 2).await;
    assert!(start.elapsed() < wait, "the checks above should not wait for the silent stream");

    assert_refused(&mut silent_tx, &mut silent_rx).await;
    assert!(start.elapsed() >= wait - Duration::from_millis(200), "refused after {:?}", start.elapsed());
    control_flows(&mut other, &mut other_hc, 3).await;

    other.endpoint.close().await;
    guest.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn uni_streams_are_never_accepted() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "mallory").await;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), guest.conn.open_uni()).await.is_err(),
        "the host must give no uni stream credit"
    );
    // Nor does a guest take streams from the host.
    assert!(tokio::time::timeout(Duration::from_secs(1), hc.conn.open_bi()).await.is_err());
    assert!(tokio::time::timeout(Duration::from_secs(1), hc.conn.open_uni()).await.is_err());
    control_flows(&mut guest, &mut hc, 1).await;
    guest.endpoint.close().await;
    host.close().await;
}

#[tokio::test]
async fn host_holds_at_most_max_bidi_streams() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "mallory").await;
    // The control stream plus MAX_BIDI_STREAMS - 1 extras use up the credit.
    let mut extras = Vec::new();
    for _ in 1..MAX_BIDI_STREAMS {
        extras.push(timed(guest.conn.open_bi()).await.unwrap());
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(1), guest.conn.open_bi()).await.is_err(),
        "a stream past MAX_BIDI_STREAMS must not open"
    );
    // Refused, but this guest ignores the refusal and keeps its sending half
    // open: the stream still counts, so the credit stays used up.
    let (send, recv) = &mut extras[0];
    send.write_all(&[9]).await.unwrap();
    assert_refused(send, recv).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), guest.conn.open_bi()).await.is_err(),
        "a refused stream the guest hasn't closed still counts"
    );
    // Once the guest closes its side, the credit comes back.
    drop(extras.remove(0));
    let (mut send, mut recv) = timed(guest.conn.open_bi()).await.unwrap();
    send.write_all(&[9]).await.unwrap();
    assert_refused(&mut send, &mut recv).await;
    control_flows(&mut guest, &mut hc, 1).await;
    guest.endpoint.close().await;
    host.close().await;
}

// ---------------------------------------------------------------- SYNC streams

/// A SYNC stream reaches `accept_sync` with its peer's id and every byte
/// after the kind byte still unread; the host answers on it.
#[tokio::test]
async fn sync_stream_is_handed_over_unread_past_the_kind_byte() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "alice").await;
    let (mut send, mut recv) = timed(guest.conn.open_bi()).await.unwrap();
    send.write_all(&[STREAM_SYNC, 0xaa, 0xbb]).await.unwrap();
    send.finish().unwrap();
    let mut s = timed(host.accept_sync()).await.unwrap();
    assert_eq!(s.peer, guest.me);
    assert_eq!(format!("{s:?}"), format!("SyncStream {{ peer: {:?}, .. }}", guest.me));
    let rest = timed(s.recv.read_to_end(64)).await.unwrap();
    assert_eq!(rest, [0xaa, 0xbb], "the dispatcher read only the kind byte");
    s.send.write_all(b"answer").await.unwrap();
    s.send.finish().unwrap();
    assert_eq!(timed(recv.read_to_end(64)).await.unwrap(), b"answer");
    control_flows(&mut guest, &mut hc, 1).await;
    guest.endpoint.close().await;
    host.close().await;
}

/// One SYNC stream per connection while the host holds it; once it is
/// dropped, the next one is handed over.
#[tokio::test]
async fn a_second_sync_stream_is_busy_while_the_first_is_held() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "alice").await;
    let (mut a_send, _a_recv) = timed(guest.conn.open_bi()).await.unwrap();
    a_send.write_all(&[STREAM_SYNC]).await.unwrap();
    let held = timed(host.accept_sync()).await.unwrap();

    let (mut b_send, mut b_recv) = timed(guest.conn.open_bi()).await.unwrap();
    b_send.write_all(&[STREAM_SYNC, 1, 2, 3]).await.unwrap();
    assert_reset_with(&mut b_send, &mut b_recv, SYNC_BUSY).await;
    // Another guest is not affected by this one's slot.
    let (other, _other_hc) = connected(&host, "bob").await;
    let (mut o_send, _o_recv) = timed(other.conn.open_bi()).await.unwrap();
    o_send.write_all(&[STREAM_SYNC]).await.unwrap();
    let theirs = timed(host.accept_sync()).await.unwrap();
    assert_eq!(theirs.peer, other.me);

    held.refuse(7);
    let (mut c_send, _c_recv) = timed(guest.conn.open_bi()).await.unwrap();
    c_send.write_all(&[STREAM_SYNC]).await.unwrap();
    let next = timed(host.accept_sync()).await.unwrap();
    assert_eq!(next.peer, guest.me);
    control_flows(&mut guest, &mut hc, 1).await;
    drop((next, theirs));
    other.endpoint.close().await;
    guest.endpoint.close().await;
    host.close().await;
}

/// No one reading `accept_sync`: the queue holds SYNC_QUEUE streams, and the
/// next is refused with SYNC_BUSY.
#[tokio::test]
async fn a_full_sync_queue_refuses_with_busy() {
    let host = HostEndpoint::bind(local()).await.unwrap();
    // One SYNC stream on each of SYNC_QUEUE + 1 connections; each stream's
    // fate is reported when the host stops it.
    let (stopped_tx, mut stopped) = tokio::sync::mpsc::unbounded_channel();
    let mut guests = Vec::new();
    for i in 0..=SYNC_QUEUE {
        let (g, hc) = connected(&host, &format!("g{i}")).await;
        let (mut send, recv) = timed(g.conn.open_bi()).await.unwrap();
        send.write_all(&[STREAM_SYNC]).await.unwrap();
        let tx = stopped_tx.clone();
        let me = g.me;
        tokio::spawn(async move {
            let code = send.stopped().await;
            let _ = tx.send((me, code));
            drop(recv);
        });
        guests.push((g, hc));
    }
    // The first refusal can only come once the queue is full.
    let (busy, code) = timed(stopped.recv()).await.unwrap();
    assert_eq!(code.unwrap(), Some(VarInt::from_u32(SYNC_BUSY)));
    let mut queued = Vec::new();
    for _ in 0..SYNC_QUEUE {
        queued.push(timed(host.accept_sync()).await.unwrap().peer);
    }
    assert!(!queued.contains(&busy));
    let mut all: Vec<_> = guests.iter().map(|(g, _)| g.me).filter(|p| *p != busy).collect();
    all.sort();
    queued.sort();
    assert_eq!(queued, all, "every other stream was queued");
    for (g, _) in guests {
        g.endpoint.close().await;
    }
    host.close().await;
}

/// A SYNC kind byte that never comes: the stream is refused after the
/// timeout and never handed over.
#[tokio::test]
async fn a_silent_stream_is_never_handed_over() {
    let wait = Duration::from_millis(500);
    let host = HostEndpoint::bind_with_stream_kind_timeout(local(), wait).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "mallory").await;
    let (mut silent_tx, mut silent_rx) = timed(guest.conn.open_bi()).await.unwrap();
    let (mut loud_tx, mut loud_rx) = timed(guest.conn.open_bi()).await.unwrap();
    loud_tx.write_all(&[0]).await.unwrap();
    assert_refused(&mut loud_tx, &mut loud_rx).await;
    assert_refused(&mut silent_tx, &mut silent_rx).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), host.accept_sync()).await.is_err(),
        "nothing was handed over"
    );
    control_flows(&mut guest, &mut hc, 1).await;
    guest.endpoint.close().await;
    host.close().await;
}

/// The guest side: `open_sync` writes the kind byte (the host gets the
/// request right after it), the answer reads back, and every code the host
/// ends a stream with comes out as its `SyncReset`.
#[tokio::test]
async fn open_sync_carries_a_request_and_maps_reset_codes() {
    use coroh_net::{SyncError, SyncReset, open_sync};
    use coroh_proto::sync::{SYNC_ABORTED, SYNC_BAD_REQUEST, SYNC_RATE, SYNC_REVOKED, SYNC_TIMEOUT};
    let host = HostEndpoint::bind(local()).await.unwrap();
    let (mut guest, mut hc) = connected(&host, "alice").await;

    let mut call = timed(open_sync(&guest.conn)).await.unwrap();
    timed(call.request(&coroh_proto::SyncReq::Status)).await.unwrap();
    let mut s = timed(host.accept_sync()).await.unwrap();
    let req = timed(coroh_proto::codec::read_frame::<coroh_proto::SyncReq, _>(&mut s.recv)).await.unwrap();
    assert_eq!(req, Some(coroh_proto::SyncReq::Status));
    s.send.write_all(b"ok").await.unwrap();
    s.send.finish().unwrap();
    let mut buf = [0u8; 8];
    assert_eq!(timed(call.read(&mut buf)).await.unwrap(), Some(2));
    assert_eq!(timed(call.read(&mut buf)).await.unwrap(), None, "finished");
    drop(s);

    let codes = [
        (STREAM_REFUSED, SyncReset::Refused),
        (SYNC_BUSY, SyncReset::Busy),
        (SYNC_REVOKED, SyncReset::Revoked),
        (SYNC_RATE, SyncReset::Rate),
        (SYNC_BAD_REQUEST, SyncReset::BadRequest),
        (SYNC_TIMEOUT, SyncReset::Timeout),
        (SYNC_ABORTED, SyncReset::Aborted),
        (99, SyncReset::Other(99)),
    ];
    for (code, want) in codes {
        assert_eq!(SyncReset::from_code(code), want);
        let mut call = timed(open_sync(&guest.conn)).await.unwrap();
        let s = timed(host.accept_sync()).await.unwrap();
        s.refuse(code);
        assert_eq!(timed(call.read(&mut buf)).await, Err(SyncError::Reset(want)), "{code}");
        // The send side learns it too (the host stopped it).
        let mut late = Err(SyncError::Closed);
        for _ in 0..50 {
            late = call.request(&coroh_proto::SyncReq::Info).await;
            if late.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(matches!(late, Err(SyncError::Reset(r)) if r == want) || late == Err(SyncError::Closed), "{late:?}");
    }
    assert!(SyncReset::Busy.try_again() && SyncReset::Rate.try_again() && !SyncReset::Revoked.try_again());

    // A closed connection.
    control_flows(&mut guest, &mut hc, 1).await;
    guest.conn.close(0u32.into(), b"bye");
    assert_eq!(timed(open_sync(&guest.conn)).await.err(), Some(SyncError::Closed));
    guest.endpoint.close().await;
    host.close().await;
}
