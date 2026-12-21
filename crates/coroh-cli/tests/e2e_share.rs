//! The mod in the real Claude Code, end to end (Phase 2, checkpoint H):
//! a host shares by typed command, a guest is let in by the pairing code
//! typed into the pane, people chat both ways, and nothing typed into the
//! pane ever reaches a model request.
//!
//! The host is Claude Code in a PTY against the mock Messages API with
//! `plugin/coroh` loaded by `--plugin-dir` and `COROH_BIN` pointing at this
//! build (an override, so the first `/coroh share` asks for `/coroh trust`).
//! The guest is a real guest daemon driven over its socket. Both run with a
//! temp config dir (an identity made by `coroh id new`) and a short temp
//! runtime dir, and with `COROH_NO_RELAY=1` (the daemon's test-only switch:
//! the mod never asks for `no_relay`), so iroh stays on loopback.
//!
//! Every recorded request, of any path, is scanned for the two chat
//! markers (a plain substring of the raw body, as chat_leak.rs does) and
//! the pairing code (standing alone in a decoded string, from the join on:
//! see `code_hit`); on a hit they are written to
//! `$COROH_E2E_ARTIFACTS` (else the temp dir) as `e2e-share-requests.json`.
//!
//! Capture (checkpoint I): a prompt typed before `/coroh share` (and its
//! reply) is in no row; after admission `/coroh lock` then a prompt with a
//! marker give the guest a `Prompt` row with that marker and then a `Reply`
//! row with the mock's reply marker, both with uuid ids that are transcript
//! row ids, and no row holds `/coroh` or `lock`. The test prints whether
//! every `uuid` in the transcript file parses as a uuid.
//!
//! The share point (checkpoint PK): the room's anchor is the id of the
//! newest conversation row at share time, and the guest's search finds
//! neither pre-share marker.
//!
//! Three more cases (checkpoint PK), each its own room:
//! - `prompt_typed_while_busy_is_captured_once`: prompt B entered while the
//!   reply to A is held open (`Gate`) is one Prompt row, after Reply A.
//! - `reload_while_sharing_resumes_capture`: the mod is loaded from a temp
//!   copy; a fixed string changes on disk and `/coroh` answers the new one
//!   (a hot reload); the room, daemon and guest are the same, nothing is sent
//!   twice, and a new prompt and reply arrive.
//! - `tool_results_switch_in_the_pane`: a Read while the switch is off gives
//!   a Tool row and no result; two presses of the pane's switch turn it on
//!   in the room; the next Read's result reaches the guest, the first never.
//!
//! Checkpoint M completes the first case: after the scan, `to Claude` on
//! the guest's line puts the daemon's frame (`GET /v1/chat/framed`) in the
//! composer, no messages request is made until Enter, and the request Enter
//! makes holds the frame as the daemon built it; it is then the only request
//! of the run that holds the guest's chat marker. The pane's `Kick` ends the
//! guest's daemon with `kicked` and takes it off the host's members; the
//! pane's `Unlock` opens the room again, and a second guest is let in and
//! hears `host_closed` at `/coroh stop`. In
//! `prompt_typed_while_busy_is_captured_once` the room is ended by `/clear`:
//! the guest hears `host_closed` and the host's daemon exits.
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use coroh_testkit::claude::{self, ClaudeHome};
use coroh_testkit::mock::{Gate, MockApi, Reply, Request};
use coroh_testkit::{Screen, Term, uds};
use coroh_testkit::{emu, norm};
use portable_pty::CommandBuilder;
use serde_json::{Value, json};
use tempfile::TempDir;

const COROH: &str = env!("CARGO_BIN_EXE_coroh");
/// Generous: a cold Claude Code start and iroh dials on a slow CI machine.
const T: Duration = Duration::from_secs(60);
/// What the mock says to every messages request.
const MOCK_REPLY: &str = "MOCK-REPLY-E2E";
/// Wide enough for the pane to dock beside the chat.
const SIZE: (u16, u16) = (160, 50);

#[test]
fn host_shares_and_people_chat() {
    let Some(bin) = claude::require() else { return };
    eprintln!("Claude Code: {}", claude_version(&bin));
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let tag = format!("{:08X}", rand::random::<u32>());
    let pane_marker = format!("MARKER-PANE-{tag}");
    let guest_marker = format!("MARKER-GUEST-{tag}");
    // Capture markers: a prompt before the share and its reply, and a
    // prompt after admission and its reply.
    let pre_marker = format!("MARKER-PRE-{tag}");
    let pre_reply = format!("REPLY-PRE-{tag}");
    let prompt_marker = format!("MARKER-PROMPT-{tag}");
    let reply_marker = format!("REPLY-ROW-{tag}");
    let mock = {
        let (pre, pre_reply, prompt, reply) = (
            pre_marker.clone(),
            pre_reply.clone(),
            prompt_marker.clone(),
            reply_marker.clone(),
        );
        MockApi::start(move |r| {
            let last = r.last_user_text();
            if r.has_tools() && last.contains(&prompt) {
                Reply::Text(format!("{MOCK_REPLY} {reply}"))
            } else if r.has_tools() && last.contains(&pre) {
                Reply::Text(format!("{MOCK_REPLY} {pre_reply}"))
            } else {
                Reply::Text(MOCK_REPLY.into())
            }
        })
    };
    let home = ClaudeHome::new(mock.url());
    let mut t = launch(&bin, &home, &host, &repo_plugin());

    // 0. A prompt before sharing: neither it nor its reply may reach a row.
    type_line(&mut t, &format!("before sharing {pre_marker}"));
    t.wait_text(&pre_reply, T);
    t.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 1. The override is not trusted yet: the answer names it, nothing ran.
    type_line(&mut t, "/coroh share");
    let s = t.wait_text("not trusted yet", T);
    snap("1-untrusted", &s);
    assert!(
        squeezed(&s).contains(&squeeze(COROH)),
        "the answer does not name {COROH}:\n{s}"
    );
    assert!(
        squeezed(&s).contains("/corohtrust"),
        "no /coroh trust in:\n{s}"
    );
    assert!(
        host.info_files().is_empty(),
        "a daemon ran before /coroh trust: {:?}",
        host.info_files()
    );
    type_line(&mut t, "/coroh trust");
    // The answer wraps: "trusted <path>: /coroh share and /coroh join will run it".
    t.wait_until("the trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut t, "/coroh share");
    let s = t.wait_text("this session is shared", T);
    snap("2-shared", &s);
    assert!(
        squeezed(&s).contains("Ticket:"),
        "no ticket in the answer:\n{s}"
    );

    // The daemon's info file in the host's runtime dir proves the
    // environment reached the daemon the mod started.
    let h = host.daemon();
    let st = h.get("/v1/state").json();
    assert_eq!(
        (st["role"].as_str(), st["state"].as_str()),
        (Some("host"), Some("hosting")),
        "{st}"
    );
    let ticket = st["room"]["ticket"]
        .as_str()
        .expect("a ticket in state")
        .to_owned();
    // The share point: the id of the newest conversation row (user or
    // assistant) of the transcript at share time. The prompt of step 0 and
    // its reply are there, so it is a string: the reply's id.
    let convo = conversation_ids(&home);
    let newest = convo.last().expect("the prompt of step 0 is in the transcript");
    assert_eq!(
        st["anchor"].as_str(),
        Some(newest.as_str()),
        "the anchor is not the newest conversation row of {convo:?}"
    );
    eprintln!(
        "anchor: {} (transcript conversation rows at share: {})",
        st["anchor"],
        convo.len()
    );
    assert!(
        st["exposure"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["code"] == "shared"),
        "{st}"
    );
    assert!(
        squeezed(&t.screen()).contains(&squeeze(&ticket[..24])),
        "the ticket is not on screen"
    );

    // Which feed transport the mod settled on (reported, not required).
    let transport = settled_transport(&mut t, &host, &h);
    eprintln!("feed transport: {transport}");

    // 2. A guest asks to join; its daemon shows the pairing code.
    let g = guest.start("e2e-guest");
    let r = g.post("/v1/join", json!({ "ticket": ticket, "no_relay": true }));
    assert_eq!(r.status, 202, "{}", r.text());
    let code = g.wait_state(&mut t, "pending", |v| v["state"] == "pending")["join"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let before_join = mock.mark();

    // 3. Let them in through the pane: click the pairing-code Input, type.
    t.wait_text("waiting: gus", T);
    let s = t.wait_text("the code they read to you", T);
    snap("3-request", &s);
    let at = s.locate("the code they read to you").unwrap();
    t.click((at.0, at.1 + 2));
    t.type_text(&code);
    t.pump(Duration::from_millis(200));
    t.send(b"\r");
    g.wait_state(&mut t, "joined", |v| v["state"] == "joined");
    let st = h.wait_state(&mut t, "the guest a member", |v| {
        v["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "gus" && m["role"] == "guest")
    });
    assert!(
        st["exposure"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["code"] == "admitted"),
        "{st}"
    );
    assert!(st["requests"].as_array().unwrap().is_empty(), "{st}");

    // 4. Host to guest, typed into the pane's chat Input.
    let s = t.wait_text("to people, not to Claude", T);
    let at = s.locate("to people, not to Claude").unwrap();
    t.click((at.0, at.1 + 2));
    t.type_text(&format!("hello {pane_marker}"));
    t.pump(Duration::from_millis(200));
    t.send(b"\r");
    let after_chat = mock.mark();
    let line = g.wait_chat(&mut t, &pane_marker);
    assert_eq!(
        (line["who"].as_str(), line["kind"].as_str()),
        (Some("hana"), Some("human")),
        "{line}"
    );
    assert_eq!(line["verified"], true, "{line}");

    // 5. Guest to host: the pane shows it.
    let r = g.post(
        "/v1/say",
        json!({ "text": format!("hi back {guest_marker}") }),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let s = t.wait_text(&guest_marker, T);
    snap("4-chat", &s);
    let row = s.find(&guest_marker).unwrap();
    assert!(
        s.rows[row].contains("gus"),
        "the line is not drawn as gus's: {:?}",
        s.rows[row]
    );

    // 6. `/coroh lock`, then an ordinary prompt from the composer (Escape
    // gives the keys back), so a model request is made after the chat.
    t.send(b"\x1b");
    t.pump(Duration::from_millis(300));
    type_line(&mut t, "/coroh lock");
    t.wait_until("the lock answer", T, |s| squeezed(s).contains("theroomislocked"));
    h.wait_state(&mut t, "locked", |v| v["room"]["locked"] == true);
    type_line(&mut t, &format!("please answer PING-E2E {prompt_marker}"));
    snap("5-reply", &t.wait_text(&reply_marker, T));
    let _ = mock.wait_for(T, |r| {
        r.has_tools() && r.last_user_text().contains("PING-E2E")
    });
    // Side requests (titles, summaries) may trail the reply.
    t.settle(Duration::from_secs(2), Duration::from_secs(6));

    // 6b. Capture: the guest holds the prompt's Prompt row, then the
    // reply's Reply row; nothing from before the share, no command text.
    let rows = g.wait_rows(&mut t, |rows| {
        rows.iter().any(|r| r["kind"] == "reply" && text_of(r).contains(&reply_marker))
    });
    let at = |kind: &str, needle: &str| {
        rows.iter()
            .position(|r| r["kind"] == kind && text_of(r).contains(needle))
    };
    let prompt_at = at("prompt", &prompt_marker)
        .unwrap_or_else(|| panic!("no Prompt row holds {prompt_marker}: {rows:#?}"));
    let reply_at = at("reply", &reply_marker).unwrap();
    assert!(
        prompt_at < reply_at && rows[prompt_at]["seq"].as_u64() < rows[reply_at]["seq"].as_u64(),
        "the Prompt row is not before the Reply row: {rows:#?}"
    );
    let transcript = transcript_uuids(&home);
    for r in &rows {
        let id = r["id"].as_str().unwrap_or_default();
        assert!(is_uuid(id), "row id {id} is not a uuid: {r}");
        assert!(
            transcript.iter().any(|u| u.eq_ignore_ascii_case(id)),
            "row id {id} is no transcript row's uuid"
        );
        let name = r["name"].as_str().unwrap_or_default();
        for needle in ["/coroh", "lock", pre_marker.as_str(), pre_reply.as_str()] {
            assert!(
                !text_of(r).contains(needle) && !name.contains(needle),
                "a row holds {needle:?}: {r}"
            );
        }
    }
    // The guest's own search finds neither pre-share marker.
    for needle in [pre_marker.as_str(), pre_reply.as_str()] {
        assert_eq!(search_total(&g, needle), 0, "the guest's search finds {needle}");
    }
    let odd: Vec<&String> = transcript.iter().filter(|u| !is_uuid(&u.to_ascii_lowercase())).collect();
    eprintln!(
        "rows on the guest: {}; transcript uuids: {}, all parse as uuids: {} {:?}",
        rows.len(),
        transcript.len(),
        odd.is_empty(),
        odd
    );

    // 7. Nothing typed into the pane, and no pairing code, reached a request.
    let all = mock.requests();
    let after: Vec<&Request> = all
        .iter()
        .filter(|r| r.index >= after_chat && r.is_messages())
        .collect();
    let prompt_after = after
        .iter()
        .any(|r| r.last_user_text().contains("PING-E2E"));
    let leaks: Vec<String> = [
        ("pane chat marker", pane_marker.as_str(), marker_hit(&all, &pane_marker)),
        ("guest chat marker", guest_marker.as_str(), marker_hit(&all, &guest_marker)),
        ("pairing code", code.as_str(), code_hit(&all, &code, before_join)),
    ]
    .into_iter()
    .filter_map(|(what, needle, h)| h.map(|h| format!("{what} {needle}: {h}")))
    .collect();
    if !leaks.is_empty() || !prompt_after {
        dump_requests(&all);
        let _ = t.save_transcript();
    }
    assert!(
        leaks.is_empty(),
        "reached a model request:\n{}\nrequests: {}",
        leaks.join("\n"),
        artifacts_dir().display()
    );
    assert!(
        prompt_after,
        "no messages request carried the prompt after the chat ({} after it)",
        after.len()
    );

    // 7b. Forward to Claude: `to Claude` on the guest's line puts the
    // daemon's frame in the host's own prompt box, and nothing is sent until
    // the host presses Enter.
    let framed = {
        let seq = h.get("/v1/chat?after=0").json()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| text_of(e).contains(&guest_marker))
            .and_then(|e| e["seq"].as_u64())
            .expect("the guest's line in the host's chat store");
        let r = h.get(&format!("/v1/chat/framed?seq={seq}"));
        assert_eq!(r.status, 200, "{}", r.text());
        r.json()["framed"].as_str().unwrap().to_owned()
    };
    assert!(framed.starts_with("<coroh-message from=\"gus\""), "{framed}");
    let before_fwd = mock.mark();
    let s = t.screen();
    click_on_row(&mut t, &s, &guest_marker, "[ to Claude ]");
    let s = t.wait_until("the frame in the composer", T, |s| {
        composer(s).contains("<coroh-message")
    });
    snap("7-forwarded", &s);
    assert!(
        squeeze(&composer(&s)).contains(&squeeze(&guest_marker)),
        "the composer does not hold the guest's line:\n{s}"
    );
    // Nothing submitted: no messages request while the frame waits.
    t.settle(Duration::from_secs(2), Duration::from_secs(4));
    let early: Vec<usize> = mock
        .requests()
        .iter()
        .filter(|r| r.index >= before_fwd && r.is_messages())
        .map(|r| r.index)
        .collect();
    assert!(early.is_empty(), "a messages request before Enter: {early:?}");
    // Escape gives the keys back to the composer (the click left them on
    // the pane); the frame stays; then the host presses Enter.
    t.send(b"\x1b");
    t.pump(Duration::from_millis(500));
    let s = t.screen();
    assert!(composer(&s).contains("<coroh-message"), "Escape took the frame away:\n{s}");
    let before_enter = mock.mark();
    t.send(b"\r");
    let sent = mock
        .wait_for(T, |r| {
            r.index >= before_enter && r.has_tools() && r.last_user_text().contains(&guest_marker)
        })
        .unwrap_or_else(|| t.fail("Enter sent no request with the forwarded line"));
    assert!(
        sent.last_user_text().contains(&framed),
        "the request does not hold the daemon's frame as it was:\n{framed}\n---\n{}",
        sent.last_user_text()
    );
    t.settle(Duration::from_secs(2), Duration::from_secs(6));
    // The leak scan again: the guest's marker is now in that one request
    // and in no other; the pane chat and the code still in none.
    let all = mock.requests();
    let holding: Vec<usize> = all
        .iter()
        .filter(|r| r.raw.contains(&guest_marker))
        .map(|r| r.index)
        .collect();
    let leaks: Vec<String> = [
        ("pane chat marker", pane_marker.as_str(), marker_hit(&all, &pane_marker)),
        ("pairing code", code.as_str(), code_hit(&all, &code, before_join)),
    ]
    .into_iter()
    .filter_map(|(what, needle, h)| h.map(|h| format!("{what} {needle}: {h}")))
    .collect();
    if holding != [sent.index] || !leaks.is_empty() {
        dump_requests(&all);
    }
    assert_eq!(
        holding,
        vec![sent.index],
        "the guest's marker is not in exactly the forwarded request; requests: {}",
        artifacts_dir().display()
    );
    assert!(leaks.is_empty(), "reached a model request:\n{}", leaks.join("\n"));

    // 7c. The pane's Kick: the guest's daemon ends `kicked`, and the host's
    // members no longer list it.
    let mut ga = 0;
    // The guests and the lock are on the Room tab.
    click_text(&mut t, "[ Room ]");
    let s = t.wait_text("[ Kick ]", T);
    click_on_row(&mut t, &s, "guest: gus", "[ Kick ]");
    let kicked = g.wait_event(&mut t, &mut ga, |e| e["t"] == "ended");
    assert_eq!(kicked["reason"], "kicked", "{kicked}");
    assert_eq!(g.get("/v1/state").json()["ended"]["reason"], "kicked");
    h.wait_state(&mut t, "gus gone from the members", |v| {
        !v["members"].as_array().unwrap().iter().any(|m| m["name"] == "gus")
    });
    snap("7c-kicked", &t.screen());

    // The pane's Unlock (the room was locked in step 6), then a second
    // guest, for the stop below.
    let s = t.wait_text("[ Unlock ]", T);
    click_on_row(&mut t, &s, "Locked:", "[ Unlock ]");
    // No Escape after a Button: the keys stay with the composer, where a
    // second Escape on an empty box would open Rewind over the pane.
    h.wait_state(&mut t, "unlocked", |v| v["room"]["locked"] == false);
    let guest2 = Person::new("gia");
    let g2 = admit(&mut t, &h, &guest2);

    // 8. /coroh stop: the guest hears the host close, the daemon goes, the
    // pane closes.
    let mut ga = 0;
    type_line(&mut t, "/coroh stop");
    t.wait_text("stopped sharing", T);
    let ended = g2.wait_event(&mut t, &mut ga, |e| e["t"] == "ended");
    assert_eq!(ended["reason"], "host_closed", "{ended}");
    let st = g2.get("/v1/state").json();
    assert_eq!(
        (st["state"].as_str(), st["ended"]["reason"].as_str()),
        (Some("ended"), Some("host_closed")),
        "{st}"
    );
    wait_gone(&mut t, h.pid);
    assert!(
        !h.socket.exists(),
        "the socket is left: {}",
        h.socket.display()
    );
    assert!(
        host.info_files().is_empty(),
        "the info file is left: {:?}",
        host.info_files()
    );
    let s = t.settle(Duration::from_secs(1), Duration::from_secs(5));
    snap("6-stopped", &s);
    assert!(!s.contains("coroh · host"), "the pane is still open:\n{s}");

    for d in [&g, &g2] {
        let _ = d.post("/v1/stop", json!({}));
        wait_gone(&mut t, d.pid);
    }
    drop(t);
}

/// A prompt typed and entered while Claude is still answering the one
/// before is captured once, after it: Prompt A, Reply A, Prompt B, Reply B.
#[test]
fn prompt_typed_while_busy_is_captured_once() {
    let Some(bin) = claude::require() else { return };
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let tag = format!("{:08X}", rand::random::<u32>());
    let (pa, ra) = (format!("MARKER-BUSY-A-{tag}"), format!("REPLY-BUSY-A-{tag}"));
    let (pb, rb) = (format!("MARKER-BUSY-B-{tag}"), format!("REPLY-BUSY-B-{tag}"));
    let gate = Gate::new();
    let mock = {
        let (pa, ra, pb, rb, gate) = (pa.clone(), ra.clone(), pb.clone(), rb.clone(), gate.clone());
        MockApi::start(move |r| {
            let last = r.last_user_text();
            if r.has_tools() && last.contains(&pb) {
                Reply::Text(format!("{MOCK_REPLY} {rb}"))
            } else if r.has_tools() && last.contains(&pa) {
                // Held open: Claude shows the turn in flight.
                gate.wait(Duration::from_secs(120));
                Reply::Text(format!("{MOCK_REPLY} {ra}"))
            } else {
                Reply::Text(MOCK_REPLY.into())
            }
        })
    };
    let home = ClaudeHome::new(mock.url());
    let mut t = launch(&bin, &home, &host, &repo_plugin());
    let (h, _) = trust_and_share(&mut t, &host);
    let g = admit(&mut t, &h, &guest);

    type_line(&mut t, &format!("first {pa}"));
    mock.wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&pa))
        .expect("prompt A reached the model");
    // Busy: B is typed and entered while A's reply is held.
    type_line(&mut t, &format!("second {pb}"));
    t.pump(Duration::from_secs(1));
    snap("busy-1-queued", &t.screen());
    gate.open();
    snap("busy-2-replied", &t.wait_text(&rb, T));
    t.settle(Duration::from_secs(2), Duration::from_secs(6));

    let rows = g.wait_rows(&mut t, |rows| rows.iter().any(|r| r["kind"] == "reply" && text_of(r).contains(&rb)));
    let seq_of = |kind: &str, needle: &str| -> u64 {
        let hits: Vec<&Value> = rows.iter().filter(|r| r["kind"] == kind && text_of(r).contains(needle)).collect();
        assert_eq!(hits.len(), 1, "{kind} rows holding {needle}: {rows:#?}");
        hits[0]["seq"].as_u64().unwrap()
    };
    let order = [seq_of("prompt", &pa), seq_of("reply", &ra), seq_of("prompt", &pb), seq_of("reply", &rb)];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "not Prompt A, Reply A, Prompt B, Reply B: {order:?} {rows:#?}");
    for m in [&pa, &pb] {
        assert_eq!(rows_holding(&rows, m).len(), 1, "{m} is in more than one row: {rows:#?}");
    }

    // `/clear` ends the room (sharing is consent for one conversation): the
    // guest hears the host close it and the host's daemon exits.
    let mut ga = 0;
    type_line(&mut t, "/clear");
    let ended = g.wait_event(&mut t, &mut ga, |e| e["t"] == "ended");
    assert_eq!(ended["reason"], "host_closed", "{ended}");
    wait_gone(&mut t, h.pid);
    assert!(host.info_files().is_empty(), "the info file is left: {:?}", host.info_files());
    snap("busy-3-cleared", &t.screen());
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut t, g.pid);
    drop(t);
}

/// A hot reload of the mod while sharing: the same room, daemon and guest;
/// capture resumes with nothing sent twice and nothing from before the share.
#[test]
fn reload_while_sharing_resumes_capture() {
    let Some(bin) = claude::require() else { return };
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let tag = format!("{:08X}", rand::random::<u32>());
    let (pre, pre_reply) = (format!("MARKER-PRE-{tag}"), format!("REPLY-PRE-{tag}"));
    let (p1, r1) = (format!("MARKER-ONE-{tag}"), format!("REPLY-ONE-{tag}"));
    let (p2, r2) = (format!("MARKER-TWO-{tag}"), format!("REPLY-TWO-{tag}"));
    let mock = {
        let pairs = [(pre.clone(), pre_reply.clone()), (p1.clone(), r1.clone()), (p2.clone(), r2.clone())];
        MockApi::start(move |r| {
            let last = r.last_user_text();
            match pairs.iter().find(|(p, _)| r.has_tools() && last.contains(p.as_str())) {
                Some((_, reply)) => Reply::Text(format!("{MOCK_REPLY} {reply}")),
                None => Reply::Text(MOCK_REPLY.into()),
            }
        })
    };
    let copy = plugin_copy();
    let plugin = copy.path().join("coroh");
    let home = ClaudeHome::new(mock.url());
    let mut t = launch(&bin, &home, &host, &plugin);

    type_line(&mut t, &format!("before sharing {pre}"));
    t.wait_text(&pre_reply, T);
    t.settle(Duration::from_secs(1), Duration::from_secs(4));
    let (h, ticket) = trust_and_share(&mut t, &host);
    let g = admit(&mut t, &h, &guest);
    type_line(&mut t, &format!("one {p1}"));
    t.wait_text(&r1, T);
    g.wait_rows(&mut t, |rows| rows.iter().any(|r| r["kind"] == "reply" && text_of(r).contains(&r1)));

    // The reload: a fixed string of the mod changes on disk; `/coroh` with
    // no verb answers the new one once the new code is loaded.
    let register = plugin.join("hooks/register.tsx");
    let src = std::fs::read_to_string(&register).unwrap();
    let (old, new) = ("'usage: /coroh share", "'usage (reloaded): /coroh share");
    assert!(src.contains(old), "the usage text moved");
    std::fs::write(&register, src.replace(old, new)).unwrap();
    let end = Instant::now() + T;
    loop {
        t.pump(Duration::from_millis(500));
        type_line(&mut t, "/coroh");
        let s = t.settle(Duration::from_millis(500), Duration::from_secs(3));
        if squeezed(&s).contains("usage(reloaded)") {
            snap("reload-1-new-code", &s);
            break;
        }
        if Instant::now() >= end {
            t.fail("the mod never reloaded");
        }
    }
    t.send(b"\x1b");
    t.pump(Duration::from_millis(300));

    // The same room, the same daemon, the guest still in.
    let st = h.get("/v1/state").json();
    assert_eq!(st["room"]["ticket"].as_str(), Some(ticket.as_str()), "{st}");
    assert_eq!(host.daemon().pid, h.pid, "another daemon");
    assert_eq!(g.get("/v1/state").json()["state"], "joined");

    type_line(&mut t, &format!("two {p2}"));
    t.wait_text(&r2, T);
    t.settle(Duration::from_secs(2), Duration::from_secs(6));
    let rows = g.wait_rows(&mut t, |rows| rows.iter().any(|r| r["kind"] == "reply" && text_of(r).contains(&r2)));
    for m in [&p1, &r1, &p2, &r2] {
        assert_eq!(rows_holding(&rows, m).len(), 1, "{m} is not in exactly one row: {rows:#?}");
    }
    assert!(rows.iter().any(|r| r["kind"] == "prompt" && text_of(r).contains(&p2)), "{rows:#?}");
    for needle in [pre.as_str(), pre_reply.as_str(), "/coroh", "usage"] {
        assert!(rows_holding(&rows, needle).is_empty(), "a row holds {needle:?}: {rows:#?}");
    }
    stop_all(&mut t, &h, &g);
    drop(t);
}

/// The tool results switch in the pane: off, a Read gives a Tool row and no
/// result; two presses switch it on in the room; the next Read's result
/// reaches the guest, the earlier one never does.
#[test]
fn tool_results_switch_in_the_pane() {
    let Some(bin) = claude::require() else { return };
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let tag = format!("{:08X}", rand::random::<u32>());
    let (pa, fa) = (format!("MARKER-ASK-A-{tag}"), format!("MARKER-FILE-A-{tag}"));
    let (pb, fb) = (format!("MARKER-ASK-B-{tag}"), format!("MARKER-FILE-B-{tag}"));
    let done = format!("REPLY-READ-{tag}");
    // The files live in Claude's working dir, made with the home, after the
    // mock: the script reads their paths once they are known.
    let paths: Arc<OnceLock<(String, String)>> = Arc::default();
    let mock = {
        let (pa, fa, pb, fb, done, paths) = (pa.clone(), fa.clone(), pb.clone(), fb.clone(), done.clone(), paths.clone());
        // By what the last user turn holds: Claude sends a new prompt in the
        // same user turn as the previous tool result (the reply after it is
        // moved before), so a file's marker means "read", a prompt's "ask".
        MockApi::start(move |r| {
            let last = r.last_user_text();
            let (a, b) = paths.get().cloned().unwrap_or_default();
            let read = |p: String| Reply::ToolUse { name: "Read".into(), input: json!({ "file_path": p }) };
            if !r.has_tools() {
                Reply::Text(MOCK_REPLY.into())
            } else if last.contains(&fb) {
                Reply::Text(format!("{MOCK_REPLY} {done}"))
            } else if last.contains(&pb) {
                read(b)
            } else if last.contains(&fa) {
                Reply::Text(format!("{MOCK_REPLY} {done}"))
            } else if last.contains(&pa) {
                read(a)
            } else {
                Reply::Text(MOCK_REPLY.into())
            }
        })
    };
    let home = ClaudeHome::new(mock.url());
    let (file_a, file_b) = (home.workdir().join("a.txt"), home.workdir().join("b.txt"));
    std::fs::write(&file_a, format!("{fa}\n")).unwrap();
    std::fs::write(&file_b, format!("{fb}\n")).unwrap();
    paths
        .set((file_a.to_string_lossy().into_owned(), file_b.to_string_lossy().into_owned()))
        .unwrap();
    let mut t = launch(&bin, &home, &host, &repo_plugin());
    let (h, _) = trust_and_share(&mut t, &host);
    let g = admit(&mut t, &h, &guest);

    // Off: a Tool row, no result row, the file's marker in no row.
    type_line(&mut t, &format!("read a {pa}"));
    mock.wait_for(T, |r| r.has_tool_result() && r.last_user_text().contains(&fa))
        .expect("Claude read a.txt");
    t.wait_text(&done, T);
    t.settle(Duration::from_secs(2), Duration::from_secs(6));
    let rows = g.wait_rows(&mut t, |rows| rows.iter().any(|r| r["kind"] == "reply" && text_of(r).contains(&done)));
    assert!(rows.iter().any(|r| r["kind"] == "tool" && r["name"] == "Read"), "no Tool row: {rows:#?}");
    assert!(!rows.iter().any(|r| r["kind"] == "tool_result"), "a result row while off: {rows:#?}");
    assert!(rows_holding(&rows, &fa).is_empty(), "{fa} in a row: {rows:#?}");

    // Two presses of the pane's switch, on the Room tab.
    click_text(&mut t, "[ Room ]");
    for press in 0..2 {
        let s = t.wait_text("Share tool results", T);
        if press == 1 {
            assert!(squeezed(&s).contains("Pressagaintoshare"), "no confirmation line:\n{s}");
        }
        let at = s.locate("Share tool results").unwrap();
        t.click((at.0, at.1 + 2));
        t.pump(Duration::from_millis(500));
    }
    let st = h.wait_state(&mut t, "tool results on", |v| v["session"]["tool_results"] == true);
    assert!(
        st["exposure"].as_array().unwrap().iter().any(|x| x["code"] == "tool_results"),
        "{st}"
    );
    snap("tools-1-on", &t.screen());
    t.send(b"\x1b");
    t.pump(Duration::from_millis(300));

    // On: the next Read's result reaches the guest.
    let before = mock.mark();
    type_line(&mut t, &format!("read b {pb}"));
    if mock
        .wait_for(T, |r| r.index >= before && r.has_tool_result() && r.last_user_text().contains(&fb))
        .is_none()
    {
        for r in mock.requests().iter().filter(|r| r.is_messages()) {
            let last: String = r.last_user_text().chars().take(120).collect();
            eprintln!(
                "#{} tools={} result={} last={last:?}",
                r.index,
                r.has_tools(),
                r.has_tool_result()
            );
        }
        t.fail("Claude never read b.txt");
    }
    let rows = g.wait_rows(&mut t, |rows| {
        rows.iter().any(|r| r["kind"] == "tool_result" && text_of(r).contains(&fb))
    });
    let results: Vec<&Value> = rows.iter().filter(|r| r["kind"] == "tool_result").collect();
    assert_eq!(results.len(), 1, "{rows:#?}");
    assert_eq!(results[0]["name"], "Read", "{rows:#?}");
    // After the Tool row of the call it answers (the last Read).
    let tool_seq = rows
        .iter()
        .filter(|r| r["kind"] == "tool" && r["name"] == "Read")
        .filter_map(|r| r["seq"].as_u64())
        .max()
        .unwrap();
    assert!(results[0]["seq"].as_u64().unwrap() > tool_seq, "{rows:#?}");
    assert!(rows_holding(&rows, &fa).is_empty(), "{fa} in a row: {rows:#?}");
    assert!(!transcript_holds(&home, "screened_by_plugin"), "a row was screened");
    stop_all(&mut t, &h, &g);
    drop(t);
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
        let cfg = tempfile::Builder::new()
            .prefix("coroh-e2e-cfg-")
            .tempdir()
            .unwrap();
        // Short: the socket path must fit in 96 bytes.
        let rt = tempfile::Builder::new()
            .prefix("crh")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(rt.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let p = Person { name, cfg, rt };
        let out = p
            .cmd(&["id", "new", name, "--name", name])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "coroh id new: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        p
    }

    /// What coroh reads from its environment, for this person.
    fn env(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("COROH_CONFIG_DIR", self.cfg.path().join("coroh")),
            ("COROH_RUNTIME_DIR", self.rt.path().to_owned()),
            ("COROH_LOG", self.log_path()),
        ]
    }

    fn log_path(&self) -> PathBuf {
        self.cfg.path().join("coroh.log")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(COROH);
        c.args(args).env_clear().current_dir(self.cfg.path());
        for k in ["PATH", "TMPDIR"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.env("HOME", self.cfg.path())
            .env("USER", self.name)
            .env("COROH_NO_RELAY", "1");
        for (k, v) in self.env() {
            c.env(k, v);
        }
        c
    }

    /// The daemons' info files in the runtime dir.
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
        assert_eq!(
            files.len(),
            1,
            "one info file in {}: {files:?}",
            self.rt.path().display()
        );
        let v: Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
        Daemon {
            socket: PathBuf::from(v["socket"].as_str().expect("socket")),
            token: v["token"].as_str().expect("token").to_owned(),
            pid: v["pid"].as_u64().expect("pid") as u32,
        }
    }

    /// `coroh daemon start` for `session`, as the guest's own client would.
    fn start(&self, session: &str) -> Daemon {
        let out = self
            .cmd(&["daemon", "start", "--session", session])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "daemon start: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        Daemon {
            socket: PathBuf::from(v["socket"].as_str().unwrap()),
            token: v["token"].as_str().unwrap().to_owned(),
            pid: v["pid"].as_u64().unwrap() as u32,
        }
    }
}

/// How to reach one daemon.
struct Daemon {
    socket: PathBuf,
    token: String,
    pid: u32,
}

impl Daemon {
    fn get(&self, path: &str) -> uds::Response {
        uds::get(&self.socket, path, &[("x-coroh-token", &self.token)]).unwrap()
    }

    fn post(&self, path: &str, body: Value) -> uds::Response {
        uds::post_json(&self.socket, path, &[("x-coroh-token", &self.token)], &body).unwrap()
    }

    /// `/v1/state` once `pred` accepts it, pumping the terminal meanwhile.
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

    /// The chat entry holding `needle`.
    #[track_caller]
    fn wait_chat(&self, t: &mut Term, needle: &str) -> Value {
        let end = Instant::now() + T;
        loop {
            let v = self.get("/v1/chat?after=0").json();
            if let Some(e) = v["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|e| e["text"].as_str().is_some_and(|s| s.contains(needle)))
            {
                return e.clone();
            }
            if Instant::now() >= end {
                t.fail(&format!("the guest never got {needle}: {v}"));
            }
            t.pump(Duration::from_millis(100));
        }
    }

    /// Every row the guest holds (`GET /v1/rows`, paged) once `pred` accepts them.
    #[track_caller]
    fn wait_rows(&self, t: &mut Term, pred: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let end = Instant::now() + T;
        loop {
            let mut rows = Vec::new();
            let mut after = 0;
            loop {
                let v = self.get(&format!("/v1/rows?after={after}&limit=500")).json();
                let page = v["rows"].as_array().cloned().unwrap_or_default();
                let Some(last) = page.last().and_then(|r| r["seq"].as_u64()) else { break };
                after = last;
                rows.extend(page);
            }
            if pred(&rows) {
                return rows;
            }
            if Instant::now() >= end {
                t.fail(&format!("the guest never got the rows: {rows:#?}"));
            }
            t.pump(Duration::from_millis(100));
        }
    }

    /// The first feed event after `*after` that `pred` accepts (long-poll).
    #[track_caller]
    fn wait_event(&self, t: &mut Term, after: &mut u64, pred: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + T;
        while Instant::now() < end {
            let v = self.get(&format!("/v1/feed?after={after}&wait=1")).json();
            for e in v["events"].as_array().into_iter().flatten() {
                *after = e["n"].as_u64().unwrap_or(*after);
                if pred(e) {
                    return e.clone();
                }
            }
            if v["reset"] == true {
                *after = v["cursor"].as_u64().unwrap_or(0);
            }
            t.pump(Duration::from_millis(50));
        }
        t.fail("no such feed event")
    }
}

// ------------------------------------------------------------------ helpers

/// The repository's `plugin/coroh`.
fn repo_plugin() -> PathBuf {
    let plugin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh");
    std::fs::canonicalize(&plugin).expect("plugin/coroh")
}

/// A copy of `plugin/coroh` in a temp dir, for a test that edits it.
fn plugin_copy() -> TempDir {
    let dir = tempfile::Builder::new().prefix("coroh-e2e-mod-").tempdir().unwrap();
    copy_dir(&repo_plugin(), &dir.path().join("coroh"));
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn launch(bin: &Path, home: &ClaudeHome, host: &Person, plugin: &Path) -> Term {
    let mut cmd = CommandBuilder::new(bin);
    cmd.arg("--plugin-dir");
    cmd.arg(plugin);
    home.apply(&mut cmd);
    cmd.env("COROH_BIN", COROH);
    cmd.env("COROH_NO_RELAY", "1");
    for (k, v) in host.env() {
        cmd.env(k, v);
    }
    let mut t = Term::spawn("e2e-share", cmd, SIZE, emu::vt100).expect("spawn claude");
    t.wait_until("the prompt", T, |s| {
        s.contains("? for shortcuts") || s.contains("shift+tab to cycle")
    });
    t
}

/// Type a line as a person would and press Enter.
fn type_line(t: &mut Term, line: &str) {
    t.type_text(line);
    t.pump(Duration::from_millis(300));
    t.send(b"\r");
    t.pump(Duration::from_millis(200));
}

/// Press the pane Button drawn as `label` (the tabs `[ Room ]` and
/// `[ Chat ]`: the person's own choice of what the pane's body shows), then
/// wait for the other tab's Button, which says the press took.
#[track_caller]
fn click_text(t: &mut Term, label: &str) {
    let other = if label == "[ Room ]" { "[ Chat ]" } else { "[ Room ]" };
    let s = t.wait_text(label, T);
    let Some(at) = s.locate(label) else { t.fail(&format!("no {label}:\n{s}")) };
    t.click((at.0, at.1 + 2));
    t.wait_text(other, T);
}

/// Click `label` on the first screen row that holds `row_needle` (a pane
/// Button is drawn as `[ label ]` after its line).
#[track_caller]
fn click_on_row(t: &mut Term, s: &Screen, row_needle: &str, label: &str) {
    let Some(row) = s.find(row_needle) else { t.fail(&format!("no row holds {row_needle}:\n{s}")) };
    let Some(at) = s.rows[row].find(label) else { t.fail(&format!("no {label} on the row of {row_needle}:\n{s}")) };
    let col = s.rows[row][..at].chars().count() as u16;
    t.click((row as u16, col + 2));
}

/// The composer's text: the rows between the two full-width rules under
/// the conversation (the pane sits above them).
fn composer(s: &Screen) -> String {
    let rules: Vec<usize> = s
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.chars().filter(|&c| c == '─').count() >= 80)
        .map(|(i, _)| i)
        .collect();
    match rules.as_slice() {
        [.., a, b] => s.rows[a + 1..*b].join("\n"),
        _ => String::new(),
    }
}

/// Text with every whitespace character removed (an answer wraps).
fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn squeezed(s: &Screen) -> String {
    squeeze(&s.text())
}

/// The uuids of the session transcript's user and assistant rows (what
/// `$.session.messages` reads; command and system rows are not among them).
fn conversation_ids(home: &ClaudeHome) -> Vec<String> {
    let mut ids = Vec::new();
    let mut dirs = vec![home.config_dir().join("projects")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                for line in std::fs::read_to_string(&p).unwrap_or_default().lines() {
                    let v: Value = serde_json::from_str(line).unwrap_or(Value::Null);
                    if (v["type"] == "user" || v["type"] == "assistant") && v["uuid"].is_string() {
                        ids.push(v["uuid"].as_str().unwrap().to_owned());
                    }
                }
            }
        }
    }
    ids
}

/// Every `uuid` field in the session transcript files, any row type.
fn transcript_uuids(home: &ClaudeHome) -> Vec<String> {
    let mut ids = Vec::new();
    let mut dirs = vec![home.config_dir().join("projects")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                for line in std::fs::read_to_string(&p).unwrap_or_default().lines() {
                    let v: Value = serde_json::from_str(line).unwrap_or(Value::Null);
                    if let Some(u) = v["uuid"].as_str() {
                        ids.push(u.to_owned());
                    }
                }
            }
        }
    }
    ids
}

/// Lowercase hyphenated 8-4-4-4-12 hex, as the daemon answers row ids.
fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// A row's text.
fn text_of(r: &Value) -> &str {
    r["text"].as_str().unwrap_or_default()
}

/// The rows whose text or name holds `needle`.
fn rows_holding<'a>(rows: &'a [Value], needle: &str) -> Vec<&'a Value> {
    rows.iter()
        .filter(|r| text_of(r).contains(needle) || r["name"].as_str().is_some_and(|n| n.contains(needle)))
        .collect()
}

/// `total` of the guest's `GET /v1/rows/search?q=<needle>` (needle: plain ASCII).
fn search_total(g: &Daemon, needle: &str) -> u64 {
    let r = g.get(&format!("/v1/rows/search?q={needle}"));
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["total"].as_u64().expect("total")
}

/// `/coroh share`, `/coroh trust` (the override is new to this store), then
/// `/coroh share`: the host's daemon and the ticket.
fn trust_and_share(t: &mut Term, host: &Person) -> (Daemon, String) {
    type_line(t, "/coroh share");
    t.wait_text("not trusted yet", T);
    type_line(t, "/coroh trust");
    t.wait_until("the trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(t, "/coroh share");
    t.wait_text("this session is shared", T);
    let h = host.daemon();
    let st = h.get("/v1/state").json();
    let ticket = st["room"]["ticket"].as_str().expect("a ticket").to_owned();
    (h, ticket)
}

/// A guest daemon asks with the room's ticket and is let in by its pairing
/// code typed into the pane; Escape gives the keys back to the composer (the
/// first key typed after it is sometimes lost, so the prompts these tests
/// type start with a word they do not look for).
fn admit(t: &mut Term, h: &Daemon, guest: &Person) -> Daemon {
    let g = guest.start("e2e-guest");
    let r = g.post("/v1/join", json!({ "ticket": h.get("/v1/state").json()["room"]["ticket"], "no_relay": true }));
    assert_eq!(r.status, 202, "{}", r.text());
    let code = g.wait_state(t, "pending", |v| v["state"] == "pending")["join"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    t.wait_text(&format!("waiting: {}", guest.name), T);
    let s = t.wait_text("the code they read to you", T);
    let at = s.locate("the code they read to you").unwrap();
    t.click((at.0, at.1 + 2));
    t.type_text(&code);
    t.pump(Duration::from_millis(200));
    t.send(b"\r");
    g.wait_state(t, "joined", |v| v["state"] == "joined");
    h.wait_state(t, "the guest a member", |v| {
        v["members"].as_array().unwrap().iter().any(|m| m["name"] == guest.name && m["role"] == "guest")
    });
    t.send(b"\x1b");
    t.pump(Duration::from_millis(300));
    g
}

/// `/coroh stop`, and both daemons gone.
fn stop_all(t: &mut Term, h: &Daemon, g: &Daemon) {
    type_line(t, "/coroh stop");
    t.wait_text("stopped sharing", T);
    wait_gone(t, h.pid);
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(t, g.pid);
}

/// Whether any transcript file holds `needle` anywhere.
fn transcript_holds(home: &ClaudeHome, needle: &str) -> bool {
    let mut dirs = vec![home.config_dir().join("projects")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl")
                && std::fs::read_to_string(&p).unwrap_or_default().contains(needle)
            {
                return true;
            }
        }
    }
    false
}

/// Which transport the mod's feed uses, once it has had time to settle
/// (the stream health check is 4 s): `child` while a `coroh bridge watch`
/// runs against this socket, `poll` once a long-poll reached the daemon
/// (its log), else `stream`.
fn settled_transport(t: &mut Term, host: &Person, h: &Daemon) -> &'static str {
    let end = Instant::now() + Duration::from_secs(6);
    while Instant::now() < end {
        t.pump(Duration::from_millis(100));
    }
    let log = host.log();
    let feeds: Vec<&str> = log.lines().filter(|l| l.contains("feed request")).collect();
    assert!(!feeds.is_empty(), "the mod never opened the feed:\n{log}");
    let ps = Command::new("/bin/ps")
        .args(["-ax", "-o", "command="])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let sock = h.socket.to_string_lossy();
    if ps.is_ok_and(|p| {
        p.lines()
            .any(|l| l.contains("bridge watch") && l.contains(sock.as_ref()))
    }) {
        "child"
    } else if feeds.iter().any(|l| l.contains("wait=Some")) {
        "poll"
    } else {
        "stream"
    }
}

/// The first request whose raw body contains `marker`, as chat_leak.rs
/// scans: a plain substring match (a marker of letters, digits and dashes
/// cannot be hidden by JSON escaping; see `MockApi::requests_containing`).
fn marker_hit(all: &[Request], marker: &str) -> Option<String> {
    all.iter().find_map(|r| {
        let at = r.raw.find(marker)?;
        Some(format!(
            "request {} {} …{}…",
            r.index,
            r.path,
            window(&r.raw, at, marker.len())
        ))
    })
}

/// Where the short pairing `code` is in a request recorded at or after
/// `from`, standing alone, and absent from every request before `from` (a
/// 4-symbol code can occur by chance, as part of a hash or id).
///
/// "Alone" is judged on the decoded JSON strings of the body (the raw body
/// when it is not JSON), so a JSON escape before the code (`\n7K3Q`) does
/// not hide it. Terminal styling is taken out first, both as a break and
/// as nothing (`\x1b[1m7K3Q` and `7K\x1b[1m3Q` are both found), and a
/// literal `\n`, `\t`, `\r` or `\uXXXX` left in a twice-encoded string
/// counts as a break.
fn code_hit(all: &[Request], code: &str, from: usize) -> Option<String> {
    let found = |r: &Request| {
        texts(r).into_iter().find_map(|s| {
            let s = s.replace("\\u001b", "\x1b").replace("\\u001B", "\x1b");
            [strip_ansi(&s, " "), strip_ansi(&s, "")]
                .into_iter()
                .find_map(|s| {
                    s.match_indices(code)
                        .find(|&(i, _)| {
                            break_before(&s[..i]) && break_after(&s[i + code.len()..])
                        })
                        .map(|(i, _)| window(&s, i, code.len()).to_owned())
                })
        })
    };
    if all.iter().filter(|r| r.index < from).any(|r| found(r).is_some()) {
        return None;
    }
    all.iter()
        .filter(|r| r.index >= from)
        .find_map(|r| Some(format!("request {} {} …{}…", r.index, r.path, found(r)?)))
}

/// Every string in a request body (object keys too), or the raw body when
/// it is not JSON.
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

/// `s` with each terminal escape sequence (CSI, OSC, or ESC and one
/// character) replaced by `with`.
fn strip_ansi(s: &str, with: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cs = s.chars().peekable();
    while let Some(c) = cs.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match cs.next() {
            Some('[') => {
                for c in cs.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = cs.next() {
                    if c == '\x07' || (c == '\x1b' && cs.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
        out.push_str(with);
    }
    out
}

/// Whether text ending in `head` breaks before what follows: nothing, a
/// character other than an ASCII letter or digit, or a literal JSON escape.
fn break_before(head: &str) -> bool {
    let b = head.as_bytes();
    let Some(&last) = b.last() else { return true };
    if !last.is_ascii_alphanumeric() {
        return true;
    }
    let escaped = |n: usize| b.len() > n && b[b.len() - 1 - n] == b'\\';
    (matches!(last, b'n' | b't' | b'r' | b'b' | b'f') && escaped(1))
        || (b.len() >= 6
            && b[b.len() - 5] == b'u'
            && b[b.len() - 4..].iter().all(u8::is_ascii_hexdigit)
            && escaped(5))
}

/// Whether `tail` starts with a break: nothing, or a character other than
/// an ASCII letter or digit.
fn break_after(tail: &str) -> bool {
    tail.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())
}

/// Up to 100 bytes either side of `s[at..at + len]`.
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

/// The leak scan itself, without Claude: these run on every `cargo test`.
#[test]
fn leak_scan_finds_escaped_and_styled_codes() {
    let req = |index: usize, body: Value| Request {
        index,
        method: "POST".into(),
        path: "/v1/messages".into(),
        raw: body.to_string(),
        body,
    };
    let text = |index: usize, s: &str| {
        req(
            index,
            json!({"messages": [{"role": "user", "content": [{"type": "text", "text": s}]}]}),
        )
    };
    let code = "7K3Q";
    // A code that starts a line is `\n7K3Q` in the raw body.
    assert!(text(0, "the code is\n7K3Q").raw.contains("\\n7K3Q"));
    for s in [
        "the code is\n7K3Q",
        "\t7K3Q\r",
        "\u{1b}[1m7K3Q\u{1b}[0m",
        "7K\u{1b}[1m3Q",
        "\u{1b}]8;;x\u{7}7K3Q",
        "twice encoded: \\n7K3Q",
        "twice encoded: \\u001b[1m7K3Q",
        "twice encoded: \\u00e97K3Q",
        "code: 7K3Q.",
    ] {
        assert!(code_hit(&[text(0, s)], code, 0).is_some(), "missed in {s:?}");
    }
    // Inside a longer run of letters and digits: chance, not a leak.
    for s in ["ab7K3Qcd", "x7K3Q", "7K3Qx", "sha 0f7K3Q9a"] {
        assert!(code_hit(&[text(0, s)], code, 0).is_none(), "false hit in {s:?}");
    }
    // In a request before the join: chance, not a leak.
    let both = [text(0, "id 7K3Q"), text(1, "id 7K3Q")];
    assert!(code_hit(&both, code, 1).is_none());
    assert!(code_hit(&both[1..], code, 1).is_some());
    // A body that is not JSON is scanned raw.
    let raw = Request {
        index: 0,
        method: "POST".into(),
        path: "/x".into(),
        body: Value::Null,
        raw: "not json \\u001b[1m7K3Q {".into(),
    };
    assert!(code_hit(&[raw], code, 0).is_some());
    // Markers match anywhere, even glued to other letters.
    let m = "MARKER-PANE-0A1B2C3D";
    assert!(marker_hit(&[text(0, &format!("x{m}y"))], m).is_some());
    assert!(marker_hit(&[text(0, &format!("\n{m}"))], m).is_some());
    assert!(marker_hit(&[text(0, "MARKER-PANE-0A1B2C3")], m).is_none());
}

#[track_caller]
fn wait_gone(t: &mut Term, pid: u32) {
    let end = Instant::now() + T;
    while Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        if Instant::now() >= end {
            t.fail(&format!("daemon pid {pid} still running"));
        }
        t.pump(Duration::from_millis(100));
    }
}

fn artifacts_dir() -> PathBuf {
    let dir = std::env::var_os("COROH_E2E_ARTIFACTS")
        .map_or_else(|| std::env::temp_dir().join("coroh-e2e"), PathBuf::from);
    std::fs::create_dir_all(&dir).expect("artifacts dir");
    dir
}

/// The screen at a step, addresses and tickets blanked, for reading a run.
fn snap(step: &str, s: &Screen) {
    let _ = std::fs::write(
        artifacts_dir().join(format!("e2e-share-screen-{step}.txt")),
        norm::private_text(&s.text()),
    );
}

fn dump_requests(all: &[Request]) {
    let doc: Vec<Value> =
        all.iter().map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": norm::private_text(&r.raw) })).collect();
    let _ = std::fs::write(
        artifacts_dir().join("e2e-share-requests.json"),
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
