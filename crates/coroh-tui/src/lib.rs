//! coroh-tui: the composed client view (DESIGN.md "The shape").
//!
//! ```text
//! ┌ agent pane: mirrored screen (ScreenMirror), letterboxed ┐
//! ├ chat drawer: local chrome, from the chat log           ┤
//! │ 10:31 alice: …   10:32 bob → @claude: … ✓seen          │
//! │ > input line                                           │
//! └ status line: room · role · members · autosend · focus  ┘
//! ```
//!
//! **Rendering + key mapping only, no IO.** The integration layer owns the
//! terminal (crossterm raw mode / alternate screen), the event loop, and the
//! network; it calls [`draw`] every frame and [`ChatUi::handle_key`] for each
//! key event, then executes the returned [`UiAction`].
//!
//! ## Contract
//! - The agent pane renders [`coroh_mirror::ScreenMirror::screen`] at the
//!   PTY's fixed grid. If the area is smaller, clip (top-left anchored, keep
//!   the cursor row visible); if larger, letterbox. Never ask for a resize —
//!   except via [`ChatUi::pane_area`] which reports the pane size so the
//!   **host** may choose to size the PTY to it.
//! - Drawer height: fixed N rows (default 8) when expanded, 1 row (input only)
//!   when collapsed. Collapse never affects the PTY.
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

use coroh_mirror::ScreenMirror;
use coroh_proto::{ChatEntry, DeliveryStatus, Member, MsgId, Role};
use crossterm::event::KeyEvent;
use ratatui::{Frame, layout::Rect};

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

/// Local chat-drawer + view state. Owned by the integration layer.
pub struct ChatUi {
    _todo: (),
}

impl ChatUi {
    pub fn new(role: Role, room_name: String) -> Self {
        let _ = (role, room_name);
        todo!()
    }

    // --- model updates from HostMsg (integration layer calls these) ---
    pub fn set_history(&mut self, entries: Vec<ChatEntry>) {
        let _ = entries;
        todo!()
    }
    pub fn push_entry(&mut self, entry: ChatEntry) {
        let _ = entry;
        todo!()
    }
    pub fn update_delivery(&mut self, id: MsgId, status: DeliveryStatus) {
        let _ = (id, status);
        todo!()
    }
    pub fn set_presence(&mut self, members: Vec<Member>) {
        let _ = members;
        todo!()
    }
    /// Ephemeral local notice (shown in the drawer, not part of the log).
    pub fn notice(&mut self, text: String) {
        let _ = text;
        todo!()
    }
    /// Status-line flags.
    pub fn set_autosend(&mut self, on: bool) {
        let _ = on;
        todo!()
    }
    pub fn set_connection_status(&mut self, text: String) {
        let _ = text;
        todo!()
    }

    // --- input ---
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<UiAction> {
        let _ = key;
        todo!()
    }
    /// Bracketed paste: into the input (Chat) or the PTY (Pane).
    pub fn handle_paste(&mut self, text: String) -> Option<UiAction> {
        let _ = text;
        todo!()
    }
    pub fn focus(&self) -> Focus {
        todo!()
    }

    /// The agent-pane rect computed by the last [`draw`] (for host PTY sizing).
    pub fn pane_area(&self) -> Option<Rect> {
        todo!()
    }
}

/// Draw the full composed view.
pub fn draw(frame: &mut Frame, ui: &mut ChatUi, screen: &ScreenMirror) {
    let _ = (frame, ui, screen);
    todo!()
}
