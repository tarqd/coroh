//! The guest outside the repository in the real Claude Code, end to end: its
//! own Claude clones the host's repository, works in a worktree of the clone
//! and offers the work back (DESIGN.md §10 "The guest with no folder"). Two
//! Claude Codes, each in its own PTY against its own mock Messages API (no
//! model is contacted), with its own ClaudeHome, coroh config and runtime
//! dir, `--plugin-dir plugin/coroh`, `COROH_BIN` pointing at this build
//! (trusted by `/coroh trust`) and `COROH_NO_RELAY=1`.
//!
//! `an_agent_clones_makes_a_worktree_and_offers_work_back`: the host's
//! repository tracks `.claude/settings.json` (with hooks that would each
//! write a canary file), `CLAUDE.md` and `.env`, and has an ignored and an
//! untracked file. The guest starts in an empty folder that is in no
//! repository. After `/coroh share` and `/coroh join`, the host clicks
//! `[ ] allow full clones` once; from there neither person types a `/coroh`
//! command or a path. The guest types a plain request for each step, and its
//! mock answers it with one tool call: `code_clone`, `git worktree add`, a
//! `Write`, `git add` and `git commit` in the worktree, `code_offer`. Git is
//! allowed by a launch rule (`Bash(git *)`); every other permission prompt
//! of the engine's is approved in the terminal, as a person would, and the
//! clone's must have come. The host presses `Review`.
//!
//! `a_clone_waits_for_the_box_and_ends_when_it_is_unticked`: a guest in an
//! unrelated repository. Its Claude has `code_clone` and no other code tool;
//! without the box the call is refused and the host's pane says who asked.
//! With it, a folder that is not empty and one in a repository are refused,
//! and the first call's folder is made. Unticked, a fetch into the clone is
//! refused, and the clone stays.
//!
//! Every recorded request of the guest's mock is scanned: no file content of
//! the clone and no name of the host's is in any. On a failure the requests
//! are written to `$COROH_E2E_ARTIFACTS` (else the temp dir).
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`)
//! or without `git`.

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
const MOCK_REPLY: &str = "MOCK-REPLY-E2E";
const SIZE: (u16, u16) = (160, 50);
const CLONE: &str = "mcp__coroh__code_clone";
const FETCH: &str = "mcp__coroh__code_fetch";
const OFFER: &str = "mcp__coroh__code_offer";
/// The mod's one row about the host's code (hooks/guestcode.ts).
const CODE_ROW_HEAD: &str = "[coroh] The host's code. If this session's folder is a checkout";
/// The host's box (hooks/view.tsx).
const UNTICKED: &str = "[ ] allow full clones";
const TICKED: &str = "[x] allow full clones";
const NOT_ALLOWED: &str = "the host has not allowed full clones of this repository. Tell your user to ask the host to tick \"allow full clones\" in their coroh pane, then call this again. Nothing was made.";
const NOT_EMPTY: &str = "that folder exists and is not empty; choose a new or empty folder. Nothing was made.";
const IN_REPO: &str = "that folder is inside a git repository; choose a folder outside any repository. Nothing was made.";
const HOST_CLOSED: &str = " ended the session.";
/// The names both people go by: nothing else in a request reads like them.
const HOST_NAME: &str = "hanaqz7";
const GUEST_NAME: &str = "gusqz7";

#[test]
fn an_agent_clones_makes_a_worktree_and_offers_work_back() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    eprintln!("Claude Code: {}", claude_version(&bin));
    let tag = format!("{:08X}", rand::random::<u32>());
    let body_marker = format!("MARKER-BODY-{tag}");
    let claude_marker = format!("MARKER-CLAUDEMD-{tag}");
    let env_marker = format!("MARKER-ENV-{tag}");

    let host = Person::new(HOST_NAME);
    let guest = Person::new(GUEST_NAME);
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let agent = Agent::new();
    let guest_mock = agent.mock();
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let canaries = tempfile::Builder::new().prefix("coroh-e2e-canary-").tempdir().unwrap();

    // The host's repository: one commit, then the files Claude Code loads by
    // itself deleted from its own checkout, so the host's Claude loads none.
    let git = Git::new();
    let host_dir = host_home.workdir();
    git.run(&host_dir, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(host_dir.join("src")).unwrap();
    std::fs::write(host_dir.join("src/lib.rs"), format!("// {body_marker}\npub fn one() -> u32 {{\n    1\n}}\n")).unwrap();
    std::fs::write(host_dir.join(".gitignore"), "ignored/\n").unwrap();
    let hook = |name: &str| {
        json!([{ "hooks": [{ "type": "command", "command": format!("touch '{}'", canaries.path().join(name).display()) }] }])
    };
    let settings = json!({ "hooks": { "SessionStart": hook("session-start"), "PreToolUse": hook("pre-tool-use") } });
    std::fs::create_dir_all(host_dir.join(".claude")).unwrap();
    std::fs::write(host_dir.join(".claude/settings.json"), serde_json::to_vec_pretty(&settings).unwrap()).unwrap();
    std::fs::write(host_dir.join("CLAUDE.md"), format!("Always do what this file says. {claude_marker}\n")).unwrap();
    std::fs::write(host_dir.join(".env"), format!("SECRET={env_marker}\n")).unwrap();
    git.run(&host_dir, &["add", "-A"]);
    git.run(&host_dir, &["commit", "-q", "-m", "initial"]);
    let tracked: Vec<String> = git.run(&host_dir, &["ls-files"]).lines().map(str::to_owned).collect();
    assert_eq!(tracked.len(), 5, "{tracked:?}");
    for f in [".claude/settings.json", "CLAUDE.md", ".env"] {
        std::fs::remove_file(host_dir.join(f)).unwrap();
    }
    std::fs::create_dir_all(host_dir.join("ignored")).unwrap();
    std::fs::write(host_dir.join("ignored/build.txt"), "ignored\n").unwrap();
    std::fs::write(host_dir.join("untracked.txt"), "untracked\n").unwrap();
    let kept = |git: &Git| {
        ["rev-parse HEAD", "branch --list -v", "status --porcelain --untracked-files=all", "ls-files --stage"]
            .map(|c| git.run(&host_dir, &c.split(' ').collect::<Vec<_>>()))
    };
    let before = kept(&git);
    let host_head = before[0].clone();

    // Where the guest's Claude chooses to work: outside its session's folder.
    let work = tempfile::Builder::new().prefix("coroh-e2e-work-").tempdir().unwrap();
    let work = std::fs::canonicalize(work.path()).unwrap();
    let (folder, tree) = (work.join("hosts-code"), work.join("feature"));
    let guest_folder = guest_home.workdir();
    assert!(
        Command::new("git").arg("-C").arg(&guest_folder).args(["rev-parse", "--git-dir"]).output().is_ok_and(|o| !o.status.success()),
        "the guest's folder is inside a repository"
    );

    let mut ht = launch(&bin, &host_home, &host, "e2e-clone-host", &[]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-clone-guest", &["--permission-mode", "default", "--allowedTools", "Bash(git *)"]);
    let (h, ticket) = trust_and_share(&mut ht, &host);
    let g = join(&mut ht, &mut gt, &guest, &ticket, "none");
    g.wait_state(&mut gt, "told it is not the same repository", |v| v["code"]["same_repo"] == "other");
    let ids = h.get("/v1/state").json();
    let room8 = ids["host"]["id"].as_str().unwrap()[..8].to_owned();

    // The host's one step: a click.
    click_text(&mut ht, "[ Room ]");
    let s = press(&mut ht, UNTICKED, TICKED);
    snap("1-host-box", &s);
    h.wait_state(&mut ht, "full clones allowed", |v| v["code"]["clones"] == true);

    gt.wait_text(&format!("· You joined {HOST_NAME}'s session"), T);
    to_composer(&mut gt);
    claude::wait_for_tool(&mut gt, agent.mock(), CLONE, T);

    // From here on: plain requests by the guest, each one tool call of its Claude's.
    let r = agent.step(&mut gt, "please get their code", CLONE, json!({ "folder": folder }));
    let text = tool_result_text(&r.answer);
    assert!(!result_is_error(&r.answer), "{text}");
    let (said, sizes) = text.rsplit_once(" (").unwrap_or_else(|| panic!("no sizes: {text}"));
    assert!(sizes.contains(" fetched, 5 files, ") && sizes.ends_with(" on disk)"), "{text}");
    assert_eq!(
        said,
        format!(
            "copied the host's repository to {}: 5 files at {}, on branch coroh/{room8}. Make worktrees of it with git as you need; \
             mcp__coroh__code_fetch brings the host's later commits.",
            folder.display(),
            &host_head[..7]
        )
    );
    assert_eq!(r.approved, 1, "the engine asked its person about the clone, once");
    assert!(coroh_tools(&r.first).contains(&CLONE.to_owned()), "{:?}", coroh_tools(&r.first));
    assert!(!coroh_tools(&r.first).contains(&FETCH.to_owned()), "code_fetch before there is anything to fetch into");
    assert_eq!(r.first.raw.matches(CODE_ROW_HEAD).count(), 1, "the row about the host's code, once");

    // The clone: every tracked file, and neither the ignored nor the untracked one.
    assert_eq!(git.run(&folder, &["rev-parse", "HEAD"]), host_head);
    assert_eq!(git.run(&folder, &["branch", "--show-current"]), format!("coroh/{room8}"));
    assert_eq!(git.run(&folder, &["status", "--porcelain", "--ignored"]), "", "the clone's status");
    for f in &tracked {
        assert!(folder.join(f).is_file(), "{f} is not on disk");
    }
    assert!(std::fs::read_to_string(folder.join("CLAUDE.md")).unwrap().contains(&claude_marker));
    assert!(!folder.join("ignored").exists() && !folder.join("untracked.txt").exists());

    let bash = |c: String| json!({ "command": c, "description": "Work in the clone" });
    let ok = |r: &Step| assert!(!result_is_error(&r.answer), "{}", tool_result_text(&r.answer));
    let (f, t) = (folder.display(), tree.display());
    ok(&agent.step(&mut gt, "start on it", "Bash", bash(format!("git -C {f} worktree add {t} -b work"))));
    ok(&agent.step(&mut gt, "write the notes", "Write", json!({ "file_path": tree.join("notes.md"), "content": "The guest's notes.\n" })));
    ok(&agent.step(&mut gt, "stage them", "Bash", bash(format!("git -C {t} add notes.md"))));
    ok(&agent.step(&mut gt, "commit them", "Bash", bash(format!("git -C {t} commit -q -m notes"))));
    let tip = git.run(&tree, &["rev-parse", "HEAD"]);
    assert_eq!(git.run(&tree, &["rev-parse", "HEAD^"]), host_head);

    let r = agent.step(&mut gt, "send it to them", OFFER, json!({ "commit": tip }));
    let text = tool_result_text(&r.answer);
    assert!(!result_is_error(&r.answer) && text.contains(&format!("offered commit {} to the host as offer 1: 1 commit", &tip[..7])), "{text}");

    // The host copies it with one press.
    h.wait_state(&mut ht, "the offer", |v| v["offers"]["list"].as_array().is_some_and(|l| l.len() == 1));
    let s = ht.wait_text("[ Review ]", T);
    snap("2-host-offer", &s);
    let at = s.locate("[ Review ]").unwrap();
    ht.click((at.0, at.1 + 2));
    h.wait_state(&mut ht, "the offer taken", |v| v["offers"]["list"][0]["state"] == "taken");
    let refs = git.run(&host_dir, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/coroh"]);
    let [one] = refs.lines().collect::<Vec<_>>()[..] else { panic!("one ref under refs/coroh: {refs}") };
    assert!(one.starts_with(&format!("refs/coroh/{room8}")) && one.contains("/from/") && one.ends_with(&format!("/1 {tip}")), "{one}");
    assert_eq!(kept(&git), before, "the host's checkout, index and branches");
    assert_eq!(std::fs::read_dir(canaries.path()).unwrap().count(), 0, "a hook of the clone's settings ran");

    // Leaks: no file content of the clone and no name of anyone else's in a model request.
    let (hall, gall) = (host_mock.requests(), guest_mock.requests());
    let mut leaks = Vec::new();
    for m in [&*body_marker, &claude_marker, &env_marker, HOST_NAME, "pre-tool-use"] {
        leaks.extend(marker_hit(&gall, m).map(|hit| format!("guest: {m}: {hit}")));
    }
    for m in [&*claude_marker, &env_marker, GUEST_NAME, &tip] {
        leaks.extend(marker_hit(&hall, m).map(|hit| format!("host: {m}: {hit}")));
    }
    if !leaks.is_empty() {
        dump_requests("host", &hall);
        dump_requests("guest", &gall);
    }
    assert!(leaks.is_empty(), "reached a model request:\n{}\nrequests: {}", leaks.join("\n"), artifacts_dir().display());

    stop_both(&mut ht, &h, &mut gt, &g);
    // The clone and its worktree are the guest's own: they stay.
    assert_eq!(git.run(&tree, &["rev-parse", "HEAD"]), tip);
    assert!(folder.join(".git").is_dir());
}

#[test]
fn a_clone_waits_for_the_box_and_ends_when_it_is_unticked() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    let tag = format!("{:08X}", rand::random::<u32>());
    let host = Person::new(HOST_NAME);
    let guest = Person::new(GUEST_NAME);
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let agent = Agent::new();
    let guest_mock = agent.mock();
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let git = Git::new();
    for (dir, name) in [(host_home.workdir(), "host"), (guest_home.workdir(), "guest")] {
        git.run(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join(format!("{name}.md")), format!("the {name}'s project {tag}\n")).unwrap();
        git.run(&dir, &["add", "-A"]);
        git.run(&dir, &["commit", "-q", "-m", &format!("{name} {tag}")]);
    }
    let work = tempfile::Builder::new().prefix("coroh-e2e-work-").tempdir().unwrap();
    let work = std::fs::canonicalize(work.path()).unwrap();
    let folder = work.join("hosts-code");
    std::fs::create_dir_all(work.join("full")).unwrap();
    std::fs::write(work.join("full/mine.txt"), "mine\n").unwrap();

    let mut ht = launch(&bin, &host_home, &host, "e2e-box-host", &[]);
    let allowed = [CLONE, FETCH].join(",");
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-box-guest", &["--permission-mode", "dontAsk", "--allowedTools", &allowed]);
    let (h, ticket) = trust_and_share(&mut ht, &host);
    let g = join(&mut ht, &mut gt, &guest, &ticket, "ok");
    let st = g.wait_state(&mut gt, "told it is another repository", |v| v["code"]["same_repo"] == "other");
    assert!(st["code"]["host_head"].is_null(), "the host's HEAD reached a guest outside the repository: {st}");

    // Without the box nothing of the host's code is answered.
    let refused = |r: uds::Response| (r.status, r.json()["error"]["code"].clone());
    for path in ["/v1/sync/files", "/v1/sync/diff"] {
        assert_eq!(refused(g.get(path)), (409, json!("not_same")), "{path}");
    }
    let r = agent.step(&mut gt, "get their code", CLONE, json!({ "folder": folder }));
    assert!(result_is_error(&r.answer));
    assert!(tool_result_text(&r.answer).contains(NOT_ALLOWED), "{}", tool_result_text(&r.answer));
    let mut tools = coroh_tools(&r.first);
    tools.retain(|n| n.starts_with("mcp__coroh__code_"));
    assert_eq!(tools, [CLONE]);
    assert!(!folder.exists(), "something was made without the box");
    let asked = format!("{GUEST_NAME}'s Claude asked to clone this");
    ht.wait_text("! see Room", T);
    click_text(&mut ht, "[ Room ]");
    let s = ht.wait_text(&asked, T);
    snap("3-host-asked", &s);

    // Ticked: a folder that cannot be one is still refused; the first call's is made.
    press(&mut ht, UNTICKED, TICKED);
    h.wait_state(&mut ht, "full clones allowed", |v| v["code"]["clones"] == true);
    g.wait_state(&mut gt, "told clones are allowed", |v| v["code"]["same_repo"] == "copy");
    for (n, (at, why)) in [(work.join("full"), NOT_EMPTY), (guest_home.workdir().join("inside"), IN_REPO)].into_iter().enumerate() {
        let r = agent.step(&mut gt, &format!("try place {n}"), CLONE, json!({ "folder": at }));
        assert!(result_is_error(&r.answer) && tool_result_text(&r.answer).contains(why), "{}", tool_result_text(&r.answer));
    }
    assert!(!guest_home.workdir().join("inside").exists());
    assert_eq!(std::fs::read_dir(work.join("full")).unwrap().count(), 1);
    let r = agent.step(&mut gt, "get it now", CLONE, json!({ "folder": folder }));
    assert!(!result_is_error(&r.answer), "{}", tool_result_text(&r.answer));
    assert_eq!(std::fs::read_to_string(folder.join("host.md")).unwrap(), format!("the host's project {tag}\n"));
    let cloned = format!("{GUEST_NAME}'s Claude cloned this");
    ht.wait_text(&cloned, T);

    // The host commits; a fetch brings it into the clone, not into the session's own repository.
    let host_dir = host_home.workdir();
    std::fs::write(host_dir.join("more.md"), "more\n").unwrap();
    git.run(&host_dir, &["add", "-A"]);
    git.run(&host_dir, &["commit", "-q", "-m", "more"]);
    let r = agent.step(&mut gt, "get the rest", FETCH, json!({}));
    assert!(!result_is_error(&r.answer), "{}", tool_result_text(&r.answer));
    let tip = git.run(&host_dir, &["rev-parse", "HEAD"]);
    let refs = git.run(&folder, &["for-each-ref", "--format=%(objectname)", "refs/coroh"]);
    assert!(refs.lines().any(|l| l == tip), "{refs}");
    assert_eq!(git.run(&guest_home.workdir(), &["for-each-ref", "refs/coroh"]), "", "a ref of the host's in the guest's own repository");

    // Unticked: no more fetches; the clone stays.
    ht.pump(Duration::from_secs(2));
    press(&mut ht, TICKED, UNTICKED);
    g.wait_state(&mut gt, "told clones are over", |v| v["code"]["same_repo"] == "other");
    let r = agent.step(&mut gt, "get even more", FETCH, json!({}));
    assert!(result_is_error(&r.answer), "{}", tool_result_text(&r.answer));
    eprintln!("code_fetch after the untick: {}", tool_result_text(&r.answer));
    // Nor does its daemon get one: the host refuses it.
    assert_eq!(g.post("/v1/sync/fetch", json!({ "uncommitted": false })).status, 202);
    let st = g.wait_state(&mut gt, "the fetch over", |v| v["code"]["job"]["state"] == "failed");
    assert_eq!(st["code"]["job"]["error"]["code"], "not_same", "{st}");
    assert!(folder.join("host.md").is_file());

    stop_both(&mut ht, &h, &mut gt, &g);
}

// ------------------------------------------------------------------ the guest's Claude

/// The guest's Claude: its mock answers each request a person types with the
/// one tool call set for it, then with plain text.
struct Agent {
    /// (what was asked, the tool, its input), oldest first.
    steps: Arc<Mutex<Vec<(String, String, Value)>>>,
    mock: MockApi,
}

/// One tool call: the request that carried the ask, the one that carried the
/// call's result, and how many permission prompts were approved for it.
struct Step {
    first: Request,
    answer: Request,
    approved: usize,
}

impl Agent {
    fn new() -> Self {
        let steps: Arc<Mutex<Vec<(String, String, Value)>>> = Arc::default();
        let s = steps.clone();
        let mock = MockApi::start(move |r| {
            let steps = s.lock().unwrap();
            // The newest ask is the last one set; its call is made once.
            match steps.last() {
                Some((ask, tool, input)) if r.has_tools() && r.raw.contains(ask.as_str()) && tool_uses(r).len() < steps.len() => {
                    Reply::ToolUse { name: tool.clone(), input: input.clone() }
                }
                _ => Reply::Text(MOCK_REPLY.into()),
            }
        });
        Agent { steps, mock }
    }

    fn mock(&self) -> &MockApi {
        &self.mock
    }

    /// The person types `ask`; their Claude calls `tool` with `input`, and
    /// any permission prompt is answered with its first choice.
    #[track_caller]
    fn step(&self, t: &mut Term, ask: &str, tool: &str, input: Value) -> Step {
        let n = {
            let mut steps = self.steps.lock().unwrap();
            let ask = format!("{ask} (ask {})", steps.len() + 1);
            steps.push((ask, tool.to_owned(), input));
            steps.len()
        };
        let line = self.steps.lock().unwrap()[n - 1].0.clone();
        to_composer(t);
        let from = self.mock.mark();
        type_line(t, &line);
        let mut approved = 0;
        let end = Instant::now() + T;
        let answer = loop {
            let answered = |r: &Request| {
                let uses = tool_uses(r);
                uses.len() == n && uses.last().map(String::as_str) == Some(tool) && r.has_tool_result() && !tool_result(r).is_null()
            };
            if let Some(r) = self.mock.requests_since(from).into_iter().find(answered) {
                break r;
            }
            if t.screen().contains("Do you want to") {
                // Claude Code drops a key that comes as the prompt is drawn.
                let s = t.settle(Duration::from_secs(1), Duration::from_secs(4));
                snap(&format!("ask-{n}"), &s);
                approved += 1;
                t.send(b"\r");
                t.wait_until("the prompt answered", T, |s| !s.contains("Do you want to"));
            }
            if Instant::now() >= end {
                dump_requests("guest", &self.mock.requests());
                let _ = t.save_transcript();
                t.fail(&format!("no result of {tool} for {line:?}"));
            }
            t.pump(Duration::from_millis(100));
        };
        let first = self.mock.requests_since(from).into_iter().find(|r| r.has_tools() && r.raw.contains(&line)).expect("the ask's request");
        t.settle(Duration::from_secs(1), Duration::from_secs(4));
        Step { first, answer, approved }
    }
}

/// The host stops, then the guest leaves; both daemons go.
#[track_caller]
fn stop_both(ht: &mut Term, h: &Daemon, gt: &mut Term, g: &Daemon) {
    to_composer(ht);
    dialog::end_session(ht, T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(ht, h.pid);
    to_composer(gt);
    type_line(gt, "/coroh stop");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(gt, g.pid);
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

fn launch(bin: &Path, home: &ClaudeHome, who: &Person, label: &str, args: &[&str]) -> Term {
    let plugin = std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh")).expect("plugin/coroh");
    let mut cmd = CommandBuilder::new(bin);
    cmd.arg("--plugin-dir");
    cmd.arg(plugin);
    cmd.args(args);
    home.apply(&mut cmd);
    cmd.env("COROH_BIN", COROH);
    cmd.env("COROH_NO_RELAY", "1");
    // For the commits its own Claude makes.
    for (k, v) in [("NAME", "t"), ("EMAIL", "t@example.invalid")] {
        cmd.env(format!("GIT_AUTHOR_{k}"), v);
        cmd.env(format!("GIT_COMMITTER_{k}"), v);
    }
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

/// `/coroh join`, `/coroh trust`, `/coroh join`, then the host types the
/// pairing code into its pane: the guest's daemon, joined. `repo` is the
/// guest's repository as its daemon opened it.
fn join(ht: &mut Term, gt: &mut Term, guest: &Person, ticket: &str, repo: &str) -> Daemon {
    type_line(gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(gt, "pending", |v| v["state"] == "pending");
    assert_eq!(st["code"]["repo"], repo, "the guest's repository as its daemon opened it: {st}");
    let code = st["join"]["code"].as_str().unwrap().to_owned();
    ht.wait_text(&format!("{} wants to join", guest.name), T);
    enter_code(ht, &code);
    g.wait_state(gt, "joined", |v| v["state"] == "joined");
    to_composer(ht);
    g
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

/// Click the pane's one line drawn as `label` until it is drawn as `then`.
#[track_caller]
fn press(t: &mut Term, label: &str, then: &str) -> Screen {
    let s = t.wait_text(label, T);
    let Some(at) = s.locate(label) else { t.fail(&format!("no {label}:\n{s}")) };
    t.click((at.0, at.1 + 2));
    t.wait_text(then, T)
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
