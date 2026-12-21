//! The guest mod in the real Claude Code, end to end (Phase 2, checkpoint L):
//! two Claude Codes, each in its own PTY against its own mock Messages API,
//! with its own ClaudeHome, coroh config and runtime dir, `--plugin-dir
//! plugin/coroh`, `COROH_BIN` pointing at this build (trusted by `/coroh
//! trust`) and `COROH_NO_RELAY=1`.
//!
//! 1. The host types a prompt with a private marker, then `/coroh share`.
//! 2. The guest types a prompt (its request lists no coroh tool), then
//!    `/coroh join <ticket>`; its pane shows the pairing code, which the
//!    host types into the host pane.
//! 3. The host types a prompt with a row marker; the guest's daemon gets it,
//!    and the guest's pane draws the Prompt row, then the Reply row.
//! 4. Chat both ways, typed into each pane's chat Input; each pane shows the
//!    other's line.
//! 5. The guest asks its Claude about the session: the guest's mock answers
//!    with a `mcp__coroh__session_search` call for a part of the row marker
//!    (its own needle, so the marker itself is never in the call), and the
//!    next request carries a tool result holding `<coroh-session host="` and
//!    the marker (the request before it listed the three coroh tools and
//!    carried the join row). The guest's Claude runs with `--allowedTools`
//!    naming the three: auto mode's server-side check cannot reach the mock.
//! 6. The host types `/coroh stop`; the guest's pane shows the ended
//!    sentence; the guest's next prompt carries the leave row. Claude Code
//!    keeps the tool list a thread has sent, so that thread still lists the
//!    tools (with the engine's note that they are no longer available): the
//!    mock calls `session_recent` and the engine refuses the call itself
//!    (the tool was disposed; the mod's own guard would answer its fixed
//!    error instead). After `/clear`, a prompt lists no coroh tool.
//!
//! Every recorded request of both mocks is scanned: the chat markers and the
//! pairing code reach neither; the host's pre-share marker never reaches the
//! guest's; the guest's own prompt never reaches the host's; the host's row
//! marker reaches the guest's only inside a tool result's
//! `<coroh-session host="…">` block. No guest request before the join or
//! after `/clear` lists a coroh tool. On a failure
//! the requests are written to `$COROH_E2E_ARTIFACTS` (else the temp dir).
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use coroh_testkit::claude::{self, ClaudeHome};
use coroh_testkit::mock::{MockApi, Reply, Request};
use coroh_testkit::{Screen, Term, emu, norm, uds};
use portable_pty::CommandBuilder;
use serde_json::{Value, json};
use tempfile::TempDir;

const COROH: &str = env!("CARGO_BIN_EXE_coroh");
/// Generous: a cold Claude Code start and iroh dials on a slow CI machine.
const T: Duration = Duration::from_secs(60);
const MOCK_REPLY: &str = "MOCK-REPLY-E2E";
const SIZE: (u16, u16) = (160, 50);
const TOOLS: [&str; 3] = ["mcp__coroh__session_search", "mcp__coroh__session_recent", "mcp__coroh__session_summary"];
/// The rows the mod appends for the guest's Claude (hooks/guest.ts).
const JOIN_ROW_HEAD: &str = "[coroh] This user joined a shared Claude Code session as a guest.";
const LEAVE_ROW: &str = "[coroh] The shared session ended. The coroh tools are gone.";
/// The pane's fixed notice, as far as one 71-column pane line holds it.
const WATCHING_HEAD: &str = "You are watching hana's Claude Code session.";
const HOST_CLOSED: &str = "The host closed the room.";
/// What a coroh tool answers once the room ended (hooks/guest.ts).
const ENDED: &str = "the shared session has ended";
/// How the engine answers a call of a tool no longer on its list.
const NO_SUCH_TOOL: &str = "No such tool available";
/// The opening of a block the guest daemon framed.
const BLOCK_OPEN: &str = "<coroh-session host=\"";
const BLOCK_CLOSE: &str = "</coroh-session>";

#[test]
fn guest_watches_asks_its_claude_and_is_told_of_the_end() {
    let Some(bin) = claude::require() else { return };
    eprintln!("Claude Code: {}", claude_version(&bin));
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let tag = format!("{:08X}", rand::random::<u32>());
    let host_private = format!("MARKER-HOSTPRE-{tag}");
    let guest_private = format!("MARKER-GUESTPRE-{tag}");
    let row_marker = format!("MARKER-ROW-{tag}");
    // What the guest's mock searches for: part of the row marker, so the
    // marker itself is never in the assistant's tool call.
    let row_query = format!("ROW-{tag}");
    let host_chat = format!("MARKER-HCHAT-{tag}");
    let guest_chat = format!("MARKER-GCHAT-{tag}");
    let ask = format!("ASK-SESSION-{tag}");
    let answered = format!("GUEST-ANSWERED-{tag}");
    let late = format!("LATE-{tag}");
    let ended_seen = format!("ENDED-SEEN-{tag}");
    let fresh = format!("FRESH-{tag}");

    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = {
        let (ask, answered, row, late, ended_seen) =
            (ask.clone(), answered.clone(), row_query.clone(), late.clone(), ended_seen.clone());
        MockApi::start(move |r| {
            // The last user turn may hold an earlier tool result and the next
            // prompt together, so the newest tool result decides first.
            if !r.has_tools() {
                Reply::Text(MOCK_REPLY.into())
            } else if r.has_tool_result() && result_is_error(r) {
                Reply::Text(format!("{MOCK_REPLY} {ended_seen}"))
            } else if r.last_user_text().contains(&late) {
                // After the end: the thread still lists the tools (see step
                // 6); a call must answer the fixed error.
                Reply::ToolUse { name: TOOLS[1].into(), input: json!({}) }
            } else if r.has_tool_result() {
                Reply::Text(format!("{MOCK_REPLY} {answered}"))
            } else if r.last_user_text().contains(&ask) {
                Reply::ToolUse { name: TOOLS[0].into(), input: json!({ "query": row }) }
            } else {
                Reply::Text(MOCK_REPLY.into())
            }
        })
    };
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let mut ht = launch(&bin, &host_home, &host, "e2e-guest-host", &[]);
    // Auto mode (the default) checks each tool call on the server, which the
    // mock cannot answer: Claude Code then stops the turn and asks. The
    // three tools are allowed by name so the call runs.
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-guest-guest", &["--allowedTools", &TOOLS.join(",")]);

    // 1. Host: a private prompt, then share.
    type_line(&mut ht, &format!("before sharing {host_private}"));
    ht.wait_until("the host's first reply", T, |s| s.contains(MOCK_REPLY));
    ht.settle(Duration::from_secs(1), Duration::from_secs(4));
    let (h, ticket) = trust_and_share(&mut ht, &host);

    // 2. Guest: a prompt before joining (no coroh tool), then join.
    type_line(&mut gt, &format!("before joining {guest_private}"));
    let before = guest_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&guest_private))
        .expect("the guest's first prompt reached its mock");
    assert_eq!(coroh_tools(&before), Vec::<String>::new(), "coroh tools before joining");
    gt.wait_until("the guest's first reply", T, |s| s.contains(MOCK_REPLY));
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let host_before_join = host_mock.mark();
    let guest_before_join = guest_mock.mark();
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(&mut gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("askingtojoin"));
    let g = guest.daemon();
    let code = g.wait_state(&mut gt, "pending", |v| v["state"] == "pending")["join"]["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let s = gt.wait_text(&format!("pairing code {code}: read this code to the host"), T);
    snap("1-guest-pending", &s);
    assert!(s.contains(WATCHING_HEAD), "no watching notice:\n{s}");

    // The host types the code into its pane.
    ht.wait_text(&format!("waiting: {}", guest.name), T);
    let s = ht.wait_text("the code they read to you", T);
    snap("1b-host-request", &s);
    assert!(s.contains("Join requests: 1 waiting"), "no requests box:\n{s}");
    let at = s.locate("the code they read to you").unwrap();
    ht.click((at.0, at.1 + 2));
    ht.type_text(&code);
    ht.pump(Duration::from_millis(200));
    ht.send(b"\r");
    g.wait_state(&mut gt, "joined", |v| v["state"] == "joined");
    h.wait_state(&mut ht, "the guest a member", |v| {
        v["members"].as_array().unwrap().iter().any(|m| m["name"] == guest.name && m["role"] == "guest")
    });
    let s = gt.wait_text("hana's session:", T);
    snap("2-guest-joined", &s);
    ht.send(b"\x1b");
    ht.pump(Duration::from_millis(300));

    // 3. A host prompt with the row marker reaches the guest's daemon.
    type_line(&mut ht, &format!("please answer {row_marker}"));
    host_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&row_marker))
        .unwrap_or_else(|| ht.fail("the host's prompt never reached its mock"));
    ht.settle(Duration::from_secs(1), Duration::from_secs(6));
    wait_rows(&g, &mut gt, &row_marker);
    // The guest's pane: the host's speaker line, the Prompt row under it,
    // then the host Claude's speaker line and its Reply under that (the
    // guest's own transcript draws no `● Claude` in the pane's column).
    let speaker = format!("› {}", host.name);
    let s = gt.wait_until("the Prompt and Reply rows in the guest's pane", T, |s| {
        let Some(p) = pane_row(s, &row_marker) else { return false };
        let who = (0..p).rev().find(|&r| pane_text(s, r).contains(&speaker));
        let claude = (p + 1..s.rows.len()).find(|&r| pane_text(s, r).contains("● Claude"));
        let reply = claude.and_then(|c| (c + 1..s.rows.len()).find(|&r| pane_text(s, r).contains(MOCK_REPLY)));
        who.is_some() && reply.is_some()
    });
    snap("2b-guest-rows", &s);
    // The Room tab: people and the details; then back to the transcript.
    click_text(&mut gt, "[ Room ]");
    let s = gt.wait_text(&format!("guest: {}", guest.name), T);
    snap("2c-guest-room", &s);
    assert!(s.contains("binary "), "no binary line on the Room tab:\n{s}");
    click_text(&mut gt, "[ Chat ]");
    gt.wait_text(MOCK_REPLY, T);

    // 4. Chat both ways through the panes.
    let s = ht.wait_text("to people, not to Claude", T);
    let at = s.locate("to people, not to Claude").unwrap();
    ht.click((at.0, at.1 + 2));
    ht.type_text(&format!("hello {host_chat}"));
    ht.pump(Duration::from_millis(200));
    ht.send(b"\r");
    gt.wait_text(&host_chat, T);
    let s = gt.wait_text("to people, not to Claude", T);
    let at = s.locate("to people, not to Claude").unwrap();
    gt.click((at.0, at.1 + 2));
    gt.type_text(&format!("hi back {guest_chat}"));
    gt.pump(Duration::from_millis(200));
    gt.send(b"\r");
    let s = ht.wait_text(&guest_chat, T);
    snap("3-host-chat", &s);
    let s = gt.wait_text(&guest_chat, T);
    snap("4-guest-chat", &s);
    to_composer(&mut ht);
    to_composer(&mut gt);

    // 5. The guest asks its Claude; the mock calls session_search.
    let asked_from = guest_mock.mark();
    type_line(&mut gt, &format!("what is the host doing {ask}"));
    let asked = guest_mock
        .wait_for(T, |r| r.index >= asked_from && r.has_tools() && r.last_user_text().contains(&ask))
        .unwrap_or_else(|| gt.fail("the guest's question never reached its mock"));
    let mut listed = coroh_tools(&asked);
    listed.sort();
    let mut want = TOOLS.map(String::from).to_vec();
    want.sort();
    assert_eq!(listed, want, "coroh tools while joined");
    // The specs say `isDeferred: false`, but Claude Code lists a tool that
    // joins a thread already under way behind ToolSearch (`defer_loading`).
    // Reported, not required.
    let deferred: Vec<bool> = TOOLS.iter().map(|t| tool_spec(&asked, t).unwrap()["defer_loading"] == true).collect();
    eprintln!("coroh tools while joined: {listed:?}; defer_loading: {deferred:?}");
    assert!(texts(&asked).iter().any(|s| s.contains(JOIN_ROW_HEAD)), "no join row in the guest's request");
    no_permission_prompt(&mut gt, &guest_mock, asked_from);
    let result = guest_mock
        .wait_for(T, |r| r.index >= asked_from && r.has_tools() && r.has_tool_result())
        .unwrap_or_else(|| {
            dump_requests("guest", &guest_mock.requests());
            gt.fail("no request carried the tool result")
        });
    let block = tool_result_text(&result);
    eprintln!(
        "tool result ({} chars) starts: {:?}",
        block.chars().count(),
        block.chars().take(120).collect::<String>()
    );
    assert!(block.contains("<coroh-session host=\""), "no session block in the tool result: {block}");
    assert!(block.contains(&row_marker), "no row marker in the tool result: {block}");
    assert!(!result_is_error(&result), "the tool result is an error: {block}");
    snap("5-guest-answered", &gt.wait_text(&answered, T));

    // 6. The host stops; the guest's pane says so; the tools are taken off.
    type_line(&mut ht, "/coroh stop");
    ht.wait_text("stopped sharing", T);
    let s = gt.wait_text(HOST_CLOSED, T);
    snap("6-guest-ended", &s);
    wait_gone(&mut ht, h.pid);
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    to_composer(&mut gt);
    let late_from = guest_mock.mark();
    type_line(&mut gt, &format!("after the end {late}"));
    let after = guest_mock
        .wait_for(T, |r| r.index >= late_from && r.has_tools() && r.last_user_text().contains(&late))
        .unwrap_or_else(|| gt.fail("the guest's last prompt never reached its mock"));
    let leave_rows = texts(&after).iter().filter(|s| s.contains(LEAVE_ROW)).count();
    assert!(leave_rows >= 1, "no leave row in the guest's request after the end");
    // `dispose()` takes a tool off the session's list; Claude Code keeps the
    // `tools` a thread has sent (its prompt cache) and tells the model they
    // are no longer available. A call is refused.
    let still = coroh_tools(&after);
    let gone_note = texts(&after).iter().any(|s| s.contains("no longer available") && s.contains(TOOLS[0]));
    let ended_call = guest_mock
        .wait_for(T, |r| r.index > after.index && r.has_tools() && r.has_tool_result())
        .unwrap_or_else(|| gt.fail("no request carried the after-the-end tool result"));
    let ended_text = tool_result_text(&ended_call);
    eprintln!(
        "after the end, same thread: coroh tools listed {still:?}; engine note that they are no longer available: {gone_note}; a session_recent call answered is_error={} {ended_text:?}",
        result_is_error(&ended_call)
    );
    if !result_is_error(&ended_call) {
        dump_requests("guest", &guest_mock.requests());
    }
    assert!(result_is_error(&ended_call), "the call after the end is no error: {ended_text}");
    // Taken off the list (disposed), the engine refuses the call itself and
    // says the tools are gone; a tool still registered would reach the mod's
    // guard, which answers ENDED: that means the end path did not dispose.
    assert!(!ended_text.contains(ENDED), "the tool was still registered after the end (the mod's guard answered): {ended_text}");
    assert!(ended_text.contains(NO_SUCH_TOOL), "the call after the end: {ended_text}");
    assert!(gone_note, "no engine note that the coroh tools are no longer available");
    assert!(!ended_text.contains("<coroh-session"), "the call after the end read the session: {ended_text}");
    gt.wait_text(&ended_seen, T);
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    // A new thread: no coroh tool at all.
    type_line(&mut gt, "/clear");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let fresh_from = guest_mock.mark();
    type_line(&mut gt, &format!("in a new thread {fresh}"));
    let fresh_req = guest_mock
        .wait_for(T, |r| r.index >= fresh_from && r.has_tools() && r.last_user_text().contains(&fresh))
        .unwrap_or_else(|| gt.fail("the guest's prompt after /clear never reached its mock"));
    assert_eq!(coroh_tools(&fresh_req), Vec::<String>::new(), "coroh tools in a new thread after the end");
    gt.settle(Duration::from_secs(2), Duration::from_secs(6));

    // 7. Leaks, over every request of both mocks.
    let (hall, gall) = (host_mock.requests(), guest_mock.requests());
    let mut leaks = Vec::new();
    for (who, all, from) in [("host", &hall, host_before_join), ("guest", &gall, guest_before_join)] {
        for m in [&host_chat, &guest_chat] {
            if let Some(hit) = marker_hit(all, m) {
                leaks.push(format!("{who}: chat marker {m}: {hit}"));
            }
        }
        if let Some(hit) = code_hit(all, &code, from) {
            leaks.push(format!("{who}: pairing code {code}: {hit}"));
        }
    }
    if let Some(hit) = marker_hit(&gall, &host_private) {
        leaks.push(format!("guest: host-private marker: {hit}"));
    }
    if let Some(hit) = marker_hit(&hall, &guest_private) {
        leaks.push(format!("host: guest-private marker: {hit}"));
    }
    if let Some(hit) = marker_hit(&hall, &ask) {
        leaks.push(format!("host: the guest's question: {hit}"));
    }
    for r in &gall {
        if let Some(hit) = outside_blocks(r, &row_marker) {
            leaks.push(format!("guest: the host's row marker outside a session block: {hit}"));
        }
    }
    // No coroh tool before the join, or in the thread after /clear.
    for r in gall.iter().filter(|r| r.index < guest_before_join || r.index >= fresh_from) {
        let listed = coroh_tools(r);
        assert!(listed.is_empty(), "guest request {} lists coroh tools outside the room: {listed:?}", r.index);
    }
    if !leaks.is_empty() {
        dump_requests("host", &hall);
        dump_requests("guest", &gall);
        let _ = ht.save_transcript();
        let _ = gt.save_transcript();
    }
    assert!(leaks.is_empty(), "reached a model request:\n{}\nrequests: {}", leaks.join("\n"), artifacts_dir().display());
    // The guest's daemon never held the host's pre-share prompt.
    let r = g.get(&format!("/v1/rows/search?q={host_private}"));
    assert_eq!(r.json()["total"], 0, "{}", r.text());
    eprintln!(
        "requests: host {}, guest {}; leave rows in the last guest request: {leave_rows}",
        hall.len(),
        gall.len()
    );

    // The guest leaves: its daemon goes.
    type_line(&mut gt, "/coroh stop");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g.pid);
    drop(ht);
    drop(gt);
}

// ------------------------------------------------------------------ requests

/// The coroh tools a messages request lists, in order.
fn coroh_tools(r: &Request) -> Vec<String> {
    r.body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["name"].as_str())
        .filter(|n| n.starts_with("mcp__coroh__"))
        .map(str::to_owned)
        .collect()
}

fn tool_spec<'a>(r: &'a Request, name: &str) -> Option<&'a Value> {
    r.body["tools"].as_array()?.iter().find(|t| t["name"] == name)
}

/// The newest tool_result block of the last user turn.
fn tool_result(r: &Request) -> Value {
    r.body["messages"]
        .as_array()
        .and_then(|ms| ms.iter().rev().find(|m| m["role"] == "user"))
        .and_then(|m| m["content"].as_array())
        .and_then(|c| c.iter().rev().find(|b| b["type"] == "tool_result"))
        .cloned()
        .unwrap_or(Value::Null)
}

/// The tool result's text (a string, or its text blocks joined).
fn tool_result_text(r: &Request) -> String {
    match &tool_result(r)["content"] {
        Value::String(s) => s.clone(),
        Value::Array(bs) => bs.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(""),
        _ => String::new(),
    }
}

fn result_is_error(r: &Request) -> bool {
    tool_result(r)["is_error"] == true
}

/// Until a request carries a tool result; a permission dialog fails the
/// test (the three tools are allowed by `--allowedTools`; without it Claude
/// Code asks "Do you want to proceed?" in default mode, and in auto mode
/// says it cannot check the call against the mock).
#[track_caller]
fn no_permission_prompt(t: &mut Term, mock: &MockApi, from: usize) {
    let end = Instant::now() + T;
    while Instant::now() < end {
        if mock.requests_since(from).iter().any(|r| r.has_tool_result()) {
            return;
        }
        let s = t.screen();
        if s.contains("Do you want to proceed?") || s.contains("Auto mode can't check actions") {
            snap("5a-permission", &s);
            t.fail("a permission dialog for a coroh tool");
        }
        t.pump(Duration::from_millis(100));
    }
}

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

/// Where `marker` is in a request other than inside a `<coroh-session
/// host="…">` block of a tool result's text (the only place the guest's
/// Claude may read the host's session), if anywhere.
fn outside_blocks(r: &Request, marker: &str) -> Option<String> {
    fn inside(text: &str, at: usize) -> bool {
        let (head, tail) = text.split_at(at);
        let open = head.rfind(BLOCK_OPEN);
        let closed = head.rfind(BLOCK_CLOSE);
        open.is_some_and(|o| closed.is_none_or(|c| c < o)) && tail.contains(BLOCK_CLOSE)
    }
    fn walk(v: &Value, marker: &str, out: &mut Vec<String>) {
        match v {
            Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("tool_result") => {
                let text = match &v["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(bs) => bs.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(""),
                    _ => String::new(),
                };
                for (at, _) in text.match_indices(marker) {
                    if !inside(&text, at) {
                        out.push(format!("tool_result …{}…", window(&text, at, marker.len())));
                    }
                }
                // Nothing else of the result may hold it: its other fields,
                // or a content part that is not text.
                let others = o.iter().filter(|(k, _)| k.as_str() != "content").map(|(k, f)| format!("{k}{f}"));
                let parts = v["content"].as_array().into_iter().flatten().filter(|b| b["type"] != "text").map(Value::to_string);
                if let Some(x) = others.chain(parts).find(|x| x.contains(marker)) {
                    out.push(format!("tool_result, not its text: {x}"));
                }
            }
            Value::Object(o) => o.iter().for_each(|(k, v)| {
                if k.contains(marker) {
                    out.push(format!("key {k}"));
                }
                walk(v, marker, out);
            }),
            Value::Array(a) => a.iter().for_each(|v| walk(v, marker, out)),
            Value::String(s) => {
                if let Some(at) = s.find(marker) {
                    out.push(format!("…{}…", window(s, at, marker.len())));
                }
            }
            _ => {}
        }
    }
    if r.body.is_null() {
        let at = r.raw.find(marker)?;
        return Some(format!("request {} (raw) …{}…", r.index, window(&r.raw, at, marker.len())));
    }
    let mut out = Vec::new();
    walk(&r.body, marker, &mut out);
    out.first().map(|hit| format!("request {} {} {hit}", r.index, r.path))
}

/// The first request whose raw body contains `marker` (plain substring).
fn marker_hit(all: &[Request], marker: &str) -> Option<String> {
    all.iter().find_map(|r| {
        let at = r.raw.find(marker)?;
        Some(format!("request {} {} …{}…", r.index, r.path, window(&r.raw, at, marker.len())))
    })
}

/// The pairing code standing alone in a decoded string of a request at or
/// after `from`, and absent from every request before it (as e2e_share.rs).
fn code_hit(all: &[Request], code: &str, from: usize) -> Option<String> {
    let found = |r: &Request| {
        texts(r).into_iter().find_map(|s| {
            let s = s.replace("\\u001b", "\x1b").replace("\\u001B", "\x1b");
            [strip_ansi(&s, " "), strip_ansi(&s, "")].into_iter().find_map(|s| {
                s.match_indices(code)
                    .find(|&(i, _)| break_before(&s[..i]) && break_after(&s[i + code.len()..]))
                    .map(|(i, _)| window(&s, i, code.len()).to_owned())
            })
        })
    };
    if all.iter().filter(|r| r.index < from).any(|r| found(r).is_some()) {
        return None;
    }
    all.iter().filter(|r| r.index >= from).find_map(|r| Some(format!("request {} {} …{}…", r.index, r.path, found(r)?)))
}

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

fn break_before(head: &str) -> bool {
    let b = head.as_bytes();
    let Some(&last) = b.last() else { return true };
    if !last.is_ascii_alphanumeric() {
        return true;
    }
    let escaped = |n: usize| b.len() > n && b[b.len() - 1 - n] == b'\\';
    (matches!(last, b'n' | b't' | b'r' | b'b' | b'f') && escaped(1))
        || (b.len() >= 6 && b[b.len() - 5] == b'u' && b[b.len() - 4..].iter().all(u8::is_ascii_hexdigit) && escaped(5))
}

fn break_after(tail: &str) -> bool {
    tail.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())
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
        let mut c = Command::new(COROH);
        c.args(["id", "new", name, "--name", name]).env_clear().current_dir(p.cfg.path());
        for k in ["PATH", "TMPDIR"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.env("HOME", p.cfg.path()).env("USER", name).env("COROH_NO_RELAY", "1");
        for (k, v) in p.env() {
            c.env(k, v);
        }
        let out = c.output().unwrap();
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

    /// The one daemon the mod started, from its info file.
    #[track_caller]
    fn daemon(&self) -> Daemon {
        let files: Vec<PathBuf> = std::fs::read_dir(self.rt.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        assert_eq!(files.len(), 1, "one info file in {}: {files:?}", self.rt.path().display());
        let v: Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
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
    fn get(&self, path: &str) -> uds::Response {
        uds::get(&self.socket, path, &[("x-coroh-token", &self.token)]).unwrap()
    }

    fn post(&self, path: &str, body: Value) -> uds::Response {
        uds::post_json(&self.socket, path, &[("x-coroh-token", &self.token)], &body).unwrap()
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

/// Until the guest's daemon holds a row with `needle`.
#[track_caller]
fn wait_rows(g: &Daemon, t: &mut Term, needle: &str) {
    let end = Instant::now() + T;
    loop {
        let r = g.get(&format!("/v1/rows/search?q={needle}"));
        if r.status == 200 && r.json()["total"].as_u64().unwrap_or(0) > 0 {
            return;
        }
        if Instant::now() >= end {
            t.fail(&format!("the guest's daemon never got {needle}"));
        }
        t.pump(Duration::from_millis(100));
    }
}

// ------------------------------------------------------------------ terminal

fn launch(bin: &Path, home: &ClaudeHome, who: &Person, label: &str, args: &[&str]) -> Term {
    let plugin = std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh")).expect("plugin/coroh");
    let mut cmd = CommandBuilder::new(bin);
    cmd.arg("--plugin-dir");
    cmd.arg(plugin);
    cmd.args(args);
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

/// `/coroh share`, `/coroh trust`, `/coroh share`: the host's daemon and ticket.
fn trust_and_share(t: &mut Term, host: &Person) -> (Daemon, String) {
    type_line(t, "/coroh share");
    t.wait_text("not trusted yet", T);
    type_line(t, "/coroh trust");
    t.wait_until("the trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(t, "/coroh share");
    t.wait_text("this session is shared", T);
    let h = host.daemon();
    let ticket = h.get("/v1/state").json()["room"]["ticket"].as_str().expect("a ticket").to_owned();
    (h, ticket)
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

/// Give the keys back to the composer: Escape, then a click on its line
/// (the last row that starts with the prompt mark). The first key typed
/// after it is sometimes lost, so the prompts typed next start with a word
/// the test does not look for.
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

/// The column the coroh pane's text starts at (its header's first column).
fn pane_col(s: &Screen) -> Option<usize> {
    s.locate("coroh · guest").map(|(_, c)| usize::from(c))
}

/// Row `row` of the screen from the pane's column on.
fn pane_text(s: &Screen, row: usize) -> String {
    let col = pane_col(s).unwrap_or(0);
    s.rows.get(row).map(|r| r.chars().skip(col).collect()).unwrap_or_default()
}

/// The first screen row whose pane part holds `needle`.
fn pane_row(s: &Screen, needle: &str) -> Option<usize> {
    pane_col(s)?;
    (0..s.rows.len()).find(|&r| pane_text(s, r).contains(needle))
}

fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn squeezed(s: &Screen) -> String {
    squeeze(&s.text())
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
    let _ = std::fs::write(artifacts_dir().join(format!("e2e-guest-screen-{step}.txt")), norm::private_text(&s.text()));
}

fn dump_requests(who: &str, all: &[Request]) {
    let doc: Vec<Value> = all
        .iter()
        .map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": norm::private_text(&r.raw) }))
        .collect();
    let _ = std::fs::write(
        artifacts_dir().join(format!("e2e-guest-requests-{who}.json")),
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
