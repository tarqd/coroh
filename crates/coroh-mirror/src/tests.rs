use std::time::{Duration, Instant};

use tokio::sync::broadcast::error::TryRecvError;

use super::*;

const TIMEOUT: Duration = Duration::from_secs(20);
const G: GridSize = GridSize { rows: 24, cols: 80 };

fn sh(script: &str) -> CommandSpec {
    CommandSpec {
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: vec![("TERM".into(), "xterm-256color".into())],
    }
}

/// Asserts two screens are identical: text, cursor, modes and every cell
/// (contents + all attributes).
fn assert_same(a: &vt100::Screen, b: &vt100::Screen) {
    assert_eq!(a.size(), b.size(), "size");
    assert_eq!(a.contents(), b.contents(), "contents");
    assert_eq!(a.cursor_position(), b.cursor_position(), "cursor");
    assert_eq!(a.alternate_screen(), b.alternate_screen(), "alt screen");
    assert_eq!(a.hide_cursor(), b.hide_cursor(), "hide cursor");
    assert_eq!(a.application_cursor(), b.application_cursor(), "app cursor");
    assert_eq!(a.bracketed_paste(), b.bracketed_paste(), "bracketed paste");
    assert_eq!(a.fgcolor(), b.fgcolor(), "current fg");
    assert_eq!(a.bgcolor(), b.bgcolor(), "current bg");
    assert_eq!(a.bold(), b.bold(), "current bold");
    let (rows, cols) = a.size();
    for r in 0..rows {
        for c in 0..cols {
            assert_eq!(a.cell(r, c), b.cell(r, c), "cell ({r},{c})");
        }
    }
}

/// A subscriber that applies everything it receives to a `ScreenMirror`.
struct Follower {
    host: PtyHost,
    rx: broadcast::Receiver<MirrorEvent>,
    mirror: ScreenMirror,
    exited: Option<Option<i32>>,
    resized: Vec<GridSize>,
}

impl Follower {
    fn join(host: &PtyHost) -> Self {
        let (snap, rx) = host.snapshot_and_subscribe();
        let mut mirror = ScreenMirror::new(snap.grid);
        mirror.apply_snapshot(snap.grid, &snap.bytes);
        Self {
            host: host.clone(),
            rx,
            mirror,
            exited: None,
            resized: vec![],
        }
    }

    /// Pump events until `pred` holds; panics after `TIMEOUT`.
    fn until(&mut self, what: &str, mut pred: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred(self) {
            match self.rx.try_recv() {
                Ok(MirrorEvent::Output(b)) => self.mirror.apply_output(&b),
                Ok(MirrorEvent::Resized(g)) => {
                    self.resized.push(g);
                    // Consumer contract: re-snapshot after a resize.
                    let (snap, rx) = self.host.snapshot_and_subscribe();
                    self.mirror.apply_snapshot(snap.grid, &snap.bytes);
                    self.rx = rx;
                }
                Ok(MirrorEvent::Exited(c)) => self.exited = Some(c),
                Err(TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for: {what}\nscreen:\n{}",
                        self.mirror.screen().contents()
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryRecvError::Lagged(n)) => panic!("lagged by {n}"),
                Err(TryRecvError::Closed) => panic!("channel closed while waiting for: {what}"),
            }
        }
    }

    fn until_text(&mut self, needle: &str) {
        self.until(needle, |f| f.mirror.screen().contents().contains(needle));
    }
}

fn fresh_from_snapshot(host: &PtyHost) -> ScreenMirror {
    let (snap, _rx) = host.snapshot_and_subscribe();
    let mut m = ScreenMirror::new(GridSize { rows: 1, cols: 1 });
    m.apply_snapshot(snap.grid, &snap.bytes);
    m
}

// ---- pure (no PTY) ----------------------------------------------------------

#[test]
fn prefix_len_cuts_only_at_complete_sequences() {
    assert_eq!(complete_prefix_len(b"abc"), 3);
    assert_eq!(complete_prefix_len(b"ab\x1b"), 2);
    assert_eq!(complete_prefix_len(b"ab\x1b["), 2);
    assert_eq!(complete_prefix_len(b"ab\x1b[31"), 2);
    assert_eq!(complete_prefix_len(b"ab\x1b[31m"), 7);
    assert_eq!(complete_prefix_len(b"ab\x1b]0;title"), 2);
    assert_eq!(complete_prefix_len(b"ab\x1b]0;title\x07x"), 13);
    assert_eq!(complete_prefix_len(b"ab\x1b]0;t\x1b\\"), 9);
    assert_eq!(complete_prefix_len(b"ab\x1b(B"), 5);
    assert_eq!(complete_prefix_len(b"ab\x1b("), 2);
    assert_eq!(complete_prefix_len("aé".as_bytes()), 3);
    assert_eq!(complete_prefix_len(&"aé".as_bytes()[..2]), 1);
    assert_eq!(complete_prefix_len(&"a日".as_bytes()[..3]), 1);
    assert_eq!(complete_prefix_len("a日".as_bytes()), 4);
}

/// For every cut point: server processes a prefix (cut at a safe boundary),
/// snapshot it, mirror = snapshot + remainder. Must equal the full screen.
#[test]
fn snapshot_at_any_point_plus_rest_equals_full() {
    let mut input = Vec::new();
    input.extend_from_slice(b"\x1b[1;31mred bold\x1b[0m plain \x1b[4;44munder-blue\x1b[0m\r\n");
    input.extend_from_slice("ünïcødé 日本語 wide\r\n".as_bytes());
    input.extend_from_slice(b"\x1b]0;a title\x07\x1b[10;5H\x1b[7minv\x1b[27m");
    input.extend_from_slice(b"\x1b[?1h\x1b[?2004h\x1b[?25l");
    input.extend_from_slice(b"\x1b[24;75Hedge!\x1b[32m"); // ends at col 80: pending wrap
    input.extend_from_slice(b"\x1b[?1049h\x1b[2;3H\x1b[35;1malt text\x1b[0m\x1b[5;7H");
    input.extend_from_slice(b"\x1b[?1049lback on primary\x1b[3;3H\x1b[?1049hagain alt");
    input.extend_from_slice(b"\x1b[?1049l\x1b[?25h");
    let mut full = vt100::Parser::new(G.rows, G.cols, 0);
    full.process(&input);

    let mut checked = 0;
    for k in 0..=input.len() {
        let cut = complete_prefix_len(&input[..k]);
        if cut != k {
            continue;
        }
        checked += 1;
        let mut server = vt100::Parser::new(G.rows, G.cols, 0);
        server.process(&input[..cut]);
        let mut m = ScreenMirror::new(G);
        m.apply_snapshot(G, &encode_screen(server.screen()));
        assert_same(server.screen(), m.screen());
        m.apply_output(&input[cut..]);
        assert_same(full.screen(), m.screen());
    }
    assert!(checked > 100);
}

// ---- real PTY ---------------------------------------------------------------

#[test]
fn snapshot_reproduces_screen_including_alt_screen() {
    let script = r#"printf '\033[1;31mPRIMARY red\033[0m \033[42mgreen-bg\033[0m\r\n'
printf '\033[8;20H\033[4mmoved+underlined\033[0m'
printf '\033[?1049h\033[2;3H\033[35;1malt-magenta\033[0m\033[10;40H\033[7mALTREADY\033[0m'
read x
printf '\033[?1049lBACK'
exec cat"#;
    let host = PtyHost::spawn(sh(script), G, 4096).unwrap();
    let mut f = Follower::join(&host);
    f.until_text("ALTREADY");

    // (1) snapshot -> fresh mirror == server screen, while on the alt screen.
    let late = fresh_from_snapshot(&host);
    let server = host.server_screen();
    assert!(server.alternate_screen());
    assert_same(&server, late.screen());
    assert_same(&server, f.mirror.screen());
    let s = late.screen();
    assert_eq!(s.cursor_position(), (9, 47));
    let a = s.cell(1, 2).unwrap();
    assert_eq!(a.contents(), "a");
    assert!(a.bold());
    assert_eq!(a.fgcolor(), vt100::Color::Idx(5));
    assert!(s.cell(9, 39).unwrap().inverse());

    // Leaving the alt screen must restore the primary grid in a mirror that
    // only ever saw the snapshot.
    let mut late = Follower::join(&host);
    host.write_input(b"\n").unwrap();
    late.until_text("BACK");
    f.until_text("BACK");
    let server = host.server_screen();
    assert!(!server.alternate_screen());
    assert!(server.contents().contains("PRIMARY red"));
    assert_same(&server, late.mirror.screen());
    assert_same(&server, f.mirror.screen());
    let p = late.mirror.screen().cell(0, 0).unwrap();
    assert!(p.bold());
    assert_eq!(p.fgcolor(), vt100::Color::Idx(1));
    assert_eq!(
        late.mirror.screen().cell(0, 12).unwrap().bgcolor(),
        vt100::Color::Idx(2)
    );
    assert!(late.mirror.screen().cell(7, 19).unwrap().underline());
    host.kill();
}

#[test]
fn late_join_mid_stream_is_consistent() {
    let script = r#"i=0
while [ $i -lt 4000 ]; do
  printf '\033[%d;%dH\033[3%d;4%dm row%d \033[0m\342\224\200' $((i % 23 + 1)) $((i % 70 + 1)) $((i % 8)) $(((i / 8) % 8)) $i
  if [ $i -eq 2000 ]; then printf '\033[?1049h'; fi
  if [ $((i % 400)) -eq 0 ]; then sleep 0.05; fi
  i=$((i + 1))
done
printf '\033[24;1HDONE'"#;
    let host = PtyHost::spawn(sh(script), G, 1 << 16).unwrap();
    let mut early = Follower::join(&host);
    // Join once output is clearly flowing.
    early.until("first output", |f| {
        f.mirror.screen().contents().contains("row")
    });
    let mut late = Follower::join(&host);
    let late_start = late.mirror.screen().contents();
    assert!(
        !late_start.contains("DONE"),
        "joined too late to be meaningful"
    );

    late.until("exit", |f| f.exited.is_some());
    early.until("exit", |f| f.exited.is_some());
    assert_eq!(late.exited, Some(Some(0)));
    let server = host.server_screen();
    assert!(server.contents().contains("DONE"));
    assert!(server.alternate_screen());
    assert_same(&server, late.mirror.screen());
    assert_same(&server, early.mirror.screen());
}

#[test]
fn write_input_reaches_child() {
    let host =
        PtyHost::spawn(sh("read x; printf 'got:[%s]\\n' \"$x\"; exec cat"), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    host.write_input(b"hello world\n").unwrap();
    f.until_text("got:[hello world]");
    host.write_input(b"echoed-by-cat\n").unwrap();
    f.until(r"cat echo", |f| {
        f.mirror
            .screen()
            .contents()
            .matches("echoed-by-cat")
            .count()
            >= 2
    });
    assert!(host.child_pid().is_some());
    host.kill();
    f.until("exit", |f| f.exited.is_some());
}

#[test]
fn resize_emits_event_and_child_sees_size() {
    let host = PtyHost::spawn(sh("read x; stty size; exec cat"), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    let new = GridSize {
        rows: 30,
        cols: 100,
    };
    host.resize(new).unwrap();
    f.until("Resized", |f| !f.resized.is_empty());
    assert_eq!(f.resized, vec![new]);
    assert_eq!(host.grid(), new);
    assert_eq!(f.mirror.grid(), new);
    host.write_input(b"\n").unwrap();
    f.until_text("30 100");
    assert_same(&host.server_screen(), f.mirror.screen());
    host.kill();
}

#[test]
fn exit_emits_exited_with_code() {
    let host = PtyHost::spawn(sh("printf bye; exit 7"), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    f.until("exit", |f| f.exited.is_some());
    assert_eq!(f.exited, Some(Some(7)));
    // Output preceding the exit is delivered before Exited.
    assert!(f.mirror.screen().contents().contains("bye"));
    assert_eq!(host.exit_status(), Some(Some(7)));
    // Nothing follows Exited.
    std::thread::sleep(Duration::from_millis(50));
    assert!(matches!(f.rx.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn kill_emits_exited() {
    let host = PtyHost::spawn(sh("exec sleep 100"), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    host.kill();
    f.until("exit", |f| f.exited.is_some());
    assert_eq!(f.exited, Some(None), "killed by signal -> no code");
}
