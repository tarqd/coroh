//! The host daemon's port logic in process. (A separate `*_tests.rs` file:
//! `transport_only` skips these, so they may open sockets of their own.)
//!
//! A daemon only ever opens rooms where the host admits every guest, so
//! the `open_room` refusal is tested here, on rooms built for it, rather
//! than through a daemon process.

use std::collections::{HashMap, HashSet};

use coroh_proto::{CodeGrant, IdentityId, Kind, RoomKind};

use super::*;
use crate::daemon::feed::{self, Feed};
use crate::daemon::host_role::{self, ADMITTED, ADMITTED_CODE};
use crate::daemon::limit::SizeWarning;
use crate::daemon::sync_host::Code;
use crate::host::{self, FwdLimits, HostSetup};
use crate::identity;

/// A host role around a room made with `join_code`, `allow` and `kind`.
async fn role(join_code: bool, allow: HashSet<IdentityId>, kind: RoomKind) -> (Arc<Feed>, host_role::HostRole) {
    let feed = Arc::new(Feed::new(feed::Limits::default()));
    let code = Code::Unavailable(coroh_git::Unavailable::NoRepo);
    let r = role_with(feed.clone(), code, join_code, allow, kind).await;
    (feed, r)
}

/// [`role`] with a repository of the caller's, reporting on `feed`.
pub(crate) async fn role_with(
    feed: Arc<Feed>,
    code: Code,
    join_code: bool,
    allow: HashSet<IdentityId>,
    kind: RoomKind,
) -> host_role::HostRole {
    let key = coroh_proto::crypto::SigningKey::from_bytes(&[0x22; 32]);
    let me_id = identity::Identity { name: "hana".into(), key, kind: Kind::Person, display: "hana".into() };
    let identity = me_id.id();
    let handle = host::start(HostSetup {
        me_id,
        room_key: None,
        room_lock: None,
        host_name: "hana".into(),
        allow,
        known: HashMap::new(),
        join_code,
        no_relay: true,
        ticket_file: None,
        kind,
        guest_queue_bytes: host::GUEST_QUEUE_BYTES,
        sync_request_timeout: coroh_proto::sync::REQUEST_TIMEOUT,
        sync_server: code.host().map(|h| h.clone() as Arc<dyn host::SyncServer>),
        sync_idle: coroh_proto::sync::IDLE,
        sync_min_rate: host::SYNC_MIN_RATE,
        fwd_limits: FwdLimits::DEFAULT,
        fwd_notify: Some(notifier(feed.clone())),
        push_server: None,
        push_limits: crate::host::PushLimits::DEFAULT,
    })
    .await
    .unwrap();
    let offers = crate::daemon::offer_host::OfferHost::new(Default::default(), feed.clone(), code.clone(), SizeWarning::new(feed.clone()));
    let code = (code, Some("k".repeat(32)), offers, crate::daemon::spill::tests::spill());
    host_role::attach(feed, handle, (identity, "hana".into()), None, code, || {}).await.unwrap()
}

/// Every event on `feed` so far.
async fn events(feed: &Feed) -> Vec<Value> {
    let (text, _) = feed.poll(Some(0), Duration::ZERO).await;
    let v: Value = serde_json::from_str(&text).unwrap();
    v["events"].as_array().unwrap().clone()
}

/// In each kind of room where `admits_every_guest()` is false (a join
/// code, so no approval; a non-empty allow list; not a co-clauding room),
/// sharing a listening port is refused `open_room` and shares nothing;
/// stopping (narrowing) is still never refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_that_does_not_admit_every_guest_refuses_a_port() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let someone: HashSet<IdentityId> = [IdentityId([7; 32])].into();
    for (what, join_code, allow, kind) in [
        ("a join code", true, HashSet::new(), RoomKind::CoClaude),
        ("an allow list", false, someone, RoomKind::CoClaude),
        ("a chat room", false, HashSet::new(), RoomKind::Chat),
    ] {
        let (feed, mut r) = role(join_code, allow, kind).await;
        assert_eq!(share(&r.ctl, port, Family::V4).await.unwrap(), Err(Refused::OpenRoom), "{what}");
        assert_eq!(r.ctl.ports(), Vec::<u16>::new(), "{what}");
        assert_eq!(ports_json(&r.ctl), json!([]), "{what}");
        assert!(r.ctl.mirror.lock().unwrap().exposure.is_empty(), "{what}");
        assert_eq!(stop(&r.ctl, Some(port)).await.unwrap(), Vec::<u16>::new(), "{what}");
        assert_eq!(stop(&r.ctl, None).await.unwrap(), Vec::<u16>::new(), "{what}");
        let evs = events(&feed).await;
        assert!(!evs.iter().any(|e| e["t"] == "ports" || e["code"] == "ports"), "{what}: {evs:?}");
        r.end().await;
    }

    // The same port in a room that admits every guest: shared.
    let (_feed, mut r) = role(false, HashSet::new(), RoomKind::CoClaude).await;
    assert_eq!(share(&r.ctl, port, Family::V4).await.unwrap(), Ok(vec![port]));
    // A shown family that doesn't answer: refused, as `changed`.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let p2 = other.local_addr().unwrap().port();
    assert_eq!(share(&r.ctl, p2, Family::V6).await.unwrap(), Err(Refused::Changed));
    assert_eq!(r.ctl.ports(), vec![port]);
    r.end().await;
    // Once the room has ended, nothing is shown as shared.
    assert_eq!(r.ctl.ports(), Vec::<u16>::new());
    assert_eq!(ports_json(&r.ctl), json!([]));
}

/// The fixed texts: with no ports shared the admitted texts are exactly
/// the ones before ports existed.
#[test]
fn texts() {
    let admitted = |code, ports: &[u16]| Exposure::Admitted { code, ports: ports.to_vec() }.text();
    assert_eq!(admitted(false, &[]), ADMITTED);
    assert_eq!(admitted(true, &[]), ADMITTED_CODE);
    assert_eq!(
        admitted(false, &[3000, 5173]),
        "a guest was let in: they can read this conversation since you started sharing, and your local ports 3000, 5173"
    );
    assert_eq!(
        admitted(true, &[3000]),
        "a guest was let in: they can read this conversation since you started sharing, the code you share, and your local port 3000"
    );
    assert_eq!(
        Exposure::Ports(vec![3000]).text(),
        "guests can reach your local port 3000 as if they were on this machine"
    );
    assert_eq!(
        Exposure::Ports(vec![3000, 5173]).text(),
        "guests can reach your local ports 3000, 5173 as if they were on this machine"
    );
    assert_eq!(Exposure::Ports(vec![1]).code(), "ports");
    assert_eq!(Exposure::Admitted { code: false, ports: vec![1] }.code(), "admitted");
    let shared = |commits, uncommitted| Exposure::Shared(CodeGrant { commits, uncommitted }).text();
    let talk = "sharing this session: anyone you admit can read this conversation from this point on, including the rest of a turn that is running now";
    assert_eq!(shared(false, false), talk);
    assert_eq!(shared(true, false), format!("{talk}, copy the commits your checkout is on, and offer you commits"));
    assert_eq!(
        shared(true, true),
        format!("{talk}, copy the commits your checkout is on, and offer you commits, and read your uncommitted changes, including new files that .gitignore does not exclude; they are not checked for secrets")
    );
    assert_eq!(Exposure::Copy.code(), "copy");
    assert_eq!(Exposure::Copy.text(), "anyone in this session can take a full clone of this repository, with its history");
    assert!(Refused::TooMany.message().contains(&coroh_proto::forward::PORTS_MAX.to_string()));
    assert_eq!(PORT_MIN, 1024);
}

/// At most one activity notice a minute per guest identity and port; each
/// other identity or port gets its own. It carries the identity and the
/// port, never a name.
#[tokio::test]
async fn activity_notices_are_rate_limited_per_guest_and_port() {
    let feed = Arc::new(Feed::new(feed::Limits::default()));
    let tell = notifier(feed.clone());
    let (a, b) = (IdentityId([1; 32]), IdentityId([2; 32]));
    for _ in 0..5 {
        tell(a, 3000);
    }
    tell(a, 5173);
    tell(b, 3000);
    tell(b, 3000);
    let evs = events(&feed).await;
    let seen: Vec<(String, u64)> =
        evs.iter().map(|e| (e["identity"].as_str().unwrap().to_string(), e["port"].as_u64().unwrap())).collect();
    assert_eq!(
        seen,
        [(hex::encode([1; 32]), 3000), (hex::encode([1; 32]), 5173), (hex::encode([2; 32]), 3000)]
    );
    for e in &evs {
        assert_eq!(e["t"], "notice");
        assert_eq!(e["activity"], "port_open");
        assert_eq!(e["text"], format!("a guest opened port {}", e["port"]));
        assert!(e.get("exposure").is_none(), "activity is not exposure: {e}");
    }
}
