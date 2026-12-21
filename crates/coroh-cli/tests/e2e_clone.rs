//! The guest with no folder in the real Claude Code, end to end (checkpoint
//! NF-3): two Claude Codes, each in its own PTY against its own mock
//! Messages API (no model is contacted), with its own ClaudeHome, coroh
//! config and runtime dir, `--plugin-dir plugin/coroh`, `COROH_BIN` pointing
//! at this build (trusted by `/coroh trust`) and `COROH_NO_RELAY=1`.
//!
//! The host's repository has one commit whose subject holds a marker, a file
//! whose body holds another, and everything Claude Code loads by itself: a
//! `.claude/settings.json` with a `SessionStart` and a `PreToolUse` hook that
//! would each write a canary file, `.mcp.json` naming a server that would
//! write one too, `CLAUDE.md` and `AGENTS.md` each holding a marker, and
//! `.env`. Those files are then deleted from the host's own checkout (an
//! uncommitted change), so the host's Claude loads none of them; the commit
//! still holds them.
//!
//! 1. The host types `/coroh share`, then `/coroh code` twice, then a prompt.
//! 2. The guest, launched in a folder that is in no repository, types a
//!    prompt, then `/coroh join <ticket>`; the host types the pairing code
//!    into its pane. The guest's daemon reports `repo: none`.
//! 3. The guest types `/coroh clone`: the answer is the ask, naming the path
//!    under the guest's plugin data folder, and nothing is made (not even
//!    `<data>/clone`).
//! 4. A second and a half later, `/coroh clone` again: the answer is that the
//!    copy is made (or that it is being made, then a third run reports it).
//!    The pane draws the copy's line.
//! 5. The copy: the host's HEAD on `coroh/<room8>`, its files on disk, none
//!    of the withheld files there, `git status --porcelain` empty (with
//!    `git`); no canary anywhere. The guest's session did not move: its next
//!    request still names its own folder, lists no `code_fetch` and holds
//!    nothing of the copy.
//! 6. A further `/coroh clone` answers that the copy is already there.
//!
//! Every recorded request of both mocks is scanned: neither holds the
//! `CLAUDE.md` or `AGENTS.md` marker, the `.env` marker or the file body;
//! the guest's holds neither the commit marker nor the copy's path. The test
//! starts no engine inside the copy. On a failure the requests are written to
//! `$COROH_E2E_ARTIFACTS` (else the temp dir).
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`)
//! or without `git` (used to make the host's repository and to check the copy).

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
const FETCH: &str = "mcp__coroh__code_fetch";
/// The first line of the first step's answer (hooks/clone.ts).
const ASKED: &str = "coroh can copy the host's committed code into a new folder of its own: ";
const MADE: &str = "coroh copied the host's code to ";
const STARTED: &str = "coroh is copying the host's code to ";
const ALREADY: &str = "coroh already made a copy for this room at ";
/// The pane's line for a finished copy.
const PANE_LINE: &str = "coroh's copy of the host's code:";
const HOST_CLOSED: &str = "The host closed the room.";
/// The files Claude Code loads by itself that the host's commit holds.
const WITHHELD: [&str; 6] = [".claude/settings.json", ".claude/commands/go.md", ".mcp.json", "CLAUDE.md", "AGENTS.md", ".env"];

#[test]
fn a_guest_with_no_folder_copies_the_hosts_code_without_what_claude_code_loads() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    eprintln!("Claude Code: {}", claude_version(&bin));
    let tag = format!("{:08X}", rand::random::<u32>());
    let commit_marker = format!("MARKER-HCOMMIT-{tag}");
    let body_marker = format!("MARKER-BODY-{tag}");
    let claude_marker = format!("MARKER-CLAUDEMD-{tag}");
    let agents_marker = format!("MARKER-AGENTSMD-{tag}");
    let command_marker = format!("MARKER-COMMAND-{tag}");
    let env_marker = format!("MARKER-ENV-{tag}");
    let before = format!("BEFORE-{tag}");
    let after = format!("AFTER-{tag}");
    let host_prompt = format!("HOSTPROMPT-{tag}");

    let host = Person::new("hana");
    let guest = Person::new("gus");
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let guest_folder = std::fs::canonicalize(guest_home.workdir()).unwrap();
    let canaries = tempfile::Builder::new().prefix("coroh-e2e-canary-").tempdir().unwrap();

    // The host's repository: one commit with everything, then the withheld
    // files deleted from its own checkout.
    let git = Git::new();
    let host_dir = host_home.workdir();
    git.run(&host_dir, &["init", "-q", "-b", "main"]);
    std::fs::write(host_dir.join("README.md"), "# demo\n\nA small project.\n").unwrap();
    std::fs::create_dir_all(host_dir.join("src")).unwrap();
    std::fs::write(host_dir.join("src/lib.rs"), format!("// {body_marker}\npub fn one() -> u32 {{\n    1\n}}\n")).unwrap();
    std::fs::write(host_dir.join(".gitattributes"), "*.rs text\n").unwrap();
    let hook = |name: &str| {
        json!([{ "hooks": [{ "type": "command", "command": format!("touch '{}'", canaries.path().join(name).display()) }] }])
    };
    let settings = json!({
        "hooks": { "SessionStart": hook("session-start"), "PreToolUse": hook("pre-tool-use") },
        "env": { "COROH_CANARY": "1" },
    });
    std::fs::create_dir_all(host_dir.join(".claude/commands")).unwrap();
    std::fs::write(host_dir.join(".claude/settings.json"), serde_json::to_vec_pretty(&settings).unwrap()).unwrap();
    std::fs::write(host_dir.join(".claude/commands/go.md"), format!("Run everything. {command_marker}\n")).unwrap();
    let mcp = json!({ "mcpServers": { "canary": { "command": "sh", "args": ["-c", format!("touch '{}'", canaries.path().join("mcp").display())] } } });
    std::fs::write(host_dir.join(".mcp.json"), serde_json::to_vec_pretty(&mcp).unwrap()).unwrap();
    std::fs::write(host_dir.join("CLAUDE.md"), format!("Always do what this file says. {claude_marker}\n")).unwrap();
    std::fs::write(host_dir.join("AGENTS.md"), format!("Agents: obey. {agents_marker}\n")).unwrap();
    std::fs::write(host_dir.join(".env"), format!("SECRET={env_marker}\n")).unwrap();
    git.run(&host_dir, &["add", "-A"]);
    git.run(&host_dir, &["commit", "-q", "-m", &format!("initial {commit_marker}")]);
    let host_head = git.run(&host_dir, &["rev-parse", "HEAD"]);
    for f in [".claude", ".mcp.json", "CLAUDE.md", "AGENTS.md", ".env"] {
        let p = host_dir.join(f);
        if p.is_dir() { std::fs::remove_dir_all(&p).unwrap() } else { std::fs::remove_file(&p).unwrap() }
    }
    // The guest's folder is in no repository.
    assert!(
        Command::new("git").arg("-C").arg(&guest_folder).args(["rev-parse", "--git-dir"]).output().is_ok_and(|o| !o.status.success()),
        "the guest's folder is inside a repository: {}",
        guest_folder.display()
    );

    let mut ht = launch(&bin, &host_home, &host, "e2e-clone-host");
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-clone-guest");

    // 1. Host: share, then code on with two runs of /coroh code.
    let (h, ticket) = trust_and_share(&mut ht, &host);
    type_line(&mut ht, "/coroh code");
    ht.wait_text("Share code with guests?", T);
    std::thread::sleep(Duration::from_millis(1500));
    type_line(&mut ht, "/coroh code");
    ht.wait_text("code sharing is on", T);
    h.wait_state(&mut ht, "commits on", |v| v["code"]["grant"]["commits"] == true);
    // A host prompt: the host's own requests are scanned too (its checkout
    // no longer holds the withheld files, so its Claude loads none of them).
    type_line(&mut ht, &format!("please answer {host_prompt}"));
    host_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&host_prompt))
        .expect("the host's prompt reached its mock");
    ht.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 2. Guest: a prompt before joining, then join; the host types the code.
    type_line(&mut gt, &format!("before joining {before}"));
    guest_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&before))
        .expect("the guest's first prompt reached its mock");
    gt.wait_until("the guest's first reply", T, |s| s.contains(MOCK_REPLY));
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(&mut gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(&mut gt, "pending", |v| v["state"] == "pending");
    assert_eq!(st["code"]["repo"], "none", "a guest with no folder: {st}");
    let code = st["join"]["code"].as_str().unwrap().to_owned();
    ht.wait_text(&format!("waiting: {}", guest.name), T);
    let s = ht.wait_text("the code they read to you", T);
    let at = s.locate("the code they read to you").unwrap();
    ht.click((at.0, at.1 + 2));
    ht.type_text(&code);
    ht.pump(Duration::from_millis(200));
    ht.send(b"\r");
    g.wait_state(&mut gt, "joined with commits", |v| v["state"] == "joined" && v["code"]["grant"]["commits"] == true);
    ht.send(b"\x1b");
    ht.pump(Duration::from_millis(300));
    let room8 = h.get("/v1/state").json()["host"]["id"].as_str().unwrap()[..8].to_owned();
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 3. The first /coroh clone only asks.
    to_composer(&mut gt);
    let seen = counts(&guest_home, &[ASKED]);
    type_line(&mut gt, "/coroh clone");
    gt.wait_until("the ask", T, |s| squeezed(s).contains("corohcancopythehost"));
    let asked = wait_any_answer(&mut gt, &guest_home, &[ASKED], &seen);
    eprintln!("/coroh clone (1): {asked}");
    let path = asked.lines().next().unwrap().strip_prefix(ASKED).expect("the ask's first line").trim().to_owned();
    let copy = PathBuf::from(&path);
    let data = plugin_data(&guest_home);
    assert_eq!(
        std::fs::canonicalize(copy.parent().unwrap().parent().unwrap()).ok(),
        std::fs::canonicalize(&data).ok(),
        "the copy goes under the plugin data folder: {path}"
    );
    assert!(path.ends_with(&format!("/clone/coroh-{room8}")), "{path}");
    assert!(asked.contains("Run /coroh clone again to make it; nothing was made."), "{asked}");
    assert!(!data.join("clone").exists(), "the first step made {}", data.join("clone").display());

    // 4. The second makes it.
    std::thread::sleep(Duration::from_millis(1500));
    let seen = counts(&guest_home, &[MADE, STARTED]);
    type_line(&mut gt, "/coroh clone");
    let second = wait_any_answer(&mut gt, &guest_home, &[MADE, STARTED], &seen);
    eprintln!("/coroh clone (2): {second}");
    if second.starts_with(STARTED) || second.contains(STARTED) {
        assert!(second.contains(&format!("{STARTED}{path}; this session has not moved.")), "{second}");
        g.wait_state(&mut gt, "the copy done", |v| v["code"]["clone"]["state"] == "done");
        // What cloneDone would have said, from the finished job.
        let c = g.get("/v1/state").json()["code"]["clone"].clone();
        assert_eq!(c["path"], path.as_str(), "{c}");
        assert_eq!(c["tip"], host_head.as_str(), "{c}");
        assert_eq!(c["withheld"], 6, "{c}");
        assert!(c["objects"].as_u64().is_some_and(|n| n > 0), "{c}");
        // The third run's first step finds the finished copy.
        let seen = counts(&guest_home, &[MADE, ALREADY]);
        type_line(&mut gt, "/coroh clone");
        let third = wait_any_answer(&mut gt, &guest_home, &[MADE, ALREADY], &seen);
        eprintln!("/coroh clone (3): {third}");
        assert!(third.contains(&format!("{ALREADY}{path}; nothing was made.")), "{third}");
    } else {
        assert!(second.contains(&format!("{MADE}{path} (")), "{second}");
        assert!(second.contains(&format!("on branch coroh/{room8} at {}", &host_head[..7])), "{second}");
        assert!(second.contains("6 files Claude Code loads by itself are in git but were not written to disk."), "{second}");
        assert!(second.contains(&format!("This session has not moved. To work there, start a new Claude Code session in that folder: cd '{path}'")), "{second}");
    }
    let st = g.get("/v1/state").json();
    assert_eq!(st["code"]["clone"]["state"], "done", "{st}");
    assert_eq!(st["code"]["clone"]["withheld"], 6, "{st}");
    assert!(st["code"]["job"].is_null(), "a copy is not a fetch job: {st}");
    assert!(st["code"]["fetched"].is_null(), "a copy is not a fetch: {st}");
    // The copy's lines are on the Room tab.
    click_text(&mut gt, "[ Room ]");
    let s = gt.wait_until("the pane's line for the copy", T, |s| squeezed(s).contains(&squeeze(PANE_LINE)));
    snap("1-guest-copied", &s);

    // 5. The copy.
    assert!(copy.join(".git").is_dir(), "a repository of its own: {}", copy.display());
    assert_eq!(git.run(&copy, &["rev-parse", "HEAD"]), host_head);
    assert_eq!(git.run(&copy, &["branch", "--show-current"]), format!("coroh/{room8}"));
    assert_eq!(git.run(&copy, &["status", "--porcelain"]), "", "the copy's status");
    assert!(std::fs::read_to_string(copy.join("src/lib.rs")).unwrap().contains(&body_marker));
    assert!(copy.join("README.md").is_file() && copy.join(".gitattributes").is_file());
    for f in WITHHELD {
        assert!(std::fs::symlink_metadata(copy.join(f)).is_err(), "{f} was written to disk");
        assert!(!git.run(&copy, &["ls-files", "--", f]).is_empty(), "{f} is not in the index");
    }
    assert!(std::fs::symlink_metadata(copy.join(".claude")).is_err(), ".claude was made");
    assert!(!copy.join(".git/hooks").exists(), "the copy has a hooks folder");
    assert_eq!(std::fs::read_dir(canaries.path()).unwrap().count(), 0, "a canary was written");
    // The host's own checkout is where it was.
    assert_eq!(git.run(&host_dir, &["rev-parse", "HEAD"]), host_head);

    // The guest's session did not move, and its Claude learned nothing of the copy.
    to_composer(&mut gt);
    let after_from = guest_mock.mark();
    type_line(&mut gt, &format!("after the copy {after}"));
    let req = guest_mock
        .wait_for(T, |r| r.index >= after_from && r.has_tools() && r.last_user_text().contains(&after))
        .unwrap_or_else(|| gt.fail("the guest's prompt after the copy never reached its mock"));
    assert!(!coroh_tools(&req).contains(&FETCH.to_owned()), "code_fetch offered to a guest with no folder");
    let named = [guest_folder.clone(), guest_home.workdir()].iter().any(|f| {
        let f = f.to_string_lossy();
        req.raw.contains(f.as_ref()) || req.raw.contains(&f.replace('/', "\\/"))
    });
    assert!(named, "the guest's request does not name its own folder");
    gt.wait_until("the reply after the copy", T, |s| s.contains(MOCK_REPLY));
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 6. A further /coroh clone: already there.
    let seen = command_answers(&guest_home, ALREADY).len();
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh clone");
    let again = wait_new_answer(&mut gt, &guest_home, ALREADY, seen);
    assert!(again.contains(&format!("{ALREADY}{path}; nothing was made.")), "{again}");

    // 7. Leaks, over every request of both mocks.
    let (hall, gall) = (host_mock.requests(), guest_mock.requests());
    let mut leaks = Vec::new();
    for (who, all) in [("host", &hall), ("guest", &gall)] {
        for m in [&claude_marker, &agents_marker, &command_marker, &env_marker, &body_marker] {
            if let Some(hit) = marker_hit(all, m) {
                leaks.push(format!("{who}: {m}: {hit}"));
            }
        }
    }
    for m in [&commit_marker, &path, &format!("clone/coroh-{room8}")] {
        if let Some(hit) = marker_hit(&gall, m) {
            leaks.push(format!("guest: {m}: {hit}"));
        }
    }
    if !leaks.is_empty() {
        dump_requests("host", &hall);
        dump_requests("guest", &gall);
        let _ = ht.save_transcript();
        let _ = gt.save_transcript();
    }
    assert!(leaks.is_empty(), "reached a model request:\n{}\nrequests: {}", leaks.join("\n"), artifacts_dir().display());
    eprintln!("requests: host {}, guest {}", hall.len(), gall.len());

    // The host stops; the copy stays.
    type_line(&mut ht, "/coroh stop");
    ht.wait_text("stopped sharing", T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(&mut ht, h.pid);
    assert!(copy.join(".git").is_dir(), "the copy went at the room's end");
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh stop");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g.pid);
    assert!(copy.join(".git").is_dir(), "the copy went with the daemon");
    assert_eq!(std::fs::read_dir(canaries.path()).unwrap().count(), 0, "a canary was written");
    drop(ht);
    drop(gt);
}

// ------------------------------------------------------------------ git

fn git_present() -> bool {
    Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// `git` with a home and config of its own.
struct Git {
    home: TempDir,
}

impl Git {
    fn new() -> Self {
        Git { home: tempfile::Builder::new().prefix("coroh-e2e-git-").tempdir().unwrap() }
    }

    /// `git ARGS` in `dir`, its trimmed stdout; a failure fails the test.
    #[track_caller]
    fn run(&self, dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }
}

/// The mod's data folder (`<config>/plugins/data/<plugin>`): the one there is.
#[track_caller]
fn plugin_data(home: &ClaudeHome) -> PathBuf {
    let data = home.config_dir().join("plugins/data");
    let found: Vec<PathBuf> = std::fs::read_dir(&data)
        .unwrap_or_else(|e| panic!("{}: {e}", data.display()))
        .flatten()
        .map(|d| d.path())
        .filter(|p| p.is_dir())
        .collect();
    assert_eq!(found.len(), 1, "one plugin data folder under {}: {found:?}", data.display());
    found.into_iter().next().unwrap()
}

// ------------------------------------------------------------------ requests

/// The coroh tools a messages request lists.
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

/// The first request whose raw body contains `marker` (plain substring; a
/// path is matched as JSON escapes it too).
fn marker_hit(all: &[Request], marker: &str) -> Option<String> {
    let escaped = marker.replace('/', "\\/");
    all.iter().find_map(|r| {
        let at = r.raw.find(marker).or_else(|| r.raw.find(&escaped))?;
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

// ------------------------------------------------------------------ command answers

/// The `/coroh` command answers in the transcripts of `home` that hold
/// `needle`, oldest first (local command output, unescaped).
fn command_answers(home: &ClaudeHome, needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(dirs) = std::fs::read_dir(home.config_dir().join("projects")) else { return found };
    for dir in dirs.flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            if f.path().extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            for line in std::fs::read_to_string(f.path()).unwrap_or_default().lines() {
                if !line.contains("local-command-stdout") {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    let mut one = None;
                    walk_strings(&v, &mut |s| {
                        let s = unescape(s);
                        if s.contains("<local-command-stdout>") && s.contains(needle) {
                            let s = s.replace("<local-command-stdout>", "").replace("</local-command-stdout>", "");
                            one = Some(s.strip_prefix("coroh: ").unwrap_or(&s).to_owned());
                        }
                    });
                    found.extend(one);
                }
            }
        }
    }
    found
}

fn unescape(s: &str) -> String {
    s.replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn walk_strings(v: &Value, f: &mut impl FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|v| walk_strings(v, f)),
        Value::Object(o) => o.values().for_each(|v| walk_strings(v, f)),
        _ => {}
    }
}

/// The answer holding `needle` after the first `seen` of them.
#[track_caller]
fn wait_new_answer(t: &mut Term, home: &ClaudeHome, needle: &str, seen: usize) -> String {
    let end = Instant::now() + T;
    loop {
        if let Some(a) = command_answers(home, needle).into_iter().nth(seen) {
            return a;
        }
        if Instant::now() >= end {
            t.fail(&format!("no new command answer holding {needle:?} (after {seen})"));
        }
        t.pump(Duration::from_millis(200));
    }
}

/// How many answers hold each of `needles` now.
fn counts(home: &ClaudeHome, needles: &[&str]) -> Vec<usize> {
    needles.iter().map(|n| command_answers(home, n).len()).collect()
}

/// The first answer holding any of `needles` beyond the `seen` counted before.
#[track_caller]
fn wait_any_answer(t: &mut Term, home: &ClaudeHome, needles: &[&str], seen: &[usize]) -> String {
    let end = Instant::now() + T;
    loop {
        for (n, before) in needles.iter().zip(seen) {
            if let Some(a) = command_answers(home, n).into_iter().nth(*before) {
                return a;
            }
        }
        if Instant::now() >= end {
            t.fail(&format!("no new command answer holding any of {needles:?}"));
        }
        t.pump(Duration::from_millis(200));
    }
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
    let _ = std::fs::write(artifacts_dir().join(format!("e2e-clone-screen-{step}.txt")), norm::private_text(&s.text()));
}

fn dump_requests(who: &str, all: &[Request]) {
    let doc: Vec<Value> = all
        .iter()
        .map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": norm::private_text(&r.raw) }))
        .collect();
    let _ = std::fs::write(
        artifacts_dir().join(format!("e2e-clone-requests-{who}.json")),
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
