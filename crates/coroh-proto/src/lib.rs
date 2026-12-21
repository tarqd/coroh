//! coroh wire protocol: the frames exchanged between a host and guests.
//!
//! This crate is the **seam** every other crate builds on. It owns:
//! - who's who: [`EndpointId`] (a connection's transport key) and
//!   [`IdentityId`] (a person's or bot's long-lived key), plus the signed
//!   proofs that tie them together ([`crypto`]; docs/identity.md),
//! - the ordering primitive [`Seq`],
//! - the two directional message enums ([`GuestMsg`] guest→host, [`HostMsg`]
//!   host→guest),
//! - the length-prefixed postcard codec ([`codec`]).
//!
//! Model (DESIGN.md "Wire protocol"): the host is the single ordering point.
//! One shared thing travels on the wire: the **chat log** (append-only,
//! host-sequenced, each line signed by its sender), plus presence and
//! admission. Each room says what it shares ([`RoomKind`] in `Welcome`).
//! A [`RoomKind::CoClaude`] room also carries the host's **transcript rows**
//! ([`Row`], [`HostMsg::Rows`], [`HostMsg::RowHistory`]) and the host
//! session's state ([`SessionInfo`]); rows are host-sequenced in their own
//! space, apart from chat. A `CoClaude` room can also share the host's
//! code ([`sync`], protocol v9): the grant travels on the control stream
//! ([`HostMsg::Code`]), requests and answers on their own SYNC streams
//! (coroh-net's stream contract). It can share TCP ports on the host's
//! loopback too ([`forward`], protocol v10): the list travels on the
//! control stream ([`HostMsg::Ports`]), each forwarded connection on a
//! forward stream of its own. A guest can offer the host commits back
//! ([`offer`], protocol v11): the offers and their states travel on the
//! control stream ([`GuestMsg::Offer`], [`HostMsg::OfferState`]), a taken
//! offer's pack on a PUSH stream the guest opens when the host asks.
//!
//! Compatibility: bump [`PROTO_VERSION`] on any breaking change to these enums
//! (postcard is not self-describing; variant order matters). Both sides
//! refuse a version that isn't exactly theirs. [`GuestMsg::Hello`] (variant
//! 0, `proto` its first field) and [`HostMsg::Denied`] (variant 1) never move
//! or change shape, so any version can say why it refuses another; every
//! other variant may be renumbered on a bump. The `refusal_frames_are_pinned`
//! test holds the first two to that.

use serde::{Deserialize, Serialize};

pub mod codec;
pub mod crypto;
pub mod forward;
pub mod offer;
pub mod sync;
pub mod text;

pub use crypto::{HostProof, IdentityProof, MsgSig, Sig, Signed};
pub use forward::FwdReq;
pub use offer::{OfferEntry, OfferPhase, OfferRefusal, OfferState, PushHead};
pub use sync::{CodeGrant, Oid, SyncReq, SyncResp};

/// Wire protocol version, sent in [`GuestMsg::Hello`] and [`HostMsg::Welcome`].
pub const PROTO_VERSION: u16 = 11;

/// Hard cap on one encoded frame (bytes, excluding the 4-byte length prefix).
/// `ChatHistory` and `RowHistory` are the largest frames; see coroh-room's
/// `worst_case_history_frame` test.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// Most bytes of `Prompt` and `Reply` row text. The host cuts longer text
/// and sets [`Row::truncated`].
pub const ROW_TEXT_MAX: usize = 128 * 1024;
/// Most characters of a `Tool` row's one-line summary.
pub const TOOL_SUMMARY_MAX: usize = 200;
/// Most bytes of a `ToolResult` row's text.
pub const TOOL_RESULT_MAX: usize = 8 * 1024;
/// Most characters of a tool name. Wide enough for Claude Code's MCP names
/// (`mcp__<server>__<tool>`, where the server id alone can be a 36-char
/// uuid); the host cuts a longer name and ends it with `…`, so a row is
/// never lost to its tool's name.
pub const TOOL_NAME_MAX: usize = 128;
/// A `RowHistory` frame closes before the next row would take its rows'
/// text past this many bytes (one row near [`ROW_TEXT_MAX`] always fits).
pub const ROW_HISTORY_CHUNK_BYTES: usize = 256 * 1024;
/// Most rows in one [`HostMsg::Rows`] frame (and in one batch the host's
/// client hands the room).
pub const ROW_BATCH_MAX: usize = 64;
/// Most bytes of summed row text in one [`HostMsg::Rows`] frame. Twice the
/// daemon's 1 MiB `/v1/rows` body cap (cleaning a tab, two bytes as JSON
/// `\t`, into four spaces is the only growth), so a full batch always fits
/// [`MAX_FRAME`]; coroh-room's `worst_case_rows_frame` test pins it.
pub const ROW_BATCH_BYTES: usize = 2 * 1024 * 1024;

/// A connection's transport key: the 32-byte iroh public key (ed25519) that
/// QUIC/TLS authenticates. Fresh per session (a saved room keeps its own).
/// Who is behind it is an [`IdentityId`], proven separately.
/// `Display` shows a short hex prefix for UIs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EndpointId(pub [u8; 32]);

impl EndpointId {
    pub fn short(&self) -> String {
        hex::encode(&self.0[..4])
    }
}
impl std::fmt::Display for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short())
    }
}
impl std::fmt::Debug for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EndpointId({})", self.short())
    }
}

/// A person's or bot's long-lived key (ed25519 public key). It never touches
/// the network: it signs proofs that tie it to endpoints ([`crypto`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IdentityId(pub [u8; 32]);

impl IdentityId {
    pub fn short(&self) -> String {
        hex::encode(&self.0[..4])
    }
}
impl std::fmt::Display for IdentityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short())
    }
}
impl std::fmt::Debug for IdentityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "IdentityId({})", self.short())
    }
}

/// What an identity says it is. Self-declared (signed, so nothing in between
/// can change it); a host's own setting for a known peer wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Person,
    Bot,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Person => "person",
            Kind::Bot => "bot",
        }
    }
}

/// Host-assigned, strictly increasing position in the chat log (starts at 1).
pub type Seq = u64;

/// Unix time in milliseconds.
pub type TimestampMs = u64;

/// Room-level role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Host,
    Guest,
}

/// A member as shown in presence lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// This connection. One identity can have several (instances).
    pub peer: EndpointId,
    pub identity: IdentityId,
    pub kind: Kind,
    pub name: String,
    pub role: Role,
}

/// What a room shares, said in [`HostMsg::Welcome`] so a client knows what
/// it joined and can refuse a kind it can't show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomKind {
    /// Admission, chat and presence only. This is what `coroh host` hosts.
    Chat,
    /// A host sharing a Claude Code session: chat plus transcript rows and
    /// session state (docs/co-clauding-plan.md, Phase 2). A chat-only
    /// client refuses such a room with a clear message.
    CoClaude,
}

/// What kind of chat line this is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    /// A person's (or bot's) line, signed by its sender.
    Human,
    /// Host/system notice (joins, leaves, room changes, command replies that
    /// are meant for everyone). Unsigned: as trustworthy as the host.
    System,
}

/// One entry in the host-sequenced chat log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatEntry {
    pub seq: Seq,
    pub ts_ms: TimestampMs,
    /// `None` for system lines.
    pub from: Option<EndpointId>,
    /// Display name at time of sending (names aren't unique; `from` is).
    pub from_name: String,
    pub kind: ChatKind,
    pub text: String,
    /// The sender's signature over this line (chat lines; `None` for system
    /// lines). Lets anyone check who wrote it without trusting the host:
    /// [`crypto::verify_entry`].
    pub signed: Option<Signed>,
}

/// What someone is drafting, for "is typing" indicators. Sent when it
/// changes and refreshed every couple of seconds while it lasts; receivers
/// drop a state that isn't refreshed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Typing {
    Idle,
    /// A chat line for the room.
    Room,
}

/// guest → host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuestMsg {
    /// First frame on a connection. `code` is a join code as the user typed
    /// it, for rooms that use one (the host normalizes case/dashes/
    /// look-alikes). The endpoint comes from the transport; `identity`
    /// proves who is behind it, for this room only.
    Hello {
        proto: u16,
        name: String,
        code: Option<String>,
        identity: IdentityProof,
    },
    /// A line the guest typed. A line starting with `/` is a command.
    /// `client_ref` is the sender's own counter on this connection (it must
    /// go up) and `sig` signs the line ([`crypto::chat_message`]); `text`
    /// must already be clean ([`text::clean_chat`]): the host refuses a line
    /// rather than change signed text.
    Chat { client_ref: u64, text: String, sig: MsgSig },
    /// Polite leave.
    Bye,
    /// What this guest is drafting (never the text).
    Typing(Typing),
    /// `CoClaude` rooms (protocol v11): offer the host one commit. `n` is
    /// this guest's own number for it (each above the last), `tip` the
    /// commit, `base` the host commit it builds on, `commits` how many the
    /// pack would carry ([`offer::check_offer`]). Ids and a count only: no
    /// text.
    Offer { n: u32, tip: Oid, base: Oid, commits: u32 },
    /// Take back offer `n`.
    OfferWithdraw { n: u32 },
}

/// host → guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    /// Reply to a valid Hello. Always followed by `ChatHistory`, `Presence`
    /// and `RoomState` (and in a `CoClaude` room `Session` and
    /// `RowHistory`).
    Welcome {
        proto: u16,
        you: EndpointId,
        /// The room's endpoint (the host's member id).
        host: EndpointId,
        /// Who is hosting, proven for this connection. A guest must check it
        /// ([`HostProof::verify`]) and hang up if it fails.
        host_proof: HostProof,
        /// What this room shares. A client that can't show it hangs up.
        kind: RoomKind,
    },
    /// Hello rejected (wrong join code, not allowlisted, proto mismatch, kicked).
    /// The host closes the connection after sending this.
    Denied { reason: String },
    /// Full chat log so far (late joiners), ascending by seq.
    ChatHistory(Vec<ChatEntry>),
    /// One new chat entry.
    Chat(ChatEntry),
    /// Full presence list (sent on every membership change).
    Presence(Vec<Member>),
    /// A reply meant only for this guest (e.g. `/who`, command errors).
    Notice(String),
    /// You were removed. The host closes the connection after this.
    Kicked { reason: String },
    /// Room-wide settings guests display. Sent to a joiner after `Presence`
    /// and broadcast whenever a value changes.
    /// `locked`: no new guests can join (`/lock`).
    RoomState { locked: bool },
    /// Someone else's drafting state (relayed, throttled, never the text).
    Typing { from: EndpointId, name: String, typing: Typing },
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
    /// `CoClaude` rooms: the new transcript rows one batch from the host's
    /// client added, ascending by seq, never empty ([`check_rows`]).
    Rows(Vec<Row>),
    /// `CoClaude` rooms: the recent rows, sent to a joiner after `Session`,
    /// ascending by seq, in chunks; the last chunk has `done: true` (an
    /// empty log is one empty chunk with `done: true`).
    RowHistory { rows: Vec<Row>, done: bool },
    /// `CoClaude` rooms: the host session's state. Sent to a joiner after
    /// `RoomState` and broadcast whenever it changes.
    Session(SessionInfo),
    /// `CoClaude` rooms: what the host shares of its code. Sent to a joiner
    /// directly after `Session` when `grant` is not empty, and broadcast
    /// whenever the grant, or (with `commits` on) HEAD or its branch,
    /// changes. `head` and `branch` are `None` and empty unless `commits`
    /// is on ([`sync::check_code`]); `head` is also `None` in a repository
    /// with no commits yet.
    Code { grant: CodeGrant, head: Option<Oid>, branch: String },
    /// `CoClaude` rooms: the TCP ports the host shares on its own loopback.
    /// Sent to a joiner directly after `Code` when the list is not empty,
    /// and broadcast to every joined guest whenever it changes; an empty
    /// list means nothing is shared. At most [`forward::PORTS_MAX`],
    /// strictly ascending, no 0 ([`forward::check_ports`]).
    Ports { ports: Vec<u16> },
    /// `CoClaude` rooms (protocol v11): whether the host takes offers now.
    /// Sent to a joiner directly after `Ports` while it does, and broadcast
    /// whenever it changes.
    Offers { open: bool },
    /// `CoClaude` rooms: what became of this guest's offer `n`, or (with
    /// [`OfferState::Take`]) the host's ask to send it on a PUSH stream.
    OfferState { n: u32, state: OfferState },
    /// Host only (never sent to guests): the room's offers, as
    /// `JoinRequests` is for join requests.
    OfferList(Vec<OfferEntry>),
}

/// One row of the host's Claude Code transcript, as a `CoClaude` room
/// shares it: one content block of one transcript entry.
///
/// Rows are **not signed** one by one. They are as trustworthy as the host,
/// like system chat lines: the connection is to the host's endpoint, and
/// [`HostMsg::Welcome`]'s `host_proof` binds that endpoint to the host's
/// identity. A receiver checks every row with [`Row::check`] and hangs up
/// on one that fails.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// Host-assigned, strictly increasing, starting at 1; its own space,
    /// apart from chat [`Seq`]s.
    pub seq: Seq,
    pub ts_ms: TimestampMs,
    /// The transcript entry's uuid.
    pub id: [u8; 16],
    /// The content block's index within that entry.
    pub idx: u16,
    pub kind: RowKind,
    /// [`text::clean_block`]ed for `Prompt`, `Reply` and `ToolResult`; one
    /// [`text::clean_line`] summary for `Tool`. Bounds: [`ROW_TEXT_MAX`],
    /// [`TOOL_SUMMARY_MAX`], [`TOOL_RESULT_MAX`].
    pub text: String,
    /// The host cut `text` to fit its bound.
    pub truncated: bool,
}

/// What a [`Row`] holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowKind {
    /// What the host typed to Claude.
    Prompt,
    /// Claude's text.
    Reply,
    /// A tool call; the row's text is a one-line summary.
    Tool { name: String },
    /// A tool's output. Only sent while [`SessionInfo::tool_results`] is on.
    ToolResult { name: String, is_error: bool },
}

/// Why a [`Row`] fails [`Row::check`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RowError {
    #[error("row text is too long")]
    TooLong,
    #[error("row text isn't clean")]
    NotClean,
    #[error("tool name is empty, too long or not clean")]
    BadName,
    /// A batch is empty, holds too many rows or too much text, or its seqs
    /// don't strictly ascend ([`check_rows`]).
    #[error("row batch is empty, too big or out of order")]
    BadBatch,
}

/// Checks a [`HostMsg::Rows`] batch: not empty, at most [`ROW_BATCH_MAX`]
/// rows and [`ROW_BATCH_BYTES`] of summed text, seqs strictly ascending, and
/// every row passing [`Row::check`].
pub fn check_rows(rows: &[Row]) -> Result<(), RowError> {
    if rows.is_empty() || rows.len() > ROW_BATCH_MAX {
        return Err(RowError::BadBatch);
    }
    if rows.iter().map(|r| r.text.len()).sum::<usize>() > ROW_BATCH_BYTES {
        return Err(RowError::BadBatch);
    }
    if rows.windows(2).any(|w| w[1].seq <= w[0].seq) {
        return Err(RowError::BadBatch);
    }
    rows.iter().try_for_each(Row::check)
}

impl Row {
    /// Size and cleanliness: `Prompt`/`Reply` text within [`ROW_TEXT_MAX`]
    /// bytes and [`text::is_clean_block`]; `ToolResult` within
    /// [`TOOL_RESULT_MAX`] bytes and clean; `Tool` text within
    /// [`TOOL_SUMMARY_MAX`] chars and equal to its [`text::clean_line`];
    /// tool names non-empty, within [`TOOL_NAME_MAX`] chars and equal to
    /// their `clean_line`.
    pub fn check(&self) -> Result<(), RowError> {
        let block = |max: usize| {
            if self.text.len() > max {
                Err(RowError::TooLong)
            } else if !text::is_clean_block(&self.text) {
                Err(RowError::NotClean)
            } else {
                Ok(())
            }
        };
        let name_ok = |name: &str| {
            if !name.is_empty() && name.chars().count() <= TOOL_NAME_MAX && text::clean_line(name) == name {
                Ok(())
            } else {
                Err(RowError::BadName)
            }
        };
        match &self.kind {
            RowKind::Prompt | RowKind::Reply => block(ROW_TEXT_MAX),
            RowKind::ToolResult { name, .. } => {
                name_ok(name)?;
                block(TOOL_RESULT_MAX)
            }
            RowKind::Tool { name } => {
                name_ok(name)?;
                if self.text.chars().count() > TOOL_SUMMARY_MAX {
                    Err(RowError::TooLong)
                } else if text::clean_line(&self.text) != self.text {
                    Err(RowError::NotClean)
                } else {
                    Ok(())
                }
            }
        }
    }
}

/// The host's Claude Code session, as guests see it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub status: SessionStatus,
    /// Tool results are shared from now on ([`RowKind::ToolResult`]).
    /// Turning this on never sends earlier results.
    pub tool_results: bool,
}

/// What the host's Claude is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionStatus {
    #[default]
    Idle,
    /// A turn is running.
    Busy,
    /// Claude is waiting on the host (a permission prompt, a question).
    Waiting,
}

/// A guest waiting for the host's approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    pub peer: EndpointId,
    pub identity: IdentityId,
    /// After the host's own setting for a known peer.
    pub kind: Kind,
    /// The host's own label for a known peer, else the name they gave.
    pub name: String,
    /// A peer the host saved (`coroh peer`): `name` is the host's label.
    pub known: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_host_and_guest() {
        let key = crypto::SigningKey::from_bytes(&[4; 32]);
        let host_proof = HostProof::sign(&key, Kind::Person, &EndpointId([2; 32]), &EndpointId([1; 32]));
        let msgs = vec![
            HostMsg::Welcome {
                proto: PROTO_VERSION,
                you: EndpointId([1; 32]),
                host: EndpointId([2; 32]),
                host_proof,
                kind: RoomKind::Chat,
            },
            HostMsg::Chat(ChatEntry {
                seq: 1,
                ts_ms: 2,
                from: Some(EndpointId([7; 32])),
                from_name: "alice".into(),
                kind: ChatKind::Human,
                text: "add a cache\nplease".into(),
                signed: None,
            }),
        ];
        for m in msgs {
            let b = codec::encode(&m).unwrap();
            let (back, used): (HostMsg, usize) = codec::decode(&b).unwrap().unwrap();
            assert_eq!(used, b.len());
            assert_eq!(back, m);
        }
        let identity = IdentityProof::sign(&key, Kind::Person, &EndpointId([1; 32]), &EndpointId([2; 32]));
        let g = GuestMsg::Hello { proto: PROTO_VERSION, name: "bob".into(), code: Some("K7QM-3XPD".into()), identity };
        let b = codec::encode(&g).unwrap();
        assert_eq!(codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, g);
    }

    /// A host of any version must decode any guest's Hello far enough to
    /// read `proto`, and any guest must decode the host's `Denied`; see the
    /// compatibility rule in the crate docs. Postcard writes the variant
    /// index as a varint, then the fields in order.
    #[test]
    fn refusal_frames_are_pinned() {
        let key = crypto::SigningKey::from_bytes(&[4; 32]);
        let identity = IdentityProof::sign(&key, Kind::Person, &EndpointId([1; 32]), &EndpointId([2; 32]));
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: "bob".into(), code: None, identity: identity.clone() };
        let b = codec::encode(&hello).unwrap();
        let mut want = vec![0x00];
        want.extend_from_slice(&postcard::to_allocvec(&PROTO_VERSION).unwrap());
        assert_eq!(&b[4..4 + want.len()], &want[..], "Hello must be variant 0 with proto first");
        // The rest of its shape: name, optional code, identity proof, in order.
        let fields = postcard::to_allocvec(&(PROTO_VERSION, "bob", None::<String>, &identity)).unwrap();
        assert_eq!(&b[5..], &fields[..], "Hello's fields must not change");

        let b = codec::encode(&HostMsg::Denied { reason: "no".into() }).unwrap();
        assert_eq!(&b[4..], &[0x01, 2, b'n', b'o'], "Denied must be variant 1 with only a reason");
    }

    fn row(kind: RowKind, text: &str) -> Row {
        Row { seq: 1, ts_ms: 2, id: [9; 16], idx: 3, kind, text: text.into(), truncated: false }
    }

    #[test]
    fn roundtrip_v8_frames() {
        let rows = vec![
            row(RowKind::Prompt, "fix the cache\n\n    please"),
            row(RowKind::Reply, "| a | b |\n|---|---|"),
            row(RowKind::Tool { name: "Bash".into() }, "cargo test"),
            row(RowKind::ToolResult { name: "Bash".into(), is_error: true }, "boom"),
        ];
        let mut msgs: Vec<HostMsg> = vec![HostMsg::Rows(rows.clone()), HostMsg::Rows(vec![rows[0].clone()])];
        msgs.push(HostMsg::RowHistory { rows: rows.clone(), done: true });
        msgs.push(HostMsg::RowHistory { rows: vec![], done: false });
        for status in [SessionStatus::Idle, SessionStatus::Busy, SessionStatus::Waiting] {
            msgs.push(HostMsg::Session(SessionInfo { status, tool_results: true }));
        }
        for m in msgs {
            let b = codec::encode(&m).unwrap();
            let (back, used): (HostMsg, usize) = codec::decode(&b).unwrap().unwrap();
            assert_eq!(used, b.len());
            assert_eq!(back, m);
        }
        // Appended after JoinRequests (11): 12, 13, 14.
        let b = codec::encode(&HostMsg::Rows(rows.clone())).unwrap();
        assert_eq!(b[4], 12);
        assert_eq!(codec::encode(&HostMsg::RowHistory { rows: vec![], done: true }).unwrap()[4], 13);
        assert_eq!(codec::encode(&HostMsg::Session(SessionInfo::default())).unwrap()[4], 14);
    }

    /// v9 appended `Code` after `Session` (14): variant 15, then the grant's
    /// two flags, the optional 20-byte head and the branch.
    #[test]
    fn code_frame_is_pinned() {
        let m = HostMsg::Code { grant: CodeGrant { commits: true, uncommitted: false }, head: Some([0xcd; 20]), branch: "main".into() };
        let b = codec::encode(&m).unwrap();
        let mut want = vec![15, 1, 0, 1];
        want.extend_from_slice(&[0xcd; 20]);
        want.extend_from_slice(&[4, b'm', b'a', b'i', b'n']);
        assert_eq!(&b[4..], &want[..]);
        assert_eq!(codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
        let off = HostMsg::Code { grant: CodeGrant::NONE, head: None, branch: String::new() };
        assert_eq!(&codec::encode(&off).unwrap()[4..], &[15, 0, 0, 0, 0]);
        // Everything before it keeps its v8 number.
        assert_eq!(codec::encode(&HostMsg::Session(SessionInfo::default())).unwrap()[4], 14);
    }

    /// v10 appended `Ports` after `Code` (15): variant 16, then the list's
    /// length and each port as a varint.
    #[test]
    fn ports_frame_is_pinned() {
        let m = HostMsg::Ports { ports: vec![3000, 5173] };
        let b = codec::encode(&m).unwrap();
        assert_eq!(&b[4..], &[16, 2, 0xb8, 0x17, 0xb5, 0x28]);
        assert_eq!(codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
        let none = HostMsg::Ports { ports: vec![] };
        assert_eq!(&codec::encode(&none).unwrap()[4..], &[16, 0]);
        assert_eq!(&codec::encode(&HostMsg::Ports { ports: vec![1, 127, 128] }).unwrap()[4..], &[16, 3, 1, 0x7f, 0x80, 0x01]);
        // Everything before it keeps its v9 number.
        assert_eq!(codec::encode(&HostMsg::Session(SessionInfo::default())).unwrap()[4], 14);
        let code = HostMsg::Code { grant: CodeGrant::NONE, head: None, branch: String::new() };
        assert_eq!(codec::encode(&code).unwrap()[4], 15);
        assert_eq!(PROTO_VERSION, 11);
    }

    /// v11 appended `Offer` (4) and `OfferWithdraw` (5) after `Typing`,
    /// and `Offers` (17), `OfferState` (18) and `OfferList` (19) after
    /// `Ports`.
    #[test]
    fn offer_frames_are_pinned() {
        let g = |m: &GuestMsg| codec::encode(m).unwrap()[4..].to_vec();
        let h = |m: &HostMsg| codec::encode(m).unwrap()[4..].to_vec();
        let mut want = vec![4, 7];
        want.extend_from_slice(&[0xaa; 20]);
        want.extend_from_slice(&[0xbb; 20]);
        want.push(2);
        assert_eq!(g(&GuestMsg::Offer { n: 7, tip: [0xaa; 20], base: [0xbb; 20], commits: 2 }), want);
        assert_eq!(g(&GuestMsg::OfferWithdraw { n: 300 }), [5, 0xac, 0x02]);
        assert_eq!(g(&GuestMsg::Typing(Typing::Room)), [3, 1], "Typing keeps 3");
        assert_eq!(g(&GuestMsg::Bye), [2]);
        assert_eq!(h(&HostMsg::Offers { open: true }), [17, 1]);
        assert_eq!(h(&HostMsg::Offers { open: false }), [17, 0]);
        let states = [
            (OfferState::Listed, vec![0]),
            (OfferState::Refused(OfferRefusal::Closed), vec![1, 0]),
            (OfferState::Refused(OfferRefusal::TooMany), vec![1, 1]),
            (OfferState::Refused(OfferRefusal::Rate), vec![1, 2]),
            (OfferState::Refused(OfferRefusal::Bad), vec![1, 3]),
            (OfferState::Take, vec![2]),
            (OfferState::Taken, vec![3]),
            (OfferState::Failed, vec![4]),
            (OfferState::Dropped, vec![5]),
        ];
        for (state, tail) in states {
            let mut want = vec![18, 3];
            want.extend(tail);
            assert_eq!(h(&HostMsg::OfferState { n: 3, state }), want, "{state:?}");
        }
        let entry = OfferEntry {
            id: 1,
            peer: EndpointId([1; 32]),
            identity: IdentityId([2; 32]),
            n: 3,
            tip: [4; 20],
            base: [5; 20],
            commits: 6,
            phase: OfferPhase::Taking,
            fails: 2,
        };
        let mut want = vec![19, 1, 1];
        want.extend_from_slice(&[1; 32]);
        want.extend_from_slice(&[2; 32]);
        want.push(3);
        want.extend_from_slice(&[4; 20]);
        want.extend_from_slice(&[5; 20]);
        want.extend_from_slice(&[6, 1, 2]);
        assert_eq!(h(&HostMsg::OfferList(vec![entry])), want);
        assert_eq!(h(&HostMsg::OfferList(vec![])), [19, 0]);
        // Everything before them keeps its v10 number.
        assert_eq!(h(&HostMsg::Session(SessionInfo::default()))[0], 14);
        assert_eq!(h(&HostMsg::Code { grant: CodeGrant::NONE, head: None, branch: String::new() })[0], 15);
        assert_eq!(h(&HostMsg::Ports { ports: vec![] })[0], 16);
        assert_eq!(PROTO_VERSION, 11);
        // And every new frame round-trips.
        let all_h = [
            HostMsg::Offers { open: true },
            HostMsg::OfferState { n: u32::MAX, state: OfferState::Refused(OfferRefusal::Bad) },
            HostMsg::OfferList(vec![entry, OfferEntry { phase: OfferPhase::Open, ..entry }]),
        ];
        for m in all_h {
            let b = codec::encode(&m).unwrap();
            assert_eq!(codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
        }
        for m in [GuestMsg::Offer { n: 1, tip: [9; 20], base: [8; 20], commits: 1000 }, GuestMsg::OfferWithdraw { n: 0 }] {
            let b = codec::encode(&m).unwrap();
            assert_eq!(codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, m);
        }
    }

    #[test]
    fn row_check_bounds() {
        use RowError::*;
        let tool = || RowKind::Tool { name: "Bash".into() };
        let result = || RowKind::ToolResult { name: "Read".into(), is_error: false };
        for kind in [RowKind::Prompt, RowKind::Reply] {
            assert_eq!(row(kind.clone(), &"x".repeat(ROW_TEXT_MAX)).check(), Ok(()));
            assert_eq!(row(kind.clone(), &"x".repeat(ROW_TEXT_MAX + 1)).check(), Err(TooLong));
            // Bytes, not chars.
            assert_eq!(row(kind.clone(), &"é".repeat(ROW_TEXT_MAX / 2 + 1)).check(), Err(TooLong));
            assert_eq!(row(kind.clone(), "  indented\n\n").check(), Ok(()));
            assert_eq!(row(kind.clone(), "a\tb").check(), Err(NotClean));
            assert_eq!(row(kind, "\u{1b}[2J").check(), Err(NotClean));
        }
        assert_eq!(row(result(), &"x".repeat(TOOL_RESULT_MAX)).check(), Ok(()));
        assert_eq!(row(result(), &"x".repeat(TOOL_RESULT_MAX + 1)).check(), Err(TooLong));
        assert_eq!(row(result(), "a\u{202E}b").check(), Err(NotClean));
        // Hidden-text carriers: a Tag-block character, a soft hyphen, a
        // supplementary variation selector.
        // Line breaks other than `\n` (line and paragraph separators, NEL):
        // a guest's `framed` indents only after `\n`, so it relies on these.
        for hidden in ["a\u{E0041}b", "a\u{00AD}b", "a\u{E0100}b", "a\u{2028}b", "a\u{2029}b", "a\u{85}b", "a\u{0B}b", "a\u{0C}b"] {
            assert_eq!(row(result(), hidden).check(), Err(NotClean), "{hidden:?}");
            assert_eq!(row(RowKind::Reply, hidden).check(), Err(NotClean), "{hidden:?}");
            assert_eq!(row(tool(), hidden).check(), Err(NotClean), "{hidden:?}");
        }
        assert_eq!(row(tool(), &"é".repeat(TOOL_SUMMARY_MAX)).check(), Ok(()));
        assert_eq!(row(tool(), &"x".repeat(TOOL_SUMMARY_MAX + 1)).check(), Err(TooLong));
        assert_eq!(row(tool(), "two\nlines").check(), Err(NotClean));
        assert_eq!(row(tool(), " padded").check(), Err(NotClean));
        for name in ["", " Bash", "Ba\u{1b}sh", "a\nb"] {
            assert_eq!(row(RowKind::Tool { name: name.into() }, "x").check(), Err(BadName), "{name:?}");
            let kind = RowKind::ToolResult { name: name.into(), is_error: false };
            assert_eq!(row(kind, "x").check(), Err(BadName), "{name:?}");
        }
        let long = "n".repeat(TOOL_NAME_MAX);
        assert_eq!(row(RowKind::Tool { name: long.clone() }, "x").check(), Ok(()));
        assert_eq!(row(RowKind::Tool { name: long + "n" }, "x").check(), Err(BadName));
    }

    #[test]
    fn check_rows_cases() {
        let at = |seq: Seq, text: &str| Row { seq, ..row(RowKind::Reply, text) };
        let ok: Vec<Row> = (1..=3).map(|s| at(s, "x")).collect();
        assert_eq!(check_rows(&ok), Ok(()));
        assert_eq!(check_rows(&[]), Err(RowError::BadBatch), "empty");
        let max: Vec<Row> = (1..=ROW_BATCH_MAX as Seq).map(|s| at(s, "x")).collect();
        assert_eq!(check_rows(&max), Ok(()));
        let over: Vec<Row> = (1..=ROW_BATCH_MAX as Seq + 1).map(|s| at(s, "x")).collect();
        assert_eq!(check_rows(&over), Err(RowError::BadBatch), "65 rows");
        // 16 full rows are exactly ROW_BATCH_BYTES; one more byte is over.
        let full: Vec<Row> = (1..=16).map(|s| at(s, &"x".repeat(ROW_TEXT_MAX))).collect();
        assert_eq!(full.iter().map(|r| r.text.len()).sum::<usize>(), ROW_BATCH_BYTES);
        assert_eq!(check_rows(&full), Ok(()));
        let mut big = full.clone();
        big.push(at(17, "x"));
        assert_eq!(check_rows(&big), Err(RowError::BadBatch), "over ROW_BATCH_BYTES");
        assert_eq!(check_rows(&[at(1, "a"), at(1, "b")]), Err(RowError::BadBatch), "equal seqs");
        assert_eq!(check_rows(&[at(2, "a"), at(1, "b")]), Err(RowError::BadBatch), "descending seqs");
        assert_eq!(check_rows(&[at(1, "a"), at(2, "a\tb"), at(3, "c")]), Err(RowError::NotClean), "one bad row");
        let long = Row { seq: 2, ..row(RowKind::Tool { name: "Bash".into() }, &"x".repeat(TOOL_SUMMARY_MAX + 1)) };
        assert_eq!(check_rows(&[at(1, "a"), long]), Err(RowError::TooLong));
    }

    #[test]
    fn partial_frame_needs_more() {
        let b = codec::encode(&GuestMsg::Bye).unwrap();
        assert!(codec::decode::<GuestMsg>(&b[..b.len() - 1]).unwrap().is_none());
        assert!(codec::decode::<GuestMsg>(&b[..2]).unwrap().is_none());
    }
}
