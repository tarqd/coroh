//! coroh-tui: the composed client view (DESIGN.md "The shape").
//!
//! ```text
//! ┌ agent pane: mirrored screen (ScreenMirror), letterboxed ┐
//! │   … the room's chat shows in the agent's transcript …    │
//! │                              ┌ notices (this user only)  │
//! └ bar: [coroh ^]] 2 online · ^\ invite · ^Q quit           ┘
//! ```
//!
//! The room's chat is drawn by the coroh mod *inside* Claude Code's
//! transcript (rows the model never reads), so guests read it in the
//! mirrored pane. This crate draws only the pane and one bar row.
//!
//! **Rendering + key mapping only, no IO.** The integration layer owns the
//! terminal (crossterm raw mode / alternate screen), the event loop, and the
//! network; it calls [`draw`] every frame and [`ChatUi::handle_key`] for each
//! key event, then executes the returned [`UiAction`].
//!
//! ## Contract
//! - The agent pane renders a `vt100::Screen` (from
//!   `coroh_mirror::ScreenMirror::screen`) at the PTY's fixed grid. If the
//!   area is smaller, clip (top-left anchored, keep the cursor row visible);
//!   if larger, letterbox. Never ask for a resize — except via
//!   [`ChatUi::pane_area`] which reports the pane size so the **host** may
//!   size the PTY to it.
//! - The bar is one row. Its left chip names where `Ctrl-]` goes (host): the
//!   chip reads `coroh ^]` while the agent has the keys, `claude ^]` while the
//!   bar's chat input has them. Guests always type in the bar.
//! - Host keys: `Ctrl-]` switch focus; `Ctrl-\` show/hide the invite (the
//!   ticket and join code), and while it shows `c` copies `coroh join <ticket> <code>`
//!   (via [`ChatUi::take_copied`]) and `Esc` hides it; `Ctrl-Q` quit (any
//!   focus). In the chat input: Enter → `UiAction::SendLine`, Up/Down
//!   history, Ctrl-C clears the input, then on an empty input arms quit for
//!   [`QUIT_CONFIRM`] (a second Ctrl-C quits), Esc dismisses notices.
//! - Notices (room replies to `/help`, `/who`, join-code changes …) are for
//!   this user alone: they pop over the pane's bottom-right for
//!   [`NOTICE_SECS`] and are never part of the mirrored screen.
//! - Mouse ([`ChatUi::handle_mouse`]): over the pane, the host's agent gets
//!   xterm mouse reports when it enabled mouse tracking; otherwise (and for
//!   guests) left-drag selects text, copied on release via
//!   [`ChatUi::take_copied`]. Clicking the pane or the bar moves the host's
//!   focus there; clicking the chip switches it.
//! - Guests hide the agent's own prompt box (Claude Code's `─` rule / `❯` /
//!   `─` rule block, found by [`find_prompt_box`]): those rows are drawn
//!   blank in place, in the terminal's own background. Best effort, screen-scraped; no
//!   match → nothing hidden. `/promptbox` (local, never sent) toggles it.
//! - Key → PTY byte encoding (Pane focus) lives in `keys`.
//!
//! ## Implementation notes
//! - The pane is drawn with tui-term's `PseudoTerminal` (through a small
//!   row-map adapter for the clip and the hidden prompt box); its painted cursor is disabled —
//!   the *real* terminal cursor is placed by [`draw`] (in the input when
//!   Chat-focused, at the mirrored cursor when Pane-focused and visible).
//! - Reserved keys never reach the agent: `Ctrl-]`, `Ctrl-\`, `Ctrl-Q`.
//!   (Legacy terminals report `Ctrl-]`/`Ctrl-\` as `Ctrl-5`/`Ctrl-4`; both
//!   spellings are recognised.)
//! - All remote text (names, notices) is sanitised: control chars are
//!   replaced so peers can't inject escape sequences into our terminal.
//! - Pane-focus pastes drop every control char except `\t` and newlines
//!   (C0, DEL and C1 alike), so a paste can never carry `ESC` — in
//!   particular it can't end a bracketed paste early.

mod keys;
mod mouse;

pub use keys::key_to_bytes;
pub use mouse::encode_mouse;
use mouse::Selection;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use coroh_proto::{GridSize, Member, Role, Summon};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Padding, Paragraph},
};
use tui_term::widget::{Cursor, PseudoTerminal};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Rows the bar takes below the pane.
pub const BAR_ROWS: u16 = 1;

/// Background of pane cells outside the PTY grid (letterbox).
pub const LETTERBOX_BG: Color = Color::Indexed(234);

/// Max chars in the chat input line; longer pastes are truncated.
pub const MAX_INPUT_CHARS: usize = 4000;
/// How long an empty-input Ctrl-C stays armed for a second Ctrl-C to quit.
pub const QUIT_CONFIRM: Duration = Duration::from_secs(2);
/// How long notices stay up after the last one arrived.
pub const NOTICE_SECS: Duration = Duration::from_secs(8);
/// How long a bar flash ("copied …") shows.
const FLASH: Duration = Duration::from_secs(2);
/// Max notice lines kept for the pop-over.
const MAX_NOTICES: usize = 12;
/// Max input-history entries.
const MAX_HISTORY: usize = 100;

const CHIP_CLAUDE: Color = Color::Indexed(173);
const CHIP_COROH: Color = Color::Cyan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// The agent's terminal has the keys (host only).
    Pane,
    /// The bar's chat input has the keys.
    Chat,
}

/// What the integration layer should do after a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    /// Send a chat line (host: to the room as HostLine; guest: GuestMsg::Chat).
    SendLine(String),
    /// Host only: bytes for the PTY.
    PtyInput(Vec<u8>),
    Quit,
}

/// Who gets the rest of a mouse drag (decided on button-down).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    None,
    /// Forwarded to the agent (it asked for mouse reports).
    Pane,
    /// Our own select-to-copy.
    Select,
}

/// Local view state. Owned by the integration layer.
pub struct ChatUi {
    role: Role,
    focus: Focus,

    members: Vec<Member>,
    summon: Summon,
    locked: bool,
    conn_status: String,

    input: Vec<char>,
    cursor: usize,
    history: Vec<String>,
    history_pos: Option<usize>,

    notices: VecDeque<String>,
    notices_until: Option<Instant>,
    /// Ticket and current join code (host).
    invite: Option<(String, String)>,
    invite_shown: bool,
    flash: Option<(String, Instant)>,
    /// Ctrl-C on an empty chat input armed quit until this instant.
    quit_armed: Option<Instant>,

    // Cached from the last draw.
    pane_area: Option<Rect>,
    /// Where the PTY grid is drawn inside `pane_area`, and how many grid rows
    /// are scrolled off above it.
    pane_grid: Option<Rect>,
    /// Source row of each drawn pane row (the clip); `None` = blanked (the
    /// hidden prompt box).
    pane_rows: Vec<Option<u16>>,
    /// Hide the agent's own prompt box (see [`find_prompt_box`]) in the pane.
    /// Default on for guests, who can't type into it; `/promptbox` toggles.
    hide_prompt_box: bool,
    bar_area: Option<Rect>,
    chip_area: Option<Rect>,
    app_cursor: bool,
    bracketed_paste: bool,
    mouse_mode: vt100::MouseProtocolMode,
    mouse_enc: vt100::MouseProtocolEncoding,

    drag: Drag,
    selection: Option<Selection>,
    /// Text waiting for [`ChatUi::take_copied`].
    copied: Option<String>,
}

impl ChatUi {
    pub fn new(role: Role) -> Self {
        Self {
            role,
            focus: match role {
                Role::Host => Focus::Pane,
                Role::Guest => Focus::Chat,
            },
            members: Vec::new(),
            summon: Summon::Auto,
            locked: false,
            conn_status: String::new(),
            input: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            history_pos: None,
            notices: VecDeque::new(),
            notices_until: None,
            invite: None,
            invite_shown: false,
            flash: None,
            quit_armed: None,
            pane_area: None,
            pane_grid: None,
            pane_rows: Vec::new(),
            hide_prompt_box: role == Role::Guest,
            bar_area: None,
            chip_area: None,
            app_cursor: false,
            bracketed_paste: false,
            mouse_mode: vt100::MouseProtocolMode::None,
            mouse_enc: vt100::MouseProtocolEncoding::Default,
            drag: Drag::None,
            selection: None,
            copied: None,
        }
    }

    // --- model updates (integration layer calls these) ---

    pub fn set_presence(&mut self, members: Vec<Member>) {
        self.members = members;
    }

    /// A notice for this user alone: pops over the pane for [`NOTICE_SECS`].
    pub fn notice(&mut self, text: String) {
        self.notices.push_back(text);
        while self.notices.len() > MAX_NOTICES {
            self.notices.pop_front();
        }
        self.notices_until = Some(Instant::now() + NOTICE_SECS);
    }

    /// Hide the notices now.
    pub fn dismiss_notices(&mut self) {
        self.notices.clear();
        self.notices_until = None;
    }

    pub fn set_room_state(&mut self, summon: Summon, locked: bool) {
        self.summon = summon;
        self.locked = locked;
    }
    pub fn set_connection_status(&mut self, text: String) {
        self.conn_status = text;
    }

    /// The host's ticket and current join code, for the invite (`Ctrl-\`).
    pub fn set_invite(&mut self, ticket: String, code: String) {
        self.invite = Some((ticket, code));
    }

    // --- view state ---

    /// Set focus. Ignored for guests (always `Chat`).
    pub fn set_focus(&mut self, focus: Focus) {
        if self.role == Role::Host {
            self.focus = focus;
        }
    }
    pub fn focus(&self) -> Focus {
        self.focus
    }
    /// Current input line contents.
    pub fn input(&self) -> String {
        self.input.iter().collect()
    }
    /// The agent-pane rect computed by the last [`draw`] (for host PTY sizing).
    pub fn pane_area(&self) -> Option<Rect> {
        self.pane_area
    }
    /// Whether the invite (ticket + join code) is showing in the bar.
    pub fn invite_shown(&self) -> bool {
        self.invite_shown
    }

    /// Whether something on screen goes away by itself (quit prompt,
    /// notices, a flash): the integration layer keeps ticking [`expire`]
    /// while this is true.
    ///
    /// [`expire`]: Self::expire
    pub fn has_timers(&self) -> bool {
        self.quit_armed.is_some() || self.notices_until.is_some() || self.flash.is_some()
    }

    /// Drop what has timed out by `now`. Returns true if the view changed.
    pub fn expire(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if self.quit_armed.is_some_and(|t| now >= t) {
            self.quit_armed = None;
            changed = true;
        }
        if self.notices_until.is_some_and(|t| now >= t) {
            self.dismiss_notices();
            changed = true;
        }
        if self.flash.as_ref().is_some_and(|(_, t)| now >= *t) {
            self.flash = None;
            changed = true;
        }
        changed
    }

    /// Whether a "Ctrl-C again to quit" prompt is showing.
    pub fn quit_armed(&self) -> bool {
        self.quit_armed.is_some()
    }

    /// Text to put on the clipboard (a selection, or the invite), once.
    pub fn take_copied(&mut self) -> Option<String> {
        self.copied.take()
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), Instant::now() + FLASH));
    }

    // --- input ---

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return None;
        }
        if self.selection.is_some_and(|s| s.done) {
            self.selection = None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && let KeyCode::Char(c) = key.code {
            match c {
                'q' | 'Q' => return Some(UiAction::Quit),
                ']' | '5' => {
                    if self.role == Role::Host {
                        self.toggle_focus();
                    }
                    return None;
                }
                '\\' | '4' => {
                    if self.invite.is_some() {
                        self.invite_shown = !self.invite_shown;
                    }
                    return None;
                }
                _ => {}
            }
        }
        // The invite takes `c` (copy) and Esc (hide) while it shows.
        if self.invite_shown && !ctrl {
            match key.code {
                KeyCode::Char('c' | 'C') => {
                    if let Some((ticket, code)) = &self.invite {
                        self.copied = Some(format!("coroh join {ticket} {code}"));
                    }
                    self.invite_shown = false;
                    self.flash("copied: coroh join <ticket> <code>");
                    return None;
                }
                KeyCode::Esc => {
                    self.invite_shown = false;
                    return None;
                }
                _ => {}
            }
        }
        // Ctrl-C in the chat: clear the input; on an empty input, arm quit
        // (a second Ctrl-C within QUIT_CONFIRM quits). Any other key disarms.
        // In the pane, Ctrl-C goes to the agent as usual.
        let ctrl_c = ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) && self.focus == Focus::Chat;
        let armed = self.quit_armed.take().is_some_and(|t| Instant::now() < t);
        if ctrl_c {
            if !self.input.is_empty() {
                self.clear_input();
                self.history_pos = None;
            } else if armed {
                return Some(UiAction::Quit);
            } else {
                self.quit_armed = Some(Instant::now() + QUIT_CONFIRM);
            }
            return None;
        }
        match self.focus {
            Focus::Pane => key_to_bytes(&key, self.app_cursor).map(UiAction::PtyInput),
            Focus::Chat => self.chat_key(key),
        }
    }

    fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            Focus::Pane => Focus::Chat,
            Focus::Chat => Focus::Pane,
        };
    }

    fn chat_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter => return self.submit(),
            KeyCode::Esc => self.dismiss_notices(),
            KeyCode::Char(c) if ctrl => match c {
                'u' | 'U' => self.clear_input(),
                'a' | 'A' => self.cursor = 0,
                'e' | 'E' => self.cursor = self.input.len(),
                'w' | 'W' => self.delete_word_back(),
                _ => {}
            },
            KeyCode::Char(_) if alt => {}
            KeyCode::Char(c) => {
                // Full input: the keystroke is silently dropped.
                self.insert_str(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.input.remove(self.cursor);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.input.len() {
                    self.input.remove(self.cursor);
                }
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.input.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.len(),
            KeyCode::Up => self.history_prev(),
            KeyCode::Down => self.history_next(),
            _ => {}
        }
        None
    }

    pub fn hide_prompt_box(&self) -> bool {
        self.hide_prompt_box
    }
    pub fn set_hide_prompt_box(&mut self, hide: bool) {
        self.hide_prompt_box = hide;
    }

    fn submit(&mut self) -> Option<UiAction> {
        let text: String = self.input.iter().collect();
        if text.trim().is_empty() {
            return None;
        }
        self.clear_input();
        self.history_pos = None;
        // Client-local: never reaches the room.
        if text.trim() == "/promptbox" {
            self.hide_prompt_box = !self.hide_prompt_box;
            self.notice(format!(
                "Claude's prompt box {}",
                if self.hide_prompt_box { "hidden" } else { "shown" }
            ));
            return None;
        }
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        Some(UiAction::SendLine(text))
    }

    fn clear_input(&mut self) {
        self.input.clear();
        self.cursor = 0;
    }

    /// Insert at the cursor, up to [`MAX_INPUT_CHARS`] total. Returns the
    /// number of chars dropped because the input was full.
    fn insert_str(&mut self, s: &str) -> usize {
        let room = MAX_INPUT_CHARS.saturating_sub(self.input.len());
        let total = s.chars().count();
        let n = total.min(room);
        self.input.splice(self.cursor..self.cursor, s.chars().take(n));
        self.cursor += n;
        total - n
    }

    fn delete_word_back(&mut self) {
        let mut i = self.cursor;
        while i > 0 && self.input[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !self.input[i - 1].is_whitespace() {
            i -= 1;
        }
        self.input.drain(i..self.cursor);
        self.cursor = i;
    }

    fn set_input(&mut self, s: &str) {
        self.input = s.chars().collect();
        self.cursor = self.input.len();
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let pos = match self.history_pos {
            None => self.history.len() - 1,
            Some(p) => p.saturating_sub(1),
        };
        self.history_pos = Some(pos);
        let s = self.history[pos].clone();
        self.set_input(&s);
    }

    fn history_next(&mut self) {
        match self.history_pos {
            None => {}
            Some(p) if p + 1 < self.history.len() => {
                self.history_pos = Some(p + 1);
                let s = self.history[p + 1].clone();
                self.set_input(&s);
            }
            Some(_) => {
                self.history_pos = None;
                self.clear_input();
            }
        }
    }

    /// Bracketed paste. Chat: newlines/tabs become spaces, other control
    /// chars are dropped, and the input is capped at [`MAX_INPUT_CHARS`] (a
    /// notice reports any truncation).
    /// Pane: `\n`/`\r\n` → `\r`, `\t` kept, every other control char (C0
    /// incl. `ESC`, DEL, C1) dropped — so the text can't contain an escape
    /// sequence, e.g. a premature end-of-paste marker. If the agent enabled
    /// bracketed paste (as of the last [`draw`]), the result is wrapped in
    /// `ESC[200~ … ESC[201~`; otherwise sent as-is.
    pub fn handle_paste(&mut self, text: String) -> Option<UiAction> {
        if text.is_empty() {
            return None;
        }
        match self.focus {
            Focus::Chat => {
                let cleaned: String = text
                    .replace("\r\n", " ")
                    .chars()
                    .filter_map(|c| match c {
                        '\n' | '\r' | '\t' => Some(' '),
                        c if c.is_control() => None,
                        c => Some(c),
                    })
                    .collect();
                let dropped = self.insert_str(&cleaned);
                if dropped > 0 {
                    self.notice(format!(
                        "paste truncated: input is limited to {MAX_INPUT_CHARS} chars ({dropped} dropped)"
                    ));
                }
                None
            }
            Focus::Pane => {
                let body = sanitize_pty_paste(&text);
                if body.is_empty() {
                    return None;
                }
                let bytes = if self.bracketed_paste {
                    format!("\x1b[200~{body}\x1b[201~").into_bytes()
                } else {
                    body.into_bytes()
                };
                Some(UiAction::PtyInput(bytes))
            }
        }
    }

    /// Mouse (the terminal is in mouse-capture mode). Over the pane, when the
    /// host's agent asked for mouse reports, events are forwarded to it
    /// (`PtyInput`); otherwise a left-drag selects text, copied on release
    /// (see [`take_copied`](Self::take_copied)). A click moves the host's
    /// focus to what was clicked; the chip switches it.
    pub fn handle_mouse(&mut self, ev: MouseEvent) -> Option<UiAction> {
        use MouseEventKind as K;
        let pos = Position::new(ev.column, ev.row);
        let in_pane = self.pane_area.is_some_and(|a| a.contains(pos));
        let in_bar = self.bar_area.is_some_and(|a| a.contains(pos));
        let on_chip = self.chip_area.is_some_and(|a| a.contains(pos));
        let forward = self.role == Role::Host && self.mouse_mode != vt100::MouseProtocolMode::None;
        match ev.kind {
            K::Down(button) => {
                self.selection = None;
                self.drag = Drag::None;
                if on_chip && button == MouseButton::Left {
                    if self.role == Role::Host {
                        self.toggle_focus();
                    }
                    return None;
                }
                if in_bar {
                    self.set_focus(Focus::Chat);
                    return None;
                }
                if !in_pane {
                    return None;
                }
                self.set_focus(Focus::Pane);
                if forward {
                    self.drag = Drag::Pane;
                    return self.forward_mouse(&ev);
                }
                if button == MouseButton::Left
                    && let Some(r) = self.pane_grid
                {
                    self.selection = Some(Selection::new(r, ev.column, ev.row));
                    self.drag = Drag::Select;
                }
                None
            }
            K::Drag(_) => match self.drag {
                Drag::Pane => self.forward_mouse(&ev),
                Drag::Select => {
                    if let Some(sel) = &mut self.selection {
                        sel.extend(ev.column, ev.row);
                    }
                    None
                }
                Drag::None => None,
            },
            K::Up(_) => {
                match std::mem::replace(&mut self.drag, Drag::None) {
                    Drag::Pane => return self.forward_mouse(&ev),
                    Drag::Select => {
                        if let Some(sel) = &mut self.selection {
                            sel.extend(ev.column, ev.row);
                            sel.done = true;
                            if sel.is_empty() {
                                self.selection = None;
                            }
                        }
                    }
                    Drag::None => {}
                }
                None
            }
            K::Moved | K::ScrollUp | K::ScrollDown | K::ScrollLeft | K::ScrollRight => {
                (in_pane && forward).then(|| self.forward_mouse(&ev)).flatten()
            }
        }
    }

    /// `ev` as a mouse report for the agent, in its grid's coordinates
    /// (clamped to the grid, so a drag that leaves the pane still lands).
    fn forward_mouse(&self, ev: &MouseEvent) -> Option<UiAction> {
        let g = self.pane_grid?;
        let col = ev.column.clamp(g.left(), g.right() - 1) - g.x;
        let row = (*self.pane_rows.get(usize::from(ev.row.clamp(g.top(), g.bottom() - 1) - g.y))?)?;
        encode_mouse(ev, col, row, self.mouse_mode, self.mouse_enc).map(UiAction::PtyInput)
    }
}

/// Pane-focus paste body: `\r\n`/`\n` → `\r`, keep `\t`, drop every other
/// control char (C0 incl. `ESC`, DEL, C1 U+0080–U+009F). Single pass, so no
/// sequence can be reassembled from the pieces left after a removal.
fn sanitize_pty_paste(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\r');
            }
            '\n' => out.push('\r'),
            '\t' => out.push('\t'),
            // `is_control` = Unicode Cc: C0, DEL and C1.
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Replace control characters so remote text can't emit terminal escapes.
fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => '\u{FFFD}',
            c => c,
        })
        .collect()
}

/// Adapter: view a `vt100::Screen` through a row map (`rows[i]` = source
/// row shown at view row `i`, `None` = drawn blank). Covers both the clip (a
/// window of rows that keeps the cursor visible) and blanking the agent's
/// prompt box.
struct MappedScreen<'a> {
    screen: &'a vt100::Screen,
    rows: &'a [Option<u16>],
}

impl tui_term::widget::Screen for MappedScreen<'_> {
    type C = vt100::Cell;
    fn cell(&self, row: u16, col: u16) -> Option<&vt100::Cell> {
        self.screen.cell((*self.rows.get(usize::from(row))?)?, col)
    }
    fn hide_cursor(&self) -> bool {
        self.screen.hide_cursor()
    }
    fn cursor_position(&self) -> (u16, u16) {
        // Unused (the painted cursor is disabled) but keep it coherent.
        let (r, c) = self.screen.cursor_position();
        let vr = self.rows.iter().position(|&x| x == Some(r)).map_or(u16::MAX, |i| i as u16);
        (vr, c)
    }
}

/// A horizontal rule's label, if `row` is one: it starts (after blanks) with
/// `─`, at least half the width is `─`, and any other text forms one label
/// (Claude Code's `─── ↑ 5 more ───` when its input box scrolls). `Some("")`
/// for a plain rule.
fn rule_label(screen: &vt100::Screen, row: u16, cols: u16) -> Option<String> {
    let mut dashes = 0u16;
    let mut label = String::new();
    let mut seen_dash = false;
    for col in 0..cols {
        let cell = screen.cell(row, col)?;
        match cell.contents() {
            "─" => {
                dashes += 1;
                seen_dash = true;
            }
            "" | " " => {
                if seen_dash && !label.is_empty() {
                    label.push(' ');
                }
            }
            // Text before the first dash: not a rule.
            _ if !seen_dash => return None,
            c => label.push_str(c),
        }
    }
    (dashes >= (cols / 2).max(1)).then(|| label.trim().to_string())
}

/// A scroll label on the input box's border (`↑ 5 more`, `↓ 2 more`).
fn is_scroll_label(label: &str) -> bool {
    (label.contains('↑') || label.contains('↓')) && label.contains("more")
}

/// Does `row` start (after leading blanks) with the agent's `❯` prompt glyph?
fn is_prompt_row(screen: &vt100::Screen, row: u16, cols: u16) -> bool {
    for col in 0..cols {
        match screen.cell(row, col).map(|c| c.contents()) {
            Some("" | " ") => {}
            Some("❯") => return true,
            _ => return false,
        }
    }
    false
}

/// Best-effort detection of Claude Code's input box: the bottom-most pair of
/// full-width `─` rules with rows between them whose first inner row starts
/// with `❯`, or — when a long draft scrolls and the `❯` line is out of view —
/// whose border carries a `↑ N more` / `↓ N more` label. Returns the
/// inclusive row range `(top, bottom)` of the box, borders included.
///
/// Heuristic, screen-scraped: a different agent, theme or Claude Code version
/// may simply not match, in which case nothing is hidden.
pub fn find_prompt_box(screen: &vt100::Screen) -> Option<(u16, u16)> {
    let (rows, cols) = screen.size();
    let rows = rows.min(GridSize::MAX.rows);
    let cols = cols.min(GridSize::MAX.cols);
    // Bottom-up: (row, label) of every rule.
    let rules: Vec<(u16, String)> =
        (0..rows).rev().filter_map(|r| rule_label(screen, r, cols).map(|l| (r, l))).collect();
    // Try each adjacent (upper, lower) pair.
    rules.windows(2).find_map(|w| {
        let ((bottom, bl), (top, tl)) = (&w[0], &w[1]);
        let (top, bottom) = (*top, *bottom);
        let is_box = bottom > top + 1
            && (is_prompt_row(screen, top + 1, cols) || is_scroll_label(tl) || is_scroll_label(bl));
        is_box.then_some((top, bottom))
    })
}

/// Draw the full composed view.
///
/// Sets the terminal cursor: in the bar's input when Chat-focused, at the
/// mirrored PTY cursor when Pane-focused (if visible and within the clip);
/// otherwise the cursor stays hidden for this frame.
pub fn draw(frame: &mut Frame, ui: &mut ChatUi, screen: &vt100::Screen) {
    let area = frame.area();
    let [pane, bar] = Layout::vertical([Constraint::Min(0), Constraint::Length(BAR_ROWS)]).areas(area);

    let pane_cursor = draw_pane(frame, ui, screen, pane);
    let input_cursor = draw_bar(frame, ui, bar);
    draw_notices(frame, ui, pane);

    let cursor = match ui.focus {
        Focus::Pane => pane_cursor,
        Focus::Chat => input_cursor,
    };
    if let Some(p) = cursor {
        frame.set_cursor_position(p);
    }

    if let Some(sel) = &mut ui.selection {
        let buf = frame.buffer_mut();
        if sel.done && !sel.copied {
            sel.copied = true;
            let text = sel.text(buf);
            if !text.is_empty() {
                ui.copied = Some(text);
            }
        }
        sel.highlight(buf);
    }
}

fn draw_pane(frame: &mut Frame, ui: &mut ChatUi, screen: &vt100::Screen, area: Rect) -> Option<Position> {
    ui.pane_area = Some(area);
    ui.pane_grid = None;
    ui.pane_rows.clear();
    ui.app_cursor = screen.application_cursor();
    ui.bracketed_paste = screen.bracketed_paste();
    ui.mouse_mode = screen.mouse_protocol_mode();
    ui.mouse_enc = screen.mouse_protocol_encoding();
    if area.is_empty() {
        return None;
    }
    // Clamp to the protocol's max grid (defence in depth; the mirror already
    // clamps) so nothing below scales with an absurd remote size.
    let (rows, cols) = screen.size();
    let rows = rows.min(GridSize::MAX.rows);
    let cols = cols.min(GridSize::MAX.cols);
    let w = cols.min(area.width);
    let h = rows.min(area.height);

    if w < area.width || h < area.height {
        let buf = frame.buffer_mut();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].reset();
                buf[(x, y)].set_bg(LETTERBOX_BG);
            }
        }
    }
    // w <= area.width and h <= area.height, so the subtractions can't wrap.
    let grid = Rect {
        x: area.x.saturating_add((area.width - w) / 2),
        y: area.y.saturating_add((area.height - h) / 2),
        width: w,
        height: h,
    };
    if grid.is_empty() {
        return None;
    }
    let (crow, ccol) = screen.cursor_position();
    // The agent's prompt box, blanked in place (rows keep their positions).
    let hidden = if ui.hide_prompt_box { find_prompt_box(screen) } else { None };
    let is_hidden = |r: u16| hidden.is_some_and(|(t, b)| (t..=b).contains(&r));
    // Keep the cursor row in view; if it's inside the hidden box, the row
    // past it (so the footer stays in view).
    let anchor = match hidden {
        Some((_, b)) if is_hidden(crow) => b.saturating_add(1).min(rows - 1),
        _ => crow,
    };
    let row_off = if rows > h && anchor >= h { anchor.saturating_add(1).saturating_sub(h).min(rows - h) } else { 0 };
    ui.pane_rows.extend((row_off..row_off + h).map(|r| (!is_hidden(r)).then_some(r)));
    ui.pane_grid = Some(grid);
    let view = MappedScreen { screen, rows: &ui.pane_rows };
    frame.render_widget(PseudoTerminal::new(&view).cursor(Cursor::default().visibility(false)), grid);

    let vis_row = ui.pane_rows.iter().position(|&r| r == Some(crow))?;
    (!screen.hide_cursor() && ccol < w)
        .then(|| Position::new(grid.x.saturating_add(ccol), grid.y.saturating_add(vis_row as u16)))
}

/// The chip's label and color: where `Ctrl-]` goes (host).
fn chip(ui: &ChatUi) -> (&'static str, Color) {
    match (ui.role, ui.focus) {
        (Role::Guest, _) => (" coroh ", CHIP_COROH),
        (Role::Host, Focus::Pane) => (" coroh ^] ", CHIP_COROH),
        (Role::Host, Focus::Chat) => (" claude ^] ", CHIP_CLAUDE),
    }
}

fn width_of(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// The one bar row. Returns where the input cursor goes (chat focus).
fn draw_bar(frame: &mut Frame, ui: &mut ChatUi, area: Rect) -> Option<Position> {
    ui.bar_area = (!area.is_empty()).then_some(area);
    ui.chip_area = None;
    if area.is_empty() {
        return None;
    }
    let base = Style::new().bg(Color::Indexed(236)).fg(Color::Gray);
    let dim = base.fg(Color::DarkGray);
    let key = base.fg(Color::White).add_modifier(Modifier::BOLD);

    let (label, color) = chip(ui);
    let chip_w = (label.width() as u16).min(area.width);
    ui.chip_area = Some(Rect { width: chip_w, ..area });
    let mut spans = vec![
        Span::styled(label, Style::new().bg(color).fg(Color::Black).add_modifier(Modifier::BOLD)),
        Span::styled(" ", base),
    ];
    let used = (chip_w + 1).min(area.width);
    let rest = Rect { x: area.x + used, width: area.width - used, ..area };

    let mut status = vec![format!("{} online", ui.members.len())];
    if ui.summon != Summon::Auto {
        status.push(format!("@claude {}", ui.summon.as_str()));
    }
    if ui.locked {
        status.push("locked".into());
    }
    if !ui.conn_status.is_empty() {
        status.push(sanitize(&ui.conn_status));
    }
    let flash = ui.flash.as_ref().map(|(t, _)| Span::styled(format!("{} ", sanitize(t)), base.fg(Color::Green)));

    // The invite takes the bar while it shows.
    if ui.invite_shown
        && let Some((ticket, code)) = &ui.invite
    {
        spans.extend([
            Span::styled("ticket ", dim),
            Span::styled(sanitize(ticket), key),
            Span::styled("  code ", dim),
            Span::styled(sanitize(code), key),
            Span::styled("   c", key),
            Span::styled(" copy  ", dim),
            Span::styled("esc", key),
            Span::styled(" close", dim),
        ]);
        frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
        return None;
    }

    if ui.focus == Focus::Pane {
        // Host, agent has the keys: status left, keys right.
        spans.extend(flash);
        spans.push(Span::styled(status.join(" · "), base));
        let right = [
            Span::styled("^\\", key),
            Span::styled(" invite  ", dim),
            Span::styled("^Q", key),
            Span::styled(" quit ", dim),
        ];
        let (lw, rw) = (width_of(&spans), width_of(&right));
        if lw + rw <= usize::from(area.width) {
            spans.push(Span::styled(" ".repeat(usize::from(area.width) - lw - rw), base));
            spans.extend(right);
        }
        frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
        return None;
    }

    // Chat input.
    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), Rect { width: used, ..area });
    let prompt = "> ";
    let prompt_style = base.fg(CHIP_COROH).add_modifier(Modifier::BOLD);
    if ui.input.is_empty() {
        let hint = if ui.quit_armed.is_some() {
            Span::styled("press Ctrl-C again to quit", base.fg(Color::Yellow))
        } else if let Some(f) = flash {
            f
        } else {
            let what = match ui.role {
                Role::Host => "chat · @claude … to prompt the agent · /help",
                Role::Guest => "chat · @claude … to ask the agent · /help",
            };
            Span::styled(format!("{what} · {}", status.join(" · ")), dim)
        };
        frame.render_widget(Paragraph::new(Line::from(vec![Span::styled(prompt, prompt_style), hint])).style(base), rest);
        return Some(Position::new(rest.x + prompt.width() as u16, rest.y)).filter(|p| p.x < rest.right());
    }

    // Horizontal scroll so the cursor stays visible: walk back from the
    // cursor while the text still fits (O(visible width)).
    let avail = usize::from(rest.width).saturating_sub(prompt.width() + 1);
    let cw = |c: &char| c.width().unwrap_or(0);
    let mut start = ui.cursor;
    let mut before_cursor = 0usize;
    while start > 0 {
        let w = cw(&ui.input[start - 1]);
        if before_cursor + w > avail {
            break;
        }
        before_cursor += w;
        start -= 1;
    }
    // Only the chars that can appear on the row.
    let row_w = usize::from(rest.width);
    let mut shown = String::new();
    let mut shown_w = 0usize;
    for c in &ui.input[start..] {
        if shown_w > row_w {
            break;
        }
        shown_w += cw(c);
        shown.push(*c);
    }
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(prompt, prompt_style),
            Span::styled(sanitize(&shown), base.fg(Color::White)),
        ]))
        .style(base),
        rest,
    );
    let cx = usize::from(rest.x) + prompt.width() + before_cursor;
    (cx < usize::from(rest.right())).then(|| Position::new(cx as u16, rest.y))
}

/// Hard-wrap `text` to `width` columns (char-based).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if cur_w + w > width && cur_w > 0 {
            out.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(c);
        cur_w += w;
    }
    out.push(cur);
    out
}

/// Notices pop over the pane's bottom-right corner.
fn draw_notices(frame: &mut Frame, ui: &ChatUi, pane: Rect) {
    if ui.notices.is_empty() || pane.width < 12 || pane.height < 3 {
        return;
    }
    let title = " only you see this · esc ";
    let lines: Vec<String> = ui.notices.iter().map(|n| sanitize(n)).collect();
    // Box: 1 border + 1 padding on each side.
    let widest = lines.iter().map(|l| l.width()).max().unwrap_or(0).max(title.width());
    let inner = widest.min(usize::from(pane.width) - 4);
    let rows: Vec<String> = lines.iter().flat_map(|l| wrap(l, inner)).collect();
    let max_rows = usize::from(pane.height - 2);
    let rows: Vec<Line<'static>> = rows[rows.len().saturating_sub(max_rows)..].iter().cloned().map(Line::raw).collect();
    let w = inner as u16 + 4;
    let h = rows.len() as u16 + 2;
    let r = Rect { x: pane.right() - w, y: pane.bottom() - h, width: w, height: h };
    let style = Style::new().fg(Color::Yellow);
    frame.render_widget(Clear, r);
    frame.render_widget(
        Paragraph::new(rows)
            .block(Block::bordered().border_style(style).title(title).padding(Padding::horizontal(1)))
            .style(style),
        r,
    );
}

#[cfg(test)]
mod tests;
