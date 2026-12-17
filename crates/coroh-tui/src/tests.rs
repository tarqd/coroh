use super::*;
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
    ChatUi::new(role)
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


#[test]
fn pane_content_and_layout_heights() {
    let p = parser(4, 40, b"hello\r\nworld");
    let mut u = ui(Role::Host);
    let d = render(&mut u, p.screen(), 40, 4 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    assert!(rows[0].starts_with("hello"));
    assert!(rows[1].starts_with("world"));
    // One bar row; the chip says where Ctrl-] goes.
    assert!(rows[4].starts_with(" coroh ^] "), "{:?}", rows[4]);
    assert!(rows[4].contains("^\\ invite") && rows[4].contains("^Q quit"), "{:?}", rows[4]);
    assert!(!rows[4].contains("PANE"));
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 40, 4)));
    // Host starts in Pane focus: cursor at mirrored position (row 1, col 5).
    assert_eq!(u.focus(), Focus::Pane);
    assert_eq!(d.cursor, Some(Position::new(5, 1)));

    // Chat focus: the chip flips and the bar is the input.
    u.handle_key(ctrl(']'));
    let d = render(&mut u, p.screen(), 40, 4 + BAR_ROWS);
    let bar = row_text(&d.buf, 4);
    assert!(bar.starts_with(" claude ^]  > "), "{bar:?}");
    assert_eq!(d.cursor, Some(Position::new(14, 4)));
}

#[test]
fn letterbox_when_larger() {
    let p = parser(2, 4, b"ab\r\ncd");
    let mut u = ui(Role::Guest);
    // Pane = 8x4 (height 5 - 1 bar).
    let d = render(&mut u, p.screen(), 8, 5);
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
    // Pane = 5 cols x 3 rows.
    let d = render(&mut u, p.screen(), 5, 4);
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 5, 3)));
    let rows = all_rows(&d.buf);
    assert_eq!(rows[0], "r3   ");
    assert_eq!(rows[1], "r4   ");
    assert_eq!(rows[2], "r5abc"); // clipped on the right
    // Cursor col 8 is outside the clip → no cursor shown in Pane focus.
    assert_eq!(d.cursor, None);

    // Cursor near the top → top-left anchored.
    let p = parser(6, 8, b"top\r\nx\x1b[1;2H");
    let d = render(&mut u, p.screen(), 5, 4);
    assert_eq!(row_text(&d.buf, 0), "top  ");
    assert_eq!(d.cursor, Some(Position::new(1, 0)));
}



#[test]
fn host_focus_toggle_send_and_quit() {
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
    let d = render(&mut u, p.screen(), 20, 10);
    // Chat focus: cursor after " coroh  > ellé!" on the bar (row 9).
    assert_eq!(d.cursor, Some(Position::new(8 + 2 + 5, 9)));
    assert!(row_text(&d.buf, 9).starts_with(" coroh  > ellé!"), "{:?}", row_text(&d.buf, 9));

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
    assert!(c.x < 20 && c.y == 9);
}

#[test]
fn paste_in_both_focuses() {
    let mut u = ui(Role::Host);
    // Pane, no bracketed paste: raw, newlines → CR.
    assert_eq!(u.handle_paste("a\nb".into()), Some(UiAction::PtyInput(b"a\rb".to_vec())));
    // After drawing a screen with bracketed paste enabled, wrap it.
    let p = parser(2, 10, b"\x1b[?2004h");
    render(&mut u, p.screen(), 10, 12);
    // ESC is dropped, so an embedded end marker is inert text.
    assert_eq!(
        u.handle_paste("x\x1b[201~y".into()),
        Some(UiAction::PtyInput(b"\x1b[200~x[201~y\x1b[201~".to_vec()))
    );
    // Chat: goes into the input, single line, no control chars.
    u.handle_key(ctrl(']'));
    assert_eq!(u.handle_paste("one\ntwo\x1b".into()), None);
    assert_eq!(u.input(), "one two");
}

#[test]
fn sanitizes_remote_text() {
    let mut u = ui(Role::Guest);
    u.notice("ev\x1bil: a\x1b[2Jb".into());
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
        (KeyEvent::new(KeyCode::Enter, M::SHIFT), b"\x1b\r"),
        (KeyEvent::new(KeyCode::Enter, M::ALT), b"\x1b\r"),
        (KeyEvent::new(KeyCode::Enter, M::ALT | M::SHIFT), b"\x1b\r"),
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


// --- review regressions ---

fn esc_count(b: &[u8]) -> usize {
    b.iter().filter(|&&c| c == 0x1b).count()
}

#[test]
fn pane_paste_cannot_end_bracketed_paste_early() {
    let payload = "x\x1b[20\x1b[201~1~\r!rm -rf ~\r";
    let mut u = ui(Role::Host);

    // Raw branch (agent hasn't enabled bracketed paste): no ESC at all.
    let Some(UiAction::PtyInput(raw)) = u.handle_paste(payload.into()) else { panic!() };
    assert_eq!(esc_count(&raw), 0, "{raw:?}");
    assert_eq!(raw, b"x[20[201~1~\r!rm -rf ~\r");

    // Bracketed branch: exactly the start and end markers carry ESC.
    let p = parser(2, 10, b"\x1b[?2004h");
    render(&mut u, p.screen(), 10, 12);
    let Some(UiAction::PtyInput(br)) = u.handle_paste(payload.into()) else { panic!() };
    assert!(br.starts_with(b"\x1b[200~") && br.ends_with(b"\x1b[201~"), "{br:?}");
    assert_eq!(esc_count(&br), 2, "{br:?}");
    let body = &br[6..br.len() - 6];
    assert_eq!(body, b"x[20[201~1~\r!rm -rf ~\r");

    // C1 CSI (U+009B), other C1, DEL, BEL, NUL dropped; tab and newlines kept
    // (normalised to CR).
    let Some(UiAction::PtyInput(b)) =
        u.handle_paste("a\u{9b}201~b\u{85}\u{9f}\x7f\x07\x00\tc\r\nd\ne".into())
    else {
        panic!()
    };
    assert_eq!(b, b"\x1b[200~a201~b\tc\rd\re\x1b[201~");
    assert!(!String::from_utf8(b).unwrap().chars().any(|c| ('\u{80}'..='\u{9f}').contains(&c)));

    // A paste of nothing but controls sends nothing.
    assert_eq!(u.handle_paste("\x1b\x1b[201~".chars().filter(|c| c.is_control()).collect()), None);
}

#[test]
fn shift_enter_is_newline_plain_enter_submits() {
    let mut u = ui(Role::Host);
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::PtyInput(b"\r".to_vec())));
    assert_eq!(
        u.handle_key(KeyEvent::new(KeyCode::Enter, M::SHIFT)),
        Some(UiAction::PtyInput(b"\x1b\r".to_vec()))
    );
    assert_eq!(
        u.handle_key(KeyEvent::new(KeyCode::Enter, M::ALT)),
        Some(UiAction::PtyInput(b"\x1b\r".to_vec()))
    );
}

#[test]
fn large_paste_is_truncated_and_draw_stays_fast() {
    let mut u = ui(Role::Guest);
    assert_eq!(u.handle_paste("y".repeat(100_000)), None);
    assert_eq!(u.input.len(), MAX_INPUT_CHARS);
    assert_eq!(u.cursor, MAX_INPUT_CHARS);
    let notices: Vec<&str> = u.notices.iter().map(String::as_str).collect();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("truncated") && notices[0].contains("96000"), "{notices:?}");

    // Typing at the cap is a no-op; deleting makes room again.
    typed(&mut u, "z");
    assert_eq!(u.input.len(), MAX_INPUT_CHARS);
    u.handle_key(key(KeyCode::Backspace));
    typed(&mut u, "zz");
    assert_eq!(u.input.len(), MAX_INPUT_CHARS);
    assert_eq!(u.input().chars().last(), Some('z'));

    // Insert in the middle respects the cap too.
    u.handle_key(key(KeyCode::Home));
    assert_eq!(u.handle_paste("abc".into()), None);
    assert_eq!(u.input.len(), MAX_INPUT_CHARS);

    // Cursor at the end of a full input: still visible, row shows the tail.
    u.handle_key(key(KeyCode::End));
    let p = parser(1, 80, b"");
    let t = std::time::Instant::now();
    let d = render(&mut u, p.screen(), 80, 10);
    let el = t.elapsed();
    assert!(el < std::time::Duration::from_millis(50), "draw took {el:?}");
    let c = d.cursor.unwrap();
    assert_eq!(c.y, 9);
    assert!(c.x < 80);
    assert!(row_text(&d.buf, 9).trim_end().ends_with("yz"));

    // The input starts after the chip (" coroh " + a space = 8 cols);
    // avail = 72 - 2 (prompt) - 1 = 69 cols before the cursor.
    assert_eq!(c.x, 8 + 2 + 69);
    // Mid-line cursor: still the rightmost scroll position that fits.
    for _ in 0..10 {
        u.handle_key(key(KeyCode::Left));
    }
    let d = render(&mut u, p.screen(), 80, 10);
    assert_eq!(d.cursor.unwrap().x, 8 + 2 + 69);
}

#[test]
fn input_hscroll_matches_wide_chars() {
    let mut u = ui(Role::Guest);
    // 12 wide chars (24 cols) into a 30-col bar: 30 - 8 (chip) = 22 cols,
    // 22 - 2 (prompt) - 1 = 19 cols before the cursor.
    typed(&mut u, &"界".repeat(12));
    let p = parser(1, 30, b"");
    let d = render(&mut u, p.screen(), 30, 10);
    // 9 wide chars (18 cols) fit before the cursor.
    assert_eq!(d.cursor, Some(Position::new(8 + 2 + 18, 9)));
    assert_eq!(row_text(&d.buf, 9).matches('界').count(), 9);
}





#[test]
fn pane_draw_tolerates_degenerate_areas_and_large_screens() {
    let big = parser(GridSize::MAX.rows, GridSize::MAX.cols, b"\x1b[500;1000Hz");
    let small = parser(4, 10, b"hi");
    for role in [Role::Host, Role::Guest] {
        for (w, h) in [(0u16, 0u16), (1, 1), (0, 5), (5, 0), (1, 3), (3, 2), (10, 5)] {
            for p in [&big, &small] {
                for invite in [false, true] {
                    let mut u = ui(role);
                    u.notice("a notice that is fairly long and has to wrap".into());
                    if invite {
                        u.set_invite("corohticket".into(), "ABCD-1234".into());
                        u.handle_key(ctrl('\\'));
                    }
                    typed_any(&mut u, "abc");
                    let _ = render(&mut u, p.screen(), w, h);
                }
            }
        }
    }

    // Screen larger than the area: clipped, cursor row (last) kept in view.
    let mut u = ui(Role::Host);
    let d = render(&mut u, big.screen(), 10, 6);
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 10, 5)));
    // Cursor column 999 is outside the clip: no cursor.
    assert_eq!(d.cursor, None);

    // Directly: a zero-sized and a 1x1 pane area.
    let mut term = Terminal::new(TestBackend::new(4, 4)).unwrap();
    term.draw(|f| {
        let mut u = ui(Role::Host);
        assert_eq!(draw_pane(f, &mut u, big.screen(), Rect::new(0, 0, 0, 0)), None);
        assert_eq!(draw_pane(f, &mut u, big.screen(), Rect::new(3, 3, 1, 1)), None);
        let _ = draw_pane(f, &mut u, small.screen(), Rect::new(3, 3, 1, 1));
    })
    .unwrap();
}

/// Type in whichever focus applies (host input goes to the PTY in Pane).
fn typed_any(u: &mut ChatUi, s: &str) {
    for c in s.chars() {
        let _ = u.handle_key(key(KeyCode::Char(c)));
    }
}

// ---- mouse -------------------------------------------------------------------

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent { kind, column, row, modifiers: M::NONE }
}

#[test]
fn mouse_encoding() {
    use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as P};
    let down = mouse(MouseEventKind::Down(MouseButton::Left), 0, 0);
    let up = mouse(MouseEventKind::Up(MouseButton::Left), 0, 0);
    let wheel = mouse(MouseEventKind::ScrollDown, 0, 0);
    let drag = mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0);
    let moved = mouse(MouseEventKind::Moved, 0, 0);
    // SGR, 1-based coordinates, release with `m`.
    assert_eq!(encode_mouse(&down, 4, 2, P::PressRelease, E::Sgr).unwrap(), b"\x1b[<0;5;3M");
    assert_eq!(encode_mouse(&up, 4, 2, P::PressRelease, E::Sgr).unwrap(), b"\x1b[<0;5;3m");
    assert_eq!(encode_mouse(&wheel, 0, 0, P::PressRelease, E::Sgr).unwrap(), b"\x1b[<65;1;1M");
    // Legacy: +32 offsets, release = button 3.
    assert_eq!(encode_mouse(&down, 0, 0, P::PressRelease, E::Default).unwrap(), b"\x1b[M\x20\x21\x21");
    assert_eq!(encode_mouse(&up, 0, 0, P::PressRelease, E::Default).unwrap(), b"\x1b[M\x23\x21\x21");
    assert_eq!(encode_mouse(&down, 300, 0, P::PressRelease, E::Default), None);
    // Modes filter what's reported.
    assert_eq!(encode_mouse(&up, 0, 0, P::Press, E::Sgr), None);
    assert_eq!(encode_mouse(&drag, 0, 0, P::PressRelease, E::Sgr), None);
    assert_eq!(encode_mouse(&drag, 0, 0, P::ButtonMotion, E::Sgr).unwrap(), b"\x1b[<32;1;1M");
    assert_eq!(encode_mouse(&moved, 0, 0, P::ButtonMotion, E::Sgr), None);
    assert_eq!(encode_mouse(&down, 0, 0, P::None, E::Sgr), None);
    // Modifiers: ctrl+shift.
    let mut cs = down;
    cs.modifiers = M::CONTROL | M::SHIFT;
    assert_eq!(encode_mouse(&cs, 0, 0, P::PressRelease, E::Sgr).unwrap(), b"\x1b[<20;1;1M");
}

#[test]
fn wheel_over_pane_goes_to_agent_only_when_it_asked() {
    let mut u = ui(Role::Host);
    // 4-row pane at rows 0..4; agent has no mouse mode yet.
    let p = parser(4, 10, b"hi");
    render(&mut u, p.screen(), 10, 4 + BAR_ROWS);
    assert_eq!(u.handle_mouse(mouse(MouseEventKind::ScrollUp, 2, 1)), None);
    // Agent enables SGR button-motion tracking.
    let p = parser(4, 10, b"\x1b[?1002h\x1b[?1006h");
    render(&mut u, p.screen(), 10, 4 + BAR_ROWS);
    assert_eq!(
        u.handle_mouse(mouse(MouseEventKind::ScrollUp, 2, 1)),
        Some(UiAction::PtyInput(b"\x1b[<64;3;2M".to_vec()))
    );
    // A drag that starts in the pane keeps going to the agent (clamped).
    u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 1));
    assert_eq!(
        u.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 1, 9)),
        Some(UiAction::PtyInput(b"\x1b[<32;2;4M".to_vec()))
    );
    // Guests never drive the agent.
    let mut g = ui(Role::Guest);
    render(&mut g, p.screen(), 10, 4 + BAR_ROWS);
    assert_eq!(g.handle_mouse(mouse(MouseEventKind::ScrollUp, 2, 1)), None);
}


#[test]
fn drag_selects_and_copies_once() {
    let mut u = ui(Role::Host);
    let p = parser(4, 20, b"hello world\r\nsecond line");
    render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    // Agent has no mouse mode: select "world" .. "sec" across two rows.
    assert_eq!(u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 6, 0)), None);
    u.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 2, 1));
    u.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 2, 1));
    let d = render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    assert_eq!(u.take_copied().as_deref(), Some("world\nsec"));
    assert!(d.buf[(6, 0)].modifier.contains(Modifier::REVERSED));
    assert!(!d.buf[(5, 0)].modifier.contains(Modifier::REVERSED));
    // Redraws don't copy again; a key clears the highlight.
    render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    assert_eq!(u.take_copied(), None);
    u.handle_key(ctrl(']'));
    let d = render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    assert!(!d.buf[(6, 0)].modifier.contains(Modifier::REVERSED));
    // A plain click selects nothing.
    u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 3, 0));
    u.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 3, 0));
    render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    assert_eq!(u.take_copied(), None);
}

#[test]
fn click_moves_host_focus() {
    let mut u = ui(Role::Host);
    let p = parser(4, 20, b"");
    render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    // The bar (past the chip) focuses the chat; the pane focuses the pane.
    u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 4));
    assert_eq!(u.focus, Focus::Chat);
    u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 1));
    assert_eq!(u.focus, Focus::Pane);
    // The chip switches.
    u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 4));
    assert_eq!(u.focus, Focus::Chat);
    render(&mut u, p.screen(), 20, 4 + BAR_ROWS);
    u.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 4));
    assert_eq!(u.focus, Focus::Pane);
}

#[test]
fn invite_shows_and_copies_the_join_command() {
    let mut u = ui(Role::Host);
    let p = parser(4, 80, b"");
    // No invite yet: Ctrl-\ does nothing (and never reaches the agent).
    assert_eq!(u.handle_key(ctrl('\\')), None);
    assert!(!u.invite_shown());
    u.set_invite("corohabc".into(), "K7QM-3XPD".into());
    u.handle_key(ctrl('\\'));
    assert!(u.invite_shown());
    let d = render(&mut u, p.screen(), 80, 4 + BAR_ROWS);
    let bar = row_text(&d.buf, 4);
    assert!(bar.contains("ticket corohabc") && bar.contains("code K7QM-3XPD") && bar.contains("c copy"), "{bar:?}");
    // `c` copies instead of reaching the agent, and hides the invite.
    assert_eq!(u.handle_key(key(KeyCode::Char('c'))), None);
    assert_eq!(u.take_copied().as_deref(), Some("coroh join corohabc K7QM-3XPD"));
    assert!(!u.invite_shown());
    let d = render(&mut u, p.screen(), 80, 4 + BAR_ROWS);
    assert!(row_text(&d.buf, 4).contains("copied"));
    // Esc hides it too; a rotated code shows the new one.
    u.set_invite("corohabc".into(), "NEW0-CODE".into());
    u.handle_key(ctrl('\\'));
    let d = render(&mut u, p.screen(), 80, 4 + BAR_ROWS);
    assert!(row_text(&d.buf, 4).contains("NEW0-CODE"));
    assert_eq!(u.handle_key(key(KeyCode::Esc)), None);
    assert!(!u.invite_shown());
    // Once hidden, `c` goes to the agent again.
    assert_eq!(u.handle_key(key(KeyCode::Char('c'))), Some(UiAction::PtyInput(b"c".to_vec())));
}

#[test]
fn notices_pop_over_the_pane_and_expire() {
    let mut u = ui(Role::Guest);
    let p = parser(6, 60, b"");
    u.notice("join code is now K7QM-3XPD".into());
    u.notice("2 in room: alice, bob".into());
    assert!(u.has_timers());
    let d = render(&mut u, p.screen(), 60, 6 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    assert!(rows.iter().any(|r| r.contains("join code is now K7QM-3XPD")), "{rows:?}");
    assert!(rows.iter().any(|r| r.contains("only you see this")));
    // The bar row is untouched by the pop-over.
    assert!(rows[6].starts_with(" coroh "));
    assert!(!u.expire(std::time::Instant::now()));
    assert!(u.expire(std::time::Instant::now() + NOTICE_SECS));
    let d = render(&mut u, p.screen(), 60, 6 + BAR_ROWS);
    assert!(!all_rows(&d.buf).iter().any(|r| r.contains("join code")));
    // Esc in the chat dismisses them early.
    u.notice("x".into());
    u.handle_key(key(KeyCode::Esc));
    assert!(!u.has_timers());
}

#[test]
fn ctrl_c_clears_then_double_tap_quits() {
    let mut u = ui(Role::Guest);
    typed(&mut u, "hello");
    assert_eq!(u.handle_key(ctrl('c')), None);
    assert_eq!(u.input(), "");
    assert!(!u.quit_armed());
    // Empty: first Ctrl-C arms and shows the prompt, second quits.
    assert_eq!(u.handle_key(ctrl('c')), None);
    assert!(u.quit_armed());
    let p = parser(4, 40, b"");
    let d = render(&mut u, p.screen(), 40, 4 + BAR_ROWS);
    assert!(all_rows(&d.buf).iter().any(|r| r.contains("press Ctrl-C again to quit")));
    assert_eq!(u.handle_key(ctrl('c')), Some(UiAction::Quit));
    // Another key disarms.
    u.handle_key(ctrl('c'));
    typed(&mut u, "x");
    u.handle_key(ctrl('c')); // clears "x"
    assert_eq!(u.handle_key(ctrl('c')), None);
    // Expiry disarms after QUIT_CONFIRM.
    assert!(!u.expire(std::time::Instant::now()));
    assert!(u.expire(std::time::Instant::now() + QUIT_CONFIRM));
    assert!(!u.quit_armed());
    assert_eq!(u.handle_key(ctrl('c')), None);
}

#[test]
fn ctrl_c_in_pane_goes_to_agent() {
    let mut u = ui(Role::Host);
    assert_eq!(u.handle_key(ctrl('c')), Some(UiAction::PtyInput(vec![3])));
    assert!(!u.quit_armed());
}

#[test]
fn guest_hides_agent_prompt_box() {
    // 7x20: transcript, rule, "❯ " input (2 lines), rule, footer.
    let rule = "─".repeat(20);
    let bytes = format!(
        "hello\r\n● reply\r\n{rule}❯ some input\r\n  line two\r\n{rule}  ? for shortcuts\x1b[4;3H"
    );
    let p = parser(7, 20, bytes.as_bytes());
    assert_eq!(find_prompt_box(p.screen()), Some((2, 5)));

    let mut g = ui(Role::Guest);
    // Pane = 20x7: rows keep their places; the box's rows are blank, in the
    // terminal's own background (no letterbox gray).
    let d = render(&mut g, p.screen(), 20, 8);
    let rows = all_rows(&d.buf);
    assert!(rows[0].starts_with("hello") && rows[6].starts_with("  ? for shortcuts"), "{rows:?}");
    for y in 2..=5u16 {
        assert_eq!(row_text(&d.buf, y).trim(), "", "row {y}");
        for x in 0..20 {
            assert_eq!(d.buf[(x, y)].bg, Color::Reset, "({x},{y})");
        }
    }

    // Pane smaller than the grid, cursor inside the box → clip keeps the
    // footer in view (bottom row), the box's last row blank above it.
    let d = render(&mut g, p.screen(), 20, 3);
    assert_eq!(row_text(&d.buf, 1).trim_end(), "  ? for shortcuts");
    assert_eq!(row_text(&d.buf, 0).trim(), "");

    // Host shows it; `/promptbox` toggles it for the guest, locally.
    let mut h = ui(Role::Host);
    assert!(all_rows(&render(&mut h, p.screen(), 20, 8).buf).join("").contains('❯'));
    typed(&mut g, "/promptbox");
    assert_eq!(g.handle_key(key(KeyCode::Enter)), None);
    assert!(!g.hide_prompt_box());
    g.dismiss_notices();
    let d = render(&mut g, p.screen(), 20, 8);
    assert!(all_rows(&d.buf).join("").contains('❯'));

    // A lone rule (markdown hr) or rules without a ❯ row aren't a box.
    let p = parser(5, 20, format!("a\r\n{rule}b\r\n{rule}").as_bytes());
    assert_eq!(find_prompt_box(p.screen()), None);
}

#[test]
fn forwarded_mouse_rows_keep_their_places_around_the_hidden_box() {
    // Host hiding the box (opt-in): rows don't move, so a click maps 1:1;
    // a click on a blanked row reaches nothing.
    let rule = "─".repeat(20);
    let bytes = format!("a\r\n{rule}❯ x\r\n{rule}footer\x1b[?1000h\x1b[?1006h");
    let p = parser(5, 20, bytes.as_bytes());
    let mut h = ui(Role::Host);
    h.set_hide_prompt_box(true);
    render(&mut h, p.screen(), 20, 5 + BAR_ROWS);
    let got = h.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 4));
    assert_eq!(got, Some(UiAction::PtyInput(b"\x1b[<0;1;5M".to_vec())));
    assert_eq!(h.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 2)), None);
}

#[test]
fn prompt_box_found_when_a_long_draft_scrolls() {
    // Claude Code scrolls a long draft: the top border carries "↑ N more"
    // and the visible lines (here blank) have no ❯.
    let rule = "─".repeat(30);
    let up = format!("─── ↑ 5 more {}", "─".repeat(17));
    let bytes = format!("done\r\n{up}\r\n\r\n\r\n{rule}  footer");
    let p = parser(6, 30, bytes.as_bytes());
    assert_eq!(find_prompt_box(p.screen()), Some((1, 4)));

    // Scrolled the other way: the label is on the bottom border.
    let down = format!("─── ↓ 2 more {}", "─".repeat(17));
    let bytes = format!("done\r\n{rule}  middle line\r\n{down}  footer");
    let p = parser(5, 30, bytes.as_bytes());
    assert_eq!(find_prompt_box(p.screen()), Some((1, 3)));

    // Text before the dashes isn't a rule; an unrelated labelled rule pair
    // without ❯ or a scroll label isn't a box.
    let titled = format!("─── notes {}", "─".repeat(20));
    let bytes = format!("x ─────────────────────────────\r\n{titled}\r\nbody\r\n{rule}");
    let p = parser(4, 30, bytes.as_bytes());
    assert_eq!(find_prompt_box(p.screen()), None);

    // The guest's pane drops the scrolled box too.
    let bytes = format!("done\r\n{up}\r\n  secret draft\r\n\r\n{rule}  footer");
    let p = parser(6, 30, bytes.as_bytes());
    let mut g = ui(Role::Guest);
    let d = render(&mut g, p.screen(), 30, 7);
    let text = all_rows(&d.buf).join("\n");
    assert!(!text.contains("secret draft") && !text.contains("more"), "{text}");
    assert!(text.contains("done") && text.contains("footer"));
}
