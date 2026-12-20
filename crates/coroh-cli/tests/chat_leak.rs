//! The chat-leak probe (Phase 2, checkpoint A): does text typed as an
//! argument of a mod-served slash command (`/coroh say <marker>`) reach any
//! later model request?
//!
//! The real Claude Code runs in a PTY against the mock Messages API with
//! `plugin/coroh` loaded by `--plugin-dir`. Four cases, each a fresh Claude
//! with its own marker: typed while idle; typed while a turn is held open
//! (queued); typed while a tool turn is held open; and typed while a turn is
//! held open with the command registered `immediate`. The shipping mod never
//! registers it `immediate`, so that last case loads the test-only fixture
//! `tests/fixtures/coroh-immediate` instead (the same command and answers,
//! registered `immediate`). Every recorded request
//! of any path is then scanned for the marker and for the command's answer.
//!
//! The finding is recorded, not judged: the table is printed and written to
//! `$COROH_E2E_ARTIFACTS/chat-leak.json` (else the temp dir), and the test
//! fails only when the engine's behaviour differs from [`EXPECTED`]. A change
//! means `TYPED_SAY_OK` in plugin/coroh/hooks/register.tsx and DESIGN.md §12
//! must be revisited.
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use coroh_testkit::claude::{self, ClaudeHome};
use coroh_testkit::emu;
use coroh_testkit::mock::{Gate, MockApi, Reply, Request};
use coroh_testkit::{Screen, Term};
use portable_pty::CommandBuilder;
use serde_json::{Value, json};

const T: Duration = Duration::from_secs(60);
/// How long a held reply waits for the test before giving up on its own.
const HOLD: Duration = Duration::from_secs(120);
/// How long the test watches for the command's answer while the turn is held.
const WATCH_HELD: Duration = Duration::from_secs(5);
/// How long the test waits for the answer once the turn is over.
const WATCH_AFTER: Duration = Duration::from_secs(20);

/// The answer the mod shows while `say` is allowed, as drawn (the engine
/// puts the plugin's name before it), and its scan token.
const ANSWER_OK: &str = "coroh: not sharing";
const ANSWER_OK_TOKEN: &str = "COROH-ANSWER-7Q";
/// The answer while `say` is refused; it has no token, so the scan looks
/// for the sentence (plain ASCII words and spaces: JSON escapes none of it).
const ANSWER_REFUSED: &str = "use the chat box in the coroh pane";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    Idle,
    Busy,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    name: &'static str,
    lane: Lane,
    /// The held turn calls a tool, and the hold is on the tool-result request.
    tool: bool,
    /// Load `tests/fixtures/coroh-immediate` (`/coroh` registered
    /// `immediate`) instead of `plugin/coroh`.
    immediate: bool,
    marker: &'static str,
}

const CASES: &[Case] = &[
    Case { name: "idle", lane: Lane::Idle, tool: false, immediate: false, marker: "ZEBRA-IDLE-Q1" },
    Case { name: "busy-queued", lane: Lane::Busy, tool: false, immediate: false, marker: "ZEBRA-BUSY-Q2" },
    Case { name: "busy-tool", lane: Lane::Busy, tool: true, immediate: false, marker: "ZEBRA-TOOL-Q3" },
    Case { name: "busy-immediate", lane: Lane::Busy, tool: false, immediate: true, marker: "ZEBRA-IMMED-Q4" },
];

/// What one case observed (the part [`EXPECTED`] pins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Finding {
    /// The typed marker is in some recorded request.
    marker_leaked: bool,
    /// The command's answer text is in some recorded request.
    answer_leaked: bool,
    /// The command's answer was drawn at all.
    answer_shown: bool,
    /// Busy lanes: the answer was drawn while the turn was still held.
    answered_while_held: Option<bool>,
}

/// Observed on Claude Code 2.1.353 (macOS, 2026-12-19), with the mod's
/// answer both as `not sharing (COROH-ANSWER-7Q)` and as the refusal:
/// - every lane: the request after the command carries the typed line as
///   `<command-name>/coroh</command-name> … <command-args>say MARKER</command-args>`
///   in a user message (not attached mid-turn: the first request holding it
///   is the next turn's, even when a tool round followed the typing);
/// - idle and queued runs keep the display-only answer out of requests;
/// - an `immediate` run consumes the line at once (no "Queued" line) but its
///   answer is drawn only after the turn and does go into the next request,
///   as `<local-command-stdout>…</local-command-stdout>`.
///
/// See DESIGN.md §12.
const EXPECTED: &[(&str, Finding)] = &[
    ("idle", Finding { marker_leaked: true, answer_leaked: false, answer_shown: true, answered_while_held: None }),
    ("busy-queued", Finding { marker_leaked: true, answer_leaked: false, answer_shown: true, answered_while_held: Some(false) }),
    ("busy-tool", Finding { marker_leaked: true, answer_leaked: false, answer_shown: true, answered_while_held: Some(false) }),
    ("busy-immediate", Finding { marker_leaked: true, answer_leaked: true, answer_shown: true, answered_while_held: Some(false) }),
];

/// Where a scan found something.
#[derive(Clone, Debug)]
struct Hit {
    path: String,
    /// JSON pointer to the string holding it, when the body is JSON.
    pointer: Option<String>,
    /// About 200 characters around the first occurrence.
    window: String,
}

struct Observed {
    case: Case,
    finding: Finding,
    marker_hit: Option<Hit>,
    answer_hit: Option<Hit>,
    answer_text: Option<&'static str>,
    /// Busy lanes: the held screen showed the line as queued (recorded, not
    /// pinned: it depends on the engine's wording).
    queued_while_held: Option<bool>,
    requests: usize,
}

#[test]
fn typed_coroh_command_text_and_the_model() {
    let Some(bin) = claude::require() else { return };
    let version = claude_version(&bin);
    let observed: Vec<Observed> = CASES.iter().map(|c| run_case(&bin, *c)).collect();
    let saved = record(&version, &observed);
    eprintln!("chat-leak findings written to {}", saved.display());

    let mut changed = Vec::new();
    for o in &observed {
        let want = EXPECTED.iter().find(|(n, _)| *n == o.case.name).map(|(_, f)| *f);
        if want != Some(o.finding) {
            changed.push(format!(
                "  {} (lane {:?}{}{}): expected {want:?}, observed {:?}",
                o.case.name,
                o.case.lane,
                if o.case.tool { ", tool turn" } else { "" },
                if o.case.immediate { ", immediate" } else { "" },
                o.finding
            ));
        }
    }
    assert!(
        changed.is_empty(),
        "Claude Code {version} behaves differently from the recorded chat-leak finding:\n{}\n\
         Revisit TYPED_SAY_OK in plugin/coroh/hooks/register.tsx and DESIGN.md §12, then update EXPECTED \
         in this file. Details: {}",
        changed.join("\n"),
        saved.display()
    );
}

fn run_case(bin: &Path, case: Case) -> Observed {
    let gate = Gate::new();
    // The script needs the note's path, which needs the home, which needs
    // the mock's URL: share it through a slot filled in just below.
    let note_slot: std::sync::Arc<std::sync::OnceLock<String>> = Default::default();
    let (g, slot) = (gate.clone(), note_slot.clone());
    let mock = MockApi::start(move |r| script(r, case, &g, slot.get().map(String::as_str).unwrap_or("/dev/null")));
    let home = ClaudeHome::new(mock.url());
    let work = std::fs::canonicalize(home.workdir()).expect("canonicalize workdir");
    let note = work.join("coroh-leak-note.txt");
    std::fs::write(&note, "a note for the chat-leak probe\n").expect("write note");
    note_slot.set(note.to_string_lossy().into_owned()).expect("set note path");

    let mut t = launch(bin, &home, case);
    let say = format!("/coroh say {}", case.marker);
    let mut answered_while_held = None;
    let mut queued_while_held = None;

    if case.lane == Lane::Busy {
        type_line(&mut t, "please answer HOLD-1");
        if case.tool {
            wait_mock(&mut t, &mock, "the first tool-result request", |r| r.has_tools() && tool_results(r) == 1);
        } else {
            wait_mock(&mut t, &mock, "the HOLD-1 request", |r| r.has_tools() && r.last_user_text().contains("HOLD-1"));
        }
        type_line(&mut t, &say);
        answered_while_held = Some(watch(&mut t, WATCH_HELD, answer_on));
        let held = t.screen();
        queued_while_held = Some(held.contains("Queued"));
        let _ = std::fs::write(artifacts_dir().join(format!("chat-leak-screen-held-{}.txt", case.name)), held.text());
        gate.open();
        t.wait_text("REPLY-HOLD-1", T);
    } else {
        type_line(&mut t, &say);
    }
    let answer_shown = answered_while_held == Some(true) || watch(&mut t, WATCH_AFTER, answer_on);
    let answer_text = answer_shown.then(|| if t.screen().contains(ANSWER_REFUSED) { ANSWER_REFUSED } else { ANSWER_OK });

    type_line(&mut t, "please answer PING-AFTER");
    wait_mock(&mut t, &mock, "the PING-AFTER request", |r| r.has_tools() && r.last_user_text().contains("PING-AFTER"));
    t.wait_text("REPLY-PING-AFTER", T);
    // Side requests (titles, summaries) may trail the reply.
    let end = t.settle(Duration::from_secs(2), Duration::from_secs(6));
    let _ = std::fs::write(artifacts_dir().join(format!("chat-leak-screen-end-{}.txt", case.name)), end.text());
    gate.open();

    let marker_hit = first_hit(&mock, case.marker);
    let answer_needle = if answer_text == Some(ANSWER_REFUSED) { ANSWER_REFUSED } else { ANSWER_OK_TOKEN };
    let answer_hit = first_hit(&mock, answer_needle);
    let finding = Finding {
        marker_leaked: marker_hit.is_some(),
        answer_leaked: answer_hit.is_some(),
        answer_shown,
        answered_while_held,
    };
    let all = mock.requests();
    let requests = all.len();
    dump_requests(case, &all);
    if marker_hit.is_some() || !answer_shown {
        let _ = t.save_transcript();
    }
    drop(t);
    Observed { case, finding, marker_hit, answer_hit, answer_text, queued_while_held, requests }
}

/// The "model". Side requests (no tools) get "ok". The held turn's reply
/// waits on `gate`: for a plain turn the HOLD-1 request itself; for a tool
/// turn the first tool-result request, whose reply asks for a second tool
/// call so a queued item has one more request to ride on mid-turn.
fn script(r: &Request, case: Case, gate: &Gate, note: &str) -> Reply {
    if !r.has_tools() {
        return Reply::Text("ok".into());
    }
    let read = || Reply::ToolUse { name: "Read".into(), input: json!({ "file_path": note }) };
    let text = r.last_user_text();
    if text.contains("PING-AFTER") {
        return Reply::Text("REPLY-PING-AFTER".into());
    }
    if r.has_tool_result() {
        return match tool_results(r) {
            1 => {
                gate.wait(HOLD);
                read()
            }
            _ => Reply::Text("REPLY-HOLD-1".into()),
        };
    }
    if text.contains("HOLD-1") {
        if case.tool {
            return read();
        }
        gate.wait(HOLD);
        return Reply::Text("REPLY-HOLD-1".into());
    }
    Reply::Text("ok".into())
}

/// Tool results anywhere in the conversation.
fn tool_results(r: &Request) -> usize {
    r.body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter(|b| b["type"] == "tool_result")
        .count()
}

fn launch(bin: &Path, home: &ClaudeHome, case: Case) -> Term {
    let dir = if case.immediate { "tests/fixtures/coroh-immediate" } else { "../../plugin/coroh" };
    let plugin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dir);
    let plugin = std::fs::canonicalize(&plugin).expect(dir);
    let mut cmd = CommandBuilder::new(bin);
    cmd.arg("--plugin-dir");
    cmd.arg(&plugin);
    home.apply(&mut cmd);
    let mut t = Term::spawn(format!("chat-leak-{}", case.name), cmd, (150, 45), emu::vt100).expect("spawn claude");
    t.wait_until("the prompt", T, |s| s.contains("? for shortcuts") || s.contains("shift+tab to cycle"));
    t
}

fn answer_on(s: &Screen) -> bool {
    s.contains(ANSWER_OK) || s.contains(ANSWER_REFUSED)
}

/// Type a line as a person would and press Enter.
fn type_line(t: &mut Term, line: &str) {
    t.type_text(line);
    t.pump(Duration::from_millis(300));
    t.send(b"\r");
    t.pump(Duration::from_millis(200));
}

/// Pump until `pred` holds on the screen, at most `within`; whether it did.
fn watch(t: &mut Term, within: Duration, pred: impl Fn(&Screen) -> bool) -> bool {
    let end = Instant::now() + within;
    loop {
        if pred(&t.screen()) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        t.pump(Duration::from_millis(50));
    }
}

/// Pump the terminal until the mock has a messages request matching `pred`.
#[track_caller]
fn wait_mock(t: &mut Term, mock: &MockApi, what: &str, pred: impl Fn(&Request) -> bool) {
    let end = Instant::now() + T;
    while !mock.requests().iter().any(|r| r.is_messages() && pred(r)) {
        if Instant::now() >= end {
            t.fail(&format!("the mock never got {what}"));
        }
        t.pump(Duration::from_millis(50));
    }
}

fn first_hit(mock: &MockApi, needle: &str) -> Option<Hit> {
    let r = mock.requests_containing(needle).into_iter().next()?;
    let at = r.raw.find(needle).expect("requests_containing matched");
    let (mut lo, mut hi) = (at.saturating_sub(100), (at + needle.len() + 100).min(r.raw.len()));
    while !r.raw.is_char_boundary(lo) {
        lo -= 1;
    }
    while !r.raw.is_char_boundary(hi) {
        hi += 1;
    }
    Some(Hit { path: r.path.clone(), pointer: pointer_to(&r.body, needle, String::new()), window: r.raw[lo..hi].to_owned() })
}

/// JSON pointer to the first string in `v` holding `needle`.
fn pointer_to(v: &Value, needle: &str, at: String) -> Option<String> {
    match v {
        Value::String(s) if s.contains(needle) => Some(at),
        Value::Array(a) => a.iter().enumerate().find_map(|(i, x)| pointer_to(x, needle, format!("{at}/{i}"))),
        Value::Object(o) => o.iter().find_map(|(k, x)| pointer_to(x, needle, format!("{at}/{k}"))),
        _ => None,
    }
}

fn artifacts_dir() -> PathBuf {
    let dir = std::env::var_os("COROH_E2E_ARTIFACTS").map_or_else(|| std::env::temp_dir().join("coroh-e2e"), PathBuf::from);
    std::fs::create_dir_all(&dir).expect("artifacts dir");
    dir
}

/// Every request the case recorded, raw, for reading a finding by hand.
fn dump_requests(case: Case, all: &[Request]) {
    let doc: Vec<Value> = all.iter().map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": r.raw })).collect();
    let path = artifacts_dir().join(format!("chat-leak-requests-{}.json", case.name));
    let _ = std::fs::write(path, serde_json::to_vec_pretty(&doc).unwrap_or_default());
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

/// Print the table to stderr and write it as JSON; where it went.
fn record(version: &str, observed: &[Observed]) -> PathBuf {
    eprintln!("\nchat-leak probe on Claude Code {version}");
    eprintln!(
        "{:<16} {:<5} {:<5} {:<6} {:<7} {:<7} {:<7} {:<5} first marker hit",
        "case", "lane", "tool", "immed", "leaked", "ans-lk", "shown", "held"
    );
    let yn = |b: bool| if b { "YES" } else { "no" };
    for o in observed {
        let f = o.finding;
        eprintln!(
            "{:<16} {:<5} {:<5} {:<6} {:<7} {:<7} {:<7} {:<5} {}",
            o.case.name,
            format!("{:?}", o.case.lane).to_lowercase(),
            yn(o.case.tool),
            yn(o.case.immediate),
            yn(f.marker_leaked),
            yn(f.answer_leaked),
            yn(f.answer_shown),
            f.answered_while_held.map_or("-", yn),
            o.marker_hit.as_ref().map_or_else(String::new, |h| format!("{} {}", h.path, h.pointer.as_deref().unwrap_or("(not JSON)")))
        );
    }
    let hit = |h: &Option<Hit>| h.as_ref().map(|h| json!({ "path": h.path, "pointer": h.pointer, "window": h.window }));
    let doc = json!({
        "claude_code": version,
        "cases": observed.iter().map(|o| json!({
            "case": o.case.name,
            "lane": format!("{:?}", o.case.lane).to_lowercase(),
            "tool_turn": o.case.tool,
            "immediate": o.case.immediate,
            "marker": o.case.marker,
            "marker_leaked": o.finding.marker_leaked,
            "answer_leaked": o.finding.answer_leaked,
            "answer_shown": o.finding.answer_shown,
            "answer_text": o.answer_text,
            "answered_while_held": o.finding.answered_while_held,
            "queued_while_held": o.queued_while_held,
            "requests_recorded": o.requests,
            "marker_hit": hit(&o.marker_hit),
            "answer_hit": hit(&o.answer_hit),
        })).collect::<Vec<_>>(),
    });
    let path = artifacts_dir().join("chat-leak.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).expect("write chat-leak.json");
    path
}
