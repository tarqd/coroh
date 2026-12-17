//! Key → PTY byte encoding (xterm conventions) for Pane focus.
//!
//! Reserved for the UI and therefore **never delivered to the agent**:
//! `Ctrl-]` (focus toggle), `Ctrl-\` (collapse), `Ctrl-Q` (quit). Those are
//! filtered by [`crate::ChatUi::handle_key`] before this encoder runs; the
//! encoder itself is a pure mapping and will happily encode them.
//!
//! Enter: plain → `\r` (submit); Shift+Enter and Alt+Enter → `\x1b\r`
//! (newline in Claude Code and most line editors).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

const ESC: u8 = 0x1b;

/// Encode a key event as the bytes an xterm-compatible terminal would send.
///
/// `app_cursor` is DECCKM (`vt100::Screen::application_cursor`): when set,
/// unmodified arrows / Home / End use SS3 (`\x1bOA`) instead of CSI.
///
/// Returns `None` for keys with no sensible encoding (e.g. media keys).
/// Does not look at `key.kind`; the caller filters releases.
pub fn key_to_bytes(key: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let m = key.modifiers;
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let alt = m.contains(KeyModifiers::ALT);
    let shift = m.contains(KeyModifiers::SHIFT);
    // xterm modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
    let mod_param = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);

    // CSI/SS3 "letter" keys (arrows, Home, End, F1-F4).
    let letter_key = |final_byte: u8, ss3_default: bool| -> Vec<u8> {
        if mod_param > 1 {
            format!("\x1b[1;{mod_param}{}", final_byte as char).into_bytes()
        } else if ss3_default {
            vec![ESC, b'O', final_byte]
        } else {
            vec![ESC, b'[', final_byte]
        }
    };
    // CSI n ~ keys (Insert, Delete, PgUp, PgDn, F5+).
    let tilde_key = |n: u8| -> Vec<u8> {
        if mod_param > 1 {
            format!("\x1b[{n};{mod_param}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };

    let bytes = match key.code {
        KeyCode::Char(c) => {
            let mut out = Vec::with_capacity(5);
            if alt {
                out.push(ESC);
            }
            if ctrl {
                out.push(ctrl_byte(c)?);
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            out
        }
        // Shift/Alt+Enter → ESC CR, which Claude Code (and most TUIs) read
        // as "insert newline"; plain Enter → CR (submit).
        KeyCode::Enter => alt_prefixed(alt || shift, b"\r"),
        KeyCode::Tab => alt_prefixed(alt, b"\t"),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => {
            if ctrl {
                alt_prefixed(alt, b"\x08")
            } else {
                alt_prefixed(alt, b"\x7f")
            }
        }
        KeyCode::Esc => alt_prefixed(alt, b"\x1b"),
        KeyCode::Up => letter_key(b'A', app_cursor),
        KeyCode::Down => letter_key(b'B', app_cursor),
        KeyCode::Right => letter_key(b'C', app_cursor),
        KeyCode::Left => letter_key(b'D', app_cursor),
        KeyCode::Home => letter_key(b'H', app_cursor),
        KeyCode::End => letter_key(b'F', app_cursor),
        KeyCode::Insert => tilde_key(2),
        KeyCode::Delete => tilde_key(3),
        KeyCode::PageUp => tilde_key(5),
        KeyCode::PageDown => tilde_key(6),
        KeyCode::F(n @ 1..=4) => letter_key(b'P' + (n - 1), true),
        KeyCode::F(n) => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return None,
            };
            tilde_key(code)
        }
        _ => return None,
    };
    Some(bytes)
}

fn alt_prefixed(alt: bool, s: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    if alt {
        v.push(ESC);
    }
    v.extend_from_slice(s);
    v
}

/// Ctrl-<c> → C0 control byte, following xterm.
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        ' ' | '@' | '2' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}
