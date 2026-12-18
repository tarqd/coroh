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
    assert_eq!(
        a.attributes_formatted(),
        b.attributes_formatted(),
        "current attrs"
    );
    assert_eq!(
        a.input_mode_formatted(),
        b.input_mode_formatted(),
        "input modes"
    );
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
    // DCS ends only on ST (or CAN/SUB, or a raw 0x9c in passthrough) — not BEL.
    assert_eq!(complete_prefix_len(b"A\x1bPq\x07"), 1);
    assert_eq!(complete_prefix_len(b"A\x1bPq\x07abc"), 1);
    assert_eq!(complete_prefix_len(b"A\x1bPq\x07abc\x1b\\"), 10);
    assert_eq!(complete_prefix_len(b"A\x1bPq\x07abc\x1b\\X"), 11);
    assert_eq!(complete_prefix_len(b"A\x1bPqab\x9c"), 7);
    assert_eq!(complete_prefix_len(b"A\x1bP1;2\x07"), 1);
    assert_eq!(complete_prefix_len(b"A\x1bPq\x18"), 5);
    // SOS / PM / APC likewise ignore BEL.
    assert_eq!(complete_prefix_len(b"A\x1b_x\x07y"), 1);
    assert_eq!(complete_prefix_len(b"A\x1b_x\x07y\x1b\\"), 8);
    assert_eq!(complete_prefix_len(b"A\x1b^x\x07"), 1);
    assert_eq!(complete_prefix_len(b"A\x1bXx\x07"), 1);
    // ESC ignores DEL and 8-bit bytes (stays in escape state).
    assert_eq!(complete_prefix_len(b"A\x1b\x7f"), 1);
    assert_eq!(complete_prefix_len(b"A\x1b\x7f["), 1);
    assert_eq!(complete_prefix_len(b"A\x1b\x7f[1m"), 6);
}

/// Exact repro from review: BEL inside a DCS must not end it for the cutter.
#[test]
fn dcs_bel_is_not_a_terminator() {
    let stream: &[u8] = b"A\x1bPq\x07abc\x1b\\X";
    let mut full = vt100::Parser::new(G.rows, G.cols, 0);
    full.process(stream);
    assert!(full.screen().contents().starts_with("AX"));
    for k in 0..=stream.len() {
        assert!(check_split(stream, complete_prefix_len(&stream[..k]), &[]));
    }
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
    // Saved cursor on the primary, alt screen via 47, DCS/APC containing BEL.
    input.extend_from_slice(b"\x1b[6;6H\x1b[1;33m\x1b7\x1b[0m\x1b[12;1Hsaved");
    input.extend_from_slice(b"\x1b[?47h\x1b[4;4Halt47\x1b7\x1b[1;1H\x1bPq\x07#0\x1b\\");
    input.extend_from_slice(b"\x1b[?47lP\x1b_apc\x07x\x1b\\\x1b8R\x1b[?47h\x1b8S\x1b[?47l");

    let mut checked = 0;
    for k in 0..=input.len() {
        let cut = complete_prefix_len(&input[..k]);
        if cut != k {
            continue;
        }
        checked += 1;
        assert!(check_split(&input, cut, &[]));
    }
    assert!(checked > 100);
}

/// A parser whose screen is a copy of `screen`.
fn copy(screen: &vt100::Screen) -> vt100::Parser {
    let (rows, cols) = screen.size();
    let mut p = vt100::Parser::new(rows, cols, 0);
    *p.screen_mut() = screen.clone();
    p
}

/// Sequences that expose hidden state (saved cursor/SGR, the inactive grid,
/// pending wrap) once applied. Each is followed by printing `#`.
const PROBES: &[&[u8]] = &[
    b"",
    b"\x1b8",
    b"\x1b[?47l",
    b"\x1b[?1049l",
    b"\x1b[?47h",
    b"\x1b[?1049h",
    b"\x1b[?47l\x1b8",
    b"\x1b[?47h\x1b8",
    b"\x1b[?1049l\x1b8",
    b"\x1b[?47l\x1b[?47h",
];

/// Probes that don't depend on the DECSC slot / saved SGR.
const SLOT_FREE_PROBES: &[&[u8]] = &[b"", b"\x1b[?47l", b"\x1b[?47h", b"\x1b[?47l\x1b[?47h"];

/// Whether `screen` is in the one state whose saved cursor can't be
/// encoded (see `encode_grid`): vt100's own cursor encoding then uses DECSC.
fn slot_unencodable(screen: &vt100::Screen) -> bool {
    [false, true].into_iter().any(|alt| {
        grid_view(screen, alt)
            .screen()
            .contents_formatted()
            .windows(2)
            .any(|w| w == b"\x1b7")
    })
}

/// Asserts `a` and `b` are the same screen, and stay the same under every
/// probe in `probes`.
fn assert_equivalent_under(
    a: &vt100::Screen,
    b: &vt100::Screen,
    probes: &[&[u8]],
    ctx: &dyn std::fmt::Display,
) {
    for probe in probes {
        let (mut pa, mut pb) = (copy(a), copy(b));
        for p in [&mut pa, &mut pb] {
            p.process(probe);
            p.process(b"#");
        }
        let r = std::panic::catch_unwind(|| assert_same(pa.screen(), pb.screen()));
        if r.is_err() {
            panic!("{ctx}\nafter probe {:?}", String::from_utf8_lossy(probe));
        }
    }
    assert_same(a, b);
}

fn assert_equivalent(a: &vt100::Screen, b: &vt100::Screen, ctx: &dyn std::fmt::Display) {
    assert_equivalent_under(a, b, PROBES, ctx);
}

/// Server processes `stream[..cut]`; a mirror built from its snapshot must
/// match it, and after `stream[cut..]` must match a parser fed everything.
/// Returns `false` if the split hit the documented unencodable state (then
/// only slot-independent behaviour is checked).
fn check_split(stream: &[u8], cut: usize, ctx: &[u8]) -> bool {
    check_split_in(G, stream, cut, ctx)
}

fn check_split_in(g: GridSize, stream: &[u8], cut: usize, ctx: &[u8]) -> bool {
    let ctx = format!(
        "stream={:?} cut={cut} {}",
        String::from_utf8_lossy(stream),
        String::from_utf8_lossy(ctx)
    );
    let mut full = vt100::Parser::new(g.rows, g.cols, 0);
    full.process(stream);
    let mut server = vt100::Parser::new(g.rows, g.cols, 0);
    server.process(&stream[..cut]);
    let mut m = ScreenMirror::new(g);
    m.apply_snapshot(g, &encode_screen(server.screen()));
    if slot_unencodable(server.screen()) {
        assert_equivalent_under(
            server.screen(),
            m.screen(),
            SLOT_FREE_PROBES,
            &format!("snapshot: {ctx}"),
        );
        return false;
    }
    assert_equivalent(server.screen(), m.screen(), &format!("snapshot: {ctx}"));
    m.apply_output(&stream[cut..]);
    assert_equivalent(full.screen(), m.screen(), &format!("snapshot+rest: {ctx}"));
    true
}

/// Review repro: alt screen entered with `?47h` (no save/clear) and left
/// with `?47l` — the primary cursor must be the live one, not a saved one.
#[test]
fn alt_screen_via_47_restores_primary_cursor() {
    let stream: &[u8] = b"ab\x1b[?47h\x1b[?47lX";
    let cut = 8; // after `?47h`
    assert_eq!(complete_prefix_len(&stream[..cut]), cut);
    assert!(check_split(stream, cut, &[]));
    let mut full = vt100::Parser::new(G.rows, G.cols, 0);
    full.process(stream);
    assert_eq!(full.screen().cursor_position(), (0, 3));
}

/// Review repro: DECSC on the primary screen (and on the alt screen) must
/// survive a snapshot, for both the 47 and 1049 exit paths and with the
/// saved SGR.
#[test]
fn saved_cursor_survives_snapshot() {
    let cases: &[&[u8]] = &[
        b"\x1b[5;7H\x1b[1;31m\x1b7\x1b[0m\x1b[2;2Hxy",
        b"\x1b[5;7H\x1b7\x1b[2;2H\x1b[?47hab\x1b[9;9H",
        b"\x1b[5;7H\x1b7\x1b[2;2H\x1b[?1049hab\x1b[9;9H",
        b"\x1b[3;3H\x1b[?1049h\x1b[7;7H\x1b[4m\x1b7\x1b[0m\x1b[1;1Hq",
        b"\x1b[3;3H\x1b[?47h\x1b[7;7H\x1b7\x1b[1;1Hq\x1b[?47lz",
        // DECSC in the pending-wrap state (cursor past the last column).
        b"\x1b[1;80HZ\x1b7\x1b[3;3H",
    ];
    for &prefix in cases {
        let mut server = vt100::Parser::new(G.rows, G.cols, 0);
        server.process(prefix);
        let mut m = ScreenMirror::new(G);
        m.apply_snapshot(G, &encode_screen(server.screen()));
        assert_equivalent(
            server.screen(),
            m.screen(),
            &format!("prefix={:?}", String::from_utf8_lossy(prefix)),
        );
    }
}

/// Seeded differential fuzz: random VT streams split at random points; the
/// snapshot-built mirror plus the rest must equal the full stream, and stay
/// equal under probes that expose saved cursors and the inactive grid.
#[test]
fn differential_fuzz_snapshot_plus_rest() {
    // Excludes what the encoder documents as not reproduced (DECSTBM, origin
    // mode); everything else vt100 models is fair game. A small grid keeps
    // it fast and makes wrapping/scrolling/edge interactions frequent.
    const FG: GridSize = GridSize { rows: 8, cols: 20 };
    const TOKENS: &[&[u8]] = &[
        b"abc",
        b"xxxxxxxxxxxxxxxxxxxxxx",
        b"\r\n",
        b"\n",
        b"\r",
        b"\x08",
        "日".as_bytes(),
        "é".as_bytes(),
        b"\x1b[?1049h",
        b"\x1b[?1049l",
        b"\x1b[?47h",
        b"\x1b[?47l",
        b"\x1b7",
        b"\x1b8",
        b"\x1b[H",
        b"\x1b[5;1H",
        b"\x1b[8;19H",
        b"\x1b[8;20H",
        b"\x1b[1;20H",
        b"\x1b[31;1m",
        b"\x1b[4;44m",
        b"\x1b[0m",
        b"\x1b[2J",
        b"\x1b[K",
        b"\x1bM",
        b"\x1b[3L",
        b"\x1b[2M",
        b"\x1b[S",
        b"\x1b[T",
        b"\x1b[?25l",
        b"\x1b[?25h",
        b"\x1b[?1h",
        b"\x1b[?2004h",
        b"\x1b[?1000h",
        b"\x1b]0;title\x07",
        b"\x1b]0;t\x1b\\",
        b"\x1bPq\x07abc\x1b\\",
        b"\x1bP1$r\x07\x1b\\",
        b"\x1b_apc\x07z\x1b\\",
        b"\x1b[1",
        b"\x18",
        b"\x1b(B",
    ];
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            // xorshift64
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut exact = 0;
    const CASES: usize = 3000;
    for case in 0..CASES {
        let mut stream = Vec::new();
        for _ in 0..5 + rng.below(40) {
            stream.extend_from_slice(TOKENS[rng.below(TOKENS.len())]);
        }
        let k = rng.below(stream.len() + 1);
        let cut = complete_prefix_len(&stream[..k]);
        let ctx = format!("case={case}");
        exact += usize::from(check_split_in(FG, &stream, cut, ctx.as_bytes()));
    }
    // The unencodable state is rare; make sure it doesn't hollow out the test.
    assert!(exact > CASES * 9 / 10, "only {exact}/{CASES} fully checked");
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
    // The mirror may still have output queued (e.g. the echo of the newline
    // arrives in a separate chunk): wait until it has caught up.
    f.until("mirror caught up with server", |f| {
        let server = f.host.server_screen();
        server.contents_formatted() == f.mirror.screen().contents_formatted()
            && server.cursor_position() == f.mirror.screen().cursor_position()
    });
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

/// Polls `pred` until true; panics after `TIMEOUT`.
fn wait_for(what: &str, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !pred() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A child that never reads stdin must not make `write_input` block: it
/// fills the bounded queue and then reports `InputFull`; after `kill` it
/// reports `Closed`; other methods keep working throughout.
#[test]
fn write_input_never_blocks() {
    let host = PtyHost::spawn(sh("stty raw -echo; printf READY; exec sleep 300"), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    f.until_text("READY");
    let chunk = vec![b'a'; 64 * 1024];
    let mut accepted = 0usize;
    let full = loop {
        let t = Instant::now();
        let r = host.write_input(&chunk);
        assert!(t.elapsed() < Duration::from_secs(1), "write_input blocked");
        match r {
            Ok(()) => accepted += chunk.len(),
            Err(MirrorError::InputFull) => break true,
            Err(e) => panic!("unexpected {e}"),
        }
        assert!(
            accepted <= 4 * INPUT_QUEUE_BYTES,
            "never reported InputFull"
        );
    };
    assert!(full);
    // Bounded: the queue plus whatever the kernel buffered.
    assert!(
        accepted >= INPUT_QUEUE_BYTES / 2,
        "accepted only {accepted}"
    );
    // An empty write is a no-op even when full; other methods aren't stuck.
    host.write_input(b"").unwrap();
    let t = Instant::now();
    host.resize(GridSize { rows: 30, cols: 90 }).unwrap();
    let _ = host.snapshot_and_subscribe();
    assert!(t.elapsed() < Duration::from_secs(1));

    host.kill();
    assert!(matches!(host.write_input(b"x"), Err(MirrorError::Closed)));
    f.until("exit", |f| f.exited.is_some());
    assert!(matches!(host.write_input(b"x"), Err(MirrorError::Closed)));
    assert!(host.exit_status().is_some());
}

/// Input is closed once the child exits on its own, too.
#[test]
fn write_input_after_exit_is_closed() {
    let host = PtyHost::spawn(sh("exit 0"), G, 1024).unwrap();
    wait_for("exit", || host.exit_status().is_some());
    assert!(matches!(host.write_input(b"x"), Err(MirrorError::Closed)));
}

/// Concurrent callers: every call lands contiguously and per-caller order
/// is preserved.
#[test]
fn write_input_calls_are_atomic_and_ordered() {
    const THREADS: usize = 4;
    const CALLS: usize = 50;
    const BODY: usize = 3000;
    let out = std::env::temp_dir().join(format!(
        "coroh-mirror-atomic-{}-{:?}.bin",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_file(&out);
    let script = format!(
        "stty raw -echo; printf READY; exec cat > '{}'",
        out.display()
    );
    let host = PtyHost::spawn(sh(&script), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    f.until_text("READY");
    // Record: '<' thread-letter seq(3 digits) body '>'.
    let record = |t: usize, i: usize| {
        let letter = b'a' + t as u8;
        let mut r = format!("<{}{i:03}", letter as char).into_bytes();
        r.extend(std::iter::repeat_n(letter, BODY));
        r.push(b'>');
        r
    };
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let host = host.clone();
            std::thread::spawn(move || {
                for i in 0..CALLS {
                    let rec = record(t, i);
                    loop {
                        match host.write_input(&rec) {
                            Ok(()) => break,
                            Err(MirrorError::InputFull) => {
                                std::thread::sleep(Duration::from_millis(5))
                            }
                            Err(e) => panic!("{e}"),
                        }
                    }
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let total = THREADS * CALLS * (BODY + 6);
    wait_for("cat wrote everything", || {
        std::fs::metadata(&out)
            .map(|m| m.len() as usize)
            .unwrap_or(0)
            >= total
    });
    let data = std::fs::read(&out).unwrap();
    let _ = std::fs::remove_file(&out);
    host.kill();
    assert_eq!(data.len(), total);
    let mut next = [0usize; THREADS];
    for rec in data.split_inclusive(|&b| b == b'>') {
        let t = (rec[1] - b'a') as usize;
        assert_eq!(
            rec,
            record(t, next[t]).as_slice(),
            "interleaved/out of order"
        );
        next[t] += 1;
    }
    assert_eq!(next, [CALLS; THREADS]);
}

/// Sizes that panic vt100 (zero, tiny with wide chars) or would allocate
/// without bound are clamped everywhere, and the clamped size is reported.
#[test]
fn grid_sizes_are_clamped() {
    let wide = "日本語 wide\r\n\x1b[5;5Hx\x1b[2J日".as_bytes();
    for g in [
        GridSize { rows: 0, cols: 0 },
        GridSize { rows: 0, cols: 80 },
        GridSize { rows: 24, cols: 0 },
        GridSize { rows: 1, cols: 1 },
        GridSize { rows: 1, cols: 2 },
        GridSize { rows: 2, cols: 1 },
        GridSize {
            rows: u16::MAX,
            cols: u16::MAX,
        },
    ] {
        let mut m = ScreenMirror::new(g);
        assert_eq!(m.grid(), g.clamped());
        m.apply_output(wide);
        m.apply_snapshot(g, wide);
        assert_eq!(m.grid(), g.clamped());
    }
    assert_eq!(
        ScreenMirror::new(GridSize { rows: 0, cols: 0 }).grid(),
        GridSize::MIN
    );
    assert_eq!(
        ScreenMirror::new(GridSize {
            rows: u16::MAX,
            cols: u16::MAX
        })
        .grid(),
        GridSize::MAX
    );

    let host = PtyHost::spawn(
        sh("read x; stty size; exec cat"),
        GridSize { rows: 0, cols: 0 },
        1024,
    )
    .unwrap();
    assert_eq!(host.grid(), GridSize::MIN);
    let mut f = Follower::join(&host);
    assert_eq!(f.mirror.grid(), GridSize::MIN);
    host.resize(GridSize { rows: 1, cols: 1 }).unwrap(); // clamps to MIN: no-op
    host.resize(GridSize {
        rows: 2,
        cols: 2000,
    })
    .unwrap();
    let want = GridSize {
        rows: GridSize::MIN.rows,
        cols: GridSize::MAX.cols,
    };
    f.until("Resized", |f| !f.resized.is_empty());
    assert_eq!(f.resized, vec![want]);
    assert_eq!(host.grid(), want);
    host.write_input(b"\n").unwrap();
    f.until_text(&format!("{} {}", want.rows, want.cols));
    host.write_input("日本語".as_bytes()).unwrap();
    f.until_text("日本語");
    host.kill();
}

/// Dropping the last handle kills the child and lets the internal threads
/// release everything; a surviving clone keeps it alive.
#[cfg(target_os = "linux")]
#[test]
fn dropping_last_handle_kills_child() {
    let alive = |pid: u32| {
        // A zombie still has /proc/<pid>; treat it as dead.
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| {
                !s.rsplit(')')
                    .next()
                    .unwrap_or("")
                    .trim_start()
                    .starts_with('Z')
            })
            .unwrap_or(false)
    };
    let host = PtyHost::spawn(sh("exec sleep 300"), G, 16).unwrap();
    let pid = host.child_pid().unwrap();
    let weak = host.inner_weak();
    let clone = host.clone();
    drop(host);
    std::thread::sleep(Duration::from_millis(200));
    assert!(alive(pid), "child died while a clone was still alive");
    assert!(clone.write_input(b"").is_ok());
    drop(clone);
    wait_for("child killed", || !alive(pid));
    wait_for("reader/waiter released the host", || {
        weak.upgrade().is_none()
    });
}

#[test]
fn kill_emits_exited() {
    let host = PtyHost::spawn(sh("exec sleep 100"), G, 1024).unwrap();
    let mut f = Follower::join(&host);
    host.kill();
    f.until("exit", |f| f.exited.is_some());
    assert_eq!(f.exited, Some(None), "killed by signal -> no code");
}

#[test]
fn screen_mirror_collects_valid_osc52_only() {
    let mut m = ScreenMirror::new(GridSize { rows: 4, cols: 10 });
    m.apply_output(b"\x1b]52;c;aGk=\x07x\x1b]52;c;not base64!\x07");
    assert_eq!(m.take_clipboard(), vec!["aGk=".to_string()]);
    assert!(m.take_clipboard().is_empty());
}
