//! Unit tests for the `Room` state machine.

use super::*;

const HOST: PeerId = PeerId([0xff; 32]);
const GRID: GridSize = GridSize { rows: 24, cols: 80 };

fn pid(b: u8) -> PeerId {
    PeerId([b; 32])
}

fn cfg() -> RoomConfig {
    RoomConfig {
        room_name: "room".into(),
        host: HOST,
        host_name: "hosty".into(),
        secret: Some([9; 16]),
        allowlist: None,
        autosend: true,
    }
}

fn room() -> Room {
    Room::new(cfg(), GRID)
}

fn hello(name: &str) -> GuestMsg {
    GuestMsg::Hello { proto: PROTO_VERSION, name: name.into(), secret: Some([9; 16]) }
}

fn join(r: &mut Room, p: PeerId, name: &str) -> Vec<Effect> {
    assert!(r.handle(RoomInput::Connected { peer: p }, 0).is_empty());
    r.handle(RoomInput::Guest { peer: p, msg: hello(name) }, 1)
}

fn say(r: &mut Room, p: PeerId, text: &str) -> Vec<Effect> {
    r.handle(RoomInput::Guest { peer: p, msg: GuestMsg::Chat { client_ref: 0, text: text.into() } }, 10)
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

fn delivers(fx: &[Effect]) -> Vec<AgentMessage> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Deliver(m) => Some(m.clone()),
            _ => None,
        })
        .collect()
}

fn agent_status(e: &ChatEntry) -> (MsgId, DeliveryStatus) {
    match &e.kind {
        ChatKind::ToAgent { id, status } => (*id, status.clone()),
        k => panic!("not ToAgent: {k:?}"),
    }
}

fn denied(fx: &[Effect], p: PeerId) -> String {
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
        Member { peer: HOST, name: "hosty".into(), role: Role::Host, muted: false },
        Member { peer: a, name: "alice".into(), role: Role::Guest, muted: false },
    ];
    assert_eq!(fx.len(), 6, "{fx:?}");
    assert_eq!(
        fx[0],
        Effect::SendTo(
            Target::Peer(a),
            HostMsg::Welcome { proto: PROTO_VERSION, you: a, host: HOST, room_name: "room".into(), grid: GRID }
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
    assert_eq!(fx[2], Effect::SendTo(Target::Peer(a), HostMsg::Presence(members.clone())));
    assert_eq!(fx[3], Effect::Broadcast(HostMsg::Presence(members.clone())));
    let c = chats(&fx);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].kind, ChatKind::System);
    assert_eq!(c[0].from, None);
    assert!(c[0].text.contains("alice") && c[0].text.contains("joined"));
    assert_eq!(fx[5], Effect::SendSnapshot(a));
    assert_eq!(r.members(), members);
}

#[test]
fn welcome_uses_latest_grid() {
    let mut r = room();
    let g = GridSize { rows: 50, cols: 132 };
    r.handle(RoomInput::GridChanged(g), 0);
    let fx = join(&mut r, pid(1), "a");
    assert!(matches!(&fx[0], Effect::SendTo(_, HostMsg::Welcome { grid, .. }) if *grid == g));
}

#[test]
fn deny_bad_proto() {
    let mut r = room();
    let p = pid(1);
    r.handle(RoomInput::Connected { peer: p }, 0);
    let fx = r.handle(
        RoomInput::Guest { peer: p, msg: GuestMsg::Hello { proto: PROTO_VERSION + 1, name: "x".into(), secret: Some([9; 16]) } },
        0,
    );
    assert!(denied(&fx, p).contains("protocol"));
    assert_eq!(r.members().len(), 1);
}

#[test]
fn deny_bad_or_missing_secret() {
    let mut r = room();
    for (b, secret) in [(1u8, Some([8; 16])), (2, None)] {
        let p = pid(b);
        r.handle(RoomInput::Connected { peer: p }, 0);
        let fx = r.handle(RoomInput::Guest { peer: p, msg: GuestMsg::Hello { proto: PROTO_VERSION, name: "x".into(), secret } }, 0);
        assert!(denied(&fx, p).contains("secret"));
    }
    assert_eq!(r.members().len(), 1);
}

#[test]
fn no_secret_room_accepts_any_secret() {
    let mut c = cfg();
    c.secret = None;
    let mut r = Room::new(c, GRID);
    let fx = join(&mut r, pid(1), "a");
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
}

#[test]
fn deny_not_allowlisted() {
    let mut c = cfg();
    c.allowlist = Some([pid(1)].into_iter().collect());
    let mut r = Room::new(c, GRID);
    let fx = join(&mut r, pid(1), "ok");
    assert!(matches!(fx[0], Effect::SendTo(_, HostMsg::Welcome { .. })));
    let fx = join(&mut r, pid(2), "nope");
    assert!(denied(&fx, pid(2)).contains("allowlist"));
    assert_eq!(r.members().len(), 2);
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
    for msg in [GuestMsg::Chat { client_ref: 0, text: "hi".into() }, GuestMsg::Bye] {
        r.handle(RoomInput::Connected { peer: p }, 0);
        let fx = r.handle(RoomInput::Guest { peer: p, msg }, 0);
        assert_eq!(fx, vec![Effect::Disconnect(p)]);
    }
    // And a frame from a never-connected peer.
    let fx = say(&mut r, pid(7), "hi");
    assert_eq!(fx, vec![Effect::Disconnect(pid(7))]);
    // After disconnect-for-violation, a Hello on the dead connection is also refused.
    let fx = r.handle(RoomInput::Guest { peer: p, msg: hello("x") }, 0);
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
    assert_eq!(m[2].name, "e [31mvil name");
    assert_eq!(m[3].name.chars().count(), MAX_NAME_CHARS);
}

#[test]
fn name_collisions_allowed() {
    let mut r = room();
    join(&mut r, pid(1), "sam");
    join(&mut r, pid(2), "sam");
    let m = r.members();
    assert_eq!(m.len(), 3);
    assert_eq!(m[1].name, "sam");
    assert_eq!(m[2].name, "sam");
}

#[test]
fn hello_twice_resends_state_without_join_line() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let fx = r.handle(RoomInput::Guest { peer: a, msg: hello("alice2") }, 2);
    assert!(chats(&fx).is_empty());
    assert!(matches!(fx[0], Effect::SendTo(Target::Peer(_), HostMsg::Welcome { .. })));
    assert!(fx.contains(&Effect::SendSnapshot(a)));
    assert!(fx.iter().any(|e| matches!(e, Effect::Broadcast(HostMsg::Presence(_)))));
    assert_eq!(r.members()[1].name, "alice2");
    assert_eq!(r.members().len(), 2);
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
    assert_eq!(c.text, "red[31m text");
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

// ---- @claude ---------------------------------------------------------------

#[test]
fn agent_parsing() {
    assert_eq!(parse_agent("@claude hi"), Some("hi"));
    assert_eq!(parse_agent("@Claude   hi there "), Some("hi there"));
    assert_eq!(parse_agent("@CLAUDE\tdo it"), Some("do it"));
    assert_eq!(parse_agent("@claude"), Some(""));
    assert_eq!(parse_agent("@claudette hi"), None);
    assert_eq!(parse_agent("@claude, hi"), None);
    assert_eq!(parse_agent("hey @claude hi"), None);
    assert_eq!(parse_agent("@cl"), None);
    assert_eq!(parse_agent("@clé"), None); // non-ASCII boundary must not panic
}

#[test]
fn agent_autosend_on_delivers() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let fx = say(&mut r, a, "@Claude add a cache");
    let c = chats(&fx);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].text, "@Claude add a cache");
    assert_eq!(agent_status(&c[0]), (1, DeliveryStatus::Sent));
    let d = delivers(&fx);
    assert_eq!(d, vec![AgentMessage { id: 1, from: a, from_name: "alice".into(), text: "add a cache".into() }]);
    assert_eq!(d[0].labeled(), format!("[coroh] alice ({}): add a cache", a.short()));
    // Broadcast before Deliver.
    assert!(matches!(fx[0], Effect::Broadcast(HostMsg::Chat(_))));
    assert!(matches!(fx[1], Effect::Deliver(_)));
    // Ids increase; host can address claude too.
    let fx = host(&mut r, "@claude second");
    assert_eq!(delivers(&fx)[0].id, 2);
    assert_eq!(delivers(&fx)[0].from, HOST);
}

#[test]
fn claudette_is_human_chat() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let fx = say(&mut r, a, "@claudette hi");
    assert_eq!(chats(&fx)[0].kind, ChatKind::Human);
    assert!(delivers(&fx).is_empty());
}

#[test]
fn bare_claude_is_usage_notice() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let n = r.chat_log().len();
    let fx = say(&mut r, a, "@claude   ");
    assert_eq!(notices(&fx, Target::Peer(a)).len(), 1);
    assert_eq!(fx.len(), 1);
    assert_eq!(r.chat_log().len(), n);
    // No id consumed.
    assert_eq!(delivers(&say(&mut r, a, "@claude x"))[0].id, 1);
}

#[test]
fn autosend_off_then_approve_and_deny() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    let fx = host(&mut r, "/autosend off");
    assert_eq!(chats(&fx)[0].kind, ChatKind::System);
    assert!(!r.autosend());

    let fx = say(&mut r, a, "@claude one");
    assert_eq!(agent_status(&chats(&fx)[0]), (1, DeliveryStatus::AwaitingApproval));
    assert!(delivers(&fx).is_empty());
    assert_eq!(notices(&fx, Target::Host).len(), 1);
    say(&mut r, a, "@claude two");

    let fx = host(&mut r, "/approve 1");
    assert_eq!(
        fx,
        vec![
            Effect::Broadcast(HostMsg::Delivery { id: 1, status: DeliveryStatus::Sent }),
            Effect::Deliver(AgentMessage { id: 1, from: a, from_name: "alice".into(), text: "one".into() }),
        ]
    );
    let fx = host(&mut r, "/deny #2 off topic please");
    assert_eq!(
        fx,
        vec![Effect::Broadcast(HostMsg::Delivery { id: 2, status: DeliveryStatus::Rejected { reason: "off topic please".into() } })]
    );
    // Second approve / approve after deny → Notice only.
    for cmd in ["/approve 1", "/approve 2", "/deny 1"] {
        let fx = host(&mut r, cmd);
        assert_eq!(notices(&fx, Target::Host).len(), 1, "{cmd}");
        assert_eq!(fx.len(), 1);
    }
    // Unknown and malformed ids.
    assert!(notices(&host(&mut r, "/approve 99"), Target::Host)[0].contains("99"));
    assert!(notices(&host(&mut r, "/approve abc"), Target::Host)[0].contains("usage"));
    // Default deny reason.
    say(&mut r, a, "@claude three");
    let fx = host(&mut r, "/deny 3");
    assert_eq!(fx, vec![Effect::Broadcast(HostMsg::Delivery { id: 3, status: DeliveryStatus::Rejected { reason: "denied by host".into() } })]);
}

#[test]
fn autosend_toggle_details() {
    let mut r = room();
    assert!(r.autosend());
    assert!(notices(&host(&mut r, "/autosend"), Target::Host)[0].contains("on"));
    let fx = host(&mut r, "/autosend on");
    assert!(chats(&fx).is_empty());
    assert!(notices(&fx, Target::Host)[0].contains("already"));
    assert!(notices(&host(&mut r, "/autosend maybe"), Target::Host)[0].contains("usage"));
    host(&mut r, "/AUTOSEND OFF");
    assert!(!r.autosend());
    // Turning it back on doesn't flush held messages.
    host(&mut r, "@claude held");
    let fx = host(&mut r, "/autosend on");
    assert!(delivers(&fx).is_empty());
    assert!(r.autosend());
    assert_eq!(delivers(&host(&mut r, "/approve 1")).len(), 1);
}

// ---- mute ------------------------------------------------------------------

#[test]
fn mute_semantics() {
    let mut r = room();
    let (a, b) = (pid(1), pid(2));
    join(&mut r, a, "alice");
    join(&mut r, b, "bob");
    let fx = host(&mut r, "/mute Alice");
    let c = chats(&fx);
    assert_eq!(c[0].kind, ChatKind::System);
    assert!(c[0].text.contains("muted"));
    let pres = fx.iter().find_map(|e| match e {
        Effect::Broadcast(HostMsg::Presence(m)) => Some(m.clone()),
        _ => None,
    });
    assert!(pres.unwrap()[1].muted);

    // Human chat dropped with a Notice only to the sender.
    let n = r.chat_log().len();
    let fx = say(&mut r, a, "can you hear me");
    assert_eq!(fx.len(), 1);
    assert_eq!(notices(&fx, Target::Peer(a)).len(), 1);
    assert_eq!(r.chat_log().len(), n);

    // @claude lines logged as Rejected{muted}, never delivered.
    let fx = say(&mut r, a, "@claude rm -rf");
    assert_eq!(agent_status(&chats(&fx)[0]), (1, DeliveryStatus::Rejected { reason: "muted".into() }));
    assert!(delivers(&fx).is_empty());
    // Adapter updates can't revive it, nor can /approve.
    assert!(r.handle(RoomInput::DeliveryUpdate { id: 1, status: DeliveryStatus::Delivered }, 0).is_empty());
    assert_eq!(notices(&host(&mut r, "/approve 1"), Target::Host).len(), 1);

    // Others unaffected.
    assert_eq!(chats(&say(&mut r, b, "hi")).len(), 1);
    // /who still works for muted user.
    assert!(notices(&say(&mut r, a, "/who"), Target::Peer(a))[0].contains("muted"));

    // Double mute → Notice.
    assert!(notices(&host(&mut r, "/mute alice"), Target::Host)[0].contains("already"));

    // Mute persists across rejoin.
    r.handle(RoomInput::Disconnected { peer: a }, 0);
    join(&mut r, a, "alice");
    assert!(r.members()[2].muted);

    // Unmute.
    let fx = host(&mut r, "/unmute alice");
    assert!(chats(&fx)[0].text.contains("unmuted"));
    assert!(!r.members().iter().any(|m| m.muted));
    assert_eq!(chats(&say(&mut r, a, "back")).len(), 1);
    assert!(notices(&host(&mut r, "/unmute alice"), Target::Host)[0].contains("not muted"));
}

#[test]
fn host_never_muted_or_kicked() {
    let mut r = room();
    join(&mut r, pid(1), "alice");
    for cmd in ["/mute hosty", "/kick hosty", &format!("/mute {}", hex::encode(HOST.0))] {
        let fx = host(&mut r, cmd);
        assert_eq!(fx.len(), 1, "{cmd}");
        assert!(notices(&fx, Target::Host)[0].contains("host"), "{cmd}");
    }
    assert_eq!(r.members().len(), 2);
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
    let (p1, p2) = (PeerId(p1), PeerId(p2));
    join(&mut r, p1, "sam");
    join(&mut r, p2, "sam");

    // Ambiguous by name → Notice listing both.
    let n = notices(&host(&mut r, "/mute SAM"), Target::Host);
    assert!(n[0].contains("ambiguous") && n[0].contains(&p1.short()) && n[0].contains(&p2.short()), "{n:?}");
    // Ambiguous prefix.
    assert!(notices(&host(&mut r, "/mute ab"), Target::Host)[0].contains("ambiguous"));
    // Unique prefix (case-insensitive hex).
    let fx = host(&mut r, "/mute AB22");
    assert!(chats(&fx)[0].text.contains(&p2.short()));
    assert!(r.members()[2].muted && !r.members()[1].muted);
    // Not found.
    assert!(notices(&host(&mut r, "/mute zed"), Target::Host)[0].contains("no member"));
    assert!(notices(&host(&mut r, "/mute cd"), Target::Host)[0].contains("no member"));
    // Missing arg.
    assert!(notices(&host(&mut r, "/mute"), Target::Host)[0].contains("usage"));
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
    say(&mut r, a, "@claude x");
    let log_len = r.chat_log().len();
    for cmd in ["/autosend off", "/mute bob", "/unmute bob", "/kick bob", "/approve 1", "/deny 1 no"] {
        let fx = say(&mut r, a, cmd);
        assert_eq!(fx.len(), 1, "{cmd}");
        assert!(notices(&fx, Target::Peer(a))[0].contains("host only"), "{cmd}");
    }
    assert!(r.autosend());
    assert_eq!(r.members().len(), 3);
    assert!(!r.members()[2].muted);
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

// ---- delivery status ---------------------------------------------------------

#[test]
fn delivery_updates_and_late_joiner_history() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    say(&mut r, a, "@claude go");
    let up = |r: &mut Room, s: DeliveryStatus| r.handle(RoomInput::DeliveryUpdate { id: 1, status: s }, 20);

    assert_eq!(up(&mut r, DeliveryStatus::Delivered), vec![Effect::Broadcast(HostMsg::Delivery { id: 1, status: DeliveryStatus::Delivered })]);
    // Duplicate / regression ignored.
    assert!(up(&mut r, DeliveryStatus::Delivered).is_empty());
    assert!(up(&mut r, DeliveryStatus::Sent).is_empty());
    assert!(up(&mut r, DeliveryStatus::AwaitingApproval).is_empty());
    assert_eq!(up(&mut r, DeliveryStatus::Seen).len(), 1);
    // Terminal.
    assert!(up(&mut r, DeliveryStatus::Delivered).is_empty());
    assert!(up(&mut r, DeliveryStatus::Failed { reason: "x".into() }).is_empty());
    // Unknown id.
    assert!(r.handle(RoomInput::DeliveryUpdate { id: 42, status: DeliveryStatus::Seen }, 0).is_empty());

    // Late joiner sees the latest status in history.
    let fx = join(&mut r, pid(2), "bob");
    let hist = fx
        .iter()
        .find_map(|e| match e {
            Effect::SendTo(_, HostMsg::ChatHistory(h)) => Some(h.clone()),
            _ => None,
        })
        .unwrap();
    let e = hist.iter().find(|e| matches!(e.kind, ChatKind::ToAgent { .. })).unwrap();
    assert_eq!(agent_status(e), (1, DeliveryStatus::Seen));
    // History is ascending by seq.
    assert!(hist.windows(2).all(|w| w[0].seq < w[1].seq));
}

#[test]
fn delivery_failure_and_skip_ahead() {
    let mut r = room();
    host(&mut r, "@claude a");
    host(&mut r, "@claude b");
    let fx = r.handle(RoomInput::DeliveryUpdate { id: 1, status: DeliveryStatus::Failed { reason: "no socket".into() } }, 0);
    assert_eq!(fx.len(), 1);
    assert_eq!(agent_status(&r.chat_log()[0]).1, DeliveryStatus::Failed { reason: "no socket".into() });
    // Sent → Seen directly is allowed.
    assert_eq!(r.handle(RoomInput::DeliveryUpdate { id: 2, status: DeliveryStatus::Seen }, 0).len(), 1);
}

#[test]
fn awaiting_message_ignores_adapter_updates() {
    let mut r = room();
    host(&mut r, "/autosend off");
    host(&mut r, "@claude wait");
    let id = agent_status(r.chat_log().last().unwrap()).0;
    assert!(r.handle(RoomInput::DeliveryUpdate { id, status: DeliveryStatus::Delivered }, 0).is_empty());
    assert_eq!(agent_status(r.chat_log().last().unwrap()).1, DeliveryStatus::AwaitingApproval);
}

#[test]
fn approve_after_sender_left_still_delivers() {
    let mut r = room();
    let a = pid(1);
    join(&mut r, a, "alice");
    host(&mut r, "/autosend off");
    say(&mut r, a, "@claude later");
    r.handle(RoomInput::Disconnected { peer: a }, 0);
    let fx = host(&mut r, "/approve 1");
    assert_eq!(delivers(&fx)[0].from_name, "alice");
}
