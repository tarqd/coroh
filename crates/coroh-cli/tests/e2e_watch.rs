//! Watches and updates, end to end (DESIGN.md §10 "Updates"). Two Claude
//! Codes, each in its own PTY against its own mock Messages API, with its own
//! ClaudeHome, coroh config and runtime dir, `--plugin-dir plugin/coroh`,
//! `COROH_BIN` pointing at this build and `COROH_NO_RELAY=1`, each in its own
//! clone of one bare upstream (as e2e_offer.rs).
//!
//! 1. The host shares; the guest joins. The guest types a prompt and its
//!    mock calls `mcp__coroh__watch {paths: "src/**", events: ["edits"]}`:
//!    no permission dialog, and the guest is allowed no tool on its command
//!    line under `dontAsk`, so the mod's `tool.check` is what lets it run.
//! 2. The host's Room view shows the guest's watch.
//! 3. The host types a prompt and its mock edits a file under `src/` whose
//!    name is a marker (untracked, in the host's clone alone). The guest's
//!    daemon then holds one update, and for 5 s the guest's mock gets no
//!    request: nothing started a turn.
//! 4. The guest types a prompt: that request holds one `<coroh-updates>`
//!    block with the edit's line; the marker is nowhere outside it; the
//!    queue is empty after it, and the guest's row at the host is the line as
//!    typed. Another prompt brings no second block.
//!
//! And two Claudes in one file, with no watch set: the host has an
//! uncommitted change in `src/lib.rs`, made by no Claude; the guest's Claude
//! edits the same file. Both panes show one quiet line at once; the idle
//! host's mock gets no request for 5 s, the guest's none but its own turn's;
//! and the next prompt of each person carries their side of it, in one
//! `<coroh-updates>` block and nowhere else.
//!
//! Where Claude Code put the block (the request and the transcript) is
//! printed; DESIGN.md §12 records it.
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`)
//! or without `git`.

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
const WATCH: &str = "mcp__coroh__watch";
const OPEN: &str = "<coroh-updates>";
const CLOSE: &str = "</coroh-updates>";

#[test]
fn a_watch_match_waits_for_the_next_prompt_and_starts_no_turn() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    eprintln!("Claude Code: {}", claude_version(&bin));
    let tag = format!("{:08X}", rand::random::<u32>());
    let marker = format!("MARKER-FILE-{tag}");
    let file = format!("src/{marker}.rs");
    let ask_watch = format!("ASK-WATCH-{tag}");
    let ask_edit = format!("ASK-EDIT-{tag}");
    let next = format!("carry on {tag}-NEXT");
    let later = format!("and then {tag}-LATER");

    let host = Person::new("hana", "hana".into());
    let guest = Person::new("gus", "gus".into());

    let guest_mock = {
        let ask = ask_watch.clone();
        MockApi::start(move |r| {
            if r.has_tools() && r.last_user_text().contains(&ask) && !r.has_tool_result() {
                return Reply::ToolUse { name: WATCH.into(), input: json!({ "paths": "src/**", "events": ["edits"] }) };
            }
            Reply::Text(MOCK_REPLY.into())
        })
    };
    let guest_home = ClaudeHome::new(guest_mock.url());
    // The host's file, once its clone is there.
    let target = std::sync::Arc::new(std::sync::OnceLock::<PathBuf>::new());
    let host_mock = {
        let (ask, target) = (ask_edit.clone(), target.clone());
        MockApi::start(move |r| {
            if !r.has_tools() || !texts(r).iter().any(|s| s.contains(&ask)) {
                return Reply::Text(MOCK_REPLY.into());
            }
            let path = target.get().expect("the host's file");
            // Claude Code edits only a file it has read.
            match tool_uses(r).last().map(String::as_str) {
                None => Reply::ToolUse { name: "Read".into(), input: json!({ "file_path": path }) },
                Some("Read") => Reply::ToolUse {
                    name: "Edit".into(),
                    input: json!({ "file_path": path, "old_string": "one", "new_string": "two" }),
                },
                _ => Reply::Text(MOCK_REPLY.into()),
            }
        })
    };
    let host_home = ClaudeHome::new(host_mock.url());
    let repos = Repos::new(&host_home, &guest_home);
    std::fs::write(repos.host.join(&file), "pub fn one() {}\n").unwrap();
    target.set(repos.host.join(&file)).unwrap();

    // 1. Share, join, watch.
    let mut ht = launch(&bin, &host_home, &host, "e2e-watch-host", &["--permission-mode", "dontAsk", "--allowedTools", "Read,Edit"]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-watch-guest", &["--permission-mode", "dontAsk"]);
    let (h, g) = share_and_join(&mut ht, &host, &mut gt, &guest);

    let from = guest_mock.mark();
    type_line(&mut gt, &format!("tell me of edits {ask_watch}"));
    let r = tool_answered(&mut gt, &guest_mock, from);
    let listed = texts(&r).into_iter().find(|s| s.starts_with("<coroh-watches>")).unwrap_or_else(|| gt.fail("no watch list in the answer"));
    assert!(listed.contains("src/**"), "the watch list: {listed}");
    g.wait_state(&mut gt, "idle", |v| v["session"]["status"] == "idle");

    // 2. The host sees what the guest's Claude watches.
    h.wait_state(&mut ht, "the guest's watch", |v| v["watches"]["others"][0]["watches"][0]["glob"] == "src/**");
    click_text(&mut ht, "[ Room ]");
    let s = ht.wait_until("the watch in the host's Room view", T, |s| squeezed(s).contains("Watching") && s.contains("src/** · edits"));
    snap("host-watching", &s);
    click_text(&mut ht, "[ Chat ]");
    to_composer(&mut ht);

    // 3. The host's Claude edits; the guest's hears nothing of it yet.
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let quiet = guest_mock.mark();
    type_line(&mut ht, &format!("please change it {ask_edit}"));
    let end = Instant::now() + T;
    while g.get("/v1/updates").json()["count"] != 1 {
        if Instant::now() >= end {
            dump_requests("host", &host_mock.requests());
            ht.fail(&format!("no update at the guest's daemon: {}", g.get("/v1/updates").json()));
        }
        ht.pump(Duration::from_millis(100));
        gt.pump(Duration::from_millis(20));
    }
    h.wait_state(&mut ht, "idle", |v| v["session"]["status"] == "idle");
    let edited = std::fs::read_to_string(repos.host.join(&file)).unwrap();
    assert!(edited.contains("two"), "the host's Claude made no edit: {edited}");
    gt.pump(Duration::from_secs(5));
    let started: Vec<String> = guest_mock.requests_since(quiet).iter().map(|r| r.path.clone()).collect();
    assert_eq!(started, Vec::<String>::new(), "an update reached the guest's model unasked");
    assert_eq!(g.get("/v1/updates").json()["count"], 1);

    // 4. The guest's own next prompt carries it, once.
    to_composer(&mut gt);
    type_line(&mut gt, &next);
    let r = guest_mock
        .wait_for(T, |r| r.index >= quiet && r.has_tools() && texts(r).iter().any(|s| s.contains(&next)))
        .unwrap_or_else(|| gt.fail("the guest's prompt never reached its mock"));
    let found = blocks(&r);
    assert_eq!(found.len(), 1, "one block: {found:?}");
    assert!(found[0].contains(&format!("hana's Claude is editing {file}")), "the edit's line: {}", found[0]);
    eprintln!("the block: {:?}", found[0]);
    eprintln!("in the request: {}", where_block(&r));
    gt.wait_until("the answer", T, |s| s.contains(&next) && s.contains(MOCK_REPLY));
    let end = Instant::now() + T;
    while g.get("/v1/updates").json()["count"] != 0 {
        if Instant::now() >= end {
            gt.fail("the update was never taken off the queue");
        }
        gt.pump(Duration::from_millis(100));
    }
    let s = gt.screen();
    assert!(!s.contains("coroh-updates"), "the block is on the guest's screen:\n{s}");

    // The room has the prompt as it was typed.
    let rows = h.wait_rows(&mut ht, |rows| rows.iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains(&next))));
    let typed: Vec<&Value> = rows.iter().filter(|r| r["text"].as_str().is_some_and(|t| t.contains(&next))).collect();
    assert_eq!(typed.len(), 1, "{typed:?}");
    assert_eq!((typed[0]["kind"].as_str(), typed[0]["text"].as_str()), (Some("prompt"), Some(next.as_str())));

    // Another prompt brings nothing more.
    g.wait_state(&mut gt, "idle again", |v| v["session"]["status"] == "idle");
    let from = guest_mock.mark();
    type_line(&mut gt, &later);
    let r = guest_mock
        .wait_for(T, |r| r.index >= from && r.has_tools() && texts(r).iter().any(|s| s.contains(&later)))
        .unwrap_or_else(|| gt.fail("the guest's last prompt never reached its mock"));
    assert_eq!(blocks(&r).len(), 1, "a second block");
    let rows = h.wait_rows(&mut ht, |rows| rows.iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains(&later))));
    assert!(!rows.iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains("<coroh-") || t.contains(&marker))), "a block or its text in a row: {rows:?}");

    // The marker is in no request of the guest's outside a block.
    let all = guest_mock.requests();
    for r in &all {
        for s in texts(r) {
            if without_blocks(&s).contains(&marker) {
                dump_requests("guest", &all);
                panic!("request {} holds the host's path outside a block: {s}", r.index);
            }
        }
    }

    // Both leave.
    for (t, d) in [(&mut gt, &g), (&mut ht, &h)] {
        let _ = d.post("/v1/stop", json!({}));
        wait_gone(t, d.pid);
    }
    drop(gt);
    for l in transcript_entries(&guest_home.config_dir(), &marker) {
        eprintln!("in the transcript: {l}");
    }
}

#[test]
fn two_claudes_in_one_file_are_both_told_at_their_next_turn() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    let tag = format!("{:08X}", rand::random::<u32>());
    let ask_edit = format!("ASK-EDIT-{tag}");
    let host = Person::new("hana", "hana".into());
    let guest = Person::new("gus", "gus".into());

    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let host_home = ClaudeHome::new(host_mock.url());
    let target = std::sync::Arc::new(std::sync::OnceLock::<PathBuf>::new());
    let guest_mock = {
        let (ask, target) = (ask_edit.clone(), target.clone());
        MockApi::start(move |r| {
            if !r.has_tools() || !texts(r).iter().any(|s| s.contains(&ask)) {
                return Reply::Text(MOCK_REPLY.into());
            }
            let path = target.get().expect("the guest's file");
            match tool_uses(r).last().map(String::as_str) {
                None => Reply::ToolUse { name: "Read".into(), input: json!({ "file_path": path }) },
                Some("Read") => Reply::ToolUse {
                    name: "Edit".into(),
                    input: json!({ "file_path": path, "old_string": "one", "new_string": "two" }),
                },
                _ => {
                    // A model takes its time; an answer at once would take
                    // the edit off the live line before it was sent.
                    std::thread::sleep(Duration::from_secs(2));
                    Reply::Text(MOCK_REPLY.into())
                }
            }
        })
    };
    let guest_home = ClaudeHome::new(guest_mock.url());
    let repos = Repos::new(&host_home, &guest_home);
    std::fs::write(repos.host.join("src/lib.rs"), "pub fn one() {}\n// not committed\n").unwrap();
    target.set(guest_home.workdir().join("src/lib.rs")).unwrap();

    let mut ht = launch(&bin, &host_home, &host, "e2e-overlap-host", &["--permission-mode", "dontAsk"]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-overlap-guest", &["--permission-mode", "dontAsk", "--allowedTools", "Read,Edit"]);
    let (h, g) = share_and_join(&mut ht, &host, &mut gt, &guest);

    // What git knows answers only one in the same repository.
    g.wait_state(&mut gt, "known to be in the same repository", |v| v["code"]["same_repo"] == "same");

    let (hquiet, gfrom) = (host_mock.mark(), guest_mock.mark());
    type_line(&mut gt, &format!("please change it {ask_edit}"));
    let row = squeeze("· hana's Claude and gus's Claude are both changing src/lib.rs");
    for (t, who) in [(&mut ht, "host"), (&mut gt, "guest")] {
        let s = t.wait_until("the overlap's line in the pane", T, |s| squeezed(s).contains(&row));
        snap(&format!("overlap-{who}"), &s);
    }
    g.wait_state(&mut gt, "idle", |v| v["session"]["status"] == "idle");
    let ended = guest_mock.mark();
    ht.pump(Duration::from_secs(5));
    gt.pump(Duration::from_millis(500));
    let paths = |m: &MockApi, from| m.requests_since(from).iter().map(|r| r.path.clone()).collect::<Vec<_>>();
    assert_eq!(paths(&host_mock, hquiet), Vec::<String>::new(), "the overlap reached the host's idle model");
    assert_eq!(paths(&guest_mock, ended), Vec::<String>::new(), "the overlap started a turn at the guest");
    let edited = std::fs::read_to_string(guest_home.workdir().join("src/lib.rs")).unwrap();
    assert!(edited.contains("two"), "the guest's Claude made no edit: {edited}");
    let any: Vec<_> = guest_mock.requests_since(gfrom).iter().flat_map(texts).filter(|s| s.contains("overlap: ")).collect();
    assert_eq!(any, Vec::<String>::new(), "told before the next prompt");

    // Each person's next prompt carries their own side of it.
    let sides = [
        (&mut ht, &h, &host_mock, "overlap: gus's Claude is editing src/lib.rs, which you have changed in this session"),
        (
            &mut gt,
            &g,
            &guest_mock,
            "overlap: you are editing src/lib.rs, which hana has changed in this session (uncommitted work or commits you may not have)",
        ),
    ];
    for (t, d, mock, line) in sides {
        assert_eq!(d.get("/v1/updates").json()["count"], 1);
        to_composer(t);
        let next = format!("carry on {tag}-NEXT");
        let from = mock.mark();
        type_line(t, &next);
        let r = mock
            .wait_for(T, |r| r.index >= from && r.has_tools() && texts(r).iter().any(|s| s.contains(&next)))
            .unwrap_or_else(|| t.fail("the prompt never reached its mock"));
        let found = blocks(&r);
        assert_eq!(found.len(), 1, "one block: {found:?}");
        assert!(found[0].lines().any(|l| l == format!("- {line}")), "{}", found[0]);
        assert_eq!(found[0].matches("overlap: ").count(), 1, "{}", found[0]);
        d.wait_state(t, "idle again", |v| v["session"]["status"] == "idle");
        for r in mock.requests() {
            for s in texts(&r) {
                assert!(!without_blocks(&s).contains(line), "the line outside its block: {s}");
            }
        }
    }

    for (t, d) in [(&mut gt, &g), (&mut ht, &h)] {
        let _ = d.post("/v1/stop", json!({}));
        wait_gone(t, d.pid);
    }
}

/// The text of each updates block of a request's messages.
fn blocks(r: &Request) -> Vec<String> {
    let mut out = Vec::new();
    for s in texts(r) {
        let mut rest = s.as_str();
        // A block starts a line; the mod's own words name the tag mid-sentence.
        while let Some(at) = rest.find(&format!("{OPEN}\n")) {
            let Some(len) = rest[at..].find(CLOSE) else { break };
            out.push(rest[at + OPEN.len()..at + len].to_owned());
            rest = &rest[at + len..];
        }
    }
    out
}

/// `s` with every whole updates block taken out.
fn without_blocks(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find(&format!("{OPEN}\n")) {
        let Some(len) = rest[at..].find(CLOSE) else { break };
        out.push_str(&rest[..at]);
        rest = &rest[at + len + CLOSE.len()..];
    }
    out + rest
}

/// The message and content block that hold the updates block, and what stands beside it.
fn where_block(r: &Request) -> String {
    for (i, m) in r.body["messages"].as_array().into_iter().flatten().enumerate() {
        let parts: Vec<String> = match &m["content"] {
            Value::String(s) => vec![s.clone()],
            Value::Array(bs) => bs.iter().map(|b| b["text"].as_str().unwrap_or("(no text)").to_owned()).collect(),
            _ => Vec::new(),
        };
        if let Some(k) = parts.iter().position(|p| p.contains(&format!("{OPEN}\n"))) {
            let cut = |s: &String| s.chars().take(90).collect::<String>();
            return format!("message {i} ({}), content {k} of {}: {:?}", m["role"], parts.len(), parts.iter().map(cut).collect::<Vec<_>>());
        }
    }
    "nowhere in its messages".into()
}

/// What kind of transcript entries hold `needle` (their `type`, and an attachment's).
fn transcript_entries(dir: &Path, needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(transcript_entries(&p, needle));
        } else if p.extension().is_some_and(|x| x == "jsonl") {
            for l in std::fs::read_to_string(&p).unwrap_or_default().lines().filter(|l| l.contains(needle)) {
                let v: Value = serde_json::from_str(l).unwrap_or_default();
                out.push(format!("type {} attachment {} isMeta {}", v["type"], v["attachment"]["type"], v["isMeta"]));
            }
        }
    }
    out
}

/// The first request at or after `from` with a tool result; a permission dialog fails the test.
#[track_caller]
fn tool_answered(t: &mut Term, mock: &MockApi, from: usize) -> Request {
    let end = Instant::now() + T;
    while Instant::now() < end {
        if let Some(r) = mock.requests_since(from).into_iter().find(|r| r.has_tool_result()) {
            return r;
        }
        let s = t.screen();
        if s.contains("Do you want to proceed?") || s.contains("Auto mode can't check actions") {
            t.fail("a permission dialog for a coroh tool");
        }
        t.pump(Duration::from_millis(100));
    }
    dump_requests("guest", &mock.requests());
    t.fail("no request carried the tool's result")
}

/// The upstream (bare), the host's clone (in the host's Claude workdir) and
/// the guest's (in the guest's).
struct Repos {
    tmp: TempDir,
    host: PathBuf,
}

impl Repos {
    fn new(host_home: &ClaudeHome, guest_home: &ClaudeHome) -> Self {
        let tmp = tempfile::Builder::new().prefix("coroh-e2e-git-").tempdir().unwrap();
        let r = Repos { host: host_home.workdir(), tmp };
        let upstream = r.tmp.path().join("upstream.git");
        let seed = r.tmp.path().join("seed");
        std::fs::create_dir_all(seed.join("src")).unwrap();
        r.git(r.tmp.path(), &["init", "-q", "--bare", "-b", "main", upstream.to_str().unwrap()]);
        r.git(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("src/lib.rs"), "pub fn one() {}\n").unwrap();
        r.git(&seed, &["add", "-A"]);
        r.git(&seed, &["commit", "-q", "-m", "initial"]);
        r.git(&seed, &["push", "-q", upstream.to_str().unwrap(), "main"]);
        for dir in [&r.host, &guest_home.workdir()] {
            r.git(dir, &["clone", "-q", upstream.to_str().unwrap(), "."]);
        }
        r
    }

    /// `git ARGS` in `dir`, its trimmed stdout; a failure fails the test.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(dir)
            .args(["--no-optional-locks", "-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.tmp.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }
}

fn git_present() -> bool {
    Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Every tool the conversation called, in order.
fn tool_uses(r: &Request) -> Vec<String> {
    r.body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "assistant")
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter(|b| b["type"] == "tool_use")
        .filter_map(|b| b["name"].as_str().map(str::to_owned))
        .collect()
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

// ------------------------------------------------------------------ people

/// One person's coroh: a config dir with an identity, a short runtime dir.
struct Person {
    name: String,
    cfg: TempDir,
    rt: TempDir,
}

impl Person {
    fn new(id: &str, name: String) -> Self {
        let cfg = tempfile::Builder::new().prefix("coroh-e2e-cfg-").tempdir().unwrap();
        // Short: the socket path must fit in 96 bytes.
        let rt = tempfile::Builder::new().prefix("crh").tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(rt.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let p = Person { name, cfg, rt };
        let mut c = Command::new(COROH);
        c.args(["id", "new", id, "--name", &p.name]).env_clear().current_dir(p.cfg.path());
        for k in ["PATH", "TMPDIR"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.env("HOME", p.cfg.path()).env("USER", id).env("COROH_NO_RELAY", "1");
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

    /// Every row of the store once `pred` accepts them.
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
                t.fail(&format!("never got the rows: {rows:#?}"));
            }
            t.pump(Duration::from_millis(100));
        }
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

/// The host shares, the guest trusts and joins, the host lets it in: both
/// daemons, each person back at their composer.
fn share_and_join(ht: &mut Term, host: &Person, gt: &mut Term, guest: &Person) -> (Daemon, Daemon) {
    let (h, ticket) = trust_and_share(ht, host);
    type_line(gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(gt, "pending", |v| v["state"] == "pending");
    ht.wait_text("gus wants to join", T);
    enter_code(ht, st["join"]["code"].as_str().unwrap());
    g.wait_state(gt, "joined", |v| v["state"] == "joined");
    to_composer(ht);
    to_composer(gt);
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    (h, g)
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
    let _ = std::fs::write(artifacts_dir().join(format!("e2e-watch-screen-{step}.txt")), norm::private_text(&s.text()));
}

fn dump_requests(who: &str, all: &[Request]) {
    let doc: Vec<Value> = all
        .iter()
        .map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": norm::private_text(&r.raw) }))
        .collect();
    let _ = std::fs::write(
        artifacts_dir().join(format!("e2e-watch-requests-{who}.json")),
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
