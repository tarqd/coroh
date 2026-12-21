//! `coroh host` and `coroh join` end to end: real processes, real iroh on
//! loopback (`--no-relay`), line mode over pipes. No Claude involved.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const COROH: &str = env!("CARGO_BIN_EXE_coroh");

/// Generous: CI machines are slow and iroh dials take a moment.
const T: Duration = Duration::from_secs(30);

/// Tickets seen so far, blanked in failure output (they carry addresses).
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn redact(s: &str) -> String {
    let mut s = s.to_string();
    for t in SECRETS.lock().unwrap().iter() {
        s = s.replace(t.as_str(), "<ticket>");
    }
    s
}

/// One person's coroh: their own config dir and identity.
struct Person {
    name: &'static str,
    dir: TempDir,
}

impl Person {
    fn new(name: &'static str) -> Self {
        let dir = tempfile::Builder::new().prefix(&format!("coroh-{name}-")).tempdir().unwrap();
        let p = Self { name, dir };
        let out = p.cmd(&["id", "new", name, "--name", name]).output().unwrap();
        assert!(out.status.success(), "coroh id new: {}", String::from_utf8_lossy(&out.stderr));
        p
    }

    fn config(&self) -> PathBuf {
        self.dir.path().join("coroh")
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("coroh.log")
    }

    /// `coroh <args…>` as this person, with nothing from our environment
    /// but `PATH` and `TMPDIR`.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(COROH);
        c.args(args).env_clear().current_dir(self.dir.path());
        for k in ["PATH", "TMPDIR"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.env("COROH_CONFIG_DIR", self.config())
            .env("HOME", self.dir.path())
            .env("USER", self.name)
            .env("COROH_LOG", self.log());
        c
    }

    fn spawn(&self, label: &str, args: &[&str]) -> Proc {
        let mut child = self
            .cmd(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        for (tag, r) in [
            ("out", Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>),
            ("err", Box::new(child.stderr.take().unwrap())),
        ] {
            let lines = lines.clone();
            std::thread::spawn(move || {
                for l in BufReader::new(r).lines() {
                    let Ok(l) = l else { break };
                    lines.lock().unwrap().push((tag, l));
                }
            });
        }
        Proc { label: label.to_string(), stdin: child.stdin.take(), child, lines, status: None }
    }
}

/// A running `coroh`, its output collected line by line.
struct Proc {
    label: String,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Arc<Mutex<Vec<(&'static str, String)>>>,
    status: Option<ExitStatus>,
}

impl Proc {
    fn say(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        if let Err(e) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
            self.fail(&format!("writing {line:?}: {e}"));
        }
    }

    /// The first line on `stream` ("out" or "err") that `pred` accepts.
    fn wait_line(&mut self, stream: &str, what: &str, pred: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + T;
        loop {
            if let Some(l) = self.lines.lock().unwrap().iter().find(|(s, l)| *s == stream && pred(l)) {
                return l.1.clone();
            }
            if Instant::now() >= deadline {
                self.fail(&format!("no {stream} line {what} within {T:?}"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_out(&mut self, needle: &str) -> String {
        self.wait_line("out", &format!("containing {needle:?}"), |l| l.contains(needle))
    }

    fn wait_err(&mut self, needle: &str) -> String {
        self.wait_line("err", &format!("containing {needle:?}"), |l| l.contains(needle))
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + T;
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                // Let the reader threads catch the last lines.
                std::thread::sleep(Duration::from_millis(100));
                self.status = Some(s);
                return s;
            }
            if Instant::now() >= deadline {
                self.fail(&format!("still running after {T:?}"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ctrl-C, and wait for it to end.
    fn interrupt(&mut self) -> ExitStatus {
        let ok = Command::new("kill").args(["-INT", &self.child.id().to_string()]).status().unwrap();
        assert!(ok.success());
        self.wait_exit()
    }

    #[track_caller]
    fn fail(&mut self, msg: &str) -> ! {
        let _ = self.child.kill();
        let out: Vec<String> = self.lines.lock().unwrap().iter().map(|(s, l)| format!("  {s}| {}", redact(l))).collect();
        panic!("{}: {msg}\n{}", self.label, out.join("\n"));
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if self.status.is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The host's `--ticket-file`: ticket, then the join code with `--join-code`.
fn read_ticket(path: &Path, host: &mut Proc) -> (String, Option<String>) {
    let deadline = Instant::now() + T;
    loop {
        if let Ok(s) = std::fs::read_to_string(path) {
            let mut lines = s.lines().map(str::to_owned);
            if let Some(t) = lines.next().filter(|t| !t.is_empty()) {
                SECRETS.lock().unwrap().push(t.clone());
                return (t, lines.next());
            }
        }
        if Instant::now() >= deadline {
            host.fail("no ticket file");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn host(p: &Person, extra: &[&str]) -> (Proc, String, Option<String>) {
    let ticket_file = p.dir.path().join("ticket");
    let mut args = vec!["host", "--no-relay", "--ticket-file", ticket_file.to_str().unwrap()];
    args.extend_from_slice(extra);
    let mut h = p.spawn("host", &args);
    h.wait_err("coroh: hosting as");
    let (ticket, code) = read_ticket(&ticket_file, &mut h);
    (h, ticket, code)
}

#[track_caller]
fn assert_exit(p: &mut Proc, status: ExitStatus, code: i32) {
    if status.code() != Some(code) {
        p.fail(&format!("exit {status}, want {code}"));
    }
}

#[test]
fn approval_chat_lock_kick() {
    let hana = Person::new("hana");
    let gus = Person::new("gus");
    let gwen = Person::new("gwen");
    let (mut h, ticket, code) = host(&hana, &[]);
    assert_eq!(code, None, "approval rooms have no join code");

    // Gus asks; his screen shows a pairing code; hana admits it.
    let mut g = gus.spawn("gus", &["join", &ticket, "--no-relay"]);
    let waiting = g.wait_err("Tell them this code: ");
    let pair = waiting.rsplit_once(": ").unwrap().1.trim().to_string();
    assert_eq!(pair.len(), 4, "{waiting}");
    h.wait_out("- asking to join: gus");
    h.say(&format!("/admit {pair}"));
    g.wait_err("coroh: joined as gus");
    h.wait_line("out", "gus joined", |l| l.starts_with("* gus (") && l.ends_with(") joined"));

    // Chat both ways; everyone sees every line.
    g.say("hello");
    h.wait_out("[gus] hello");
    g.wait_out("[gus] hello");
    h.say("hi gus");
    g.wait_out("[hana] hi gus");

    // Locked: nobody new, not even to ask.
    h.say("/lock");
    h.wait_out("* the room is locked");
    g.wait_out("* the room is locked");
    let mut g2 = gwen.spawn("gwen", &["join", &ticket, "--no-relay"]);
    let s = g2.wait_exit();
    assert_exit(&mut g2, s, 1);
    g2.wait_err("locked");
    h.say("/unlock");
    h.wait_out("* the room is unlocked");

    // Kicked: gus is out, and can't come back.
    h.say("/kick gus");
    let s = g.wait_exit();
    assert_exit(&mut g, s, 1);
    g.wait_err("removed from the room");
    h.wait_out("was kicked by the host");
    let mut again = gus.spawn("gus-again", &["join", &ticket, "--no-relay"]);
    let s = again.wait_exit();
    assert_exit(&mut again, s, 1);
    again.wait_err("kicked");

    // Ctrl-C ends the session cleanly.
    let s = h.interrupt();
    assert_exit(&mut h, s, 0);
    h.wait_err("coroh: session ended.");
}

/// Waiting to be let in: Ctrl-C withdraws (exit 0); the host hanging up is
/// not mistaken for that (exit 1).
#[test]
fn waiting_guest_leaves_or_host_ends() {
    let hana = Person::new("hana");
    let gus = Person::new("gus");
    let gwen = Person::new("gwen");
    let (mut h, ticket, _) = host(&hana, &[]);

    let mut g = gus.spawn("gus", &["join", &ticket, "--no-relay"]);
    g.wait_err("Tell them this code: ");
    h.wait_out("- asking to join: gus");
    let s = g.interrupt();
    assert_exit(&mut g, s, 0);
    g.wait_err("coroh: stopped waiting");

    let mut g2 = gwen.spawn("gwen", &["join", &ticket, "--no-relay"]);
    g2.wait_err("Tell them this code: ");
    h.wait_out("- asking to join: gwen");
    let s = h.interrupt();
    assert_exit(&mut h, s, 0);
    let s = g2.wait_exit();
    assert_exit(&mut g2, s, 1);
    g2.wait_err("the host ended the session before letting you in");
    if g2.lines.lock().unwrap().iter().any(|(_, l)| l.contains("stopped waiting")) {
        g2.fail("host hanging up was taken for our own Ctrl-C");
    }
}

#[test]
fn join_code_room() {
    let hana = Person::new("hana");
    let gus = Person::new("gus");
    let gwen = Person::new("gwen");
    let ticket_file = hana.dir.path().join("ticket");
    let (mut h, ticket, code) = host(&hana, &["--join-code"]);
    let code = code.expect("join code on line 2");

    // A wrong code is refused.
    let first = code.chars().next().unwrap();
    let wrong = format!("{}{}", if first == '0' { '1' } else { '0' }, &code[1..]);
    let mut bad = gus.spawn("gus-wrong", &["join", &ticket, &wrong, "--no-relay"]);
    let s = bad.wait_exit();
    assert_exit(&mut bad, s, 1);
    bad.wait_err("wrong join code");

    // The right one lets gus straight in.
    let mut g = gus.spawn("gus", &["join", &ticket, &code, "--no-relay"]);
    g.wait_err("coroh: joined as gus");
    h.wait_line("out", "gus joined", |l| l.starts_with("* gus (") && l.ends_with(") joined"));

    // /rotate: a new code for the host only, in the ticket file too; the old
    // one stops working, and gus stays.
    h.say("/rotate");
    let note = h.wait_out("- join code is now ");
    let new = note.split_once("is now ").unwrap().1.split_whitespace().next().unwrap().to_string();
    assert_ne!(new, code);
    let deadline = Instant::now() + T;
    while std::fs::read_to_string(&ticket_file).unwrap().lines().nth(1) != Some(new.as_str()) {
        if Instant::now() >= deadline {
            h.fail("ticket file not updated");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    g.wait_out("* the join code was changed");
    let mut old = gwen.spawn("gwen-old", &["join", &ticket, &code, "--no-relay"]);
    let s = old.wait_exit();
    assert_exit(&mut old, s, 1);
    old.wait_err("wrong join code");
    let mut g2 = gwen.spawn("gwen", &["join", &ticket, &new, "--no-relay"]);
    g2.wait_err("coroh: joined as gwen");
    g2.say("made it");
    g.wait_out("[gwen] made it");

    // Leaving with Ctrl-C is polite: the others see it.
    let s = g2.interrupt();
    assert_exit(&mut g2, s, 0);
    h.wait_line("out", "gwen left", |l| l.starts_with("* gwen (") && l.ends_with(") left"));
    let s = h.interrupt();
    assert_exit(&mut h, s, 0);
    // The host going away ends the guest's session normally.
    let s = g.wait_exit();
    assert_exit(&mut g, s, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_frames_are_bounded() {
    use coroh_net::{CorohTicket, NetOptions, dial};
    use coroh_proto::crypto::SigningKey;
    use coroh_proto::{GuestMsg, HostMsg, IdentityProof, Kind, MsgSig, PROTO_VERSION, RoomKind, Sig};

    let hana = Person::new("hana");
    let (h, ticket, code) = host(&hana, &["--join-code"]);
    let mut h = h;
    let code = code.unwrap();
    let t: CorohTicket = ticket.parse().unwrap();
    let room = coroh_proto::EndpointId(*t.addr.id.as_bytes());
    let opts = || {
        let key = iroh::SecretKey::generate();
        let me = coroh_proto::EndpointId(*key.public().as_bytes());
        (NetOptions { secret_key: Some(key), no_relay: true }, me)
    };
    let mallory = SigningKey::from_bytes(&rand::random());

    // An old protocol version is refused, and says why.
    let (o, me) = opts();
    let identity = IdentityProof::sign(&mallory, Kind::Person, &me, &room);
    let hello = GuestMsg::Hello { proto: PROTO_VERSION - 1, name: "mallory".into(), code: Some(code.clone()), identity };
    let mut c = dial(&t, hello, o).await.unwrap();
    match tokio::time::timeout(T, c.rx.recv()).await.unwrap().unwrap() {
        Some(HostMsg::Denied { reason }) => assert!(reason.contains("protocol version mismatch"), "{reason}"),
        other => h.fail(&format!("want Denied, got {other:?}")),
    }
    c.endpoint.close().await;

    // Joined, then a frame over the host's cap: dropped.
    let (o, me) = opts();
    let identity = IdentityProof::sign(&mallory, Kind::Person, &me, &room);
    let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: "mallory".into(), code: Some(code), identity };
    let mut c = dial(&t, hello, o).await.unwrap();
    match tokio::time::timeout(T, c.rx.recv()).await.unwrap().unwrap() {
        Some(HostMsg::Welcome { kind, .. }) => assert_eq!(kind, RoomKind::Chat),
        other => h.fail(&format!("want Welcome, got {other:?}")),
    }
    // A chat room shares no code and no port: a SYNC or forward stream is
    // refused unread, and the connection carries on.
    for kind in [coroh_net::STREAM_SYNC, coroh_net::STREAM_FORWARD] {
        let (mut send, mut recv) = c.conn.open_bi().await.unwrap();
        send.write_all(&[kind]).await.unwrap();
        send.write_all(&coroh_proto::codec::encode(&coroh_proto::SyncReq::Status).unwrap()).await.unwrap();
        let refused = iroh::endpoint::VarInt::from_u32(coroh_net::STREAM_REFUSED);
        let mut buf = [0u8; 8];
        match tokio::time::timeout(T, recv.read(&mut buf)).await.unwrap() {
            Err(iroh::endpoint::ReadError::Reset(code)) => assert_eq!(code, refused, "kind {kind}"),
            other => h.fail(&format!("kind {kind}: want a reset, got {other:?}")),
        }
    }
    let huge = GuestMsg::Chat { client_ref: 1, text: "x".repeat(100_000), sig: MsgSig::Direct(Sig([0; 64])) };
    c.tx.send(&huge).await.unwrap();
    let h = tokio::task::spawn_blocking(move || {
        h.wait_line("out", "mallory left", |l| l.starts_with("* mallory (") && l.ends_with(") left"));
        h
    })
    .await
    .unwrap();
    // Nothing more comes on that connection.
    let deadline = Instant::now() + T;
    loop {
        match tokio::time::timeout(T, c.rx.recv()).await.unwrap() {
            Ok(Some(_)) if Instant::now() < deadline => continue,
            Ok(Some(m)) => panic!("connection still open: {m:?}"),
            Ok(None) | Err(_) => break,
        }
    }
    c.endpoint.close().await;
    let mut h = h;
    let s = h.interrupt();
    assert_exit(&mut h, s, 0);
}

/// A room hosted by the daemon shares a Claude Code session: `coroh join`
/// asks, is let in, and then refuses it with a clear message (exit 1).
#[test]
fn join_refuses_a_daemon_hosted_room() {
    use std::os::unix::fs::PermissionsExt;
    let hana = Person::new("hana");
    let gus = Person::new("gus");
    // Short: the daemon's socket path must fit in 96 bytes.
    let rt = tempfile::Builder::new().prefix("crh").tempdir_in("/tmp").unwrap();
    std::fs::set_permissions(rt.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let out = hana
        .cmd(&["daemon", "start", "--session", "room-test"])
        .env("COROH_RUNTIME_DIR", rt.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "daemon start: {}", String::from_utf8_lossy(&out.stderr));
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let socket = PathBuf::from(info["socket"].as_str().unwrap());
    let token = info["token"].as_str().unwrap().to_string();
    let auth = [("x-coroh-token", token.as_str())];
    let share =
        coroh_testkit::uds::post_json(&socket, "/v1/share", &auth, &serde_json::json!({ "no_relay": true })).unwrap();
    assert_eq!(share.status, 200, "{}", share.text());
    let ticket = share.json()["ticket"].as_str().unwrap().to_string();
    SECRETS.lock().unwrap().push(ticket.clone());

    let mut g = gus.spawn("gus", &["join", &ticket, "--no-relay"]);
    let waiting = g.wait_err("Tell them this code: ");
    let pair = waiting.rsplit_once(": ").unwrap().1.trim().to_string();
    let admit =
        coroh_testkit::uds::post_json(&socket, "/v1/admit", &auth, &serde_json::json!({ "code": pair })).unwrap();
    assert_eq!(admit.status, 200, "{}", admit.text());
    let s = g.wait_exit();
    assert_exit(&mut g, s, 1);
    g.wait_err("this room shares a Claude Code session; this build can only join chat rooms");

    let out = hana
        .cmd(&["daemon", "stop", "--session", "room-test"])
        .env("COROH_RUNTIME_DIR", rt.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "daemon stop: {}", String::from_utf8_lossy(&out.stderr));
}
