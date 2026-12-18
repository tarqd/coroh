//! Local-only transport tests (no relays, no discovery, no internet).

use std::time::Duration;

use coroh_net::{CorohTicket, HostEndpoint, NetOptions, dial, peer_id};
use coroh_proto::{GuestMsg, HostMsg};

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
    let big = HostMsg::Output(vec![0xAB; 1_000_000]);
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
        to: coroh_proto::Recipient::Room,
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
