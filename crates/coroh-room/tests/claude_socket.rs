//! The parked inbox-socket adapter against a real Claude Code: a headless
//! session (`claude -p --input-format stream-json`, stdin held open, nothing
//! typed) registers its messaging socket; [`ClaudeSocket`] finds it and
//! writes a framed message; the session wakes and sends that message to the
//! (mock) model as a user turn. Skips when there's no `claude` (fails
//! instead with `COROH_E2E_REQUIRE_CLAUDE=1`).

use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use coroh_proto::{EndpointId, Kind};
use coroh_room::delivery::{ClaudeSocket, ClaudeTarget, SocketMessage};
use coroh_testkit::claude::{self, ClaudeHome};
use coroh_testkit::mock::{MockApi, Reply};

/// Kills the child however the test ends.
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn message_reaches_a_headless_session() {
    let Some(bin) = claude::require() else { return };
    let mock = MockApi::start(|_| Reply::Text("noted".into()));
    let home = ClaudeHome::new(mock.url());

    let child = home
        .command(&bin)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn claude");
    // Keep stdin open (it's in `child`): EOF would end the session.
    let child = Kill(child);
    let pid = child.0.id();

    // The session registers its socket and key once it's up.
    let sessions = home.config_dir().join("sessions");
    let deadline = Instant::now() + Duration::from_secs(30);
    let target = loop {
        match ClaudeTarget::discover(&sessions, pid) {
            Ok(t) => break t,
            Err(e) if Instant::now() >= deadline => panic!("no messaging socket after 30s: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    };

    let msg = SocketMessage {
        id: 1,
        from: EndpointId([0xab; 32]),
        from_name: "gus".into(),
        kind: Kind::Person,
        text: "please look at the cache".into(),
    };
    let sock = ClaudeSocket::new(target);
    // The socket file can appear a moment before it accepts.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match sock.deliver(&msg).await {
            Ok(()) => break,
            Err(e) if Instant::now() >= deadline => panic!("delivery kept failing for 20s: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }

    let want = r#"<coroh-message from="gus" peer="abababab">"#;
    let got = tokio::task::spawn_blocking(move || {
        let r = mock.wait_for(Duration::from_secs(60), |r| r.last_user_text().contains(want));
        (r, mock.requests())
    })
    .await
    .unwrap();
    let (Some(req), _) = got else {
        let paths: Vec<_> = got.1.iter().map(|r| (r.path.clone(), r.last_user_text())).collect();
        panic!("the session never sent the message to the model; requests: {paths:?}");
    };
    let text = req.last_user_text();
    assert!(text.contains("please look at the cache"), "{text}");
    drop(child);
}
