//! coroh-tui: the composed client view (DESIGN.md "The shape").
//!
//! ```text
//! ┌ agent pane: mirrored screen (ScreenMirror), letterboxed ┐
//! │   … the room's chat shows in the agent's transcript …    │
//! │                              ┌ notices (this user only)  │
//! └ bar: [coroh ^]] with alice · ^\ invite                   ┘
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
//! - The bar is one row. Its left chip names where Enter sends now
//!   (`Ctrl-]` switches): `claude ^]` while the host's keys go to the agent
//!   (or a guest's line goes to `@claude`), `coroh ^]` while they go to the
//!   room's chat, `host ^]` while a guest watches the host's prompt box.
//! - Host keys: `Ctrl-]` switch focus; `Ctrl-\` show/hide the invite (the
//!   ticket and join code), and while it shows `c` copies `coroh join <ticket> <code>`
//!   (via [`ChatUi::take_copied`]) and `Esc` hides it. No quit key of its
//!   own: Ctrl-C twice in chat, or the agent exiting, ends it. In the chat input: Enter → `UiAction::SendLine`, Up/Down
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
//!   match → nothing hidden. In its place the guest types in a box of its own
//!   drawn over the pane, Claude-style: its bottom rule on Claude's (or, with
//!   none found, [`FOOTER_ROWS`] rows above the bottom), growing upward as the
//!   text wraps, up to Claude's own cap ([`prompt_box_cap`]), then scrolling
//!   with `↑ N more`. `Ctrl-]` cycles: Enter to the room, Enter to
//!   `@claude`, then watching the host's box (shown, the guest's own box put
//!   away, typing paused). The bar's chip names the mode.
//! - Key → PTY byte encoding (Pane focus) lives in `keys`.
//!
//! ## Implementation notes
//! - The pane is drawn with tui-term's `PseudoTerminal` (through a small
//!   row-map adapter for the clip and the hidden prompt box); its painted cursor is disabled —
//!   the *real* terminal cursor is placed by [`draw`] (in the input when
//!   Chat-focused, at the mirrored cursor when Pane-focused and visible).
//! - Reserved keys never reach the agent: `Ctrl-]`, `Ctrl-\`.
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

use coroh_proto::{GridSize, JoinRequest, Member, EndpointId, Role, Summon, Typing};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Padding, Paragraph},
};
use tui_term::widget::{Cursor, PseudoTerminal};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The faded backdrop behind a modal (xterm-256 greys).
const SCRIM_BG: Color = Color::Indexed(236);
const SCRIM_FG: Color = Color::Indexed(243);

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
/// While drafting, re-announce the state at most this often (on keystrokes).
const TYPING_REFRESH: Duration = Duration::from_secs(2);
/// No keystroke for this long: announce `Idle`.
const TYPING_IDLE: Duration = Duration::from_secs(4);
/// Someone else's state, not refreshed for this long, is dropped.
const TYPING_SHOW: Duration = Duration::from_secs(6);
/// Most other people's drafting states kept.
const MAX_TYPING: usize = 16;
/// Max notice lines kept for the pop-over.
const MAX_NOTICES: usize = 12;
/// Max input-history entries.
const MAX_HISTORY: usize = 100;

const CHIP_CLAUDE: Color = Color::Indexed(173);
/// Rows under Claude Code's prompt box (status line + mode line), assumed
/// when its bottom rule can't be found.
pub const FOOTER_ROWS: u16 = 2;
/// How far up from the bottom to look for Claude Code's bottom rule.
const FOOTER_SEARCH: u16 = 8;

/// Most text rows Claude Code's prompt box shows before it scrolls, for a
/// screen `rows` tall (measured at 24/40/60 rows: 7/15/25).
pub fn prompt_box_cap(rows: u16) -> u16 {
    (rows / 2).saturating_sub(5).max(1)
}
// Match the lavender pixel mark on the website (#b99aff).
const CHIP_COROH: Color = Color::Rgb(185, 154, 255);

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
    /// Send a chat line to the room (host: HostLine; guest: GuestMsg::Chat
    /// to `Recipient::Room`).
    SendLine(String),
    /// Guest only: a message for the agent (GuestMsg::Chat to
    /// `Recipient::Agent`), without any `@claude` the user typed.
    Ask(String),
    /// Host only: bytes for the PTY.
    PtyInput(Vec<u8>),
    Quit,
}

/// The host's admit card: type the code a waiting guest's screen shows.
#[derive(Default)]
struct Admit {
    /// What the host has typed so far (normalized, at most [`PAIR_LEN`]).
    input: String,
    /// The code sent as `/admit`, awaiting the room's answer.
    sent: Option<String>,
    /// The room's answer to a code that admitted no one.
    error: Option<String>,
}

/// Symbols in a pairing code (`coroh_room::PairCode`).
const PAIR_LEN: usize = 4;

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
    /// The room's ticket and, for a shared-code room, its join code.
    invite: Option<(String, Option<String>)>,
    /// Host: guests waiting to be let in (`/admit`).
    requests: Vec<JoinRequest>,
    /// Host: the admit card (Ctrl-\ while someone is waiting), if open.
    admit: Option<Admit>,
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
    /// First source row the pane shows (the clip).
    pane_row_off: u16,
    /// Our drafting state as last announced, and when.
    typing_out: Typing,
    typing_sent_at: Option<Instant>,
    /// Last keystroke that made us "typing".
    typing_active_at: Option<Instant>,
    /// A state to announce (see [`take_typing`](Self::take_typing)).
    typing_queue: Option<Typing>,
    /// The invite was drawn as a box over the pane this frame (else, with
    /// no room for one, it takes the bar).
    invite_boxed: bool,
    /// Claude's prompt box holds a draft (as of the last frame): the host's
    /// `@claude` from chat would land in it, so it waits.
    agent_draft: bool,
    /// The agent has bracketed paste on (as of the last frame).
    agent_bracketed: bool,
    /// This user's own id, if known (a guest's, from the connection).
    me: Option<EndpointId>,
    /// Others drafting: (who, name, state, when heard).
    others_typing: Vec<(EndpointId, String, Typing, Instant)>,
    /// Guest: Enter sends to the agent (`@claude …`) instead of the room.
    to_agent: bool,
    /// Screen row of the guest box's top rule (last draw), for notices.
    overlay_top: Option<u16>,
    /// Hide the agent's own prompt box (see [`find_prompt_box`]) in the pane.
    /// Default on for guests, who can't type into it; off while a guest
    /// watches it (the third `Ctrl-]` mode).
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
            pane_row_off: 0,
            typing_out: Typing::Idle,
            typing_sent_at: None,
            typing_active_at: None,
            typing_queue: None,
            others_typing: Vec::new(),
            requests: Vec::new(),
            admit: None,
            me: None,
            invite_boxed: false,
            agent_draft: false,
            agent_bracketed: false,
            to_agent: false,
            overlay_top: None,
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
        let members = &self.members;
        self.others_typing.retain(|(p, ..)| members.iter().any(|m| m.peer == *p));
    }

    /// This user's own id (so presence can leave it out).
    pub fn set_me(&mut self, me: EndpointId) {
        self.me = Some(me);
    }

    /// Everyone here but this user: the guests, for the host.
    fn others(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(move |m| match self.role {
            Role::Host => m.role != Role::Host,
            Role::Guest => Some(m.peer) != self.me,
        })
    }

    fn invite_visible(&self) -> bool {
        self.invite.is_some() && self.invite_shown
    }

    /// Open the invite card (the host's `/invite`), if there is one.
    pub fn show_invite(&mut self) {
        self.invite_shown |= self.invite.is_some();
    }

    fn hide_invite(&mut self) {
        self.invite_shown = false;
    }

    /// The command a guest runs: `coroh join <ticket>` (plus the code, for a
    /// shared-code room).
    fn invite_command(&self) -> Option<String> {
        let (ticket, code) = self.invite.as_ref()?;
        Some(match code {
            Some(code) => format!("coroh join {ticket} {code}"),
            None => format!("coroh join {ticket}"),
        })
    }

    fn copy_invite(&mut self) {
        if let Some(cmd) = self.invite_command() {
            self.copied = Some(cmd);
            self.flash("copied the invite");
        }
        self.hide_invite();
    }

    /// Host: who is waiting to be let in (`HostMsg::JoinRequests`).
    pub fn set_requests(&mut self, list: Vec<JoinRequest>) {
        let gone: Vec<String> =
            self.requests.iter().filter(|r| !list.iter().any(|n| n.peer == r.peer)).map(|r| sanitize(&r.name)).collect();
        self.requests = list;
        let Some(admit) = &mut self.admit else { return };
        // A request leaving while a code is out: that's the one admitted.
        if admit.sent.take().is_some()
            && let [name] = gone.as_slice()
        {
            admit.input.clear();
            self.flash(format!("let {name} in"));
        }
        if self.requests.is_empty() {
            self.admit = None;
        }
    }

    /// Open the admit card (if anyone is waiting).
    fn open_admit(&mut self) {
        if !self.requests.is_empty() {
            self.admit = Some(Admit::default());
            self.invite_shown = false;
        }
    }

    /// A key typed into the admit card. Sends `/admit CODE` once the code is
    /// complete.
    fn admit_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        let admit = self.admit.as_mut()?;
        match key.code {
            KeyCode::Esc => self.admit = None,
            KeyCode::Backspace => {
                admit.input.pop();
                admit.error = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => return self.admit_type(&c.to_string()),
            _ => {}
        }
        None
    }

    fn admit_type(&mut self, text: &str) -> Option<UiAction> {
        let admit = self.admit.as_mut()?;
        if admit.sent.is_some() {
            return None;
        }
        for c in text.chars().filter(char::is_ascii_alphanumeric) {
            if admit.input.len() < PAIR_LEN {
                admit.input.push(c.to_ascii_uppercase());
                admit.error = None;
            }
        }
        if admit.input.len() < PAIR_LEN {
            return None;
        }
        let code = admit.input.clone();
        admit.sent = Some(code.clone());
        Some(UiAction::SendLine(format!("/admit {code}")))
    }

    /// Someone else's drafting state (`HostMsg::Typing`).
    pub fn set_typing(&mut self, from: EndpointId, name: String, typing: Typing) {
        self.others_typing.retain(|(p, ..)| *p != from);
        if typing != Typing::Idle {
            if self.others_typing.len() >= MAX_TYPING {
                self.others_typing.remove(0);
            }
            self.others_typing.push((from, name, typing, Instant::now()));
        }
    }

    /// Our drafting state to announce, once per change or refresh.
    pub fn take_typing(&mut self) -> Option<Typing> {
        self.typing_queue.take()
    }

    fn want_typing(&mut self, state: Typing, now: Instant) {
        let stale = self.typing_sent_at.is_none_or(|t| now >= t + TYPING_REFRESH);
        if state != self.typing_out || (state != Typing::Idle && stale) {
            self.typing_out = state;
            self.typing_sent_at = Some(now);
            self.typing_queue = Some(state);
        }
    }

    /// After a key or paste: are we drafting, and for whom? The host typing
    /// into the agent's pane counts as drafting for the agent (Enter ends it).
    fn note_typing(&mut self, action: &Option<UiAction>) {
        let state = match self.focus {
            Focus::Pane => match action {
                Some(UiAction::PtyInput(b)) if b.as_slice() == b"\r" => Typing::Idle,
                Some(UiAction::PtyInput(_)) => Typing::Agent,
                _ => return,
            },
            Focus::Chat if self.input.is_empty() || self.watching() => Typing::Idle,
            Focus::Chat if self.role == Role::Guest && self.to_agent => Typing::Agent,
            Focus::Chat => Typing::Room,
        };
        let now = Instant::now();
        if state != Typing::Idle {
            self.typing_active_at = Some(now);
        }
        self.want_typing(state, now);
    }

    /// A notice for this user alone: pops over the pane for [`NOTICE_SECS`].
    pub fn notice(&mut self, text: String) {
        // The room's answer to the admit card's code goes in the card.
        if let Some(admit) = &mut self.admit
            && admit.sent.take().is_some()
        {
            admit.input.clear();
            admit.error = Some(text);
            return;
        }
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
    /// The room's invite. The first one opens the invite box (hosting just
    /// started); later ones (a rotated code) update it in place.
    pub fn set_invite(&mut self, ticket: String, code: Option<String>) {
        self.invite_shown |= self.invite.is_none();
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
        self.quit_armed.is_some()
            || self.notices_until.is_some()
            || self.flash.is_some()
            || self.typing_out != Typing::Idle
            || !self.others_typing.is_empty()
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
        if self.typing_out != Typing::Idle && self.typing_active_at.is_none_or(|t| now >= t + TYPING_IDLE) {
            self.want_typing(Typing::Idle, now);
        }
        let before = self.others_typing.len();
        self.others_typing.retain(|(.., at)| now < *at + TYPING_SHOW);
        changed |= self.others_typing.len() != before;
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
        let action = self.key(key);
        self.note_typing(&action);
        action
    }

    fn key(&mut self, key: KeyEvent) -> Option<UiAction> {
        if self.selection.is_some_and(|s| s.done) {
            self.selection = None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && let KeyCode::Char(c) = key.code {
            match c {
                ']' | '5' => {
                    if !self.invite_visible() && self.admit.is_none() {
                        self.toggle_target();
                    }
                    return None;
                }
                // Ctrl-\: the admit card while someone is waiting, else
                // the invite; again closes it.
                '\\' | '4' => {
                    if self.admit.is_some() {
                        self.admit = None;
                    } else if self.invite_visible() {
                        self.hide_invite();
                    } else if !self.requests.is_empty() {
                        self.open_admit();
                    } else if self.invite.is_some() {
                        self.invite_shown = true;
                    }
                    return None;
                }
                _ => {}
            }
        }
        // The admit card is modal too: it takes the code; Esc / Ctrl-C
        // close it (the guest keeps waiting).
        if self.admit.is_some() {
            if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
                self.admit = None;
                return None;
            }
            return self.admit_key(key);
        }
        // The invite box is modal: `c` copies, Esc / Ctrl-C close (Ctrl-\
        // too, above); every other key is swallowed.
        if self.invite_visible() {
            match key.code {
                KeyCode::Char('c' | 'C') if ctrl => self.hide_invite(),
                KeyCode::Char('c' | 'C') => self.copy_invite(),
                KeyCode::Esc => self.hide_invite(),
                _ => {}
            }
            return None;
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
        if self.watching() && key.code != KeyCode::Esc {
            self.flash("^] to type");
            return None;
        }
        match self.focus {
            Focus::Pane => key_to_bytes(&key, self.app_cursor).map(UiAction::PtyInput),
            Focus::Chat => self.chat_key(key),
        }
    }

    /// Ctrl-] / the chip: the host switches focus (agent ↔ room); a guest
    /// cycles room → `@claude` → watching the host's prompt box → room.
    fn toggle_target(&mut self) {
        match self.role {
            Role::Host => self.toggle_focus(),
            Role::Guest if self.watching() => {
                self.hide_prompt_box = true;
                self.to_agent = false;
            }
            Role::Guest if self.to_agent => self.hide_prompt_box = false,
            Role::Guest => self.to_agent = true,
        }
    }

    /// Guest watching the host's prompt box (its own box put away).
    pub fn watching(&self) -> bool {
        self.role == Role::Guest && !self.hide_prompt_box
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
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            // Shift/Alt-Enter (ESC CR, what Claude Code reads too) and Ctrl-J:
            // a new line, not send.
            KeyCode::Enter if shift || alt => {
                self.insert_str("\n");
            }
            KeyCode::Enter => return self.submit(),
            KeyCode::Esc => self.dismiss_notices(),
            KeyCode::Char(c) if ctrl => match c {
                'j' | 'J' => {
                    self.insert_str("\n");
                }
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
            // Between lines first (the guard moves the cursor when it can);
            // past the first/last line, history.
            KeyCode::Up if !self.move_line(-1) => self.history_prev(),
            KeyCode::Down if !self.move_line(1) => self.history_next(),
            _ => {}
        }
        None
    }

    /// Move the cursor to the same column of the previous (`-1`) or next
    /// (`1`) line of a multi-line input. False when there is no such line.
    fn move_line(&mut self, dir: i32) -> bool {
        let start_of = |i: usize| self.input[..i].iter().rposition(|&c| c == '\n').map_or(0, |p| p + 1);
        let end_of = |i: usize| self.input[i..].iter().position(|&c| c == '\n').map_or(self.input.len(), |p| i + p);
        let start = start_of(self.cursor);
        let col = self.cursor - start;
        let (s, e) = if dir < 0 {
            if start == 0 {
                return false;
            }
            (start_of(start - 1), start - 1)
        } else {
            let end = end_of(self.cursor);
            if end == self.input.len() {
                return false;
            }
            (end + 1, end_of(end + 1))
        };
        self.cursor = (s + col).min(e);
        true
    }

    /// Guest: Enter sends to the agent (`Ctrl-]` toggles).
    pub fn sends_to_agent(&self) -> bool {
        self.sending_to_agent()
    }
    /// Typing in coroh's own box over the pane: a guest unless watching,
    /// the host while chatting. (The bar takes the input if the box can't be
    /// drawn.)
    fn uses_overlay(&self) -> bool {
        match self.role {
            Role::Guest => !self.watching(),
            Role::Host => self.focus == Focus::Chat,
        }
    }

    /// Enter goes to the agent: the host's pane, or a guest's `@claude` mode.
    fn sending_to_agent(&self) -> bool {
        match self.role {
            Role::Host => self.focus == Focus::Pane,
            Role::Guest => self.to_agent && !self.watching(),
        }
    }

    /// The agent's prompt box is blanked: a guest not watching it, or the host
    /// while its own box covers it.
    fn blanks_prompt_box(&self) -> bool {
        match self.role {
            Role::Guest => self.hide_prompt_box,
            Role::Host => self.focus == Focus::Chat || self.hide_prompt_box,
        }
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
        // Client-local: never reaches the room.
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        let t = text.trim_start();
        // The host's @claude goes straight into the agent, typed as the host
        // (never through the room), unless it would land in a draft there.
        if self.role == Role::Host && addressed_to_agent(t) {
            let body = t[7..].trim();
            if body.is_empty() {
                self.flash("usage: @claude <message>");
                return None;
            }
            if self.agent_draft {
                self.flash("Claude has a draft: ^] to send or clear it first");
                return None;
            }
            let bytes = paste_and_submit(body, self.agent_bracketed);
            self.clear_input();
            self.history_pos = None;
            return Some(UiAction::PtyInput(bytes));
        }
        self.clear_input();
        self.history_pos = None;
        // The host's /invite opens the card rather than printing the ticket.
        if self.role == Role::Host && self.invite.is_some() && matches!(t.trim_end(), "/invite" | "/code") {
            self.show_invite();
            return None;
        }
        // Guest: `@claude …` asks the agent from either mode (a shortcut: the
        // wire says who it's for, not the text); in agent mode so does any
        // line but a room command.
        if self.role == Role::Guest {
            if addressed_to_agent(t) {
                let body = t[7..].trim();
                return if body.is_empty() {
                    self.flash("usage: @claude <message>");
                    None
                } else {
                    Some(UiAction::Ask(body.to_string()))
                };
            }
            if self.to_agent && !t.starts_with('/') {
                return Some(UiAction::Ask(text.trim().to_string()));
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

    /// Bracketed paste. Chat: line breaks are kept (as `\n`), tabs become
    /// spaces, other control
    /// chars are dropped, and the input is capped at [`MAX_INPUT_CHARS`] (a
    /// notice reports any truncation).
    /// Pane: `\n`/`\r\n` → `\r`, `\t` kept, every other control char (C0
    /// incl. `ESC`, DEL, C1) dropped — so the text can't contain an escape
    /// sequence, e.g. a premature end-of-paste marker. If the agent enabled
    /// bracketed paste (as of the last [`draw`]), the result is wrapped in
    /// `ESC[200~ … ESC[201~`; otherwise sent as-is.
    pub fn handle_paste(&mut self, text: String) -> Option<UiAction> {
        let action = self.paste(text);
        self.note_typing(&action);
        action
    }

    fn paste(&mut self, text: String) -> Option<UiAction> {
        if self.admit.is_some() {
            return self.admit_type(&text);
        }
        if text.is_empty() || self.invite_visible() {
            return None;
        }
        if self.watching() {
            self.flash("^] to type");
            return None;
        }
        match self.focus {
            Focus::Chat => {
                let cleaned: String = text
                    .replace("\r\n", "\n")
                    .chars()
                    .filter_map(|c| match c {
                        '\n' | '\r' => Some('\n'),
                        '\t' => Some(' '),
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
                    self.toggle_target();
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

    ui.agent_draft = agent_draft(screen);
    ui.agent_bracketed = screen.bracketed_paste();
    let pane_cursor = draw_pane(frame, ui, screen, pane);
    ui.overlay_top = None;
    let overlay_cursor = if ui.uses_overlay() { draw_overlay(frame, ui, screen) } else { None };
    let invite = admit_box(ui, pane).or_else(|| invite_box(ui, pane));
    ui.invite_boxed = invite.is_some();
    let bar_cursor = draw_bar(frame, ui, bar);
    let input_cursor = if ui.overlay_top.is_some() { overlay_cursor } else { bar_cursor };
    // Notices sit above the guest's box.
    let notice_area = match ui.overlay_top {
        Some(t) if t > pane.y => Rect { height: t - pane.y, ..pane },
        _ => pane,
    };
    draw_notices(frame, ui, notice_area);
    // The invite / admit card is modal: everything but it fades behind it.
    if let Some((r, body)) = invite {
        dim(frame.buffer_mut(), area);
        frame.render_widget(Clear, r);
        frame.render_widget(body, r);
    }

    let cursor = match ui.focus {
        _ if ui.invite_boxed => None,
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
    // coroh's own box covers it too: hide it so a taller draft can't peek out.
    let hidden = if ui.blanks_prompt_box() { find_prompt_box(screen) } else { None };
    let is_hidden = |r: u16| hidden.is_some_and(|(t, b)| (t..=b).contains(&r));
    // Keep the cursor row in view; if it's inside the hidden box, the row
    // past it (so the footer stays in view).
    // A guest typing in its own box near the bottom: keep the bottom in view.
    let anchor = match hidden {
        _ if ui.uses_overlay() => rows - 1,
        Some((_, b)) if is_hidden(crow) => b.saturating_add(1).min(rows - 1),
        _ => crow,
    };
    let row_off = if rows > h && anchor >= h { anchor.saturating_add(1).saturating_sub(h).min(rows - h) } else { 0 };
    ui.pane_rows.extend((row_off..row_off + h).map(|r| (!is_hidden(r)).then_some(r)));
    ui.pane_row_off = row_off;
    ui.pane_grid = Some(grid);
    let view = MappedScreen { screen, rows: &ui.pane_rows };
    frame.render_widget(PseudoTerminal::new(&view).cursor(Cursor::default().visibility(false)), grid);

    let vis_row = ui.pane_rows.iter().position(|&r| r == Some(crow))?;
    (!screen.hide_cursor() && ccol < w)
        .then(|| Position::new(grid.x.saturating_add(ccol), grid.y.saturating_add(vis_row as u16)))
}

/// The chip: where Enter sends now (`Ctrl-]` or a click switches).
fn chip(ui: &ChatUi) -> (&'static str, Color) {
    if ui.watching() {
        (" host ^] ", Color::Gray)
    } else if ui.sending_to_agent() {
        (" claude ^] ", CHIP_CLAUDE)
    } else {
        (" coroh ^] ", CHIP_COROH)
    }
}

/// "alice is typing…" for people whose drafts this user can't see: all of
/// them, except the host typing to the agent while a guest watches its box.
/// A name is orange when its draft is for the agent, yellow for the room.
fn typing_status(ui: &ChatUi, base: Style) -> Vec<Span<'static>> {
    let is_host = |p: &EndpointId| ui.members.iter().any(|m| m.peer == *p && m.role == Role::Host);
    let who: Vec<Span<'static>> = ui
        .others_typing
        .iter()
        .filter(|(p, _, t, _)| !(ui.watching() && *t == Typing::Agent && is_host(p)))
        .map(|(_, n, t, _)| {
            let c = if *t == Typing::Agent { CHIP_CLAUDE } else { Color::Yellow };
            Span::styled(sanitize(n), base.fg(c))
        })
        .collect();
    let text = |s: &str| Span::styled(s.to_string(), base.fg(Color::Yellow));
    match <[Span<'static>; 2]>::try_from(who) {
        Ok([a, b]) => vec![a, text(" and "), b, text(" are typing…")],
        Err(who) => match who.len() {
            0 => Vec::new(),
            1 => who.into_iter().chain([text(" is typing…")]).collect(),
            n => vec![text(&format!("{n} people are typing…"))],
        },
    }
}

/// Who else is here, one entry per identity: "ci-bot (bot) ×3".
fn presence_names(ui: &ChatUi) -> Vec<String> {
    let mut seen: Vec<(coroh_proto::IdentityId, String, usize)> = Vec::new();
    for m in ui.others() {
        match seen.iter_mut().find(|(i, ..)| *i == m.identity) {
            Some((_, _, n)) => *n += 1,
            None => seen.push((m.identity, display_name(&m.name, m.kind), 1)),
        }
    }
    seen.into_iter().map(|(_, name, n)| if n > 1 { format!("{name} ×{n}") } else { name }).collect()
}

/// A name as shown, with a plain-text "(bot)" for bots.
fn display_name(name: &str, kind: coroh_proto::Kind) -> String {
    match kind {
        coroh_proto::Kind::Bot => format!("{} (bot)", sanitize(name)),
        coroh_proto::Kind::Person => sanitize(name),
    }
}

/// Host: "alice is asking to join · /admit CODE".
fn requests_status(ui: &ChatUi, base: Style) -> Vec<Span<'static>> {
    let who: Vec<Span<'static>> =
        ui.requests
            .iter()
            .map(|r| {
                // A known peer (the host's own label) in green with a check.
                let name = display_name(&r.name, r.kind);
                let (name, c) = if r.known { (format!("{name} ✓"), Color::Green) } else { (name, Color::Yellow) };
                Span::styled(name, base.fg(c).add_modifier(Modifier::BOLD))
            })
            .collect();
    let text = |s: &str| Span::styled(s.to_string(), base.fg(Color::Yellow));
    let mut out = match <[Span<'static>; 2]>::try_from(who) {
        Ok([a, b]) => vec![a, text(" and "), b, text(" are asking to join")],
        Err(who) => match who.len() {
            0 => return Vec::new(),
            1 => who.into_iter().chain([text(" is asking to join")]).collect(),
            n => vec![text(&format!("{n} people are asking to join"))],
        },
    };
    out.push(text(" · "));
    out.push(Span::styled("^\\", base.fg(Color::White).add_modifier(Modifier::BOLD)));
    out.push(text(" let in"));
    out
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

    // Who else is here (not a count that includes you).
    let names = presence_names(ui);
    let mut status = Vec::new();
    match names.len() {
        0 if ui.role == Role::Host => status.push("no guests".to_string()),
        0 => status.push("no one else here".to_string()),
        1..=3 => status.push(format!("with {}", names.join(", "))),
        n => status.push(format!("with {} +{}", names[..3].join(", "), n - 3)),
    }
    let mut typing = requests_status(ui, base);
    let drafting = typing_status(ui, base);
    if !typing.is_empty() && !drafting.is_empty() {
        typing.push(Span::styled(" · ", base));
    }
    typing.extend(drafting);
    if ui.summon != Summon::Auto {
        status.push(format!("@claude {}", ui.summon.as_str()));
    }
    if ui.locked {
        status.push("locked".into());
    }
    if !ui.conn_status.is_empty() {
        status.push(sanitize(&ui.conn_status));
    }
    let flash = ui.flash.as_ref().map(|(t, _)| Span::styled(format!("{} · ", sanitize(t)), base.fg(Color::Green)));

    // The admit field takes the bar when there was no room for its card.
    if let Some(admit) = ui.admit.as_ref().filter(|_| !ui.invite_boxed) {
        spans.extend(flash);
        spans.push(Span::styled("code on their screen: ", base));
        spans.push(Span::styled(admit_field(admit), key));
        if let Some(e) = &admit.error {
            spans.push(Span::styled(format!("  {}", sanitize(e)), base.fg(Color::Red)));
        }
        spans.extend([Span::styled("   esc", key), Span::styled(" later", dim)]);
        frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
        return None;
    }
    // The invite takes the bar only when there was no room for its box.
    if ui.invite_visible()
        && !ui.invite_boxed
        && let Some((ticket, code)) = ui.invite.clone()
    {
        let copy_key = "   c";
        spans.extend(flash);
        let keys = [
            Span::styled(copy_key, key),
            Span::styled(" copy invite  ", dim),
            Span::styled("esc", key),
            Span::styled(" close", dim),
        ];
        let ticket = [Span::styled("ticket ", dim), Span::styled(sanitize(&ticket), key), Span::styled("  ", dim)];
        let code = code.map(|c| [Span::styled("code ", dim), Span::styled(sanitize(&c), key)]);
        let code_w = code.as_ref().map_or(0, |c| width_of(c));
        // The ticket only if the whole line fits (the copy has it anyway).
        if width_of(&spans) + width_of(&ticket) + code_w + width_of(&keys) <= usize::from(area.width) {
            spans.extend(ticket);
        }
        spans.extend(code.into_iter().flatten());
        spans.extend(keys);
        frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
        return None;
    }

    if ui.focus == Focus::Pane || ui.overlay_top.is_some() || ui.watching() {
        // Host with the agent focused, or typing in coroh's own box:
        // status left, keys right.
        spans.extend(flash);
        if !typing.is_empty() {
            spans.extend(typing);
            spans.push(Span::styled(" · ", base));
        }
        spans.push(Span::styled(status.join(" · "), base));
        // (While someone is waiting the status already says "^\ let in".)
        let right: Vec<Span<'static>> = if ui.role == Role::Guest || !ui.requests.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled("^\\", key), Span::styled(" invite ", dim)]
        };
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
    // One row: a line break shows as ↵.
    let shown_char = |c: char| if c == '\n' { '↵' } else { c };
    let cw = |c: &char| shown_char(*c).width().unwrap_or(0);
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
        shown.push(shown_char(*c));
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

/// Does `t` already address the agent (the room's strict `@claude` match:
/// `@claude` then end, whitespace or punctuation)?
/// `text` typed into the agent's prompt, then Enter. With bracketed paste
/// on it goes as one paste, so line breaks stay breaks rather than submits;
/// without, breaks become spaces. Other control characters are dropped, so
/// nothing can end the paste early or reach the agent as a key.
fn paste_and_submit(text: &str, bracketed: bool) -> Vec<u8> {
    let clean: String = text.chars().filter(|&c| c == '\n' || !c.is_control()).collect();
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~\r").into_bytes()
    } else {
        format!("{}\r", clean.replace('\n', " ")).into_bytes()
    }
}

/// Whether the agent's prompt box holds a draft: anything typed after its
/// `❯`, i.e. any visible character inside the box that isn't dim (Claude
/// draws its placeholder dim).
pub fn agent_draft(screen: &vt100::Screen) -> bool {
    let Some((top, bottom)) = find_prompt_box(screen) else { return false };
    let cols = screen.size().1.min(GridSize::MAX.cols);
    (top + 1..bottom).any(|row| {
        (0..cols).any(|col| {
            screen.cell(row, col).is_some_and(|c| {
                let t = c.contents();
                !c.dim() && t != "❯" && t.chars().any(|ch| !ch.is_whitespace())
            })
        })
    })
}

fn addressed_to_agent(t: &str) -> bool {
    let Some(rest) = t.get(..7).filter(|h| h.eq_ignore_ascii_case("@claude")).map(|_| &t[7..]) else {
        return false;
    };
    rest.chars().next().is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'))
}

/// `[start, end)` char ranges of `input`'s lines: split at `\n` (not part
/// of any range), then hard-wrapped to `width` columns.
fn wrap_ranges(input: &[char], width: usize) -> Vec<(usize, usize)> {
    let width = width.max(1);
    let mut out = Vec::new();
    let (mut start, mut w) = (0usize, 0usize);
    for (i, c) in input.iter().enumerate() {
        if *c == '\n' {
            out.push((start, i));
            start = i + 1;
            w = 0;
            continue;
        }
        let cw = c.width().unwrap_or(0);
        if w + cw > width && w > 0 {
            out.push((start, i));
            start = i;
            w = 0;
        }
        w += cw;
    }
    out.push((start, input.len()));
    out
}

/// The source row of Claude Code's bottom prompt rule: the host's box if it
/// was found, else the lowest rule near the bottom, else [`FOOTER_ROWS`]
/// above the bottom.
fn overlay_bottom(screen: &vt100::Screen, rows: u16, cols: u16) -> u16 {
    if let Some((_, b)) = find_prompt_box(screen) {
        return b;
    }
    let lowest = rows.saturating_sub(FOOTER_SEARCH);
    (lowest..rows)
        .rev()
        .find(|&r| rule_label(screen, r, cols).is_some())
        .unwrap_or(rows.saturating_sub(FOOTER_ROWS + 1))
}

/// The guest's own input box, drawn over the pane where Claude Code's is.
/// Returns the terminal cursor's position in it.
fn draw_overlay(frame: &mut Frame, ui: &mut ChatUi, screen: &vt100::Screen) -> Option<Position> {
    let grid = ui.pane_grid?;
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.min(GridSize::MAX.rows), cols.min(GridSize::MAX.cols));
    if rows < 4 || grid.width < 4 {
        return None;
    }
    let bottom = overlay_bottom(screen, rows, cols);
    let prefix = 2usize; // "❯ " / continuation indent, as Claude Code draws it
    let text_w = usize::from(grid.width).saturating_sub(prefix + 1).max(1);
    let lines = wrap_ranges(&ui.input, text_w);
    let cursor_line = lines.iter().rposition(|&(s, _)| s <= ui.cursor).unwrap_or(0);
    let shown = (lines.len() as u16).min(prompt_box_cap(rows)).min(bottom.saturating_sub(1)).max(1);
    // Room for a top rule and at least one text row above the bottom rule.
    let bottom = bottom.max(shown + 1).min(rows - 1);
    // Scroll so the cursor's line shows (the window ends at it, or at the end).
    let first = (cursor_line + 1).saturating_sub(usize::from(shown)).min(lines.len().saturating_sub(usize::from(shown)));
    let top = bottom.saturating_sub(shown + 1);

    let rule = Style::new().fg(Color::DarkGray);
    // The bar's chip says where Enter sends; the ❯ takes its color.
    let mode_style = Style::new().fg(if ui.sending_to_agent() { CHIP_CLAUDE } else { CHIP_COROH });
    let label = if first > 0 { format!(" ↑ {first} more ") } else { String::new() };
    let width = usize::from(grid.width);
    // Screen y of a source row, if it's on screen.
    let off = ui.pane_row_off;
    let y_of = |r: u16| r.checked_sub(off).filter(|&i| i < grid.height).map(|i| grid.y + i);
    let mut cursor = None;
    for r in top..=bottom {
        let Some(y) = y_of(r) else { continue };
        let area = Rect { x: grid.x, y, width: grid.width, height: 1 };
        let line = if r == top {
            let head = format!("───{label}");
            let fill = width.saturating_sub(head.width());
            Line::from(vec![
                Span::styled("───", rule),
                Span::styled(label.clone(), rule),
                Span::styled("─".repeat(fill), rule),
            ])
        } else if r == bottom {
            Line::from(Span::styled("─".repeat(width), rule))
        } else {
            let i = first + usize::from(r - top - 1);
            let lead = if i == 0 { Span::styled("❯ ", mode_style.add_modifier(Modifier::BOLD)) } else { Span::raw("  ") };
            let body = match lines.get(i) {
                _ if ui.input.is_empty() => {
                    if ui.quit_armed.is_some() {
                        Span::styled("press Ctrl-C again to quit", Style::new().fg(Color::Yellow))
                    } else if let Some((f, _)) = &ui.flash {
                        Span::styled(sanitize(f), Style::new().fg(Color::Green))
                    } else if ui.role == Role::Host {
                        Span::styled("chat with the room · ^] back to Claude", Style::new().fg(Color::DarkGray))
                    } else if ui.to_agent {
                        Span::styled("ask Claude · ^] to watch the host's prompt box", Style::new().fg(Color::DarkGray))
                    } else {
                        Span::styled("chat with the room · ^] to ask Claude", Style::new().fg(Color::DarkGray))
                    }
                }
                Some(&(s, e)) => Span::raw(sanitize(&ui.input[s..e].iter().collect::<String>())),
                None => Span::raw(""),
            };
            if i == cursor_line {
                let before: usize = lines.get(i).map_or(0, |&(s, _)| ui.input[s..ui.cursor].iter().map(|c| c.width().unwrap_or(0)).sum());
                let x = usize::from(grid.x) + prefix + before;
                if x < usize::from(grid.right()) {
                    cursor = Some(Position::new(x as u16, y));
                }
            }
            Line::from(vec![lead, body])
        };
        frame.render_widget(Clear, area);
        frame.render_widget(Paragraph::new(line), area);
        if r == top {
            ui.overlay_top = Some(y);
        }
    }
    cursor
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

/// The invite, as a box centred over the pane: the join command to send
/// (wrapped, never cut), the code on its own, and the keys. False when the
/// pane is too small for it (the bar shows it instead).
fn invite_box(ui: &ChatUi, pane: Rect) -> Option<(Rect, Paragraph<'static>)> {
    // A plain card on the scrim, no border: a box-drawing border sits in
    // the middle of its cells, so the card's background would show half a
    // cell outside it. Padding: 2 each side, 1 above/below; and at least
    // MARGIN columns / 1 row of scrim around it.
    const PAD_W: u16 = 4;
    const PAD_H: u16 = 2;
    const MARGIN: u16 = 2;
    let (_, code) = ui.invite.as_ref().filter(|_| ui.invite_shown)?;
    if pane.width < 30 + 2 * MARGIN {
        return None;
    }
    let cmd = sanitize(&ui.invite_command()?);
    let inner = (cmd.width().max(44) as u16).min(pane.width - PAD_W - 2 * MARGIN);
    let wrap = |text: &str, style: Style| {
        wrap_words(text, usize::from(inner)).into_iter().map(move |l| Line::styled(l, style))
    };
    let gray = Style::new().fg(Color::Gray);
    let faint = Style::new().fg(Color::DarkGray);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line<'static>> = vec![Line::styled("invite", Style::new().fg(CHIP_COROH).add_modifier(Modifier::BOLD))];
    lines.extend(wrap("Send this to whoever should join:", gray));
    lines.push(Line::raw(""));
    lines.extend(wrap(&cmd, bold));
    lines.push(Line::raw(""));
    match code {
        Some(code) => lines.push(Line::from(vec![Span::styled("join code ", gray), Span::styled(sanitize(code), bold)])),
        None => lines.extend(wrap("When someone asks to join, the bar below says so: press ^\\ and type the code their screen shows.", gray)),
    }
    lines.push(Line::raw(""));
    let k = Style::new().fg(CHIP_COROH).add_modifier(Modifier::BOLD);
    let mut keys = vec![Span::styled("c", k), Span::styled(" copy   ", faint), Span::styled("esc", k), Span::styled(" close", faint)];
    if inner >= 37 {
        keys.extend([Span::styled("   ", faint), Span::styled("^\\", k), Span::styled(" shows it again", faint)]);
    }
    lines.push(Line::from(keys));
    let h = lines.len() as u16 + PAD_H;
    if h + 2 > pane.height {
        return None;
    }
    let w = inner + PAD_W;
    let r = Rect { x: pane.x + (pane.width - w) / 2, y: pane.y + (pane.height - h) / 2, width: w, height: h };
    let body = Paragraph::new(lines).block(Block::new().padding(Padding::new(2, 2, 1, 1)));
    Some((r, body))
}

/// The admit card: who is waiting, and a field for the code their screen
/// shows. Without room for it, the bar shows the field.
fn admit_box(ui: &ChatUi, pane: Rect) -> Option<(Rect, Paragraph<'static>)> {
    const PAD_W: u16 = 4;
    const PAD_H: u16 = 2;
    const MARGIN: u16 = 2;
    let admit = ui.admit.as_ref()?;
    if pane.width < 34 + 2 * MARGIN {
        return None;
    }
    let inner = 44u16.min(pane.width - PAD_W - 2 * MARGIN);
    let wrap = |text: &str, style: Style| {
        wrap_words(text, usize::from(inner)).into_iter().map(move |l| Line::styled(l, style))
    };
    let gray = Style::new().fg(Color::Gray);
    let faint = Style::new().fg(Color::DarkGray);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let k = Style::new().fg(CHIP_COROH).add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line<'static>> =
        vec![Line::styled("let someone in", Style::new().fg(CHIP_COROH).add_modifier(Modifier::BOLD))];
    for r in ui.requests.iter().take(4) {
        let name = display_name(&r.name, r.kind);
        let (who, what) = if r.known {
            (Span::styled(format!("{name} ✓"), bold.fg(Color::Green)), "known peer, ")
        } else {
            (Span::styled(name, bold.fg(Color::Yellow)), "")
        };
        lines.push(Line::from(vec![
            who,
            Span::styled(format!(" ({what}{}) is asking to join", r.identity.short()), gray),
        ]));
    }
    lines.push(Line::raw(""));
    lines.extend(wrap("Ask them for the code on their screen and type it. Only let in people you know.", gray));
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![Span::styled("code  ", gray), Span::styled(admit_field(admit), bold)]));
    match &admit.error {
        Some(e) => lines.extend(wrap(&sanitize(e), Style::new().fg(Color::Red))),
        None if admit.sent.is_some() => lines.push(Line::styled("checking…", faint)),
        None => lines.push(Line::raw("")),
    }
    lines.push(Line::raw(""));
    let mut keys = vec![Span::styled("esc", k), Span::styled(" later", faint)];
    if inner >= 40 {
        keys.extend([Span::styled("   /reject <name>", k), Span::styled(" turns them away", faint)]);
    }
    lines.push(Line::from(keys));
    let h = lines.len() as u16 + PAD_H;
    if h + 2 > pane.height {
        return None;
    }
    let w = inner + PAD_W;
    let r = Rect { x: pane.x + (pane.width - w) / 2, y: pane.y + (pane.height - h) / 2, width: w, height: h };
    Some((r, Paragraph::new(lines).block(Block::new().padding(Padding::new(2, 2, 1, 1)))))
}

/// The code typed so far, padded with `_`: `K7__`.
fn admit_field(admit: &Admit) -> String {
    let mut s: String = admit.input.chars().flat_map(|c| [c, ' ']).collect();
    for _ in admit.input.len()..PAIR_LEN {
        s.push_str("_ ");
    }
    s.trim_end().to_string()
}

/// Fade everything in `area` so a modal on top reads as the only live thing:
/// a dark grey scrim with grey text and no emphasis, the same on light and
/// dark themes. Done by hand rather than with `Modifier::DIM`, which some
/// terminals ignore and which leaves backgrounds as they are.
fn dim(buf: &mut Buffer, area: Rect) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_style(Style::reset().fg(SCRIM_FG).bg(SCRIM_BG));
            }
        }
    }
}

/// Wrap `text` to `width` columns between words; a word wider than a line
/// is hard-wrapped.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let sep = usize::from(!cur.is_empty());
        if cur.width() + sep + word.width() <= width {
            if sep == 1 {
                cur.push(' ');
            }
            cur.push_str(word);
            continue;
        }
        if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        let mut parts = wrap(word, width);
        cur = parts.pop().unwrap_or_default();
        out.extend(parts);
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
