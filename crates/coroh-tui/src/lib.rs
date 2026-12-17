//! coroh-tui: the composed client view (DESIGN.md "The shape").
//!
//! ```text
//! ┌ agent pane: mirrored screen (ScreenMirror), letterboxed ┐
//! ├ chat drawer: local chrome, from the chat log           ┤
//! │ 10:31 alice: …   10:32 bob → @claude: … ✓seen          │
//! │ > input line                                           │
//! └ status line: room · role · members · summon · lock · focus┘
//! ```
//!
//! **Rendering + key mapping only, no IO.** The integration layer owns the
//! terminal (crossterm raw mode / alternate screen), the event loop, and the
//! network; it calls [`draw`] every frame and [`ChatUi::handle_key`] for each
//! key event, then executes the returned [`UiAction`].
//!
//! ## Contract
//! - The agent pane renders a `vt100::Screen` (from
//!   `coroh_mirror::ScreenMirror::screen`) at the
//!   PTY's fixed grid. If the area is smaller, clip (top-left anchored, keep
//!   the cursor row visible); if larger, letterbox. Never ask for a resize —
//!   except via [`ChatUi::pane_area`] which reports the pane size so the
//!   **host** may choose to size the PTY to it.
//! - Drawer height: fixed N rows (default 8) when expanded, 1 row (input only)
//!   when collapsed. Collapse never affects the PTY.
//! - Guests hide the agent's own prompt box (Claude Code's `─` rule / `❯` /
//!   `─` rule block, found by [`find_prompt_box`]): those rows are dropped
//!   from the pane and the rest closes up. Best effort, screen-scraped; no
//!   match → nothing hidden. `/promptbox` (local, never sent) toggles it.
//! - Focus (host only): `Pane` forwards keys to the PTY as bytes
//!   (`UiAction::PtyInput`); `Chat` edits the input line. Guests are always
//!   `Chat`. Toggle focus: `Ctrl-]`. Collapse: `Ctrl-\` (and `/collapse` typed
//!   in the input, handled locally, never sent). Quit: `Ctrl-Q` (any focus).
//! - Enter in Chat focus with non-empty input → `UiAction::SendLine(text)`;
//!   input clears. History up/down optional.
//! - Chat entry rendering: `HH:MM name: text` (local time from `ts_ms`);
//!   `ToAgent` lines show `→ @claude` styling and a status glyph:
//!   AwaitingApproval `⧗ #id`, Sent `·`, Delivered `✓`, Seen `✓✓`,
//!   Rejected/Failed `✗ reason`. System lines dimmed. Scroll: PgUp/PgDn in
//!   Chat focus scroll the drawer.
//! - Key → PTY byte encoding (Pane focus) lives here: printable chars, Enter
//!   `\r`, Backspace `\x7f`, Tab, Esc, arrows/home/end/pgup/pgdn (xterm
//!   sequences), Ctrl-<letter>.
//!
//! ## Implementation notes
//! - Layout (top → bottom): pane (all remaining rows, no border so the host
//!   can size the PTY to the full [`ChatUi::pane_area`]), drawer
//!   (`drawer_rows` expanded = 1 separator + messages + 1 input row; 1 row
//!   collapsed = input only), status line (1 row).
//! - Letterbox: the grid is centred in the pane; surplus cells get
//!   [`LETTERBOX_BG`]. Clip: rows/cols past the pane are cut, top-left
//!   anchored, except the view scrolls down just enough to keep the cursor
//!   row visible.
//! - The pane is drawn with tui-term's `PseudoTerminal` (through a small
//!   row-offset adapter for the clip case); its painted cursor is disabled —
//!   the *real* terminal cursor is placed by [`draw`] (in the input line when
//!   Chat-focused, at the mirrored cursor when Pane-focused and visible).
//! - Reserved keys never reach the agent: `Ctrl-]`, `Ctrl-\`, `Ctrl-Q`.
//!   (Legacy terminals report `Ctrl-]`/`Ctrl-\` as `Ctrl-5`/`Ctrl-4`; both
//!   spellings are recognised.)
//! - All remote text (names, messages, notices) is sanitised: control chars
//!   are replaced so peers can't inject escape sequences into our terminal.
//! - Bounded work per frame: the drawer keeps at most [`LOG_CAP`] items
//!   (log entries + notices, oldest dropped) and only wraps the newest items
//!   needed to fill the visible rows; the input line holds at most
//!   [`MAX_INPUT_CHARS`] chars (longer pastes are truncated with a notice).
//! - Pane-focus pastes drop every control char except `\t` and newlines
//!   (C0, DEL and C1 alike), so a paste can never carry `ESC` — in
//!   particular it can't end a bracketed paste early.

mod keys;

pub use keys::key_to_bytes;

use std::collections::VecDeque;

use coroh_proto::{ChatEntry, ChatKind, DeliveryStatus, GridSize, Member, MsgId, Role, Seq, Summon};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use tui_term::widget::{Cursor, PseudoTerminal};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Default drawer height (rows, including separator and input) when expanded.
pub const DEFAULT_DRAWER_ROWS: u16 = 8;

/// Background of pane cells outside the PTY grid (letterbox).
pub const LETTERBOX_BG: Color = Color::Indexed(234);

/// Max drawer items (log entries + local notices) kept; oldest dropped first.
pub const LOG_CAP: usize = 1000;
/// Max chars in the chat input line; longer pastes are truncated.
pub const MAX_INPUT_CHARS: usize = 4000;
/// Max input-history entries.
const MAX_HISTORY: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Pane,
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

/// One drawer row source: a log entry or a local notice.
#[derive(Clone, Debug)]
enum Item {
    Entry(ChatEntry),
    /// `after`: the highest entry seq at the time the notice was added, so
    /// [`Item::key`] stays non-decreasing along the ring.
    Notice { text: String, after: Seq },
}

impl Item {
    /// Sort key: entries by seq, notices by the seq they follow. The ring is
    /// kept non-decreasing in this key, so it can be binary-searched.
    fn key(&self) -> Seq {
        match self {
            Item::Entry(e) => e.seq,
            Item::Notice { after, .. } => *after,
        }
    }
}

/// Local chat-drawer + view state. Owned by the integration layer.
pub struct ChatUi {
    role: Role,
    room_name: String,
    focus: Focus,
    collapsed: bool,
    drawer_rows: u16,

    items: VecDeque<Item>,
    /// Highest entry seq ever held (None before the first entry).
    last_seq: Option<Seq>,
    members: Vec<Member>,
    summon: Summon,
    locked: bool,
    conn_status: String,

    input: Vec<char>,
    cursor: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    /// Drawer scroll, in visual lines up from the bottom (0 = newest).
    scroll: usize,
    /// Message rows visible at the last draw (page size for PgUp/PgDn).
    last_msg_rows: u16,

    time_fmt: fn(u64) -> String,

    // Cached from the last draw.
    pane_area: Option<Rect>,
    app_cursor: bool,
    bracketed_paste: bool,

    /// Hide the agent's own prompt box (see [`find_prompt_box`]) in the pane.
    /// Default on for guests, who can't type into it; `/promptbox` toggles.
    hide_prompt_box: bool,
}

impl ChatUi {
    pub fn new(role: Role, room_name: String) -> Self {
        Self {
            role,
            room_name,
            focus: match role {
                Role::Host => Focus::Pane,
                Role::Guest => Focus::Chat,
            },
            collapsed: false,
            drawer_rows: DEFAULT_DRAWER_ROWS,
            items: VecDeque::new(),
            last_seq: None,
            members: Vec::new(),
            summon: Summon::Auto,
            locked: false,
            conn_status: String::new(),
            input: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            history_pos: None,
            scroll: 0,
            last_msg_rows: DEFAULT_DRAWER_ROWS - 2,
            time_fmt: format_hhmm_local,
            pane_area: None,
            app_cursor: false,
            bracketed_paste: false,
            hide_prompt_box: role == Role::Guest,
        }
    }

    // --- model updates from HostMsg (integration layer calls these) ---

    /// Replace the log with `entries` (ascending by seq). Local notices are
    /// kept and shown after the history. At most [`LOG_CAP`] items are kept
    /// (oldest dropped).
    pub fn set_history(&mut self, mut entries: Vec<ChatEntry>) {
        let notices: Vec<String> = self
            .items
            .drain(..)
            .filter_map(|i| match i {
                Item::Notice { text, .. } => Some(text),
                Item::Entry(_) => None,
            })
            .collect();
        // Defensive: the contract says ascending, but keep the ring sorted
        // (binary search relies on it) even if a peer sends otherwise.
        if !entries.is_sorted_by_key(|e| e.seq) {
            entries.sort_by_key(|e| e.seq);
        }
        let skip = (entries.len() + notices.len()).saturating_sub(LOG_CAP);
        self.last_seq = entries.last().map(|e| e.seq);
        let after = self.last_seq.unwrap_or(0);
        self.items = entries.into_iter().map(Item::Entry).collect();
        self.items.extend(notices.into_iter().map(|text| Item::Notice { text, after }));
        self.items.drain(..skip.min(self.items.len()));
    }

    /// Append one entry. An entry whose `seq` is already present replaces
    /// it in place (idempotent on reconnect overlap); an older, unseen seq is
    /// inserted in order. At most [`LOG_CAP`] items are kept.
    pub fn push_entry(&mut self, entry: ChatEntry) {
        let seq = entry.seq;
        match self.last_seq {
            Some(last) if seq <= last => {
                // Ring is non-decreasing in `key`: find the first item with
                // key >= seq, then look through the run with key == seq.
                let start = self.items.partition_point(|i| i.key() < seq);
                let mut pos = start;
                while let Some(item) = self.items.get_mut(pos)
                    && item.key() == seq
                {
                    if let Item::Entry(e) = item {
                        *e = entry;
                        return;
                    }
                    pos += 1;
                }
                // Not present (gap, or already evicted): insert in order. If
                // it is older than everything kept, the trim drops it again.
                self.items.insert(start, Item::Entry(entry));
            }
            _ => {
                self.last_seq = Some(seq);
                self.items.push_back(Item::Entry(entry));
            }
        }
        self.trim();
    }

    /// Drop the oldest items beyond [`LOG_CAP`].
    fn trim(&mut self) {
        while self.items.len() > LOG_CAP {
            self.items.pop_front();
        }
    }

    pub fn update_delivery(&mut self, id: MsgId, status: DeliveryStatus) {
        for item in self.items.iter_mut().rev() {
            if let Item::Entry(ChatEntry { kind: ChatKind::ToAgent { id: eid, status: s }, .. }) =
                item
                && *eid == id
            {
                *s = status;
                return;
            }
        }
    }

    pub fn set_presence(&mut self, members: Vec<Member>) {
        self.members = members;
    }

    /// Ephemeral local notice (shown in the drawer, not part of the log).
    /// Counts toward [`LOG_CAP`].
    pub fn notice(&mut self, text: String) {
        let after = self.last_seq.unwrap_or(0);
        self.items.push_back(Item::Notice { text, after });
        self.trim();
    }

    /// Status-line flags.
    pub fn set_room_state(&mut self, summon: Summon, locked: bool) {
        self.summon = summon;
        self.locked = locked;
    }
    pub fn set_connection_status(&mut self, text: String) {
        self.conn_status = text;
    }

    // --- view config ---

    /// Set focus. Ignored for guests (always `Chat`).
    pub fn set_focus(&mut self, focus: Focus) {
        if self.role == Role::Host {
            self.focus = focus;
        }
    }
    pub fn collapsed(&self) -> bool {
        self.collapsed
    }
    pub fn set_collapsed(&mut self, collapsed: bool) {
        self.collapsed = collapsed;
    }
    /// Expanded drawer height in rows (separator + messages + input). Min 1.
    pub fn hide_prompt_box(&self) -> bool {
        self.hide_prompt_box
    }
    pub fn set_hide_prompt_box(&mut self, hide: bool) {
        self.hide_prompt_box = hide;
    }
    pub fn set_drawer_rows(&mut self, rows: u16) {
        self.drawer_rows = rows.max(1);
    }
    /// Override how `ts_ms` is rendered (default: local `HH:MM`). Tests use
    /// [`format_hhmm_utc`] for timezone independence.
    pub fn set_time_formatter(&mut self, f: fn(u64) -> String) {
        self.time_fmt = f;
    }
    /// Current input line contents.
    pub fn input(&self) -> String {
        self.input.iter().collect()
    }

    // --- input ---

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && let KeyCode::Char(c) = key.code {
            match c {
                'q' | 'Q' => return Some(UiAction::Quit),
                ']' | '5' => {
                    if self.role == Role::Host {
                        self.focus = match self.focus {
                            Focus::Pane => Focus::Chat,
                            Focus::Chat => Focus::Pane,
                        };
                    }
                    return None;
                }
                '\\' | '4' => {
                    self.collapsed = !self.collapsed;
                    return None;
                }
                _ => {}
            }
        }
        match self.focus {
            Focus::Pane => key_to_bytes(&key, self.app_cursor).map(UiAction::PtyInput),
            Focus::Chat => self.chat_key(key),
        }
    }

    fn chat_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter => return self.submit(),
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
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_add(self.page());
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_sub(self.page());
            }
            _ => {}
        }
        None
    }

    fn page(&self) -> usize {
        usize::from(self.last_msg_rows.saturating_sub(1).max(1))
    }

    fn submit(&mut self) -> Option<UiAction> {
        let text: String = self.input.iter().collect();
        if text.trim().is_empty() {
            return None;
        }
        self.clear_input();
        self.history_pos = None;
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        if text.trim() == "/collapse" {
            self.collapsed = !self.collapsed;
            return None;
        }
        if text.trim() == "/promptbox" {
            self.hide_prompt_box = !self.hide_prompt_box;
            self.notice(format!(
                "agent prompt box {}",
                if self.hide_prompt_box { "hidden" } else { "shown" }
            ));
            return None;
        }
        self.scroll = 0;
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

    /// Bracketed paste: into the input (Chat) or the PTY (Pane).
    ///
    /// Chat: newlines/tabs become spaces, other control chars are dropped;
    /// the input is capped at [`MAX_INPUT_CHARS`] (a notice reports any
    /// truncation).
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

    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// The agent-pane rect computed by the last [`draw`] (for host PTY sizing).
    pub fn pane_area(&self) -> Option<Rect> {
        self.pane_area
    }

    // --- rendering helpers ---

    fn item_line(&self, item: &Item) -> Line<'static> {
        match item {
            Item::Notice { text, .. } => Line::from(vec![
                Span::styled("» ", Style::new().fg(Color::Yellow)),
                Span::styled(sanitize(text), Style::new().fg(Color::Yellow)),
            ]),
            Item::Entry(e) => self.entry_line(e),
        }
    }

    fn entry_line(&self, e: &ChatEntry) -> Line<'static> {
        let time = Span::styled(
            format!("{} ", (self.time_fmt)(e.ts_ms)),
            Style::new().fg(Color::DarkGray),
        );
        let name_style = Style::new()
            .fg(e.from.map_or(Color::White, |p| peer_color(&p.0)))
            .add_modifier(Modifier::BOLD);
        match &e.kind {
            ChatKind::System => {
                let dim = Style::new().fg(Color::DarkGray).add_modifier(Modifier::DIM);
                Line::from(vec![time.style(dim), Span::styled(sanitize(&e.text), dim)])
            }
            ChatKind::Human => Line::from(vec![
                time,
                Span::styled(sanitize(&e.from_name), name_style),
                Span::raw(": "),
                Span::raw(sanitize(&e.text)),
            ]),
            ChatKind::ToAgent { id, status } => Line::from(vec![
                time,
                Span::styled(sanitize(&e.from_name), name_style),
                Span::styled(
                    " → @claude",
                    Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                ),
                Span::raw(": "),
                Span::raw(sanitize(strip_claude_prefix(&e.text))),
                Span::raw(" "),
                delivery_span(*id, status),
            ]),
        }
    }
}

/// The status glyph for an `@claude` line, as specified in the module doc.
pub fn delivery_glyph(id: MsgId, status: &DeliveryStatus) -> String {
    match status {
        DeliveryStatus::AwaitingApproval => format!("⧗ #{id}"),
        DeliveryStatus::Sent => "·".into(),
        DeliveryStatus::Delivered => "✓".into(),
        DeliveryStatus::Seen => "✓✓".into(),
        DeliveryStatus::Rejected { reason } | DeliveryStatus::Failed { reason } => {
            format!("✗ {}", sanitize(reason))
        }
    }
}

fn delivery_span(id: MsgId, status: &DeliveryStatus) -> Span<'static> {
    let style = match status {
        DeliveryStatus::AwaitingApproval => Style::new().fg(Color::Yellow),
        DeliveryStatus::Sent => Style::new().fg(Color::DarkGray),
        DeliveryStatus::Delivered => Style::new().fg(Color::Green),
        DeliveryStatus::Seen => Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
        DeliveryStatus::Rejected { .. } | DeliveryStatus::Failed { .. } => {
            Style::new().fg(Color::Red)
        }
    };
    Span::styled(delivery_glyph(id, status), style)
}

/// `"@claude add x"` → `"add x"` (the `→ @claude` marker already says it).
fn strip_claude_prefix(text: &str) -> &str {
    match text.strip_prefix("@claude") {
        Some(rest) if rest.is_empty() || rest.starts_with([' ', ',', ':', '\t']) => {
            rest.trim_start_matches([' ', ',', ':', '\t'])
        }
        _ => text,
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

fn peer_color(bytes: &[u8; 32]) -> Color {
    const PALETTE: [Color; 6] = [
        Color::Cyan,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::LightRed,
        Color::LightMagenta,
    ];
    let h = bytes.iter().fold(0usize, |a, &b| a.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[h % PALETTE.len()]
}

/// `ts_ms` → local `HH:MM` (default formatter).
pub fn format_hhmm_local(ts_ms: u64) -> String {
    use chrono::{Local, TimeZone, Timelike};
    match i64::try_from(ts_ms).ok().and_then(|ms| Local.timestamp_millis_opt(ms).single()) {
        Some(t) => format!("{:02}:{:02}", t.hour(), t.minute()),
        None => format_hhmm_utc(ts_ms),
    }
}

/// `ts_ms` → UTC `HH:MM` (timezone-independent; for tests / fallback).
pub fn format_hhmm_utc(ts_ms: u64) -> String {
    let mins = ts_ms / 60_000;
    format!("{:02}:{:02}", (mins / 60) % 24, mins % 60)
}

/// Hard-wrap a styled line to `width` columns (char-based).
fn wrap_line(line: Line<'static>, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width.max(1));
    let mut out = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    for span in line.spans {
        let mut buf = String::new();
        for c in span.content.chars() {
            let cw = c.width().unwrap_or(0);
            if cur_w + cw > width && cur_w > 0 {
                if !buf.is_empty() {
                    cur.push(Span::styled(std::mem::take(&mut buf), span.style));
                }
                out.push(Line::from(std::mem::take(&mut cur)));
                cur_w = 0;
            }
            buf.push(c);
            cur_w += cw;
        }
        if !buf.is_empty() {
            cur.push(Span::styled(buf, span.style));
        }
    }
    out.push(Line::from(cur));
    out
}

/// Adapter: view a `vt100::Screen` through a row map (`rows[i]` = source
/// row shown at view row `i`). Covers both the clip (a window of rows that
/// keeps the cursor visible) and hiding the agent's prompt box.
struct MappedScreen<'a> {
    screen: &'a vt100::Screen,
    rows: &'a [u16],
}

impl tui_term::widget::Screen for MappedScreen<'_> {
    type C = vt100::Cell;
    fn cell(&self, row: u16, col: u16) -> Option<&vt100::Cell> {
        self.screen.cell(*self.rows.get(usize::from(row))?, col)
    }
    fn hide_cursor(&self) -> bool {
        self.screen.hide_cursor()
    }
    fn cursor_position(&self) -> (u16, u16) {
        // Unused (the painted cursor is disabled) but keep it coherent.
        let (r, c) = self.screen.cursor_position();
        let vr = self.rows.iter().position(|&x| x == r).unwrap_or(usize::from(u16::MAX));
        (u16::try_from(vr).unwrap_or(u16::MAX), c)
    }
}

/// Is `row` a horizontal rule: only `─` (and blanks), at least half the width?
fn is_rule(screen: &vt100::Screen, row: u16, cols: u16) -> bool {
    let mut n = 0u16;
    for col in 0..cols {
        match screen.cell(row, col).map(|c| c.contents()) {
            Some("─") => n += 1,
            Some("" | " ") | None => {}
            Some(_) => return false,
        }
    }
    n >= (cols / 2).max(1)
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
/// full-width `─` rules whose first inner row starts with `❯`. Returns the
/// inclusive row range `(top, bottom)` of the box, borders included.
///
/// Heuristic, screen-scraped: a different agent, theme or Claude Code version
/// may simply not match, in which case nothing is hidden.
pub fn find_prompt_box(screen: &vt100::Screen) -> Option<(u16, u16)> {
    let (rows, cols) = screen.size();
    let rows = rows.min(GridSize::MAX.rows);
    let cols = cols.min(GridSize::MAX.cols);
    let rules: Vec<u16> = (0..rows).rev().filter(|&r| is_rule(screen, r, cols)).collect();
    // `rules` is bottom-up; try each adjacent (upper, lower) pair.
    rules.windows(2).find_map(|w| {
        let (bottom, top) = (w[0], w[1]);
        (bottom > top + 1 && is_prompt_row(screen, top + 1, cols)).then_some((top, bottom))
    })
}

/// Draw the full composed view.
///
/// Sets the terminal cursor: in the input line when Chat-focused, at the
/// mirrored PTY cursor when Pane-focused (if visible and within the clip);
/// otherwise the cursor stays hidden for this frame.
pub fn draw(frame: &mut Frame, ui: &mut ChatUi, screen: &vt100::Screen) {
    let area = frame.area();
    let drawer_h = if ui.collapsed { 1 } else { ui.drawer_rows };
    let [pane, drawer, status] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(drawer_h),
        Constraint::Length(1),
    ])
    .areas(area);

    let pane_cursor = draw_pane(frame, ui, screen, pane);
    let input_cursor = draw_drawer(frame, ui, drawer);
    draw_status(frame, ui, status);

    let cursor = match ui.focus {
        Focus::Pane => pane_cursor,
        Focus::Chat => input_cursor,
    };
    if let Some(p) = cursor {
        frame.set_cursor_position(p);
    }
}

fn draw_pane(
    frame: &mut Frame,
    ui: &mut ChatUi,
    screen: &vt100::Screen,
    area: Rect,
) -> Option<Position> {
    ui.pane_area = Some(area);
    ui.app_cursor = screen.application_cursor();
    ui.bracketed_paste = screen.bracketed_paste();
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
    let hidden = if ui.hide_prompt_box { find_prompt_box(screen) } else { None };
    let src: Vec<u16> = (0..rows)
        .filter(|r| !hidden.is_some_and(|(t, b)| (t..=b).contains(r)))
        .collect();
    // Anchor the clip on the cursor row; if it's inside the hidden box, on the
    // first row past it so the footer stays in view.
    let anchor = match src.iter().position(|&r| r == crow) {
        Some(i) => i,
        None => src.iter().position(|&r| r > crow).unwrap_or(src.len().saturating_sub(1)),
    };
    let n = src.len();
    let hu = usize::from(h);
    let row_off = if n > hu && anchor >= hu { (anchor + 1 - hu).min(n - hu) } else { 0 };
    let view_rows = &src[row_off..(row_off + hu).min(n)];
    // Fewer rows than the pane after hiding → letterbox vertically like any
    // short grid (the clear above only ran if the *unhidden* grid was short).
    let grid = if view_rows.len() < usize::from(grid.height) {
        let vh = view_rows.len() as u16;
        let buf = frame.buffer_mut();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].reset();
                buf[(x, y)].set_bg(LETTERBOX_BG);
            }
        }
        Rect { y: area.y.saturating_add((area.height - vh) / 2), height: vh, ..grid }
    } else {
        grid
    };
    if grid.is_empty() {
        return None;
    }
    let view = MappedScreen { screen, rows: view_rows };
    frame.render_widget(
        PseudoTerminal::new(&view).cursor(Cursor::default().visibility(false)),
        grid,
    );

    let vis_row = view_rows.iter().position(|&r| r == crow)?;
    (!screen.hide_cursor() && ccol < w).then(|| {
        Position::new(grid.x.saturating_add(ccol), grid.y.saturating_add(vis_row as u16))
    })
}

fn draw_drawer(frame: &mut Frame, ui: &mut ChatUi, area: Rect) -> Option<Position> {
    if area.is_empty() {
        return None;
    }
    let chat_focused = ui.focus == Focus::Chat;
    let input_row = Rect { y: area.bottom() - 1, height: 1, ..area };

    if area.height >= 2 {
        // Separator.
        let sep_row = Rect { height: 1, ..area };
        let sep_style = if chat_focused {
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::DarkGray)
        };
        let msg_rows = area.height - 2;
        ui.last_msg_rows = msg_rows;
        let width = area.width;

        // Wrap only from the newest item backward until the visible rows
        // plus the scroll offset are covered (O(visible), not O(log)).
        let need = usize::from(msg_rows).saturating_add(ui.scroll);
        let mut chunks: Vec<Vec<Line<'static>>> = Vec::new();
        let mut total = 0usize;
        for item in ui.items.iter().rev() {
            if total >= need {
                break;
            }
            let wrapped = wrap_line(ui.item_line(item), width);
            total += wrapped.len();
            chunks.push(wrapped);
        }
        // If we stopped early, total >= need, so the clamp below is a no-op;
        // if we wrapped everything, total is exact.
        let mut lines: Vec<Line<'static>> = chunks.into_iter().rev().flatten().collect();
        let max_scroll = total.saturating_sub(usize::from(msg_rows));
        ui.scroll = ui.scroll.min(max_scroll);
        let end = total - ui.scroll;
        let start = end.saturating_sub(usize::from(msg_rows));

        let mut label = format!("── chat · {} ", sanitize(&ui.room_name));
        if ui.scroll > 0 {
            label.push_str(&format!("· ↑{} (PgDn) ", ui.scroll));
        }
        let fill = usize::from(width).saturating_sub(label.width());
        label.push_str(&"─".repeat(fill));
        frame.render_widget(Paragraph::new(Line::styled(label, sep_style)), sep_row);

        if msg_rows > 0 {
            let visible: Vec<Line<'static>> = lines.drain(start..end).collect();
            // Bottom-align so the newest line sits just above the input.
            let pad = msg_rows - visible.len() as u16;
            let msg_area = Rect { y: area.y + 1 + pad, height: msg_rows - pad, ..area };
            frame.render_widget(Paragraph::new(visible), msg_area);
        }
    }

    // Input line.
    let prompt = "> ";
    let prompt_style = if chat_focused {
        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(Color::DarkGray)
    };
    let avail = usize::from(input_row.width).saturating_sub(prompt.width() + 1);
    if ui.input.is_empty() {
        let hint = match (ui.role, ui.focus) {
            (Role::Host, Focus::Pane) => "Ctrl-] to chat",
            (Role::Host, Focus::Chat) => "chat · @claude … to prompt the agent · Ctrl-] back to pane",
            (Role::Guest, _) => "chat · @claude … to ask the agent",
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(prompt, prompt_style),
                Span::styled(hint, Style::new().fg(Color::DarkGray).add_modifier(Modifier::DIM)),
            ])),
            input_row,
        );
        return Some(Position::new(input_row.x + prompt.width() as u16, input_row.y))
            .filter(|p| p.x < input_row.right());
    }

    // Horizontal scroll so the cursor stays visible: walk back from the
    // cursor while the text still fits (O(visible width)).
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
    let row_w = usize::from(input_row.width);
    let mut shown = String::new();
    let mut shown_w = 0usize;
    for c in &ui.input[start..] {
        if shown_w > row_w {
            break;
        }
        shown_w += cw(c);
        shown.push(*c);
    }
    let text_style = if chat_focused { Style::new() } else { Style::new().fg(Color::Gray) };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(prompt, prompt_style),
            Span::styled(sanitize(&shown), text_style),
        ])),
        input_row,
    );
    let cx = input_row.x as usize + prompt.width() + before_cursor;
    (cx < usize::from(input_row.right())).then(|| Position::new(cx as u16, input_row.y))
}

fn draw_status(frame: &mut Frame, ui: &ChatUi, area: Rect) {
    if area.is_empty() {
        return;
    }
    let base = Style::new().bg(Color::DarkGray).fg(Color::White);
    let sep = Span::styled(" │ ", base.fg(Color::Gray));
    let mut spans = vec![Span::styled(
        format!(" {} ", sanitize(&ui.room_name)),
        base.add_modifier(Modifier::BOLD),
    )];
    spans.push(sep.clone());
    spans.push(Span::styled(
        match ui.role {
            Role::Host => "host",
            Role::Guest => "guest",
        },
        base,
    ));
    spans.push(sep.clone());
    let names: Vec<String> = ui
        .members
        .iter()
        .map(|m| {
            let mut n = sanitize(&m.name);
            if m.role == Role::Host {
                n.push_str("[h]");
            }
            n
        })
        .collect();
    spans.push(Span::styled(
        format!("{} online: {}", ui.members.len(), names.join(", ")),
        base,
    ));
    spans.push(sep.clone());
    spans.push(Span::styled(
        format!("@claude {}", ui.summon.as_str()),
        match ui.summon {
            Summon::Auto => base,
            Summon::Approve => base.fg(Color::Yellow),
            Summon::Off => base.fg(Color::LightRed),
        },
    ));
    if ui.locked {
        spans.push(sep.clone());
        spans.push(Span::styled("locked", base.fg(Color::LightRed)));
    }
    spans.push(sep.clone());
    let (label, color) = match ui.focus {
        Focus::Pane => (" PANE ", Color::Green),
        Focus::Chat => (" CHAT ", Color::Cyan),
    };
    spans.push(Span::styled(
        label,
        Style::new().bg(color).fg(Color::Black).add_modifier(Modifier::BOLD),
    ));
    if !ui.conn_status.is_empty() {
        spans.push(sep.clone());
        spans.push(Span::styled(sanitize(&ui.conn_status), base));
    }
    spans.push(sep);
    let keys = if ui.role == Role::Host {
        "^] focus  ^\\ collapse  ^Q quit"
    } else {
        "^\\ collapse  ^Q quit"
    };
    spans.push(Span::styled(keys, base.fg(Color::Gray)));
    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
}

#[cfg(test)]
mod tests;
