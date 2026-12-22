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
//! A [`RoomKind::CoClaude`] room also carries **transcript rows** ([`Row`],
//! [`HostMsg::Rows`], [`HostMsg::RowHistory`]; protocol v13: every row says
//! whose session it is from) and what each member's Claude is doing now
//! ([`Activity`]); rows are host-sequenced in their own space, apart from
//! chat. Each member's Claude can say what it wants to hear about
//! ([`watch`], [`GuestMsg::Watch`], [`HostMsg::Watches`]), and a note can be
//! addressed to one member ([`Row::to`]). A member whose commits touch paths
//! another watches says so to that one ([`HostMsg::Commits`]), and one with
//! changes in the file another is editing says so to everyone
//! ([`HostMsg::Overlap`]). A `CoClaude` room can also share the host's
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
pub mod watch;

pub use crypto::{HostProof, IdentityProof, MsgSig, Sig, Signed};
pub use forward::FwdReq;
pub use offer::{OfferEntry, OfferPhase, OfferRefusal, OfferState, PushHead};
pub use sync::{CodeGrant, Oid, SyncReq, SyncResp};
pub use watch::{
    UPDATE_COMMITS_MAX, UPDATE_PATHS_MAX, WATCH_GLOB_MAX, WATCH_MAX, WATCH_TOPIC_MAX, Watch, WatchError, check_commits,
    check_watches, glob_matches,
};

/// Wire protocol version, sent in [`GuestMsg::Hello`] and [`HostMsg::Welcome`].
pub const PROTO_VERSION: u16 = 15;

/// Hard cap on one encoded frame (bytes, excluding the 4-byte length prefix).
/// `ChatHistory` and `RowHistory` are the largest frames; see coroh-room's
/// `worst_case_history_frame` test.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// Most bytes of `Prompt` and `Reply` row text. The host cuts longer text
/// and sets [`Row::truncated`].
pub const ROW_TEXT_MAX: usize = 128 * 1024;
/// Most characters and lines of a `Note` row's text, and of an `End` row's.
pub const NOTE_MAX_CHARS: usize = 400;
pub const NOTE_MAX_LINES: usize = 6;
/// Most characters of a row's author name.
pub const ROW_NAME_MAX: usize = 64;
/// Most characters of the path in a live line ([`Doing`]).
pub const DOING_PATH_MAX: usize = 200;
/// A `RowHistory` frame closes before the next row would take its rows'
/// text past this many bytes (one row near [`ROW_TEXT_MAX`] always fits).
pub const ROW_HISTORY_CHUNK_BYTES: usize = 256 * 1024;
/// Most rows in one [`HostMsg::Rows`] or [`GuestMsg::Rows`] frame (and in
/// one batch the host's client hands the room).
pub const ROW_BATCH_MAX: usize = 64;
/// Most bytes of summed row text in one [`HostMsg::Rows`] frame. Twice the
/// daemon's 1 MiB `/v1/rows` body cap (cleaning a tab, two bytes as JSON
/// `\t`, into four spaces is the only growth), so a full batch always fits
/// [`MAX_FRAME`]; coroh-room's `worst_case_rows_frame` test pins it.
pub const ROW_BATCH_BYTES: usize = 2 * 1024 * 1024;
/// Most summed row text a guest's client puts in one [`GuestMsg::Rows`]
/// frame: one row of any size fits, and a longer batch goes as several
/// frames. The host takes no larger guest frame ([`GUEST_FRAME_MAX`]).
pub const GUEST_ROWS_BYTES: usize = ROW_TEXT_MAX;
/// Most encoded bytes of one frame from a guest who was let in:
/// [`GUEST_ROWS_BYTES`] of text, with room for each row's other fields.
pub const GUEST_FRAME_MAX: usize = GUEST_ROWS_BYTES + ROW_BATCH_MAX * 64;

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
    /// pack would carry ([`offer::check_offer`]) and `objects` how many
    /// objects (0: unknown). Ids and counts only: no text.
    Offer { n: u32, tip: Oid, base: Oid, commits: u32, objects: u32 },
    /// Take back offer `n`.
    OfferWithdraw { n: u32 },
    /// `CoClaude` rooms (protocol v13): rows of this guest's own session, in
    /// order, never empty ([`check_drafts`]), at most [`GUEST_ROWS_BYTES`] of
    /// summed text.
    Rows(Vec<RowDraft>),
    /// `CoClaude` rooms (protocol v13): what this guest's Claude is doing
    /// now ([`Activity::check`]).
    Activity(Activity),
    /// `CoClaude` rooms (protocol v13): this member's whole watch list
    /// ([`check_watches`]; replaces the last one, may be empty).
    Watch(Vec<Watch>),
    /// `CoClaude` rooms (protocol v13), for the member `to` alone: `count`
    /// new commits of this guest's touch `paths`, each of which `to` watches
    /// ([`check_commits`]). `more`: other paths match too, or not every
    /// commit was looked at.
    Commits { to: EndpointId, count: u32, paths: Vec<String>, more: bool },
    /// `CoClaude` rooms (protocol v13): this guest has changes in `path`
    /// ([`check_path`]), the file the Claude of `with` is editing now.
    Overlap { with: EndpointId, path: String },
}

/// host → guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    /// Reply to a valid Hello. Always followed by `ChatHistory`, `Presence`
    /// and `RoomState` (and in a `CoClaude` room `RowHistory`).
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
    /// `CoClaude` rooms: the new transcript rows one batch added, ascending
    /// by seq, never empty ([`check_rows`]). Sent to everyone, the rows'
    /// author included.
    Rows(Vec<Row>),
    /// `CoClaude` rooms: the recent rows, sent to a joiner after `Activity`,
    /// ascending by seq, in chunks; the last chunk has `done: true` (an
    /// empty log is one empty chunk with `done: true`).
    RowHistory { rows: Vec<Row>, done: bool },
    /// `CoClaude` rooms: what the Claude of `from`, a member, is doing now
    /// (v13; before it, the host session's status alone). A joiner gets one
    /// after `RoomState` for each member whose activity is not the default,
    /// and everyone gets one whenever a member's changes. It goes with the
    /// member: nothing is sent when they leave.
    Activity { from: EndpointId, activity: Activity },
    /// `CoClaude` rooms: what the host shares of its code. Sent to a joiner
    /// directly after `Activity` when `grant` is not empty, and broadcast
    /// whenever the grant changes, or (with `commits` on) HEAD or its
    /// branch moves. `rev` counts those moves and says nothing else: a
    /// guest learns where HEAD is only from [`SyncResp::Info`], after it
    /// has shown a commit of the same repository.
    Code { grant: CodeGrant, rev: u32 },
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
    /// To the author of a [`GuestMsg::Rows`] frame, after it (and after the
    /// `Rows` it caused): how many of its rows the room took and how many it
    /// already held. Every such frame gets one, in order; `0, 0` for one
    /// dropped whole.
    RowsAck { taken: u16, duplicates: u16 },
    /// `CoClaude` rooms: what `from`, a member, watches ([`check_watches`]).
    /// A joiner gets one after the `Activity` frames for each member whose
    /// list is not empty, and everyone gets one whenever a list changes. It
    /// goes with the member: nothing is sent when they leave.
    Watches { from: EndpointId, watches: Vec<Watch> },
    /// `CoClaude` rooms, to one member only: [`GuestMsg::Commits`] of `from`
    /// (or the host's own), which this member's watches match.
    Commits { from: EndpointId, count: u32, paths: Vec<String>, more: bool },
    /// `CoClaude` rooms, to everyone: the Claude of `editor` is editing
    /// `path`, in which `other` has changes. Two members.
    Overlap { editor: EndpointId, other: EndpointId, path: String },
}

/// One row of a member's Claude Code session, as a `CoClaude` room shares
/// it: one text block of one transcript entry, a note, or the end of a turn.
///
/// Rows are **not signed** one by one. They are as trustworthy as the host,
/// like system chat lines: the connection is to the host's endpoint, and
/// [`HostMsg::Welcome`]'s `host_proof` binds that endpoint to the host's
/// identity. Who a row is from ([`Row::from`]) is the host's word too. A
/// receiver checks every row with [`Row::check`] and hangs up on one that
/// fails.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// Host-assigned, strictly increasing, starting at 1; its own space,
    /// apart from chat [`Seq`]s. One sequence for every author.
    pub seq: Seq,
    /// The host's clock, whoever the row is from.
    pub ts_ms: TimestampMs,
    /// Whose session the row is from.
    pub from: EndpointId,
    /// Their name when the room took the row: one [`text::clean_line`] of
    /// at most [`ROW_NAME_MAX`] characters.
    pub from_name: String,
    /// The transcript entry's uuid (a random one for `Note` and `End`).
    pub id: [u8; 16],
    /// The content block's index within that entry.
    pub idx: u16,
    pub kind: RowKind,
    /// [`text::clean_block`]ed; bounds by kind ([`RowKind::check`]).
    pub text: String,
    /// The author's client cut `text` to fit its bound.
    pub truncated: bool,
    /// The member a `Note` is addressed to; every other member still gets
    /// it. `None` on any other kind.
    pub to: Option<EndpointId>,
}

/// A row as its author's client makes it: no seq, no time and no author (the
/// room adds them).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowDraft {
    pub id: [u8; 16],
    pub idx: u16,
    pub kind: RowKind,
    pub text: String,
    pub truncated: bool,
    /// See [`Row::to`].
    pub to: Option<EndpointId>,
}

/// What a [`Row`] holds. A tool call has no row, and neither does what a
/// tool answered: a call shows only as the live line ([`Doing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RowKind {
    /// What the person typed to Claude.
    Prompt,
    /// Claude's text.
    Reply,
    /// A line or two about the work, for the other people.
    Note,
    /// A turn ended. The text is empty, or the first lines of its final
    /// reply.
    End,
}

impl RowKind {
    /// Whether `text` may be a row of this kind. `Prompt` and `Reply`: at
    /// most [`ROW_TEXT_MAX`] bytes. `Note`: not empty, at most
    /// [`NOTE_MAX_CHARS`] characters and [`NOTE_MAX_LINES`] lines. `End`:
    /// empty, or like a `Note`. Always [`text::is_clean_block`].
    pub fn check(self, text: &str) -> Result<(), RowError> {
        let long = match self {
            RowKind::Prompt | RowKind::Reply => text.len() > ROW_TEXT_MAX,
            RowKind::Note if text.is_empty() => return Err(RowError::Empty),
            RowKind::Note | RowKind::End => {
                text.chars().count() > NOTE_MAX_CHARS || text.split('\n').count() > NOTE_MAX_LINES
            }
        };
        if long {
            Err(RowError::TooLong)
        } else if !text::is_clean_block(text) {
            Err(RowError::NotClean)
        } else {
            Ok(())
        }
    }
}

/// Why a [`Row`] or [`RowDraft`] is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RowError {
    #[error("row text is too long")]
    TooLong,
    #[error("row text isn't clean")]
    NotClean,
    #[error("a note has no text")]
    Empty,
    /// [`Row::from_name`] is empty, too long or not clean.
    #[error("row author's name is empty, too long or not clean")]
    BadAuthor,
    /// [`Row::to`] on a row that is no note.
    #[error("only a note is addressed")]
    BadTo,
    /// A note over its author's rate (the room's own refusal).
    #[error("too many notes just now")]
    Rate,
    /// A batch is empty, holds too many rows or too much text, or its seqs
    /// don't strictly ascend ([`check_rows`], [`check_drafts`]).
    #[error("row batch is empty, too big or out of order")]
    BadBatch,
}

/// The size bounds every batch of rows keeps: not empty, at most
/// [`ROW_BATCH_MAX`] rows and [`ROW_BATCH_BYTES`] of summed text.
fn check_batch<'a>(texts: impl ExactSizeIterator<Item = &'a String>) -> Result<(), RowError> {
    let n = texts.len();
    if n == 0 || n > ROW_BATCH_MAX || texts.map(String::len).sum::<usize>() > ROW_BATCH_BYTES {
        return Err(RowError::BadBatch);
    }
    Ok(())
}

/// Whether a row of `kind` may carry `to`: only a note.
fn check_to(kind: RowKind, to: &Option<EndpointId>) -> Result<(), RowError> {
    if to.is_some() && kind != RowKind::Note { Err(RowError::BadTo) } else { Ok(()) }
}

/// Checks a [`HostMsg::Rows`] batch: not empty, at most [`ROW_BATCH_MAX`]
/// rows and [`ROW_BATCH_BYTES`] of summed text, seqs strictly ascending, and
/// every row passing [`Row::check`].
pub fn check_rows(rows: &[Row]) -> Result<(), RowError> {
    check_batch(rows.iter().map(|r| &r.text))?;
    if rows.windows(2).any(|w| w[1].seq <= w[0].seq) {
        return Err(RowError::BadBatch);
    }
    rows.iter().try_for_each(Row::check)
}

/// Checks a [`GuestMsg::Rows`] batch: the size bounds of [`check_rows`], and
/// every draft's text passing [`RowKind::check`], `to` only on a note.
pub fn check_drafts(drafts: &[RowDraft]) -> Result<(), RowError> {
    check_batch(drafts.iter().map(|d| &d.text))?;
    drafts.iter().try_for_each(|d| d.kind.check(&d.text).and_then(|()| check_to(d.kind, &d.to)))
}

impl Row {
    /// Size and cleanliness of the text ([`RowKind::check`]) and of the
    /// author's name (not empty, at most [`ROW_NAME_MAX`] characters, equal
    /// to its [`text::clean_line`]); [`Row::to`] only on a note.
    pub fn check(&self) -> Result<(), RowError> {
        self.kind.check(&self.text)?;
        check_to(self.kind, &self.to)?;
        let name = &self.from_name;
        if name.is_empty() || name.chars().count() > ROW_NAME_MAX || text::clean_line(name) != *name {
            return Err(RowError::BadAuthor);
        }
        Ok(())
    }
}

/// What a member's Claude is doing now, as the others see it. State, not a
/// row: never kept, searched or replayed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub status: SessionStatus,
    /// The tool call running now (`None` while idle).
    pub doing: Option<Doing>,
}

/// Whether a member's Claude is working.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionStatus {
    #[default]
    Idle,
    /// A turn is running.
    Busy,
    /// Claude is waiting on its person (a permission prompt, a question).
    Waiting,
}

/// A tool call in two words: a fixed verb and, for file tools, the path.
/// Nothing else of the call leaves the machine it runs on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doing {
    pub verb: Verb,
    /// Empty unless the verb is `Edit`, `Write` or `Read`; one
    /// [`text::clean_line`] of at most [`DOING_PATH_MAX`] characters.
    pub path: String,
}

/// What kind of tool is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Verb {
    Edit,
    Write,
    Read,
    Search,
    Run,
    Web,
    Agent,
    /// Any other tool.
    Tool,
    /// Reading the shared session.
    Session,
    /// Reading shared code.
    Code,
}

impl Verb {
    pub const ALL: [Verb; 10] = [
        Verb::Edit,
        Verb::Write,
        Verb::Read,
        Verb::Search,
        Verb::Run,
        Verb::Web,
        Verb::Agent,
        Verb::Tool,
        Verb::Session,
        Verb::Code,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Verb::Edit => "edit",
            Verb::Write => "write",
            Verb::Read => "read",
            Verb::Search => "search",
            Verb::Run => "run",
            Verb::Web => "web",
            Verb::Agent => "agent",
            Verb::Tool => "tool",
            Verb::Session => "session",
            Verb::Code => "code",
        }
    }

    /// Whether a [`Doing`] with this verb may name a path.
    pub fn has_path(self) -> bool {
        matches!(self, Verb::Edit | Verb::Write | Verb::Read)
    }
}

/// A [`Doing`] outside its bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a live line's path is too long, not clean or out of place")]
pub struct BadDoing;

impl Doing {
    /// The path's bounds: see [`Doing::path`].
    pub fn check(&self) -> Result<(), BadDoing> {
        let ok = self.path.is_empty() || (self.verb.has_path() && check_path(&self.path));
        if ok { Ok(()) } else { Err(BadDoing) }
    }
}

impl Activity {
    pub fn check(&self) -> Result<(), BadDoing> {
        self.doing.as_ref().map_or(Ok(()), Doing::check)
    }
}

/// Whether `path` may name a file on the wire: one [`text::clean_line`] of 1
/// to [`DOING_PATH_MAX`] characters.
pub fn check_path(path: &str) -> bool {
    watch::is_line(path, DOING_PATH_MAX)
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
        Row {
            seq: 1,
            ts_ms: 2,
            from: EndpointId([7; 32]),
            from_name: "gus".into(),
            id: [9; 16],
            idx: 3,
            kind,
            text: text.into(),
            truncated: false,
            to: None,
        }
    }

    fn draft(kind: RowKind, text: &str) -> RowDraft {
        RowDraft { id: [9; 16], idx: 3, kind, text: text.into(), truncated: false, to: None }
    }

    fn idle() -> HostMsg {
        HostMsg::Activity { from: EndpointId([7; 32]), activity: Activity::default() }
    }

    #[test]
    fn roundtrip_row_and_activity_frames() {
        let rows = vec![
            row(RowKind::Prompt, "fix the cache\n\n    please"),
            row(RowKind::Reply, "| a | b |\n|---|---|"),
            row(RowKind::Note, "Ran the tests.\nTwo fail."),
            row(RowKind::End, ""),
        ];
        let mut msgs: Vec<HostMsg> = vec![HostMsg::Rows(rows.clone()), HostMsg::Rows(vec![rows[0].clone()])];
        msgs.push(HostMsg::RowHistory { rows: rows.clone(), done: true });
        msgs.push(HostMsg::RowHistory { rows: vec![], done: false });
        for status in [SessionStatus::Idle, SessionStatus::Busy, SessionStatus::Waiting] {
            let doing = Some(Doing { verb: Verb::Edit, path: "src/a b.rs".into() });
            for doing in [None, doing] {
                msgs.push(HostMsg::Activity { from: EndpointId([7; 32]), activity: Activity { status, doing } });
            }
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
        assert_eq!(codec::encode(&idle()).unwrap()[4], 14);
    }

    /// `Code` is variant 15: the grant's two flags, then `rev` as a varint
    /// (v12; before it, the host's HEAD id and branch).
    #[test]
    fn code_frame_is_pinned() {
        let m = HostMsg::Code { grant: CodeGrant { commits: true, uncommitted: false }, rev: 300 };
        let b = codec::encode(&m).unwrap();
        assert_eq!(&b[4..], &[15, 1, 0, 0xac, 0x02]);
        assert_eq!(codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
        let off = HostMsg::Code { grant: CodeGrant::NONE, rev: 0 };
        assert_eq!(&codec::encode(&off).unwrap()[4..], &[15, 0, 0, 0]);
        // Everything before it keeps its v8 number.
        assert_eq!(codec::encode(&idle()).unwrap()[4], 14);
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
        assert_eq!(codec::encode(&idle()).unwrap()[4], 14);
        let code = HostMsg::Code { grant: CodeGrant::NONE, rev: 0 };
        assert_eq!(codec::encode(&code).unwrap()[4], 15);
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
        want.extend_from_slice(&[2, 0x80, 0x01]);
        assert_eq!(g(&GuestMsg::Offer { n: 7, tip: [0xaa; 20], base: [0xbb; 20], commits: 2, objects: 128 }), want);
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
            objects: 7,
            phase: OfferPhase::Taking,
            fails: 2,
        };
        let mut want = vec![19, 1, 1];
        want.extend_from_slice(&[1; 32]);
        want.extend_from_slice(&[2; 32]);
        want.push(3);
        want.extend_from_slice(&[4; 20]);
        want.extend_from_slice(&[5; 20]);
        want.extend_from_slice(&[6, 7, 1, 2]);
        assert_eq!(h(&HostMsg::OfferList(vec![entry])), want);
        assert_eq!(h(&HostMsg::OfferList(vec![])), [19, 0]);
        // Everything before them keeps its v10 number.
        assert_eq!(h(&idle())[0], 14);
        assert_eq!(h(&HostMsg::Code { grant: CodeGrant::NONE, rev: 0 })[0], 15);
        assert_eq!(h(&HostMsg::Ports { ports: vec![] })[0], 16);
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
        for m in [GuestMsg::Offer { n: 1, tip: [9; 20], base: [8; 20], commits: 1001, objects: 0 }, GuestMsg::OfferWithdraw { n: 0 }] {
            let b = codec::encode(&m).unwrap();
            assert_eq!(codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, m);
        }
    }

    /// v13 gave every row an author, dropped tool rows, and made `Session`
    /// (14) the activity of one member; `GuestMsg` gained `Rows` (6) and
    /// `Activity` (7).
    #[test]
    fn v13_frames_are_pinned() {
        assert_eq!(PROTO_VERSION, 15);
        let g = |m: &GuestMsg| {
            let b = codec::encode(m).unwrap();
            assert_eq!(&codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, m);
            b[4..].to_vec()
        };
        let h = |m: &HostMsg| {
            let b = codec::encode(m).unwrap();
            assert_eq!(&codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
            b[4..].to_vec()
        };
        // seq, ts, author, name, id, idx, kind, text, truncated, to.
        let want = |kind: u8, text: &[u8]| {
            let mut w = vec![12, 1, 1, 2];
            w.extend_from_slice(&[7; 32]);
            w.extend_from_slice(&[3, b'g', b'u', b's']);
            w.extend_from_slice(&[9; 16]);
            w.extend_from_slice(&[3, kind, text.len() as u8]);
            w.extend_from_slice(text);
            w.extend_from_slice(&[0, 0]);
            w
        };
        for (kind, n, text) in
            [(RowKind::Prompt, 0, "ok"), (RowKind::Reply, 1, "ok"), (RowKind::Note, 2, "ok"), (RowKind::End, 3, "")]
        {
            assert_eq!(h(&HostMsg::Rows(vec![row(kind, text)])), want(n, text.as_bytes()), "{kind:?}");
        }
        assert!(codec::decode::<HostMsg>(&{
            let body = want(4, b"ok");
            let mut b = (body.len() as u32).to_be_bytes().to_vec();
            b.extend_from_slice(&body);
            b
        })
        .is_err());

        let activity = Activity { status: SessionStatus::Busy, doing: Some(Doing { verb: Verb::Read, path: "a".into() }) };
        let tail = [1, 1, 2, 1, b'a'];
        let mut w = vec![14];
        w.extend_from_slice(&[7; 32]);
        w.extend_from_slice(&tail);
        assert_eq!(h(&HostMsg::Activity { from: EndpointId([7; 32]), activity: activity.clone() }), w);
        let mut w = vec![7];
        w.extend_from_slice(&tail);
        assert_eq!(g(&GuestMsg::Activity(activity)), w);
        assert_eq!(g(&GuestMsg::Activity(Activity::default())), [7, 0, 0]);
        for (i, verb) in Verb::ALL.into_iter().enumerate() {
            let a = Activity { status: SessionStatus::Waiting, doing: Some(Doing { verb, path: String::new() }) };
            assert_eq!(g(&GuestMsg::Activity(a)), [7, 2, 1, i as u8, 0], "{verb:?}");
        }

        let mut w = vec![6, 1];
        w.extend_from_slice(&[9; 16]);
        w.extend_from_slice(&[3, 2, 2, b'h', b'i', 0, 0]);
        assert_eq!(g(&GuestMsg::Rows(vec![draft(RowKind::Note, "hi")])), w);
        assert_eq!(g(&GuestMsg::OfferWithdraw { n: 1 })[0], 5, "everything before keeps its number");
    }

    /// Appended after `OfferList` (19), still v13.
    #[test]
    fn rows_ack_frame_is_pinned() {
        assert_eq!(PROTO_VERSION, 15);
        let m = HostMsg::RowsAck { taken: 64, duplicates: 300 };
        let b = codec::encode(&m).unwrap();
        assert_eq!(&b[4..], &[20, 64, 0xac, 0x02]);
        assert_eq!(codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
        assert_eq!(codec::encode(&HostMsg::OfferList(vec![])).unwrap()[4], 19, "nothing before it moved");
    }

    /// `Row` and `RowDraft` end in `to` (a flag, then the peer), `Watch` is
    /// `GuestMsg` 8 and `Watches` `HostMsg` 21, still v13.
    #[test]
    fn watch_frames_and_addressed_notes_are_pinned() {
        assert_eq!(PROTO_VERSION, 15);
        let g = |m: &GuestMsg| {
            let b = codec::encode(m).unwrap();
            assert_eq!(&codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, m);
            b[4..].to_vec()
        };
        let h = |m: &HostMsg| {
            let b = codec::encode(m).unwrap();
            assert_eq!(&codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
            b[4..].to_vec()
        };
        let to = Some(EndpointId([5; 32]));
        let plain = h(&HostMsg::Rows(vec![row(RowKind::Note, "hi")]));
        assert_eq!(plain.last(), Some(&0));
        let mut want = plain[..plain.len() - 1].to_vec();
        want.push(1);
        want.extend_from_slice(&[5; 32]);
        assert_eq!(h(&HostMsg::Rows(vec![Row { to, ..row(RowKind::Note, "hi") }])), want);
        let mut want = vec![6, 1];
        want.extend_from_slice(&[9; 16]);
        want.extend_from_slice(&[3, 2, 2, b'h', b'i', 0, 1]);
        want.extend_from_slice(&[5; 32]);
        assert_eq!(g(&GuestMsg::Rows(vec![RowDraft { to, ..draft(RowKind::Note, "hi") }])), want);

        let watches = vec![
            Watch::Path { glob: "a/".into(), commits: true, edits: false },
            Watch::Ports,
            Watch::Turns,
            Watch::Topic("x".into()),
        ];
        let tail = [4, 0, 2, b'a', b'/', 1, 0, 1, 2, 3, 1, b'x'];
        let mut want = vec![8];
        want.extend_from_slice(&tail);
        assert_eq!(g(&GuestMsg::Watch(watches.clone())), want);
        assert_eq!(g(&GuestMsg::Watch(vec![])), [8, 0]);
        let mut want = vec![21];
        want.extend_from_slice(&[7; 32]);
        want.extend_from_slice(&tail);
        assert_eq!(h(&HostMsg::Watches { from: EndpointId([7; 32]), watches }), want);
        // Nothing before them moved.
        assert_eq!(g(&GuestMsg::Activity(Activity::default()))[0], 7);
        assert_eq!(h(&HostMsg::RowsAck { taken: 0, duplicates: 0 })[0], 20);
        assert_eq!(h(&idle())[0], 14);

        // The longest list, and the longest addressed notes, fit a guest's frame.
        let full: Vec<Watch> = (0..WATCH_MAX).map(|_| Watch::Topic("\u{10FFFF}".repeat(WATCH_TOPIC_MAX))).collect();
        assert!(codec::encode(&GuestMsg::Watch(full)).unwrap().len() < GUEST_FRAME_MAX);
        let text = "x".repeat(GUEST_ROWS_BYTES);
        let rest = (1..ROW_BATCH_MAX).map(|_| RowDraft { idx: u16::MAX, to, ..draft(RowKind::Note, "") });
        let rows: Vec<RowDraft> = std::iter::once(draft(RowKind::Reply, &text)).chain(rest).collect();
        assert!(codec::encode(&GuestMsg::Rows(rows)).unwrap().len() <= GUEST_FRAME_MAX);
    }

    /// `Commits` and `Overlap` are 9 and 10 from a guest, 22 and 23 from the
    /// host, still v13.
    #[test]
    fn commits_and_overlap_frames_are_pinned() {
        assert_eq!(PROTO_VERSION, 15);
        let peer = EndpointId([7; 32]);
        let g = |m: GuestMsg| {
            let b = codec::encode(&m).unwrap();
            assert_eq!(codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, m);
            b[4..].to_vec()
        };
        let h = |m: HostMsg| {
            let b = codec::encode(&m).unwrap();
            assert_eq!(codec::decode::<HostMsg>(&b).unwrap().unwrap().0, m);
            b[4..].to_vec()
        };
        let framed = |tag: u8, peers: &[u8], tail: &[u8]| {
            let mut out = vec![tag];
            peers.iter().for_each(|p| out.extend_from_slice(&[*p; 32]));
            out.extend_from_slice(tail);
            out
        };
        let paths = vec!["a".to_string(), "b/c".to_string()];
        let tail = [0xac, 0x02, 2, 1, b'a', 3, b'b', b'/', b'c', 1];
        assert_eq!(g(GuestMsg::Commits { to: peer, count: 300, paths: paths.clone(), more: true }), framed(9, &[7], &tail));
        assert_eq!(h(HostMsg::Commits { from: peer, count: 300, paths, more: true }), framed(22, &[7], &tail));
        assert_eq!(g(GuestMsg::Overlap { with: peer, path: "a".into() }), framed(10, &[7], &[1, b'a']));
        let m = HostMsg::Overlap { editor: peer, other: EndpointId([5; 32]), path: "a".into() };
        assert_eq!(h(m), framed(23, &[7, 5], &[1, b'a']));
        // Nothing before them moved.
        assert_eq!(g(GuestMsg::Watch(vec![])), [8, 0]);
        assert_eq!(h(HostMsg::Watches { from: peer, watches: vec![] }), framed(21, &[7], &[0]));
        let paths = vec!["\u{10FFFF}".repeat(DOING_PATH_MAX); UPDATE_PATHS_MAX];
        assert!(codec::encode(&GuestMsg::Commits { to: peer, count: 1000, paths, more: true }).unwrap().len() < GUEST_FRAME_MAX);
    }

    #[test]
    fn only_a_note_is_addressed() {
        let to = Some(EndpointId([5; 32]));
        for kind in [RowKind::Prompt, RowKind::Reply, RowKind::Note, RowKind::End] {
            let want = if kind == RowKind::Note { Ok(()) } else { Err(RowError::BadTo) };
            assert_eq!(Row { to, ..row(kind, "x") }.check(), want, "{kind:?}");
            assert_eq!(check_drafts(&[RowDraft { to, ..draft(kind, "x") }]), want, "{kind:?}");
        }
    }

    #[test]
    fn check_path_bounds() {
        assert!(check_path("src/a b.rs") && check_path(&"é".repeat(DOING_PATH_MAX)));
        for bad in ["", " a", "a\nb", "a\u{1b}b", &"x".repeat(DOING_PATH_MAX + 1)] {
            assert!(!check_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn row_check_bounds() {
        use RowError::*;
        for kind in [RowKind::Prompt, RowKind::Reply] {
            assert_eq!(row(kind, &"x".repeat(ROW_TEXT_MAX)).check(), Ok(()));
            assert_eq!(row(kind, &"x".repeat(ROW_TEXT_MAX + 1)).check(), Err(TooLong));
            // Bytes, not chars.
            assert_eq!(row(kind, &"é".repeat(ROW_TEXT_MAX / 2 + 1)).check(), Err(TooLong));
            assert_eq!(row(kind, "  indented\n\n").check(), Ok(()));
        }
        for kind in [RowKind::Note, RowKind::End] {
            // Characters, not bytes.
            assert_eq!(row(kind, &"é".repeat(NOTE_MAX_CHARS)).check(), Ok(()));
            assert_eq!(row(kind, &"x".repeat(NOTE_MAX_CHARS + 1)).check(), Err(TooLong));
            assert_eq!(row(kind, &["x"; NOTE_MAX_LINES].join("\n")).check(), Ok(()));
            assert_eq!(row(kind, &["x"; NOTE_MAX_LINES + 1].join("\n")).check(), Err(TooLong));
            assert_eq!(row(kind, &"\n".repeat(NOTE_MAX_LINES)).check(), Err(TooLong), "blank lines count");
        }
        assert_eq!(row(RowKind::Note, "").check(), Err(Empty));
        assert_eq!(row(RowKind::End, "").check(), Ok(()));
        // Hidden-text carriers: a Tag-block character, a soft hyphen, a
        // supplementary variation selector.
        // Line breaks other than `\n` (line and paragraph separators, NEL):
        // a `framed` block indents only after `\n`, so it relies on these.
        for kind in [RowKind::Prompt, RowKind::Reply, RowKind::Note, RowKind::End] {
            for bad in [
                "a\tb", "\u{1b}[2J", "a\u{202E}b", "a\u{E0041}b", "a\u{00AD}b", "a\u{E0100}b", "a\u{2028}b", "a\u{2029}b",
                "a\u{85}b", "a\u{0B}b", "a\u{0C}b",
            ] {
                assert_eq!(row(kind, bad).check(), Err(NotClean), "{kind:?} {bad:?}");
            }
        }
        let named = |name: &str| Row { from_name: name.into(), ..row(RowKind::Reply, "x") }.check();
        assert_eq!(named(&"é".repeat(ROW_NAME_MAX)), Ok(()));
        for bad in ["", " gus", "gu\u{1b}s", "a\nb", "a\u{2028}b", &"n".repeat(ROW_NAME_MAX + 1)] {
            assert_eq!(named(bad), Err(BadAuthor), "{bad:?}");
        }
    }

    #[test]
    fn doing_check_bounds() {
        let ok = |verb, path: &str| Doing { verb, path: path.into() }.check().is_ok();
        for verb in Verb::ALL {
            assert!(ok(verb, ""), "{verb:?}");
            assert_eq!(ok(verb, "src/retry.rs"), verb.has_path(), "{verb:?}");
        }
        assert!(ok(Verb::Edit, &"é".repeat(DOING_PATH_MAX)));
        assert!(!ok(Verb::Edit, &"x".repeat(DOING_PATH_MAX + 1)));
        for bad in [" a", "a\nb", "a\u{1b}b", "a\u{202E}b"] {
            assert!(!ok(Verb::Read, bad), "{bad:?}");
        }
        let doing = Some(Doing { verb: Verb::Run, path: "x".into() });
        assert!(Activity { status: SessionStatus::Busy, doing }.check().is_err());
        assert!(Activity::default().check().is_ok());
    }

    #[test]
    fn check_drafts_cases() {
        let d = |text: &str| draft(RowKind::Reply, text);
        assert_eq!(check_drafts(&[]), Err(RowError::BadBatch), "empty");
        assert_eq!(check_drafts(&vec![d("x"); ROW_BATCH_MAX]), Ok(()));
        assert_eq!(check_drafts(&vec![d("x"); ROW_BATCH_MAX + 1]), Err(RowError::BadBatch));
        let full = vec![d(&"x".repeat(ROW_TEXT_MAX)); ROW_BATCH_BYTES / ROW_TEXT_MAX];
        assert_eq!(check_drafts(&full), Ok(()));
        let over: Vec<RowDraft> = full.into_iter().chain([d("x")]).collect();
        assert_eq!(check_drafts(&over), Err(RowError::BadBatch));
        assert_eq!(check_drafts(&[d("ok"), draft(RowKind::Note, "")]), Err(RowError::Empty), "one bad draft");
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
        let long = Row { seq: 2, ..row(RowKind::Note, &"x".repeat(NOTE_MAX_CHARS + 1)) };
        assert_eq!(check_rows(&[at(1, "a"), long]), Err(RowError::TooLong));
    }

    #[test]
    fn partial_frame_needs_more() {
        let b = codec::encode(&GuestMsg::Bye).unwrap();
        assert!(codec::decode::<GuestMsg>(&b[..b.len() - 1]).unwrap().is_none());
        assert!(codec::decode::<GuestMsg>(&b[..2]).unwrap().is_none());
    }
}
