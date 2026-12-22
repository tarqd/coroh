//! Code sharing in the real Claude Code, end to end (Phase 3, checkpoints C8
//! and C9a): two Claude Codes, each in its own PTY against its own
//! mock Messages API, with its own ClaudeHome, coroh config and runtime dir,
//! `--plugin-dir plugin/coroh`, `COROH_BIN` pointing at this build (trusted
//! by `/coroh trust`) and `COROH_NO_RELAY=1`. Each runs in its own clone of
//! one upstream repository (a bare repository in a temp dir), so neither
//! clone names the other's folder.
//!
//! 1. The host's clone gets a commit the upstream doesn't have (its subject
//!    holds a marker) and an uncommitted change (another marker). The host
//!    types `/coroh share`, and nothing else about code: both levels are on.
//! 2. The guest types `/coroh join <ticket>` (the join names the guest's
//!    clone as `repo_root`, from `$.session.repo()`); the host types the
//!    pairing code into its pane. The guest's daemon reports the host's
//!    grant and that this is the same repository.
//! 3. Chat both ways through the panes.
//! 4. The guest asks its Claude about the host's code: its mock calls
//!    `mcp__coroh__code_changes`, then `code_diff`, then `code_fetch`, each
//!    after the last one's result came back. Each result is a
//!    `<coroh-code host="…" kind="…">` block: the change list names the
//!    changed file, the diff holds the uncommitted marker, the fetch frame
//!    names `refs/coroh/<room>/host` and the commit's subject. The guest's
//!    Claude runs in `dontAsk` mode with `--allowedTools` naming the tools
//!    it calls (auto mode's server-side check cannot reach the mock, and
//!    auto mode sets a plain `Bash` rule aside). Neither person pressed or
//!    typed anything for it: the host's switches are as the share left them
//!    and no guest was allowed a full copy.
//! 5. `refs/coroh/<room>/host` in the guest's clone is the host's HEAD;
//!    the guest's HEAD, branches and files did not change.
//! 6. The guest types `/coroh worktree` (C9a): the session moves into
//!    `<plugin data>/wt/coroh-<room8>`, a linked worktree of the guest's
//!    clone on `coroh/<room8>` at the guest's own HEAD, with nothing of the
//!    host's checked out. The room is still joined: the same daemon, under
//!    the same session id. The guest's Claude then calls
//!    `mcp__coroh__session_read`, `code_changes` and Bash, and each answers
//!    from the copy (Bash prints the copy's folder, branch and HEAD).
//! 7. The host types `/coroh stop`: the guest's daemon ends and the ref
//!    stays; after `/clear`, a guest prompt lists no coroh code tool (nor
//!    did the one before the join).
//!
//! A second test covers a guest whose session runs in a linked worktree of
//! its clone: `$.session.repo()` names the main checkout, the guest daemon
//! reports `repo: ok`, and `/coroh worktree` starts the copy from the linked
//! worktree's HEAD.
//!
//! Every recorded request of both mocks is scanned: the chat markers and the
//! pairing code reach neither; the host's folder never reaches the guest's
//! mock; the host's commit subject and uncommitted marker reach the guest's
//! mock only inside a tool result's `<coroh-code host="…">` block; the
//! guest's question never reaches the host's. On a failure the requests are
//! written to `$COROH_E2E_ARTIFACTS` (else the temp dir).
//!
//! Skips without `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`)
//! or without `git` (used to make the repositories and to check the refs).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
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
const CHANGES: &str = "mcp__coroh__code_changes";
const DIFF: &str = "mcp__coroh__code_diff";
const FETCH: &str = "mcp__coroh__code_fetch";
const TOOLS: [&str; 3] = [CHANGES, DIFF, FETCH];
const READ: &str = "mcp__coroh__session_read";
const BASH: &str = "Bash";
/// The start of `/coroh worktree`'s answer (hooks/workspace.ts).
const MOVED: &str = "This session now works in ";
/// The row the mod appends once per room for the guest's Claude (hooks/guestcode.ts).
const CODE_ROW_HEAD: &str = "[coroh] The host shares this repository's commits and uncommitted changes;";
const HOST_CLOSED: &str = "The host closed the room.";
const STAYS: &str = "The room ended; this session stays in coroh's worktree, which is yours.";
const EXIT_WT: &str = "ExitWorktree";
/// The opening of a block the guest daemon framed.
const BLOCK_OPEN: &str = "<coroh-code host=\"";
const BLOCK_CLOSE: &str = "</coroh-code>";

#[test]
fn guest_reads_and_fetches_the_hosts_code_through_frames_only() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    eprintln!("Claude Code: {}", claude_version(&bin));
    let tag = format!("{:08X}", rand::random::<u32>());
    let commit_marker = format!("MARKER-HCOMMIT-{tag}");
    let wip_marker = format!("MARKER-WIP-{tag}");
    let host_chat = format!("MARKER-HCHAT-{tag}");
    let guest_chat = format!("MARKER-GCHAT-{tag}");
    let ask = format!("ASK-CODE-{tag}");
    let before = format!("BEFORE-{tag}");
    let host_prompt = format!("HOSTPROMPT-{tag}");
    let fresh = format!("FRESH-{tag}");
    let answered = format!("GUEST-ANSWERED-{tag}");
    let ask_wt = format!("ASK-WT-{tag}");
    let answered_wt = format!("GUEST-WT-ANSWERED-{tag}");

    let host = Person::new("hana");
    let guest = Person::new("gus");
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    // How many tools the conversation had called when the question after
    // the move first came: the calls past it are that question's.
    let wt_base: Arc<Mutex<Option<usize>>> = Arc::default();
    let guest_mock = {
        let (ask, answered) = (ask.clone(), answered.clone());
        let (ask_wt, answered_wt) = (ask_wt.clone(), answered_wt.clone());
        let fresh = fresh.clone();
        let wt_base = wt_base.clone();
        MockApi::start(move |r| {
            if !r.has_tools() {
                return Reply::Text(MOCK_REPLY.into());
            }
            // The new thread after the room ended: Bash shows where it works.
            if asked(r, &fresh) {
                return match last_tool_use(r).as_deref() {
                    Some(BASH) => Reply::Text(MOCK_REPLY.into()),
                    _ => Reply::ToolUse { name: BASH.into(), input: json!({ "command": WHERE, "description": "Show where this session works" }) },
                };
            }
            // After the move: a session tool, a code tool, then Bash, each
            // after the last one's result came back.
            if asked(r, &ask_wt) {
                let uses = tool_uses(r);
                let base = *wt_base.lock().unwrap().get_or_insert(uses.len());
                return match uses.get(base..).and_then(<[String]>::last).map(String::as_str) {
                    None => Reply::ToolUse { name: READ.into(), input: json!({}) },
                    Some(READ) => Reply::ToolUse { name: CHANGES.into(), input: json!({}) },
                    Some(CHANGES) => Reply::ToolUse { name: BASH.into(), input: json!({ "command": WHERE, "description": "Show where this session works" }) },
                    _ => Reply::Text(format!("{MOCK_REPLY} {answered_wt}")),
                };
            }
            if r.has_tool_result() {
                // One tool after another: the next is decided by the last
                // one called.
                return match last_tool_use(r).as_deref() {
                    Some(CHANGES) => Reply::ToolUse { name: DIFF.into(), input: json!({}) },
                    Some(DIFF) => Reply::ToolUse { name: FETCH.into(), input: json!({}) },
                    _ => Reply::Text(format!("{MOCK_REPLY} {answered}")),
                };
            }
            if r.last_user_text().contains(&ask) {
                Reply::ToolUse { name: CHANGES.into(), input: json!({}) }
            } else {
                Reply::Text(MOCK_REPLY.into())
            }
        })
    };
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());

    // The repositories: an upstream, the host's clone with one commit more
    // and an uncommitted change, the guest's clone of the upstream.
    let repos = Repos::new(&host_home, &guest_home, &commit_marker, &wip_marker);
    let host_folder = std::fs::canonicalize(host_home.workdir()).unwrap();
    let host_folder = host_folder.to_string_lossy().into_owned();
    let guest_head = repos.git(&repos.guest, &["rev-parse", "HEAD"]);
    let guest_branches = repos.git(&repos.guest, &["for-each-ref", "refs/heads", "--format=%(refname) %(objectname)"]);
    let host_head = repos.git(&repos.host, &["rev-parse", "HEAD"]);
    assert_ne!(guest_head, host_head, "the host's clone has a commit the guest's lacks");

    let mut ht = launch(&bin, &host_home, &host, "e2e-code-host", &[]);
    // `dontAsk`: what is allowed runs, anything else is refused without a
    // dialog. (Auto mode sets a plain `Bash` rule aside and its server-side
    // check cannot reach the mock.)
    let allowed = [&TOOLS[..], &[BASH]].concat().join(",");
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-code-guest", &["--permission-mode", "dontAsk", "--allowedTools", &allowed]);

    // 1. Host: share. That is all: code is shared from then on.
    let (h, ticket) = trust_and_share(&mut ht, &host);
    // The empty room says so.
    let s = ht.wait_until("the pane names the code", T, |s| squeezed(s).contains(&squeeze("uncommitted changes included.")));
    snap("1-host-shared", &s);
    let as_shared = h.wait_state(&mut ht, "both levels on", |v| v["code"]["grant"] == json!({ "commits": true, "uncommitted": true }))["code"].clone();
    assert_eq!(as_shared["want"], json!({ "code": true, "uncommitted": true }), "{as_shared}");

    // 2. Guest: a prompt before joining (no coroh tool), then join; the
    // host types the pairing code into its pane.
    type_line(&mut gt, &format!("before joining {before}"));
    let first = guest_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&before))
        .expect("the guest's first prompt reached its mock");
    assert_eq!(coroh_code_tools(&first), Vec::<String>::new(), "coroh code tools before joining");
    gt.wait_until("the guest's first reply", T, |s| s.contains(MOCK_REPLY));
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let guest_before_join = guest_mock.mark();
    let host_before_join = host_mock.mark();
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(&mut gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(&mut gt, "pending", |v| v["state"] == "pending");
    let code = st["join"]["code"].as_str().unwrap().to_owned();
    // The join named the guest's own clone (`$.session.repo()`).
    assert_eq!(st["code"]["repo"], "ok", "the guest's repository as its daemon opened it: {st}");
    gt.wait_text(&spaced(&code), T);
    ht.wait_text(&format!("{} wants to join", guest.name), T);
    enter_code(&mut ht, &code);
    let st = g.wait_state(&mut gt, "joined with the host's grant", |v| {
        v["state"] == "joined" && v["code"]["grant"] == json!({ "commits": true, "uncommitted": true }) && v["code"]["same_repo"] == "same"
    });
    assert_eq!(st["code"]["host_head"], host_head.as_str(), "{st}");
    // The Code section is in the Room view; the timeline's first line says what the
    // guest's Claude can read.
    gt.wait_text("Your Claude can read this session and hana's code. Just ask.", T);
    click_text(&mut gt, "[ Room ]");
    gt.wait_text("Same repository as the host", T);
    let s = gt.wait_text("Uncommitted changes: shared by the host", T);
    snap("2-guest-code-section", &s);
    // Back to Chat: the chat below is read from the transcript.
    click_text(&mut gt, "[ Chat ]");
    to_composer(&mut ht);

    // 3. Chat both ways through the panes.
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
    ht.wait_text(&guest_chat, T);
    to_composer(&mut ht);
    to_composer(&mut gt);
    // A host prompt: the host's own requests are scanned too.
    type_line(&mut ht, &format!("please answer {host_prompt}"));
    host_mock
        .wait_for(T, |r| r.has_tools() && r.last_user_text().contains(&host_prompt))
        .expect("the host's prompt reached its mock");
    ht.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 4. The guest asks its Claude; the mock calls the three tools in turn.
    let asked_from = guest_mock.mark();
    type_line(&mut gt, &format!("what did the host change {ask}"));
    let asked = guest_mock
        .wait_for(T, |r| r.index >= asked_from && r.has_tools() && r.last_user_text().contains(&ask))
        .unwrap_or_else(|| gt.fail("the guest's question never reached its mock"));
    let mut listed = coroh_code_tools(&asked);
    listed.sort();
    let mut want = TOOLS.map(String::from).to_vec();
    // Both sides are in one repository, so offering is there from the join too.
    want.extend(["mcp__coroh__code_offer", "mcp__coroh__code_offer_status"].map(String::from));
    want.sort();
    assert_eq!(listed, want, "coroh code tools while joined with both levels");
    assert!(texts(&asked).iter().any(|s| s.contains(CODE_ROW_HEAD)), "no code row in the guest's request");
    no_permission_prompt(&mut gt, &guest_mock, asked_from);
    let result_of = |tool: &str| {
        guest_mock
            .wait_for(T, |r| r.index >= asked_from && r.has_tool_result() && last_tool_use(r).as_deref() == Some(tool))
            .unwrap_or_else(|| {
                dump_requests("guest", &guest_mock.requests());
                panic!("no request carried the result of {tool}")
            })
    };
    let changes = result_of(CHANGES);
    let text = tool_result_text(&changes);
    eprintln!("code_changes ({} chars): {:?}", text.chars().count(), text.chars().take(300).collect::<String>());
    assert!(!result_is_error(&changes), "code_changes failed: {text}");
    assert!(text.starts_with(BLOCK_OPEN) && text.contains("kind=\"changes\""), "no changes block: {text}");
    assert!(text.contains("README.md"), "the changed file is not listed: {text}");
    let diff = result_of(DIFF);
    let text = tool_result_text(&diff);
    assert!(!result_is_error(&diff), "code_diff failed: {text}");
    assert!(text.starts_with(BLOCK_OPEN) && text.contains("kind=\"diff\""), "no diff block: {text}");
    assert!(text.contains(&wip_marker), "the uncommitted change is not in the diff: {text}");
    let fetched = result_of(FETCH);
    let text = tool_result_text(&fetched);
    eprintln!("code_fetch ({} chars): {:?}", text.chars().count(), text.chars().take(400).collect::<String>());
    assert!(!result_is_error(&fetched), "code_fetch failed: {text}");
    assert!(text.starts_with(BLOCK_OPEN) && text.contains("kind=\"fetch\""), "no fetch block: {text}");
    let room = h.get("/v1/state").json()["host"]["id"].as_str().unwrap()[..16].to_owned();
    let host_ref = format!("refs/coroh/{room}/host");
    assert!(text.contains(&host_ref), "the fetch frame does not name {host_ref}: {text}");
    assert!(text.contains(&commit_marker), "the fetch frame does not hold the commit's subject: {text}");
    snap("3-guest-answered", &gt.wait_text(&answered, T));
    // All of it with no gesture about code by either person: the switches
    // stand as the share left them, and in every `code` event of the room
    // both levels are on and no guest was allowed a copy.
    let now = h.get("/v1/state").json()["code"].clone();
    assert_eq!((&now["want"], &now["grant"]), (&as_shared["want"], &as_shared["grant"]), "{now}");
    let relations: Vec<&Value> = now["guests"].as_array().unwrap().iter().map(|g| &g["relation"]).collect();
    assert_eq!(relations, [&json!("same")], "{now}");
    let feed = h.get("/v1/feed?after=0&wait=1").json();
    let codes: Vec<&Value> = feed["events"].as_array().unwrap().iter().filter(|e| e["t"] == "code").collect();
    assert!(!codes.is_empty(), "no code event told of the guest: {feed}");
    for e in codes {
        assert_eq!(e["want"], as_shared["want"], "a switch was used: {e}");
        assert!(e["guests"].as_array().unwrap().iter().all(|g| g["relation"] != "copy"), "a copy was allowed: {e}");
    }

    // 5. The ref is in the guest's clone; nothing else of it moved.
    assert_eq!(repos.git(&repos.guest, &["rev-parse", &host_ref]), host_head, "{host_ref} in the guest's clone");
    assert_eq!(repos.git(&repos.guest, &["rev-parse", "HEAD"]), guest_head, "the guest's HEAD moved");
    assert_eq!(
        repos.git(&repos.guest, &["for-each-ref", "refs/heads", "--format=%(refname) %(objectname)"]),
        guest_branches,
        "the guest's branches moved"
    );
    assert_eq!(repos.git(&repos.guest, &["status", "--porcelain"]), "", "the guest's checkout changed");
    let st = g.get("/v1/state").json();
    assert_eq!(st["code"]["fetched"]["head"], host_head.as_str(), "{st}");

    // 6. The move (C9a): `/coroh worktree` moves the guest's session into
    // a worktree of its own clone, on `coroh/<room8>` at its own HEAD; the
    // room stays joined (the same daemon, the same session) and the
    // session's tools, a code tool and Bash all work in the copy.
    let info = guest.info_file();
    let room8 = &room[..8];
    let wt_branch = format!("coroh/{room8}");
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh worktree");
    gt.wait_until("the worktree answer", T, |s| squeezed(s).contains(&squeeze(MOVED)));
    let answer = wait_answer(&mut gt, &guest_home, MOVED);
    eprintln!("/coroh worktree: {answer}");
    let copy = workspace_copy(&guest_home, &format!("coroh-{room8}"));
    assert!(answer.contains(&format!("{} on branch {wt_branch}", copy.display())), "the answer names the copy: {answer}");
    assert!(copy.join(".git").is_file(), "the copy is a linked worktree: {}", copy.display());
    assert_eq!(repos.git(&copy, &["rev-parse", "HEAD"]), guest_head, "the copy starts at the guest's own HEAD");
    assert_eq!(repos.git(&copy, &["branch", "--show-current"]), wt_branch);
    assert_eq!(repos.git(&repos.guest, &["rev-parse", &format!("refs/heads/{wt_branch}")]), guest_head);
    // Nothing of the host's is checked out there.
    let lib = std::fs::read_to_string(copy.join("src/lib.rs")).unwrap();
    assert!(!lib.contains("fn two"), "the host's commit is checked out in the copy: {lib}");
    let readme = std::fs::read_to_string(copy.join("README.md")).unwrap();
    assert!(!readme.contains(&wip_marker), "the host's uncommitted change is in the copy");
    // The guest's own checkout did not move.
    assert_eq!(repos.git(&repos.guest, &["rev-parse", "HEAD"]), guest_head, "the guest's HEAD moved");
    assert_eq!(repos.git(&repos.guest, &["branch", "--show-current"]), "main");
    // The same daemon, still joined: no session.end, the same session.
    assert_eq!(guest.info_file(), info, "the guest's daemon changed");
    let st = g.get("/v1/state").json();
    assert_eq!(st["state"], "joined", "{st}");
    snap("3b-guest-moved", &gt.screen());
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    let wt_from = guest_mock.mark();
    type_line(&mut gt, &format!("now in the worktree {ask_wt}"));
    guest_mock
        .wait_for(T, |r| r.index >= wt_from && r.has_tools() && r.last_user_text().contains(&ask_wt))
        .unwrap_or_else(|| gt.fail("the guest's question after the move never reached its mock"));
    no_permission_prompt(&mut gt, &guest_mock, wt_from);
    let mut wt_result = |tool: &str| {
        let end = Instant::now() + T;
        loop {
            let base = wt_base.lock().unwrap().unwrap_or(usize::MAX);
            let hit = guest_mock.requests_since(wt_from).into_iter().find(|r| {
                r.has_tool_result() && tool_uses(r).get(base..).and_then(<[String]>::last).map(String::as_str) == Some(tool)
            });
            if let Some(r) = hit {
                return r;
            }
            if Instant::now() >= end {
                dump_requests("guest", &guest_mock.requests());
                gt.fail(&format!("no request after the move carried the result of {tool}"));
            }
            gt.pump(Duration::from_millis(100));
        }
    };
    let read = wt_result(READ);
    let text = tool_result_text(&read);
    assert!(!result_is_error(&read), "session_read failed in the copy: {text}");
    assert!(text.starts_with("<coroh-session"), "no session block from the copy: {text}");
    let changes = wt_result(CHANGES);
    let text = tool_result_text(&changes);
    assert!(!result_is_error(&changes), "code_changes failed in the copy: {text}");
    assert!(text.starts_with(BLOCK_OPEN) && text.contains("README.md"), "no changes block from the copy: {text}");
    let bash = wt_result(BASH);
    let text = tool_result_text(&bash);
    eprintln!("Bash in the copy: {text:?}");
    assert!(!result_is_error(&bash), "Bash failed in the copy: {text}");
    let canon = std::fs::canonicalize(&copy).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    assert!(lines.contains(&canon.to_str().unwrap()), "Bash did not run in the copy: {text}");
    assert!(lines.contains(&wt_branch.as_str()), "Bash's branch: {text}");
    assert!(lines.contains(&guest_head.as_str()), "Bash's HEAD: {text}");
    gt.wait_text(&answered_wt, T);
    assert_eq!(g.get("/v1/state").json()["state"], "joined");

    // 7. The host stops; the guest's room ends; the ref stays. The session
    // stays in coroh's worktree (C9b), and the pane says so and how to go
    // back.
    type_line(&mut ht, "/coroh stop");
    ht.wait_text("stopped sharing", T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(&mut ht, h.pid);
    assert_eq!(repos.git(&repos.guest, &["rev-parse", &host_ref]), host_head, "{host_ref} after the room ended");
    gt.wait_until("the pane's line after the room ended", T, |s| squeezed(s).contains(&squeeze(STAYS)));
    // The stays line is in the attention block; the way back is in the
    // Room view's Worktree section.
    click_text(&mut gt, "[ Room ]");
    let s = gt.wait_until("the leave line in the pane", T, |s| squeezed(s).contains(&squeeze("/coroh worktree leave goes back to")));
    snap("3c-guest-room-ended-in-copy", &s);
    assert!(squeezed(&s).contains(&squeeze(STAYS)), "no stays line in the pane:\n{}", s.text());
    assert!(copy.join(".git").is_file(), "the copy went at the room's end");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    // A new thread after the end: no coroh code tool.
    to_composer(&mut gt);
    type_line(&mut gt, "/clear");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let fresh_from = guest_mock.mark();
    type_line(&mut gt, &format!("in a new thread {fresh}"));
    let fresh_req = guest_mock
        .wait_for(T, |r| r.index >= fresh_from && r.has_tools() && r.last_user_text().contains(&fresh))
        .unwrap_or_else(|| gt.fail("the guest's prompt after /clear never reached its mock"));
    assert_eq!(coroh_code_tools(&fresh_req), Vec::<String>::new(), "coroh code tools in a new thread after the end");
    // Still in the copy, after the room ended and a new thread began.
    let bash = guest_mock
        .wait_for(T, |r| r.index >= fresh_from && r.has_tool_result() && last_tool_use(r).as_deref() == Some(BASH))
        .unwrap_or_else(|| gt.fail("no Bash result in the new thread"));
    let text = tool_result_text(&bash);
    eprintln!("Bash after the room ended: {text:?}");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    assert!(lines.contains(&canon.to_str().unwrap()), "the session left the copy when the room ended: {text}");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 8. Leaks, over every request of both mocks.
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
        if let Some(hit) = marker_hit(all, &spaced(&code)) {
            leaks.push(format!("{who}: pairing code {code}, spaced: {hit}"));
        }
    }
    for folder in [host_folder.clone(), host_home.workdir().to_string_lossy().into_owned()] {
        if let Some(hit) = marker_hit(&gall, &folder) {
            leaks.push(format!("guest: the host's folder: {hit}"));
        }
    }
    if let Some(hit) = marker_hit(&hall, &ask) {
        leaks.push(format!("host: the guest's question: {hit}"));
    }
    for r in &gall {
        for m in [&commit_marker, &wip_marker] {
            if let Some(hit) = outside_blocks(r, m) {
                leaks.push(format!("guest: the host's code ({m}) outside a code block: {hit}"));
            }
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

    // The guest leaves: its daemon goes.
    type_line(&mut gt, "/coroh stop");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g.pid);
    drop(ht);

    // 9. Quit inside the clean copy (C9b): no dialog; the one-shot release
    // removes the folder, its record and its branch.
    let record = copy.with_extension("json");
    assert!(record.is_file(), "the copy's record: {}", record.display());
    quit(&mut gt);
    assert!(!copy.exists(), "quitting left the clean copy: {}", copy.display());
    assert!(!record.exists(), "quitting left the copy's record");
    assert!(!has_branch(&repos, &repos.guest, &wt_branch), "quitting left the branch {wt_branch}");
    assert_eq!(repos.git(&repos.guest, &["rev-parse", "HEAD"]), guest_head, "the guest's HEAD moved");
}

// ------------------------------------------------------------------ repositories

/// C9a, the common desktop case: a guest whose session runs in a linked
/// worktree of its clone (outside the main checkout) joins; its daemon opens
/// the repository `$.session.repo()` names (`repo: ok`), and `/coroh
/// worktree` makes coroh's worktree from the linked worktree's own HEAD,
/// not the main checkout's. The move needs only the join.
#[test]
fn a_guest_in_a_linked_worktree_moves_from_that_worktrees_head() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let tag = format!("{:08X}", rand::random::<u32>());
    let repos = Repos::new(&host_home, &guest_home, &format!("MARKER-HCOMMIT-{tag}"), &format!("MARKER-WIP-{tag}"));

    // The guest's linked worktree, beside (not inside) its main checkout,
    // on a branch with a commit of its own; trusted like the main folder.
    let linked = guest_home.root().join("linked");
    repos.git(&repos.guest, &["worktree", "add", "-q", "-b", "feature", linked.to_str().unwrap()]);
    std::fs::write(linked.join("FEATURE.md"), "feature work\n").unwrap();
    repos.git(&linked, &["add", "FEATURE.md"]);
    repos.git(&linked, &["commit", "-q", "-m", "feature"]);
    let linked_head = repos.git(&linked, &["rev-parse", "HEAD"]);
    let main_head = repos.git(&repos.guest, &["rev-parse", "HEAD"]);
    assert_ne!(linked_head, main_head);
    let linked = std::fs::canonicalize(&linked).unwrap();
    let main_root = std::fs::canonicalize(&repos.guest).unwrap();
    trust_folder(&guest_home, &linked);

    let mut ht = launch(&bin, &host_home, &host, "e2e-code-host-lw", &[]);
    let mut gt = launch_in(&bin, &guest_home, &guest, "e2e-code-guest-lw", &[], Some(&linked));
    let (h, ticket) = trust_and_share(&mut ht, &host);

    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(&mut gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(&mut gt, "pending", |v| v["state"] == "pending");
    // The join named `$.session.repo().root`; the daemon opened it.
    assert_eq!(st["code"]["repo"], "ok", "a linked worktree's repository as the guest daemon opened it: {st}");
    let code = st["join"]["code"].as_str().unwrap().to_owned();
    ht.wait_text(&format!("{} wants to join", guest.name), T);
    enter_code(&mut ht, &code);
    g.wait_state(&mut gt, "joined", |v| v["state"] == "joined");
    let room8 = h.get("/v1/state").json()["host"]["id"].as_str().unwrap()[..8].to_owned();
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    to_composer(&mut gt);
    type_line(&mut gt, "/coroh worktree");
    gt.wait_until("the worktree answer", T, |s| squeezed(s).contains(&squeeze(MOVED)));
    let answer = wait_answer(&mut gt, &guest_home, MOVED);
    eprintln!("/coroh worktree from a linked worktree: {answer}");
    // What `$.session.repo()` reported at the join: the answer names it as
    // the repository the linked worktree belongs to.
    let linked_sentence = format!("This session's folder was the linked worktree {} of the repository at {}", linked.display(), main_root.display());
    assert!(answer.contains(&linked_sentence), "expected {linked_sentence:?} in {answer:?}");
    let copy = workspace_copy(&guest_home, &format!("coroh-{room8}"));
    let wt_branch = format!("coroh/{room8}");
    assert_eq!(repos.git(&copy, &["rev-parse", "HEAD"]), linked_head, "the copy starts at the linked worktree's HEAD");
    assert_eq!(repos.git(&copy, &["branch", "--show-current"]), wt_branch);
    assert!(copy.join("FEATURE.md").is_file(), "the linked worktree's commit is checked out in the copy");
    assert_eq!(repos.git(&linked, &["rev-parse", "HEAD"]), linked_head, "the linked worktree moved");
    assert_eq!(repos.git(&repos.guest, &["rev-parse", "HEAD"]), main_head, "the main checkout moved");
    assert_eq!(g.get("/v1/state").json()["state"], "joined");
    snap("lw-guest-moved", &gt.screen());

    type_line(&mut ht, "/coroh stop");
    ht.wait_text("stopped sharing", T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(&mut ht, h.pid);
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh stop");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g.pid);
    drop(ht);
    drop(gt);
}

/// C9b with the real engine: work in coroh's worktree is never deleted but by
/// the person's two-step discard. The model's ExitWorktree `remove` with
/// `discard_changes` leaves a commit in place; `/coroh worktree` enters the
/// same copy again; one discard only asks; quitting asks the person (the
/// engine's dialog) and Keep keeps it; the next start names it; `--resume ID
/// --worktree NAME` reopens it; after a hard kill `--resume ID` is back in it
/// and the hooks answer; two discards remove folder and branch.
#[test]
fn work_in_the_guests_worktree_goes_only_by_the_persons_two_step_discard() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    let tag = format!("{:08X}", rand::random::<u32>());
    let exit_ask = format!("ASK-EXIT-{tag}");
    let exited = format!("EXITED-{tag}");
    let where_ask = format!("ASK-WHERE-{tag}");
    let host = Person::new("hana");
    let guest = Person::new("gus");
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = {
        let (exit_ask, exited, where_ask) = (exit_ask.clone(), exited.clone(), where_ask.clone());
        MockApi::start(move |r| {
            if !r.has_tools() {
                return Reply::Text(MOCK_REPLY.into());
            }
            if r.has_tool_result() {
                return match last_tool_use(r).as_deref() {
                    Some(EXIT_WT) => Reply::Text(format!("{MOCK_REPLY} {exited}")),
                    _ => Reply::Text(MOCK_REPLY.into()),
                };
            }
            let last = r.last_user_text();
            if last.contains(&exit_ask) {
                Reply::ToolUse { name: EXIT_WT.into(), input: json!({ "action": "remove", "discard_changes": true }) }
            } else if last.contains(&where_ask) {
                Reply::ToolUse { name: BASH.into(), input: json!({ "command": WHERE, "description": "Show where this session works" }) }
            } else {
                Reply::Text(MOCK_REPLY.into())
            }
        })
    };
    let host_home = ClaudeHome::new(host_mock.url());
    let guest_home = ClaudeHome::new(guest_mock.url());
    let repos = Repos::new(&host_home, &guest_home, &format!("MARKER-HCOMMIT-{tag}"), &format!("MARKER-WIP-{tag}"));
    let guest_head = repos.git(&repos.guest, &["rev-parse", "HEAD"]);
    let guest_root = std::fs::canonicalize(&repos.guest).unwrap();
    let allowed = [BASH, EXIT_WT].join(",");
    let perms = ["--permission-mode", "dontAsk", "--allowedTools", allowed.as_str()];

    let mut ht = launch(&bin, &host_home, &host, "e2e-wt-host", &[]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-wt-guest", &perms);
    let (h, ticket) = trust_and_share(&mut ht, &host);
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(&mut gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(&mut gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(&mut gt, "pending", |v| v["state"] == "pending");
    let code = st["join"]["code"].as_str().unwrap().to_owned();
    ht.wait_text(&format!("{} wants to join", guest.name), T);
    enter_code(&mut ht, &code);
    g.wait_state(&mut gt, "joined", |v| v["state"] == "joined");
    let room8 = h.get("/v1/state").json()["host"]["id"].as_str().unwrap()[..8].to_owned();
    let name = format!("coroh-{room8}");
    let wt_branch = format!("coroh/{room8}");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 1. Move, then commit in the copy (as the person or their Claude would).
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh worktree");
    gt.wait_until("the worktree answer", T, |s| squeezed(s).contains(&squeeze(MOVED)));
    let copy = workspace_copy(&guest_home, &name);
    let record = copy.with_extension("json");
    let canon = std::fs::canonicalize(&copy).unwrap();
    std::fs::write(copy.join("NOTES.md"), format!("work {tag}\n")).unwrap();
    repos.git(&copy, &["add", "NOTES.md"]);
    repos.git(&copy, &["commit", "-q", "-m", "guest work"]);
    let work = repos.git(&copy, &["rev-parse", "HEAD"]);
    assert_ne!(work, guest_head);
    // The session holds the copy: the hold names a live process, the
    // engine's CLAUDE_PID.
    let hold = copy.with_extension("hold");
    let holder = held_by(&hold).unwrap_or_else(|| gt.fail("the moved session does not hold its copy"));
    assert!(process_alive(holder), "the hold names a process that is gone: {holder}");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 2. The model's ExitWorktree remove with discard_changes: the session
    // goes back, the copy and its commit stay (no --discard but the person's).
    let from = guest_mock.mark();
    type_line(&mut gt, &format!("leave the worktree {exit_ask}"));
    let r = guest_mock
        .wait_for(T, |r| r.index >= from && r.has_tool_result() && last_tool_use(r).as_deref() == Some(EXIT_WT))
        .unwrap_or_else(|| {
            dump_requests("guest-wt", &guest_mock.requests());
            gt.fail("no ExitWorktree result")
        });
    let text = tool_result_text(&r);
    eprintln!("ExitWorktree remove: {text:?}");
    gt.wait_text(&exited, T);
    assert!(copy.join(".git").is_file(), "the model's remove deleted the copy: {text}");
    assert_eq!(repos.git(&copy, &["rev-parse", "HEAD"]), work, "the commit in the copy");
    assert!(has_branch(&repos, &repos.guest, &wt_branch), "the model's remove deleted the branch");
    assert!(record.is_file(), "the model's remove deleted the record");
    // Out of the copy: the session let go of it.
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    assert_eq!(held_by(&hold), None, "the session still holds the copy it left");

    // 3. `/coroh worktree` again: the same copy, with the commit.
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh worktree");
    gt.wait_until("the answer for the kept copy", T, |s| squeezed(s).contains(&squeeze("It is the worktree coroh kept for this room")));
    assert_eq!(repos.git(&copy, &["rev-parse", "HEAD"]), work);
    assert_eq!(held_by(&hold), Some(holder), "the same session holds the copy again");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 4. One discard only asks, naming what would be lost.
    type_line(&mut gt, "/coroh worktree discard");
    let asked = wait_new_answer(&mut gt, &guest_home, ASKED, 0);
    snap("wt-discard-asked", &gt.screen());
    eprintln!("discard, first step: {asked}");
    assert!(asked.contains("1 commit beyond where it started"), "{asked}");
    assert!(copy.join(".git").is_file(), "one discard removed the copy");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 5. Quit inside the copy with a commit: the engine asks; Keep (the
    // default) keeps folder, record and branch.
    to_composer(&mut gt);
    gt.send(b"\x03");
    gt.pump(Duration::from_millis(300));
    gt.send(b"\x03");
    let s = gt.wait_until("the exit dialog", T, |s| s.contains("Keep worktree"));
    snap("wt-exit-dialog", &s);
    gt.send(b"\r");
    gt.wait_exit(T);
    drop(gt);
    assert!(copy.join(".git").is_file(), "Keep removed the copy");
    assert!(record.is_file(), "Keep removed the record");
    assert!(has_branch(&repos, &repos.guest, &wt_branch), "Keep removed the branch");
    assert_eq!(repos.git(&copy, &["rev-parse", "HEAD"]), work);
    type_line(&mut ht, "/coroh stop");
    ht.wait_text("stopped sharing", T);
    wait_gone(&mut ht, h.pid);
    drop(ht);

    // 6. The next start names the kept copy, its branch and its commit.
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-wt-guest-2", &perms);
    let s = gt.wait_until("the start's notice", T, |s| squeezed(s).contains(&squeeze("coroh kept a worktree with your work at")));
    snap("wt-start-notice", &s);
    let flat = squeezed(&s);
    assert!(flat.contains(&squeeze(&format!("--worktree {name}"))), "the notice names how to open it:\n{}", s.text());
    quit(&mut gt);
    assert!(copy.join(".git").is_file(), "a plain start and quit touched the copy");

    // 7. `--resume ID --worktree NAME`: the same copy, through `add --existing`.
    let session_id = session_holding(&guest_home, &exit_ask);
    let mut resume = perms.to_vec();
    resume.extend(["--resume", session_id.as_str(), "--worktree", name.as_str()]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-wt-guest-3", &resume);
    let from = guest_mock.mark();
    to_composer(&mut gt);
    type_line(&mut gt, &format!("where are we {where_ask}"));
    let r = guest_mock
        .wait_for(T, |r| r.index >= from && r.has_tool_result() && last_tool_use(r).as_deref() == Some(BASH))
        .unwrap_or_else(|| gt.fail("no Bash result after the resume"));
    let text = tool_result_text(&r);
    eprintln!("Bash after --resume --worktree: {text:?}");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    assert!(lines.contains(&canon.to_str().unwrap()), "the resume did not reopen coroh's copy: {text}");
    assert!(lines.contains(&work.as_str()), "the copy's HEAD after the resume: {text}");
    // The engine made no worktree of its own under that name.
    assert!(!guest_root.join(".claude/worktrees").join(&name).exists(), "the engine made its own worktree");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 7b. Killed hard there (no hook runs), then `--resume ID` alone: the
    // session is back in the copy with no worktree session of the engine's.
    // The hooks still answer; the second discard says why it can't remove it
    // from here, and removes nothing; quitting asks nothing and keeps it.
    let pid = gt.pid().expect("claude's pid");
    let killed = Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap();
    assert!(killed.success());
    gt.wait_exit(T);
    drop(gt);
    assert!(copy.join(".git").is_file(), "a hard kill removed the copy");
    let mut plain = perms.to_vec();
    plain.extend(["--resume", session_id.as_str()]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-wt-guest-4", &plain);
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    to_composer(&mut gt);
    let seen = command_answers(&guest_home, ASKED).len();
    type_line(&mut gt, "/coroh worktree discard");
    let asked = wait_new_answer(&mut gt, &guest_home, ASKED, seen);
    assert!(asked.contains("1 commit beyond where it started"), "the hooks after a hard kill and a resume: {asked}");
    std::thread::sleep(Duration::from_millis(1500));
    let seen = command_answers(&guest_home, "worktree").len();
    type_line(&mut gt, "/coroh worktree discard");
    let refused = wait_new_answer(&mut gt, &guest_home, "worktree", seen);
    eprintln!("discard after a hard kill and --resume: {refused}");
    assert!(refused.contains("did not enter coroh's worktree itself"), "{refused}");
    assert!(copy.join(".git").is_file() && record.is_file(), "the refused discard removed the copy");
    assert!(has_branch(&repos, &repos.guest, &wt_branch));
    quit(&mut gt);
    assert!(copy.join(".git").is_file(), "quitting the resumed session removed the copy");

    // Back in with `--resume ID --worktree NAME`, for the person's discard.
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-wt-guest-5", &resume);
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

    // 8. Two discards, more than a second apart: folder, record and branch go.
    to_composer(&mut gt);
    let seen = command_answers(&guest_home, ASKED).len();
    type_line(&mut gt, "/coroh worktree discard");
    let asked = wait_new_answer(&mut gt, &guest_home, ASKED, seen);
    eprintln!("discard after the resume, first step: {asked}");
    assert!(asked.contains("1 commit beyond where it started"), "{asked}");
    assert!(copy.join(".git").is_file(), "one discard removed the copy");
    std::thread::sleep(Duration::from_millis(1500));
    let seen = command_answers(&guest_home, "worktree").len();
    type_line(&mut gt, "/coroh worktree discard");
    let done = wait_new_answer(&mut gt, &guest_home, "worktree", seen);
    snap("wt-discarded", &gt.screen());
    eprintln!("discard, second step: {done}");
    assert!(done.contains("coroh removed the worktree at"), "the second discard: {done}");
    assert!(!copy.exists(), "two discards left the copy");
    assert!(!record.exists(), "two discards left the record");
    assert!(!has_branch(&repos, &repos.guest, &wt_branch), "two discards left the branch");
    assert_eq!(repos.git(&repos.guest, &["rev-parse", "HEAD"]), guest_head, "the guest's HEAD moved");
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));
    quit(&mut gt);
}

/// Ctrl-C twice: the session exits with no dialog.
#[track_caller]
fn quit(t: &mut Term) {
    to_composer(t);
    t.send(b"\x03");
    t.pump(Duration::from_millis(300));
    t.send(b"\x03");
    t.wait_exit(Duration::from_secs(20));
}

/// The process id a copy's hold file (`<copy>.hold`) names.
fn held_by(hold: &Path) -> Option<i32> {
    std::fs::read_to_string(hold).ok()?.strip_prefix("pid ")?.trim_end().parse().ok()
}

/// Whether `pid` exists.
fn process_alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The id of the session whose transcript holds `marker` (its file's name).
#[track_caller]
fn session_holding(home: &ClaudeHome, marker: &str) -> String {
    let mut ids = Vec::new();
    for dir in std::fs::read_dir(home.config_dir().join("projects")).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|x| x == "jsonl") && std::fs::read_to_string(&p).unwrap_or_default().contains(marker) {
                ids.push(p.file_stem().unwrap().to_string_lossy().into_owned());
            }
        }
    }
    assert_eq!(ids.len(), 1, "one transcript holding {marker}: {ids:?}");
    ids.remove(0)
}

/// Whether `refs/heads/<branch>` exists in the repository at `dir`.
fn has_branch(repos: &Repos, dir: &Path, branch: &str) -> bool {
    !repos.git(dir, &["for-each-ref", &format!("refs/heads/{branch}"), "--format=%(refname)"]).is_empty()
}

fn git_present() -> bool {
    Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// The upstream (bare), the host's clone (in the host's Claude workdir) and
/// the guest's (in the guest's).
struct Repos {
    tmp: TempDir,
    host: PathBuf,
    guest: PathBuf,
}

impl Repos {
    fn new(host_home: &ClaudeHome, guest_home: &ClaudeHome, commit_marker: &str, wip_marker: &str) -> Self {
        let tmp = tempfile::Builder::new().prefix("coroh-e2e-git-").tempdir().unwrap();
        let r = Repos { host: host_home.workdir(), guest: guest_home.workdir(), tmp };
        let upstream = r.tmp.path().join("upstream.git");
        let seed = r.tmp.path().join("seed");
        std::fs::create_dir(&seed).unwrap();
        r.git(r.tmp.path(), &["init", "-q", "--bare", "-b", "main", upstream.to_str().unwrap()]);
        r.git(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("README.md"), "# demo\n\nA small project.\n").unwrap();
        std::fs::create_dir(seed.join("src")).unwrap();
        std::fs::write(seed.join("src/lib.rs"), "pub fn one() -> u32 {\n    1\n}\n").unwrap();
        r.git(&seed, &["add", "-A"]);
        r.git(&seed, &["commit", "-q", "-m", "initial"]);
        r.git(&seed, &["push", "-q", upstream.to_str().unwrap(), "main"]);
        for dir in [&r.host, &r.guest] {
            r.git(dir, &["clone", "-q", upstream.to_str().unwrap(), "."]);
        }
        // The host's work: a commit the upstream lacks, and a change not
        // committed.
        std::fs::write(r.host.join("src/lib.rs"), "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    2\n}\n").unwrap();
        r.git(&r.host, &["commit", "-q", "-am", &format!("add two {commit_marker}")]);
        std::fs::write(r.host.join("README.md"), format!("# demo\n\nA small project.\n\n{wip_marker}\n")).unwrap();
        r
    }

    fn home(&self) -> PathBuf {
        let h = self.tmp.path().join("home");
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    /// `git ARGS` in `dir`, its trimmed stdout; a failure fails the test.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }
}

// ------------------------------------------------------------------ requests

/// The coroh code tools a messages request lists, in order.
fn coroh_code_tools(r: &Request) -> Vec<String> {
    r.body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["name"].as_str())
        .filter(|n| n.starts_with("mcp__coroh__code_"))
        .map(str::to_owned)
        .collect()
}

/// What the guest's Bash call prints in the copy.
const WHERE: &str = "pwd -P && git branch --show-current && git rev-parse HEAD";

/// Whether a user's text block of the conversation holds `marker`.
fn asked(r: &Request, marker: &str) -> bool {
    r.body["messages"].as_array().into_iter().flatten().filter(|m| m["role"] == "user").any(|m| match &m["content"] {
        Value::String(s) => s.contains(marker),
        Value::Array(bs) => bs.iter().any(|b| b["type"] == "text" && b["text"].as_str().is_some_and(|t| t.contains(marker))),
        _ => false,
    })
}

/// Every tool the conversation called, in order. (Claude Code merges
/// turns and puts tool results ahead of text, so where a prompt sits among
/// them is lost: a caller counts calls instead.)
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

/// The name of the last tool the conversation called.
fn last_tool_use(r: &Request) -> Option<String> {
    r.body["messages"]
        .as_array()?
        .iter()
        .rev()
        .filter(|m| m["role"] == "assistant")
        .filter_map(|m| m["content"].as_array())
        .find_map(|c| c.iter().rev().find(|b| b["type"] == "tool_use"))
        .and_then(|b| b["name"].as_str())
        .map(str::to_owned)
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

/// Until a request carries a tool result; a permission dialog fails the test.
#[track_caller]
fn no_permission_prompt(t: &mut Term, mock: &MockApi, from: usize) {
    let end = Instant::now() + T;
    while Instant::now() < end {
        if mock.requests_since(from).iter().any(|r| r.has_tool_result()) {
            return;
        }
        let s = t.screen();
        if s.contains("Do you want to proceed?") || s.contains("Auto mode can't check actions") {
            snap("4a-permission", &s);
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

/// Where `marker` is in a request other than inside a `<coroh-code
/// host="…">` block of a tool result's text (the only place the guest's
/// Claude may read the host's code), if anywhere.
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

/// The first request whose raw body contains `marker` (plain substring; a
/// folder is matched as JSON escapes it too).
fn marker_hit(all: &[Request], marker: &str) -> Option<String> {
    let escaped = marker.replace('/', "\\/");
    all.iter().find_map(|r| {
        let at = r.raw.find(marker).or_else(|| r.raw.find(&escaped))?;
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

// ------------------------------------------------------------------ the guest's worktree

/// The newest `/coroh` command answer in the session transcripts of `home`
/// that holds `needle` (the engine records it as local command output).
fn command_answer(home: &ClaudeHome, needle: &str) -> Option<String> {
    fn walk(v: &Value, needle: &str, out: &mut Option<String>) {
        match v {
            Value::String(s) if s.contains(needle) => *out = Some(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| walk(v, needle, out)),
            Value::Object(o) => o.values().for_each(|v| walk(v, needle, out)),
            _ => {}
        }
    }
    let mut found = None;
    let projects = home.config_dir().join("projects");
    for dir in std::fs::read_dir(projects).ok()?.flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            if f.path().extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            for line in std::fs::read_to_string(f.path()).unwrap_or_default().lines() {
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    walk(&v, needle, &mut found);
                }
            }
        }
    }
    found.map(|s| {
        let s = s.replace("<local-command-stdout>", "").replace("</local-command-stdout>", "");
        let s = s.strip_prefix("coroh: ").unwrap_or(&s).to_owned();
        s.replace("&#39;", "'").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
    })
}

/// The first words of the discard's first step.
const ASKED: &str = "/coroh worktree discard removes coroh's worktree";

/// The `/coroh` command answers in the transcripts of `home` that hold
/// `needle`, oldest first (a resumed session writes on in the same file).
fn command_answers(home: &ClaudeHome, needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(dirs) = std::fs::read_dir(home.config_dir().join("projects")) else { return found };
    for dir in dirs.flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            if f.path().extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            for line in std::fs::read_to_string(f.path()).unwrap_or_default().lines() {
                // Local command output only (the typed command is recorded
                // too); one per transcript line.
                if !line.contains("local-command-stdout") || !line.contains(&needle.replace('\'', "&#39;")) && !line.contains(needle) {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    let mut one = None;
                    walk_strings(&v, &mut |s| {
                        let s = s.replace("&#39;", "'");
                        if s.contains("<local-command-stdout>") && s.contains(needle) {
                            one = Some(s.replace("<local-command-stdout>", "").replace("</local-command-stdout>", ""));
                        }
                    });
                    found.extend(one);
                }
            }
        }
    }
    found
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

/// [`command_answer`], waited for (the transcript is written after the screen).
#[track_caller]
fn wait_answer(t: &mut Term, home: &ClaudeHome, needle: &str) -> String {
    let end = Instant::now() + T;
    loop {
        if let Some(a) = command_answer(home, needle) {
            return a;
        }
        if Instant::now() >= end {
            let mut files = Vec::new();
            for d in std::fs::read_dir(home.config_dir().join("projects")).into_iter().flatten().flatten() {
                files.extend(std::fs::read_dir(d.path()).into_iter().flatten().flatten().map(|f| f.path()));
            }
            t.fail(&format!("no command answer holding {needle:?} in the transcripts {files:?}"));
        }
        t.pump(Duration::from_millis(200));
    }
}

/// The worktree `coroh workspace add` made for the guest, under the mod's
/// data folder (`<config>/plugins/data/<plugin>/wt/<name>`).
#[track_caller]
fn workspace_copy(home: &ClaudeHome, name: &str) -> PathBuf {
    let data = home.config_dir().join("plugins/data");
    let found: Vec<PathBuf> = std::fs::read_dir(&data)
        .unwrap_or_else(|e| panic!("{}: {e}", data.display()))
        .flatten()
        .map(|d| d.path().join("wt").join(name))
        .filter(|p| p.is_dir())
        .collect();
    assert_eq!(found.len(), 1, "one copy named {name} under {}: {found:?}", data.display());
    found.into_iter().next().unwrap()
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

    /// The one daemon's info file (its name is the session's).
    #[track_caller]
    fn info_file(&self) -> PathBuf {
        let files: Vec<PathBuf> = std::fs::read_dir(self.rt.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        assert_eq!(files.len(), 1, "one info file in {}: {files:?}", self.rt.path().display());
        files.into_iter().next().unwrap()
    }

    /// The one daemon the mod started, from its info file.
    #[track_caller]
    fn daemon(&self) -> Daemon {
        let v: Value = serde_json::from_slice(&std::fs::read(self.info_file()).unwrap()).unwrap();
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
    launch_in(bin, home, who, label, args, None)
}

/// Mark `folder` trusted in the home's Claude config, as the workdir is.
fn trust_folder(home: &ClaudeHome, folder: &Path) {
    let file = home.config_dir().join(".claude.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    v["projects"][folder.to_string_lossy().as_ref()] = json!({ "hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true });
    std::fs::write(&file, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
}

/// [`launch`], in `cwd` instead of the home's workdir when given.
fn launch_in(bin: &Path, home: &ClaudeHome, who: &Person, label: &str, args: &[&str], cwd: Option<&Path>) -> Term {
    let plugin = std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugin/coroh")).expect("plugin/coroh");
    let mut cmd = CommandBuilder::new(bin);
    cmd.arg("--plugin-dir");
    cmd.arg(plugin);
    cmd.args(args);
    home.apply(&mut cmd);
    if let Some(dir) = cwd {
        cmd.cwd(dir);
    }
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

/// The code as the guest's pane draws it to be read aloud.
fn spaced(code: &str) -> String {
    code.chars().map(String::from).collect::<Vec<_>>().join("  ")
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
    let _ = std::fs::write(artifacts_dir().join(format!("e2e-code-screen-{step}.txt")), norm::private_text(&s.text()));
}

fn dump_requests(who: &str, all: &[Request]) {
    let doc: Vec<Value> = all
        .iter()
        .map(|r| json!({ "index": r.index, "method": r.method, "path": r.path, "raw": norm::private_text(&r.raw) }))
        .collect();
    let _ = std::fs::write(
        artifacts_dir().join(format!("e2e-code-requests-{who}.json")),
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
