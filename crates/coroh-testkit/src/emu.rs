//! The terminal that stands in for the user's: [`Vt100`], the `vt100` crate
//! answering only what a classic terminal answers (DA1 as a VT100, cursor
//! position reports). [`Emulator`] is the seam for another backend; the
//! libghostty-vt one and the slow/silent terminals went with the old
//! terminal-sharing design (commit 89485ba).

use std::fmt;
use std::time::Duration;

/// Terminal modes a well-behaved program restores when it exits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    pub alt_screen: bool,
    pub mouse_tracking: bool,
    pub bracketed_paste: bool,
    pub cursor_visible: bool,
    /// Kitty keyboard flags pushed (always false on vt100).
    pub kitty_keyboard: bool,
}

pub trait Emulator {
    fn name(&self) -> &'static str;
    /// Bytes from the program.
    fn feed(&mut self, bytes: &[u8]);
    /// Replies the terminal owes the program (query answers), drained.
    fn take_replies(&mut self) -> Vec<u8>;
    fn resize(&mut self, cols: u16, rows: u16);
    fn size(&self) -> (u16, u16);
    /// The visible screen, one string per row (`size().1` of them), trailing
    /// blanks trimmed.
    fn rows(&self) -> Vec<String>;
    /// (row, col), zero-based.
    fn cursor(&self) -> (u16, u16);
    fn modes(&self) -> Modes;
    /// Extra environment for programs run "inside" this terminal.
    fn env(&self) -> Vec<(&'static str, &'static str)>;
    /// How long query answers take to reach the program (the link's round
    /// trip). [`crate::Term`] holds replies back this long.
    fn reply_delay(&self) -> Duration {
        Duration::ZERO
    }
}

/// A backend constructor, for [`Term::spawn`](crate::Term::spawn).
pub type Make = fn(u16, u16) -> Box<dyn Emulator>;

/// [`Vt100`] as a [`Make`].
pub fn vt100(cols: u16, rows: u16) -> Box<dyn Emulator> {
    Box::new(Vt100::new(cols, rows))
}

/// The screen at one moment, for assertions and failure dumps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub backend: &'static str,
    pub rows: Vec<String>,
    pub cursor: (u16, u16),
    pub modes: Modes,
}

impl Screen {
    pub fn contains(&self, needle: &str) -> bool {
        self.rows.iter().any(|r| r.contains(needle))
    }
    /// Row index of the first row containing `needle`.
    pub fn find(&self, needle: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.contains(needle))
    }
    pub fn text(&self) -> String {
        self.rows.join("\n")
    }
    /// Where `needle` first starts: (row, column), zero-based, the column
    /// counted in characters (one cell each, which holds for ASCII and
    /// box-drawing text; a wide character before it shifts it left).
    pub fn locate(&self, needle: &str) -> Option<(u16, u16)> {
        self.rows.iter().enumerate().find_map(|(r, row)| {
            let at = row.find(needle)?;
            Some((r as u16, row[..at].chars().count() as u16))
        })
    }
}

impl fmt::Display for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let w = self.rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
        writeln!(f, "[{}] cursor={:?} {:?}", self.backend, self.cursor, self.modes)?;
        writeln!(f, "   ┌{}┐", "─".repeat(w))?;
        for (i, r) in self.rows.iter().enumerate() {
            let pad = w - r.chars().count();
            writeln!(f, "{i:>3}│{r}{}│", " ".repeat(pad))?;
        }
        write!(f, "   └{}┘", "─".repeat(w))
    }
}

// ---------------------------------------------------------------- vt100

/// `vt100` plus the replies a VT100-class terminal gives: DA1 and DSR 6
/// (cursor position). Everything else goes unanswered, as on an old
/// terminal.
pub struct Vt100 {
    parser: vt100::Parser,
    /// Bytes held back because they may start a query split across reads.
    pending: Vec<u8>,
    replies: Vec<u8>,
}

/// (query, is-cursor-report). DA1 forms reply `ESC[?1;2c` (VT100 + AVO).
const VT100_QUERIES: &[(&[u8], bool)] = &[(b"\x1b[c", false), (b"\x1b[0c", false), (b"\x1b[6n", true)];

impl Vt100 {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self { parser: vt100::Parser::new(rows, cols, 0), pending: Vec::new(), replies: Vec::new() }
    }
}

impl Emulator for Vt100 {
    fn name(&self) -> &'static str {
        "vt100"
    }

    fn feed(&mut self, bytes: &[u8]) {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(bytes);
        let mut start = 0;
        let mut i = 0;
        while i < buf.len() {
            if buf[i] != 0x1b {
                i += 1;
                continue;
            }
            let rest = &buf[i..];
            if let Some((q, cpr)) = VT100_QUERIES.iter().find(|(q, _)| rest.starts_with(q)) {
                self.parser.process(&buf[start..i + q.len()]);
                if *cpr {
                    let (r, c) = self.parser.screen().cursor_position();
                    self.replies.extend_from_slice(format!("\x1b[{};{}R", r + 1, c + 1).as_bytes());
                } else {
                    self.replies.extend_from_slice(b"\x1b[?1;2c");
                }
                i += q.len();
                start = i;
                continue;
            }
            // A query may be cut off at the end of this read: hold it back.
            if VT100_QUERIES.iter().any(|(q, _)| q.len() > rest.len() && q.starts_with(rest)) {
                self.parser.process(&buf[start..i]);
                self.pending = rest.to_vec();
                return;
            }
            i += 1;
        }
        self.parser.process(&buf[start..]);
    }

    fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.screen_mut().set_size(rows, cols);
    }

    fn size(&self) -> (u16, u16) {
        let (r, c) = self.parser.screen().size();
        (c, r)
    }

    fn rows(&self) -> Vec<String> {
        let (_, cols) = self.parser.screen().size();
        self.parser.screen().rows(0, cols).map(|r| r.trim_end().to_owned()).collect()
    }

    fn cursor(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    fn modes(&self) -> Modes {
        let s = self.parser.screen();
        Modes {
            alt_screen: s.alternate_screen(),
            mouse_tracking: s.mouse_protocol_mode() != vt100::MouseProtocolMode::None,
            bracketed_paste: s.bracketed_paste(),
            cursor_visible: !s.hide_cursor(),
            kitty_keyboard: false,
        }
    }

    fn env(&self) -> Vec<(&'static str, &'static str)> {
        vec![("TERM", "xterm-256color")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt100_answers_da1_and_cpr_even_split_across_reads() {
        let mut e = Vt100::new(20, 5);
        e.feed(b"ab\x1b[");
        assert!(e.take_replies().is_empty());
        e.feed(b"6n\x1b");
        assert_eq!(e.take_replies(), b"\x1b[1;3R");
        e.feed(b"[c");
        assert_eq!(e.take_replies(), b"\x1b[?1;2c");
        assert_eq!(e.rows()[0], "ab");
    }

    #[test]
    fn vt100_ignores_kitty_query() {
        let mut e = Vt100::new(20, 5);
        e.feed(b"\x1b[?u");
        assert!(e.take_replies().is_empty());
    }

    #[test]
    fn locate_counts_characters() {
        let s = Screen { backend: "t", rows: vec!["abc".into(), "│ ─ label".into()], cursor: (0, 0), modes: Modes::default() };
        assert_eq!(s.locate("label"), Some((1, 4)));
        assert_eq!(s.locate("bc"), Some((0, 1)));
        assert_eq!(s.locate("nope"), None);
    }

    #[test]
    fn vt100_tracks_screen_and_modes() {
        let mut e = vt100(10, 4);
        e.feed(b"hello\r\n\x1b[2;4Hx\x1b[?1049h\x1b[?2004h");
        assert_eq!(e.rows().len(), 4);
        assert!(e.modes().alt_screen && e.modes().bracketed_paste);
        e.feed(b"\x1b[?1049l");
        assert_eq!(e.rows()[..2], ["hello".to_owned(), "   x".to_owned()]);
    }
}
