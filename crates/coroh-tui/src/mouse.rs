//! Mouse: xterm mouse-report encoding (for forwarding to the agent) and the
//! drawer/pane text selection used for select-to-copy.

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect, style::Modifier};
use unicode_width::UnicodeWidthStr;
use vt100::{MouseProtocolEncoding as Enc, MouseProtocolMode as Mode};

/// Encode `ev` as the xterm mouse report a program in `mode`/`enc` expects,
/// at 0-based cell (`col`, `row`) of its grid. `None` when the mode doesn't
/// report this kind of event or the position can't be encoded.
pub fn encode_mouse(ev: &MouseEvent, col: u16, row: u16, mode: Mode, enc: Enc) -> Option<Vec<u8>> {
    use MouseEventKind as K;
    let button_code = |b: MouseButton| match b {
        MouseButton::Left => 0u32,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match ev.kind {
        K::Down(b) => (button_code(b), false),
        K::Up(b) => (button_code(b), true),
        K::Drag(b) => (button_code(b) + 32, false),
        K::Moved => (3 + 32, false),
        K::ScrollUp => (64, false),
        K::ScrollDown => (65, false),
        K::ScrollLeft => (66, false),
        K::ScrollRight => (67, false),
    };
    let reported = match mode {
        Mode::None => false,
        Mode::Press => !release && !matches!(ev.kind, K::Drag(_) | K::Moved),
        Mode::PressRelease => !matches!(ev.kind, K::Drag(_) | K::Moved),
        Mode::ButtonMotion => !matches!(ev.kind, K::Moved),
        Mode::AnyMotion => true,
    };
    if !reported {
        return None;
    }
    if mode != Mode::Press {
        // X10 (Press) mode reports no modifiers.
        if ev.modifiers.contains(KeyModifiers::SHIFT) {
            code += 4;
        }
        if ev.modifiers.contains(KeyModifiers::ALT) {
            code += 8;
        }
        if ev.modifiers.contains(KeyModifiers::CONTROL) {
            code += 16;
        }
    }
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    if enc == Enc::Sgr {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    // Legacy encodings can't say which button was released.
    if release {
        code = (code & !3) | 3;
    }
    let mut out = b"\x1b[M".to_vec();
    for v in [code, x, y] {
        let v = v + 32;
        match enc {
            Enc::Utf8 => out.extend_from_slice(char::from_u32(v)?.encode_utf8(&mut [0; 4]).as_bytes()),
            _ => out.push(u8::try_from(v).ok()?),
        }
    }
    Some(out)
}

/// A text selection in screen cells, clipped to the region it started in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub region: Rect,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    /// Mouse released: copy once, keep highlighting until cleared.
    pub done: bool,
    pub copied: bool,
}

impl Selection {
    pub fn new(region: Rect, x: u16, y: u16) -> Self {
        let p = clamp(region, x, y);
        Self { region, anchor: p, head: p, done: false, copied: false }
    }

    pub fn extend(&mut self, x: u16, y: u16) {
        self.head = clamp(self.region, x, y);
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// (start, end) in reading order, end inclusive.
    fn ordered(&self) -> ((u16, u16), (u16, u16)) {
        let key = |p: (u16, u16)| (p.1, p.0);
        if key(self.anchor) <= key(self.head) { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }

    /// Cells covered, row by row: (y, x_from, x_to inclusive).
    fn rows(&self) -> impl Iterator<Item = (u16, u16, u16)> {
        let ((sx, sy), (ex, ey)) = self.ordered();
        let r = self.region;
        (sy..=ey).map(move |y| {
            let from = if y == sy { sx } else { r.left() };
            let to = if y == ey { ex } else { r.right().saturating_sub(1) };
            (y, from, to)
        })
    }

    /// Text under the selection (trailing blanks trimmed per row).
    pub fn text(&self, buf: &Buffer) -> String {
        let area = buf.area;
        let mut lines = Vec::new();
        for (y, from, to) in self.rows() {
            let mut line = String::new();
            let mut x = from;
            while x <= to {
                let Some(cell) = buf.cell((x, y)).filter(|_| area.contains((x, y).into())) else { break };
                let sym = cell.symbol();
                line.push_str(if sym.is_empty() { " " } else { sym });
                // Skip the continuation cells of a wide character.
                x = x.saturating_add(sym.width().max(1) as u16);
            }
            lines.push(line.trim_end().to_string());
        }
        lines.join("\n")
    }

    /// Reverse-video the selected cells.
    pub fn highlight(&self, buf: &mut Buffer) {
        for (y, from, to) in self.rows() {
            for x in from..=to {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.modifier.toggle(Modifier::REVERSED);
                }
            }
        }
    }
}

fn clamp(r: Rect, x: u16, y: u16) -> (u16, u16) {
    (
        x.clamp(r.left(), r.right().saturating_sub(1).max(r.left())),
        y.clamp(r.top(), r.bottom().saturating_sub(1).max(r.top())),
    )
}
