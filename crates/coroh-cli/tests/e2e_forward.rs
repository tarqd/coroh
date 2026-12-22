//! Shared ports in the real Claude Code, end to end (Phase 4, checkpoint
//! P4-12): two Claude Codes, each in its own PTY against its own mock
//! Messages API, with its own ClaudeHome, coroh config and runtime dir,
//! `--plugin-dir plugin/coroh`, `COROH_BIN` pointing at this build (trusted
//! by `/coroh trust`) and `COROH_NO_RELAY=1` (loopback iroh).
//!
//! A test HTTP server on the host's side (127.0.0.1, an OS-assigned port P)
//! answers every request with a body holding a marker; the guest's requests
//! carry another marker.
//!
//! 1. The host types `/coroh share`, then `/coroh forward P`: Claude Code's
//!    dialog asks, and Enter on its first option shares the port.
//! 2. The guest types `/coroh join <ticket>`; the host's join dialog
//!    says admitting also gives the guest port P; the host types the
//!    pairing code into its pane.
//! 3. The guest's pane offers P with an Open naming the local port it will
//!    take (another number here: the host's server holds P on this machine);
//!    the guest presses it. The test fetches the guest's local port and gets
//!    the body; the host's server got the guest's marker.
//! 4. One connection held open through the guest's port, then `/coroh
//!    forward off`: the held connection is cut on both machines, and the
//!    guest's port refuses new connections.
//! 5. The rejoin: the host types `/coroh forward P` again and dismisses the
//!    dialog, which shares nothing, then presses `Share port P` in the pane's
//!    Ports section, twice; the guest's daemon is killed
//!    (no word to the host) and the guest types `/coroh join <ticket>`
//!    again. The host lets that identity in without a press, so the pane
//!    has no Open, only the fixed "leave and join again" line, and state's
//!    `can_open_ports` is false; the token alone gets 403 `join_key`; and a
//!    daemon of the same identity started with a key of its own (what the
//!    guest's own Claude could do with the token and the binary) gets 403
//!    `rejoin`.
//!
//! Then what the daemons showed of ports is checked: every `ports` feed
//! event of the host's daemon and of the three guest daemons, the host's
//! `port_open` notices, the `ports` of its join requests and its `ports`
//! exposure, and the last state of each of the four daemons (the first
//! guest daemon's just before it is killed) carry numbers, counts, fixed
//! codes and `<host8>` only. And every recorded request of both mocks is
//! scanned: neither marker appears anywhere, the guest's local port number
//! nowhere, and the host's port number only in the host's own `/coroh
//! forward <port>` command arguments; nor is either dialog's question (the
//! port's, and the one the host's `/coroh stop` raises at the end). On a failure the requests are written
//! to `$COROH_E2E_ARTIFACTS` (else the temp dir).
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`).

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coroh_testkit::claude::{self, ClaudeHome};
use coroh_testkit::mock::{MockApi, Reply, Request};
use coroh_testkit::{Screen, Term, dialog, emu, norm, uds};
use portable_pty::CommandBuilder;
use serde_json::{Value, json};
use tempfile::TempDir;

const COROH: &str = env!("CARGO_BIN_EXE_coroh");
/// Generous: a cold Claude Code start and iroh dials on a slow CI machine.
const T: Duration = Duration::from_secs(60);
/// How long a cut may take to show on this machine: the host's `Ports`
/// frame crosses loopback iroh, then the guest closes its listener.
const CUT: Duration = Duration::from_secs(5);
const MOCK_REPLY: &str = "MOCK-REPLY-E2E";
const SIZE: (u16, u16) = (160, 50);
/// The guest pane's line when this join can't open a port (guestports.ts PORTS_REJOIN).
const PORTS_REJOIN: &str = "To open a port, leave the room and join again; the host must admit you.";
/// The guest daemon's fixed codes and sentences for a port's last failure
/// (`forward_guest::Reason`).
const LAST_ERRORS: [(&str, &str); 14] = [
    ("refused", "the host refused the connection"),
    ("not_shared", "the host doesn't share this port"),
    ("busy", "the host has too many forwarded connections open; try again shortly"),
    ("rate", "connections opened too fast for the host; try again shortly"),
    ("revoked", "the host stopped sharing this port, or the room ended"),
    ("bad_request", "the host refused the request as malformed"),
    ("timeout", "the host's time limit for the connection ran out"),
    ("host_connect", "the host's server on this port isn't answering"),
    ("other", "the host ended the connection"),
    ("connection", "the connection to the host is gone"),
    ("bad_answer", "the host answered something unexpected"),
    ("no_answer", "the host didn't answer in time"),
    ("paced", "too many connections opened at once here; try again shortly"),
    ("full", "too many forwarded connections are open here"),
];

#[test]
fn a_guest_opens_the_hosts_port_and_no_forwarded_byte_reaches_a_model() {
    let Some(bin) = claude::require() else { return };
    eprintln!("Claude Code: {}", claude_version(&bin));
    let tag = format!("{:08X}", rand::random::<u32>());
    let body_marker = format!("MARKER-HBODY-{tag}");
    let req_marker = format!("MARKER-GREQ-{tag}");
    let hold_marker = format!("MARKER-GHOLD-{tag}");
    let host_prompt = format!("HOSTPROMPT-{tag}");
    let guest_prompt = format!("GUESTPROMPT-{tag}");
    let guest_after = format!("GUESTAFTER-{tag}");

    // The host's server: on 127.0.0.1 only, an OS-assigned number.
    let server = DevServer::start(&format!("<html><body>{body_marker}</body></html>\n"));
    let port = server.port;
    assert!(port >= 1024, "an OS-assigned port: {port}");

    let host = Person::new("hana");
    let guest = Person::new("gus");
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let mut ht = launch(&bin, &host_home, &host, "e2e-fwd-host");
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-fwd-guest");

    // 1. Host: share, then `/coroh forward P` and a yes.
    let (h, ticket) = trust_and_share(&mut ht, &host);
    share_port(&mut ht, &h, port, "1");

    // 2. Guest: join; the host's join dialog names the port; the host
    // types the pairing code into its pane.
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(&mut gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g1 = guest.daemon();
    let st = g1.wait_state(&mut gt, "pending", |v| v["state"] == "pending");
    let code = st["join"]["code"].as_str().unwrap().to_owned();
    ht.wait_text(&format!("{} wants to join", guest.name), T);
    let s = ht.wait_until("the join dialog naming the port", T, |s| {
        squeezed(s).contains(&squeeze(&format!("admitting also gives them your port {port}")))
    });
    snap("2-host-join-request", &s);
    let hst = h.get("/v1/state").json();
    assert_eq!(hst["requests"][0]["ports"], json!([port]), "the waiting guest's request names the port: {hst}");
    enter_code(&mut ht, &code);
    let st = g1.wait_state(&mut gt, "joined with port P offered", |v| v["state"] == "joined" && offered(v) == vec![port]);
    assert_eq!(st["can_open_ports"], true, "a join the host person admitted: {st}");
    let host_identity = st["host"]["identity"].as_str().expect("the host's identity").to_owned();
    let host8 = host_identity[..8].to_owned();
    to_composer(&mut ht);
    // The admitted notice names the port.
    let hst = h.wait_state(&mut ht, "the admitted exposure", |v| exposure_text(v, "admitted").is_some());
    let admitted = exposure_text(&hst, "admitted").unwrap();
    assert!(admitted.ends_with(&format!("and your local port {port}")), "the admitted notice: {admitted:?}");

    // 3. The guest's pane offers P with an Open naming the port it takes:
    // another number, since the host's server holds P on this machine. The
    // Ports section is in the Room view.
    click_text(&mut gt, "[ Room ]");
    let s = gt.wait_until("the guest's Ports section", T, |s| {
        squeezed(s).contains(&squeeze(&format!("{port}: offered by the host, not open here"))) && s.contains("[ Open on")
    });
    snap("3-guest-offered", &s);
    let st = g1.get("/v1/state").json();
    let p0 = &st["ports"][0];
    assert_eq!((p0["opened"].as_bool(), p0["links"].is_null()), (Some(false), true), "offered, not open: {st}");
    assert!(p0["local"] != json!(port), "the host's number while its server holds it here: {st}");
    assert!(squeezed(&s).contains(&squeeze("Open on another port")), "the Open names another port:\n{s}");
    // The press alone must reach nothing on the host's server.
    let before_press = server.accepts();
    let at = s.locate("[ Open on").unwrap();
    gt.click((at.0, at.1 + 2));
    let st = g1.wait_state(&mut gt, "port P open here", |v| v["ports"][0]["opened"] == true);
    let p0 = st["ports"][0].clone();
    let local = u16::try_from(p0["local"].as_u64().expect("a local number")).unwrap();
    assert!(local >= 1024 && local != port, "the local number: {p0}");
    let v6 = p0["loopback"] == "both";
    assert!(v6 || p0["loopback"] == "127.0.0.1", "{p0}");
    assert_eq!(p0["links"]["named"], format!("http://{port}.{host8}.coroh.localhost:{local}/"), "{p0}");
    let plain = if v6 { format!("http://localhost:{local}/") } else { format!("http://127.0.0.1:{local}/") };
    assert_eq!(p0["links"]["plain"], plain, "{p0}");
    let s = gt.wait_until("the open port in the pane", T, |s| squeezed(s).contains(&squeeze(&format!("open here on port {local}"))));
    snap("3-guest-open", &s);
    assert_eq!(server.accepts(), before_press, "the press alone reached the host's server");

    // The fetch: the body comes back; the host's server got the guest's marker.
    let reply = fetch(local, &req_marker);
    assert!(reply.starts_with("HTTP/1.0 200 OK"), "the reply through the guest's port: {reply:?}");
    assert!(reply.contains(&body_marker), "the host's body through the guest's port: {reply:?}");
    assert!(server.saw(&req_marker), "the host's server never got the guest's request");
    if v6 {
        // Both families are bound on the guest's number.
        let reply = fetch_at(SocketAddr::from((Ipv6Addr::LOCALHOST, local)), &req_marker);
        assert!(reply.contains(&body_marker), "the body through [::1]:{local}: {reply:?}");
    }
    let hst = h.wait_state(&mut ht, "the host's counts", |v| v["ports"][0]["bytes_out"].as_u64() > Some(0));
    assert_eq!(hst["ports"][0]["address"], "127.0.0.1", "{hst}");
    assert_eq!(hst["ports"][0]["listening"], true, "{hst}");

    // 4. One connection held open through the guest's port (a request not
    // finished, so the server waits), then `/coroh forward off`.
    let mut held = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, local)), CUT).expect("connect to the guest's port");
    held.write_all(format!("GET /{hold_marker} HTTP/1.1\r\nHost: localhost\r\n").as_bytes()).unwrap();
    let held_at = server.wait_for(&hold_marker, T).expect("the held connection never reached the host's server");
    assert!(!server.closed(held_at), "the held connection closed before the stop");
    // Still accepting: the refusal below is the stop's.
    assert!(!refused(SocketAddr::from((Ipv4Addr::LOCALHOST, local))), "the guest's port refused before the stop");
    to_composer(&mut ht);
    let t0 = Instant::now();
    type_line(&mut ht, "/coroh forward off");
    ht.wait_until("the stop answer", T, |s| squeezed(s).contains("noportissharednow"));
    // The stop's answer is drawn once the daemon has stopped the port: the
    // bound is counted from there, not from the typing.
    let t1 = Instant::now();
    let cut_client = closed_within(&mut held, T).unwrap_or_else(|| ht.fail("the held connection was not cut on the guest's side"));
    let cut_server = server.wait_closed(held_at, T).unwrap_or_else(|| ht.fail("the held connection was not cut on the host's side"));
    let refused_at = wait_refused(local, v6, T).unwrap_or_else(|| ht.fail("the guest's port still accepts after the stop"));
    eprintln!(
        "after typing the stop: guest's side cut {:?}, host's side cut {:?}, refusal {:?}; the answer drawn at {:?}",
        cut_client - t0,
        cut_server - t0,
        refused_at - t0,
        t1 - t0
    );
    for (what, at) in [("the guest's side cut", cut_client), ("the host's side cut", cut_server), ("the refusal", refused_at)] {
        let late = at.saturating_duration_since(t1);
        assert!(late <= CUT, "{what} came {late:?} after the stop's answer");
    }
    let accepts = server.accepts();
    assert!(refused(SocketAddr::from((Ipv4Addr::LOCALHOST, local))));
    assert_eq!(server.accepts(), accepts, "a connection after the stop reached the host's server");
    let hst = h.get("/v1/state").json();
    assert_eq!(hst["ports"], json!([]), "{hst}");
    assert!(exposure_text(&hst, "ports").is_none(), "the ports exposure outlived the last port: {hst}");
    g1.wait_state(&mut gt, "nothing offered", |v| v["ports"] == json!([]));
    snap("4-guest-after-stop", &gt.screen());

    // The guest's own prompt, while joined (its requests are scanned).
    to_composer(&mut gt);
    type_line(&mut gt, &format!("please answer {guest_prompt}"));
    guest_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&guest_prompt))
        .unwrap_or_else(|| gt.fail("the guest's prompt never reached its mock"));
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 5. The rejoin. The host shares P again; the guest's daemon dies with
    // no word to the host.
    share_port_from_the_pane(&mut ht, &h, port);
    g1.wait_state(&mut gt, "port P offered again", |v| offered(v) == vec![port]);
    let g1_events = g1.all_events();
    let g1_state = g1.get("/v1/state").json();
    kill9(g1.pid);
    wait_gone(&mut gt, g1.pid);
    // The guest joins again: the host lets the identity it admitted before
    // in straight away, with no pairing code and no press.
    to_composer(&mut gt);
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    let g2 = wait_new_daemon(&mut gt, &guest, g1.pid);
    let st = g2.wait_state(&mut gt, "joined again with P offered", |v| v["state"] == "joined" && offered(v) == vec![port]);
    assert_eq!(st["can_open_ports"], false, "a join the host let in without its press: {st}");
    assert!(g2.all_events().iter().all(|e| !(e["t"] == "join" && e["state"] == "pending")), "no press was asked for");
    // A new room opens on the timeline again.
    click_text(&mut gt, "[ Room ]");
    let s = gt.wait_until("the rejoin line in the guest's pane", T, |s| pane_squeezed(s).contains(&squeeze(PORTS_REJOIN)));
    snap("5-guest-rejoined", &s);
    assert!(!s.contains("[ Open on"), "an Open for a join that can't open a port:\n{s}");
    // The token alone (what any process of the guest's user holds).
    for key in [Value::Null, json!("0".repeat(32))] {
        let r = g2.post("/v1/forward/open", json!({ "port": port, "join_key": key, "local": null }));
        assert_eq!((r.status, r.json()["error"]["code"].clone()), (403, json!("join_key")), "{}", r.text());
    }
    // A daemon of the same identity with a key of its own: refused `rejoin`.
    let own_key = "c1aude0wn0key0000000000000000000";
    let g3 = guest.start_daemon("e2e-fwd-own");
    let r = g3.post("/v1/join", json!({ "ticket": ticket, "no_relay": true, "join_key": own_key }));
    assert_eq!(r.status, 202, "{}", r.text());
    let st = g3.wait_state(&mut gt, "the own daemon joined", |v| v["state"] == "joined" && offered(v) == vec![port]);
    assert_eq!(st["can_open_ports"], false, "{st}");
    for local in [Value::Null, json!(port)] {
        let r = g3.post("/v1/forward/open", json!({ "port": port, "join_key": own_key, "local": local }));
        assert_eq!((r.status, r.json()["error"]["code"].clone()), (403, json!("rejoin")), "{}", r.text());
    }
    assert_eq!(g3.get("/v1/state").json()["ports"][0]["opened"], false);
    assert_eq!(g2.get("/v1/state").json()["ports"][0]["opened"], false);
    let accepts = server.accepts();
    let g3_events = g3.all_events();
    let g3_state = g3.get("/v1/state").json();
    let _ = g3.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g3.pid);
    assert_eq!(server.accepts(), accepts, "a refused open reached the host's server");

    // The last prompts: every command and answer so far is in these
    // requests' history.
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    to_composer(&mut gt);
    type_line(&mut gt, &format!("after the rejoin {guest_after}"));
    guest_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&guest_after))
        .unwrap_or_else(|| gt.fail("the guest's last prompt never reached its mock"));
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    to_composer(&mut ht);
    type_line(&mut ht, &format!("please answer {host_prompt}"));
    host_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&host_prompt))
        .unwrap_or_else(|| ht.fail("the host's prompt never reached its mock"));
    ht.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 6. What the daemons showed of ports: numbers, counts, fixed codes and
    // `<host8>` only.
    let guest_identity = h.get("/v1/state").json()["members"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["name"] == guest.name)
        .map(|m| m["identity"].clone())
        .unwrap_or(Value::Null);
    assert!(guest_identity.is_string(), "the guest's identity among the host's members");
    let mut bad = Vec::new();
    let host_events = h.all_events();
    for e in &host_events {
        check_host_event(e, port, &mut bad);
    }
    for (who, events) in [("guest 1", &g1_events), ("guest 2", &g2.all_events()), ("guest 3", &g3_events)] {
        for e in events.iter().filter(|e| e["t"] == "ports") {
            check_guest_ports_event(e, port, &host8, &mut bad, who);
        }
    }
    assert!(host_events.iter().any(|e| e["t"] == "ports"), "no ports event on the host's feed");
    assert!(g1_events.iter().any(|e| e["t"] == "ports"), "no ports event on the guest's feed");
    let opened_notices: Vec<&Value> = host_events.iter().filter(|e| e["activity"] == "port_open").collect();
    assert!(!opened_notices.is_empty(), "no port_open notice on the host's feed");
    for n in &opened_notices {
        if n["identity"] != guest_identity {
            bad.push(format!("a port_open notice for another identity: {n}"));
        }
    }
    check_host_state(&h.get("/v1/state").json(), port, &mut bad);
    for (who, st) in [("guest 1", g1_state), ("guest 2", g2.get("/v1/state").json()), ("guest 3", g3_state)] {
        check_guest_state(&st, port, &host8, &mut bad, who);
    }
    assert!(bad.is_empty(), "ports fields carrying more than numbers, counts, fixed codes and host8:\n{}", bad.join("\n"));

    // 7. Leaks, over every request of both mocks.
    let (hall, gall) = (host_mock.requests(), guest_mock.requests());
    let mut leaks = Vec::new();
    for (who, all) in [("host", &hall), ("guest", &gall)] {
        for m in [&body_marker, &req_marker, &hold_marker] {
            if let Some(hit) = marker_hit(all, m) {
                leaks.push(format!("{who}: forwarded bytes ({m}): {hit}"));
            }
        }
        for hit in number_hits(all, local) {
            leaks.push(format!("{who}: the guest's local port {local}: {hit}"));
        }
    }
    for hit in number_hits(&gall, port) {
        leaks.push(format!("guest: the host's port {port}: {hit}"));
    }
    let in_args = format!("forward {port}");
    let (args, other): (Vec<_>, Vec<_>) = number_hits(&hall, port).into_iter().partition(|h| h.args.as_deref() == Some(in_args.as_str()));
    for hit in other {
        leaks.push(format!("host: the port {port} outside the host's own command arguments: {hit}"));
    }
    // The scan finds the number where it is allowed to be.
    assert!(!args.is_empty(), "the host's `/coroh forward {port}` arguments are in none of its requests; the scan is blind");
    if !leaks.is_empty() {
        dump_requests("host", &hall);
        dump_requests("guest", &gall);
        let _ = ht.save_transcript();
        let _ = gt.save_transcript();
    }
    assert!(leaks.is_empty(), "reached a model request:\n{}\nrequests: {}", leaks.join("\n"), artifacts_dir().display());
    eprintln!(
        "requests: host {}, guest {}; the port in the host's command arguments {} times",
        hall.len(),
        gall.len(),
        args.len()
    );

    // The host stops: the guest's room ends; both daemons go.
    to_composer(&mut ht);
    dialog::end_session(&mut ht, T);
    wait_gone(&mut ht, h.pid);
    // The next request of the host's Claude has the whole thread before it:
    // the typed lines, and neither dialog's question or answer.
    let host_after = format!("HOSTAFTER-{tag}");
    to_composer(&mut ht);
    type_line(&mut ht, &format!("after the end {host_after}"));
    let last = host_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&host_after))
        .unwrap_or_else(|| ht.fail("the host's prompt after the end never reached its mock"));
    assert!(last.raw.contains(&in_args) && last.raw.contains(&host_prompt), "the request does not hold the thread; the scan is blind");
    for question in [port_question(port).as_str(), dialog::END_QUESTION, "They reach it as if from this machine", "End session", "Keep sharing"] {
        let held = host_mock.requests_containing(question);
        assert!(held.is_empty(), "a dialog's text ({question:?}) reached {} model requests", held.len());
    }
    g2.wait_state(&mut gt, "ended", |v| v["state"] == "ended");
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh stop");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let _ = g2.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g2.pid);
    drop(ht);
    drop(gt);
}

/// The question the port dialog asks, up to the number of guests.
fn port_question(port: u16) -> String {
    format!("Share port {port} (127.0.0.1) with ")
}

/// `/coroh forward <port>`, and the dialog's yes: the host's state lists the port at 127.0.0.1.
fn share_port(t: &mut Term, h: &Daemon, port: u16, step: &str) {
    to_composer(t);
    type_line(t, &format!("/coroh forward {port}"));
    let s = dialog::wait_question(t, &port_question(port), T);
    snap(&format!("{step}-host-dialog"), &s);
    assert_eq!(h.get("/v1/state").json()["ports"], json!([]), "the question alone shared the port");
    dialog::say_yes(t, &port_question(port), T);
    t.wait_until("the share answer", T, |s| squeezed(s).contains(&squeeze(&format!("port {port} is shared:"))));
    port_is_shared(t, h, port);
}

/// The dialog dismissed: nothing is shared, and the pane's Ports section
/// opens and offers it, whose `Share port` shares it on a second press.
fn share_port_from_the_pane(t: &mut Term, h: &Daemon, port: u16) {
    to_composer(t);
    type_line(t, &format!("/coroh forward {port}"));
    dialog::wait_question(t, &port_question(port), T);
    t.send(b"\x1b");
    let s = t.wait_until("the answer to a dismissed dialog", T, |s| squeezed(s).contains(&squeeze(&format!("port {port} was not shared. To share it"))));
    snap("5-host-dismissed", &s);
    assert_eq!(h.get("/v1/state").json()["ports"], json!([]), "a dismissed dialog shared the port");
    assert!(s.contains("! see Room"), "the header does not point at the row:\n{s}");
    let button = format!("[ Share port {port} ]");
    let s = t.wait_until("the row in the Ports section", T, |s| s.contains("not shared yet") && s.contains(&button));
    snap("5-host-row", &s);
    let at = s.locate(&button).unwrap();
    t.click((at.0, at.1 + 2));
    let button = format!("[ Share port {port} now ]");
    let s = t.wait_text(&button, T);
    snap("5-host-row-pressed-once", &s);
    assert_eq!(h.get("/v1/state").json()["ports"], json!([]), "one press shared the port");
    t.pump(Duration::from_millis(1500));
    let at = t.screen().locate(&button).unwrap();
    t.click((at.0, at.1 + 2));
    port_is_shared(t, h, port);
    t.wait_until("the row gone", T, |s| !s.contains("not shared yet"));
}

fn port_is_shared(t: &mut Term, h: &Daemon, port: u16) {
    let st = h.wait_state(t, "the port shared", |v| v["ports"].as_array().is_some_and(|p| p.len() == 1));
    assert_eq!(st["ports"][0]["port"], port, "{st}");
    assert_eq!(st["ports"][0]["address"], "127.0.0.1", "{st}");
    let text = exposure_text(&st, "ports").unwrap_or_else(|| t.fail(&format!("no ports exposure: {st}")));
    assert_eq!(text, format!("guests can reach your local port {port} as if they were on this machine"));
}

/// The port numbers a guest's state or event offers.
fn offered(v: &Value) -> Vec<u16> {
    v["ports"].as_array().into_iter().flatten().filter_map(|p| p["port"].as_u64()).map(|p| p as u16).collect()
}

/// The text of a host's standing exposure entry `code`.
fn exposure_text(v: &Value, code: &str) -> Option<String> {
    v["exposure"].as_array()?.iter().find(|x| x["code"] == code)?["text"].as_str().map(str::to_owned)
}

// ------------------------------------------------------------------ what the daemons show

fn is_count(v: &Value) -> bool {
    v.as_u64().is_some()
}

fn is_port(v: &Value) -> bool {
    v.as_u64().is_some_and(|p| (1..=65535).contains(&p))
}

/// `v` has exactly the keys `keys`.
fn keys_are(v: &Value, keys: &[&str]) -> bool {
    v.as_object().is_some_and(|o| o.len() == keys.len() && keys.iter().all(|k| o.contains_key(*k)))
}

/// A list of port numbers, ascending, each once.
fn port_list(v: &Value) -> bool {
    v.as_array().is_some_and(|a| a.iter().all(is_port) && a.windows(2).all(|w| w[0].as_u64() < w[1].as_u64()))
}

/// The host's feed: `ports` events, `port_open` notices, the `ports` of
/// join requests, and the exposure notices naming ports.
fn check_host_event(e: &Value, port: u16, bad: &mut Vec<String>) {
    match e["t"].as_str() {
        Some("ports") => {
            if !(keys_are(e, &["n", "t", "role", "ports"]) && e["role"] == "host" && port_list(&e["ports"])) {
                bad.push(format!("host ports event: {e}"));
            }
        }
        Some("notice") => {
            if e["activity"] == "port_open" {
                let ok = keys_are(e, &["n", "t", "text", "activity", "identity", "port"])
                    && e["port"] == port
                    && e["text"] == format!("a guest opened port {port}")
                    && e["identity"].as_str().is_some_and(|i| i.len() == 64 && i.bytes().all(|b| b.is_ascii_hexdigit()));
                if !ok {
                    bad.push(format!("host port_open notice: {e}"));
                }
            } else if e["code"] == "ports" && e["text"] != format!("guests can reach your local port {port} as if they were on this machine") {
                bad.push(format!("host ports exposure notice: {e}"));
            }
        }
        Some("requests") => {
            for r in e["requests"].as_array().into_iter().flatten() {
                if !port_list(&r["ports"]) {
                    bad.push(format!("host requests event's ports: {r}"));
                }
            }
        }
        _ => {}
    }
}

fn check_host_state(st: &Value, port: u16, bad: &mut Vec<String>) {
    for p in st["ports"].as_array().into_iter().flatten() {
        let ok = keys_are(p, &["port", "address", "listening", "open", "bytes_in", "bytes_out"])
            && p["port"] == port
            && (p["address"] == "127.0.0.1" || p["address"] == "::1")
            && (p["listening"].is_boolean() || p["listening"].is_null())
            && ["open", "bytes_in", "bytes_out"].iter().all(|k| is_count(&p[*k]));
        if !ok {
            bad.push(format!("host state port: {p}"));
        }
    }
    for r in st["requests"].as_array().into_iter().flatten() {
        if !port_list(&r["ports"]) {
            bad.push(format!("host state request's ports: {r}"));
        }
    }
    if let Some(text) = exposure_text(st, "ports")
        && text != format!("guests can reach your local port {port} as if they were on this machine")
    {
        bad.push(format!("host state ports exposure: {text:?}"));
    }
}

/// One guest port, as a guest daemon's state and `ports` events show it.
fn check_guest_port(p: &Value, port: u16, host8: &str) -> bool {
    let shape = keys_are(p, &["port", "local", "opened", "loopback", "links", "conns", "bytes_sent", "bytes_received", "last_error"])
        && p["port"] == port
        && (p["local"].is_null() || is_port(&p["local"]))
        && p["opened"].is_boolean()
        && ["conns", "bytes_sent", "bytes_received"].iter().all(|k| is_count(&p[*k]));
    if !shape {
        return false;
    }
    let opened = p["opened"] == true;
    let loopback_ok = if opened { p["loopback"] == "both" || p["loopback"] == "127.0.0.1" } else { p["loopback"].is_null() };
    let links_ok = match (opened, p["local"].as_u64()) {
        (true, Some(local)) => {
            let plain = if p["loopback"] == "both" { format!("http://localhost:{local}/") } else { format!("http://127.0.0.1:{local}/") };
            keys_are(&p["links"], &["named", "plain"])
                && p["links"]["named"] == format!("http://{port}.{host8}.coroh.localhost:{local}/")
                && p["links"]["plain"] == plain
        }
        _ => p["links"].is_null(),
    };
    let error_ok = p["last_error"].is_null()
        || (keys_are(&p["last_error"], &["code", "message"])
            && LAST_ERRORS.iter().any(|(c, m)| p["last_error"]["code"] == *c && p["last_error"]["message"] == *m));
    loopback_ok && links_ok && error_ok
}

fn check_guest_ports_event(e: &Value, port: u16, host8: &str, bad: &mut Vec<String>, who: &str) {
    let ok = keys_are(e, &["n", "t", "role", "ports"])
        && e["role"] == "guest"
        && e["ports"].as_array().is_some_and(|a| a.iter().all(|p| check_guest_port(p, port, host8)));
    if !ok {
        bad.push(format!("{who} ports event: {e}"));
    }
}

fn check_guest_state(st: &Value, port: u16, host8: &str, bad: &mut Vec<String>, who: &str) {
    if !st["can_open_ports"].is_boolean() {
        bad.push(format!("{who} can_open_ports: {}", st["can_open_ports"]));
    }
    for p in st["ports"].as_array().into_iter().flatten() {
        if !check_guest_port(p, port, host8) {
            bad.push(format!("{who} state port: {p}"));
        }
    }
}

// ------------------------------------------------------------------ the host's server

/// What the host's server saw of one connection.
#[derive(Default)]
struct Seen {
    got: Vec<u8>,
    closed: Option<Instant>,
}

/// A test HTTP server on 127.0.0.1: every complete request gets `body`
/// (HTTP/1.0, then the connection closes); an unfinished one is held until
/// the peer goes. It records what each connection sent and when it closed.
struct DevServer {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl DevServer {
    fn start(body: &str) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let (s, body) = (seen.clone(), body.to_owned());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { continue };
                let i = {
                    let mut all = s.lock().unwrap();
                    all.push(Seen::default());
                    all.len() - 1
                };
                let (s, body) = (s.clone(), body.clone());
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match conn.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let done = {
                                    let mut all = s.lock().unwrap();
                                    all[i].got.extend_from_slice(&buf[..n]);
                                    all[i].got.windows(4).any(|w| w == b"\r\n\r\n")
                                };
                                if done {
                                    let head = format!(
                                        "HTTP/1.0 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        body.len()
                                    );
                                    let _ = conn.write_all(head.as_bytes());
                                    let _ = conn.write_all(body.as_bytes());
                                    let _ = conn.flush();
                                    break;
                                }
                            }
                        }
                    }
                    s.lock().unwrap()[i].closed = Some(Instant::now());
                });
            }
        });
        DevServer { port, seen }
    }

    fn accepts(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn saw(&self, marker: &str) -> bool {
        self.seen.lock().unwrap().iter().any(|c| String::from_utf8_lossy(&c.got).contains(marker))
    }

    /// The connection that sent `marker`, waited for.
    fn wait_for(&self, marker: &str, within: Duration) -> Option<usize> {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if let Some(i) = self.seen.lock().unwrap().iter().position(|c| String::from_utf8_lossy(&c.got).contains(marker)) {
                return Some(i);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn closed(&self, i: usize) -> bool {
        self.seen.lock().unwrap()[i].closed.is_some()
    }

    /// When connection `i` closed, waited for.
    fn wait_closed(&self, i: usize, within: Duration) -> Option<Instant> {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if let Some(at) = self.seen.lock().unwrap()[i].closed {
                return Some(at);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

/// An HTTP/1.0 GET through the guest's port on 127.0.0.1, carrying `marker`
/// in its path and a header: the whole reply.
fn fetch(local: u16, marker: &str) -> String {
    fetch_at(SocketAddr::from((Ipv4Addr::LOCALHOST, local)), marker)
}

fn fetch_at(addr: SocketAddr, marker: &str) -> String {
    let mut c = TcpStream::connect_timeout(&addr, CUT).unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    c.set_read_timeout(Some(T)).unwrap();
    let req = format!("GET /{marker} HTTP/1.0\r\nHost: localhost:{}\r\nX-Coroh-E2E: {marker}\r\n\r\n", addr.port());
    c.write_all(req.as_bytes()).unwrap();
    let mut out = Vec::new();
    c.read_to_end(&mut out).unwrap_or_else(|e| panic!("read from {addr}: {e}"));
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a connect to `addr` is refused (one try).
fn refused(addr: SocketAddr) -> bool {
    matches!(TcpStream::connect_timeout(&addr, Duration::from_secs(1)), Err(e) if e.kind() == ErrorKind::ConnectionRefused)
}

/// When the guest's port refuses on each family it was bound on, polled.
fn wait_refused(local: u16, v6: bool, within: Duration) -> Option<Instant> {
    let end = Instant::now() + within;
    while Instant::now() < end {
        let v4 = refused(SocketAddr::from((Ipv4Addr::LOCALHOST, local)));
        if v4 && (!v6 || refused(SocketAddr::from((Ipv6Addr::LOCALHOST, local)))) {
            return Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// When the peer closed or reset `c` (a read gives 0 or an error), polled.
fn closed_within(c: &mut TcpStream, within: Duration) -> Option<Instant> {
    c.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let end = Instant::now() + within;
    let mut buf = [0u8; 1024];
    while Instant::now() < end {
        match c.read(&mut buf) {
            Ok(0) => return Some(Instant::now()),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Some(Instant::now()),
        }
    }
    None
}

// ------------------------------------------------------------------ requests

/// Every string in a request body (object keys too), or the raw body.
fn texts(r: &Request) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => o.iter().for_each(|(k, v)| {
                out.push(k.clone());
                walk(v, out);
            }),
            _ => {}
        }
    }
    if r.body.is_null() {
        return vec![r.raw.clone()];
    }
    let mut out = Vec::new();
    walk(&r.body, &mut out);
    out
}

/// Where a number stood alone in a request's text.
#[derive(Debug)]
struct NumberHit {
    request: usize,
    path: String,
    /// The `<command-args>` it stood in, if any: their whole text.
    args: Option<String>,
    window: String,
}

impl std::fmt::Display for NumberHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "request {} {} (args {:?}) …{}…", self.request, self.path, self.args, self.window)
    }
}

/// Every place `n` stands alone (no letter or digit on either side) in a
/// decoded string of a request.
fn number_hits(all: &[Request], n: u16) -> Vec<NumberHit> {
    const OPEN: &str = "<command-args>";
    const CLOSE: &str = "</command-args>";
    let needle = n.to_string();
    let mut hits = Vec::new();
    for r in all {
        for s in texts(r) {
            for (at, _) in s.match_indices(&needle) {
                let before = s[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
                let after = s[at + needle.len()..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
                if !(before && after) {
                    continue;
                }
                let args = s[..at].rfind(OPEN).and_then(|o| {
                    let start = o + OPEN.len();
                    let end = start + s[start..].find(CLOSE)?;
                    (end >= at + needle.len() && !s[start..at].contains(CLOSE)).then(|| s[start..end].trim().to_owned())
                });
                hits.push(NumberHit { request: r.index, path: r.path.clone(), args, window: window(&s, at, needle.len()).to_owned() });
            }
        }
    }
    hits
}

/// The first request whose raw body contains `marker`.
fn marker_hit(all: &[Request], marker: &str) -> Option<String> {
    all.iter().find_map(|r| {
        let at = r.raw.find(marker)?;
        Some(format!("request {} {} …{}…", r.index, r.path, window(&r.raw, at, marker.len())))
    })
}

fn window(s: &str, at: usize, len: usize) -> &str {
    let (mut lo, mut hi) = (at.saturating_sub(100), (at + len + 100).min(s.len()));
    while !s.is_char_boundary(lo) {
        lo -= 1;
    }
    while !s.is_char_boundary(hi) {
        hi += 1;
    }
    &s[lo..hi]
}

// ------------------------------------------------------------------ people

/// One person's coroh: a config dir with an identity, a short runtime dir.
struct Person {
    name: &'static str,
    cfg: TempDir,
    rt: TempDir,
}

impl Person {
    fn new(name: &'static str) -> Self {
        let cfg = tempfile::Builder::new().prefix("coroh-e2e-cfg-").tempdir().unwrap();
        // Short: the socket path must fit in 96 bytes.
        let rt = tempfile::Builder::new().prefix("crh").tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(rt.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let p = Person { name, cfg, rt };
        let out = p.cmd(&["id", "new", name, "--name", name]).output().unwrap();
        assert!(out.status.success(), "coroh id new: {}", String::from_utf8_lossy(&out.stderr));
        p
    }

    fn env(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("COROH_CONFIG_DIR", self.cfg.path().join("coroh")),
            ("COROH_RUNTIME_DIR", self.rt.path().to_owned()),
            ("COROH_LOG", self.cfg.path().join("coroh.log")),
        ]
    }

    /// `coroh ARGS` as this person, outside Claude Code.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(COROH);
        c.args(args).env_clear().current_dir(self.cfg.path());
        for k in ["PATH", "TMPDIR"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.env("HOME", self.cfg.path()).env("USER", self.name).env("COROH_NO_RELAY", "1");
        for (k, v) in self.env() {
            c.env(k, v);
        }
        c
    }

    /// The daemon infos in the runtime dir.
    fn info_files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.rt.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect()
    }

    /// The one daemon the mod started, from its info file.
    #[track_caller]
    fn daemon(&self) -> Daemon {
        let files = self.info_files();
        assert_eq!(files.len(), 1, "one info file in {}: {files:?}", self.rt.path().display());
        Daemon::from_info(&files[0]).expect("a daemon info file")
    }

    /// `coroh daemon start --session <session>` as this person: a daemon of
    /// this identity the test drives itself.
    #[track_caller]
    fn start_daemon(&self, session: &str) -> Daemon {
        let out = self.cmd(&["daemon", "start", "--session", session]).output().unwrap();
        assert!(out.status.success(), "daemon start: {}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).expect("daemon start's line");
        Daemon {
            socket: PathBuf::from(v["socket"].as_str().expect("socket")),
            token: v["token"].as_str().expect("token").to_owned(),
            pid: v["pid"].as_u64().expect("pid") as u32,
        }
    }
}

struct Daemon {
    socket: PathBuf,
    token: String,
    pid: u32,
}

impl Daemon {
    fn from_info(file: &Path) -> Option<Daemon> {
        let v: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        Some(Daemon {
            socket: PathBuf::from(v["socket"].as_str()?),
            token: v["token"].as_str()?.to_owned(),
            pid: v["pid"].as_u64()? as u32,
        })
    }

    fn get(&self, path: &str) -> uds::Response {
        uds::get(&self.socket, path, &[("x-coroh-token", &self.token)]).unwrap()
    }

    fn post(&self, path: &str, body: Value) -> uds::Response {
        uds::post_json(&self.socket, path, &[("x-coroh-token", &self.token)], &body).unwrap()
    }

    /// Every event the feed still holds, oldest first.
    fn all_events(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut after = 0u64;
        loop {
            let v = self.get(&format!("/v1/feed?after={after}&wait=1")).json();
            let events = v["events"].as_array().cloned().unwrap_or_default();
            if events.is_empty() {
                return out;
            }
            after = events.last().unwrap()["n"].as_u64().unwrap();
            out.extend(events);
        }
    }

    #[track_caller]
    fn wait_state(&self, t: &mut Term, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + T;
        loop {
            let v = self.get("/v1/state").json();
            if pred(&v) {
                return v;
            }
            if Instant::now() >= end {
                t.fail(&format!("state never got {what}: {v}"));
            }
            t.pump(Duration::from_millis(100));
        }
    }
}

/// The daemon the mod started after `old` died, once it answers.
#[track_caller]
fn wait_new_daemon(t: &mut Term, who: &Person, old: u32) -> Daemon {
    let end = Instant::now() + T;
    loop {
        if let Some(d) = who.info_files().iter().find_map(|f| Daemon::from_info(f)).filter(|d| d.pid != old)
            && uds::get(&d.socket, "/v1/state", &[("x-coroh-token", &d.token)]).is_ok()
        {
            return d;
        }
        if Instant::now() >= end {
            t.fail("the mod started no new daemon");
        }
        t.pump(Duration::from_millis(100));
    }
}

fn kill9(pid: u32) {
    let killed = Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap();
    assert!(killed.success(), "kill -9 {pid}");
}

// ------------------------------------------------------------------ terminal

fn launch(bin: &Path, home: &ClaudeHome, who: &Person, label: &str) -> Term {
    let plugin = std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh")).expect("plugin/coroh");
    let mut cmd = CommandBuilder::new(bin);
    cmd.arg("--plugin-dir");
    cmd.arg(plugin);
    home.apply(&mut cmd);
    cmd.env("COROH_BIN", COROH);
    cmd.env("COROH_NO_RELAY", "1");
    for (k, v) in who.env() {
        cmd.env(k, v);
    }
    let mut t = Term::spawn(label, cmd, SIZE, emu::vt100).expect("spawn claude");
    t.wait_until("the prompt", T, |s| s.contains("? for shortcuts") || s.contains("shift+tab to cycle"));
    t
}

/// The code into the host's join dialog, as a person would: typed straight
/// away if the dialog took the keys, after a click on the field if it says it
/// did not.
fn enter_code(t: &mut Term, code: &str) {
    t.wait_text("4-character code", T);
    let s = t.settle(Duration::from_millis(500), Duration::from_secs(3));
    if s.contains("Click the code field to type.") {
        eprintln!("the join dialog did not take the keys: a click first");
        let Some(at) = s.locate("4 characters") else { t.fail(&format!("no code field:\n{s}")) };
        t.click((at.0, at.1 + 2));
    }
    t.type_text(code);
    t.pump(Duration::from_millis(200));
    t.send(b"\r");
}

/// `/coroh share`, `/coroh trust`, `/coroh share`: the host's daemon and ticket.
fn trust_and_share(t: &mut Term, host: &Person) -> (Daemon, String) {
    type_line(t, "/coroh share");
    t.wait_text("not trusted yet", T);
    type_line(t, "/coroh trust");
    t.wait_until("the trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(t, "/coroh share");
    t.wait_until("the share answer", T, |s| squeezed(s).contains("Sharing.Invitecopied:"));
    let h = host.daemon();
    let ticket = h.get("/v1/state").json()["room"]["ticket"].as_str().expect("a ticket").to_owned();
    (h, ticket)
}

/// Press the pane Button drawn as `label` (`[ Room ]` or `[ Chat ]`: one
/// Button, named after the view it goes to), then wait for the other name,
/// which says the press took. The pane may redraw between the look and the
/// press, and Claude Code drops a second click on one spot within about a
/// second, so a press that did not take is tried again.
#[track_caller]
fn click_text(t: &mut Term, label: &str) {
    let other = if label == "[ Room ]" { "[ Chat ]" } else { "[ Room ]" };
    for _ in 0..4 {
        let s = t.wait_text(label, T);
        let Some(at) = s.locate(label) else { t.fail(&format!("no {label}:\n{s}")) };
        t.click((at.0, at.1 + 2));
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if t.screen().contains(other) {
                return;
            }
            t.pump(Duration::from_millis(100));
        }
    }
    t.wait_text(other, T);
}

/// Give the keys back to the composer: Escape, then a click on its line.
fn to_composer(t: &mut Term) {
    t.send(b"\x1b");
    t.pump(Duration::from_millis(300));
    let s = t.screen();
    if let Some(row) = s.rows.iter().rposition(|r| r.starts_with('\u{276f}')) {
        t.click((row as u16, 4));
    }
    t.pump(Duration::from_millis(300));
}

fn type_line(t: &mut Term, line: &str) {
    t.type_text(line);
    t.pump(Duration::from_millis(300));
    t.send(b"\r");
    t.pump(Duration::from_millis(200));
}

fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn squeezed(s: &Screen) -> String {
    squeeze(&s.text())
}

/// The pane's column alone, squeezed: each row from the column the pane's
/// header starts at, so a sentence the pane wraps over rows is read whole,
/// not interleaved with the transcript beside it.
fn pane_squeezed(s: &Screen) -> String {
    let Some((_, col)) = s.locate("● hana") else { return String::new() };
    let rows: Vec<String> = s.rows.iter().map(|r| r.chars().skip(col as usize).collect()).collect();
    squeeze(&rows.join("\n"))
}

#[track_caller]
fn wait_gone(t: &mut Term, pid: u32) {
    let end = Instant::now() + T;
    while Command::new("kill").args(["-0", &pid.to_string()]).output().is_ok_and(|o| o.status.success()) {
        if Instant::now() >= end {
            t.fail(&format!("daemon pid {pid} still running"));
        }
        t.pump(Duration::from_millis(100));
    }
}

fn artifacts_dir() -> PathBuf {
    let dir = std::env::var_os("COROH_E2E_ARTIFACTS").map_or_else(|| std::env::temp_dir().join("coroh-e2e"), PathBuf::from);
    std::fs::create_dir_all(&dir).expect("artifacts dir");
    dir
}

/// The screen at a step, addresses and tickets blanked.
fn snap(step: &str, s: &Screen) {
    let _ = std::fs::write(artifacts_dir().join(format!("e2e-forward-screen-{step}.txt")), norm::private_text(&s.text()));
}

fn dump_requests(who: &str, all: &[Request]) {
    let doc: Vec<Value> = all
        .iter()
        .map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": norm::private_text(&r.raw) }))
        .collect();
    let _ = std::fs::write(
        artifacts_dir().join(format!("e2e-forward-requests-{who}.json")),
        serde_json::to_vec_pretty(&doc).unwrap_or_default(),
    );
}

fn claude_version(bin: &Path) -> String {
    Command::new(bin)
        .arg("--version")
        .env("DISABLE_AUTOUPDATER", "1")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}
