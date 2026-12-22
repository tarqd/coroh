//! Code sharing in the real Claude Code, end to end (Phase 3, checkpoint C8):
//! two Claude Codes, each in its own PTY against its own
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
//!    it calls (auto mode's server-side check cannot reach the mock).
//!    Neither person pressed or typed anything for it: the host's switches
//!    are as the share left them and full clones stayed off.
//! 5. `refs/coroh/<room>/host` in the guest's clone is the host's HEAD;
//!    the guest's HEAD, branches and files did not change.
//! 6. The host types `/coroh stop`: the guest's daemon ends and the ref
//!    stays; after `/clear`, a guest prompt lists no coroh code tool (nor
//!    did the one before the join).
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
const CHANGES: &str = "mcp__coroh__code_changes";
const DIFF: &str = "mcp__coroh__code_diff";
const FETCH: &str = "mcp__coroh__code_fetch";
const TOOLS: [&str; 3] = [CHANGES, DIFF, FETCH];
/// The row the mod appends once per room for the guest's Claude (hooks/guestcode.ts).
const CODE_ROW_HEAD: &str = "[coroh] The host's code. If this session's folder is a checkout";
const HOST_CLOSED: &str = "hana ended the session.";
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

    let host = Person::new("hana");
    let guest = Person::new("gus");
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = {
        let (ask, answered) = (ask.clone(), answered.clone());
        MockApi::start(move |r| {
            if !r.has_tools() {
                return Reply::Text(MOCK_REPLY.into());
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
    // dialog. (Auto mode's server-side check cannot reach the mock.)
    let allowed = TOOLS.join(",");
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
    // The Repositories section is in the Room view; the timeline's first line says what the
    // guest's Claude can read.
    gt.wait_text("Your Claude can read this session and hana's code,", T);
    click_text(&mut gt, "[ Room ]");
    gt.wait_text("You have it. Your Claude can fetch from it", T);
    let s = gt.wait_text("Uncommitted changes are shared.", T);
    snap("2-guest-repositories", &s);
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
    let s = gt.wait_text(&answered, T);
    snap("3-guest-answered", &s);
    // Under the tools' rows, the mod's own lines: from the daemon's facts,
    // nothing of the frames, and in no request.
    let line = format!("⎿ hana's main @ {} · 1 new commit", &host_head[..7]);
    assert!(s.contains(&line), "no line under code_fetch's row ({line}):\n{s}");
    eprintln!("lines under the two reads' rows: {}", s.rows.iter().filter(|r| r.contains("⎿ hana's working tree")).count());
    assert!(!s.contains(&commit_marker) && !s.contains(&wip_marker), "a frame is on the guest's screen:\n{s}");
    // All of it with no gesture about code by either person: the switches
    // stand as the share left them, and in every `code` event of the room
    // both levels are on and full clones stayed off.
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

    // 6. The host stops; the guest's room ends; the ref stays.
    dialog::end_session(&mut ht, T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(&mut ht, h.pid);
    assert_eq!(repos.git(&repos.guest, &["rev-parse", &host_ref]), host_head, "{host_ref} after the room ended");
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
    gt.settle(Duration::from_secs(1), Duration::from_secs(4));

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
        if let Some(hit) = marker_hit(all, &spaced(&code)) {
            leaks.push(format!("{who}: pairing code {code}, spaced: {hit}"));
        }
    }
    for folder in [host_folder.clone(), host_home.workdir().to_string_lossy().into_owned()] {
        if let Some(hit) = marker_hit(&gall, &folder) {
            leaks.push(format!("guest: the host's folder: {hit}"));
        }
    }
    for (who, all, row) in [("guest", &gall, "'s working tree"), ("guest", &gall, "You joined hana"), ("host", &hall, "gus joined")] {
        if let Some(hit) = marker_hit(all, row) {
            leaks.push(format!("{who}: a transcript row of the mod's ({row}): {hit}"));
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
}

/// The guest's size warning (DESIGN.md "Limits"), at a default lowered to one
/// object: its Claude's code_fetch stops there and says how big the pack was
/// and how to go on; nothing the model can do lifts it (the `/coroh` command
/// through the Skill tool, the route with the daemon's token and no key);
/// the person's `/coroh limit 4g` does, and the same call then works.
#[test]
fn only_the_person_lifts_the_size_warning_that_stopped_a_fetch() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    let tag = format!("{:08X}", rand::random::<u32>());
    let (first, again) = (format!("ASK-ONE-{tag}"), format!("ASK-TWO-{tag}"));
    let (stopped, worked) = (format!("GUEST-STOPPED-{tag}"), format!("GUEST-FETCHED-{tag}"));
    let host = Person::new("hana");
    let guest = Person { low: Some(("COROH_PACK_OBJECTS", "1")), ..Person::new("gus") };
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = {
        let (first, again, stopped, worked) = (first.clone(), again.clone(), stopped.clone(), worked.clone());
        MockApi::start(move |r| {
            let body = r.body.to_string();
            if !r.has_tools() || !body.contains(&first) {
                return Reply::Text(MOCK_REPLY.into());
            }
            // What to call goes by the calls made so far: Claude Code merges
            // the second ask into the turn that holds the first's results.
            let blocks = r.body["messages"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_array()).flatten();
            let fetches = blocks.filter(|b| b["type"] == "tool_use" && b["name"] == FETCH).count();
            let fetch = Reply::ToolUse { name: FETCH.into(), input: json!({}) };
            match (body.contains(&again), fetches) {
                (_, 0) | (true, 1) => fetch,
                (true, _) => Reply::Text(worked.clone()),
                (false, _) if last_tool_use(r).as_deref() == Some(FETCH) => {
                    Reply::ToolUse { name: "Skill".into(), input: json!({ "skill": "coroh", "args": "limit off" }) }
                }
                (false, _) => Reply::Text(stopped.clone()),
            }
        })
    };
    let (host_home, guest_home) = (ClaudeHome::new(host_mock.url()), ClaudeHome::new(guest_mock.url()));
    let repos = Repos::new(&host_home, &guest_home, "one", "two");
    let mut ht = launch(&bin, &host_home, &host, "e2e-limit-host", &[]);
    let allowed = [FETCH, "Skill"].join(",");
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-limit-guest", &["--permission-mode", "dontAsk", "--allowedTools", &allowed]);
    let (h, g) = together(&mut ht, &mut gt, &host, &guest);
    let room = h.get("/v1/state").json()["host"]["id"].as_str().unwrap()[..16].to_owned();
    let refs = || repos.git(&repos.guest, &["for-each-ref", "refs/coroh", "--format=%(refname) %(objectname)"]);
    let result_of = |gt: &mut Term, from: usize, tool: &str| {
        guest_mock.wait_for(T, |r| r.index >= from && r.has_tool_result() && last_tool_use(r).as_deref() == Some(tool)).unwrap_or_else(|| {
            dump_requests("guest", &guest_mock.requests());
            gt.fail(&format!("no request carried the result of {tool}"))
        })
    };

    gt.wait_text("· You joined hana's session", T);
    claude::wait_for_tool(&mut gt, &guest_mock, FETCH, T);

    // 1. The call stops at the warning; its answer has the size and what to do.
    let from = guest_mock.mark();
    type_line(&mut gt, &format!("fetch the host's work {first}"));
    let r = result_of(&mut gt, from, FETCH);
    let text = tool_result_text(&r);
    eprintln!("code_fetch at the warning: {text}");
    assert!(result_is_error(&r), "code_fetch went past the warning: {text}");
    let objects = text.strip_prefix("not fetched: the pack has ").and_then(|t| t.split_once(" and your size warning is at 1 object. Nothing was kept. "));
    let Some((objects, _)) = objects else { panic!("not the warning's sentence: {text}") };
    let count: u32 = objects.strip_suffix(" objects").and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("no size: {text}"));
    assert!(count > 1, "{text}");
    assert!(text.contains("/coroh limit 4g") && text.contains("A tool cannot change it."), "{text}");
    assert_eq!(refs(), "", "a ref for a fetch that stopped");

    // 2. The model's own tries change nothing.
    let r = result_of(&mut gt, from, "Skill");
    let text = tool_result_text(&r);
    eprintln!("/coroh limit off by the model: {text}");
    assert!(!text.contains("size warnings are off"), "{text}");
    gt.wait_text(&stopped, T);
    for to in [json!("off"), json!(1u64 << 32)] {
        for body in [json!({ "transfer": to }), json!({ "transfer": to, "join_key": "00".repeat(32) })] {
            let r = g.post("/v1/limit", body);
            assert_eq!((r.status, r.json()["error"]["code"].clone()), (403, json!("join_key")));
        }
    }
    assert_eq!(g.get("/v1/state").json()["limit"], json!({ "mode": "default" }));

    // 3. The person's command raises it; the same call then works.
    to_composer(&mut gt);
    type_line(&mut gt, "/coroh limit 4g");
    let s = gt.wait_until("the raised warning", T, |s| squeezed(s).contains(&squeeze("transfers up to 4.0 GiB now go ahead")));
    snap("limit-1-raised", &s);
    assert_eq!(g.get("/v1/state").json()["limit"], json!({ "mode": "raised", "bytes": 1u64 << 32 }));
    let from = guest_mock.mark();
    type_line(&mut gt, &format!("fetch it again {again}"));
    let r = result_of(&mut gt, from, FETCH);
    let text = tool_result_text(&r);
    assert!(!result_is_error(&r) && text.starts_with(BLOCK_OPEN), "code_fetch after the person raised the warning: {text}");
    assert!(text.contains("size: ") && text.contains(objects), "no size in the answer: {text}");
    let head = repos.git(&repos.host, &["rev-parse", "HEAD"]);
    assert_eq!(refs(), format!("refs/coroh/{room}/host {head}"));
    gt.wait_text(&worked, T);

    dialog::end_session(&mut ht, T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(&mut ht, h.pid);
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g.pid);
}

/// The guest's pull card: one press of `[ Pull ]`, then the band's `1` for a
/// later commit, each copies the host's commits into
/// `refs/coroh/<room>/host` and changes nothing else of the guest's clone.
#[test]
fn pull_from_the_card_writes_only_the_coroh_ref() {
    let Some(bin) = claude::require() else { return };
    if !git_present() {
        eprintln!("skipping: no `git` on PATH");
        return;
    }
    let (host, guest) = (Person::new("hana"), Person::new("gus"));
    let host_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let guest_mock = MockApi::start(|_| Reply::Text(MOCK_REPLY.into()));
    let (host_home, guest_home) = (ClaudeHome::new(host_mock.url()), ClaudeHome::new(guest_mock.url()));
    let repos = Repos::new(&host_home, &guest_home, "one", "two");
    std::fs::write(repos.guest.join("mine.txt"), "staged\n").unwrap();
    repos.git(&repos.guest, &["add", "mine.txt"]);
    std::fs::write(repos.guest.join("README.md"), "edited\n").unwrap();
    let mut ht = launch(&bin, &host_home, &host, "e2e-pull-host", &[]);
    let mut gt = launch(&bin, &guest_home, &guest, "e2e-pull-guest", &[]);
    let (h, g) = together(&mut ht, &mut gt, &host, &guest);
    let kept = || {
        [
            &["rev-parse", "HEAD"][..],
            &["symbolic-ref", "HEAD"],
            &["ls-files", "--stage"],
            &["status", "--porcelain=v2", "--branch", "--ignored"],
            &["diff"],
            &["config", "--local", "--list"],
        ]
        .map(|args| repos.git(&repos.guest, args))
    };
    let refs = || -> Vec<String> {
        repos.git(&repos.guest, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(str::to_owned).collect()
    };
    let (before, refs_before) = (kept(), refs());
    let room = h.get("/v1/state").json()["host"]["id"].as_str().unwrap()[..16].to_owned();
    let pulled_only = |when: &str| {
        let head = repos.git(&repos.host, &["rev-parse", "HEAD"]);
        assert_eq!(kept(), before, "the guest's checkout {when}");
        let new: Vec<String> = refs().into_iter().filter(|r| !refs_before.contains(r)).collect();
        assert_eq!(new, [format!("refs/coroh/{room}/host {head}")], "the new refs {when}");
        assert_eq!(refs().len(), refs_before.len() + 1, "a ref went {when}");
    };

    // The guest lacks the commit the host had before the share.
    let s = gt.wait_text("Pull copies them into a coroh ref.", T);
    snap("pull-1-card", &s);
    assert!(s.contains("hana has new commits · main @ "), "the card:\n{s}");
    let s = press(&mut gt, "[ Pull ]", "Pulled 1 commit from");
    snap("pull-2-pulled", &s);
    pulled_only("after the card's Pull");

    // The host commits again; this time the band's `1`, from the composer.
    repos.git(&repos.host, &["commit", "-q", "--allow-empty", "-m", "three"]);
    let head = repos.git(&repos.host, &["rev-parse", "HEAD"]);
    let s = gt.wait_until("the band's row", T, |s| s.rows.iter().any(|r| r.contains("coroh · ") && r.contains("has new commits")));
    snap("pull-3-band", &s);
    to_composer(&mut gt);
    gt.type_text("1");
    g.wait_state(&mut gt, "the second pull", |v| v["code"]["fetched"]["head"] == head.as_str());
    // One, the new one: the guest's Claude was shown neither, but its person was told of the first.
    let s = gt.wait_until("the second pull's card", T, |s| s.contains(&format!("main @ {}", &head[..7])) && s.contains("Pulled 1 commit from"));
    snap("pull-4-pulled", &s);
    pulled_only("after the band's Pull");
    assert!(guest_mock.requests().iter().all(|r| !r.has_tools()), "a press started a turn");

    dialog::end_session(&mut ht, T);
    gt.wait_text(HOST_CLOSED, T);
    wait_gone(&mut ht, h.pid);
    let _ = g.post("/v1/stop", json!({}));
    wait_gone(&mut gt, g.pid);
}

// ------------------------------------------------------------------ repositories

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

// ------------------------------------------------------------------ people

/// One person's coroh: a config dir with an identity, a short runtime dir.
struct Person {
    name: &'static str,
    cfg: TempDir,
    rt: TempDir,
    /// A default its daemon has lowered, by its env hook.
    low: Option<(&'static str, &'static str)>,
}

impl Person {
    fn new(name: &'static str) -> Self {
        let cfg = tempfile::Builder::new().prefix("coroh-e2e-cfg-").tempdir().unwrap();
        // Short: the socket path must fit in 96 bytes.
        let rt = tempfile::Builder::new().prefix("crh").tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(rt.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let p = Person { name, cfg, rt, low: None };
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
    if let Some((k, v)) = who.low {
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

/// The host shares, the guest joins with the ticket and is let in with the
/// code: both daemons.
fn together(ht: &mut Term, gt: &mut Term, host: &Person, guest: &Person) -> (Daemon, Daemon) {
    let (h, ticket) = trust_and_share(ht, host);
    type_line(gt, &format!("/coroh join {ticket}"));
    gt.wait_text("not trusted yet", T);
    type_line(gt, "/coroh trust");
    gt.wait_until("the guest's trust answer", T, |s| squeezed(s).contains("willrunit"));
    type_line(gt, &format!("/coroh join {ticket}"));
    gt.wait_until("the join answer", T, |s| squeezed(s).contains("Askingtojoin"));
    let g = guest.daemon();
    let st = g.wait_state(gt, "pending", |v| v["state"] == "pending");
    ht.wait_text(&format!("{} wants to join", guest.name), T);
    enter_code(ht, st["join"]["code"].as_str().unwrap());
    g.wait_state(gt, "joined with the host's grant", |v| {
        v["state"] == "joined" && v["code"]["grant"]["commits"] == true && v["code"]["same_repo"] == "same"
    });
    to_composer(ht);
    to_composer(gt);
    (h, g)
}

/// Press the Button drawn as `label` until `done` (see [`click_text`] on why
/// a press may be lost).
#[track_caller]
fn press(t: &mut Term, label: &str, done: &str) -> Screen {
    for _ in 0..4 {
        let s = t.wait_text(label, T);
        let Some(at) = s.locate(label) else { t.fail(&format!("no {label}:\n{s}")) };
        t.click((at.0, at.1 + 2));
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if t.screen().contains(done) {
                return t.screen();
            }
            t.pump(Duration::from_millis(100));
        }
    }
    t.wait_text(done, T)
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
