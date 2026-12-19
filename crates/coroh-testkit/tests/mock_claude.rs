//! The kit itself, against the real Claude Code: `claude -p` in a throwaway
//! home talks to the mock and prints its scripted answer. Skips when there's
//! no `claude` (fails instead with `COROH_E2E_REQUIRE_CLAUDE=1`).

use std::process::Stdio;
use std::time::{Duration, Instant};

use coroh_testkit::claude::{self, ClaudeHome};
use coroh_testkit::mock::{MockApi, Reply};

#[test]
fn claude_print_mode_uses_the_mock() {
    let Some(bin) = claude::require() else { return };
    let mock = MockApi::start(|r| {
        if r.last_user_text().contains("ping") { Reply::Text("PONG-FROM-MOCK".into()) } else { Reply::Text("ok".into()) }
    });
    let home = ClaudeHome::new(mock.url());

    let mut child = home
        .command(&bin)
        .args(["-p", "ping"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn claude");
    let deadline = Instant::now() + Duration::from_secs(120);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("claude -p still running after 120s");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "claude -p failed: {}\nstdout: {stdout}\nstderr: {stderr}", out.status);
    assert!(stdout.contains("PONG-FROM-MOCK"), "stdout: {stdout}\nstderr: {stderr}");
    let asked = mock.wait_for(Duration::from_secs(1), |r| r.last_user_text().contains("ping"));
    assert!(asked.is_some(), "the mock never saw the prompt; requests: {:?}", mock.requests().iter().map(|r| &r.path).collect::<Vec<_>>());
}
