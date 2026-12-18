//! coroh wire protocol: the frames exchanged between a host daemon and guests.
//!
//! This crate is the **seam** every other crate builds on. It owns:
//! - identity + ordering primitives ([`PeerId`], [`Seq`], [`MsgId`]),
//! - the two directional message enums ([`GuestMsg`] guest→host, [`HostMsg`]
//!   host→guest),
//! - the length-prefixed postcard codec ([`codec`]).
//!
//! Model (see DESIGN.md): the host is the single ordering point. Two shared
//! things travel on the wire: the agent **screen** (snapshot, then raw PTY
//! output deltas a guest feeds into its own terminal emulator) and the **chat
//! log** (append-only, host-sequenced). The chat drawer is never mirrored.
//!
//! Compatibility: bump [`PROTO_VERSION`] on any breaking change to these enums
//! (postcard is not self-describing; variant order matters — append only).

use serde::{Deserialize, Serialize};

pub mod codec;

/// Wire protocol version, sent in [`GuestMsg::Hello`] and [`HostMsg::Welcome`].
pub const PROTO_VERSION: u16 = 6;

/// Hard cap on one encoded frame (bytes, excluding the 4-byte length prefix).
/// Snapshots are the largest frames; a 500x200 screen with SGR fits easily.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// A participant's identity: the 32-byte iroh public key (ed25519).
/// The host is a peer too. `Display` shows a short hex prefix for UIs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    pub fn short(&self) -> String {
        hex::encode(&self.0[..4])
    }
}
impl std::fmt::Display for PeerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short())
    }
}
impl std::fmt::Debug for PeerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PeerId({})", self.short())
    }
}

/// Host-assigned, strictly increasing position in the chat log (starts at 1).
pub type Seq = u64;

/// Host-assigned id of an `@claude` message (unique per room). Used to track
/// its delivery status and as the approve/deny handle (`/approve <id>`).
pub type MsgId = u64;

/// Unix time in milliseconds.
pub type TimestampMs = u64;

/// Terminal grid size of the agent PTY. One fixed grid, sized by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridSize {
    pub rows: u16,
    pub cols: u16,
}

impl GridSize {
    /// Smallest grid any coroh component will create (vt100 panics on tiny
    /// grids with wide characters).
    pub const MIN: GridSize = GridSize { rows: 4, cols: 10 };
    /// Largest grid any coroh component will create (bounds allocation from a
    /// hostile peer's `Welcome`/`Snapshot`/`Resize`).
    pub const MAX: GridSize = GridSize { rows: 500, cols: 1000 };

    /// Clamp each dimension into `[MIN, MAX]`. Every component that creates
    /// an emulator or PTY from a size it didn't choose itself must call this.
    pub fn clamped(self) -> GridSize {
        GridSize {
            rows: self.rows.clamp(Self::MIN.rows, Self::MAX.rows),
            cols: self.cols.clamp(Self::MIN.cols, Self::MAX.cols),
        }
    }
}

/// Room-level role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Host,
    Guest,
}

/// A member as shown in presence lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub peer: PeerId,
    pub name: String,
    pub role: Role,
}

/// Who may summon the agent with `@claude` (host's `/summon`). The host's own
/// `@claude` lines are always delivered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Summon {
    /// Guests' `@claude` lines are delivered right away.
    #[default]
    Auto,
    /// Guests' `@claude` lines wait for the host's `/approve`.
    Approve,
    /// Guests can't summon the agent (they can still chat).
    Off,
}

impl Summon {
    pub fn as_str(self) -> &'static str {
        match self {
            Summon::Auto => "auto",
            Summon::Approve => "approve",
            Summon::Off => "off",
        }
    }
}

/// Delivery lifecycle of an `@claude` message (DESIGN.md "seen indicator").
/// Normal path: `Sent → Delivered → Seen`. With `/summon approve`:
/// `AwaitingApproval → (Sent → …) | Rejected`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryStatus {
    /// Host received it; held for host approval (`/summon approve`).
    AwaitingApproval,
    /// Host received it and is handing it to the delivery adapter.
    Sent,
    /// The adapter accepted it (socket write succeeded / stdin written).
    Delivered,
    /// The agent actually ingested it (Claude: `UserPromptSubmit` hook).
    Seen,
    /// Host denied it.
    Rejected { reason: String },
    /// The adapter failed.
    Failed { reason: String },
}

/// What kind of chat line this is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    /// Human ↔ human side-chat. Never reaches the agent.
    Human,
    /// A guest's message for the agent ([`Recipient::Agent`]); `text` is the
    /// message itself. `status` is the latest known delivery status (updates
    /// arrive as [`HostMsg::Delivery`]).
    ToAgent { id: MsgId, status: DeliveryStatus },
    /// Host/system notice (joins, leaves, mode changes, command replies that
    /// are meant for everyone).
    System,
}

/// One entry in the host-sequenced chat log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatEntry {
    pub seq: Seq,
    pub ts_ms: TimestampMs,
    /// `None` for system lines.
    pub from: Option<PeerId>,
    /// Display name at time of sending (names aren't unique; `from` is).
    pub from_name: String,
    pub kind: ChatKind,
    pub text: String,
}

/// What someone is drafting, for "is typing" indicators. Sent when it
/// changes and refreshed every couple of seconds while it lasts; receivers
/// drop a state that isn't refreshed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Typing {
    Idle,
    /// A chat line for the room.
    Room,
    /// A line for the agent.
    Agent,
}

/// Who a guest's chat line is for. Explicit, so nothing depends on how the
/// text starts (`@claude …` is only a chat-box shortcut for `Agent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recipient {
    /// The room: human side-chat, or a `/command` for the host.
    Room,
    /// The agent (subject to the host's `/summon` mode).
    Agent,
}

/// guest → host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuestMsg {
    /// First frame on a connection. `code` is the room's join code as the
    /// user typed it (the host normalizes case/dashes/look-alikes). The ticket
    /// only says where the room is; the code is what admits you, and the host
    /// rotates it on every kick. Identity comes from the transport (iroh key),
    /// never from this frame.
    Hello {
        proto: u16,
        name: String,
        code: Option<String>,
    },
    /// A line the guest typed, for `to`. A `Room` line starting with `/` is a
    /// command. `client_ref` is echoed back nowhere today; reserved for
    /// client-side dedupe.
    Chat { client_ref: u64, to: Recipient, text: String },
    /// Polite leave.
    Bye,
    /// What this guest is drafting (never the text).
    Typing(Typing),
}

/// host → guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    /// Reply to a valid Hello. Always followed by `ChatHistory`, `Presence`,
    /// and a `Snapshot` before any `Output`.
    Welcome {
        proto: u16,
        you: PeerId,
        host: PeerId,
        room_name: String,
        grid: GridSize,
    },
    /// Hello rejected (wrong join code, not allowlisted, proto mismatch, kicked).
    /// The host closes the connection after sending this.
    Denied { reason: String },
    /// Full chat log so far (late joiners), ascending by seq.
    ChatHistory(Vec<ChatEntry>),
    /// One new chat entry.
    Chat(ChatEntry),
    /// Delivery status changed for an `@claude` message.
    Delivery { id: MsgId, status: DeliveryStatus },
    /// Full presence list (sent on every membership change).
    Presence(Vec<Member>),
    /// A reply meant only for this guest (e.g. `/who`, command errors).
    Notice(String),
    /// Full screen state: feed `bytes` into a *fresh* emulator of size `grid`.
    /// `bytes` is a self-contained ANSI rendering (vt100 `state_formatted`).
    /// Every `Output` after it applies on top of it, in order.
    Snapshot { grid: GridSize, bytes: Vec<u8> },
    /// Raw PTY output since the previous Snapshot/Output.
    Output(Vec<u8>),
    /// PTY grid changed. A fresh `Snapshot` follows immediately.
    Resize(GridSize),
    /// The agent process exited.
    AgentExited { code: Option<i32> },
    /// You were removed. The host closes the connection after this.
    Kicked { reason: String },
    /// Room-wide settings guests display. Sent to a joiner after `Presence`
    /// and broadcast whenever a value changes.
    /// `locked`: no new guests can join (`/lock`).
    RoomState { summon: Summon, locked: bool },
    /// Someone else's drafting state (relayed, throttled, never the text).
    Typing { from: PeerId, name: String, typing: Typing },
    /// The host lets guests in by approval: show the guest `code` and wait.
    /// The guest tells the host the code (out of band); the host types it to
    /// admit them (`/admit CODE`), and `Welcome` follows. `Denied` if the
    /// request is turned down, times out or is pushed out.
    Pending { code: String, host_name: String },
    /// The room wants a join code and the Hello had none: ask the user for
    /// one and connect again. The host closes the connection after this.
    NeedCode,
    /// Host only (never sent to guests): who is waiting to be let in. Never
    /// carries their codes; the host has to hear those from the guest.
    JoinRequests(Vec<JoinRequest>),
}

/// A guest waiting for the host's approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    pub peer: PeerId,
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_host_and_guest() {
        let msgs = vec![
            HostMsg::Output(b"\x1b[31mhi".to_vec()),
            HostMsg::Chat(ChatEntry {
                seq: 1,
                ts_ms: 2,
                from: Some(PeerId([7; 32])),
                from_name: "alice".into(),
                kind: ChatKind::ToAgent { id: 3, status: DeliveryStatus::Sent },
                text: "@claude add a cache".into(),
            }),
        ];
        for m in msgs {
            let b = codec::encode(&m).unwrap();
            let (back, used): (HostMsg, usize) = codec::decode(&b).unwrap().unwrap();
            assert_eq!(used, b.len());
            assert_eq!(back, m);
        }
        let g = GuestMsg::Hello { proto: PROTO_VERSION, name: "bob".into(), code: Some("K7QM-3XPD".into()) };
        let b = codec::encode(&g).unwrap();
        assert_eq!(codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, g);
    }

    #[test]
    fn partial_frame_needs_more() {
        let b = codec::encode(&GuestMsg::Bye).unwrap();
        assert!(codec::decode::<GuestMsg>(&b[..b.len() - 1]).unwrap().is_none());
        assert!(codec::decode::<GuestMsg>(&b[..2]).unwrap().is_none());
    }
}
