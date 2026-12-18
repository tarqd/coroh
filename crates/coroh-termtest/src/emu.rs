//! Terminal emulators that stand in for the user's terminal.
//!
//! Two backends behind one trait:
//! - [`Vt100`]: the `vt100` crate, answering only what a classic terminal
//!   answers (DA1 as a VT100, cursor position reports). No kitty keyboard,
//!   no synchronized output: the "old terminal" baseline.
//! - [`Ghostty`] (feature `ghostty`): libghostty-vt, Ghostty's own terminal
//!   core, answering queries the way Ghostty does (kitty keyboard, modes,
//!   DA, sizes). The modern-terminal target.
//!
//! Tests run against every backend from [`all`].
//!
//! [`unresponsive`] adds terminals whose answers come late or never (serial
//! consoles, some multiplexer setups, slow SSH links): see [`Unresponsive`].

use std::fmt;
use std::time::Duration;

/// Terminal modes a well-behaved program restores when it exits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    pub alt_screen: bool,
    pub mouse_tracking: bool,
    pub bracketed_paste: bool,
    pub cursor_visible: bool,
    /// Kitty keyboard flags pushed (always false on backends without it).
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

/// A constructor for each available backend.
pub type Make = fn(u16, u16) -> Box<dyn Emulator>;

/// Every backend compiled in. With `COROH_E2E_REQUIRE_GHOSTTY=1` (CI), a
/// build without the `ghostty` feature panics instead of quietly testing
/// less.
pub fn all() -> Vec<(&'static str, Make)> {
    #[allow(unused_mut)]
    let mut v: Vec<(&'static str, Make)> = vec![("vt100", |c, r| Box::new(Vt100::new(c, r)))];
    #[cfg(feature = "ghostty")]
    v.push(("ghostty", |c, r| Box::new(Ghostty::new(c, r))));
    #[cfg(not(feature = "ghostty"))]
    if std::env::var_os("COROH_E2E_REQUIRE_GHOSTTY").is_some_and(|v| v == "1") {
        panic!("COROH_E2E_REQUIRE_GHOSTTY=1 but coroh-termtest was built without the `ghostty` feature");
    }
    v
}

/// Terminals that answer queries late or not at all, for the startup tests
/// only. Not in [`all`]: the only thing they change is query answers, which
/// matters at startup (and for late replies leaking in as keys), and every
/// other test would pay the delays for nothing. Each wraps the most capable
/// backend compiled in (libghostty-vt with `ghostty`, else vt100):
/// - `silent`: vt100 answering nothing at all (a serial console, a
///   multiplexer that swallows queries);
/// - `laggy`: answers 300 ms late (a slow SSH link);
/// - `late`: answers 2.5 s late, after crossterm's 2 s keyboard probe has
///   given up, so the answers arrive unasked-for.
pub fn unresponsive() -> Vec<(&'static str, Make)> {
    vec![
        ("silent", |c, r| Box::new(Unresponsive::new("silent", Box::new(Vt100::new(c, r)), None))),
        ("laggy", |c, r| Box::new(Unresponsive::new("laggy", best(c, r), Some(Duration::from_millis(300))))),
        ("late", |c, r| Box::new(Unresponsive::new("late", best(c, r), Some(Duration::from_millis(2500))))),
    ]
}

/// The most capable backend compiled in.
fn best(cols: u16, rows: u16) -> Box<dyn Emulator> {
    #[cfg(feature = "ghostty")]
    return Box::new(Ghostty::new(cols, rows));
    #[cfg(not(feature = "ghostty"))]
    Box::new(Vt100::new(cols, rows))
}

/// Another backend whose answers are delayed (`Some`) or dropped (`None`).
pub struct Unresponsive {
    name: &'static str,
    inner: Box<dyn Emulator>,
    delay: Option<Duration>,
}

impl Unresponsive {
    pub fn new(name: &'static str, inner: Box<dyn Emulator>, delay: Option<Duration>) -> Self {
        Self { name, inner, delay }
    }
}

impl Emulator for Unresponsive {
    fn name(&self) -> &'static str {
        self.name
    }
    fn feed(&mut self, bytes: &[u8]) {
        self.inner.feed(bytes);
    }
    fn take_replies(&mut self) -> Vec<u8> {
        let r = self.inner.take_replies();
        if self.delay.is_some() { r } else { Vec::new() }
    }
    fn resize(&mut self, cols: u16, rows: u16) {
        self.inner.resize(cols, rows);
    }
    fn size(&self) -> (u16, u16) {
        self.inner.size()
    }
    fn rows(&self) -> Vec<String> {
        self.inner.rows()
    }
    fn cursor(&self) -> (u16, u16) {
        self.inner.cursor()
    }
    fn modes(&self) -> Modes {
        self.inner.modes()
    }
    fn env(&self) -> Vec<(&'static str, &'static str)> {
        self.inner.env()
    }
    fn reply_delay(&self) -> Duration {
        self.delay.unwrap_or_default()
    }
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

    /// The rows with whatever varies between runs and versions blanked
    /// ([`crate::norm`]), for comparing screens. Cursor and modes are kept.
    pub fn normalized(&self) -> Screen {
        Screen { rows: self.rows.iter().map(|r| crate::norm::screen_row(r)).collect(), ..self.clone() }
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

// -------------------------------------------------------------- ghostty

#[cfg(feature = "ghostty")]
pub use ghostty::Ghostty;

#[cfg(feature = "ghostty")]
mod ghostty {
    use libghostty_vt::effect::{self, DeviceAttributes, OnDeviceAttributes, OnPtyWrite, OnSize, OnXtversion};
    use libghostty_vt::fmt::{Format, Formatter};
    use libghostty_vt::mode::Mode;
    use libghostty_vt::report::SizeReportSize;
    use libghostty_vt::screen::Screen as Active;
    use libghostty_vt::Terminal;

    use super::{Emulator, Modes};

    /// Nominal cell size in pixels (for size reports).
    const CELL: (u32, u32) = (8, 16);

    struct Handler {
        replies: Vec<u8>,
        cols: u16,
        rows: u16,
    }

    impl OnPtyWrite for Handler {
        fn on_pty_write(&mut self, _t: &Terminal<'_>, data: &[u8]) {
            self.replies.extend_from_slice(data);
        }
    }

    impl OnSize for Handler {
        fn on_size(&mut self, _t: &Terminal<'_>) -> Option<SizeReportSize> {
            Some(SizeReportSize { rows: self.rows, columns: self.cols, cell_width: CELL.0, cell_height: CELL.1 })
        }
    }

    impl OnDeviceAttributes for Handler {
        fn on_device_attributes(&mut self, _t: &Terminal<'_>) -> Option<DeviceAttributes> {
            // What Ghostty itself reports: VT220-class with ANSI color.
            Some(DeviceAttributes {
                primary: effect::PrimaryDeviceAttributes::new(
                    effect::ConformanceLevel::VT220,
                    &[effect::DeviceAttributeFeature::COLUMNS_132, effect::DeviceAttributeFeature::SELECTIVE_ERASE, effect::DeviceAttributeFeature::ANSI_COLOR],
                ),
                secondary: effect::SecondaryDeviceAttributes { device_type: effect::DeviceType::VT220, firmware_version: 1, rom_cartridge: 0 },
                tertiary: effect::TertiaryDeviceAttributes::default(),
            })
        }
    }

    impl OnXtversion for Handler {
        fn on_xtversion<'t>(&mut self, _t: &'t Terminal<'_>) -> Option<&'t [u8]> {
            Some(b"ghostty 1.3.0")
        }
    }

    /// libghostty-vt answering like Ghostty.
    pub struct Ghostty {
        term: Terminal<'static>,
    }

    impl Ghostty {
        pub fn new(cols: u16, rows: u16) -> Self {
            let mut term = Terminal::new(cols, rows).expect("ghostty terminal");
            term.set_scrollback_max_lines(Some(0)).expect("scrollback");
            term.resize(cols, rows, CELL.0, CELL.1).expect("resize");
            term.register_effects(Handler { replies: Vec::new(), cols, rows })
                .and_then(|e| e.with_on_pty_write())
                .and_then(|e| e.with_on_size())
                .and_then(|e| e.with_on_device_attributes())
                .and_then(|e| e.with_on_xtversion())
                .expect("ghostty effects");
            Self { term }
        }

        fn handler(&mut self) -> &mut Handler {
            self.term.effect_handler_mut::<Handler>().expect("handler")
        }
    }

    impl Emulator for Ghostty {
        fn name(&self) -> &'static str {
            "ghostty"
        }

        fn feed(&mut self, bytes: &[u8]) {
            self.term.vt_write(bytes);
        }

        fn take_replies(&mut self) -> Vec<u8> {
            std::mem::take(&mut self.handler().replies)
        }

        fn resize(&mut self, cols: u16, rows: u16) {
            self.term.resize(cols, rows, CELL.0, CELL.1).expect("resize");
            let h = self.handler();
            h.cols = cols;
            h.rows = rows;
        }

        fn size(&self) -> (u16, u16) {
            (self.term.cols().unwrap_or(0), self.term.rows().unwrap_or(0))
        }

        fn rows(&self) -> Vec<String> {
            let mut f = Formatter::new(&self.term).expect("formatter");
            f.set_format(Format::Plain).and_then(|f| f.set_trim(true)).and_then(|f| f.set_unwrap(false)).expect("formatter options");
            let mut out = Vec::new();
            // SAFETY: the terminal is not mutated while formatting.
            unsafe { f.format_write(&mut out) }.expect("format");
            let text = String::from_utf8_lossy(&out);
            let n = usize::from(self.size().1);
            let mut rows: Vec<String> = text.split('\n').map(|r| r.trim_end().to_owned()).collect();
            // Trimmed output drops trailing blank rows; anything beyond the
            // screen (scrollback) is not expected with scrollback 0.
            if rows.len() > n {
                rows.drain(..rows.len() - n);
            }
            rows.resize(n, String::new());
            rows
        }

        fn cursor(&self) -> (u16, u16) {
            (self.term.cursor_y().unwrap_or(0), self.term.cursor_x().unwrap_or(0))
        }

        fn modes(&self) -> Modes {
            let m = |mode| self.term.mode(mode).unwrap_or(false);
            Modes {
                alt_screen: matches!(self.term.active_screen(), Ok(Active::Alternate)),
                mouse_tracking: self.term.is_mouse_tracking().unwrap_or(false),
                bracketed_paste: m(Mode::BRACKETED_PASTE),
                cursor_visible: self.term.is_cursor_visible().unwrap_or(true),
                kitty_keyboard: self.term.kitty_keyboard_flags().is_ok_and(|f| !f.is_empty()),
            }
        }

        fn env(&self) -> Vec<(&'static str, &'static str)> {
            // Ghostty's own TERM (xterm-ghostty) needs its terminfo, which CI
            // machines lack; Ghostty's shell integration falls back the same
            // way. TERM_PROGRAM is how programs (Claude Code too) spot it.
            vec![("TERM", "xterm-256color"), ("TERM_PROGRAM", "ghostty"), ("COLORTERM", "truecolor")]
        }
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
    fn backends_agree_on_basic_screen() {
        for (name, make) in all() {
            let mut e = make(10, 4);
            e.feed(b"hello\r\n\x1b[2;4Hx\x1b[?1049h\x1b[?2004h");
            let rows = e.rows();
            assert_eq!(rows.len(), 4, "{name}");
            assert!(e.modes().alt_screen && e.modes().bracketed_paste, "{name}");
            e.feed(b"\x1b[?1049l");
            assert_eq!(e.rows()[..2], ["hello".to_owned(), "   x".to_owned()], "{name}");
        }
    }

    #[test]
    fn unresponsive_drops_or_delays_replies() {
        for (name, make) in unresponsive() {
            let mut e = make(20, 5);
            e.feed(b"x\x1b[c");
            let replies = e.take_replies();
            assert_eq!(e.rows()[0], "x", "{name}");
            if name == "silent" {
                assert!(replies.is_empty() && e.reply_delay().is_zero(), "{name}");
            } else {
                assert!(!replies.is_empty() && !e.reply_delay().is_zero(), "{name}");
            }
        }
    }

    #[cfg(feature = "ghostty")]
    #[test]
    fn ghostty_answers_kitty_keyboard_query() {
        let mut e = Ghostty::new(20, 5);
        e.feed(b"\x1b[?u");
        assert_eq!(e.take_replies(), b"\x1b[?0u");
        e.feed(b"\x1b[>1u");
        assert!(e.modes().kitty_keyboard);
    }
}
