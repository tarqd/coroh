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

/// A guest typing in the bar: render it on a screen too short for its box.
fn bar_guest() -> ChatUi {
    ChatUi::new(Role::Guest)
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
    // One bar row; the chip says where Enter goes (the agent, focused).
    assert!(rows[4].starts_with(" claude ^] "), "{:?}", rows[4]);
    assert!(rows[4].contains("^\\ invite") && !rows[4].contains("quit"), "{:?}", rows[4]);
    assert!(!rows[4].contains("PANE"));
    assert_eq!(u.pane_area(), Some(Rect::new(0, 0, 40, 4)));
    // Host starts in Pane focus: cursor at mirrored position (row 1, col 5).
    assert_eq!(u.focus(), Focus::Pane);
    assert_eq!(d.cursor, Some(Position::new(5, 1)));

    // Chat focus: the chip flips; the host types in coroh's own box over the
    // pane (no Claude rules here: it sits above the 2 assumed footer rows,
    // pushed down so it keeps a text row).
    u.handle_key(ctrl(']'));
    let d = render(&mut u, p.screen(), 40, 4 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    assert!(rows[4].starts_with(" coroh ^]  no guests"), "{:?}", rows[4]);
    assert!(rows[0].starts_with("────"), "{rows:?}");
    assert!(rows[1].starts_with("❯ chat with the room · ^] back to Claude"), "{rows:?}");
    assert!(rows[2].starts_with("────"), "{rows:?}");
    assert_eq!(d.cursor, Some(Position::new(2, 1)));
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

    // No quit key: Ctrl-Q is nothing in chat, and the agent's in the pane.
    assert_eq!(u.handle_key(ctrl('q')), None);
    u.handle_key(ctrl(']'));
    assert_eq!(u.handle_key(ctrl('q')), Some(UiAction::PtyInput(vec![0x11])));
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
fn guest_always_chat_and_ctrl_bracket_picks_the_recipient() {
    let mut u = ui(Role::Guest);
    assert_eq!(u.focus(), Focus::Chat);
    u.set_focus(Focus::Pane);
    assert_eq!(u.focus(), Focus::Chat);
    typed(&mut u, "yo");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::SendLine("yo".into())));

    // Ctrl-] (or Ctrl-5): Enter now addresses the agent.
    assert_eq!(u.handle_key(ctrl(']')), None);
    assert!(u.sends_to_agent());
    assert_eq!(u.focus(), Focus::Chat);
    typed(&mut u, "run the tests");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::Ask("run the tests".into())));
    // A typed @claude is dropped (the wire says who it's for); a room
    // command stays a room line.
    typed(&mut u, "@Claude hi");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::Ask("hi".into())));
    typed(&mut u, "/who");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::SendLine("/who".into())));
    // "@claudex" isn't the agent's name.
    typed(&mut u, "@claudex x");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::Ask("@claudex x".into())));
    // A bare @claude asks nothing.
    typed(&mut u, "@claude ");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), None);
    // In room mode, @claude is the shortcut to ask the agent.
    u.handle_key(ctrl('5'));
    u.handle_key(ctrl(']'));
    assert!(!u.sends_to_agent());
    typed(&mut u, "@claude quick one");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::Ask("quick one".into())));
    u.handle_key(ctrl(']'));
    // Ctrl-5 too: on to watching the host's box, then back to the room.
    u.handle_key(ctrl('5'));
    assert!(u.watching() && !u.sends_to_agent());
    u.handle_key(ctrl(']'));
    assert!(!u.watching() && !u.sends_to_agent());
    // Leaving is Ctrl-C twice.
    assert_eq!(u.handle_key(ctrl('c')), None);
    assert_eq!(u.handle_key(ctrl('c')), Some(UiAction::Quit));
}

#[test]
fn input_line_editing_and_cursor() {
    let mut u = bar_guest();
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
    // No room for its box (1-row screen): the bar is the input; cursor
    // after " coroh ^]  > ellé!" (row 9).
    assert_eq!(d.cursor, Some(Position::new(11 + 2 + 5, 9)));
    assert!(row_text(&d.buf, 9).starts_with(" coroh ^]  > ellé!"), "{:?}", row_text(&d.buf, 9));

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
    // Chat: goes into the input; line breaks kept (CRLF/CR → LF), tabs →
    // spaces, other control chars dropped.
    u.handle_key(ctrl(']'));
    assert_eq!(u.handle_paste("one\r\ntwo\rthree\tx\x1b".into()), None);
    assert_eq!(u.input(), "one\ntwo\nthree x");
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
    let mut u = bar_guest();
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

    // The input starts after the chip (" coroh ^] " + a space = 11 cols);
    // avail = 69 - 2 (prompt) - 1 = 66 cols before the cursor.
    assert_eq!(c.x, 11 + 2 + 66);
    // Mid-line cursor: still the rightmost scroll position that fits.
    for _ in 0..10 {
        u.handle_key(key(KeyCode::Left));
    }
    let d = render(&mut u, p.screen(), 80, 10);
    assert_eq!(d.cursor.unwrap().x, 11 + 2 + 66);
}

#[test]
fn input_hscroll_matches_wide_chars() {
    let mut u = bar_guest();
    // 12 wide chars (24 cols) into a 30-col bar: 30 - 11 (chip) = 19 cols,
    // 19 - 2 (prompt) - 1 = 16 cols before the cursor.
    typed(&mut u, &"界".repeat(12));
    let p = parser(1, 30, b"");
    let d = render(&mut u, p.screen(), 30, 10);
    // 8 wide chars (16 cols) fit before the cursor.
    assert_eq!(d.cursor, Some(Position::new(11 + 2 + 16, 9)));
    assert_eq!(row_text(&d.buf, 9).matches('界').count(), 8);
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
                        // Opens the invite box.
                        u.set_invite("corohticket".into(), Some("ABCD-1234".into()));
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
fn notices_pop_over_the_pane_and_expire() {
    let mut u = ui(Role::Guest);
    let p = parser(12, 60, b"");
    u.notice("join code is now K7QM-3XPD".into());
    u.notice("2 in room: alice, bob".into());
    assert!(u.has_timers());
    let d = render(&mut u, p.screen(), 60, 12 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    assert!(rows.iter().any(|r| r.contains("join code is now K7QM-3XPD")), "{rows:?}");
    assert!(rows.iter().any(|r| r.contains("only you see this")));
    // The bar row is untouched by the pop-over, and so is the guest's box
    // (rows 7-9 with no rule on screen: FOOTER_ROWS above the bottom).
    assert!(rows[12].starts_with(" coroh "));
    let box_top = rows.iter().position(|r| r.starts_with("❯ ")).unwrap() - 1;
    assert!(rows[..box_top].iter().any(|r| r.contains("only you see this")));
    assert!(!rows[box_top..].iter().any(|r| r.contains("join code")));
    assert!(!u.expire(std::time::Instant::now()));
    assert!(u.expire(std::time::Instant::now() + NOTICE_SECS));
    let d = render(&mut u, p.screen(), 60, 12 + BAR_ROWS);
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
    let p = parser(10, 40, b"");
    let d = render(&mut u, p.screen(), 40, 10 + BAR_ROWS);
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
    // Pane = 20x7: rows keep their places. The host's box (rows 2-5) is
    // blanked, in the terminal's own background (no letterbox gray), and the
    // guest's own box sits on its bottom rule (rows 3-5).
    let d = render(&mut g, p.screen(), 20, 8);
    let rows = all_rows(&d.buf);
    assert!(rows[0].starts_with("hello") && rows[6].starts_with("  ? for shortcuts"), "{rows:?}");
    assert_eq!(rows[2].trim(), "");
    for x in 0..20 {
        assert_eq!(d.buf[(x, 2)].bg, Color::Reset, "({x},2)");
    }
    assert!(rows[3].starts_with("────") && rows[4].starts_with("❯ ") && rows[5].starts_with("────"), "{rows:?}");
    assert!(!rows.join("").contains("some input") && !rows.join("").contains("line two"));

    // Pane smaller than the grid → the guest's view keeps the bottom: its
    // box's bottom rule, then the footer.
    let d = render(&mut g, p.screen(), 20, 3);
    assert_eq!(row_text(&d.buf, 1).trim_end(), "  ? for shortcuts");
    assert!(row_text(&d.buf, 0).starts_with("────"));

    // Host (agent focused) shows it. A guest's Ctrl-] cycles room →
    // @claude → watching the host's box (its own put away) → room.
    let mut h = ui(Role::Host);
    assert!(all_rows(&render(&mut h, p.screen(), 20, 8).buf).join("").contains("some input"));
    typed(&mut g, "draft");
    g.handle_key(ctrl(']'));
    assert!(g.sends_to_agent() && !g.watching());
    g.handle_key(ctrl(']'));
    assert!(g.watching());
    let d = render(&mut g, p.screen(), 20, 8);
    let rows = all_rows(&d.buf);
    assert!(rows[2].starts_with("────") && rows[3].starts_with("❯ some input") && rows[4].starts_with("  line two"), "{rows:?}");
    assert!(!rows.join("").contains("draft") && rows[7].starts_with(" host ^] "), "{rows:?}");
    // Watching: typing goes nowhere (the draft waits), no input cursor.
    assert_eq!(g.handle_key(key(KeyCode::Char('x'))), None);
    assert_eq!(g.handle_paste("y".into()), None);
    g.handle_key(ctrl(']'));
    assert!(!g.watching() && !g.sends_to_agent());
    assert_eq!(g.input(), "draft");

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

/// A Claude Code screen `rows` tall: transcript, the prompt box (rules + `❯`
/// + the host's draft), then a status line and a mode line.
fn claude_screen(rows: u16, cols: u16, draft: &str) -> vt100::Parser {
    let rule = "─".repeat(usize::from(cols));
    let mut out = String::from("\x1b[1;1H● earlier reply");
    let box_top = rows - 5;
    out.push_str(&format!("\x1b[{};1H{rule}", box_top + 1));
    out.push_str(&format!("\x1b[{};1H❯ {draft}", box_top + 2));
    out.push_str(&format!("\x1b[{};1H{rule}", box_top + 3));
    out.push_str(&format!("\x1b[{};1H  status line", box_top + 4));
    out.push_str(&format!("\x1b[{};1H  ⏵⏵ auto mode on\x1b[{};3H", box_top + 5, box_top + 2));
    parser(rows, cols, out.as_bytes())
}

#[test]
fn guest_types_in_its_own_box_where_claudes_is() {
    let p = claude_screen(24, 40, "host's private draft");
    let mut g = ui(Role::Guest);
    typed(&mut g, "hello room");
    let d = render(&mut g, p.screen(), 40, 24 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    // Same rows as Claude's box: top rule 19, "❯ " line 20, bottom rule 21.
    assert!(rows[19].starts_with("────────"), "{:?}", rows[19]);
    assert!(rows[20].starts_with("❯ hello room"), "{:?}", rows[20]);
    assert!(rows[21].starts_with("────"));
    // The footer under it and the transcript above stay; the draft is gone.
    assert!(rows[22].contains("status line") && rows[23].contains("auto mode on"));
    assert!(rows[0].contains("earlier reply"));
    assert!(!rows.join("").contains("private draft"));
    // The cursor is in our box, after the text.
    assert_eq!(d.cursor, Some(Position::new(2 + 10, 20)));
    // The bar is status + keys, not an input; its chip says where Enter goes.
    assert!(rows[24].starts_with(" coroh ^]  no one else here"), "{:?}", rows[24]);
    assert_eq!(d.buf[(2, 24)].bg, CHIP_COROH);
    assert_eq!(d.buf[(0, 20)].fg, CHIP_COROH);

    // Agent mode: the chip turns orange and says claude; the ❯ follows.
    g.handle_key(ctrl(']'));
    let d = render(&mut g, p.screen(), 40, 24 + BAR_ROWS);
    assert!(row_text(&d.buf, 24).starts_with(" claude ^] "));
    assert_eq!(d.buf[(2, 24)].bg, CHIP_CLAUDE);
    assert_eq!(d.buf[(0, 20)].fg, CHIP_CLAUDE);
    assert!(row_text(&d.buf, 19).starts_with("────────"));
}

#[test]
fn guest_box_grows_upward_to_claudes_cap_then_scrolls() {
    // 24 rows → Claude's cap is 7 text rows. Text width = 40 - 2 - 1 = 37.
    assert_eq!(prompt_box_cap(24), 7);
    assert_eq!(prompt_box_cap(40), 15);
    assert_eq!(prompt_box_cap(60), 25);
    let p = claude_screen(24, 40, "");
    let mut g = ui(Role::Guest);
    g.handle_paste("x".repeat(37 * 3));
    let rows = all_rows(&render(&mut g, p.screen(), 40, 24 + BAR_ROWS).buf);
    // 3 text rows: top rule moves up to 17; the bottom rule stays at 21.
    assert!(rows[17].starts_with("────") && rows[16].trim().is_empty(), "{rows:#?}");
    assert!(rows[18].starts_with("❯ x") && rows[20].starts_with("  x"));
    assert!(rows[21].starts_with("────") && rows[22].contains("status line"));

    // 10 rows of text: capped at 7, scrolled to the cursor's end.
    g.handle_paste("y".repeat(37 * 7));
    let d = render(&mut g, p.screen(), 40, 24 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    assert!(rows[13].starts_with("─── ↑ 3 more ───"), "{:?}", rows[13]);
    assert!(rows[14].starts_with("  ") && rows[20].starts_with("  y"));
    assert_eq!(d.cursor.map(|c| c.y), Some(20));
    // Home: the window follows the cursor back to the top.
    g.handle_key(key(KeyCode::Home));
    let d = render(&mut g, p.screen(), 40, 24 + BAR_ROWS);
    assert!(row_text(&d.buf, 14).starts_with("❯ x"));
    assert_eq!(d.cursor, Some(Position::new(2, 14)));
}

#[test]
fn guest_box_without_claudes_rules_sits_above_the_footer_rows() {
    // No prompt box on screen (another agent, or mid-redraw).
    let p = parser(10, 30, b"just output");
    let mut g = ui(Role::Guest);
    let rows = all_rows(&render(&mut g, p.screen(), 30, 10 + BAR_ROWS).buf);
    // Bottom rule FOOTER_ROWS above the last row (row 7), box rows 5-7.
    assert!(rows[5].starts_with("───") && rows[6].starts_with("❯ ") && rows[7].starts_with("───"), "{rows:#?}");
    assert!(rows[6].contains("chat with the room"));
}

#[test]
fn multiline_input_shift_enter_and_arrows() {
    let mut g = ui(Role::Guest);
    typed(&mut g, "first");
    // Shift-Enter, Alt-Enter (ESC CR) and Ctrl-J: a new line, nothing sent.
    assert_eq!(g.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)), None);
    typed(&mut g, "second line");
    assert_eq!(g.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)), None);
    typed(&mut g, "3");
    assert_eq!(g.handle_key(ctrl('j')), None);
    typed(&mut g, "four");
    assert_eq!(g.input(), "first\nsecond line\n3\nfour");

    // ↑/↓ walk lines at the same column (clamped to the line's length).
    g.handle_key(key(KeyCode::Up)); // "3", col 1 (its end)
    g.handle_key(key(KeyCode::Up)); // "second line", col 1
    typed(&mut g, "!");
    assert_eq!(g.input(), "first\ns!econd line\n3\nfour");
    g.handle_key(key(KeyCode::Down)); // "3", col 1
    g.handle_key(key(KeyCode::Down)); // "four", col 1
    g.handle_key(key(KeyCode::End));
    typed(&mut g, "?");
    assert_eq!(g.input(), "first\ns!econd line\n3\nfour?");
    // Past the last line, ↓ goes to history (none newer: clears), ↑ recalls.
    let draft = g.input().to_string();

    // The box shows one row per line, under Claude's footer-less bottom.
    let p = claude_screen(24, 40, "");
    let d = render(&mut g, p.screen(), 40, 24 + BAR_ROWS);
    let rows = all_rows(&d.buf);
    let at = rows.iter().position(|r| r.starts_with("❯ first")).expect("box");
    assert!(rows[at + 1].starts_with("  s!econd line") && rows[at + 2].starts_with("  3") && rows[at + 3].starts_with("  four?"), "{rows:?}");
    assert_eq!(d.cursor, Some(Position::new(7, at as u16 + 3)));

    // Enter sends all of it; ↑ on an empty input recalls it.
    assert_eq!(g.handle_key(key(KeyCode::Enter)), Some(UiAction::SendLine(draft.clone())));
    g.handle_key(key(KeyCode::Up));
    assert_eq!(g.input(), draft);

    // In the bar (no room for the box), a line break shows as ↵.
    let mut b = bar_guest();
    b.handle_paste("a\nb".into());
    let d = render(&mut b, parser(1, 30, b"").screen(), 30, 4 + BAR_ROWS);
    assert!(row_text(&d.buf, 4).contains("> a↵b"), "{:?}", row_text(&d.buf, 4));
}

#[test]
fn typing_is_announced_and_shown_where_drafts_are_hidden() {
    use std::time::{Duration as D, Instant};
    let host_id = EndpointId([9; 32]);
    let alice = EndpointId([1; 32]);
    let members = vec![
        Member { peer: host_id, identity: coroh_proto::IdentityId(host_id.0), kind: coroh_proto::Kind::Person, name: "tarq".into(), role: Role::Host },
        Member { peer: alice, identity: coroh_proto::IdentityId(alice.0), kind: coroh_proto::Kind::Person, name: "alice".into(), role: Role::Guest },
    ];

    // Outbound: the first key announces, Ctrl-] re-announces the new mode,
    // clearing goes idle, and so does a pause.
    let mut g = ui(Role::Guest);
    assert_eq!(g.take_typing(), None);
    typed(&mut g, "h");
    assert_eq!(g.take_typing(), Some(Typing::Room));
    typed(&mut g, "i");
    assert_eq!(g.take_typing(), None, "no refresh on every key");
    g.handle_key(ctrl(']'));
    assert_eq!(g.take_typing(), Some(Typing::Agent));
    assert!(g.has_timers());
    g.expire(Instant::now() + D::from_secs(5));
    assert_eq!(g.take_typing(), Some(Typing::Idle));
    typed(&mut g, "!");
    assert_eq!(g.take_typing(), Some(Typing::Agent));
    assert_eq!(g.handle_key(key(KeyCode::Enter)), Some(UiAction::Ask("hi!".into())));
    assert_eq!(g.take_typing(), Some(Typing::Idle));

    // The host typing into the agent's pane is drafting for the agent;
    // Enter ends it.
    let mut h = ui(Role::Host);
    h.handle_key(key(KeyCode::Char('x')));
    assert_eq!(h.take_typing(), Some(Typing::Agent));
    h.handle_key(key(KeyCode::Enter));
    assert_eq!(h.take_typing(), Some(Typing::Idle));

    // Inbound, shown in the bar. A guest hides the host's prompt box, so
    // the host typing to Claude shows; watching it, it doesn't (it's on screen).
    let p = claude_screen(24, 60, "");
    let mut g = ui(Role::Guest);
    g.set_presence(members.clone());
    g.set_typing(host_id, "tarq".into(), Typing::Agent);
    let bar = |g: &mut ChatUi| row_text(&render(g, p.screen(), 60, 24 + BAR_ROWS).buf, 24);
    let d = render(&mut g, p.screen(), 60, 24 + BAR_ROWS);
    let b = row_text(&d.buf, 24);
    assert!(b.contains("tarq is typing…"), "{b:?}");
    // The name's color says for whom: orange for Claude, yellow for the room.
    let x = b.find("tarq").unwrap() as u16;
    assert_eq!(d.buf[(x, 24)].fg, CHIP_CLAUDE);
    g.handle_key(ctrl(']'));
    g.handle_key(ctrl(']'));
    assert!(g.watching());
    assert!(!bar(&mut g).contains("typing"), "{:?}", bar(&mut g));
    g.set_typing(alice, "alice".into(), Typing::Room);
    let d = render(&mut g, p.screen(), 60, 24 + BAR_ROWS);
    let b = row_text(&d.buf, 24);
    assert!(b.contains("alice is typing…"), "{b:?}");
    assert_eq!(d.buf[(b.find("alice").unwrap() as u16, 24)].fg, Color::Yellow);

    // The host sees every guest; two at once; idle, leaving or silence clear.
    let mut h = ui(Role::Host);
    h.set_presence(members.clone());
    h.set_typing(alice, "alice".into(), Typing::Room);
    h.set_typing(EndpointId([2; 32]), "bob".into(), Typing::Agent);
    assert!(bar(&mut h).contains("alice and bob are typing…"), "{:?}", bar(&mut h));
    h.set_presence(members.clone()); // bob isn't a member: dropped
    assert!(bar(&mut h).contains("alice is typing…"));
    h.set_typing(alice, "alice".into(), Typing::Idle);
    assert!(!bar(&mut h).contains("typing"));
    h.set_typing(alice, "al\x1b[2Jice".into(), Typing::Room);
    let b = bar(&mut h);
    assert!(b.contains("ice is typing…") && !b.contains('\x1b'), "{b:?}");
    assert!(h.expire(Instant::now() + D::from_secs(7)));
    assert!(!bar(&mut h).contains("typing"));
}

#[test]
fn invite_box_opens_on_start_copies_and_closes() {
    let mut u = ui(Role::Host);
    u.set_presence(vec![Member { peer: EndpointId([9; 32]), identity: coroh_proto::IdentityId(EndpointId([9; 32]).0), kind: coroh_proto::Kind::Person, name: "tarq".into(), role: Role::Host }]);
    // No invite yet: Ctrl-\ does nothing (and never reaches the agent).
    assert_eq!(u.handle_key(ctrl('\\')), None);
    assert!(!u.invite_shown());
    // The first invite (hosting started) opens the box straight away, even
    // over a startup question: it's modal, so that question just waits.
    let ticket = "coroh".to_string() + &"a".repeat(58);
    u.set_invite(ticket.clone(), Some("K7QM-3XPD".into()));
    assert!(u.invite_shown());
    let p = claude_screen(24, 80, "");
    let rows = |u: &mut ChatUi| all_rows(&render(u, p.screen(), 80, 24 + BAR_ROWS).buf);
    let r = rows(&mut u);
    assert!(u.invite_shown());
    let all = r.join("\n");
    // The whole command, never cut: wrapped between words, so the code
    // stays whole.
    let trimmed: Vec<&str> = r.iter().map(|l| l.trim()).collect();
    assert!(["coroh join", ticket.as_str(), "K7QM-3XPD"].iter().all(|w| trimmed.contains(w)), "{all}");
    assert!(all.contains("join code K7QM-3XPD") && all.contains("c copy   esc close"), "{all}");
    // The bar stays the bar.
    assert!(r[24].starts_with(" claude ^]  no guests") && r[24].contains("^\\ invite"), "{:?}", r[24]);
    // Everything but the box sits on a scrim, the bar included; the box
    // keeps the terminal's own background.
    let faded = |u: &mut ChatUi| {
        let buf = render(u, p.screen(), 80, 24 + BAR_ROWS).buf;
        let scrim = |x: u16, y: u16| buf[(x, y)].bg == SCRIM_BG && buf[(x, y)].fg == SCRIM_FG;
        (scrim(0, 0), scrim(1, 24), scrim(40, 12))
    };
    assert_eq!(faded(&mut u), (true, true, false));

    // Modal: other keys, Ctrl-] and pastes go nowhere; `c` copies and closes.
    assert_eq!(u.handle_key(key(KeyCode::Char('x'))), None);
    assert_eq!(u.handle_key(key(KeyCode::Enter)), None);
    assert_eq!(u.handle_key(ctrl(']')), None);
    assert_eq!(u.focus(), Focus::Pane);
    assert_eq!(u.handle_paste("hi".into()), None);
    assert!(u.invite_shown());
    assert_eq!(u.handle_key(key(KeyCode::Char('c'))), None);
    assert_eq!(u.take_copied(), Some(format!("coroh join {ticket} K7QM-3XPD")));
    assert!(!u.invite_shown());
    assert!(!faded(&mut u).0);
    assert!(rows(&mut u)[24].contains("copied"));
    assert_eq!(u.handle_key(key(KeyCode::Char('c'))), Some(UiAction::PtyInput(b"c".to_vec())));

    // A rotated code updates it without reopening; Ctrl-\ reopens, Esc or
    // Ctrl-\ closes.
    u.set_invite(ticket.clone(), Some("NEW0-CODE".into()));
    assert!(!u.invite_shown());
    u.handle_key(ctrl('\\'));
    assert!(rows(&mut u).join("").contains("NEW0-CODE"));
    assert_eq!(u.handle_key(key(KeyCode::Esc)), None);
    assert!(!u.invite_shown());
    u.handle_key(ctrl('\\'));
    u.handle_key(ctrl('\\'));
    assert!(!u.invite_shown());
    // The host's /invite in chat opens the card instead of reaching the room.
    u.handle_key(ctrl(']'));
    typed(&mut u, "/invite");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), None);
    assert!(u.invite_shown());
    u.handle_key(key(KeyCode::Esc));
    u.handle_key(ctrl(']'));
    // And so does /invite from Claude (through the bridge).
    u.show_invite();
    assert!(u.invite_shown());
    u.handle_key(key(KeyCode::Esc));
    // Ctrl-C closes it too (and doesn't reach the agent).
    u.handle_key(ctrl('\\'));
    assert_eq!(u.handle_key(ctrl('c')), None);
    assert!(!u.invite_shown());
    assert_eq!(u.handle_key(key(KeyCode::Esc)), Some(UiAction::PtyInput(b"\x1b".to_vec())));

    // Narrow: the command wraps inside the box.
    u.handle_key(ctrl('\\'));
    let r = all_rows(&render(&mut u, p.screen(), 40, 24 + BAR_ROWS).buf);
    let joined: String = r.iter().map(|l| l.trim_matches(|c: char| c == ' ' || c == '│')).collect();
    assert!(joined.contains(&format!("coroh join{ticket}NEW0-CODE")), "{r:#?}");
    // No room for a box: it takes the bar instead.
    let bar = row_text(&render(&mut u, parser(4, 80, b"").screen(), 80, 4 + BAR_ROWS).buf, 4);
    assert!(bar.contains("code NEW0-CODE") && bar.contains("c copy invite"), "{bar:?}");
}

#[test]
fn the_bar_names_who_else_is_here() {
    let host_m = Member { peer: EndpointId([9; 32]), identity: coroh_proto::IdentityId(EndpointId([9; 32]).0), kind: coroh_proto::Kind::Person, name: "tarq".into(), role: Role::Host };
    let g = |b: u8, n: &str| Member { peer: EndpointId([b; 32]), identity: coroh_proto::IdentityId(EndpointId([b; 32]).0), kind: coroh_proto::Kind::Person, name: n.into(), role: Role::Guest };
    let p = parser(4, 80, b"");
    let mut h = ui(Role::Host);
    let bar = |u: &mut ChatUi| row_text(&render(u, p.screen(), 80, 4 + BAR_ROWS).buf, 4);
    h.set_presence(vec![host_m.clone()]);
    assert!(bar(&mut h).contains("no guests"));
    h.set_presence(vec![host_m.clone(), g(1, "alice")]);
    assert!(bar(&mut h).contains("with alice"));
    h.set_presence(vec![host_m.clone(), g(1, "a"), g(2, "b"), g(3, "c"), g(4, "d"), g(5, "e")]);
    assert!(bar(&mut h).contains("with a, b, c +2"), "{:?}", bar(&mut h));
    // A guest: everyone but itself.
    let mut u = ui(Role::Guest);
    u.set_me(EndpointId([1; 32]));
    u.set_presence(vec![host_m.clone(), g(1, "alice")]);
    assert!(bar(&mut u).contains("with tarq") && !bar(&mut u).contains("alice"), "{:?}", bar(&mut u));
}

#[test]
fn host_at_claude_from_chat_is_typed_into_claude() {
    let mut u = ui(Role::Host);
    u.handle_key(ctrl(']'));
    assert_eq!(u.focus(), Focus::Chat);
    // Claude's box is empty but for its dim placeholder; bracketed paste on.
    let empty = claude_screen(24, 60, "\x1b[2mTry \"refactor\"\x1b[0m\x1b[?2004h");
    render(&mut u, empty.screen(), 60, 24 + BAR_ROWS);
    typed(&mut u, "@claude fix it");
    u.handle_key(KeyEvent::new(KeyCode::Enter, M::SHIFT));
    typed(&mut u, "\x07and this");
    assert_eq!(
        u.handle_key(key(KeyCode::Enter)),
        Some(UiAction::PtyInput(b"\x1b[200~fix it\nand this\x1b[201~\r".to_vec()))
    );
    // Room chat stays room chat.
    typed(&mut u, "hi all");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::SendLine("hi all".into())));

    // A draft in Claude: it waits (the text stays) rather than landing in it.
    let draft = claude_screen(24, 60, "half typed\x1b[?2004h");
    let rows = |u: &mut ChatUi| all_rows(&render(u, draft.screen(), 60, 24 + BAR_ROWS).buf);
    rows(&mut u);
    typed(&mut u, "@claude go");
    assert_eq!(u.handle_key(key(KeyCode::Enter)), None);
    assert!(rows(&mut u)[24].contains("Claude has a draft"));
    // Without bracketed paste, breaks become spaces.
    let plain = claude_screen(24, 60, "");
    render(&mut u, plain.screen(), 60, 24 + BAR_ROWS);
    assert_eq!(u.handle_key(key(KeyCode::Enter)), Some(UiAction::PtyInput(b"go\r".to_vec())));
}

#[test]
fn approval_invite_admit_card_and_join_requests() {
    let mut u = ui(Role::Host);
    u.set_presence(vec![Member { peer: EndpointId([9; 32]), identity: coroh_proto::IdentityId(EndpointId([9; 32]).0), kind: coroh_proto::Kind::Person, name: "tarq".into(), role: Role::Host }]);
    // An approval room's invite is just the address, and says how people
    // get in.
    u.set_invite("corohticket".into(), None);
    let p = claude_screen(24, 80, "");
    let rows = |u: &mut ChatUi| all_rows(&render(u, p.screen(), 80, 24 + BAR_ROWS).buf);
    let all = rows(&mut u).join("\n");
    assert!(all.contains("coroh join corohticket") && !all.contains("join code"), "{all}");
    assert!(all.contains("press ^\\ and type the code their"), "{all}");
    u.handle_key(key(KeyCode::Char('c')));
    assert_eq!(u.take_copied(), Some("coroh join corohticket".into()));

    // Someone asks: the bar says so (never their code), keys stay Claude's.
    let req = |n: &str, b: u8| coroh_proto::JoinRequest { peer: EndpointId([b; 32]), identity: coroh_proto::IdentityId(EndpointId([b; 32]).0), kind: coroh_proto::Kind::Person, name: n.into(), known: false };
    u.set_requests(vec![req("alice", 1)]);
    let bar = rows(&mut u)[24].clone();
    assert!(bar.contains("alice is asking to join · ^\\ let in") && bar.matches("let in").count() == 1, "{bar:?}");
    assert_eq!(u.handle_key(key(KeyCode::Char('x'))), Some(UiAction::PtyInput(b"x".to_vec())));
    u.set_requests(vec![req("alice", 1), req("bob", 2)]);
    assert!(rows(&mut u)[24].contains("alice and bob are asking to join"));
    // A known peer (the host's own label) is marked.
    u.set_requests(vec![coroh_proto::JoinRequest { peer: EndpointId([3; 32]), identity: coroh_proto::IdentityId(EndpointId([3; 32]).0), kind: coroh_proto::Kind::Person, name: "carol".into(), known: true }]);
    assert!(rows(&mut u)[24].contains("carol ✓ is asking to join"));
    u.handle_key(ctrl('\\'));
    assert!(rows(&mut u).join("\n").contains("carol ✓ (known peer, "));
    u.handle_key(key(KeyCode::Esc));
    u.set_requests(vec![req("alice", 1), req("bob", 2)]);

    // Ctrl-\ opens the admit card (not the invite): who's waiting + a field.
    u.handle_key(ctrl('\\'));
    assert!(!u.invite_shown());
    let all = rows(&mut u).join("\n");
    assert!(all.contains("let someone in") && all.contains("alice (") && all.contains("bob ("), "{all}");
    assert!(all.contains("code  _ _ _ _"), "{all}");
    // Typing fills it (any case, dashes ignored); Backspace fixes; the 4th
    // symbol sends /admit.
    assert_eq!(u.handle_key(key(KeyCode::Char('k'))), None);
    assert_eq!(u.handle_key(key(KeyCode::Char('-'))), None);
    assert_eq!(u.handle_key(key(KeyCode::Char('x'))), None);
    u.handle_key(key(KeyCode::Backspace));
    assert!(rows(&mut u).join("\n").contains("code  K _ _ _"));
    u.handle_key(key(KeyCode::Char('7')));
    u.handle_key(key(KeyCode::Char('q')));
    assert_eq!(u.handle_key(key(KeyCode::Char('m'))), Some(UiAction::SendLine("/admit K7QM".into())));
    assert!(rows(&mut u).join("\n").contains("checking…"));
    // A code no one has: the room's answer shows in the card, field cleared.
    u.notice("no one waiting has code K7QM".into());
    let all = rows(&mut u).join("\n");
    assert!(all.contains("no one waiting has code K7QM") && all.contains("code  _ _ _ _"), "{all}");
    // A pasted code works too; alice leaving the list = admitted.
    assert_eq!(u.handle_paste("p4zt".into()), Some(UiAction::SendLine("/admit P4ZT".into())));
    u.set_requests(vec![req("bob", 2)]);
    let all = rows(&mut u).join("\n");
    assert!(all.contains("let alice in") && all.contains("let someone in") && !all.contains("alice ("), "{all}");
    // Esc: later (bob keeps waiting); the card closes by itself once no one is.
    u.handle_key(key(KeyCode::Esc));
    assert!(!rows(&mut u).join("\n").contains("let someone in"));
    u.handle_key(ctrl('\\'));
    u.set_requests(vec![]);
    let r = rows(&mut u);
    assert!(!r.join("\n").contains("let someone in") && !r[24].contains("asking"));
    // With no one waiting, Ctrl-\ is the invite again.
    u.handle_key(ctrl('\\'));
    assert!(u.invite_shown());
}

#[test]
fn presence_groups_instances_and_marks_bots() {
    use coroh_proto::{IdentityId, Kind};
    let mut u = ChatUi::new(Role::Host);
    let m = |b: u8, id: u8, n: &str, kind: Kind, role: Role| Member {
        peer: EndpointId([b; 32]),
        identity: IdentityId([id; 32]),
        kind,
        name: n.into(),
        role,
    };
    u.set_presence(vec![
        m(9, 9, "tarq", Kind::Person, Role::Host),
        m(1, 1, "ci", Kind::Bot, Role::Guest),
        m(2, 2, "alice", Kind::Person, Role::Guest),
        m(3, 1, "ci", Kind::Bot, Role::Guest),
        m(4, 1, "ci", Kind::Bot, Role::Guest),
    ]);
    assert_eq!(presence_names(&u), ["ci (bot) ×3", "alice"]);
}
