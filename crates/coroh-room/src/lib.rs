//! coroh-room: the host's room logic, **sans-IO**.
//!
//! [`Room`] is a pure state machine: feed it [`RoomInput`]s, get back
//! [`Effect`]s. It never touches the network, the PTY, or the clock (the
//! caller passes `now_ms`). The integration layer (coroh-cli) owns the IO and
//! executes effects. This keeps every moderation rule unit-testable.
//!
//! Also here: [`delivery`] — the harness-agnostic `@claude` delivery adapters
//! (ClaudeSocket primary, PtyStdin fallback). Those *do* IO, but behind the
//! [`delivery::DeliveryAdapter`] trait, driven by the integration layer when
//! the room emits [`Effect::Deliver`].
//!
//! ## Rules (DESIGN.md)
//! - Chat line parsing, in order: leading `/` → slash command; leading
//!   `@claude` (case-insensitive, followed by whitespace or end) → agent
//!   message; else human chat. Empty/whitespace lines are ignored.
//! - Every accepted line becomes a [`coroh_proto::ChatEntry`] with the next
//!   `seq`, appended to the log, and broadcast to **all** members (including
//!   the sender and the host).
//! - `@claude`: assign a [`MsgId`]. autosend on → status `Sent` + emit
//!   `Effect::Deliver`. autosend off → `AwaitingApproval`, host `/approve <id>`
//!   or `/deny <id> [reason]`. Muted senders: their `@claude` lines are
//!   `Rejected{"muted"}` and never delivered (their human chat is dropped with
//!   a Notice to them only).
//! - Status changes are broadcast as `HostMsg::Delivery` and update the stored
//!   entry so late joiners' `ChatHistory` shows the latest status.
//! - Commands. Anyone: `/who` (Notice to sender). Host only: `/autosend on|off`,
//!   `/mute <name|peer-prefix>`, `/unmute …`, `/kick …`, `/approve <id>`,
//!   `/deny <id> [reason]`. Non-host using host commands → Notice "host only".
//!   Mode changes / mutes / kicks produce a System chat line. Unknown command →
//!   Notice. (`/collapse` is client-local and never reaches the room.)
//! - Join: [`RoomInput::Hello`] validated against proto version, room secret,
//!   allowlist (if set), and the kicked set. Accept → `SendTo` Welcome,
//!   ChatHistory, Presence (to joiner), then `Broadcast` Presence + a System
//!   "x joined" line, and `Effect::SendSnapshot(peer)` (integration layer owns
//!   the screen). Reject → `SendTo` Denied + `Disconnect`.
//! - Any GuestMsg from a peer that hasn't completed Hello → Disconnect.
//! - Leave / Bye → remove, broadcast Presence + System line.
//! - Kick → `SendTo` Kicked + `Disconnect`, remember peer in the kicked set.
//! - Name collisions are allowed (identity is the PeerId); presence shows both.

use std::collections::HashSet;

use coroh_proto::{GridSize, GuestMsg, HostMsg, MsgId, PeerId, TimestampMs, DeliveryStatus};

pub mod delivery;

/// Static room configuration.
#[derive(Clone, Debug)]
pub struct RoomConfig {
    pub room_name: String,
    pub host: PeerId,
    pub host_name: String,
    /// If `Some`, Hello must carry exactly this secret.
    pub secret: Option<[u8; 16]>,
    /// If `Some`, only these peers (plus the host) may join.
    pub allowlist: Option<HashSet<PeerId>>,
    /// Initial `/autosend` state (DESIGN default: on).
    pub autosend: bool,
}

/// An `@claude` message ready for an adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMessage {
    pub id: MsgId,
    pub from: PeerId,
    pub from_name: String,
    /// The text with the leading `@claude` stripped and trimmed.
    pub text: String,
}

impl AgentMessage {
    /// The content actually handed to the agent, with coroh's sender label,
    /// e.g. `[coroh] alice (1a2b3c4d): add a cache`.
    pub fn labeled(&self) -> String {
        format!("[coroh] {} ({}): {}", self.from_name, self.from.short(), self.text)
    }
}

/// Inputs from the integration layer.
#[derive(Clone, Debug)]
pub enum RoomInput {
    /// A transport connection was established (identity from iroh). The peer
    /// is "pending" until its Hello arrives.
    Connected { peer: PeerId },
    /// A frame from a connected peer.
    Guest { peer: PeerId, msg: GuestMsg },
    /// Connection closed (any reason).
    Disconnected { peer: PeerId },
    /// The host typed a line in their own chat drawer.
    HostLine { text: String },
    /// A delivery adapter reported progress for an `@claude` message.
    DeliveryUpdate { id: MsgId, status: DeliveryStatus },
    /// The agent screen changed size (for Welcome of future joiners).
    GridChanged(GridSize),
}

/// Who a frame goes to. The host's own TUI is a recipient too, so the host
/// sees the same chat log as everyone (the integration layer routes
/// `Host`-addressed frames to its local UI instead of the network).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Peer(PeerId),
    /// The host's own UI.
    Host,
}

/// Outputs for the integration layer to execute, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Send to every joined guest **and** the host UI.
    Broadcast(HostMsg),
    /// Send to one recipient.
    SendTo(Target, HostMsg),
    /// Send the current screen snapshot to this peer (integration layer owns
    /// the PtyHost; it must use `snapshot_and_subscribe` for this peer).
    SendSnapshot(PeerId),
    /// Close this peer's connection (after flushing prior frames to it).
    Disconnect(PeerId),
    /// Hand this message to the delivery adapter. Results come back as
    /// `RoomInput::DeliveryUpdate`.
    Deliver(AgentMessage),
}

/// The room state machine.
pub struct Room {
    _todo: (),
}

impl Room {
    pub fn new(cfg: RoomConfig, grid: GridSize) -> Self {
        let _ = (cfg, grid);
        todo!()
    }

    /// Feed one input; returns effects in execution order.
    pub fn handle(&mut self, input: RoomInput, now_ms: TimestampMs) -> Vec<Effect> {
        let _ = (input, now_ms);
        todo!()
    }

    pub fn autosend(&self) -> bool {
        todo!()
    }

    /// Currently joined members, host first.
    pub fn members(&self) -> Vec<coroh_proto::Member> {
        todo!()
    }
}
