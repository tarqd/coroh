//! Unit tests for the `Room` state machine.

use super::*;
use coroh_proto::{Doing, Verb};

const HOST: EndpointId = EndpointId([0xff; 32]);

fn pid(b: u8) -> EndpointId {
    EndpointId([b; 32])
}

fn cfg() -> RoomConfig {
    RoomConfig {
        host: HOST,
        host_key: SigningKey::from_bytes(&[0xee; 32]),
        host_kind: Kind::Person,
        host_name: "hosty".into(),
        code: Some(code()),
        approve: false,
        ticket: Some("corohticket".into()),
        allow: HashSet::new(),
        known: HashMap::new(),
        kind: RoomKind::Chat,
    }
}

const CODE: &str = "K7QM-3XPD";

fn code() -> JoinCode {
    JoinCode::parse(CODE).unwrap()
}

fn room() -> Room {
    Room::new(cfg())
}

fn id(p: EndpointId) -> IdentityId {
    key_of(p).identity()
}

/// The identity key behind test endpoint `p` (one identity per endpoint
/// unless a test says otherwise).
fn key_of(p: EndpointId) -> SigningKey {
    SigningKey::from_bytes(&p.0)
}

fn hello(p: EndpointId, name: &str) -> GuestMsg {
    hello_with(p, name, Some(CODE))
}

fn hello_with(p: EndpointId, name: &str, code: Option<&str>) -> GuestMsg {
    hello_as(&key_of(p), Kind::Person, p, name, code)
}

fn hello_as(key: &SigningKey, kind: Kind, p: EndpointId, name: &str, code: Option<&str>) -> GuestMsg {
    let identity = IdentityProof::sign(key, kind, &p, &HOST);
    GuestMsg::Hello { proto: PROTO_VERSION, name: name.into(), code: code.map(Into::into), identity }
}

/// A signed chat line from `p`, cleaned first as a client does.
fn chat(p: EndpointId, text: &str) -> GuestMsg {
    chat_as(&key_of(p), p, text)
}

fn chat_as(key: &SigningKey, p: EndpointId, text: &str) -> GuestMsg {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let text = clean_chat(text);
    let sig = MsgSig::sign(key, &HOST, &p, seq, &text);
    GuestMsg::Chat { client_ref: seq, text, sig }
}

fn join(r: &mut Room, p: EndpointId, name: &str) -> Vec<Effect> {
    assert!(r.handle(RoomInput::Connected { peer: p }, 0).is_empty());
    r.handle(RoomInput::Guest { peer: p, msg: hello(p, name) }, 1)
}

fn say(r: &mut Room, p: EndpointId, text: &str) -> Vec<Effect> {
    r.handle(RoomInput::Guest { peer: p, msg: chat(p, text) }, 10)
}

fn host(r: &mut Room, text: &str) -> Vec<Effect> {
    r.handle(RoomInput::HostLine { text: text.into() }, 10)
}

fn chats(fx: &[Effect]) -> Vec<ChatEntry> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Broadcast(HostMsg::Chat(c)) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

fn notices(fx: &[Effect], to: Target) -> Vec<String> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SendTo(t, HostMsg::Notice(n)) if *t == to => Some(n.clone()),
            _ => None,
        })
        .collect()
}

fn denied(fx: &[Effect], p: EndpointId) -> String {
    assert_eq!(fx.len(), 2, "{fx:?}");
    assert_eq!(fx[1], Effect::Disconnect(p));
    match &fx[0] {
        Effect::SendTo(Target::Peer(q), HostMsg::Denied { reason }) if *q == p => reason.clone(),
        e => panic!("expected Denied, got {e:?}"),
    }
}

// ---- join ----------------------------------------------------------------

#[test]
fn join_accept_effects_in_order() {
    let mut r = room();
    host(&mut r, "before");
    let a = pid(1);
    let fx = join(&mut r, a, "  alice  ");
    let members = vec![
        Member {
            peer: HOST,
            identity: cfg().host_key.identity(),
            kind: Kind::Person,
            name: "hosty".into(),
            role: Role::Host,
        },
        Member { peer: a, identity: id(a), kind: Kind::Person, name: "alice".into(), role: Role::Guest },
    ];
    assert_eq!(fx.len(), 5, "{fx:?}");
    assert_eq!(
        fx[0],
        Effect::SendTo(
            Target::Peer(a),
            HostMsg::Welcome {
                proto: PROTO_VERSION,
                you: a,
                host: HOST,
                host_proof: HostProof::sign(&cfg().host_key, Kind::Person, &HOST, &a),
                kind: RoomKind::Chat,
            }
        )
    );
    match &fx[1] {
        Effect::SendTo(Target::Peer(p), HostMsg::ChatHistory(h)) => {
            assert_eq!(*p, a);
            assert_eq!(h.len(), 1);
            assert_eq!(h[0].text, "before");
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(fx[2], Effect::Broadcast(HostMsg::Presence(members.clone())));
    assert_eq!(fx[3], Effect::SendTo(Target::Peer(a), HostMsg::RoomState { locked: false }));
    assert!(matches!(&fx[4], Effect::Broadcast(HostMsg::Chat(_))));
    let c = chats(&fx);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].kind, ChatKind::System);
    assert_eq!(c[0].from, None);
    assert!(c[0].text.contains("alice") && c[0].text.contains("joined"));
    assert_eq!(r.members(), members);
}

#[test]
fn welcome_says_what_kind_of_room() {
    let mut c = cfg();
    c.kind = RoomKind::CoClaude;
    let mut r = Room::new(c);
    let fx = join(&mut r, pid(1), "a");
    assert!(matches!(&fx[0], Effect::SendTo(_, HostMsg::Welcome { kind: RoomKind::CoClaude, .. })), "{fx:?}");
}

#[test]
fn deny_bad_proto() {
    let mut r = room();
    let p = pid(1);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(
        RoomInput::Guest {
            peer: p,
            msg: {
                let GuestMsg::Hello { name, code, identity, .. } = hello(p, "x") else { unreachable!() };
                GuestMsg::Hello { proto: PROTO_VERSION + 1, name, code, identity }
            },
        },
        0,
    );
    assert!(denied(&fx, p).contains("protocol"));
    assert_eq!(r.members().len(), 1);
}

#[test]
fn deny_wrong_or_missing_code() {
    let mut r = room();
    for (b, c, want) in [(1u8, Some("K7QM-3XPE"), "wrong join code"), (3, Some("junk"), "wrong")] {
        let p = pid(b);
        r.handle(RoomInput::Connected { peer: p }, 0);
        let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "x", c) }, 0);
        assert!(denied(&fx, p).contains(want), "{c:?}");
    }
    // No code at all: asked for one (NeedCode), not counted as a wrong code.
    let p = pid(2);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "x", None) }, 0);
    assert_eq!(fx, vec![Effect::SendTo(Target::Peer(p), HostMsg::NeedCode), Effect::Disconnect(p)]);
    assert_eq!(r.members().len(), 1);
}

#[test]
fn code_input_is_forgiving() {
    let mut r = room();
    let p = pid(1);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "a", Some(" k7qm 3xpd ")) }, 0);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
}

#[test]
fn no_code_room_accepts_anyone() {
    let mut c = cfg();
    c.code = None;
    let mut r = Room::new(c);
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_with(pid(1), "a", None) }, 0);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
    // /kick in a code-less room doesn't try to rotate.
    join(&mut r, pid(2), "b");
    let fx = host(&mut r, "/kick b");
    assert!(!fx.contains(&Effect::RotateCode));
}

#[test]
fn kick_rotates_code_and_old_code_stops_working_immediately() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    let fx = host(&mut r, "/kick alice");
    assert!(fx.contains(&Effect::RotateCode));
    assert!(r.join_code().is_none());
    // Before the new code arrives: everyone is denied, old code included,
    // and so is a fresh identity (the kicked guest with a new key).
    let fx = join(&mut r, pid(9), "alice2");
    assert!(denied(&fx, pid(9)).contains("changing"));
    // New code: host-only Notice with it; others just get a System line.
    let new = JoinCode::parse("ABCD-EF12").unwrap();
    let fx = r.handle(RoomInput::SetJoinCode(new.clone()), 5);
    let host_notes = notices(&fx, Target::Host).join("\n");
    assert!(host_notes.contains("ABCD-EF12"));
    for e in &fx {
        if let Effect::Broadcast(m) | Effect::SendTo(Target::Peer(_), m) = e {
            assert!(!format!("{m:?}").contains("ABCD"), "code leaked to guests: {m:?}");
        }
    }
    assert!(chats(&fx).iter().any(|c| c.text.contains("join code was changed")));
    // Old code fails, new code works; bob stayed in throughout.
    let fx = join(&mut r, pid(10), "x");
    assert!(denied(&fx, pid(10)).contains("wrong"));
    r.handle(RoomInput::Connected { peer: pid(11) }, 6);
    let fx = r.handle(RoomInput::Guest { peer: pid(11), msg: hello_with(pid(11), "y", Some("abcd-ef12")) }, 6);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
    assert!(r.members().iter().any(|m| m.name == "bob"));
}

#[test]
fn code_and_rotate_are_host_only() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    let fx = say(&mut r, pid(1), "/code");
    assert!(notices(&fx, Target::Peer(pid(1)))[0].contains("host only"));
    let fx = say(&mut r, pid(1), "/rotate");
    assert!(!fx.contains(&Effect::RotateCode));
    let fx = say(&mut r, pid(1), "/invite");
    assert!(notices(&fx, Target::Peer(pid(1)))[0].contains("host only"));
    for cmd in ["/invite", "/code"] {
        let n = notices(&host(&mut r, cmd), Target::Host);
        assert_eq!(n.len(), 2, "{n:?}");
        assert!(n[0].contains("corohticket") && n[1].contains(CODE), "{n:?}");
    }
    let fx = host(&mut r, "/rotate");
    assert_eq!(fx, vec![Effect::RotateCode]);
    let n = notices(&host(&mut r, "/invite"), Target::Host);
    assert!(n[1].contains("being changed"), "{n:?}");
}

#[test]
fn help_is_role_specific() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let guest = notices(&say(&mut r, a, "/help"), Target::Peer(a)).join("\n");
    assert!(guest.contains("/who") && !guest.contains("/kick"), "{guest}");
    let host_help = notices(&host(&mut r, "/help"), Target::Host).join("\n");
    assert!(host_help.contains("/invite") && host_help.contains("/kick"), "{host_help}");
    for help in [&guest, &host_help] {
        assert!(!help.contains("@claude") && !help.contains("summon"), "{help}");
    }
}

#[test]
fn wrong_codes_are_rate_limited_room_wide() {
    let mut r = room();
    let mut tripped = 0;
    for i in 0..CODE_FAIL_MAX {
        let p = pid(i as u8 + 1);
        r.handle(RoomInput::Connected { peer: p }, 100);
        let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "g", Some("0000-0000")) }, 100);
        tripped += notices(&fx, Target::Host).len();
    }
    assert_eq!(tripped, 1, "host told once when the limiter trips");
    // Now even the right code is refused (no oracle) until the window passes.
    let p = pid(200);
    r.handle(RoomInput::Connected { peer: p }, 200);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello(p, "ok") }, 200);
    assert!(denied(&fx, p).contains("too many"));
    let p = pid(201);
    r.handle(RoomInput::Connected { peer: p }, 100 + CODE_FAIL_WINDOW_MS);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello(p, "ok") }, 100 + CODE_FAIL_WINDOW_MS);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
}

#[test]
fn allowed_peers_skip_the_code_and_approval_but_not_kicks_or_locks() {
    // Join-code room: an allowed peer needs no code; others still do.
    let mut c = cfg();
    c.allow = [id(pid(1))].into_iter().collect();
    let mut r = Room::new(c);
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_with(pid(1), "bot", None) }, 0);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    r.handle(RoomInput::Connected { peer: pid(2) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(2), msg: hello_with(pid(2), "x", None) }, 0);
    assert_eq!(fx[0], Effect::SendTo(Target::Peer(pid(2)), HostMsg::NeedCode));
    // Approval room: straight in, no request.
    let mut c = cfg();
    c.code = None;
    c.approve = true;
    c.allow = [id(pid(1))].into_iter().collect();
    let mut r = Room::new(c);
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_with(pid(1), "bot", None) }, 0);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    // A kick still sticks, and /lock still holds.
    host(&mut r, "/kick bot");
    r.handle(RoomInput::Connected { peer: pid(1) }, 1);
    assert!(
        denied(&r.handle(RoomInput::Guest { peer: pid(1), msg: hello_with(pid(1), "bot", None) }, 1), pid(1))
            .contains("kicked")
    );
    let mut c = cfg();
    c.allow = [id(pid(3))].into_iter().collect();
    let mut r = Room::new(c);
    host(&mut r, "/lock");
    r.handle(RoomInput::Connected { peer: pid(3) }, 0);
    assert!(
        denied(&r.handle(RoomInput::Guest { peer: pid(3), msg: hello_with(pid(3), "bot", None) }, 0), pid(3))
            .contains("locked")
    );
}

#[test]
fn known_peers_show_as_the_hosts_label() {
    let mut c = cfg();
    c.code = None;
    c.approve = true;
    c.known = [(id(pid(1)), KnownPeer { label: "alice".into(), kind: None })].into_iter().collect();
    let mut r = Room::new(c);
    // Whatever name they claim, the host sees its own label, marked known.
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_with(pid(1), "hosty", None) }, 0);
    let req = fx.iter().find_map(|e| match e {
        Effect::SendTo(Target::Host, HostMsg::JoinRequests(l)) => Some(l[0].clone()),
        _ => None,
    });
    assert_eq!(
        req,
        Some(JoinRequest { peer: pid(1), identity: id(pid(1)), kind: Kind::Person, name: "alice".into(), known: true })
    );
    // Someone else claiming the label is told apart from it.
    r.handle(RoomInput::Connected { peer: pid(2) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(2), msg: hello_with(pid(2), "alice", None) }, 0);
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Host, HostMsg::JoinRequests(l)) if l[1] == JoinRequest { peer: pid(2), identity: id(pid(2)), kind: Kind::Person, name: tagged("alice", pid(2)), known: false })));
}

#[test]
fn host_saves_a_guest_as_a_known_peer() {
    let mut r = room();
    assert!(notices(&host(&mut r, "/peer add bob"), Target::Host)[0].contains("no guests"));
    join(&mut r, pid(1), "Bobby");
    // Bad labels and usage.
    assert!(notices(&host(&mut r, "/peer add b@b"), Target::Host)[0].contains("label"));
    assert!(notices(&host(&mut r, "/peer"), Target::Host)[0].contains("usage"));
    // The only guest: saved, renamed for everyone, persisted.
    let fx = host(&mut r, "/peer add bob");
    assert!(fx.contains(&Effect::SavePeer { label: "bob".into(), identity: id(pid(1)), replace: false }));
    assert!(
        fx.iter().any(|e| matches!(e, Effect::Broadcast(HostMsg::Presence(m)) if m.iter().any(|m| m.name == "bob")))
    );
    // Two guests: name who; a label can't be taken twice.
    join(&mut r, pid(2), "carol");
    assert!(notices(&host(&mut r, "/peer add x"), Target::Host)[0].contains("several"));
    // A label holds one key: say how to pick another, or replace it.
    let n = notices(&host(&mut r, "/peer add BOB carol"), Target::Host);
    assert_eq!(
        n,
        [
            format!("BOB is already a known peer ({}), with a different key.", id(pid(1))),
            "Add them with a different label: /peer add <label> carol".to_string(),
            "Or, if BOB told you their key changed: /peer add --replace BOB carol".to_string(),
        ]
    );
    join(&mut r, pid(3), "Dana S");
    let fx = host(&mut r, "/peer add dana  Dana S");
    assert!(fx.contains(&Effect::SavePeer { label: "dana".into(), identity: id(pid(3)), replace: false }), "{fx:?}");
    let fx = host(&mut r, "/peer add carol carol");
    assert!(fx.contains(&Effect::SavePeer { label: "carol".into(), identity: id(pid(2)), replace: false }));
    // --replace: carol's key takes over "dana" (the old one is dropped).
    let fx = host(&mut r, "/peer add --replace dana carol");
    assert!(fx.contains(&Effect::SavePeer { label: "dana".into(), identity: id(pid(2)), replace: true }), "{fx:?}");
    assert!(r.members().iter().any(|m| m.peer == pid(2) && m.name == "dana"));
    // Guests can't.
    assert!(notices(&say(&mut r, pid(2), "/peer add me"), Target::Peer(pid(2)))[0].contains("host only"));
}

#[test]
fn deny_kicked_on_rejoin() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    host(&mut r, "/kick alice");
    r.handle(RoomInput::Disconnected { peer: a }, 0);
    let fx = join(&mut r, a, "alice");
    assert!(denied(&fx, a).contains("kicked"));
}

#[test]
fn deny_host_id_as_guest() {
    let mut r = room();
    let fx = join(&mut r, HOST, "imposter");
    assert!(denied(&fx, HOST).contains("host"));
}

#[test]
fn pre_hello_frames_disconnect() {
    let mut r = room();
    let p = pid(1);
    for msg in [chat(p, "hi"), GuestMsg::Bye] {
        r.handle(RoomInput::Connected { peer: p }, 0);
        let fx = r.handle(RoomInput::Guest { peer: p, msg }, 0);
        assert_eq!(fx, vec![Effect::Disconnect(p)]);
    }
    // And a frame from a never-connected peer.
    let fx = say(&mut r, pid(7), "hi");
    assert_eq!(fx, vec![Effect::Disconnect(pid(7))]);
    // After disconnect-for-violation, a Hello on the dead connection is also refused.
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello(p, "x") }, 0);
    assert_eq!(fx, vec![Effect::Disconnect(p)]);
    assert!(r.chat_log().is_empty());
}

#[test]
fn name_sanitizing() {
    let mut r = room();
    join(&mut r, pid(1), "   ");
    join(&mut r, pid(2), "e\x1b[31mvil\nname");
    join(&mut r, pid(3), &"x".repeat(100));
    let m = r.members();
    assert_eq!(m[1].name, pid(1).short());
    assert_eq!(m[2].name, "e 31mvil name");
    assert_eq!(m[3].name.chars().count(), MAX_NAME_CHARS);
}

#[test]
fn a_name_is_one_identitys() {
    let mut r = coclaude();
    join(&mut r, pid(1), "gus");
    join(&mut r, pid(2), "GUS");
    // Another device of the first one's keeps the name.
    r.handle(RoomInput::Connected { peer: pid(3) }, 0);
    r.handle(RoomInput::Guest { peer: pid(3), msg: hello_as(&key_of(pid(1)), Kind::Person, pid(3), "gus", Some(CODE)) }, 0);
    // The name someone was given is theirs too, and a long one keeps its tag.
    join(&mut r, pid(4), &tagged("GUS", pid(2)));
    join(&mut r, pid(5), &"x".repeat(40));
    join(&mut r, pid(6), &"x".repeat(40));
    let names = |r: &Room| r.members()[1..].iter().map(|m| m.name.clone()).collect::<Vec<_>>();
    let want = [
        "gus".to_string(),
        tagged("GUS", pid(2)),
        "gus".into(),
        tagged(&tagged("GUS", pid(2)), pid(4)),
        "x".repeat(MAX_NAME_CHARS),
        tagged(&"x".repeat(MAX_NAME_CHARS - 5), pid(6)),
    ];
    assert_eq!(names(&r), want);
    // Rows say the same name, and it stays theirs after they left.
    let fx = guest_rows(&mut r, pid(2), vec![reply(1, "hi")], 10);
    assert_eq!(rows_of(&fx)[0].from_name, tagged("GUS", pid(2)));
    guest_rows(&mut r, pid(1), vec![reply(1, "mine")], 10);
    for p in [1, 2, 3] {
        r.handle(RoomInput::Disconnected { peer: pid(p) }, 20);
    }
    join(&mut r, pid(7), "gus");
    join(&mut r, pid(1), "gus");
    assert_eq!(names(&r)[3..], [tagged("gus", pid(7)), "gus".into()]);
}

/// The person who asks is told apart before the host reads the name.
#[test]
fn a_waiting_requests_name_is_taken() {
    let mut r = approve_room();
    ask(&mut r, pid(1), "gus", 0);
    r.handle(RoomInput::Connected { peer: pid(2) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(2), msg: hello_with(pid(2), "Gus", None) }, 0);
    let shown = fx.iter().find_map(|e| match e {
        Effect::SendTo(Target::Host, HostMsg::JoinRequests(l)) => Some(l.iter().map(|q| q.name.clone()).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(shown, Some(vec!["gus".to_string(), tagged("Gus", pid(2))]));
}

/// `name` with the start of the identity of `p`.
fn tagged(name: &str, p: EndpointId) -> String {
    format!("{name}-{}", &hex::encode(id(p).0)[..4])
}

#[test]
fn hello_twice_is_protocol_error() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    host(&mut r, "some history");
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello(a, "alice2") }, 2);
    // Nothing re-sent to the peer: no Welcome, no history.
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(_), _))), "{fx:?}");
    assert_eq!(*fx.last().unwrap(), Effect::Disconnect(a));
    assert!(matches!(&fx[0], Effect::Broadcast(HostMsg::Presence(m)) if m.len() == 1));
    assert!(chats(&fx)[0].text.contains("protocol error"));
    assert_eq!(r.members().len(), 1);
    // The Disconnected that follows is a no-op; a proper reconnect works.
    assert!(r.handle(RoomInput::Disconnected { peer: a }, 3).is_empty());
    let fx = join(&mut r, a, "alice");
    assert!(matches!(fx[0], Effect::SendTo(Target::Peer(_), HostMsg::Welcome { .. })));
    assert_eq!(r.members()[1].name, "alice");
}

#[test]
fn hello_on_second_connection_while_joined_is_protocol_error() {
    // `Connected` for a still-joined peer is ignored, so its Hello is a
    // duplicate Hello → Disconnect, never a re-send.
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    assert!(r.handle(RoomInput::Connected { peer: a }, 2).is_empty());
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello(a, "alice") }, 2);
    assert_eq!(*fx.last().unwrap(), Effect::Disconnect(a));
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Welcome { .. }))));
}

// ---- leave ---------------------------------------------------------------

#[test]
fn bye_and_disconnect_leave() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice");
    join(&mut r, b, "bob");
    let fx = r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::Bye }, 5);
    assert!(matches!(&fx[0], Effect::Broadcast(HostMsg::Presence(m)) if m.len() == 2));
    let c = chats(&fx);
    assert!(c[0].text.contains("alice") && c[0].text.contains("left"));
    assert_eq!(*fx.last().unwrap(), Effect::Disconnect(a));
    // The Disconnected that follows is a no-op.
    assert!(r.handle(RoomInput::Disconnected { peer: a }, 6).is_empty());

    let fx = r.handle(RoomInput::Disconnected { peer: b }, 7);
    assert!(matches!(&fx[0], Effect::Broadcast(HostMsg::Presence(m)) if m.len() == 1));
    assert!(chats(&fx)[0].text.contains("bob"));
    assert_eq!(r.members().len(), 1);
}

#[test]
fn pending_disconnect_is_silent() {
    let mut r = room();
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    assert!(r.handle(RoomInput::Disconnected { peer: pid(1) }, 0).is_empty());
}

// ---- chat ----------------------------------------------------------------

#[test]
fn chat_broadcast_and_seq_monotonic() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice"); // seq 1 = join line
    let fx = say(&mut r, a, "  hello all  ");
    assert_eq!(fx.len(), 1);
    let c = &chats(&fx)[0];
    assert_eq!(c.seq, 2);
    assert_eq!(c.ts_ms, 10);
    assert_eq!(c.from, Some(a));
    assert_eq!(c.from_name, "alice");
    assert_eq!(c.kind, ChatKind::Human);
    assert_eq!(c.text, "hello all");
    let c = &chats(&host(&mut r, "hi alice"))[0];
    assert_eq!(c.seq, 3);
    assert_eq!(c.from, Some(HOST));
    assert_eq!(c.from_name, "hosty");
    let seqs: Vec<Seq> = r.chat_log().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
}

#[test]
fn empty_lines_ignored_and_control_chars_stripped() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    assert!(say(&mut r, a, "   \t ").is_empty());
    assert!(host(&mut r, "").is_empty());
    let c = &chats(&say(&mut r, a, "red\x1b[31m text\x07"))[0];
    assert_eq!(c.text, "red [31m text");
}

#[test]
fn overlong_line_refused() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let fx = say(&mut r, a, &"x".repeat(MAX_LINE_CHARS + 1));
    assert!(chats(&fx).is_empty());
    assert_eq!(notices(&fx, Target::Peer(a)).len(), 1);
}

#[test]
fn host_never_kicked() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    for cmd in ["/kick hosty", &format!("/kick {}", hex::encode(HOST.0))] {
        let fx = host(&mut r, cmd);
        assert_eq!(fx.len(), 1, "{cmd}");
        assert!(notices(&fx, Target::Host)[0].contains("host"), "{cmd}");
    }
    assert_eq!(r.members().len(), 2);
}

#[test]
fn removed_commands_are_unknown() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    for cmd in ["/mute alice", "/summon off", "/approve 1", "/deny 1"] {
        let n = notices(&host(&mut r, cmd), Target::Host);
        assert!(n[0].contains("unknown command"), "{cmd}: {n:?}");
    }
}

// ---- lock ------------------------------------------------------------------

#[test]
fn lock_keeps_guests_and_refuses_new_ones() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice");
    let fx = host(&mut r, "/lock");
    assert!(chats(&fx)[0].text.contains("locked"));
    assert!(fx.contains(&Effect::Broadcast(HostMsg::RoomState { locked: true })));
    assert!(r.locked());
    assert!(notices(&host(&mut r, "/lock"), Target::Host)[0].contains("already"));

    // Alice stays and can chat.
    assert_eq!(chats(&say(&mut r, a, "still here")).len(), 1);
    // Bob, with the right code, is refused.
    let fx = join(&mut r, b, "bob");
    assert!(matches!(&fx[0], Effect::SendTo(_, HostMsg::Denied { reason }) if reason.contains("locked")), "{fx:?}");
    assert_eq!(fx[1], Effect::Disconnect(b));
    // Alice reconnecting is a new join: refused too.
    r.handle(RoomInput::Disconnected { peer: a }, 0);
    assert!(matches!(&join(&mut r, a, "alice")[0], Effect::SendTo(_, HostMsg::Denied { .. })));
    // Locked-room attempts don't feed the wrong-code limiter.
    for i in 0..(CODE_FAIL_MAX as u8 + 5) {
        let p = pid(100 + i);
        r.handle(RoomInput::Connected { peer: p }, 0);
        r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "x", Some("WRONGWRONG")) }, 1);
    }
    assert!(r.code_fails.is_empty());

    let fx = host(&mut r, "/unlock");
    assert!(chats(&fx)[0].text.contains("unlocked"));
    assert!(fx.contains(&Effect::Broadcast(HostMsg::RoomState { locked: false })));
    assert!(matches!(&join(&mut r, b, "bob")[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
    assert!(notices(&host(&mut r, "/unlock"), Target::Host)[0].contains("already"));
}

// ---- peer matching ----------------------------------------------------------

#[test]
fn peer_matching_by_name_and_prefix() {
    let mut r = room();
    let mut p1 = [0u8; 32];
    p1[0] = 0xab;
    p1[1] = 0x11;
    let mut p2 = [0u8; 32];
    p2[0] = 0xab;
    p2[1] = 0x22;
    let (p1, p2) = (EndpointId(p1), EndpointId(p2));
    join(&mut r, p1, "sam");
    join(&mut r, p2, "kim");

    // Ambiguous prefix → Notice listing both.
    let n = notices(&host(&mut r, "/kick ab"), Target::Host);
    assert!(n[0].contains("ambiguous") && n[0].contains(&p1.short()) && n[0].contains(&p2.short()), "{n:?}");
    // Not found.
    assert!(notices(&host(&mut r, "/kick zed"), Target::Host)[0].contains("no member"));
    assert!(notices(&host(&mut r, "/kick cd"), Target::Host)[0].contains("no member"));
    // Missing arg.
    assert!(notices(&host(&mut r, "/kick"), Target::Host)[0].contains("usage"));
    // Unique prefix (case-insensitive hex).
    let fx = host(&mut r, "/kick AB22");
    assert!(chats(&fx)[0].text.contains(&p2.short()));
    assert_eq!(r.members().len(), 2);
    assert_eq!(r.members()[1].peer, p1);
}

// ---- kick ------------------------------------------------------------------

#[test]
fn kick_flow() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice");
    join(&mut r, b, "bob");
    let fx = host(&mut r, "/kick alice being rude");
    assert_eq!(fx[0], Effect::SendTo(Target::Peer(a), HostMsg::Kicked { reason: "being rude".into() }));
    assert_eq!(fx[1], Effect::Disconnect(a));
    assert!(matches!(&fx[2], Effect::Broadcast(HostMsg::Presence(m)) if m.len() == 2));
    let c = chats(&fx);
    assert_eq!(c[0].kind, ChatKind::System);
    assert!(c[0].text.contains("kicked"));
    assert_eq!(r.members().len(), 2);

    // Frames after kick → Disconnect only.
    let fx = say(&mut r, a, "let me in");
    assert_eq!(fx, vec![Effect::Disconnect(a)]);
    // Disconnected after kick is a no-op (no second "left" line).
    assert!(r.handle(RoomInput::Disconnected { peer: a }, 0).is_empty());

    // Default reason.
    let fx = host(&mut r, "/kick bob");
    assert_eq!(fx[0], Effect::SendTo(Target::Peer(b), HostMsg::Kicked { reason: "kicked by host".into() }));
    // Kicking someone not present.
    assert!(notices(&host(&mut r, "/kick bob"), Target::Host)[0].contains("no member"));
}

// ---- commands --------------------------------------------------------------

#[test]
fn who_lists_members() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let fx = say(&mut r, a, "/who");
    assert_eq!(fx.len(), 1);
    let n = &notices(&fx, Target::Peer(a))[0];
    assert!(n.contains("hosty") && n.contains("host") && n.contains("alice") && n.contains(&a.short()), "{n}");
    let fx = host(&mut r, "/WHO");
    assert_eq!(notices(&fx, Target::Host).len(), 1);
}

#[test]
fn host_only_enforced() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice");
    join(&mut r, b, "bob");
    let log_len = r.chat_log().len();
    for cmd in ["/lock", "/unlock", "/kick bob", "/rotate", "/admit X", "/reject bob", "/peer add x bob", "/invite"] {
        let fx = say(&mut r, a, cmd);
        assert_eq!(fx.len(), 1, "{cmd}");
        assert!(notices(&fx, Target::Peer(a))[0].contains("host only"), "{cmd}");
    }
    assert!(!r.locked());
    assert_eq!(r.members().len(), 3);
    assert_eq!(r.chat_log().len(), log_len);
}

#[test]
fn unknown_command_notice() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    for cmd in ["/frobnicate", "/", "/collapse"] {
        let fx = say(&mut r, a, cmd);
        assert_eq!(fx.len(), 1, "{cmd}");
        assert!(notices(&fx, Target::Peer(a))[0].contains("unknown command"));
    }
}

// ---- review regressions ------------------------------------------------------

fn say_at(r: &mut Room, p: EndpointId, text: &str, now: TimestampMs) -> Vec<Effect> {
    r.handle(RoomInput::Guest { peer: p, msg: chat(p, text) }, now)
}

#[test]
fn human_chat_keeps_lines_and_collapses_within_them() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let c = &chats(&say(&mut r, a, "\n\n  one\ntwo\t\tthree \u{3000} four  \n\n\n\nfive\n\n"))[0];
    assert_eq!(c.text, "one\ntwo three four\n\nfive");
    // Too many lines is refused.
    let many = vec!["x"; MAX_LINES + 1].join("\n");
    assert!(chats(&say(&mut r, a, &many)).is_empty());
    // A command stays one line.
    let fx = say(&mut r, a, "/who\nextra");
    assert!(chats(&fx).is_empty());
}

/// Finding 4: bidi / zero-width chars stripped from all chat text.
#[test]
fn format_chars_stripped_from_text() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let raw = "a\u{202E}b\u{2066}c\u{200B}d\u{FEFF}e\u{2028}f\u{200F}g\u{2069}";
    assert_eq!(chats(&say(&mut r, a, raw))[0].text, "abcdefg");
    // A line of only invisible chars is empty → ignored.
    assert!(say(&mut r, a, "\u{200B}\u{202E}").is_empty());
}

/// Finding 4: names can't carry label delimiters, quotes or format chars.
#[test]
fn name_label_delimiters_and_format_chars_removed() {
    let mut r = room();
    join(&mut r, pid(1), "eve\" (abababab): [x]");
    join(&mut r, pid(2), "m\u{202E}al\u{200D}lory\u{2069}");
    join(&mut r, pid(3), "\"()[]:");
    let m = r.members();
    assert_eq!(m[1].name, "eve abababab x");
    assert_eq!(m[2].name, "mallory");
    assert_eq!(m[3].name, pid(3).short());
}

/// Finding 4: a guest can't take the host's or the system's name.
#[test]
fn reserved_names_get_guest_suffix() {
    let mut r = room();
    join(&mut r, pid(1), "HOSTY");
    join(&mut r, pid(2), "Coroh");
    join(&mut r, pid(3), "hosty\u{200B}");
    join(&mut r, pid(4), "hosty2");
    let m = r.members();
    assert_eq!(m[1].name, "HOSTY-guest");
    assert_eq!(m[2].name, "Coroh-guest");
    assert_eq!(m[3].name, tagged("hosty-guest", pid(3)), "the first one has it");
    assert_eq!(m[4].name, "hosty2");
    // Max-length impersonation still gets the suffix (after the cap).
    let mut c = cfg();
    c.host_name = "h".repeat(40);
    let mut r = Room::new(c);
    join(&mut r, pid(1), &"H".repeat(40));
    assert_eq!(r.members()[1].name, format!("{}{RESERVED_NAME_SUFFIX}", "H".repeat(MAX_NAME_CHARS)));
}

#[test]
fn host_name_from_config_is_sanitized() {
    let mut c = cfg();
    c.host_name = "bo\"b\n(admin)".into();
    let r = Room::new(c);
    assert_eq!(r.members()[0].name, "bob admin");
}

/// Finding 2: the log is capped; the oldest entries go.
#[test]
fn log_cap_evicts_oldest() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice"); // seq 1
    host(&mut r, "one"); // seq 2
    say(&mut r, a, "two"); // seq 3
    for i in 0..LOG_CAP {
        host(&mut r, &format!("line {i}"));
    }
    let log = r.chat_log();
    assert_eq!(log.len(), LOG_CAP);
    assert_eq!(log[0].seq, 4);
    assert_eq!(log.last().unwrap().seq, LOG_CAP as Seq + 3);
    assert!(log.windows(2).all(|w| w[1].seq == w[0].seq + 1));
    assert_eq!(log[0].text, "line 0");
}

/// Finding 2: ChatHistory carries only the tail.
#[test]
fn chat_history_is_tail_only() {
    let mut r = room();
    for i in 0..(HISTORY_TAIL + 50) {
        host(&mut r, &format!("line {i}"));
    }
    let fx = join(&mut r, pid(1), "a");
    let Effect::SendTo(_, HostMsg::ChatHistory(h)) = &fx[1] else { panic!("{:?}", fx[1]) };
    assert_eq!(h.len(), HISTORY_TAIL);
    assert_eq!(h[0].text, "line 50");
    assert_eq!(h.last().unwrap().text, format!("line {}", HISTORY_TAIL + 49));
}

#[test]
fn line_limit_is_2000_chars() {
    assert_eq!(MAX_LINE_CHARS, 2000);
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    assert_eq!(chats(&say(&mut r, a, &"é".repeat(MAX_LINE_CHARS))).len(), 1);
    assert!(chats(&say(&mut r, a, &"é".repeat(MAX_LINE_CHARS + 1))).is_empty());
}

/// Finding 2: worst-case ChatHistory frame stays well under MAX_FRAME.
#[test]
fn worst_case_history_frame() {
    use coroh_proto::{MAX_FRAME, codec};
    let wide = '\u{10FFFF}'; // 4 bytes in UTF-8
    let mut r = room();
    let g = pid(9);
    join(&mut r, g, &wide.to_string().repeat(MAX_NAME_CHARS + 10));
    for i in 0..HISTORY_TAIL as u64 {
        let body = wide.to_string().repeat(MAX_LINE_CHARS);
        // A minute apart: never rate-limited.
        let msg = chat(g, &body);
        let fx = r.handle(RoomInput::Guest { peer: g, msg }, 10 + i * 60_000);
        assert_eq!(chats(&fx).len(), 1);
    }
    // Every retained entry is maximal (a signed human line, full length).
    assert!(
        r.chat_log()
            .iter()
            .rev()
            .take(HISTORY_TAIL)
            .all(|e| { e.text.chars().count() == MAX_LINE_CHARS && e.kind == ChatKind::Human && e.signed.is_some() })
    );
    let fx = join(&mut r, pid(1), "a");
    let hist = fx.iter().find(|e| matches!(e, Effect::SendTo(_, HostMsg::ChatHistory(_)))).unwrap();
    let Effect::SendTo(_, msg) = hist else { unreachable!() };
    let bytes = codec::encode(msg).unwrap().len();
    assert!(bytes < MAX_FRAME / 2, "worst-case ChatHistory is {bytes} bytes (MAX_FRAME {MAX_FRAME})");
}

/// Finding 2: per-guest token bucket with throttled notices; host exempt.
#[test]
fn guest_rate_limit() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice"); // costs one token at t=1
    join(&mut r, b, "bob");
    let t = 1;
    for i in 0..(RATE_BURST - 1) {
        assert_eq!(chats(&say_at(&mut r, a, &format!("m{i}"), t)).len(), 1, "line {i}");
    }
    let n = r.chat_log().len();
    // Over the limit: dropped, one Notice.
    let fx = say_at(&mut r, a, "flood", t);
    assert!(chats(&fx).is_empty());
    assert_eq!(notices(&fx, Target::Peer(a)).len(), 1);
    assert!(notices(&fx, Target::Peer(a))[0].contains("slow down"));
    // Within the notice interval: dropped silently. (+100ms refills only 0.2.)
    assert!(say_at(&mut r, a, "flood", t + 100).is_empty());
    // Multi-line messages and commands count too.
    assert!(say_at(&mut r, a, "flood\nmore", t + 200).is_empty());
    assert!(say_at(&mut r, a, "/who", t + 300).is_empty());
    assert_eq!(r.chat_log().len(), n);
    // Other guests are unaffected.
    assert_eq!(chats(&say_at(&mut r, b, "hi", t + 300)).len(), 1);
    // Refill: 2 lines/s → one token after 500ms (0.8 left from before + 0.2).
    assert_eq!(chats(&say_at(&mut r, a, "ok", t + 500)).len(), 1);
    // Next over-limit after the notice interval → a fresh Notice.
    assert_eq!(chats(&say_at(&mut r, a, "ok2", t + 1000)).len(), 1);
    let fx = say_at(&mut r, a, "flood", t + 1000);
    assert!(chats(&fx).is_empty());
    assert_eq!(notices(&fx, Target::Peer(a)).len(), 1);
    // Long idle refills to the burst, not beyond.
    let t2 = t + 60_000;
    let ok = (0..RATE_BURST + 5).filter(|i| !chats(&say_at(&mut r, a, &format!("x{i}"), t2)).is_empty()).count();
    assert_eq!(ok as u64, RATE_BURST);
    // Host is exempt.
    for i in 0..(RATE_BURST * 5) {
        assert_eq!(chats(&r.handle(RoomInput::HostLine { text: format!("h{i}") }, t2)).len(), 1);
    }
}

#[test]
fn rate_limit_survives_rejoin_and_limits_join_churn() {
    let mut r = room();
    let a = pid(1);
    let mut denied_at = None;
    for i in 0..(RATE_BURST + 2) {
        r.handle(RoomInput::Connected { peer: a }, 5);
        let fx = r.handle(RoomInput::Guest { peer: a, msg: hello(a, "a") }, 5);
        if let Effect::SendTo(_, HostMsg::Denied { reason }) = &fx[0] {
            assert!(reason.contains("too fast"), "{reason}");
            assert_eq!(fx[1], Effect::Disconnect(a));
            denied_at = Some(i);
            break;
        }
        r.handle(RoomInput::Disconnected { peer: a }, 5);
    }
    assert_eq!(denied_at, Some(RATE_BURST));
    // After a refill the guest can join again.
    r.handle(RoomInput::Connected { peer: a }, 1000);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello(a, "a") }, 1000);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
}

/// Finding 5: guests learn the room state on join and on every change.
#[test]
fn room_state_on_join_and_on_change() {
    let mut r = room();
    let a = pid(1);
    let fx = join(&mut r, a, "alice");
    assert!(fx.contains(&Effect::SendTo(Target::Peer(a), HostMsg::RoomState { locked: false })));
    let states =
        |fx: &[Effect]| fx.iter().filter(|e| matches!(e, Effect::Broadcast(HostMsg::RoomState { .. }))).count();
    let fx = host(&mut r, "/lock");
    assert_eq!(states(&fx), 1);
    assert!(fx.contains(&Effect::Broadcast(HostMsg::RoomState { locked: true })));
    // No change → no RoomState.
    assert_eq!(states(&host(&mut r, "/lock")), 0);
    let fx = host(&mut r, "/unlock");
    assert_eq!(states(&fx), 1);
    assert!(fx.contains(&Effect::Broadcast(HostMsg::RoomState { locked: false })));
    assert_eq!(states(&host(&mut r, "/unlock")), 0);
}

/// Finding 6: the joiner gets Presence exactly once, after ChatHistory and
/// before RoomState; Welcome is first.
#[test]
fn joiner_frame_order_and_single_presence() {
    let mut r = room();
    let a = pid(1);
    let fx = join(&mut r, a, "alice");
    // Frames that reach the joiner, in order.
    let to_joiner: Vec<&HostMsg> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(p), m) if *p == a => Some(m),
            Effect::Broadcast(m) => Some(m),
            _ => None,
        })
        .collect();
    let kinds: Vec<&str> = to_joiner
        .iter()
        .map(|m| match m {
            HostMsg::Welcome { .. } => "welcome",
            HostMsg::ChatHistory(_) => "history",
            HostMsg::Presence(_) => "presence",
            HostMsg::RoomState { .. } => "roomstate",
            HostMsg::Chat(_) => "chat",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["welcome", "history", "presence", "roomstate", "chat"]);
    assert_eq!(fx.len(), 5);
}

#[test]
fn typing_is_relayed_to_everyone_else_and_throttled() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice");
    join(&mut r, b, "bob");
    let typing =
        |r: &mut Room, t: Typing, now: u64| r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::Typing(t) }, now);
    let to = |fx: &[Effect]| -> Vec<(Target, Typing)> {
        fx.iter()
            .map(|e| match e {
                Effect::SendTo(t, HostMsg::Typing { from, name, typing }) => {
                    assert_eq!((*from, name.as_str()), (a, "alice"));
                    (*t, *typing)
                }
                other => panic!("{other:?}"),
            })
            .collect()
    };
    // To the host and bob, never back to alice; no chat entry, no log.
    let fx = typing(&mut r, Typing::Room, 100);
    assert_eq!(to(&fx), vec![(Target::Host, Typing::Room), (Target::Peer(b), Typing::Room)]);
    // A refresh or a switch inside the gap is dropped; after it, relayed.
    assert!(typing(&mut r, Typing::Room, 100 + TYPING_MIN_GAP_MS - 1).is_empty());
    assert_eq!(to(&typing(&mut r, Typing::Room, 100 + TYPING_MIN_GAP_MS)).len(), 2);
    // Idle goes through at once, but only once.
    assert_eq!(to(&typing(&mut r, Typing::Idle, 700)).len(), 2);
    assert!(typing(&mut r, Typing::Idle, 701).is_empty());
    // Idle with nothing before it says nothing.
    let fx = r.handle(RoomInput::Guest { peer: b, msg: GuestMsg::Typing(Typing::Idle) }, 800);
    assert!(fx.is_empty());

    // The host's own state goes to every guest (with the host's name).
    let fx = r.handle(RoomInput::HostTyping(Typing::Room), 900);
    let targets: Vec<Target> = fx
        .iter()
        .map(|e| match e {
            Effect::SendTo(t, HostMsg::Typing { from, typing: Typing::Room, name }) => {
                assert_eq!((*from, name.as_str()), (cfg().host, "hosty"));
                *t
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(targets, vec![Target::Peer(a), Target::Peer(b)]);
    // Typing never touches the chat bucket: chat still flows after a burst.
    for i in 0..50 {
        typing(&mut r, if i % 2 == 0 { Typing::Room } else { Typing::Idle }, 2000 + i);
    }
    assert_eq!(chats(&say(&mut r, a, "still here")).len(), 1);
}

// ---- approval ------------------------------------------------------------

fn approve_room() -> Room {
    let mut c = cfg();
    c.code = None;
    c.approve = true;
    Room::new(c)
}

/// Connect + Hello with no code; returns the pairing code the guest was shown.
fn ask(r: &mut Room, p: EndpointId, name: &str, now: TimestampMs) -> String {
    r.handle(RoomInput::Connected { peer: p }, now);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, name, None) }, now);
    fx.iter()
        .find_map(|e| match e {
            Effect::SendTo(Target::Peer(q), HostMsg::Pending { code, host_name }) if *q == p => {
                assert_eq!(host_name, "hosty");
                Some(code.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Pending: {fx:?}"))
}

fn requests(fx: &[Effect]) -> Option<Vec<String>> {
    fx.iter().rev().find_map(|e| match e {
        Effect::SendTo(Target::Host, HostMsg::JoinRequests(l)) => Some(l.iter().map(|r| r.name.clone()).collect()),
        _ => None,
    })
}

#[test]
fn approval_guest_waits_until_the_host_types_its_code() {
    let mut r = approve_room();
    let a = pid(1);
    r.handle(RoomInput::Connected { peer: a }, 0);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_with(a, "alice", None) }, 0);
    // Shown a 4-symbol code; the host sees who is waiting, never the code.
    let code = match &fx[0] {
        Effect::SendTo(_, HostMsg::Pending { code, .. }) => code.clone(),
        e => panic!("{e:?}"),
    };
    assert_eq!(code.len(), 4);
    assert_eq!(requests(&fx), Some(vec!["alice".to_string()]));
    assert!(
        !format!("{:?}", fx.iter().filter(|e| matches!(e, Effect::SendTo(Target::Host, _))).collect::<Vec<_>>())
            .contains(&code)
    );
    assert_eq!(r.members().len(), 1);
    // Waiting guests can't chat or anything else; their frames just wait.
    assert!(say(&mut r, a, "hi").is_empty());

    // A wrong code admits no one; the right one (any case) lets alice in.
    assert!(notices(&host(&mut r, "/admit UUUU"), Target::Host)[0].contains("no one waiting"));
    let fx = host(&mut r, &format!("/admit {}", code.to_lowercase()));
    assert_eq!(requests(&fx), Some(vec![]));
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(p), HostMsg::Welcome { .. }) if *p == a)));
    assert_eq!(r.members().len(), 2);
    // Back after a drop: no second approval this session.
    r.handle(RoomInput::Disconnected { peer: a }, 1);
    r.handle(RoomInput::Connected { peer: a }, 2);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_with(a, "alice", None) }, 2);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    // Kicked: out for good, whatever code they show later.
    host(&mut r, "/kick alice");
    r.handle(RoomInput::Connected { peer: a }, 3);
    assert!(
        denied(&r.handle(RoomInput::Guest { peer: a, msg: hello_with(a, "alice", None) }, 3), a).contains("kicked")
    );
}

#[test]
fn approval_requests_are_bounded_and_expire() {
    let mut r = approve_room();
    // /admit with no code lists who is waiting.
    assert!(notices(&host(&mut r, "/admit"), Target::Host)[0].contains("no one"));
    for b in 1..=MAX_REQUESTS as u8 {
        ask(&mut r, pid(b), &format!("g{b}"), 0);
    }
    assert!(notices(&host(&mut r, "/admit"), Target::Host)[0].contains("g1 ("));
    // One more pushes the oldest out.
    let p = pid(50);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "late", None) }, 0);
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(q), HostMsg::Denied { .. }) if *q == pid(1))));
    assert_eq!(requests(&fx).unwrap().len(), MAX_REQUESTS);
    // Unanswered requests time out on the next input.
    let fx = host(&mut r, "hi");
    assert_eq!(requests(&fx), None);
    let fx = r.handle(RoomInput::HostLine { text: "later".into() }, REQUEST_TTL_MS);
    assert_eq!(fx.iter().filter(|e| matches!(e, Effect::SendTo(_, HostMsg::Denied { .. }))).count(), MAX_REQUESTS);
    assert_eq!(requests(&fx), Some(vec![]));
    // Room-wide request limit: fresh identities don't get around it.
    let mut r = approve_room();
    for b in 0..REQUEST_RATE_MAX as u8 {
        ask(&mut r, pid(100 + b), "x", 1000);
    }
    let p = pid(200);
    r.handle(RoomInput::Connected { peer: p }, 1000);
    assert!(
        denied(&r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "x", None) }, 1000), p).contains("too many")
    );
}

#[test]
fn approval_lock_turns_waiting_guests_away_and_bye_withdraws() {
    let mut r = approve_room();
    ask(&mut r, pid(1), "a", 0);
    ask(&mut r, pid(2), "b", 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(2), msg: GuestMsg::Bye }, 0);
    assert_eq!(requests(&fx), Some(vec!["a".to_string()]));
    let fx = host(&mut r, "/lock");
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(q), HostMsg::Denied { reason }) if *q == pid(1) && reason.contains("locked"))));
    assert_eq!(requests(&fx), Some(vec![]));
    r.handle(RoomInput::Connected { peer: pid(3) }, 0);
    assert!(
        denied(&r.handle(RoomInput::Guest { peer: pid(3), msg: hello_with(pid(3), "c", None) }, 0), pid(3))
            .contains("locked")
    );
    // /reject turns one waiting guest away, by name.
    let mut r = approve_room();
    ask(&mut r, pid(4), "dave", 0);
    assert!(notices(&host(&mut r, "/reject erin"), Target::Host)[0].contains("no one waiting"));
    let fx = host(&mut r, "/reject Dave");
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(q), HostMsg::Denied { reason }) if *q == pid(4) && reason.contains("turned down"))));
    assert!(fx.contains(&Effect::Disconnect(pid(4))));
    assert_eq!(requests(&fx), Some(vec![]));
    // Shared-code rooms have no /admit.
    assert!(notices(&host(&mut room(), "/admit K7QM"), Target::Host)[0].contains("join code"));
}

// ---- identities and signatures ------------------------------------------

fn denied_reason(fx: &[Effect]) -> Option<String> {
    fx.iter().find_map(|e| match e {
        Effect::SendTo(_, HostMsg::Denied { reason }) => Some(reason.clone()),
        _ => None,
    })
}

#[test]
fn hello_needs_a_proof_for_this_connection_and_room() {
    let mut r = room();
    let a = pid(1);
    r.handle(RoomInput::Connected { peer: a }, 0);
    // Signed for another endpoint (a replayed Hello): denied.
    let replay = hello_as(&key_of(a), Kind::Person, pid(2), "alice", Some(CODE));
    let fx = r.handle(RoomInput::Guest { peer: a, msg: replay }, 0);
    assert!(denied_reason(&fx).unwrap().contains("identity proof"), "{fx:?}");
    // Signed for another room: denied.
    let b = pid(3);
    r.handle(RoomInput::Connected { peer: b }, 0);
    let identity = IdentityProof::sign(&key_of(b), Kind::Person, &b, &pid(9));
    let msg = GuestMsg::Hello { proto: PROTO_VERSION, name: "b".into(), code: Some(CODE.into()), identity };
    assert!(denied_reason(&r.handle(RoomInput::Guest { peer: b, msg }, 0)).is_some());
    // The host's own identity can't join its room.
    let c = pid(4);
    r.handle(RoomInput::Connected { peer: c }, 0);
    let msg = hello_as(&cfg().host_key, Kind::Person, c, "me", Some(CODE));
    assert!(denied_reason(&r.handle(RoomInput::Guest { peer: c, msg }, 0)).unwrap().contains("hosting"));
}

#[test]
fn welcome_proves_the_host_to_that_connection() {
    let mut r = room();
    let a = pid(1);
    let fx = join(&mut r, a, "alice");
    let Effect::SendTo(_, HostMsg::Welcome { host_proof, .. }) = &fx[0] else { panic!("{fx:?}") };
    assert!(host_proof.verify(&HOST, &a));
    assert!(!host_proof.verify(&HOST, &pid(2)));
    assert_eq!(host_proof.identity, cfg().host_key.identity());
}

#[test]
fn chat_lines_are_signed_and_checked() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    // A good line carries its signature through, and anyone can check it.
    let e = &chats(&say(&mut r, a, "hi"))[0];
    assert_eq!(coroh_proto::crypto::verify_entry(e, &HOST), coroh_proto::crypto::Verified::By(id(a)));
    // The host's own lines are signed by the host identity.
    let e = &chats(&host(&mut r, "hello"))[0];
    assert_eq!(
        coroh_proto::crypto::verify_entry(e, &HOST),
        coroh_proto::crypto::Verified::By(cfg().host_key.identity())
    );
    // Someone else's key: dropped with a notice.
    let forged = chat_as(&key_of(pid(7)), a, "i am alice");
    let fx = r.handle(RoomInput::Guest { peer: a, msg: forged }, 10);
    assert!(chats(&fx).is_empty());
    assert!(notices(&fx, Target::Peer(a))[0].contains("signature"));
    // A replay (same counter): dropped.
    let msg = chat(a, "once");
    assert_eq!(chats(&r.handle(RoomInput::Guest { peer: a, msg: msg.clone() }, 10)).len(), 1);
    let fx = r.handle(RoomInput::Guest { peer: a, msg }, 10);
    assert!(chats(&fx).is_empty());
    assert!(notices(&fx, Target::Peer(a))[0].contains("out of order"));
    // Signed but not cleaned: refused, not rewritten.
    let raw = "a\u{202E}b";
    let sig = MsgSig::sign(&key_of(a), &HOST, &a, 1 << 40, raw);
    let msg = GuestMsg::Chat { client_ref: 1 << 40, text: raw.into(), sig };
    let fx = r.handle(RoomInput::Guest { peer: a, msg }, 10);
    assert!(chats(&fx).is_empty());
    assert!(notices(&fx, Target::Peer(a))[0].contains("cleaned"));
}

#[test]
fn rules_follow_the_identity_across_instances() {
    let mut c = cfg();
    c.code = None;
    c.approve = true;
    let bot = SigningKey::from_bytes(&[0x42; 32]);
    c.allow = [bot.identity()].into_iter().collect();
    c.known = [(bot.identity(), KnownPeer { label: "ci".into(), kind: Some(Kind::Bot) })].into_iter().collect();
    let mut r = Room::new(c);
    // Two instances of one allowed identity: both in, under its label, as a
    // bot (the host's say, though it claims to be a person).
    for p in [pid(1), pid(2)] {
        r.handle(RoomInput::Connected { peer: p }, 0);
        let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_as(&bot, Kind::Person, p, "x", None) }, 0);
        assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    }
    let m = r.members();
    assert_eq!(m.len(), 3);
    assert!(m[1..].iter().all(|m| m.name == "ci" && m.kind == Kind::Bot && m.identity == bot.identity()));
    // Kicking one instance bans the identity: both go, and a third can't come.
    let fx = host(&mut r, &format!("/kick {}", hex::encode(pid(2).0)));
    assert!(fx.contains(&Effect::Disconnect(pid(1))) && fx.contains(&Effect::Disconnect(pid(2))));
    assert_eq!(r.members().len(), 1);
    r.handle(RoomInput::Connected { peer: pid(3) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(3), msg: hello_as(&bot, Kind::Bot, pid(3), "x", None) }, 20);
    assert!(denied_reason(&fx).unwrap().contains("kicked"));
}

#[test]
fn admitting_an_identity_admits_its_other_instances() {
    let mut c = cfg();
    c.code = None;
    c.approve = true;
    let mut r = Room::new(c);
    let k = SigningKey::from_bytes(&[0x33; 32]);
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_as(&k, Kind::Person, pid(1), "dana", None) }, 0);
    let code = fx
        .iter()
        .find_map(|e| match e {
            Effect::SendTo(_, HostMsg::Pending { code, .. }) => Some(code.clone()),
            _ => None,
        })
        .unwrap();
    host(&mut r, &format!("/admit {code}"));
    r.handle(RoomInput::Connected { peer: pid(2) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(2), msg: hello_as(&k, Kind::Person, pid(2), "dana", None) }, 1);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
}

// ---- transcript rows (CoClaude) -------------------------------------------

fn coclaude() -> Room {
    let mut c = cfg();
    c.kind = RoomKind::CoClaude;
    Room::new(c)
}

fn key(n: u32) -> [u8; 16] {
    let mut id = [0u8; 16];
    id[..4].copy_from_slice(&n.to_be_bytes());
    id
}

fn draft(n: u32, kind: RowKind, text: &str) -> NewRow {
    NewRow { ts_ms: 5, draft: RowDraft { id: key(n), idx: 0, kind, text: text.into(), truncated: false, to: None } }
}

fn reply(n: u32, text: &str) -> NewRow {
    draft(n, RowKind::Reply, text)
}

/// A batch of one, through the `RoomInput` path.
fn push(r: &mut Room, d: NewRow) -> Vec<Effect> {
    r.handle(RoomInput::HostRows(vec![d]), 10)
}

/// A batch through `host_rows`, which must not refuse it as a whole.
fn batch(r: &mut Room, ds: Vec<NewRow>) -> (RowsOutcome, Vec<Effect>) {
    let (res, fx) = r.host_rows(ds, 10);
    (res.expect("batch refused"), fx)
}

/// Rows in every `Broadcast(Rows)`, in order.
fn rows_of(fx: &[Effect]) -> Vec<Row> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Broadcast(HostMsg::Rows(r)) => Some(r.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// `RowHistory` chunks sent to `p`, in order.
fn history(fx: &[Effect], p: EndpointId) -> Vec<(Vec<Row>, bool)> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(q), HostMsg::RowHistory { rows, done }) if *q == p => {
                Some((rows.clone(), *done))
            }
            _ => None,
        })
        .collect()
}

const BUSY: Activity = Activity { status: SessionStatus::Busy, doing: None };

/// `BUSY` with a tool running.
fn editing(path: &str) -> Activity {
    Activity { status: SessionStatus::Busy, doing: Some(Doing { verb: Verb::Edit, path: path.into() }) }
}

/// The host's activity as everyone gets it.
fn host_is(activity: Activity) -> HostMsg {
    HostMsg::Activity { from: HOST, activity }
}

#[test]
fn row_seq_starts_at_one_and_duplicates_are_dropped() {
    let mut r = coclaude();
    assert_eq!((r.row_seq(), r.last_row()), (0, None));
    for n in 1..=3 {
        let fx = push(&mut r, reply(n, "hi"));
        assert_eq!(fx.len(), 1, "{fx:?}");
        assert_eq!(rows_of(&fx)[0].seq, n as u64);
    }
    // Same (id, idx), whatever the text: no effect at all.
    assert!(push(&mut r, reply(2, "changed")).is_empty());
    assert_eq!(r.row_seq(), 3);
    assert_eq!(r.row_log().len(), 3);
    // Same id, another block: a new row.
    let mut d = reply(2, "second block");
    d.draft.idx = 1;
    assert_eq!(rows_of(&push(&mut r, d))[0].seq, 4);
    assert_eq!(r.last_row(), Some((key(2), 1)));
    let seqs: Vec<u64> = r.row_log().map(|r| r.seq).collect();
    assert_eq!(seqs, [1, 2, 3, 4]);
}

#[test]
fn row_log_is_capped_by_count() {
    let mut r = coclaude();
    let n = ROW_LOG_CAP as u32 + 5;
    for i in 1..=n {
        push(&mut r, reply(i, "x"));
    }
    assert_eq!(r.row_log().len(), ROW_LOG_CAP);
    assert_eq!(r.row_log().next().unwrap().seq, 6);
    // Survive eviction.
    assert_eq!(r.row_seq(), n as u64);
    assert_eq!(r.last_row(), Some((key(n), 0)));
    // Dedupe is among held rows only: an evicted key comes back as new.
    assert!(push(&mut r, reply(n, "x")).is_empty());
    assert_eq!(rows_of(&push(&mut r, reply(1, "x")))[0].seq, n as u64 + 1);
}

#[test]
fn row_log_is_capped_by_bytes() {
    let mut r = coclaude();
    let big = "y".repeat(coroh_proto::ROW_TEXT_MAX);
    let fit = ROW_LOG_BYTES / coroh_proto::ROW_TEXT_MAX;
    for i in 1..=(fit as u32 + 6) {
        assert_eq!(rows_of(&push(&mut r, reply(i, &big))).len(), 1);
    }
    assert_eq!(r.row_log().len(), fit);
    assert!(r.row_log().map(|r| r.text.len()).sum::<usize>() <= ROW_LOG_BYTES);
    assert_eq!(r.row_log().next().unwrap().seq, 7);
    assert_eq!(r.row_seq(), fit as u64 + 6);
    assert_eq!(r.last_row(), Some((key(fit as u32 + 6), 0)));
}

#[test]
fn coclaude_join_sends_activity_then_backlog_in_order() {
    let mut r = coclaude();
    for i in 1..=600 {
        push(&mut r, reply(i, "line"));
    }
    r.handle(RoomInput::HostSession(BUSY), 10);
    let a = pid(1);
    let fx = join(&mut r, a, "alice");
    assert_eq!(fx.len(), 7, "{fx:?}");
    assert!(matches!(&fx[0], Effect::SendTo(Target::Peer(p), HostMsg::Welcome { .. }) if *p == a));
    assert!(matches!(&fx[1], Effect::SendTo(Target::Peer(p), HostMsg::ChatHistory(_)) if *p == a));
    assert!(matches!(&fx[2], Effect::Broadcast(HostMsg::Presence(_))));
    assert!(matches!(&fx[3], Effect::SendTo(Target::Peer(p), HostMsg::RoomState { .. }) if *p == a));
    assert_eq!(fx[4], Effect::SendTo(Target::Peer(a), host_is(BUSY)));
    let h = history(&fx, a);
    assert!(matches!(&fx[5], Effect::SendTo(_, HostMsg::RowHistory { .. })));
    assert_eq!(h.len(), 1);
    assert!(h[0].1, "last chunk is done");
    let seqs: Vec<u64> = h[0].0.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (101..=600).collect::<Vec<u64>>(), "the last ROW_BACKLOG rows, ascending");
    assert!(matches!(&fx[6], Effect::Broadcast(HostMsg::Chat(_))));
}

#[test]
fn backlog_chunks_are_byte_bounded() {
    let mut r = coclaude();
    let big = "z".repeat(coroh_proto::ROW_TEXT_MAX);
    for i in 1..=20 {
        push(&mut r, reply(i, &big));
    }
    // A small row last, so the newest chunk is uneven.
    push(&mut r, reply(21, "tail"));
    let a = pid(1);
    let h = history(&join(&mut r, a, "alice"), a);
    let all: Vec<&Row> = h.iter().flat_map(|(rows, _)| rows).collect();
    let bytes: usize = all.iter().map(|r| r.text.len()).sum();
    assert!(bytes <= ROW_BACKLOG_BYTES, "{bytes}");
    // The newest rows win: 21 and the 15 big ones before it.
    let seqs: Vec<u64> = all.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (6..=21).collect::<Vec<u64>>());
    for (i, (rows, done)) in h.iter().enumerate() {
        let b: usize = rows.iter().map(|r| r.text.len()).sum();
        assert!(b <= coroh_proto::ROW_HISTORY_CHUNK_BYTES, "chunk {i}: {b}");
        assert!(!rows.is_empty());
        assert_eq!(*done, i == h.len() - 1);
    }
    assert!(h.len() > 1);
    // A chunk closes only when the next row would not fit.
    for w in h.windows(2) {
        let b: usize = w[0].0.iter().map(|r| r.text.len()).sum();
        assert!(b + w[1].0[0].text.len() > coroh_proto::ROW_HISTORY_CHUNK_BYTES);
    }
}

#[test]
fn empty_row_log_sends_one_empty_done_chunk() {
    let mut r = coclaude();
    let a = pid(1);
    let fx = join(&mut r, a, "alice");
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Activity { .. }))), "nobody is busy: {fx:?}");
    assert_eq!(history(&fx, a), vec![(vec![], true)]);
}

#[test]
fn chat_rooms_refuse_rows_and_session() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    // Rows: the whole batch is refused, with no effect at all.
    assert_eq!(r.host_rows(vec![reply(1, "x")], 10), (Err(RowsError::NotCoClaude), vec![]));
    assert!(r.handle(RoomInput::HostRows(vec![reply(1, "x")]), 10).is_empty());
    // Activity: a host Notice.
    let fx = r.handle(RoomInput::HostSession(BUSY), 10);
    assert_eq!(fx.len(), 1, "{fx:?}");
    assert!(notices(&fx, Target::Host)[0].contains("doesn't share a Claude session"));
    assert_eq!(r.row_seq(), 0);
    assert_eq!(r.session(HOST), Activity::default());
    // And a Chat room's joiner gets no Activity or RowHistory.
    let fx = join(&mut r, pid(2), "bob");
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Activity { .. } | HostMsg::RowHistory { .. }))));
}

#[test]
fn oversize_and_unclean_rows_are_refused() {
    let mut r = coclaude();
    let bad = [
        reply(1, &"x".repeat(coroh_proto::ROW_TEXT_MAX + 1)),
        reply(2, "\u{1b}[2Jgone"),
        reply(3, "tab\there"),
        draft(4, RowKind::Note, &"x".repeat(coroh_proto::NOTE_MAX_CHARS + 1)),
        draft(5, RowKind::Note, ""),
        draft(6, RowKind::Prompt, "\u{202E}reversed"),
    ];
    use coroh_proto::RowError::*;
    let want = [TooLong, NotClean, NotClean, TooLong, Empty, NotClean];
    for (d, want) in bad.into_iter().zip(want) {
        let (out, fx) = batch(&mut r, vec![d.clone()]);
        assert!(fx.is_empty(), "{d:?}: no effect, no Notice: {fx:?}");
        assert_eq!(out.refused, vec![(0, want)], "{d:?}");
        assert_eq!((out.accepted, out.duplicates), (0, 0));
        // Through RoomInput too: nothing at all.
        assert!(push(&mut r, d).is_empty());
    }
    assert_eq!((r.row_seq(), r.last_row(), r.row_log().len()), (0, None, 0));
    // A refused row doesn't hold its key.
    assert_eq!(rows_of(&push(&mut r, reply(2, "clean now"))).len(), 1);
}

#[test]
fn session_changes_are_broadcast_once() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let fx = r.handle(RoomInput::HostSession(BUSY), 20);
    assert_eq!(fx, vec![Effect::Broadcast(host_is(BUSY))]);
    // Unchanged: nothing.
    assert!(r.handle(RoomInput::HostSession(BUSY), 21).is_empty());
    // The live line is part of it.
    let now = editing("src/retry.rs");
    let fx = r.handle(RoomInput::HostSession(now.clone()), 22);
    assert_eq!(fx, vec![Effect::Broadcast(host_is(now.clone()))]);
    assert_eq!(r.sessions(), [(HOST, now.clone()), (pid(1), Activity::default())]);
    // One out of bounds is ignored.
    assert!(r.handle(RoomInput::HostSession(editing("a\nb")), 23).is_empty());
    assert_eq!(r.session(HOST), now);
    // An idle session names no tool.
    let fx = r.handle(RoomInput::HostSession(Activity { status: SessionStatus::Idle, ..now }), 24);
    assert_eq!(fx, vec![Effect::Broadcast(host_is(Activity::default()))]);
}

/// A `Rows` frame from guest `p` at `now`.
fn guest_rows(r: &mut Room, p: EndpointId, rows: Vec<NewRow>, now: TimestampMs) -> Vec<Effect> {
    let drafts = rows.into_iter().map(|n| n.draft).collect();
    r.handle(RoomInput::Guest { peer: p, msg: GuestMsg::Rows(drafts) }, now)
}

/// The one `RowsAck` in `fx`: to `p`, and last.
fn acked(fx: &[Effect], p: EndpointId) -> (u16, u16) {
    let (last, rest) = fx.split_last().unwrap();
    assert!(!rest.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::RowsAck { .. }) | Effect::Broadcast(HostMsg::RowsAck { .. }))));
    match last {
        Effect::SendTo(Target::Peer(q), HostMsg::RowsAck { taken, duplicates }) if *q == p => (*taken, *duplicates),
        e => panic!("want {p:?}'s ack last, got {e:?}"),
    }
}

/// All that a frame dropped whole, with no notice, causes.
fn none_taken(p: EndpointId) -> Vec<Effect> {
    vec![Effect::SendTo(Target::Peer(p), HostMsg::RowsAck { taken: 0, duplicates: 0 })]
}

fn guest_does(r: &mut Room, p: EndpointId, a: Activity, now: TimestampMs) -> Vec<Effect> {
    r.handle(RoomInput::Guest { peer: p, msg: GuestMsg::Activity(a) }, now)
}

#[test]
fn a_guests_rows_reach_everyone_under_its_name_and_the_rooms_clock() {
    let mut r = coclaude();
    push(&mut r, reply(1, "host's"));
    join(&mut r, pid(1), "alice");
    let fx = guest_rows(&mut r, pid(1), vec![draft(1, RowKind::Prompt, "do it"), draft(2, RowKind::Note, "on it")], 777);
    assert_eq!((fx.len(), acked(&fx, pid(1))), (2, (2, 0)), "one frame, then the ack: {fx:?}");
    let rows = rows_of(&fx);
    let got: Vec<_> = rows.iter().map(|r| (r.seq, r.ts_ms, r.from, r.from_name.as_str(), r.text.as_str())).collect();
    assert_eq!(got, [(2, 777, pid(1), "alice", "do it"), (3, 777, pid(1), "alice", "on it")]);
    assert_eq!(coroh_proto::check_rows(&rows), Ok(()));
    assert_eq!(r.last_row(), Some((key(1), 0)), "the host's own");
    assert_eq!(r.last_row.get(&id(pid(1))), Some(&(key(1), 0)));
    // The same ids again: nothing new, no frame.
    let fx = guest_rows(&mut r, pid(1), vec![draft(1, RowKind::Prompt, "again")], 778);
    assert_eq!((fx.len(), acked(&fx, pid(1))), (1, (0, 1)));
    // Someone who joins later gets them in the backlog.
    let h = history(&join(&mut r, pid(2), "bob"), pid(2));
    assert_eq!(h[0].0.iter().map(|r| r.from).collect::<Vec<_>>(), [HOST, pid(1), pid(1)]);
}

#[test]
fn a_bad_draft_drops_the_whole_frame() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    for bad in [reply(2, "tab\there"), draft(2, RowKind::Note, ""), reply(2, &"x".repeat(coroh_proto::ROW_TEXT_MAX + 1))] {
        assert_eq!(guest_rows(&mut r, pid(1), vec![reply(1, "fine"), bad], 10), none_taken(pid(1)));
    }
    assert_eq!(guest_rows(&mut r, pid(1), vec![], 10), none_taken(pid(1)));
    assert_eq!(r.row_seq(), 0);
    assert_eq!(r.members().len(), 2, "and the guest stays");
}

#[test]
fn a_guests_rows_are_limited_by_count_and_by_bytes() {
    let batch_max = coroh_proto::ROW_BATCH_MAX as u32;
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    let rows = |from: u32, n: u32| (from..from + n).map(|i| reply(i, "x")).collect::<Vec<_>>();
    let mut n = 0;
    while u64::from(n) < GUEST_ROW_BURST {
        assert_eq!(rows_of(&guest_rows(&mut r, pid(1), rows(n, batch_max), 1000)).len(), batch_max as usize);
        n += batch_max;
    }
    let told = |fx: &[Effect]| notices(fx, Target::Peer(pid(1)));
    // Over it: dropped whole, told once per interval.
    let fx = guest_rows(&mut r, pid(1), rows(n, 2), 1000);
    assert_eq!((fx.len(), told(&fx), acked(&fx, pid(1))), (2, vec![ROWS_TOO_FAST.to_string()], (0, 0)));
    assert_eq!(guest_rows(&mut r, pid(1), rows(n, 2), 1000), none_taken(pid(1)));
    // Two rows' worth comes back after 125 ms: two fit, three don't.
    assert_eq!(guest_rows(&mut r, pid(1), rows(n, 3), 1125), none_taken(pid(1)));
    assert_eq!(rows_of(&guest_rows(&mut r, pid(1), rows(n, 2), 1125)).len(), 2);
    assert_eq!(told(&guest_rows(&mut r, pid(1), rows(900, 64), 4000)), Vec::<String>::new());
    // Bytes, on the other guest's own buckets.
    let big = "y".repeat(coroh_proto::ROW_TEXT_MAX);
    let fit = GUEST_ROW_BYTES_BURST as u32 / coroh_proto::ROW_TEXT_MAX as u32;
    let bigs = |from: u32, n: u32| (from..from + n).map(|i| reply(i, &big)).collect::<Vec<_>>();
    let fx = guest_rows(&mut r, pid(2), bigs(1, fit + 1), 5000);
    assert_eq!(notices(&fx, Target::Peer(pid(2))), [ROWS_TOO_FAST]);
    assert!(rows_of(&fx).is_empty());
    assert_eq!(rows_of(&guest_rows(&mut r, pid(2), bigs(1, fit), 5000)).len(), fit as usize, "a dropped frame costs nothing");
    let fx = guest_rows(&mut r, pid(2), rows(50, 1), 5000);
    assert_eq!(fx, none_taken(pid(2)), "no byte left, and told already");
    // 128 KiB at 16 KiB/s; rejoining does not refill.
    r.handle(RoomInput::Disconnected { peer: pid(2) }, 5000);
    join(&mut r, pid(2), "bob");
    assert!(rows_of(&guest_rows(&mut r, pid(2), bigs(20, 1), 12_999)).is_empty());
    assert_eq!(rows_of(&guest_rows(&mut r, pid(2), bigs(20, 1), 13_000)).len(), 1);
}

#[test]
fn a_guests_note_over_its_rate_is_refused_alone() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let mut rows: Vec<NewRow> = (1..=NOTE_BURST as u32 + 1).map(|n| draft(n, RowKind::Note, "working")).collect();
    rows.push(reply(50, "the rest goes on"));
    let fx = guest_rows(&mut r, pid(1), rows, 10);
    let kinds: Vec<_> = rows_of(&fx).iter().map(|r| r.kind).collect();
    assert_eq!((kinds.len(), *kinds.last().unwrap()), (NOTE_BURST as usize + 1, RowKind::Reply));
    assert_eq!((fx.len(), acked(&fx, pid(1))), (2, (NOTE_BURST as u16 + 1, 0)), "no notice: {fx:?}");
    // One row of each fate in one frame.
    let mixed = vec![reply(50, "held"), draft(60, RowKind::Note, "over the rate"), reply(61, "new"), reply(61, "twice")];
    let fx = guest_rows(&mut r, pid(1), mixed, 11);
    assert_eq!((rows_of(&fx).len(), acked(&fx, pid(1))), (1, (1, 2)), "{fx:?}");
}

/// Guests only: the host's own turn ends keep their text, however quick.
#[test]
fn an_ends_text_goes_when_over_its_rate() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let ends = |from: u32, n: u32| (from..from + n).map(|n| draft(n, RowKind::End, "look here")).collect::<Vec<_>>();
    let shown = |fx: &[Effect]| rows_of(fx).iter().filter(|r| !r.text.is_empty()).count();
    let mut said = 0;
    for f in 0..4 {
        let fx = guest_rows(&mut r, pid(1), ends(100 * f, 50), 10);
        assert_eq!(rows_of(&fx).len(), 50, "each turn still ends");
        said += shown(&fx);
    }
    assert_eq!(said, END_TEXT_BURST as usize);
    let later = 10 + END_TEXT_REFILL_MS;
    // An empty one costs nothing, and neither author nor notes share it.
    let mut rows = ends(500, 2);
    rows.insert(0, draft(499, RowKind::End, ""));
    rows.push(draft(600, RowKind::Note, "a note"));
    assert_eq!(shown(&guest_rows(&mut r, pid(1), rows, later)), 2);
    // The eleventh of a burst, a guest's and the host's.
    join(&mut r, pid(2), "bob");
    let burst = END_TEXT_BURST as u32 + 1;
    let fx = guest_rows(&mut r, pid(2), ends(1, burst), later);
    assert_eq!((shown(&fx), rows_of(&fx).last().unwrap().text.as_str()), (burst as usize - 1, ""));
    let (_, fx) = batch(&mut r, ends(1, burst));
    assert_eq!(shown(&fx), burst as usize, "all of the host's own");
}

#[test]
fn a_guests_activity_is_relayed_checked_and_limited() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let is = |activity| vec![Effect::Broadcast(HostMsg::Activity { from: pid(1), activity })];
    assert_eq!(guest_does(&mut r, pid(1), editing("src/a.rs"), 10), is(editing("src/a.rs")));
    assert!(guest_does(&mut r, pid(1), editing("src/a.rs"), 10).is_empty(), "unchanged");
    assert!(guest_does(&mut r, pid(1), editing("a\nb"), 10).is_empty(), "a path that isn't clean");
    assert_eq!(r.session(pid(1)), editing("src/a.rs"));
    assert_eq!(r.session(HOST), Activity::default());
    // A joiner is told of the busy guest.
    let fx = join(&mut r, pid(2), "bob");
    assert!(fx.contains(&Effect::SendTo(
        Target::Peer(pid(2)),
        HostMsg::Activity { from: pid(1), activity: editing("src/a.rs") }
    )));
    // Idle names no tool.
    let idle = Activity { status: SessionStatus::Idle, ..editing("x") };
    assert_eq!(guest_does(&mut r, pid(1), idle, 10), is(Activity::default()));
    for i in 4..ACTIVITY_BURST {
        assert_eq!(guest_does(&mut r, pid(1), editing(&format!("{i}")), 10).len(), 1);
    }
    assert!(guest_does(&mut r, pid(1), editing("over"), 10).is_empty(), "dropped, with no answer");
    assert_eq!(guest_does(&mut r, pid(1), editing("later"), 260), is(editing("later")));
    // Gone with the guest.
    r.handle(RoomInput::Disconnected { peer: pid(1) }, 300);
    assert_eq!(r.session(pid(1)), Activity::default());
}

#[test]
fn a_chat_room_takes_no_rows_or_activity_from_guests() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    for fx in [guest_rows(&mut r, pid(1), vec![reply(1, "x")], 10), guest_does(&mut r, pid(1), BUSY, 10)] {
        assert_eq!((fx.len(), notices(&fx, Target::Peer(pid(1)))), (1, vec![NOT_COCLAUDE.to_string()]));
    }
    assert_eq!((r.row_seq(), r.session(pid(1))), (0, Activity::default()));
}

fn topic(t: &str) -> Vec<Watch> {
    vec![Watch::Topic(t.into())]
}

fn guest_watches(r: &mut Room, p: EndpointId, list: Vec<Watch>, now: TimestampMs) -> Vec<Effect> {
    r.handle(RoomInput::Guest { peer: p, msg: GuestMsg::Watch(list) }, now)
}

#[test]
fn a_watch_list_is_kept_relayed_and_sent_to_a_joiner() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let mine = vec![Watch::Path { glob: "src/**".into(), commits: false, edits: true }, Watch::Ports];
    let is = |from, watches: &[Watch]| vec![Effect::Broadcast(HostMsg::Watches { from, watches: watches.to_vec() })];
    assert_eq!(guest_watches(&mut r, pid(1), mine.clone(), 10), is(pid(1), &mine));
    assert!(guest_watches(&mut r, pid(1), mine.clone(), 10).is_empty(), "the same list again");
    assert_eq!(r.handle(RoomInput::HostWatches(topic("retries")), 10), is(HOST, &topic("retries")));
    // Busy too, to see the order.
    guest_does(&mut r, pid(1), BUSY, 10);
    let fx = join(&mut r, pid(2), "bob");
    let to_bob: Vec<&HostMsg> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(p), m) if *p == pid(2) => Some(m),
            _ => None,
        })
        .collect();
    let at = to_bob.iter().position(|m| matches!(m, HostMsg::Activity { .. })).unwrap();
    assert_eq!(*to_bob[at + 1], HostMsg::Watches { from: HOST, watches: topic("retries") });
    assert_eq!(*to_bob[at + 2], HostMsg::Watches { from: pid(1), watches: mine });
    assert!(matches!(to_bob[at + 3], HostMsg::RowHistory { .. }), "bob's own empty list is not sent: {to_bob:?}");
    // An emptied list is said once, and is then no list.
    assert_eq!(guest_watches(&mut r, pid(1), vec![], 11), is(pid(1), &[]));
    assert_eq!(r.watches(), [(HOST, topic("retries"))]);
    // A leaver's list goes with it.
    guest_watches(&mut r, pid(1), topic("x"), 12);
    let fx = r.handle(RoomInput::Disconnected { peer: pid(1) }, 13);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Broadcast(HostMsg::Watches { .. }))));
    assert_eq!(r.watches(), [(HOST, topic("retries"))]);
    assert_eq!(r.watches.len(), 1);
}

#[test]
fn a_bad_watch_list_or_a_chat_room_changes_nothing() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    guest_watches(&mut r, pid(1), topic("kept"), 10);
    let bad = [
        vec![Watch::Ports; 2],
        topic("a\nb"),
        vec![Watch::Ports, Watch::Path { glob: "../x".into(), commits: true, edits: true }],
        (0..=coroh_proto::WATCH_MAX).map(|i| Watch::Topic(format!("t{i}"))).collect(),
    ];
    for list in bad {
        assert!(guest_watches(&mut r, pid(1), list.clone(), 10).is_empty(), "{list:?}");
        assert!(r.handle(RoomInput::HostWatches(list.clone()), 10).is_empty(), "{list:?}");
    }
    assert_eq!(r.watches(), [(pid(1), topic("kept"))]);

    let mut chat = room();
    join(&mut chat, pid(1), "alice");
    assert!(guest_watches(&mut chat, pid(1), topic("x"), 10).is_empty());
    assert!(chat.handle(RoomInput::HostWatches(topic("x")), 10).is_empty());
    assert!(chat.watches().is_empty());
}

fn commits_to(to: EndpointId, paths: &[&str]) -> GuestMsg {
    GuestMsg::Commits { to, count: 2, paths: paths.iter().map(|p| p.to_string()).collect(), more: false }
}

#[test]
fn commits_go_only_to_the_member_whose_watches_match_every_path() {
    let mut r = coclaude();
    for (n, name) in [(1, "alice"), (2, "bob"), (3, "cy")] {
        join(&mut r, pid(n), name);
    }
    let on = |glob: &str, commits| Watch::Path { glob: glob.into(), commits, edits: !commits };
    let list = vec![on("src/**", true), on("docs/*.md", true), on("web/**", false), Watch::Topic("lib".into())];
    guest_watches(&mut r, pid(2), list.clone(), 10);
    r.handle(RoomInput::HostWatches(list), 10);
    let tell = |r: &mut Room, from, msg, now| r.handle(RoomInput::Guest { peer: from, msg }, now);
    let is = |from| {
        HostMsg::Commits { from, count: 2, paths: vec!["src/a.rs".into(), "docs/b.md".into()], more: false }
    };
    let both = ["src/a.rs", "docs/b.md"];
    let to = |to, from| vec![Effect::SendTo(to, is(from))];
    assert_eq!(tell(&mut r, pid(1), commits_to(pid(2), &both), 10), to(Target::Peer(pid(2)), pid(1)));
    assert_eq!(tell(&mut r, pid(1), commits_to(HOST, &both), 10), to(Target::Host, pid(1)));
    let paths = both.map(String::from).to_vec();
    let own = RoomInput::HostCommits { to: pid(2), count: 2, paths: paths.clone(), more: false };
    assert_eq!(r.handle(own, 10), to(Target::Peer(pid(2)), HOST));

    let bad = [
        commits_to(pid(2), &["src/a.rs", "secret/plan.md"]),
        commits_to(pid(2), &["web/x.ts"]),
        commits_to(pid(2), &["src/a\nb"]),
        commits_to(pid(2), &[]),
        commits_to(pid(2), &["src/a"; coroh_proto::UPDATE_PATHS_MAX + 1]),
        GuestMsg::Commits { to: pid(2), count: 0, paths: paths.clone(), more: false },
        GuestMsg::Commits { to: pid(2), count: 1001, paths: paths.clone(), more: false },
        commits_to(pid(3), &both),
        commits_to(pid(9), &both),
    ];
    for (i, msg) in bad.into_iter().enumerate() {
        // Far apart, so that the rate is not what stops them.
        let now = 1_000_000 * (i as u64 + 1);
        assert!(tell(&mut r, pid(1), msg.clone(), now).is_empty(), "{msg:?}");
    }
    assert!(tell(&mut r, pid(2), commits_to(pid(2), &both), 1).is_empty(), "to oneself");
    let fx = tell(&mut r, pid(9), commits_to(pid(2), &both), 1);
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Commits { .. }))), "not a member: {fx:?}");
    let own = RoomInput::HostCommits { to: HOST, count: 2, paths, more: false };
    assert!(r.handle(own, 1).is_empty(), "the host to itself");
}

#[test]
fn what_a_guest_tells_is_limited_and_the_hosts_own_is_not() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    let all = vec![Watch::Path { glob: "**".into(), commits: true, edits: false }];
    guest_watches(&mut r, pid(2), all, 10);
    guest_does(&mut r, pid(2), editing("src/a.rs"), 10);
    let tell = |r: &mut Room, now| r.handle(RoomInput::Guest { peer: pid(1), msg: commits_to(pid(2), &["a"]) }, now).len();
    let overlap = || RoomInput::Guest { peer: pid(1), msg: GuestMsg::Overlap { with: pid(2), path: "src/a.rs".into() } };
    for i in 0..TELL_BURST {
        assert_eq!(tell(&mut r, 10), 1, "{i}");
    }
    assert_eq!(tell(&mut r, 10), 0, "the seventh");
    assert!(r.handle(overlap(), 10).is_empty(), "one allowance for both kinds");
    // One that was stopped by the rate is not remembered as said.
    assert_eq!(r.handle(overlap(), 10 + TELL_REFILL_MS).len(), 1);
    for i in 0..TELL_BURST * 2 {
        let own = RoomInput::HostCommits { to: pid(2), count: 1, paths: vec!["a".into()], more: false };
        assert_eq!(r.handle(own, 10).len(), 1, "the host's: {i}");
    }
}

#[test]
fn an_overlap_is_said_once_and_only_of_the_path_being_edited() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    let does = |verb| Activity { doing: Some(Doing { verb, path: "src/a.rs".into() }), ..BUSY };
    let said = |r: &mut Room, from, with, path: &str, now| {
        r.handle(RoomInput::Guest { peer: from, msg: GuestMsg::Overlap { with, path: path.into() } }, now)
    };
    let is = |editor, other| {
        vec![Effect::Broadcast(HostMsg::Overlap { editor, other, path: "src/a.rs".into() })]
    };
    guest_does(&mut r, pid(2), does(Verb::Read), 10);
    assert!(said(&mut r, pid(1), pid(2), "src/a.rs", 10).is_empty(), "only read");
    guest_does(&mut r, pid(2), does(Verb::Edit), 10);
    assert!(said(&mut r, pid(1), pid(2), "src/b.rs", 10).is_empty(), "another path");
    assert!(said(&mut r, pid(1), pid(1), "src/a.rs", 10).is_empty(), "with itself");
    let fx = said(&mut r, pid(9), pid(2), "src/a.rs", 10);
    assert!(!fx.iter().any(|e| matches!(e, Effect::Broadcast(HostMsg::Overlap { .. }))), "not a member: {fx:?}");
    assert!(said(&mut r, pid(1), pid(9), "src/a.rs", 10).is_empty(), "with no member");
    assert_eq!(said(&mut r, pid(1), pid(2), "src/a.rs", 10), is(pid(2), pid(1)));
    assert!(said(&mut r, pid(1), pid(2), "src/a.rs", 9 + OVERLAP_QUIET_MS).is_empty(), "said already");
    // The host's own is another pair; so is the other way round.
    let own = |with| RoomInput::HostOverlap { with, path: "src/a.rs".into() };
    assert_eq!(r.handle(own(pid(2)), 20), is(pid(2), HOST));
    assert!(r.handle(own(pid(2)), 20).is_empty());
    r.handle(RoomInput::HostSession(does(Verb::Write)), 20);
    assert_eq!(said(&mut r, pid(2), HOST, "src/a.rs", 20), is(HOST, pid(2)));
    assert_eq!(said(&mut r, pid(1), pid(2), "src/a.rs", 10 + OVERLAP_QUIET_MS), is(pid(2), pid(1)), "later");

    let mut chat = room();
    join(&mut chat, pid(1), "alice");
    assert!(chat.handle(own(pid(1)), 10).is_empty());
}

#[test]
fn an_overlap_found_a_little_late_is_still_said() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    guest_does(&mut r, pid(2), editing("src/a.rs"), 1_000);
    // It was at it for long, then went on to another file, then stopped.
    guest_does(&mut r, pid(2), editing("src/b.rs"), 100_000);
    guest_does(&mut r, pid(2), BUSY, 101_000);
    let own = |path: &str| RoomInput::HostOverlap { with: pid(2), path: path.into() };
    let said = |path: &str| {
        vec![Effect::Broadcast(HostMsg::Overlap { editor: pid(2), other: HOST, path: path.into() })]
    };
    assert!(r.handle(own("src/c.rs"), 110_000).is_empty(), "never edited");
    assert_eq!(r.handle(own("src/a.rs"), 110_000), said("src/a.rs"));
    assert!(r.handle(own("src/b.rs"), 101_000 + 30_000).is_empty(), "too late");
    // Who left has edited nothing.
    guest_does(&mut r, pid(2), editing("src/d.rs"), 140_000);
    r.handle(RoomInput::Disconnected { peer: pid(2) }, 140_000);
    join(&mut r, pid(2), "bob");
    assert!(r.handle(own("src/d.rs"), 140_001).is_empty());
}

#[test]
fn the_hosts_overlaps_are_limited_for_each_editor() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    let mut ask = |p, i: u64, now| {
        let path = format!("f{i}");
        guest_does(&mut r, p, editing(&path), now);
        r.handle(RoomInput::HostOverlap { with: p, path }, now).len()
    };
    // Slowly enough for the live line's own rate.
    let told = (0..TELL_BURST + 4).map(|i| ask(pid(1), i, 1_000 + i * 500)).sum::<usize>() as u64;
    assert_eq!(told, TELL_BURST);
    assert_eq!(ask(pid(2), 0, 6_000), 1, "another's own");
    assert_eq!(ask(pid(1), 50, 6_000 + TELL_REFILL_MS), 1);
}

#[test]
fn watch_list_changes_are_limited_for_guests_only() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    for i in 0..WATCH_SET_BURST {
        assert_eq!(guest_watches(&mut r, pid(1), topic(&format!("t{i}")), 10).len(), 1, "{i}");
    }
    assert!(guest_watches(&mut r, pid(1), topic("over"), 10).is_empty(), "the thirteenth");
    assert_eq!(r.watches(), [(pid(1), topic("t11"))]);
    assert_eq!(guest_watches(&mut r, pid(1), topic("later"), 10 + WATCH_SET_REFILL_MS).len(), 1);
    for i in 0..WATCH_SET_BURST * 2 {
        assert_eq!(r.handle(RoomInput::HostWatches(topic(&format!("t{i}"))), 10).len(), 1, "the host's: {i}");
    }
}

#[test]
fn a_note_is_addressed_to_another_member_only() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    join(&mut r, pid(2), "bob");
    let note = |n: u32, to: EndpointId| {
        let mut d = draft(n, RowKind::Note, "for you");
        d.draft.to = Some(to);
        d
    };
    let got = |fx: Vec<Effect>| rows_of(&fx)[0].to;
    assert_eq!(got(guest_rows(&mut r, pid(1), vec![note(1, HOST)], 10)), Some(HOST));
    assert_eq!(got(guest_rows(&mut r, pid(1), vec![note(2, pid(2))], 10)), Some(pid(2)));
    assert_eq!(got(guest_rows(&mut r, pid(1), vec![note(3, pid(1))], 10)), None, "to oneself");
    assert_eq!(got(guest_rows(&mut r, pid(1), vec![note(4, pid(9))], 10)), None, "to a stranger");
    assert_eq!(got(push(&mut r, note(5, pid(1)))), Some(pid(1)));
    assert_eq!(got(push(&mut r, note(6, HOST))), None, "the host to itself");
    r.handle(RoomInput::Disconnected { peer: pid(2) }, 11);
    assert_eq!(got(push(&mut r, note(7, pid(2)))), None, "someone who left");
    // On any other kind the row is refused, and a guest's frame with it.
    let mut end = draft(8, RowKind::End, "x");
    end.draft.to = Some(pid(1));
    assert_eq!(batch(&mut r, vec![end.clone()]).0.refused, [(0, coroh_proto::RowError::BadTo)]);
    end.draft.to = Some(HOST);
    assert_eq!(guest_rows(&mut r, pid(1), vec![end], 12), none_taken(pid(1)));
}

#[test]
fn a_waiting_guests_rows_and_activity_are_ignored() {
    let mut c = cfg();
    (c.kind, c.code, c.approve) = (RoomKind::CoClaude, None, true);
    let mut r = Room::new(c);
    ask(&mut r, pid(1), "alice", 0);
    assert!(guest_rows(&mut r, pid(1), vec![reply(1, "x")], 10).is_empty());
    assert!(guest_does(&mut r, pid(1), BUSY, 10).is_empty());
    assert_eq!(r.row_seq(), 0);
}

#[test]
fn host_rows_carry_their_author() {
    let mut r = coclaude();
    let fx = push(&mut r, reply(1, "hi"));
    let rows = rows_of(&fx);
    assert_eq!((rows[0].from, rows[0].from_name.as_str(), rows[0].ts_ms), (HOST, r.members()[0].name.as_str(), 5));
    assert_eq!(rows[0].check(), Ok(()));
}

/// The duplicate key, `last_row` and the note rate go by the author's
/// identity, not by the row's id alone.
#[test]
fn each_author_has_their_own_keys_and_last_row() {
    let mut r = coclaude();
    let add = |r: &mut Room, n: u8, d: NewRow| r.add_row(&(id(pid(n)), pid(n), format!("p{n}")), d, true, 10);
    assert_eq!(add(&mut r, 1, reply(1, "one")).unwrap().unwrap().seq, 1);
    let two = add(&mut r, 2, reply(1, "two")).unwrap().unwrap();
    assert_eq!((two.seq, two.from, two.from_name.as_str()), (2, pid(2), "p2"), "the same id from another author");
    assert_eq!(add(&mut r, 1, reply(1, "again")), Ok(None));
    assert_eq!(add(&mut r, 2, reply(1, "again")), Ok(None));
    add(&mut r, 2, reply(2, "more")).unwrap();
    assert_eq!(r.last_row.get(&id(pid(1))), Some(&(key(1), 0)));
    assert_eq!(r.last_row.get(&id(pid(2))), Some(&(key(2), 0)));
    assert_eq!(r.last_row(), None, "the host's own");
    for n in 10..10 + NOTE_BURST as u32 {
        add(&mut r, 1, draft(n, RowKind::Note, "x")).unwrap();
    }
    assert_eq!(add(&mut r, 1, draft(30, RowKind::Note, "x")), Err(coroh_proto::RowError::Rate));
    assert!(add(&mut r, 2, draft(30, RowKind::Note, "x")).unwrap().is_some());
}

#[test]
fn last_row_ignores_notes_and_turn_ends() {
    let mut r = coclaude();
    let (out, _) = batch(&mut r, vec![draft(1, RowKind::Prompt, "do it")]);
    assert_eq!(out.last_row, Some((key(1), 0)));
    let (out, _) = batch(&mut r, vec![reply(2, "done"), draft(3, RowKind::Note, "did it"), draft(4, RowKind::End, "")]);
    assert_eq!((out.accepted, out.row_seq, out.last_row), (3, 4, Some((key(2), 0))));
}

#[test]
fn notes_are_limited_and_a_refused_one_is_refused_alone() {
    use coroh_proto::RowError::Rate;
    let mut r = coclaude();
    let note = |n: u32| draft(n, RowKind::Note, "working on it");
    let at = |r: &mut Room, rows: Vec<NewRow>, now| r.host_rows(rows, now).0.unwrap();
    let mut rows: Vec<NewRow> = (1..=NOTE_BURST as u32 + 1).map(note).collect();
    rows.push(reply(50, "the rest goes on"));
    // A bad note costs nothing.
    rows.insert(0, draft(60, RowKind::Note, "\u{1b}"));
    let out = at(&mut r, rows, 1_000);
    assert_eq!(out.accepted, NOTE_BURST as usize + 1);
    assert_eq!(out.refused[1..], [(NOTE_BURST as usize + 1, Rate)]);
    // The refused one does not hold its key: sent again later, it is taken.
    let again = NOTE_BURST as u32 + 1;
    assert_eq!(at(&mut r, vec![note(again)], 1_000 + NOTE_REFILL_MS - 1).refused, [(0, Rate)]);
    assert_eq!(at(&mut r, vec![note(again), note(70)], 1_000 + NOTE_REFILL_MS).refused, [(1, Rate)]);
    // Turn ends are not notes.
    assert_eq!(at(&mut r, vec![draft(80, RowKind::End, "lead")], 1_000 + NOTE_REFILL_MS).accepted, 1);
}

#[test]
fn bots_cannot_join_a_shared_claude_session() {
    let bot = SigningKey::from_bytes(&[0x42; 32]);
    let mut r = coclaude();
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_as(&bot, Kind::Bot, pid(1), "ci", Some(CODE)) }, 0);
    assert_eq!(denied(&fx, pid(1)), "bots can't join a shared Claude session");
    // The host's own say wins: a "person" the host marked as a bot is a bot,
    // and a "bot" the host marked as a person is let in.
    let person = SigningKey::from_bytes(&[0x43; 32]);
    let mut c = cfg();
    c.kind = RoomKind::CoClaude;
    c.known = [
        (person.identity(), KnownPeer { label: "p".into(), kind: Some(Kind::Bot) }),
        (bot.identity(), KnownPeer { label: "b".into(), kind: Some(Kind::Person) }),
    ]
    .into_iter()
    .collect();
    let mut r = Room::new(c);
    r.handle(RoomInput::Connected { peer: pid(2) }, 0);
    let fx =
        r.handle(RoomInput::Guest { peer: pid(2), msg: hello_as(&person, Kind::Person, pid(2), "p", Some(CODE)) }, 0);
    assert!(denied(&fx, pid(2)).contains("bots"));
    r.handle(RoomInput::Connected { peer: pid(3) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(3), msg: hello_as(&bot, Kind::Bot, pid(3), "b", Some(CODE)) }, 0);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    // Chat rooms still take bots.
    let mut r = room();
    r.handle(RoomInput::Connected { peer: pid(4) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(4), msg: hello_as(&bot, Kind::Bot, pid(4), "ci", Some(CODE)) }, 0);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
}

#[test]
fn host_actions_match_their_slash_commands() {
    // Lock / unlock, including the "already" notices.
    let (mut a, mut b) = (room(), room());
    for r in [&mut a, &mut b] {
        join(r, pid(1), "alice");
    }
    for (cmd, want) in [("/lock", true), ("/lock", true), ("/unlock", false), ("/unlock", false)] {
        let (res, fx) = b.host_action(HostAction::Lock(want), 10);
        assert_eq!(res, Ok(()));
        assert_eq!(fx, host(&mut a, cmd), "{cmd}");
    }
    // Kick.
    let (res, fx) = b.host_action(HostAction::Kick(pid(1)), 10);
    assert_eq!(res, Ok(()));
    assert_eq!(fx, host(&mut a, "/kick alice"));
    assert!(fx.contains(&Effect::RotateCode));
    assert_eq!(a.members(), b.members());

    // Admit and reject, in approval rooms.
    let (mut a, mut b) = (approve_room(), approve_room());
    let (ca, cb) = (ask(&mut a, pid(1), "alice", 0), ask(&mut b, pid(1), "alice", 0));
    let (res, fx) = b.host_action(HostAction::Admit { code: cb.to_lowercase() }, 10);
    assert_eq!(res, Ok(()));
    assert_eq!(fx, host(&mut a, &format!("/admit {ca}")));
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(p), HostMsg::Welcome { .. }) if *p == pid(1))));
    ask(&mut a, pid(2), "bob", 1);
    ask(&mut b, pid(2), "bob", 1);
    let (res, fx) = b.host_action(HostAction::Reject(pid(2)), 10);
    assert_eq!(res, Ok(()));
    assert_eq!(fx, host(&mut a, "/reject bob"));
    assert!(fx.contains(&Effect::Disconnect(pid(2))));
}

#[test]
fn host_actions_say_when_there_is_no_target() {
    let mut r = approve_room();
    let mut s = approve_room();
    let (res, fx) = r.host_action(HostAction::Admit { code: "UUUU".into() }, 10);
    assert_eq!(res, Err(HostActionError::NoSuchRequest));
    assert_eq!(fx, host(&mut s, "/admit UUUU"));
    let (res, fx) = r.host_action(HostAction::Reject(pid(9)), 10);
    assert_eq!(res, Err(HostActionError::NoSuchRequest));
    assert!(notices(&fx, Target::Host)[0].contains("no one waiting"));
    let (res, fx) = r.host_action(HostAction::Kick(pid(9)), 10);
    assert_eq!(res, Err(HostActionError::NoSuchPeer));
    assert_eq!(fx.len(), 1);
    let (res, fx) = r.host_action(HostAction::Kick(HOST), 10);
    assert_eq!(res, Err(HostActionError::NoSuchPeer));
    assert!(notices(&fx, Target::Host)[0].contains("cannot kick the host"));
    // A guest still waiting is a request, not a peer: Kick misses it.
    ask(&mut r, pid(3), "carol", 11);
    assert_eq!(r.host_action(HostAction::Kick(pid(3)), 12).0, Err(HostActionError::NoSuchPeer));
    // Admit in a join-code room: no one can be waiting.
    let mut r = room();
    let (res, fx) = r.host_action(HostAction::Admit { code: "ABCD".into() }, 10);
    assert_eq!(res, Err(HostActionError::NoSuchRequest));
    assert!(notices(&fx, Target::Host)[0].contains("join code"));
}

#[test]
fn guests_not_yet_in_get_no_rows() {
    let mut c = cfg();
    c.kind = RoomKind::CoClaude;
    c.code = None;
    c.approve = true;
    let mut r = Room::new(c);
    let waiting = pid(1);
    let code = ask(&mut r, waiting, "alice", 0);
    // Connected, no Hello yet.
    r.handle(RoomInput::Connected { peer: pid(2) }, 0);
    let fx = push(&mut r, reply(1, "secret plan"));
    assert_eq!(fx.len(), 1);
    assert!(matches!(fx[0], Effect::Broadcast(HostMsg::Rows(_))));
    // Broadcast reaches joined members only, and neither is one.
    assert!(r.members().iter().all(|m| m.peer != waiting && m.peer != pid(2)));
    let fx = r.handle(RoomInput::HostSession(BUSY), 10);
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(Target::Peer(_), _))), "{fx:?}");
    // Once admitted, the backlog arrives.
    let fx = host(&mut r, &format!("/admit {code}"));
    let h = history(&fx, waiting);
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].0[0].text, "secret plan");
}

/// The largest `RowHistory` frame stays well under `MAX_FRAME`: rows near
/// every bound, with the widest characters.
#[test]
fn worst_case_row_history_frame() {
    use coroh_proto::{MAX_FRAME, NOTE_MAX_CHARS, ROW_TEXT_MAX, codec};
    let wide = '\u{10FFFF}';
    let w = |n: usize| wide.to_string().repeat(n);
    let mut biggest = 0;
    let scenarios: [&dyn Fn(u32) -> NewRow; 2] = [
        &|i| reply(i, &w(ROW_TEXT_MAX / 4)),
        &|i| draft(i, RowKind::End, &w(NOTE_MAX_CHARS)),
    ];
    for make in scenarios {
        let mut r = coclaude();
        for i in 0..ROW_BACKLOG as u32 {
            let mut d = make(i);
            d.ts_ms = u64::MAX;
            d.draft.idx = u16::MAX;
            d.draft.truncated = true;
            assert_eq!(rows_of(&push(&mut r, d)).len(), 1);
        }
        let fx = join(&mut r, pid(1), "a");
        for e in &fx {
            if let Effect::SendTo(_, m @ HostMsg::RowHistory { .. }) = e {
                biggest = biggest.max(codec::encode(m).unwrap().len());
            }
        }
    }
    assert!(biggest < MAX_FRAME / 2, "worst-case RowHistory is {biggest} bytes (MAX_FRAME {MAX_FRAME})");
}

// ---- row batches (`host_rows`) --------------------------------------------

#[test]
fn host_rows_broadcasts_one_frame_of_the_accepted_rows() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let (out, fx) = batch(&mut r, (1..=3).map(|n| reply(n, &format!("r{n}"))).collect());
    assert_eq!(fx.len(), 1, "exactly one effect: {fx:?}");
    let Effect::Broadcast(HostMsg::Rows(rows)) = &fx[0] else { panic!("{fx:?}") };
    assert_eq!(rows.iter().map(|r| (r.seq, r.text.as_str())).collect::<Vec<_>>(), [(1, "r1"), (2, "r2"), (3, "r3")]);
    assert_eq!(coroh_proto::check_rows(rows), Ok(()));
    assert_eq!(
        out,
        RowsOutcome { accepted: 3, duplicates: 0, refused: vec![], row_seq: 3, last_row: Some((key(3), 0)) }
    );

    // Duplicates (held, and repeated within the batch) are counted and
    // never re-broadcast; the new row in between is.
    let (out, fx) = batch(&mut r, vec![reply(2, "again"), reply(4, "new"), reply(4, "twice"), reply(1, "x")]);
    assert_eq!((out.accepted, out.duplicates, out.row_seq), (1, 3, 4));
    assert_eq!(rows_of(&fx).iter().map(|r| (r.seq, r.text.as_str())).collect::<Vec<_>>(), [(4, "new")]);
    assert_eq!(fx.len(), 1);
}

#[test]
fn a_refused_row_is_skipped_and_its_neighbours_accepted() {
    let mut r = coclaude();
    let drafts = vec![
        reply(1, "one"),
        reply(2, "tab\there"),
        reply(4, "four"),
        draft(5, RowKind::Note, ""),
    ];
    let (out, fx) = batch(&mut r, drafts);
    assert_eq!(
        out.refused,
        vec![
            (1, coroh_proto::RowError::NotClean),
            (3, coroh_proto::RowError::Empty),
        ]
    );
    assert_eq!((out.accepted, out.duplicates, out.row_seq, out.last_row), (2, 0, 2, Some((key(4), 0))));
    // Seqs stay contiguous across the gaps; no Notice for the refusals.
    assert_eq!(fx.len(), 1, "{fx:?}");
    assert_eq!(rows_of(&fx).iter().map(|r| (r.seq, r.id)).collect::<Vec<_>>(), [(1, key(1)), (2, key(4))]);
    assert!(notices(&fx, Target::Host).is_empty());
}

#[test]
fn whole_batch_errors_change_nothing() {
    use coroh_proto::{ROW_BATCH_BYTES, ROW_BATCH_MAX, ROW_TEXT_MAX};
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    batch(&mut r, vec![reply(1, "kept")]);
    let before = (r.row_seq(), r.last_row(), r.row_log().cloned().collect::<Vec<Row>>());

    let many: Vec<NewRow> = (10..10 + ROW_BATCH_MAX as u32 + 1).map(|n| reply(n, "x")).collect();
    assert_eq!(r.host_rows(many, 10), (Err(RowsError::TooMany), vec![]));
    // 17 full rows: one more than ROW_BATCH_BYTES allows.
    let big: Vec<NewRow> = (100..117).map(|n| reply(n, &"x".repeat(ROW_TEXT_MAX))).collect();
    assert!(big.iter().map(|d| d.draft.text.len()).sum::<usize>() > ROW_BATCH_BYTES);
    assert_eq!(r.host_rows(big, 10), (Err(RowsError::TooBig), vec![]));
    assert_eq!((r.row_seq(), r.last_row(), r.row_log().cloned().collect::<Vec<Row>>()), before);

    // The limits themselves are fine.
    let max: Vec<NewRow> = (200..200 + ROW_BATCH_MAX as u32).map(|n| reply(n, "x")).collect();
    assert_eq!(batch(&mut r, max).0.accepted, ROW_BATCH_MAX);
    let full: Vec<NewRow> = (300..316).map(|n| reply(n, &"x".repeat(ROW_TEXT_MAX))).collect();
    assert_eq!(batch(&mut r, full).0.accepted, 16);
}

#[test]
fn nothing_accepted_means_no_effect() {
    let mut r = coclaude();
    join(&mut r, pid(1), "alice");
    let (out, fx) = batch(&mut r, vec![]);
    assert!(fx.is_empty());
    assert_eq!(out, RowsOutcome { accepted: 0, duplicates: 0, refused: vec![], row_seq: 0, last_row: None });
    batch(&mut r, vec![reply(1, "a")]);
    let (out, fx) = batch(&mut r, vec![reply(1, "dup"), reply(2, "\u{1b}bad")]);
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!((out.accepted, out.duplicates, out.refused.len(), out.row_seq), (0, 1, 1, 1));
    assert_eq!(out.last_row, Some((key(1), 0)));
}

#[test]
fn outcome_row_seq_and_last_row_survive_eviction() {
    let mut r = coclaude();
    let mut n = 0u32;
    while (n as usize) < ROW_LOG_CAP + 10 {
        let ds: Vec<NewRow> = (n + 1..=n + 64).map(|i| reply(i, "x")).collect();
        n += 64;
        batch(&mut r, ds);
    }
    assert_eq!(r.row_log().len(), ROW_LOG_CAP);
    let (out, _) = batch(&mut r, vec![reply(n + 1, "last"), reply(1, "evicted key comes back")]);
    assert_eq!(out.accepted, 2);
    assert_eq!(out.row_seq, n as u64 + 2);
    assert_eq!(out.last_row, Some((key(1), 0)));
    assert_eq!((r.row_seq(), r.last_row()), (out.row_seq, out.last_row));
    // An empty batch reports the same position.
    let (out2, _) = batch(&mut r, vec![]);
    assert_eq!((out2.row_seq, out2.last_row), (out.row_seq, out.last_row));
}

/// The largest `Rows` frame (a full batch at `ROW_BATCH_BYTES` of the widest
/// characters, every other field at its widest) encodes under `MAX_FRAME`.
#[test]
fn worst_case_rows_frame() {
    use coroh_proto::{MAX_FRAME, ROW_BATCH_BYTES, ROW_BATCH_MAX, codec};
    let wide = '\u{10FFFF}'.to_string();
    let mut r = coclaude();
    let per = ROW_BATCH_BYTES / ROW_BATCH_MAX / 4;
    let drafts: Vec<NewRow> = (0..ROW_BATCH_MAX as u32)
        .map(|i| {
            let mut d = reply(i, &wide.repeat(per));
            d.ts_ms = u64::MAX;
            d.draft.idx = u16::MAX;
            d.draft.truncated = true;
            d
        })
        .collect();
    assert_eq!(drafts.iter().map(|d| d.draft.text.len()).sum::<usize>(), ROW_BATCH_BYTES);
    let (out, fx) = batch(&mut r, drafts);
    assert_eq!(out.accepted, ROW_BATCH_MAX, "{:?}", out.refused);
    let Effect::Broadcast(m @ HostMsg::Rows(_)) = &fx[0] else { panic!() };
    let len = codec::encode(m).unwrap().len();
    assert!(len < MAX_FRAME, "worst-case Rows is {len} bytes (MAX_FRAME {MAX_FRAME})");
    assert!(len > ROW_BATCH_BYTES, "{len}");
}

// ---- code sharing (CoClaude, v9) -------------------------------------------

/// The room the daemon opens: `CoClaude`, approval, no join code, no allow
/// list.
fn shared_room() -> Room {
    let mut c = cfg();
    c.kind = RoomKind::CoClaude;
    c.code = None;
    c.approve = true;
    Room::new(c)
}

const COMMITS: CodeGrant = CodeGrant { commits: true, uncommitted: false };
const UNCOMMITTED: CodeGrant = CodeGrant { commits: false, uncommitted: true };

fn grant(r: &mut Room, g: CodeGrant) -> (Result<(), HostActionError>, Vec<Effect>) {
    r.host_action(HostAction::CodeGrant(g), 10)
}

fn code_msg(g: CodeGrant, rev: u32) -> HostMsg {
    HostMsg::Code { grant: g, rev }
}

/// `Code` frames sent to `p` (directly or by broadcast), in order.
fn codes_to(fx: &[Effect], p: EndpointId) -> Vec<HostMsg> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(q), m @ HostMsg::Code { .. }) if *q == p => Some(m.clone()),
            Effect::Broadcast(m @ HostMsg::Code { .. }) => Some(m.clone()),
            _ => None,
        })
        .collect()
}

/// `ask`, then the host admits the code: the admit's effects.
fn ask_and_admit(r: &mut Room, p: EndpointId, name: &str, now: TimestampMs) -> Vec<Effect> {
    let pair = ask(r, p, name, now);
    let (res, fx) = r.host_action(HostAction::Admit { code: pair }, now);
    assert_eq!(res, Ok(()));
    fx
}

/// A reconnect of an already-joined or admitted peer: drop, connect, Hello.
fn reconnect(r: &mut Room, p: EndpointId, now: TimestampMs) -> Vec<Effect> {
    r.handle(RoomInput::Disconnected { peer: p }, now);
    r.handle(RoomInput::Connected { peer: p }, now);
    r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "alice", None) }, now)
}

#[test]
fn grant_on_off_and_each_level_alone() {
    let mut r = shared_room();
    assert_eq!(r.code_grant(), CodeGrant::NONE);
    r.handle(RoomInput::HeadMoved, 1);
    for g in [COMMITS, CodeGrant::ALL, UNCOMMITTED, CodeGrant::NONE] {
        let (res, fx) = grant(&mut r, g);
        assert_eq!(res, Ok(()));
        assert_eq!(fx, vec![Effect::Broadcast(code_msg(g, 1))], "{g:?}");
        assert_eq!(r.code_grant(), g);
        // Setting the same grant again changes nothing and says nothing.
        assert_eq!(grant(&mut r, g), (Ok(()), vec![]));
    }
}

#[test]
fn head_moves_are_broadcast_only_while_commits_are_shared() {
    let mut r = shared_room();
    // Nothing shared: counted, not announced.
    assert!(r.handle(RoomInput::HeadMoved, 1).is_empty());
    assert_eq!(grant(&mut r, UNCOMMITTED).0, Ok(()));
    assert!(r.handle(RoomInput::HeadMoved, 2).is_empty());
    let (_, fx) = grant(&mut r, CodeGrant::ALL);
    assert_eq!(fx, vec![Effect::Broadcast(code_msg(CodeGrant::ALL, 2))]);
    // Commits on: each move goes out with the next count.
    for rev in 3..6 {
        let fx = r.handle(RoomInput::HeadMoved, 3);
        assert_eq!(fx, vec![Effect::Broadcast(code_msg(CodeGrant::ALL, rev))]);
    }
}

#[test]
fn a_joiner_gets_code_right_after_activity_only_while_shared() {
    let mut r = shared_room();
    r.handle(RoomInput::HostSession(BUSY), 0);
    r.handle(RoomInput::HeadMoved, 1);
    let a = pid(1);
    // Nothing shared: no Code at all.
    let fx = ask_and_admit(&mut r, a, "alice", 2);
    assert!(codes_to(&fx, a).is_empty(), "{fx:?}");

    assert_eq!(grant(&mut r, COMMITS).0, Ok(()));
    let b = pid(2);
    let fx = ask_and_admit(&mut r, b, "bob", 3);
    let to_b: Vec<&HostMsg> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(p), m) if *p == b => Some(m),
            _ => None,
        })
        .collect();
    let names: Vec<&str> = to_b
        .iter()
        .map(|m| match m {
            HostMsg::Welcome { .. } => "Welcome",
            HostMsg::ChatHistory(_) => "ChatHistory",
            HostMsg::RoomState { .. } => "RoomState",
            HostMsg::Activity { .. } => "Activity",
            HostMsg::Code { .. } => "Code",
            HostMsg::RowHistory { .. } => "RowHistory",
            m => panic!("{m:?}"),
        })
        .collect();
    assert_eq!(names, ["Welcome", "ChatHistory", "RoomState", "Activity", "Code", "RowHistory"]);
    assert_eq!(*to_b[4], code_msg(COMMITS, 1));
    // Only bob was sent it; alice already heard the broadcast.
    assert!(codes_to(&fx, a).is_empty());
}

#[test]
fn code_sharing_needs_a_room_where_the_host_admits_everyone() {
    let mut join_code = cfg();
    join_code.kind = RoomKind::CoClaude;
    let mut allow = cfg();
    allow.kind = RoomKind::CoClaude;
    allow.code = None;
    allow.approve = true;
    allow.allow.insert(id(pid(9)));
    let mut no_approval = cfg();
    no_approval.kind = RoomKind::CoClaude;
    no_approval.code = None;
    let mut chat = cfg();
    chat.code = None;
    chat.approve = true;
    for (what, c) in [("join code", join_code), ("allow list", allow), ("no approval", no_approval), ("chat", chat)] {
        let mut r = Room::new(c);
        for g in [COMMITS, UNCOMMITTED, CodeGrant::ALL] {
            assert_eq!(grant(&mut r, g), (Err(HostActionError::OpenRoom), vec![]), "{what}");
        }
        assert_eq!(r.code_grant(), CodeGrant::NONE, "{what}");
        // Narrowing (here: to nothing) is always allowed.
        assert_eq!(grant(&mut r, CodeGrant::NONE), (Ok(()), vec![]), "{what}");
    }
}

#[test]
fn a_join_code_set_later_turns_code_sharing_off() {
    let mut r = shared_room();
    assert_eq!(grant(&mut r, CodeGrant::ALL).0, Ok(()));
    let fx = r.handle(RoomInput::SetJoinCode(code()), 5);
    assert!(fx.contains(&Effect::Broadcast(code_msg(CodeGrant::NONE, 0))), "{fx:?}");
    assert_eq!(r.code_grant(), CodeGrant::NONE);
    assert_eq!(grant(&mut r, COMMITS).0, Err(HostActionError::OpenRoom));
}

/// Plan 2.4: the grant follows admission, not the lock. Both orders.
#[test]
fn unlocking_never_lets_a_new_identity_reach_code() {
    for grant_first in [true, false] {
        let mut r = shared_room();
        host(&mut r, "/lock");
        if grant_first {
            assert_eq!(grant(&mut r, CodeGrant::ALL).0, Ok(()));
            let fx = host(&mut r, "/unlock");
            assert!(codes_to(&fx, pid(1)).is_empty(), "unlocking says nothing about code: {fx:?}");
        } else {
            host(&mut r, "/unlock");
            assert_eq!(grant(&mut r, CodeGrant::ALL).0, Ok(()));
        }
        assert_eq!(r.code_grant(), CodeGrant::ALL);
        let n = pid(1);
        r.handle(RoomInput::Connected { peer: n }, 10);
        let fx = r.handle(RoomInput::Guest { peer: n, msg: hello_with(n, "newcomer", None) }, 10);
        assert!(matches!(&fx[0], Effect::SendTo(Target::Peer(p), HostMsg::Pending { .. }) if *p == n), "{fx:?}");
        assert!(codes_to(&fx, n).is_empty(), "grant_first={grant_first}: {fx:?}");
        assert_eq!(r.guest_identity(n), None, "waiting is not joined");
        // Only the host's admit lets it in, and only then is Code sent.
        let pair = fx
            .iter()
            .find_map(|e| match e {
                Effect::SendTo(_, HostMsg::Pending { code, .. }) => Some(code.clone()),
                _ => None,
            })
            .unwrap();
        let (res, fx) = r.host_action(HostAction::Admit { code: pair }, 11);
        assert_eq!(res, Ok(()));
        assert_eq!(codes_to(&fx, n), vec![code_msg(CodeGrant::ALL, 0)]);
        assert_eq!(r.guest_identity(n), Some(id(n)));
    }
}

#[test]
fn an_admitted_identity_comes_back_to_code_without_the_host_unless_locked() {
    let mut r = shared_room();
    r.handle(RoomInput::HostSession(BUSY), 0);
    assert_eq!(grant(&mut r, COMMITS).0, Ok(()));
    r.handle(RoomInput::HeadMoved, 1);
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 2);

    // Unlocked: back in with Activity, then Code, and no host action.
    let fx = reconnect(&mut r, a, 3);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    let session = fx.iter().position(|e| matches!(e, Effect::SendTo(Target::Peer(p), HostMsg::Activity { .. }) if *p == a));
    let code = fx.iter().position(|e| matches!(e, Effect::SendTo(Target::Peer(p), HostMsg::Code { .. }) if *p == a));
    assert_eq!(code, session.map(|s| s + 1), "{fx:?}");
    assert_eq!(codes_to(&fx, a), vec![code_msg(COMMITS, 1)]);

    // Locked: the guest already in stays and keeps the grant, but a
    // reconnect is refused.
    let fx = host(&mut r, "/lock");
    assert!(codes_to(&fx, a).is_empty(), "locking says nothing about code");
    assert_eq!(r.code_grant(), COMMITS);
    assert_eq!(r.guest_identity(a), Some(id(a)));
    let fx = reconnect(&mut r, a, 4);
    assert!(denied_reason(&fx).is_some_and(|d| d.contains("locked")), "{fx:?}");
    assert!(codes_to(&fx, a).is_empty());
    assert_eq!(r.guest_identity(a), None);
}

#[test]
fn a_kicked_identity_is_denied_and_a_fresh_one_waits() {
    let mut r = shared_room();
    assert_eq!(grant(&mut r, CodeGrant::ALL).0, Ok(()));
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 2);
    let (res, fx) = r.host_action(HostAction::Kick(a), 3);
    assert_eq!(res, Ok(()));
    assert!(codes_to(&fx, a).is_empty());
    assert_eq!(r.code_grant(), CodeGrant::ALL, "kicking leaves the grant as it is");
    assert_eq!(r.guest_identity(a), None);
    r.handle(RoomInput::Connected { peer: a }, 4);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_with(a, "alice", None) }, 4);
    assert!(denied(&fx, a).contains("kicked"));
    // The same person with a fresh identity (and endpoint) asks again.
    let fresh = pid(2);
    r.handle(RoomInput::Connected { peer: fresh }, 5);
    let fx = r.handle(RoomInput::Guest { peer: fresh, msg: hello_with(fresh, "alice", None) }, 5);
    assert!(matches!(&fx[0], Effect::SendTo(_, HostMsg::Pending { .. })), "{fx:?}");
    assert!(codes_to(&fx, fresh).is_empty());
}

#[test]
fn guest_identity_is_for_joined_guests_only() {
    let mut r = shared_room();
    let a = pid(1);
    r.handle(RoomInput::Connected { peer: a }, 0);
    assert_eq!(r.guest_identity(a), None, "pre-Hello");
    ask(&mut r, pid(2), "w", 0);
    assert_eq!(r.guest_identity(pid(2)), None, "waiting");
    assert_eq!(r.guest_identity(HOST), None, "the host");
    ask_and_admit(&mut r, a, "alice", 1);
    assert_eq!(r.guest_identity(a), Some(id(a)));
    r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::Bye }, 2);
    assert_eq!(r.guest_identity(a), None, "left");
}

// ---- ports (CoClaude, v10) -------------------------------------------------

fn share(r: &mut Room, port: u16) -> (Result<(), HostActionError>, Vec<Effect>) {
    r.host_action(HostAction::SharePort(port), 10)
}

fn stop(r: &mut Room, port: Option<u16>) -> (Result<(), HostActionError>, Vec<Effect>) {
    r.host_action(HostAction::StopPort(port), 10)
}

fn ports_msg(ports: &[u16]) -> HostMsg {
    HostMsg::Ports { ports: ports.to_vec() }
}

fn shared(r: &Room) -> Vec<u16> {
    r.ports().iter().copied().collect()
}

/// `Ports` frames that reach `p` (sent to it, or broadcast), in order.
fn ports_to(fx: &[Effect], p: EndpointId) -> Vec<HostMsg> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(q), m @ HostMsg::Ports { .. }) if *q == p => Some(m.clone()),
            Effect::Broadcast(m @ HostMsg::Ports { .. }) => Some(m.clone()),
            _ => None,
        })
        .collect()
}

/// Every `Ports` frame in `fx`, whoever it's for.
fn any_ports(fx: &[Effect]) -> Vec<HostMsg> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SendTo(_, m @ HostMsg::Ports { .. }) | Effect::Broadcast(m @ HostMsg::Ports { .. }) => {
                Some(m.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn share_and_stop_ports_broadcast_the_sorted_list() {
    let mut r = shared_room();
    assert!(r.ports().is_empty());
    assert_eq!(share(&mut r, 5173), (Ok(()), vec![Effect::Broadcast(ports_msg(&[5173]))]));
    assert_eq!(share(&mut r, 3000), (Ok(()), vec![Effect::Broadcast(ports_msg(&[3000, 5173]))]));
    assert_eq!(shared(&r), [3000, 5173]);
    // Sharing a port that's already shared changes nothing and says nothing.
    assert_eq!(share(&mut r, 3000), (Ok(()), vec![]));
    assert_eq!(stop(&mut r, Some(3000)), (Ok(()), vec![Effect::Broadcast(ports_msg(&[5173]))]));
    // Stopping a port that isn't shared is no error, and says nothing.
    assert_eq!(stop(&mut r, Some(3000)), (Ok(()), vec![]));
    assert_eq!(stop(&mut r, Some(9999)), (Ok(()), vec![]));
    assert_eq!(share(&mut r, 8080), (Ok(()), vec![Effect::Broadcast(ports_msg(&[5173, 8080]))]));
    assert_eq!(stop(&mut r, None), (Ok(()), vec![Effect::Broadcast(ports_msg(&[]))]));
    assert!(r.ports().is_empty());
    assert_eq!(stop(&mut r, None), (Ok(()), vec![]));
    // Ports and code are separate grants.
    assert_eq!(r.code_grant(), CodeGrant::NONE);
}

#[test]
fn port_sharing_needs_a_room_where_the_host_admits_everyone() {
    let mut join_code = cfg();
    join_code.kind = RoomKind::CoClaude;
    let mut allow = cfg();
    allow.kind = RoomKind::CoClaude;
    allow.code = None;
    allow.approve = true;
    allow.allow.insert(id(pid(9)));
    let mut no_approval = cfg();
    no_approval.kind = RoomKind::CoClaude;
    no_approval.code = None;
    let mut chat = cfg();
    chat.code = None;
    chat.approve = true;
    for (what, c) in [("join code", join_code), ("allow list", allow), ("no approval", no_approval), ("chat", chat)] {
        let mut r = Room::new(c);
        for port in [3000, 5173, 1, u16::MAX] {
            assert_eq!(share(&mut r, port), (Err(HostActionError::OpenRoom), vec![]), "{what} {port}");
        }
        assert!(r.ports().is_empty(), "{what}");
        // Narrowing is never refused.
        assert_eq!(stop(&mut r, Some(3000)), (Ok(()), vec![]), "{what}");
        assert_eq!(stop(&mut r, None), (Ok(()), vec![]), "{what}");
    }
}

#[test]
fn port_zero_is_refused() {
    let mut r = shared_room();
    assert_eq!(share(&mut r, 0), (Err(HostActionError::BadPort), vec![]));
    assert!(r.ports().is_empty());
    assert_eq!(share(&mut r, 3000).0, Ok(()));
    assert_eq!(share(&mut r, 0), (Err(HostActionError::BadPort), vec![]));
    assert_eq!(shared(&r), [3000]);
    // Stopping port 0 is a narrowing of nothing: fine, and silent.
    assert_eq!(stop(&mut r, Some(0)), (Ok(()), vec![]));
}

#[test]
fn at_most_ports_max_are_shared() {
    use coroh_proto::forward::PORTS_MAX;
    let mut r = shared_room();
    let full: Vec<u16> = (0..PORTS_MAX as u16).map(|i| 3000 + i).collect();
    for &p in &full {
        assert_eq!(share(&mut r, p).0, Ok(()), "{p}");
    }
    assert_eq!(shared(&r), full);
    assert_eq!(share(&mut r, 9000), (Err(HostActionError::TooManyPorts), vec![]));
    assert_eq!(share(&mut r, 1024), (Err(HostActionError::TooManyPorts), vec![]));
    assert_eq!(shared(&r), full);
    // One already on the list is still fine: nothing widens.
    assert_eq!(share(&mut r, full[0]), (Ok(()), vec![]));
    // Room again after a stop.
    assert_eq!(stop(&mut r, Some(full[0])).0, Ok(()));
    let mut want = full[1..].to_vec();
    want.push(9000);
    assert_eq!(share(&mut r, 9000), (Ok(()), vec![Effect::Broadcast(ports_msg(&want))]));
}

#[test]
fn a_join_code_set_later_empties_the_port_list() {
    let mut r = shared_room();
    assert_eq!(share(&mut r, 3000).0, Ok(()));
    assert_eq!(share(&mut r, 5173).0, Ok(()));
    assert_eq!(grant(&mut r, CodeGrant::ALL).0, Ok(()));
    let fx = r.handle(RoomInput::SetJoinCode(code()), 5);
    assert_eq!(any_ports(&fx), vec![ports_msg(&[])], "{fx:?}");
    assert!(fx.contains(&Effect::Broadcast(ports_msg(&[]))), "{fx:?}");
    assert!(r.ports().is_empty());
    assert_eq!(r.code_grant(), CodeGrant::NONE, "both grants go");
    // The room now has a join code: no widening, narrowing still fine.
    assert_eq!(share(&mut r, 3000), (Err(HostActionError::OpenRoom), vec![]));
    assert_eq!(stop(&mut r, None), (Ok(()), vec![]));

    // With nothing shared, a join code says nothing about ports.
    let mut r = shared_room();
    let fx = r.handle(RoomInput::SetJoinCode(code()), 5);
    assert!(any_ports(&fx).is_empty(), "{fx:?}");
}

#[test]
fn a_joiner_gets_ports_after_code_only_while_shared() {
    let mut r = shared_room();
    r.handle(RoomInput::HostSession(BUSY), 0);
    r.handle(RoomInput::HeadMoved, 1);
    let a = pid(1);
    // Nothing shared: no Ports frame at all, not even an empty one.
    let fx = ask_and_admit(&mut r, a, "alice", 2);
    assert!(any_ports(&fx).is_empty(), "{fx:?}");

    // Alice hears the change by broadcast.
    let (_, fx) = share(&mut r, 3000);
    assert_eq!(ports_to(&fx, a), vec![ports_msg(&[3000])]);
    assert_eq!(grant(&mut r, COMMITS).0, Ok(()));
    assert_eq!(share(&mut r, 5173).0, Ok(()));

    let b = pid(2);
    let fx = ask_and_admit(&mut r, b, "bob", 3);
    let to_b: Vec<&HostMsg> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(p), m) if *p == b => Some(m),
            _ => None,
        })
        .collect();
    let names: Vec<&str> = to_b
        .iter()
        .map(|m| match m {
            HostMsg::Welcome { .. } => "Welcome",
            HostMsg::ChatHistory(_) => "ChatHistory",
            HostMsg::RoomState { .. } => "RoomState",
            HostMsg::Activity { .. } => "Activity",
            HostMsg::Code { .. } => "Code",
            HostMsg::Ports { .. } => "Ports",
            HostMsg::RowHistory { .. } => "RowHistory",
            m => panic!("{m:?}"),
        })
        .collect();
    assert_eq!(names, ["Welcome", "ChatHistory", "RoomState", "Activity", "Code", "Ports", "RowHistory"]);
    assert_eq!(*to_b[5], ports_msg(&[3000, 5173]));
    // Only bob was sent it; alice already has the list.
    assert!(ports_to(&fx, a).is_empty(), "{fx:?}");

    // Ports without code: right after Activity.
    assert_eq!(grant(&mut r, CodeGrant::NONE).0, Ok(()));
    let c = pid(3);
    let fx = ask_and_admit(&mut r, c, "carol", 4);
    let to_c: Vec<&HostMsg> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(p), m) if *p == c => Some(m),
            _ => None,
        })
        .collect();
    let session = to_c.iter().position(|m| matches!(m, HostMsg::Activity { .. })).unwrap();
    assert_eq!(*to_c[session + 1], ports_msg(&[3000, 5173]), "{to_c:?}");
}

#[test]
fn an_admitted_identity_gets_ports_again_on_reconnect_unless_locked() {
    let mut r = shared_room();
    assert_eq!(share(&mut r, 3000).0, Ok(()));
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 2);

    // Unlocked: back in with Ports and no host action.
    let fx = reconnect(&mut r, a, 3);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    assert_eq!(ports_to(&fx, a), vec![ports_msg(&[3000])]);
    assert!(fx.contains(&Effect::SendTo(Target::Peer(a), ports_msg(&[3000]))), "sent to the joiner itself");

    // Locking and unlocking say nothing about ports and change nothing.
    let fx = host(&mut r, "/lock");
    assert!(any_ports(&fx).is_empty(), "{fx:?}");
    assert_eq!(shared(&r), [3000]);
    assert_eq!(r.guest_identity(a), Some(id(a)), "the guest already in stays");
    // Locked: the reconnect is refused, with no Ports.
    let fx = reconnect(&mut r, a, 4);
    assert!(denied_reason(&fx).is_some_and(|d| d.contains("locked")), "{fx:?}");
    assert!(any_ports(&fx).is_empty(), "{fx:?}");
    assert_eq!(r.guest_identity(a), None);
    let fx = host(&mut r, "/unlock");
    assert!(any_ports(&fx).is_empty(), "{fx:?}");
    let fx = reconnect(&mut r, a, 5);
    assert_eq!(ports_to(&fx, a), vec![ports_msg(&[3000])]);
}

/// Who gets a shared port: identities admitted and not kicked, counted
/// once however many instances, and still counted while offline (they get
/// the ports back on reconnect with no host action).
#[test]
fn admitted_identities_count_offline_ones_until_kicked() {
    let mut r = shared_room();
    assert_eq!(r.admitted_identities(), 0);
    let a = pid(1);
    ask(&mut r, a, "alice", 1);
    assert_eq!(r.admitted_identities(), 0, "waiting is not admitted");
    let mut r = shared_room();
    ask_and_admit(&mut r, a, "alice", 1);
    assert_eq!(r.admitted_identities(), 1);
    r.handle(RoomInput::Disconnected { peer: a }, 2);
    assert_eq!(r.admitted_identities(), 1, "offline still counts");
    reconnect(&mut r, a, 3);
    assert_eq!(r.admitted_identities(), 1, "a reconnect counts once");
    let (res, _) = r.host_action(HostAction::Kick(a), 4);
    assert_eq!(res, Ok(()));
    assert_eq!(r.admitted_identities(), 0, "kicked");
}

/// A polite leave (`Bye`) ends the admission in a room that shares code
/// and ports: joining again waits for the host's press, and the identity
/// no longer counts as getting the ports. A dropped connection keeps it.
#[test]
fn a_polite_leave_forgets_the_admission() {
    let mut r = shared_room();
    assert_eq!(share(&mut r, 3000).0, Ok(()));
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 1);
    r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::Bye }, 2);
    assert_eq!(r.admitted_identities(), 0, "left politely: not admitted");
    r.handle(RoomInput::Disconnected { peer: a }, 2);
    r.handle(RoomInput::Connected { peer: a }, 3);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_with(a, "alice", None) }, 3);
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Pending { .. }))), "{fx:?}");
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Welcome { .. }))), "{fx:?}");
    assert!(any_ports(&fx).is_empty(), "{fx:?}");

    // A drop is not a leave: straight back in.
    let mut r = shared_room();
    let b = pid(2);
    ask_and_admit(&mut r, b, "bob", 1);
    let fx = reconnect(&mut r, b, 2);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
}

/// A polite leave by one instance of an identity keeps the admission while
/// another instance of that identity is still joined; the last one's leave
/// ends it.
#[test]
fn a_polite_leave_keeps_the_admission_while_another_instance_is_joined() {
    let mut r = shared_room();
    let k = SigningKey::from_bytes(&[0x33; 32]);
    let (a, b, c) = (pid(1), pid(2), pid(3));
    let welcomed = |fx: &[Effect]| fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Welcome { .. })));
    r.handle(RoomInput::Connected { peer: a }, 0);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_as(&k, Kind::Person, a, "dana", None) }, 0);
    let pair = fx
        .iter()
        .find_map(|e| match e {
            Effect::SendTo(_, HostMsg::Pending { code, .. }) => Some(code.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(r.host_action(HostAction::Admit { code: pair }, 1).0, Ok(()));
    r.handle(RoomInput::Connected { peer: b }, 2);
    let fx = r.handle(RoomInput::Guest { peer: b, msg: hello_as(&k, Kind::Person, b, "dana", None) }, 2);
    assert!(welcomed(&fx), "{fx:?}");

    r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::Bye }, 3);
    assert_eq!(r.admitted_identities(), 1, "b is still joined");
    r.handle(RoomInput::Connected { peer: c }, 4);
    let fx = r.handle(RoomInput::Guest { peer: c, msg: hello_as(&k, Kind::Person, c, "dana", None) }, 4);
    assert!(welcomed(&fx), "a third instance is still admitted: {fx:?}");

    r.handle(RoomInput::Guest { peer: c, msg: GuestMsg::Bye }, 5);
    assert_eq!(r.admitted_identities(), 1, "b is still joined");
    r.handle(RoomInput::Guest { peer: b, msg: GuestMsg::Bye }, 6);
    assert_eq!(r.admitted_identities(), 0, "the last instance left politely");
    r.handle(RoomInput::Connected { peer: a }, 7);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_as(&k, Kind::Person, a, "dana", None) }, 7);
    assert!(!welcomed(&fx), "{fx:?}");
    assert!(fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Pending { .. }))), "{fx:?}");
}

#[test]
fn waiting_and_kicked_peers_never_get_ports() {
    let mut r = shared_room();
    assert_eq!(share(&mut r, 3000).0, Ok(()));
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 1);

    // A new identity asks: it waits, and its Hello gets no Ports.
    let w = pid(2);
    r.handle(RoomInput::Connected { peer: w }, 2);
    let fx = r.handle(RoomInput::Guest { peer: w, msg: hello_with(w, "wanda", None) }, 2);
    assert!(matches!(&fx[0], Effect::SendTo(Target::Peer(p), HostMsg::Pending { .. }) if *p == w), "{fx:?}");
    assert!(any_ports(&fx).is_empty(), "{fx:?}");
    assert_eq!(r.guest_identity(w), None, "waiting is not joined");
    // A change while it waits is a Broadcast (joined guests only) and
    // nothing is addressed to it.
    let (_, fx) = share(&mut r, 5173);
    assert_eq!(fx, vec![Effect::Broadcast(ports_msg(&[3000, 5173]))]);
    // A frame from the waiting guest gets nothing either.
    let fx = r.handle(RoomInput::Guest { peer: w, msg: chat(w, "let me in") }, 3);
    assert!(fx.is_empty(), "{fx:?}");

    // Kick: Kicked and Disconnect, no Ports; the list stays as it is.
    let (res, fx) = r.host_action(HostAction::Kick(a), 4);
    assert_eq!(res, Ok(()));
    assert!(any_ports(&fx).is_empty(), "{fx:?}");
    assert_eq!(shared(&r), [3000, 5173], "kicking leaves the list as it is");
    // The kicked identity comes back: denied, no Ports.
    r.handle(RoomInput::Connected { peer: a }, 5);
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello_with(a, "alice", None) }, 5);
    assert!(denied(&fx, a).contains("kicked"));
    // A later change goes by Broadcast, which the kicked peer (no longer
    // joined) doesn't get, and nothing is addressed to it.
    let (_, fx) = stop(&mut r, Some(5173));
    assert_eq!(fx, vec![Effect::Broadcast(ports_msg(&[3000]))]);
    assert_eq!(r.guest_identity(a), None);

    // Only the host's admit lets the waiting guest in, and only then is
    // Ports sent to it.
    let pair = {
        r.handle(RoomInput::Guest { peer: w, msg: GuestMsg::Bye }, 6);
        ask(&mut r, w, "wanda", 6)
    };
    let (res, fx) = r.host_action(HostAction::Admit { code: pair }, 7);
    assert_eq!(res, Ok(()));
    assert!(fx.contains(&Effect::SendTo(Target::Peer(w), ports_msg(&[3000]))), "{fx:?}");
}

/// Every `Ports` frame the room sends passes the guest's check
/// (`check_ports`: sorted, no duplicates, no 0, at most `PORTS_MAX`) and
/// matches `Room::ports`.
#[test]
fn every_ports_frame_passes_the_wire_check() {
    use coroh_proto::forward::check_ports;
    let mut r = shared_room();
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 1);
    let steps: &[(bool, Option<u16>)] = &[
        (true, Some(9000)),
        (true, Some(80)),
        (true, Some(0)),
        (true, Some(u16::MAX)),
        (true, Some(3000)),
        (true, Some(3000)),
        (false, Some(80)),
        (true, Some(1)),
        (true, Some(5173)),
        (true, Some(5174)),
        (true, Some(5175)),
        (true, Some(5176)),
        (true, Some(5177)),
        (true, Some(5178)),
        (false, Some(1)),
        (true, Some(2)),
        (false, None),
        (true, Some(4000)),
    ];
    let mut seen = 0;
    for (i, &(add, port)) in steps.iter().enumerate() {
        let (_, fx) = match (add, port) {
            (true, Some(p)) => share(&mut r, p),
            (false, p) => stop(&mut r, p),
            (true, None) => unreachable!(),
        };
        for m in any_ports(&fx) {
            let HostMsg::Ports { ports } = &m else { unreachable!() };
            assert_eq!(check_ports(ports), Ok(()), "step {i}: {ports:?}");
            assert_eq!(*ports, shared(&r), "step {i}");
            seen += 1;
        }
        assert!(r.ports().len() <= coroh_proto::forward::PORTS_MAX);
        assert!(!r.ports().contains(&0));
    }
    assert!(seen >= 10, "{seen}");
    // And the joiner's copy.
    let fx = ask_and_admit(&mut r, pid(2), "bob", 9);
    for m in any_ports(&fx) {
        let HostMsg::Ports { ports } = &m else { unreachable!() };
        assert_eq!(check_ports(ports), Ok(()));
        assert_eq!(*ports, [4000]);
    }
}

// ---- refusal codes --------------------------------------------------------

/// The refusal sent to `p` in `fx`, classified as the guest daemon does.
fn deny_code_to(fx: &[Effect], p: EndpointId) -> DenyCode {
    deny_code_as(fx, p, PROTO_VERSION)
}

/// [`deny_code_to`] for a guest that speaks protocol `own`.
fn deny_code_as(fx: &[Effect], p: EndpointId, own: u16) -> DenyCode {
    let reason = fx
        .iter()
        .find_map(|e| match e {
            Effect::SendTo(Target::Peer(q), HostMsg::Denied { reason }) if *q == p => Some(reason.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no refusal to {p:?}: {fx:?}"));
    DenyCode::classify(&reason, own)
}

#[test]
fn every_refusal_path_classifies_to_its_code() {
    let mut got: Vec<(&str, DenyCode, DenyCode)> = Vec::new();

    // Another protocol version (classified by that guest, which speaks it).
    let mut r = room();
    let p = pid(1);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let GuestMsg::Hello { name, code: c, identity, .. } = hello(p, "x") else { unreachable!() };
    let msg = GuestMsg::Hello { proto: PROTO_VERSION + 1, name, code: c, identity };
    let fx = r.handle(RoomInput::Guest { peer: p, msg }, 0);
    got.push(("proto", deny_code_as(&fx, p, PROTO_VERSION + 1), DenyCode::ProtoMismatch { host: PROTO_VERSION }));

    // A proof for another endpoint.
    let mut r = room();
    let p = pid(1);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_as(&key_of(p), Kind::Person, pid(2), "a", Some(CODE)) }, 0);
    got.push(("proof", deny_code_to(&fx, p), DenyCode::IdentityProof));

    // Kicked, then back.
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    host(&mut r, "/kick alice");
    r.handle(RoomInput::Disconnected { peer: a }, 0);
    r.handle(RoomInput::SetJoinCode(code()), 0);
    let fx = join(&mut r, a, "alice");
    got.push(("kicked", deny_code_to(&fx, a), DenyCode::Kicked));

    // The host's own identity.
    let mut r = room();
    let p = pid(4);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_as(&cfg().host_key, Kind::Person, p, "me", Some(CODE)) }, 0);
    got.push(("same identity", deny_code_to(&fx, p), DenyCode::SameIdentity));

    // Locked: a Hello, and a waiting request when the host locks.
    let mut r = room();
    host(&mut r, "/lock");
    let fx = join(&mut r, pid(1), "a");
    got.push(("locked hello", deny_code_to(&fx, pid(1)), DenyCode::Locked));
    let mut r = approve_room();
    ask(&mut r, pid(1), "a", 0);
    let fx = host(&mut r, "/lock");
    got.push(("locked request", deny_code_to(&fx, pid(1)), DenyCode::Locked));

    // Wrong code; the code rotating.
    let mut r = room();
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_with(pid(1), "x", Some("0000-0000")) }, 0);
    got.push(("wrong code", deny_code_to(&fx, pid(1)), DenyCode::WrongCode));
    host(&mut r, "/rotate");
    let fx = join(&mut r, pid(2), "y");
    got.push(("code changing", deny_code_to(&fx, pid(2)), DenyCode::WrongCode));

    // Too many wrong codes room-wide.
    let mut r = room();
    for i in 0..CODE_FAIL_MAX {
        let p = pid(i as u8 + 1);
        r.handle(RoomInput::Connected { peer: p }, 100);
        r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "g", Some("0000-0000")) }, 100);
    }
    let p = pid(200);
    r.handle(RoomInput::Connected { peer: p }, 200);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello(p, "ok") }, 200);
    got.push(("code fails", deny_code_to(&fx, p), DenyCode::RateLimited));

    // A Hello burst over the bucket.
    let mut r = room();
    let a = pid(1);
    let mut burst = None;
    for _ in 0..(RATE_BURST + 2) {
        r.handle(RoomInput::Connected { peer: a }, 5);
        let fx = r.handle(RoomInput::Guest { peer: a, msg: hello(a, "a") }, 5);
        if matches!(fx[0], Effect::SendTo(_, HostMsg::Denied { .. })) {
            burst = Some(deny_code_to(&fx, a));
            break;
        }
        r.handle(RoomInput::Disconnected { peer: a }, 5);
    }
    got.push(("too fast", burst.expect("the bucket ran out"), DenyCode::RateLimited));

    // Too many requests room-wide.
    let mut r = approve_room();
    for b in 0..REQUEST_RATE_MAX as u8 {
        ask(&mut r, pid(100 + b), "x", 1000);
    }
    let p = pid(200);
    r.handle(RoomInput::Connected { peer: p }, 1000);
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello_with(p, "x", None) }, 1000);
    got.push(("request rate", deny_code_to(&fx, p), DenyCode::RateLimited));

    // The fifth waiting request pushes out the oldest.
    let mut r = approve_room();
    for b in 1..=MAX_REQUESTS as u8 {
        ask(&mut r, pid(b), &format!("g{b}"), 0);
    }
    r.handle(RoomInput::Connected { peer: pid(50) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(50), msg: hello_with(pid(50), "late", None) }, 0);
    got.push(("requests full", deny_code_to(&fx, pid(1)), DenyCode::RequestsFull));

    // A request nobody answers.
    let mut r = approve_room();
    ask(&mut r, pid(1), "a", 0);
    let fx = r.handle(RoomInput::HostLine { text: "later".into() }, REQUEST_TTL_MS);
    got.push(("request timeout", deny_code_to(&fx, pid(1)), DenyCode::RequestTimeout));

    // /reject.
    let mut r = approve_room();
    ask(&mut r, pid(4), "dave", 0);
    let fx = host(&mut r, "/reject dave");
    got.push(("rejected", deny_code_to(&fx, pid(4)), DenyCode::Rejected));

    // A bot in a shared Claude session.
    let mut r = coclaude();
    let bot = SigningKey::from_bytes(&[0x42; 32]);
    r.handle(RoomInput::Connected { peer: pid(1) }, 0);
    let fx = r.handle(RoomInput::Guest { peer: pid(1), msg: hello_as(&bot, Kind::Bot, pid(1), "ci", Some(CODE)) }, 0);
    got.push(("bots", deny_code_to(&fx, pid(1)), DenyCode::NoBots));

    for (what, code, want) in &got {
        assert_ne!(*code, DenyCode::Other, "{what}");
        assert_eq!(code, want, "{what}");
    }
    assert_eq!(got.len(), 15);
}

#[test]
fn denied_is_built_in_one_place() {
    let src = include_str!("lib.rs");
    let code = &src[..src.find("#[cfg(test)]").expect("a test module")];
    assert_eq!(code.matches("HostMsg::Denied {").count(), 1);
}

// ---- offers (CoClaude, v11) ------------------------------------------------

use coroh_proto::offer::{
    OFFER_RATE_EVERY_MS, OFFER_TAKES_MAX, OFFERS_PER_GUEST, OFFERS_PER_ROOM, OfferPhase, OfferRefusal, OfferState,
};

/// `fx`, after checking that no `OfferList` goes anywhere but the host's
/// own client.
fn checked(fx: Vec<Effect>) -> Vec<Effect> {
    for e in &fx {
        match e {
            Effect::Broadcast(HostMsg::OfferList(_)) | Effect::SendTo(Target::Peer(_), HostMsg::OfferList(_)) => {
                panic!("an OfferList left the host: {e:?}")
            }
            _ => {}
        }
    }
    fx
}

fn accept(r: &mut Room, on: bool) -> (Result<(), HostActionError>, Vec<Effect>) {
    let (res, fx) = r.host_action(HostAction::AcceptOffers(on), 10);
    (res, checked(fx))
}

fn act(r: &mut Room, a: HostAction) -> (Result<(), HostActionError>, Vec<Effect>) {
    let (res, fx) = r.host_action(a, 10);
    (res, checked(fx))
}

fn offer_msg(n: u32, commits: u32) -> GuestMsg {
    GuestMsg::Offer { n, tip: [n as u8; 20], base: [0xba; 20], commits, objects: 7 }
}

fn offer(r: &mut Room, p: EndpointId, n: u32, commits: u32, now: TimestampMs) -> Vec<Effect> {
    checked(r.handle(RoomInput::Guest { peer: p, msg: offer_msg(n, commits) }, now))
}

/// The `OfferState`s sent to `p`.
fn states_to(fx: &[Effect], p: EndpointId) -> Vec<(u32, OfferState)> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(q), HostMsg::OfferState { n, state }) if *q == p => Some((*n, *state)),
            _ => None,
        })
        .collect()
}

/// The last `OfferList` the host got, if any.
fn list_of(fx: &[Effect]) -> Option<Vec<OfferEntry>> {
    fx.iter().rev().find_map(|e| match e {
        Effect::SendTo(Target::Host, HostMsg::OfferList(l)) => Some(l.clone()),
        _ => None,
    })
}

/// A room taking offers, with alice (pid 1) let in.
fn offering_room() -> (Room, EndpointId) {
    let mut r = shared_room();
    let a = pid(1);
    checked(ask_and_admit(&mut r, a, "alice", 1));
    assert_eq!(accept(&mut r, true).0, Ok(()));
    (r, a)
}

#[test]
fn taking_offers_needs_a_room_where_the_host_admits_everyone_and_a_join_code_ends_it() {
    let mut join_code = cfg();
    join_code.kind = RoomKind::CoClaude;
    let mut allow = cfg();
    allow.kind = RoomKind::CoClaude;
    allow.code = None;
    allow.approve = true;
    allow.allow.insert(id(pid(9)));
    let mut chat = cfg();
    chat.code = None;
    chat.approve = true;
    for (what, c) in [("join code", join_code), ("allow list", allow), ("chat", chat)] {
        let mut r = Room::new(c);
        assert_eq!(accept(&mut r, true), (Err(HostActionError::OpenRoom), vec![]), "{what}");
        assert!(!r.accept_offers());
        assert_eq!(accept(&mut r, false), (Ok(()), vec![]), "{what}: off is never refused");
    }
    let mut r = shared_room();
    assert_eq!(accept(&mut r, true), (Ok(()), vec![Effect::Broadcast(HostMsg::Offers { open: true })]));
    assert_eq!(accept(&mut r, true), (Ok(()), vec![]), "no change");
    assert!(r.accept_offers());
    let fx = checked(r.handle(RoomInput::SetJoinCode(code()), 5));
    assert!(fx.contains(&Effect::Broadcast(HostMsg::Offers { open: false })), "{fx:?}");
    assert!(!r.accept_offers());
    assert_eq!(accept(&mut r, true).0, Err(HostActionError::OpenRoom));
}

#[test]
fn offers_while_closed_store_nothing() {
    let mut r = shared_room();
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 1);
    let fx = offer(&mut r, a, 1, 2, 2);
    assert_eq!(states_to(&fx, a), [(1, OfferState::Refused(OfferRefusal::Closed))]);
    assert_eq!(list_of(&fx), None);
    assert!(r.offers().is_empty());
    // A waiting guest's offer is ignored; a stranger's hangs it up.
    let b = pid(2);
    ask(&mut r, b, "bob", 3);
    assert_eq!(offer(&mut r, b, 1, 2, 3), vec![]);
    let c = pid(3);
    r.handle(RoomInput::Connected { peer: c }, 3);
    assert_eq!(offer(&mut r, c, 1, 2, 3), vec![Effect::Disconnect(c)]);
    assert!(r.offers().is_empty());
}

/// While closed, the rate still comes first: a flood of offers gets one
/// `Closed` answer per token, then silence.
#[test]
fn offers_while_closed_are_answered_within_the_rate() {
    let mut r = shared_room();
    let a = pid(1);
    ask_and_admit(&mut r, a, "alice", 1);
    let answers: usize = (1..=50).map(|n| states_to(&offer(&mut r, a, n, 2, 2), a).len()).sum();
    assert_eq!(answers, OFFER_RATE_BURST as usize);
    assert!(r.offers().is_empty());
}

#[test]
fn an_offer_is_listed_with_the_next_id() {
    let (mut r, a) = offering_room();
    let fx = offer(&mut r, a, 1, 2, 2);
    assert_eq!(states_to(&fx, a), [(1, OfferState::Listed)]);
    let list = list_of(&fx).unwrap();
    assert_eq!(list.len(), 1);
    let e = list[0];
    assert_eq!((e.id, e.peer, e.identity, e.n, e.tip, e.base, (e.commits, e.objects)), (1, a, id(a), 1, [1; 20], [0xba; 20], (2, 7)));
    assert_eq!((e.phase, e.fails), (OfferPhase::Open, 0));
    let fx = offer(&mut r, a, 5, 1, 3);
    assert_eq!(states_to(&fx, a), [(5, OfferState::Listed)]);
    assert_eq!(list_of(&fx).unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn bad_counts_and_numbers_that_do_not_go_up_are_refused() {
    let (mut r, a) = offering_room();
    let fx = offer(&mut r, a, 1, 0, 2);
    assert_eq!(states_to(&fx, a), [(1, OfferState::Refused(OfferRefusal::Bad))]);
    assert!(r.offers().is_empty());
    // However many commits: the host's person decides about those.
    assert_eq!(states_to(&offer(&mut r, a, 3, 1001, 100_000), a), [(3, OfferState::Listed)]);
    assert_eq!(r.offers()[0].commits, 1001);
    for n in [3, 2, 0] {
        let fx = offer(&mut r, a, n, 1, 200_000);
        assert_eq!(states_to(&fx, a), [(n, OfferState::Refused(OfferRefusal::Bad))], "{n}");
    }
    assert_eq!(r.offers().len(), 1);
}

#[test]
fn offers_are_rate_limited_per_identity() {
    let (mut r, a) = offering_room();
    // A burst of four, then silence: no answer at all.
    for n in 1..=4 {
        assert_eq!(states_to(&offer(&mut r, a, n, 1, 2), a), [(n, OfferState::Listed)]);
    }
    let fx = offer(&mut r, a, 5, 1, 2);
    assert_eq!(fx, vec![], "over the rate: dropped silently");
    // Withdraw one so the cap is not what stops the next.
    let fx = checked(r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::OfferWithdraw { n: 1 } }, 3));
    assert_eq!(states_to(&fx, a), [(1, OfferState::Dropped)]);
    assert_eq!(offer(&mut r, a, 6, 1, 2 + OFFER_RATE_EVERY_MS - 1), vec![]);
    assert_eq!(states_to(&offer(&mut r, a, 7, 1, 2 + OFFER_RATE_EVERY_MS), a), [(7, OfferState::Listed)]);
}

#[test]
fn offers_are_capped_per_guest_per_room_and_by_taken_ones() {
    let mut r = shared_room();
    assert_eq!(accept(&mut r, true).0, Ok(()));
    let guests: Vec<EndpointId> = (1..=5).map(pid).collect();
    for (i, g) in guests.iter().enumerate() {
        ask_and_admit(&mut r, *g, &format!("g{i}"), 1);
    }
    let mut now = 10;
    let mut next = |r: &mut Room, g: EndpointId, n: u32| {
        now += OFFER_RATE_EVERY_MS;
        offer(r, g, n, 1, now)
    };
    for n in 1..=OFFERS_PER_GUEST as u32 {
        assert_eq!(states_to(&next(&mut r, guests[0], n), guests[0]), [(n, OfferState::Listed)]);
    }
    let fx = next(&mut r, guests[0], 99);
    assert_eq!(states_to(&fx, guests[0]), [(99, OfferState::Refused(OfferRefusal::TooMany))]);
    // Up to the room's cap with the others.
    let mut open = OFFERS_PER_GUEST;
    'fill: for g in &guests[1..] {
        for n in 1..=OFFERS_PER_GUEST as u32 {
            if open == OFFERS_PER_ROOM {
                break 'fill;
            }
            assert_eq!(states_to(&next(&mut r, *g, n), *g), [(n, OfferState::Listed)]);
            open += 1;
        }
    }
    let g = guests[4];
    let fx = next(&mut r, g, 1);
    assert_eq!(states_to(&fx, g), [(1, OfferState::Refused(OfferRefusal::TooMany))], "room full");
}

#[test]
fn the_taken_cap_counts_entries_kept() {
    let (mut r, a) = offering_room();
    let mut now = 10;
    for n in 1..=coroh_proto::offer::OFFERS_TAKEN_MAX as u32 {
        now += OFFER_RATE_EVERY_MS;
        assert_eq!(states_to(&offer(&mut r, a, n, 1, now), a), [(n, OfferState::Listed)]);
        let id = r.offers().last().unwrap().id;
        assert_eq!(act(&mut r, HostAction::TakeOffer(id)).0, Ok(()));
        assert_eq!(act(&mut r, HostAction::SettleOffer { id, taken: true }).0, Ok(()));
    }
    now += OFFER_RATE_EVERY_MS;
    let fx = offer(&mut r, a, 100, 1, now);
    assert_eq!(states_to(&fx, a), [(100, OfferState::Refused(OfferRefusal::TooMany))]);
    let id = r.offers()[0].id;
    let (res, fx) = act(&mut r, HostAction::DropOffer(id));
    assert_eq!(res, Ok(()));
    assert!(states_to(&fx, a).is_empty(), "a taken offer's drop tells nobody");
    now += OFFER_RATE_EVERY_MS;
    assert_eq!(states_to(&offer(&mut r, a, 101, 1, now), a), [(101, OfferState::Listed)]);
}

#[test]
fn a_joiner_hears_offers_are_open_after_ports() {
    let mut r = shared_room();
    assert_eq!(share(&mut r, 3000).0, Ok(()));
    assert_eq!(accept(&mut r, true).0, Ok(()));
    let a = pid(1);
    // Waiting: nothing.
    let pair = ask(&mut r, a, "alice", 1);
    let fx = checked(r.host_action(HostAction::Admit { code: pair }, 1).1);
    let to_a: Vec<&HostMsg> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::SendTo(Target::Peer(p), m) if *p == a => Some(m),
            _ => None,
        })
        .collect();
    let ports = to_a.iter().position(|m| matches!(m, HostMsg::Ports { .. })).unwrap();
    assert_eq!(*to_a[ports + 1], HostMsg::Offers { open: true }, "{to_a:?}");
    // A reconnect gets it again; once off, nobody does.
    let fx = checked(reconnect(&mut r, a, 2));
    assert!(fx.contains(&Effect::SendTo(Target::Peer(a), HostMsg::Offers { open: true })), "{fx:?}");
    assert_eq!(accept(&mut r, false).0, Ok(()));
    let fx = checked(reconnect(&mut r, a, 3));
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Offers { .. }))), "{fx:?}");
    // A kicked identity never does.
    assert_eq!(accept(&mut r, true).0, Ok(()));
    assert_eq!(act(&mut r, HostAction::Kick(a)).0, Ok(()));
    let fx = checked(reconnect(&mut r, a, 4));
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendTo(_, HostMsg::Offers { .. }))), "{fx:?}");
}

#[test]
fn leaving_and_kicks_drop_open_offers_and_keep_taken_ones() {
    for how in ["bye", "disconnect", "kick"] {
        let (mut r, a) = offering_room();
        offer(&mut r, a, 1, 1, 2);
        offer(&mut r, a, 2, 1, 3);
        offer(&mut r, a, 3, 1, 4);
        assert_eq!(act(&mut r, HostAction::TakeOffer(1)).0, Ok(()));
        assert_eq!(act(&mut r, HostAction::SettleOffer { id: 1, taken: true }).0, Ok(()));
        assert_eq!(act(&mut r, HostAction::TakeOffer(2)).0, Ok(()));
        let fx = match how {
            "bye" => r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::Bye }, 5),
            "disconnect" => r.handle(RoomInput::Disconnected { peer: a }, 5),
            _ => r.host_action(HostAction::Kick(a), 5).1,
        };
        let fx = checked(fx);
        let list = list_of(&fx).unwrap_or_else(|| panic!("{how}: {fx:?}"));
        assert_eq!(list.iter().map(|e| (e.id, e.phase)).collect::<Vec<_>>(), [(1, OfferPhase::Taken)], "{how}");
        assert_eq!(r.taking_for(a), None);
    }
}

#[test]
fn the_take_state_machine() {
    let (mut r, a) = offering_room();
    offer(&mut r, a, 1, 2, 2);
    offer(&mut r, a, 2, 1, 3);
    assert_eq!(act(&mut r, HostAction::TakeOffer(9)).0, Err(HostActionError::NoSuchOffer));
    assert_eq!(act(&mut r, HostAction::SettleOffer { id: 1, taken: true }).0, Err(HostActionError::OfferNotOpen));
    let (res, fx) = act(&mut r, HostAction::TakeOffer(1));
    assert_eq!(res, Ok(()));
    assert_eq!(states_to(&fx, a), [(1, OfferState::Take)]);
    assert_eq!(list_of(&fx).unwrap()[0].phase, OfferPhase::Taking);
    assert_eq!(r.taking_for(a).map(|e| e.id), Some(1));
    assert_eq!(r.taking_for(pid(2)), None);
    // One take at a time in the room; a taking offer isn't open.
    assert_eq!(act(&mut r, HostAction::TakeOffer(2)).0, Err(HostActionError::OfferBusy));
    assert_eq!(act(&mut r, HostAction::TakeOffer(1)).0, Err(HostActionError::OfferNotOpen));
    // Failures: open again twice, then dropped.
    for round in 1..=OFFER_TAKES_MAX {
        if round > 1 {
            assert_eq!(act(&mut r, HostAction::TakeOffer(1)).0, Ok(()));
        }
        let (res, fx) = act(&mut r, HostAction::SettleOffer { id: 1, taken: false });
        assert_eq!(res, Ok(()));
        if round < OFFER_TAKES_MAX {
            assert_eq!(states_to(&fx, a), [(1, OfferState::Failed)], "{round}");
            let e = list_of(&fx).unwrap()[0];
            assert_eq!((e.phase, e.fails), (OfferPhase::Open, round));
        } else {
            assert_eq!(states_to(&fx, a), [(1, OfferState::Dropped)], "the third failure drops it");
            assert_eq!(list_of(&fx).unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [2]);
        }
    }
    // A taken one.
    assert_eq!(act(&mut r, HostAction::TakeOffer(2)).0, Ok(()));
    let (res, fx) = act(&mut r, HostAction::SettleOffer { id: 2, taken: true });
    assert_eq!(res, Ok(()));
    assert_eq!(states_to(&fx, a), [(2, OfferState::Taken)]);
    assert_eq!(act(&mut r, HostAction::TakeOffer(2)).0, Err(HostActionError::OfferNotOpen));
    // Turning offers off keeps it.
    let (_, fx) = accept(&mut r, false);
    assert!(states_to(&fx, a).is_empty(), "{fx:?}");
    assert_eq!(r.offers().iter().map(|e| (e.id, e.phase)).collect::<Vec<_>>(), [(2, OfferPhase::Taken)]);
    assert_eq!(act(&mut r, HostAction::DropOffer(2)).0, Ok(()));
    assert_eq!(act(&mut r, HostAction::DropOffer(2)).0, Err(HostActionError::NoSuchOffer));
}

#[test]
fn off_and_withdraw_during_a_take_drop_it() {
    let (mut r, a) = offering_room();
    offer(&mut r, a, 1, 1, 2);
    offer(&mut r, a, 2, 1, 3);
    assert_eq!(act(&mut r, HostAction::TakeOffer(1)).0, Ok(()));
    let fx = checked(r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::OfferWithdraw { n: 1 } }, 4));
    assert_eq!(states_to(&fx, a), [(1, OfferState::Dropped)]);
    assert_eq!(r.taking_for(a), None);
    assert_eq!(act(&mut r, HostAction::SettleOffer { id: 1, taken: true }).0, Err(HostActionError::NoSuchOffer));
    // Withdrawing what isn't there says nothing.
    let fx = checked(r.handle(RoomInput::Guest { peer: a, msg: GuestMsg::OfferWithdraw { n: 42 } }, 4));
    assert_eq!(fx, vec![]);
    assert_eq!(act(&mut r, HostAction::TakeOffer(2)).0, Ok(()));
    let (_, fx) = accept(&mut r, false);
    assert_eq!(states_to(&fx, a), [(2, OfferState::Dropped)]);
    assert!(fx.contains(&Effect::Broadcast(HostMsg::Offers { open: false })));
    assert!(r.offers().is_empty());
    // A drop of a taking entry tells its owner.
    assert_eq!(accept(&mut r, true).0, Ok(()));
    offer(&mut r, a, 3, 1, 100_000);
    let id = r.offers()[0].id;
    assert_eq!(id, 3, "ids are never reused");
    assert_eq!(act(&mut r, HostAction::TakeOffer(id)).0, Ok(()));
    let (_, fx) = act(&mut r, HostAction::DropOffer(id));
    assert_eq!(states_to(&fx, a), [(3, OfferState::Dropped)]);
}

#[test]
fn another_instance_of_one_identity_has_its_own_numbers_but_shares_the_caps() {
    let (mut r, a) = offering_room();
    // A second instance of alice's identity.
    let a2 = pid(7);
    r.handle(RoomInput::Connected { peer: a2 }, 2);
    let fx = r.handle(RoomInput::Guest { peer: a2, msg: hello_as(&key_of(a), Kind::Person, a2, "alice", None) }, 2);
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })), "{fx:?}");
    let mut now = 10;
    for n in 1..=2 {
        now += OFFER_RATE_EVERY_MS;
        assert_eq!(states_to(&offer(&mut r, a, n, 1, now), a), [(n, OfferState::Listed)]);
        now += OFFER_RATE_EVERY_MS;
        assert_eq!(states_to(&offer(&mut r, a2, n, 1, now), a2), [(n, OfferState::Listed)]);
    }
    now += OFFER_RATE_EVERY_MS;
    let fx = offer(&mut r, a2, 3, 1, now);
    assert_eq!(states_to(&fx, a2), [(3, OfferState::Refused(OfferRefusal::TooMany))]);
    // A take goes to the instance that offered.
    let id = r.offers().iter().find(|e| e.peer == a2).unwrap().id;
    let (_, fx) = act(&mut r, HostAction::TakeOffer(id));
    assert_eq!(states_to(&fx, a2), [(1, OfferState::Take)]);
    assert!(states_to(&fx, a).is_empty());
}
