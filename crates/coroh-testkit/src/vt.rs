//! Byte-level checks on a program's raw output (a [`Term`](crate::Term)
//! transcript), for things a screen snapshot can't show.

/// Visible characters drawn on the alternate screen (a full-screen UI's
/// frames) outside synchronized-output blocks (`CSI ? 2026 h` … `l`). Terminals that support mode 2026
/// (Ghostty, kitty, WezTerm, iTerm2, …) show a block only once it's complete;
/// drawing outside one can show a half-painted frame (flicker, tearing).
/// Terminals without it ignore the mode, so wrapping costs nothing there.
pub fn unsynced_glyphs(out: &[u8]) -> usize {
    let (mut synced, mut alt) = (false, false);
    let mut n = 0;
    let mut i = 0;
    while i < out.len() {
        match out[i] {
            0x1b => {
                let (len, mode) = escape(&out[i..]);
                match mode {
                    Some(Mode::Sync(on)) => synced = on,
                    Some(Mode::Alt(on)) => alt = on,
                    None => {}
                }
                i += len;
            }
            b if b < 0x20 || b == 0x7f => i += 1,
            b => {
                // One glyph per UTF-8 lead byte.
                if alt && !synced && (b & 0xc0) != 0x80 {
                    n += 1;
                }
                i += 1;
            }
        }
    }
    n
}

enum Mode {
    Sync(bool),
    Alt(bool),
}

/// Length of the escape sequence at the start of `s` (which begins with
/// ESC), and the tracked mode it sets or resets, if any.
fn escape(s: &[u8]) -> (usize, Option<Mode>) {
    match s.get(1) {
        Some(b'[') => {
            let end = s[2..].iter().position(|b| (0x40..=0x7e).contains(b)).map_or(s.len(), |p| p + 3);
            let mode = match &s[..end] {
                b"\x1b[?2026h" => Some(Mode::Sync(true)),
                b"\x1b[?2026l" => Some(Mode::Sync(false)),
                b"\x1b[?1049h" => Some(Mode::Alt(true)),
                b"\x1b[?1049l" => Some(Mode::Alt(false)),
                _ => None,
            };
            (end, mode)
        }
        // OSC / DCS / APC / PM / SOS: to BEL or ST.
        Some(b']' | b'P' | b'_' | b'^' | b'X') => {
            let mut j = 2;
            while j < s.len() {
                if s[j] == 0x07 {
                    return (j + 1, None);
                }
                if s[j] == 0x1b && s.get(j + 1) == Some(&b'\\') {
                    return (j + 2, None);
                }
                j += 1;
            }
            (s.len(), None)
        }
        // ESC ( B and friends: three bytes.
        Some(b'(' | b')' | b'*' | b'+' | b'#' | b'%') => (3.min(s.len()), None),
        Some(_) => (2, None),
        None => (1, None),
    }
}

#[cfg(test)]
mod tests {
    use super::unsynced_glyphs;

    #[test]
    fn counts_only_glyphs_outside_sync_blocks() {
        const ALT: &str = "\x1b[?1049h";
        let f = |s: &str| unsynced_glyphs(format!("{ALT}{s}").as_bytes());
        assert_eq!(f("ab\x1b[1;1Hc"), 3);
        assert_eq!(f("\x1b[?2026hab\x1b[2Jc\x1b[?2026l"), 0);
        assert_eq!(f("\x1b[?2026h─\x1b[?2026l─x"), 2);
        assert_eq!(f("\x1b]52;c;Zm9v\x07\x1b(B\r\n"), 0);
        // Plain output before and after the full-screen UI doesn't count.
        assert_eq!(unsynced_glyphs(b"starting\r\n\x1b[?1049h\x1b[?2026hx\x1b[?2026l\x1b[?1049lbye"), 0);
    }
}
