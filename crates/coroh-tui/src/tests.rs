use super::*;
use coroh_proto::PeerId;
use crossterm::event::{KeyEventState, KeyModifiers as M};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, M::NONE)
}
fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), M::CONTROL)
}
fn typed(ui: &mut ChatUi, s: &str) {
    for c in s.chars() {
        assert_eq!(ui.handle_key(key(KeyCode::Char(c))), None);
    }
}

fn parser(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
    let mut p = vt100::Parser::new(rows, cols, 0);
    p.process(bytes);
    p
}

fn ui(role: Role) -> ChatUi {
    let mut ui = ChatUi::new(role, "room1".into());
    ui.set_time_formatter(format_hhmm_utc);
    ui
}

struct Drawn {
    buf: Buffer,
    cursor: Option<Position>,
}

fn render(ui: &mut ChatUi, screen: &vt100::Screen, w: u16, h: u16) -> Drawn {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw(f, ui, screen)).unwrap();
    // Terminal::draw hides the cursor if the frame didn't set a position.
    let visible = term.backend().cursor_visible();
    let pos = term.backend().cursor_position();
    Drawn { buf: term.backend().buffer().clone(), cursor: visible.then_some(pos) }
}

fn row_text(buf: &Buffer, y: u16) -> String {
    let mut s = String::new();
    for x in 0..buf.area.width {
        s.push_str(buf[(x, y)].symbol());
    }
    s
}

fn all_rows(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height).map(|y| row_text(buf, y)).collect()
}

fn entry(seq: u64, name: &str, kind: ChatKind, text: &str) -> ChatEntry {
    ChatEntry {
        seq,
        // 10:31 UTC
        ts_ms: (10 * 60 + 31) * 60_000,
        from: Some(PeerId([seq as u8; 32])),
        from_name: name.into(),
        kind,
        text: text.into(),
    }
}

#[test]
fn pane_content_and_layout_heights() {
    let p = parser(4, 10, b"hello\r\nworld");
    let mut u = ui(Role::Host);
    let d = render(&mut u, p.screen(), 10, 4 + 8 + 1);
    let rows = all_rows(&d.buf);
    assert!(rows[0].starts_with("hello"));
    assert!(rows[1].starts_with("world"));
    // Drawer: separator at row 4, input at row 11, status at row 12.
    assert!(rows[4].starts_with("── chat"), "{:?}", rows[4]);
    assert!(rows[11].starts_with("> "));
    assert!(rows[12].contains("room1"));
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 10, 4)));
    // Host starts in Pane focus: cursor at mirrored position (row 1, col 5).
    assert_eq!(u.focus(), Focus::Pane);
    assert_eq!(d.cursor, Some(Position::new(5, 1)));

    // Collapsed: drawer is a single row.
    assert_eq!(u.handle_key(ctrl('\\')), None);
    assert!(u.collapsed());
    let d = render(&mut u, p.screen(), 10, 13);
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 10, 11)));
    let rows = all_rows(&d.buf);
    assert!(rows[11].starts_with("> "));
    assert!(!rows.iter().any(|r| r.starts_with("── chat")));
}

#[test]
fn letterbox_when_larger() {
    let p = parser(2, 4, b"ab\r\ncd");
    let mut u = ui(Role::Guest);
    u.set_collapsed(true);
    // Pane = 8x4 (height 6 - 1 input - 1 status).
    let d = render(&mut u, p.screen(), 8, 6);
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 8, 4)));
    // Grid centred: x offset 2, y offset 1.
    assert_eq!(&row_text(&d.buf, 1)[..6], "  ab  ");
    assert_eq!(&row_text(&d.buf, 2)[..6], "  cd  ");
    assert_eq!(d.buf[(0, 0)].bg, LETTERBOX_BG);
    assert_eq!(d.buf[(7, 3)].bg, LETTERBOX_BG);
    assert_ne!(d.buf[(2, 1)].bg, LETTERBOX_BG);
}

#[test]
fn clip_when_smaller_keeps_cursor_row() {
    // 6x8 grid, cursor ends on the last row.
    let p = parser(6, 8, b"r0\r\nr1\r\nr2\r\nr3\r\nr4\r\nr5abcdef");
    let mut u = ui(Role::Host);
    u.set_collapsed(true);
    // Pane = 5 cols x 3 rows.
    let d = render(&mut u, p.screen(), 5, 5);
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 5, 3)));
    let rows = all_rows(&d.buf);
    assert_eq!(rows[0], "r3   ");
    assert_eq!(rows[1], "r4   ");
    assert_eq!(rows[2], "r5abc"); // clipped on the right
    // Cursor col 8 is outside the clip → no cursor shown in Pane focus.
    assert_eq!(d.cursor, None);

    // Cursor near the top → top-left anchored.
    let p = parser(6, 8, b"top\r\nx\x1b[1;2H");
    let d = render(&mut u, p.screen(), 5, 5);
    assert_eq!(row_text(&d.buf, 0), "top  ");
    assert_eq!(d.cursor, Some(Position::new(1, 0)));
}

#[test]
fn chat_formatting_and_delivery_glyphs() {
    let mut u = ui(Role::Guest);
    let statuses = [
        (DeliveryStatus::AwaitingApproval, "⧗ #7"),
        (DeliveryStatus::Sent, "·"),
        (DeliveryStatus::Delivered, "✓"),
        (DeliveryStatus::Seen, "✓✓"),
        (DeliveryStatus::Rejected { reason: "denied".into() }, "✗ denied"),
        (DeliveryStatus::Failed { reason: "no socket".into() }, "✗ no socket"),
    ];
    for (status, glyph) in &statuses {
        assert_eq!(delivery_glyph(7, status), *glyph);
    }

    u.set_history(vec![
        entry(1, "alice", ChatKind::Human, "hi all"),
        entry(2, "bob", ChatKind::ToAgent { id: 7, status: DeliveryStatus::Sent }, "@claude add a cache"),
    ]);
    let mut sys = entry(3, "", ChatKind::System, "carol joined");
    sys.from = None;
    u.push_entry(sys);
    u.notice("only you see this".into());

    let p = parser(2, 60, b"");
    let d = render(&mut u, p.screen(), 60, 2 + 8 + 1);
    let rows = all_rows(&d.buf);
    let find = |needle: &str| rows.iter().position(|r| r.contains(needle));
    assert!(find("10:31 alice: hi all").is_some(), "{rows:#?}");
    let bob = find("10:31 bob → @claude: add a cache ·").expect("bob line");
    let sys_row = find("10:31 carol joined").expect("system line");
    assert!(find("» only you see this").is_some());
    // System line is dimmed.
    let x = rows[sys_row].find("carol").unwrap() as u16;
    assert!(d.buf[(x, sys_row as u16)].modifier.contains(Modifier::DIM));
    // Newest at the bottom: notice is last, right above the input row.
    assert!(rows[8].contains("only you see this")); // input is row 9

    for (status, glyph) in statuses {
        u.update_delivery(7, status);
        let d = render(&mut u, p.screen(), 60, 11);
        let line = row_text(&d.buf, bob as u16);
        assert!(line.trim_end().ends_with(glyph), "{line:?} !~ {glyph}");
    }
}

#[test]
fn drawer_scroll_pgup_pgdn() {
    let mut u = ui(Role::Guest);
    for i in 1..=20 {
        u.push_entry(entry(i, "a", ChatKind::Human, &format!("m{i:02}")));
    }
    let p = parser(1, 30, b"");
    let d = render(&mut u, p.screen(), 30, 1 + 8 + 1);
    // 6 message rows: m15..m20.
    assert!(row_text(&d.buf, 7).contains("m20"));
    assert!(row_text(&d.buf, 2).contains("m15"));
    u.handle_key(key(KeyCode::PageUp));
    let d = render(&mut u, p.screen(), 30, 10);
    assert!(row_text(&d.buf, 7).contains("m15"), "{:#?}", all_rows(&d.buf));
    assert!(row_text(&d.buf, 1).contains("↑5"));
    for _ in 0..10 {
        u.handle_key(key(KeyCode::PageUp));
    }
    let d = render(&mut u, p.screen(), 30, 10);
    assert!(row_text(&d.buf, 2).contains("m01")); // clamped at top
    for _ in 0..10 {
        u.handle_key(key(KeyCode::PageDown));
    }
    let d = render(&mut u, p.screen(), 30, 10);
    assert!(row_text(&d.buf, 7).contains("m20"));
}

#[test]
fn host_focus_toggle_send_and_collapse() {
    let mut u = ui(Role::Host);
    assert_eq!(u.focus(), Focus::Pane);
    // Pane: typed keys go to the PTY.
    assert_eq!(u.handle_key(key(KeyCode::Char('x'))), Some(UiAction::PtyInput(b"x".to_vec())));
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::PtyInput(b"\r".to_vec())));
    // Ctrl-] (kitty spelling) and Ctrl-5 (legacy spelling) toggle.
    assert_eq!(u.handle_key(ctrl(']')), None);
    assert_eq!(u.focus(), Focus::Chat);
    assert_eq!(u.handle_key(ctrl('5')), None);
    assert_eq!(u.focus(), Focus::Pane);
    u.handle_key(ctrl(']'));

    typed(&mut u, "hi @claude");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::SendLine("hi @claude".into())));
    assert_eq!(u.input(), "");
    // Empty Enter does nothing.
    assert_eq!(u.handle_key(key(KeyCode::Enter)), None);

    // /collapse is local.
    typed(&mut u, "/collapse");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), None);
    assert!(u.collapsed());
    typed(&mut u, "/collapse");
    u.handle_key(key(KeyCode::Enter));
    assert!(!u.collapsed());

    // Quit from either focus.
    assert_eq!(u.handle_key(ctrl('q')), Some(UiAction::Quit));
    u.handle_key(ctrl(']'));
    assert_eq!(u.handle_key(ctrl('q')), Some(UiAction::Quit));
    // Reserved keys never reach the PTY.
    assert_eq!(u.focus(), Focus::Pane);
    assert_eq!(u.handle_key(ctrl('\\')), None);

    // Releases are ignored.
    let mut rel = key(KeyCode::Char('z'));
    rel.kind = KeyEventKind::Release;
    assert_eq!(u.handle_key(rel), None);
    let rep = KeyEvent {
        code: KeyCode::Char('z'),
        modifiers: M::NONE,
        kind: KeyEventKind::Repeat,
        state: KeyEventState::NONE,
    };
    assert_eq!(u.handle_key(rep), Some(UiAction::PtyInput(b"z".to_vec())));
}

#[test]
fn guest_always_chat() {
    let mut u = ui(Role::Guest);
    assert_eq!(u.focus(), Focus::Chat);
    assert_eq!(u.handle_key(ctrl(']')), None);
    assert_eq!(u.focus(), Focus::Chat);
    u.set_focus(Focus::Pane);
    assert_eq!(u.focus(), Focus::Chat);
    typed(&mut u, "yo");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::SendLine("yo".into())));
    assert_eq!(u.handle_key(ctrl('q')), Some(UiAction::Quit));
}

#[test]
fn input_line_editing_and_cursor() {
    let mut u = ui(Role::Guest);
    typed(&mut u, "helo");
    u.handle_key(key(KeyCode::Left));
    typed(&mut u, "l");
    assert_eq!(u.input(), "hello");
    u.handle_key(key(KeyCode::Home));
    u.handle_key(key(KeyCode::Delete));
    assert_eq!(u.input(), "ello");
    u.handle_key(key(KeyCode::End));
    u.handle_key(key(KeyCode::Backspace));
    assert_eq!(u.input(), "ell");
    typed(&mut u, "é!");
    assert_eq!(u.input(), "ellé!");

    let p = parser(1, 20, b"");
    let d = render(&mut u, p.screen(), 20, 1 + 8 + 1);
    // Chat focus: cursor after "> ellé!" on the input row (row 8).
    assert_eq!(d.cursor, Some(Position::new(2 + 5, 8)));
    assert!(row_text(&d.buf, 8).starts_with("> ellé!"));

    u.handle_key(ctrl('u'));
    assert_eq!(u.input(), "");

    // History.
    typed(&mut u, "one");
    u.handle_key(key(KeyCode::Enter));
    typed(&mut u, "two");
    u.handle_key(key(KeyCode::Enter));
    u.handle_key(key(KeyCode::Up));
    assert_eq!(u.input(), "two");
    u.handle_key(key(KeyCode::Up));
    assert_eq!(u.input(), "one");
    u.handle_key(key(KeyCode::Down));
    assert_eq!(u.input(), "two");
    u.handle_key(key(KeyCode::Down));
    assert_eq!(u.input(), "");

    // Long input scrolls horizontally, cursor stays in view.
    typed(&mut u, &"x".repeat(50));
    let d = render(&mut u, p.screen(), 20, 10);
    let c = d.cursor.unwrap();
    assert!(c.x < 20 && c.y == 8);
}

#[test]
fn paste_in_both_focuses() {
    let mut u = ui(Role::Host);
    // Pane, no bracketed paste: raw, newlines → CR.
    assert_eq!(u.handle_paste("a\nb".into()), Some(UiAction::PtyInput(b"a\rb".to_vec())));
    // After drawing a screen with bracketed paste enabled, wrap it.
    let p = parser(2, 10, b"\x1b[?2004h");
    render(&mut u, p.screen(), 10, 12);
    assert_eq!(
        u.handle_paste("x\x1b[201~y".into()),
        Some(UiAction::PtyInput(b"\x1b[200~xy\x1b[201~".to_vec()))
    );
    // Chat: goes into the input, single line, no control chars.
    u.handle_key(ctrl(']'));
    assert_eq!(u.handle_paste("one\ntwo\x1b".into()), None);
    assert_eq!(u.input(), "one two");
}

#[test]
fn sanitizes_remote_text() {
    let mut u = ui(Role::Guest);
    u.push_entry(entry(1, "ev\x1bil", ChatKind::Human, "a\x1b[2Jb"));
    let p = parser(1, 40, b"");
    let d = render(&mut u, p.screen(), 40, 10);
    for y in 0..10 {
        for x in 0..40 {
            assert!(!d.buf[(x, y)].symbol().contains('\x1b'));
        }
    }
}

#[test]
fn pty_key_mapping_table() {
    let cases: Vec<(KeyEvent, &[u8])> = vec![
        (key(KeyCode::Char('a')), b"a"),
        (KeyEvent::new(KeyCode::Char('A'), M::SHIFT), b"A"),
        (key(KeyCode::Char('é')), "é".as_bytes()),
        (key(KeyCode::Char('😀')), "😀".as_bytes()),
        (key(KeyCode::Enter), b"\r"),
        (key(KeyCode::Backspace), b"\x7f"),
        (key(KeyCode::Tab), b"\t"),
        (KeyEvent::new(KeyCode::BackTab, M::SHIFT), b"\x1b[Z"),
        (key(KeyCode::Esc), b"\x1b"),
        (key(KeyCode::Up), b"\x1b[A"),
        (key(KeyCode::Down), b"\x1b[B"),
        (key(KeyCode::Right), b"\x1b[C"),
        (key(KeyCode::Left), b"\x1b[D"),
        (key(KeyCode::Home), b"\x1b[H"),
        (key(KeyCode::End), b"\x1b[F"),
        (key(KeyCode::PageUp), b"\x1b[5~"),
        (key(KeyCode::PageDown), b"\x1b[6~"),
        (key(KeyCode::Delete), b"\x1b[3~"),
        (key(KeyCode::Insert), b"\x1b[2~"),
        (key(KeyCode::F(1)), b"\x1bOP"),
        (key(KeyCode::F(5)), b"\x1b[15~"),
        (ctrl('a'), b"\x01"),
        (ctrl('c'), b"\x03"),
        (ctrl('z'), b"\x1a"),
        (ctrl(' '), b"\x00"),
        (KeyEvent::new(KeyCode::Char('x'), M::ALT), b"\x1bx"),
        (KeyEvent::new(KeyCode::Char('c'), M::ALT | M::CONTROL), b"\x1b\x03"),
        (KeyEvent::new(KeyCode::Backspace, M::ALT), b"\x1b\x7f"),
        (KeyEvent::new(KeyCode::Up, M::CONTROL), b"\x1b[1;5A"),
        (KeyEvent::new(KeyCode::Delete, M::SHIFT), b"\x1b[3;2~"),
    ];
    for (k, want) in &cases {
        assert_eq!(key_to_bytes(k, false).as_deref(), Some(*want), "{k:?}");
    }
    // DECCKM: application cursor keys use SS3.
    assert_eq!(key_to_bytes(&key(KeyCode::Up), true).unwrap(), b"\x1bOA");
    assert_eq!(key_to_bytes(&key(KeyCode::Home), true).unwrap(), b"\x1bOH");

    // Through handle_key in Pane focus, and DECCKM picked up from draw().
    let mut u = ui(Role::Host);
    for (k, want) in cases {
        assert_eq!(u.handle_key(k), Some(UiAction::PtyInput(want.to_vec())), "{k:?}");
    }
    let p = parser(2, 10, b"\x1b[?1h");
    render(&mut u, p.screen(), 10, 12);
    assert_eq!(u.handle_key(key(KeyCode::Up)), Some(UiAction::PtyInput(b"\x1bOA".to_vec())));
}

#[test]
fn utc_formatter() {
    assert_eq!(format_hhmm_utc(0), "00:00");
    assert_eq!(format_hhmm_utc(((23 * 60 + 59) * 60 + 30) * 1000), "23:59");
    assert_eq!(format_hhmm_utc(86_400_000 + 61_000), "00:01");
    assert_eq!(format_hhmm_local(0).len(), 5);
}
