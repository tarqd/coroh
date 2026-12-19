//! Drives the real Claude Code in a PTY (coroh-termtest, vt100) against the
//! mock Messages API, with the coroh-probe mod loaded by --plugin-dir.
//!
//!   coroh-probe-pty <scenario> [extra claude args...]
//!
//! Scenarios: pane, spawn, http, env, enter, enter-path, resume.
//! Evidence goes to ./out/<scenario>/ (screens, probe log, debug log).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use coroh_termtest::claude::{self, ClaudeHome};
use coroh_termtest::mock::{MockApi, Reply, Request};
use coroh_termtest::{Term, emu};
use portable_pty::CommandBuilder;

const T: Duration = Duration::from_secs(30);
const PROBE: &str = "/private/tmp/claude-501/s/282668278041/scratchpad/coroh-probe";

fn script(r: &Request) -> Reply {
    let t = r.last_user_text();
    if r.has_tool_result() {
        return Reply::Text("TOOL-DONE".into());
    }
    if t.contains("PING-E") {
        return Reply::ToolUse {
            name: "Bash".into(),
            input: serde_json::json!({"command": "command -v coroh-probe-helper || echo NOT-ON-PATH; echo \"PATH=$PATH\"", "description": "probe"}),
        };
    }
    for marker in ["PING-A", "PING-B", "PING-C", "PING-D", "PING-E", "PING-F"] {
        if t.contains(marker) {
            return Reply::Text(format!("REPLY-{marker}"));
        }
    }
    Reply::Text("ok".into())
}

struct Run {
    out: PathBuf,
    home: ClaudeHome,
    mock: MockApi,
    log: PathBuf,
    t0: Instant,
}

impl Run {
    fn new(name: &str, git: bool) -> Self {
        let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join(name);
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        let mock = MockApi::start(script);
        let home = ClaudeHome::new(mock.url());
        // A git repo with one commit, so worktrees can be made from it.
        let w = home.workdir();
        std::fs::write(w.join("README.md"), "probe repo\n").unwrap();
        let steps: &[&[&str]] = &[
            &["init", "-q", "-b", "main"],
            &["-c", "user.email=p@x", "-c", "user.name=p", "add", "."],
            &["-c", "user.email=p@x", "-c", "user.name=p", "commit", "-q", "-m", "init"],
        ];
        for args in steps.iter().filter(|_| git) {
            assert!(Command::new("git").args(*args).current_dir(&w).status().unwrap().success());
        }
        let log = out.join("probe-log.jsonl");
        Self { out, home, mock, log, t0: Instant::now() }
    }

    fn claude(&self, label: &str, extra: &[String]) -> Term {
        let bin = claude::require().expect("no claude");
        let mut cmd = CommandBuilder::new(bin);
        cmd.args(["--plugin-dir", PROBE, "--debug-file"]);
        cmd.arg(self.out.join(format!("debug-{label}.log")));
        for a in extra {
            cmd.arg(a);
        }
        self.home.apply(&mut cmd);
        cmd.env("COROH_PROBE_LOG", &self.log);
        if let Ok(v) = std::env::var("COROH_PROBE_KEEP") {
            cmd.env("COROH_PROBE_KEEP", v);
        }
        let (_, make) = emu::all().into_iter().next().unwrap();
        let mut t = Term::spawn(format!("probe-{label}"), cmd, (150, 45), make).unwrap();
        t.wait_until("the prompt", T, |s| s.contains("? for shortcuts") || s.contains("shift+tab to cycle"));
        self.say(&format!("claude up ({label})"));
        t
    }

    fn say(&self, what: &str) {
        println!("[{:7.2}s] {what}", self.t0.elapsed().as_secs_f64());
    }

    fn snap(&self, t: &mut Term, name: &str) {
        let s = t.settle(Duration::from_millis(400), Duration::from_secs(3));
        std::fs::write(self.out.join(format!("screen-{name}.txt")), s.text()).unwrap();
    }

    fn command(&self, t: &mut Term, line: &str) {
        t.type_text(line);
        t.pump(Duration::from_millis(300));
        t.send(b"\r");
        self.say(&format!("typed {line}"));
        t.pump(Duration::from_millis(500));
    }

    /// Submit a prompt and say how long until the mock got it (None: not in `within`).
    fn prompt(&self, t: &mut Term, marker: &str, within: Duration) -> Option<Duration> {
        t.type_text(&format!("please answer {marker}"));
        t.pump(Duration::from_millis(200));
        let sent = Instant::now();
        t.send(b"\r");
        let deadline = sent + within;
        loop {
            t.pump(Duration::from_millis(50));
            if self.mock.requests().iter().any(|r| r.is_messages() && r.has_tools() && r.last_user_text().contains(marker)) {
                let d = sent.elapsed();
                self.say(&format!("mock got {marker} after {:.2}s", d.as_secs_f64()));
                return Some(d);
            }
            if Instant::now() >= deadline {
                self.say(&format!("mock did NOT get {marker} within {:.0}s", within.as_secs_f64()));
                return None;
            }
        }
    }

    fn log_has(&self, needle: &str) -> bool {
        std::fs::read_to_string(&self.log).unwrap_or_default().contains(needle)
    }

    fn wait_log(&self, t: &mut Term, needle: &str, within: Duration) -> bool {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if self.log_has(needle) {
                return true;
            }
            t.pump(Duration::from_millis(100));
        }
        self.say(&format!("log never had {needle:?}"));
        false
    }

    fn quit(&self, t: &mut Term) {
        t.send(b"\x03");
        t.pump(Duration::from_millis(200));
        t.send(b"\x03");
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            t.pump(Duration::from_millis(100));
        }
    }

    fn finish(&self) {
        // Keep the session files for reading after the temp home goes.
        let sessions = self.home.config_dir();
        let _ = Command::new("/bin/cp").arg("-R").arg(&sessions).arg(self.out.join("claude-config")).status();
        self.say(&format!("evidence in {}", self.out.display()));
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let scenario = args.next().unwrap_or_default();
    let all: Vec<String> = args.collect();
    let extra: Vec<String> = all.iter().filter(|a| !a.starts_with("--probe-")).cloned().collect();
    let flags = all.clone();
    let run = Run::new(&scenario, !all.iter().any(|a| a == "--probe-nogit"));
    match scenario.as_str() {
        "pane" => {
            let mut t = run.claude("pane", &extra);
            let focus = flags.iter().any(|a| a == "--probe-focus");
            run.command(&mut t, if focus { "/probe pane focus" } else { "/probe pane" });
            t.wait_text("coroh probe · terminal", T);
            run.snap(&mut t, "pane-open");
            if flags.iter().any(|a| a == "--probe-click") {
                let sc = t.screen();
                if let Some(row) = sc.rows.iter().position(|r| r.contains("say something")) {
                    let col = sc.rows[row].find("say something").map(|b| sc.rows[row][..b].chars().count()).unwrap_or(100) + 3;
                    let (r1, c1) = (row + 1, col + 1);
                    run.say(&format!("clicking at row {r1} col {c1}"));
                    t.send(format!("\x1b[<0;{c1};{r1}M\x1b[<0;{c1};{r1}m"));
                    t.pump(Duration::from_millis(500));
                }
            } else if !focus {
                // Give the pane the keys (ctrl+x tab, per reference.md), then type.
                t.send(b"\x18");
                t.pump(Duration::from_millis(300));
                t.send(b"\t");
            }
            t.pump(Duration::from_millis(500));
            run.snap(&mut t, "pane-focused");
            t.type_text("hello from the pty");
            t.pump(Duration::from_millis(300));
            t.send(b"\r");
            t.pump(Duration::from_millis(800));
            run.snap(&mut t, "pane-after-type");
            let chatted = run.wait_log(&mut t, "terminal: hello from the pty", Duration::from_secs(5));
            run.say(&format!("chat line reached the mod: {chatted}"));
            run.quit(&mut t);
        }
        "spawn" => {
            let mut t = run.claude("spawn", &extra);
            run.say(&format!("baseline: {:?}", run.prompt(&mut t, "PING-A", T)));
            t.wait_text("REPLY-PING-A", T);
            run.command(&mut t, "/probe spawn");
            run.wait_log(&mut t, "tick 3", Duration::from_secs(10));
            run.say(&format!("during spawn #1: {:?}", run.prompt(&mut t, "PING-B", T)));
            t.wait_text("REPLY-PING-B", T);
            run.say(&format!("during spawn #2: {:?}", run.prompt(&mut t, "PING-C", T)));
            t.wait_text("REPLY-PING-C", T);
            let still = run.wait_log(&mut t, "tick 12", Duration::from_secs(20));
            run.say(&format!("ticks continued past the prompts: {still}"));
            run.snap(&mut t, "spawn");
            run.command(&mut t, "/probe spawn-stop");
            run.wait_log(&mut t, "loop ended", Duration::from_secs(5));
            run.quit(&mut t);
        }
        "http" => {
            let mut t = run.claude("http", &extra);
            run.say(&format!("baseline: {:?}", run.prompt(&mut t, "PING-A", T)));
            t.wait_text("REPLY-PING-A", T);
            run.command(&mut t, "/probe http");
            let streaming = run.wait_log(&mut t, "chunk line 3", Duration::from_secs(15));
            run.say(&format!("stream delivering: {streaming}"));
            let b = run.prompt(&mut t, "PING-B", Duration::from_secs(20));
            run.say(&format!("during http #1: {b:?}"));
            if b.is_some() {
                t.wait_text("REPLY-PING-B", T);
            }
            let c = run.prompt(&mut t, "PING-C", Duration::from_secs(20));
            run.say(&format!("during http #2: {c:?}"));
            run.snap(&mut t, "http-during");
            run.command(&mut t, "/probe http-stop");
            run.wait_log(&mut t, "stream", Duration::from_secs(5));
            // Did a held prompt go out once the stream ended?
            let end = Instant::now() + Duration::from_secs(15);
            while Instant::now() < end {
                t.pump(Duration::from_millis(100));
            }
            for m in ["PING-B", "PING-C"] {
                let got = run.mock.requests().iter().any(|r| r.is_messages() && r.has_tools() && r.last_user_text().contains(m));
                run.say(&format!("after stop: mock has {m}: {got}"));
            }
            run.snap(&mut t, "http-after");
            run.quit(&mut t);
        }
        "http-long" => {
            // A stream held to a 12 s timeout, prompts spread across it.
            let mut t = run.claude("http-long", &extra);
            run.command(&mut t, "/probe http 12000");
            run.wait_log(&mut t, "chunk line 1", Duration::from_secs(10));
            for (i, m) in ["PING-B", "PING-C", "PING-D"].iter().enumerate() {
                let end = Instant::now() + Duration::from_secs(2);
                while Instant::now() < end {
                    t.pump(Duration::from_millis(100));
                }
                let got = run.prompt(&mut t, m, Duration::from_secs(10));
                run.say(&format!("prompt {i} during the stream: {got:?}"));
                if got.is_some() {
                    t.wait_text(&format!("REPLY-{m}"), T);
                }
            }
            let ended = run.wait_log(&mut t, "stream e", Duration::from_secs(20));
            run.say(&format!("stream ended by itself: {ended}"));
            run.snap(&mut t, "http-long");
            let ps = |when: &str| {
                let o = Command::new("pgrep").args(["-fl", "sockserver"]).output().unwrap();
                println!("pgrep sockserver {when}: {:?}", String::from_utf8_lossy(&o.stdout).trim());
            };
            ps("before quit");
            run.quit(&mut t);
            ps("after quit");
            drop(t);
            std::thread::sleep(Duration::from_secs(1));
            ps("after pty closed");
        }
        "bin-bash" => {
            let mut t = run.claude("bin-bash", &extra);
            run.prompt(&mut t, "PING-E", T);
            t.wait_text("TOOL-DONE", T);
            run.snap(&mut t, "bin-bash");
            let req = run.mock.requests().into_iter().rev().find(|r| r.is_messages() && r.has_tool_result()).unwrap();
            println!("tool result seen by model: {}", req.last_user_text());
            run.quit(&mut t);
        }
        "env" => {
            let mut t = run.claude("env", &extra);
            run.command(&mut t, "/probe env");
            run.wait_log(&mut t, "detached sleep", Duration::from_secs(20));
            run.snap(&mut t, "env");
            run.quit(&mut t);
        }
        "enter" | "enter-path" => {
            let mut t = run.claude(&scenario, &extra);
            run.say(&format!("baseline: {:?}", run.prompt(&mut t, "PING-A", T)));
            t.wait_text("REPLY-PING-A", T);
            let verb = if scenario == "enter" { "/probe enter coroh-probe-1" } else { "/probe enter-path coroh-probe-p" };
            run.command(&mut t, verb);
            let entered = run.wait_log(&mut t, "now cwd=", Duration::from_secs(30));
            run.snap(&mut t, "after-enter");
            run.say(&format!("enter returned: {entered}"));
            run.command(&mut t, "/probe where");
            run.wait_log(&mut t, "\"kind\":\"where\"", Duration::from_secs(10));
            run.say(&format!("after move: {:?}", run.prompt(&mut t, "PING-B", T)));
            t.wait_text("REPLY-PING-B", T);
            run.snap(&mut t, "after-prompt");
            if flags.iter().any(|a| a == "--probe-dirty") {
                let copy = run.home.config_dir().join("plugins/data/coroh-probe-inline/copies").join(if scenario == "enter" { "coroh-probe-1" } else { "coroh-probe-p" });
                std::fs::write(copy.join("DIRTY.txt"), "uncommitted work\n").unwrap();
                run.say(&format!("made the copy dirty: {}", copy.display()));
            }
            // Leave the session inside the copy: what does exit ask?
            t.send(b"\x03");
            t.pump(Duration::from_millis(300));
            t.send(b"\x03");
            t.pump(Duration::from_secs(2));
            run.snap(&mut t, "exit-1");
            let gone = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.wait_exit(Duration::from_secs(5))));
            run.say(&format!("first session exited: {:?}", gone.is_ok()));
            if gone.is_err() {
                // Something waits on the person: answer its default.
                run.snap(&mut t, "exit-dialog");
                t.send(b"\r");
                t.pump(Duration::from_secs(3));
                run.snap(&mut t, "exit-2");
            }
            drop(t);
            let copy_left = std::fs::read_dir(run.home.config_dir().join("plugins/data")).ok().map(|d| d.count());
            run.say(&format!("plugin data dirs: {copy_left:?}"));
            let _ = std::fs::copy(&run.log, run.out.join("probe-log-first-session.jsonl"));
            // Probe 4: resume from the folder Claude was first started in.
            run.say("resuming with --continue");
            let mut more = extra.clone();
            if flags.iter().any(|a| a == "--probe-resume-worktree") {
                more.push("--worktree".into());
                more.push("coroh-probe-1".into());
            }
            if flags.iter().any(|a| a == "--probe-resume-worktree") {
                let first = std::fs::read_to_string(run.out.join("probe-log-first-session.jsonl")).unwrap();
                let id = first.split(" id=").nth(1).unwrap().split_whitespace().next().unwrap().to_owned();
                more.push("--resume".into());
                more.push(id);
            } else {
                more.push("--continue".into());
            }
            run.say(&format!("second launch args: {more:?}"));
            let mut t2 = run.claude("resume", &more);
            run.snap(&mut t2, "resumed");
            run.command(&mut t2, "/probe where");
            run.wait_log(&mut t2, "\"kind\":\"where\"", Duration::from_secs(10));
            run.snap(&mut t2, "resumed-where");
            run.quit(&mut t2);
        }
        other => panic!("unknown scenario {other:?}"),
    }
    run.finish();
    let _ = Path::new(PROBE);
}
