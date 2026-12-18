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
//! - A guest's line carries its [`Recipient`]. For the room: leading `/` →
//!   slash command, else human chat. For the agent: an agent message. The
//!   host's lines are always for the room. Empty/whitespace lines are ignored.
//! - Every accepted line becomes a [`coroh_proto::ChatEntry`] with the next
//!   `seq`, appended to the log, and broadcast to **all** members (including
//!   the sender and the host).
//! - Agent messages: assign a [`MsgId`]. They follow the room's [`Summon`] mode:
//!   `Auto` → `Sent` + `Deliver`; `Approve` → `AwaitingApproval`, host
//!   `/approve <id>` or `/deny <id> [reason]`; `Off` → not logged, Notice to
//!   the sender only (no id consumed). There is no per-guest mute: identities
//!   are free, so a muted guest could just rejoin. `/summon off` (everyone)
//!   and `/kick` (rotates the code) are the levers.
//! - Status changes are broadcast as `HostMsg::Delivery` and update the stored
//!   entry so late joiners' `ChatHistory` shows the latest status.
//! - Commands. Anyone: `/who` (Notice to sender), `/help`. Host only:
//!   `/summon auto|approve|off`, `/lock`, `/unlock`, `/kick <name|peer-prefix>
//!   [reason]`, `/approve <id>`, `/deny <id> [reason]`, `/invite` (alias
//!   `/code`), `/rotate`, `/admit <code>`. Non-host using host commands →
//!   Notice "host only".
//!   Mode changes / locks / kicks produce a System chat line. Unknown command →
//!   Notice.
//! - Join: `GuestMsg::Hello` validated against proto version, the kicked
//!   set, the lock (`/lock`), the **join code** (see "Join codes"), and the
//!   Reject → `SendTo` Denied (or `NeedCode`, for a
//!   missing code) + `Disconnect`. In an approval room the guest then waits
//!   for the host (see "Approval"). Accept → the effects below, **in this order** (the
//!   integration layer relies on `Welcome` being the first frame a joiner
//!   gets, and must treat the peer as joined for `Broadcast` from then on):
//!   1. `SendTo(joiner, Welcome)`
//!   2. `SendTo(joiner, ChatHistory)` — the last [`HISTORY_TAIL`] entries
//!   3. `Broadcast(Presence)` — the joiner's (only) copy of Presence
//!   4. `SendTo(joiner, RoomState { summon, locked })`
//!   5. `Broadcast(Chat)` — the System "x joined" line
//!   6. `SendSnapshot(joiner)` (integration layer owns the screen)
//! - `/summon`, `/lock`, `/unlock` changing a value → System line +
//!   `Broadcast(RoomState)`.
//! - `/lock`: guests already in stay; every new Hello is denied ("the room is
//!   locked") until `/unlock`. Checked before the join code, so locked-room
//!   attempts don't count toward the wrong-code limiter.
//! - Any GuestMsg from a peer that hasn't completed Hello → Disconnect.
//! - Leave / Bye → remove, broadcast Presence + System line.
//! - Kick → `SendTo` Kicked + `Disconnect`, remember peer in the kicked set,
//!   and **rotate the join code** (below).
//!
//! ## Approval (`RoomConfig::approve`)
//! The ticket is only the room's address, and it's fine to share openly:
//! holding it only lets you ask. A guest's Hello (no code) gets
//! `HostMsg::Pending` with a fresh 4-symbol [`PairCode`] and waits; the host
//! gets `JoinRequests` (names and ids, never codes). The guest tells the host
//! its code out of band and the host types `/admit CODE`, which admits exactly
//! that connection (the usual join effects). Codes are unique among waiting
//! requests.
//! - Admitted ids are remembered for the session: a reconnect skips
//!   approval. `/kick` bans the id instead (no code to rotate); a fresh
//!   identity can only ask again.
//! - Bounds: at most [`MAX_REQUESTS`] waiting (a new one pushes out the
//!   oldest), each dropped after [`REQUEST_TTL_MS`] (checked on every input),
//!   and at most [`REQUEST_RATE_MAX`] requests per [`REQUEST_RATE_WINDOW_MS`]
//!   room-wide. `/lock` turns away everyone waiting. Frames from a waiting
//!   guest are ignored, except `Bye`, which withdraws.
//!
//! ## Join codes
//! The ticket is only the room's address; a guest also needs the current
//! [`JoinCode`] (`RoomConfig::code`; `None` = no code, for tests/LAN).
//! - `/kick` and host `/rotate` invalidate the code **immediately** — from that
//!   input on, every Hello is denied ("join code is changing") — and emit
//!   [`Effect::RotateCode`]. The integration layer generates a fresh code and
//!   feeds it back as [`RoomInput::SetJoinCode`] (it should do so inline, in
//!   the same step). The new code goes to the host only (Notice); everyone
//!   gets a System line that the code changed. Guests already in the room are
//!   unaffected.
//! - `/invite` (alias `/code`, host only) shows the ticket and current code.
//! - Wrong codes are rate-limited **room-wide** (not per peer: identities are
//!   free): at most [`CODE_FAIL_MAX`] failures per [`CODE_FAIL_WINDOW_MS`];
//!   beyond that every Hello is denied without checking the code until the
//!   window frees up. The host gets one Notice when the limiter trips.
//! - Name collisions between guests are allowed (identity is the EndpointId);
//!   presence shows both.
//!
//! ## Sanitizing (agent-label integrity, terminal safety)
//! - Chat text (human and `@claude`, guest and host) may span lines: line
//!   breaks (`\r\n`, `\r`, `\n`) become `\n`; within each line every other
//!   C0/C1 control (incl. `\t`, ESC, NEL) becomes a space; bidi/zero-width
//!   format characters (U+061C, U+200B–200F, U+202A–202E, U+2060–2069,
//!   U+FEFF) and U+2028/2029 are removed; runs of whitespace collapse to one
//!   ASCII space and each line is trimmed. Blank lines at the ends are
//!   dropped and inner runs of them become one. At most [`MAX_LINES`] lines.
//!   Room commands (`/…`) and names are one line. Text longer than
//!   [`MAX_LINE_CHARS`] (after sanitizing) is
//!   refused with a Notice. These rules live in [`coroh_proto::text`]: a
//!   guest's line is signed, so its client applies them before signing and
//!   the room refuses a line that isn't already clean (it can't change
//!   signed text). The host's lines are cleaned and signed here.
//! - Names (guest Hello names and the configured host name) get the same
//!   treatment, then `[ ] ( ) : " < > &` are removed, and they are capped at
//!   [`MAX_NAME_CHARS`]; empty → the peer's short hex id. A guest name equal
//!   (case-insensitive) to the host's name or [`SYSTEM_NAME`] gets
//!   [`RESERVED_NAME_SUFFIX`] appended.
//! - Only guests' `@claude` lines become [`AgentMessage`]s: the host talks to
//!   the agent directly (its UI types `@claude` lines into the agent), so a
//!   message from the room is never the host's.
//! - [`AgentMessage::framed`] wraps the text in
//!   `<coroh-message from="<name>" peer="<peerhex8>">` … `</coroh-message>`
//!   (with `kind="bot"` after `peer` for a bot).
//!   [`escape_tags`] turns the `<` of anything in the text that could read as
//!   a coroh tag (`<coroh`, `< / CoROH`, `＜coroh`, …) into `&lt;`, so the
//!   only literal tags are coroh's own.
//!
//! ## Resource bounds (hostile guests)
//! - The log keeps the last [`LOG_CAP`] entries; older ones are evicted
//!   together with their `@claude` bookkeeping (a later `/approve` of an
//!   evicted id gets "unknown id"). `ChatHistory` carries only the last
//!   [`HISTORY_TAIL`]. Delivery-status reasons are capped at
//!   [`MAX_REASON_CHARS`]. Together these keep the worst-case `ChatHistory`
//!   frame well under `MAX_FRAME` (see the `worst_case_history_frame` test).
//! - Per-guest token bucket ([`RATE_BURST`] lines, refilled at
//!   [`RATE_PER_SEC`]/s, clocked by `now_ms`): every `Chat` frame and every
//!   accepted Hello costs one token. A Chat over the limit is dropped and the
//!   guest gets a Notice, at most one per [`RATE_NOTICE_INTERVAL_MS`]. A Hello
//!   over the limit is Denied ("joining too fast"). Buckets survive leave /
//!   rejoin (so reconnecting doesn't reset them). The host is exempt.
//!
//! ## Edge-case decisions (beyond DESIGN.md)
//! - A guest's line says who it is for ([`Recipient`]); the room never reads
//!   `@claude` out of the text (that's a chat-box shortcut in `coroh-tui`).
//!   An empty line is dropped; no id is consumed. A `/…` line for the agent
//!   is text, not a command.
//! - A second Hello on an already-joined peer is a protocol error: the peer
//!   leaves (Presence + System line) and is `Disconnect`ed; nothing is
//!   re-sent. A legitimate reconnect arrives as `Disconnected` (old
//!   connection) then `Connected` + Hello and joins normally. (A `Connected`
//!   for a peer that is still joined is ignored, so its Hello hits this rule.)
//! - Hello validation order: proto version → kicked → own host id → locked →
//!   join code (skipped for `RoomConfig::allow`) → rate limit. First failure
//!   wins. Allowed peers skip approval too.
//! - Names: a known peer (`RoomConfig::known`, `/peer add`) shows as the
//!   host's label; anyone else as the name they gave (sanitized).
//! - Frames from unknown peers (never `Connected`, or already kicked/left) →
//!   `Disconnect` only. `Disconnected` for unknown peers → no effects.
//! - `Bye` → leave handling followed by `Disconnect`.
//! - The host can never be kicked (Notice).
//! - `/summon` without argument reports the current mode; setting the
//!   current mode again → Notice, no System line. Leaving `approve` does
//!   **not** flush messages awaiting approval (host still decides).
//! - `/lock` when locked / `/unlock` when unlocked → Notice, no System line.
//! - `/approve` / `/deny` accept `<id>` or `#<id>`. Unknown (or evicted) id
//!   or an id not in `AwaitingApproval` → Notice. Approval delivers even if the sender was
//!   kicked/left meanwhile, or `/summon` changed (the host explicitly chose to).
//! - In `approve` mode, the host additionally gets a Notice per held message.
//! - `DeliveryUpdate`: unknown id ignored. Terminal states (`Seen`,
//!   `Rejected`, `Failed`) never change. A message in `AwaitingApproval`
//!   only changes through `/approve`/`/deny`. Otherwise `Failed`/`Rejected`
//!   are accepted, and progress statuses only move forward
//!   (`Sent < Delivered < Seen`); regressions/duplicates are ignored.
//! - Peer matching for `/kick`: exact name (case-insensitive) among
//!   joined members (host included, to give a clear "can't kick the host");
//!   if no name matches, hex prefix of the full peer id. >1 match → Notice
//!   listing candidates; 0 → Notice.

use std::collections::{HashMap, HashSet, VecDeque};

use coroh_proto::{
    ChatEntry, ChatKind, DeliveryStatus, EndpointId, GridSize, GuestMsg, HostMsg, HostProof, IdentityId,
    IdentityProof, JoinRequest, Kind, Member, MsgId, MsgSig, PROTO_VERSION, Recipient, Role, Seq, Signed, Summon,
    TimestampMs, Typing,
    crypto::SigningKey,
    text::clean_chat,
};

pub(crate) use coroh_proto::text::{clean_line as sanitize_text, clean_multiline as sanitize_multiline};

pub mod code;
pub mod delivery;

pub use code::{JoinCode, PairCode};

/// Max characters kept from a guest's Hello name (before any
/// [`RESERVED_NAME_SUFFIX`]).
pub const MAX_NAME_CHARS: usize = 32;
/// Max characters in one chat line (after sanitizing).
pub const MAX_LINE_CHARS: usize = 2000;
/// Least gap between two relayed non-idle drafting states of one person.
pub const TYPING_MIN_GAP_MS: u64 = 500;
/// Most lines in one chat message.
pub const MAX_LINES: usize = 40;
/// Max characters kept from a `Rejected`/`Failed` delivery reason.
pub const MAX_REASON_CHARS: usize = 200;
/// `from_name` used for System chat lines.
pub const SYSTEM_NAME: &str = "coroh";
/// Appended to a guest name that would impersonate the host or the system.
pub const RESERVED_NAME_SUFFIX: &str = "-guest";
/// Chat log entries kept in memory; the oldest are evicted beyond this.
pub const LOG_CAP: usize = 1000;
/// Entries sent to a joiner in `ChatHistory`.
pub const HISTORY_TAIL: usize = 200;

/// `/help` for guests (one notice per line).
const GUEST_HELP: &str = "\
Ctrl-]  cycle: chat with the room → ask Claude (@claude) → watch the host's prompt box
Shift-Enter  new line (or Alt-Enter, Ctrl-J)
@claude <msg>  ask the agent (the host may need to approve)
/who  who's in the room
Ctrl-C twice  leave";

/// `/help` for the host (one notice per line).
const HOST_HELP: &str = "\
@claude <msg>  prompt the agent
Ctrl-] switch between Claude and chat · Ctrl-\\ invite (c to copy)
Shift-Enter  new line in chat (or Alt-Enter, Ctrl-J)
Ctrl-\\ while someone is asking to join: type the code their screen shows to let them in
/admit <code> · /reject <name>  let in / turn away someone asking to join
/peer add <label> [name]  save a guest as a known peer (shown as <label> from now on)
/rotate  new join code, for rooms that use one (old one stops working; also on /kick)
/summon auto|approve|off  whether guests' @claude lines go straight through
/lock · /unlock  refuse / allow new joins (and join requests)
/kick <name> [reason]  remove them; they can't come back this session
/approve <id> · /deny <id> [reason]  for held @claude lines
/who · /invite · /help";

/// Per-guest token bucket: burst size (lines).
pub const RATE_BURST: u64 = 10;
/// Per-guest token bucket: refill rate (lines per second).
pub const RATE_PER_SEC: u64 = 2;
/// Minimum gap between two "slow down" Notices to the same guest.
pub const RATE_NOTICE_INTERVAL_MS: u64 = 1000;
/// Room-wide wrong-join-code limiter: max failures per window.
pub const CODE_FAIL_MAX: usize = 30;
/// Room-wide wrong-join-code limiter window.
pub const CODE_FAIL_WINDOW_MS: u64 = 60_000;
/// Approval rooms: join requests waiting at once; a new one pushes out the
/// oldest.
pub const MAX_REQUESTS: usize = 4;
/// Approval rooms: a request the host hasn't answered by then is dropped.
pub const REQUEST_TTL_MS: u64 = 5 * 60_000;
/// Approval rooms: room-wide join requests per window (identities are free,
/// so per-peer limits don't hold).
pub const REQUEST_RATE_MAX: usize = 10;
/// Approval rooms: the request limiter's window.
pub const REQUEST_RATE_WINDOW_MS: u64 = 60_000;
/// Said for a Hello without a code in a room that needs one (sent as
/// `HostMsg::NeedCode`, not `Denied`, and not counted as a wrong code).
const NEED_CODE: &str = "this room needs a join code";
/// Prune idle rate buckets of absent peers once the map reaches this size.
const BUCKET_PRUNE_AT: usize = 4096;

/// Static room configuration.
#[derive(Clone, Debug)]
pub struct RoomConfig {
    /// The room's endpoint (also the host's member id).
    pub host: EndpointId,
    /// The host's identity key: signs the host's proof for each guest
    /// connection and the host's own chat lines.
    pub host_key: SigningKey,
    pub host_kind: Kind,
    pub host_name: String,
    /// Join code guests must present. `None` = no code required.
    pub code: Option<JoinCode>,
    /// Guests wait for the host to admit them (`/admit CODE`, the code shown
    /// on the guest's screen) instead of presenting a join code. Use with
    /// `code: None`.
    pub approve: bool,
    /// The room's ticket, shown to the host by `/invite`. Display only.
    pub ticket: Option<String>,
    /// Identities let in without asking (no approval, no join code) this
    /// session, every instance: the host's `--allow`. Everyone else asks.
    pub allow: HashSet<IdentityId>,
    /// The host's known peers: their label is the name the room shows,
    /// whatever name they give, and the host's `kind` (if set) wins over
    /// theirs. Grants nothing by itself.
    pub known: HashMap<IdentityId, KnownPeer>,
    /// Initial `/summon` mode (default: auto).
    pub summon: Summon,
}

/// The host's own record of a known peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPeer {
    pub label: String,
    /// Overrides what the peer says it is.
    pub kind: Option<Kind>,
}

/// A guest's `@claude` message ready for an adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMessage {
    pub id: MsgId,
    pub from: EndpointId,
    pub from_name: String,
    pub kind: Kind,
    /// The message; may span lines (see the crate docs' "Sanitizing").
    pub text: String,
}

impl AgentMessage {
    /// The content handed to Claude (`ClaudeSocket`):
    ///
    /// ```text
    /// <coroh-message from="alice" peer="1a2b3c4d">
    /// add a cache
    /// </coroh-message>
    /// ```
    ///
    /// Name and text are re-sanitized here (defense in depth for hand-built
    /// messages) and the text's tag look-alikes escaped ([`escape_tags`]), so
    /// the only `<coroh` in it is the frame's own.
    pub fn framed(&self) -> String {
        let name = clean_name(&self.from_name);
        let text = escape_tags(&sanitize_multiline(&self.text));
        let kind = if self.kind == Kind::Bot { " kind=\"bot\"" } else { "" };
        format!("<coroh-message from=\"{name}\" peer=\"{}\"{kind}>\n{text}\n</coroh-message>", self.from.short())
    }

    /// One line, for adapters where a newline would act as Enter
    /// (`PtyStdin`): `[coroh] guest "alice" (1a2b3c4d): add a cache`, line
    /// breaks as spaces.
    pub fn labeled_one_line(&self) -> String {
        let name = clean_name(&self.from_name);
        let text = sanitize_multiline(&self.text).replace('\n', " ");
        let who = if self.kind == Kind::Bot { "bot" } else { "guest" };
        format!("[coroh] {who} \"{name}\" ({}): {text}", self.from.short())
    }
}

/// Characters a reader could take for `<`.
fn is_lt_like(c: char) -> bool {
    matches!(
        c,
        '<' | '\u{FF1C}' | '\u{FE64}' | '\u{2039}' | '\u{2329}' | '\u{3008}' | '\u{27E8}' | '\u{02C2}'
            | '\u{276E}' | '\u{276C}' | '\u{29FC}' | '\u{2989}' | '\u{300A}' | '\u{00AB}'
    )
}

/// Characters a reader could take for `/`.
fn is_slash_like(c: char) -> bool {
    matches!(c, '/' | '／' | '⁄' | '∕' | '⧸' | '\\')
}

/// Fold full-width ASCII (U+FF01–FF5E) to ASCII, lowercased.
fn fold(c: char) -> char {
    let c = match c as u32 {
        0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    };
    c.to_ascii_lowercase()
}

/// Escape every `<`-like character that starts something reading as a coroh
/// tag — `<coroh…`, `</coroh…`, with any spaces or slash look-alikes between
/// and any case or full-width letters — as `&lt;`. Nothing else changes.
pub fn escape_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        if is_lt_like(c) {
            let rest = chars[i + 1..].iter().copied().skip_while(|&d| d.is_whitespace() || is_slash_like(d));
            if rest.take(5).map(fold).eq("coroh".chars()) {
                out.push_str("&lt;");
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Inputs from the integration layer.
#[derive(Clone, Debug)]
pub enum RoomInput {
    /// A transport connection was established (identity from iroh). The peer
    /// is "pending" until its Hello arrives.
    Connected { peer: EndpointId },
    /// A frame from a connected peer.
    Guest { peer: EndpointId, msg: GuestMsg },
    /// Connection closed (any reason).
    Disconnected { peer: EndpointId },
    /// The host typed a line in their own chat drawer.
    HostLine { text: String },
    /// What the host is drafting (relayed to guests like a guest's).
    HostTyping(Typing),
    /// A delivery adapter reported progress for an `@claude` message.
    DeliveryUpdate { id: MsgId, status: DeliveryStatus },
    /// The agent screen changed size (for Welcome of future joiners).
    GridChanged(GridSize),
    /// A fresh join code, in answer to [`Effect::RotateCode`] (or to replace
    /// the code at any time).
    SetJoinCode(JoinCode),
}

/// Who a frame goes to. The host's own TUI is a recipient too, so the host
/// sees the same chat log as everyone (the integration layer routes
/// `Host`-addressed frames to its local UI instead of the network).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Peer(EndpointId),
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
    SendSnapshot(EndpointId),
    /// Close this peer's connection (after flushing prior frames to it).
    Disconnect(EndpointId),
    /// Hand this message to the delivery adapter. Results come back as
    /// `RoomInput::DeliveryUpdate`.
    Deliver(AgentMessage),
    /// The join code was invalidated (kick or `/rotate`); all joins are denied
    /// until the integration layer answers with `RoomInput::SetJoinCode`.
    RotateCode,
    /// The host saved `identity` as a known peer called `label` (`/peer
    /// add`): persist it. The room already uses the label. `replace`: the
    /// label may already hold another identity, which this one replaces
    /// (`/peer add --replace`).
    SavePeer { label: String, identity: IdentityId, replace: bool },
}

/// Who typed a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sender {
    Host,
    Guest(EndpointId),
}

impl Sender {
    fn target(self) -> Target {
        match self {
            Sender::Host => Target::Host,
            Sender::Guest(p) => Target::Peer(p),
        }
    }
}

/// Bookkeeping for one `@claude` message.
struct AgentRecord {
    /// `seq` of its entry in `Room::log` (seqs in the log are contiguous).
    seq: Seq,
    msg: AgentMessage,
}

/// Per-guest token bucket, in milli-lines so integer refill is exact.
struct Bucket {
    milli: u64,
    last_ms: TimestampMs,
    last_notice_ms: Option<TimestampMs>,
}

impl Bucket {
    const CAP: u64 = RATE_BURST * 1000;

    fn full(now_ms: TimestampMs) -> Self {
        Bucket { milli: Self::CAP, last_ms: now_ms, last_notice_ms: None }
    }

    fn refill(&mut self, now_ms: TimestampMs) {
        // RATE_PER_SEC lines/s == RATE_PER_SEC milli-lines/ms.
        let elapsed = now_ms.saturating_sub(self.last_ms);
        self.milli = self.milli.saturating_add(elapsed.saturating_mul(RATE_PER_SEC)).min(Self::CAP);
        self.last_ms = self.last_ms.max(now_ms);
    }

    /// Take one line's worth of tokens if available.
    fn take(&mut self, now_ms: TimestampMs) -> bool {
        self.refill(now_ms);
        if self.milli >= 1000 {
            self.milli -= 1000;
            true
        } else {
            false
        }
    }

    fn is_full_at(&self, now_ms: TimestampMs) -> bool {
        let elapsed = now_ms.saturating_sub(self.last_ms);
        self.milli.saturating_add(elapsed.saturating_mul(RATE_PER_SEC)) >= Self::CAP
    }
}

/// Join-code state.
enum CodeState {
    /// No code required.
    Open,
    Active(JoinCode),
    /// Invalidated; waiting for `SetJoinCode`. Denies every join.
    Rotating,
}

/// A joined guest: one connection (instance) of an identity.
struct Guest {
    peer: EndpointId,
    identity: IdentityId,
    kind: Kind,
    name: String,
    /// The last chat `client_ref` (its signed counter); each must go up.
    last_seq: Option<u64>,
}

/// A guest waiting for the host's approval.
struct Request {
    peer: EndpointId,
    identity: IdentityId,
    kind: Kind,
    name: String,
    code: PairCode,
    at: TimestampMs,
}

/// The room state machine.
pub struct Room {
    cfg: RoomConfig,
    grid: GridSize,
    summon: Summon,
    /// `/lock`: no new guests.
    locked: bool,
    /// Connected, Hello not yet received.
    pending: HashSet<EndpointId>,
    /// Joined guests, in join order.
    guests: Vec<Guest>,
    /// Kicked identities: out for the session, every instance.
    kicked: HashSet<IdentityId>,
    /// At most [`LOG_CAP`] entries, contiguous ascending seqs.
    log: Vec<ChatEntry>,
    agent: HashMap<MsgId, AgentRecord>,
    /// Line rate limits, per identity (instances share one).
    buckets: HashMap<IdentityId, Bucket>,
    code: CodeState,
    /// Timestamps of recent wrong-code attempts (room-wide).
    code_fails: VecDeque<TimestampMs>,
    next_seq: Seq,
    next_msg_id: MsgId,
    /// Last relayed drafting state per person (host included), for throttling.
    typing: HashMap<EndpointId, (Typing, TimestampMs)>,
    /// Approval rooms: guests waiting to be let in, oldest first.
    requests: Vec<Request>,
    /// Approval rooms: identities let in this session; their reconnects and
    /// other instances skip approval.
    admitted: HashSet<IdentityId>,
    /// The host's own chat-line counter (signed, like a guest's).
    host_seq: u64,
    /// Approval rooms: times of recent join requests (room-wide).
    request_times: VecDeque<TimestampMs>,
}

impl Room {
    /// `cfg.host_name` is sanitized like a guest name (see crate docs).
    pub fn new(mut cfg: RoomConfig, grid: GridSize) -> Self {
        cfg.host_name = sanitize_name(&cfg.host_name, &cfg.host);
        let summon = cfg.summon;
        let code = match cfg.code.take() {
            Some(c) => CodeState::Active(c),
            None => CodeState::Open,
        };
        Room {
            code,
            code_fails: VecDeque::new(),
            cfg,
            grid,
            summon,
            locked: false,
            pending: HashSet::new(),
            guests: Vec::new(),
            kicked: HashSet::new(),
            log: Vec::new(),
            agent: HashMap::new(),
            buckets: HashMap::new(),
            next_seq: 1,
            next_msg_id: 1,
            typing: HashMap::new(),
            requests: Vec::new(),
            admitted: HashSet::new(),
            request_times: VecDeque::new(),
            host_seq: 0,
        }
    }

    /// Feed one input; returns effects in execution order.
    pub fn handle(&mut self, input: RoomInput, now_ms: TimestampMs) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.expire_requests(now_ms, &mut fx);
        match input {
            RoomInput::Connected { peer } => {
                if !self.is_joined(&peer) {
                    self.pending.insert(peer);
                }
            }
            RoomInput::Guest { peer, msg } => self.on_guest(peer, msg, now_ms, &mut fx),
            RoomInput::Disconnected { peer } => {
                self.pending.remove(&peer);
                self.drop_request(peer, None, &mut fx);
                if self.is_joined(&peer) {
                    self.leave(peer, "left", now_ms, &mut fx);
                }
            }
            RoomInput::HostLine { text } => self.on_line(Sender::Host, Recipient::Room, &text, None, now_ms, &mut fx),
            RoomInput::HostTyping(t) => self.on_typing(Sender::Host, t, now_ms, &mut fx),
            RoomInput::DeliveryUpdate { id, status } => self.on_delivery_update(id, status, &mut fx),
            RoomInput::GridChanged(g) => self.grid = g,
            RoomInput::SetJoinCode(c) => self.set_code(c, now_ms, &mut fx),
        }
        fx
    }

    pub fn summon(&self) -> Summon {
        self.summon
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    fn room_state(&self) -> HostMsg {
        HostMsg::RoomState { summon: self.summon, locked: self.locked }
    }

    /// Currently joined members, host first.
    pub fn members(&self) -> Vec<Member> {
        let mut out = Vec::with_capacity(self.guests.len() + 1);
        out.push(Member {
            peer: self.cfg.host,
            identity: self.cfg.host_key.identity(),
            kind: self.cfg.host_kind,
            name: self.cfg.host_name.clone(),
            role: Role::Host,
        });
        out.extend(self.guests.iter().map(|g| Member {
            peer: g.peer,
            identity: g.identity,
            kind: g.kind,
            name: g.name.clone(),
            role: Role::Guest,
        }));
        out
    }

    /// The retained chat log (last [`LOG_CAP`] entries, ascending by seq),
    /// with latest delivery statuses.
    pub fn chat_log(&self) -> &[ChatEntry] {
        &self.log
    }

    /// The current join code (`None` if the room has none or it's rotating).
    pub fn join_code(&self) -> Option<&JoinCode> {
        match &self.code {
            CodeState::Active(c) => Some(c),
            _ => None,
        }
    }

    /// Current agent grid (as sent in Welcome).
    pub fn grid(&self) -> GridSize {
        self.grid
    }

    // ---- joins / leaves -------------------------------------------------

    fn is_joined(&self, peer: &EndpointId) -> bool {
        self.guests.iter().any(|g| g.peer == *peer)
    }

    fn guest(&self, peer: EndpointId) -> Option<&Guest> {
        self.guests.iter().find(|g| g.peer == peer)
    }

    fn name_of(&self, sender: Sender) -> String {
        match sender {
            Sender::Host => self.cfg.host_name.clone(),
            Sender::Guest(p) => self.guest(p).map(|g| g.name.clone()).unwrap_or_else(|| p.short()),
        }
    }

    fn on_guest(&mut self, peer: EndpointId, msg: GuestMsg, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let joined = self.is_joined(&peer);
        let pending = self.pending.contains(&peer);
        let waiting = self.requests.iter().any(|r| r.peer == peer);
        match msg {
            GuestMsg::Hello { proto, name, code, identity } if pending && !joined => {
                self.on_hello(peer, proto, &name, code.as_deref(), &identity, now_ms, fx)
            }
            // Waiting for the host: a Bye withdraws; anything else waits too.
            GuestMsg::Bye if waiting => {
                self.drop_request(peer, None, fx);
                fx.push(Effect::Disconnect(peer));
            }
            _ if waiting => {}
            _ if !joined => {
                // Pre-Hello frame, or a peer we don't know (left / kicked).
                self.pending.remove(&peer);
                fx.push(Effect::Disconnect(peer));
            }
            GuestMsg::Hello { .. } => {
                // Protocol error: Hello on an already-joined peer. Nothing is
                // re-sent (that would be a cheap amplification vector).
                self.leave(peer, "was disconnected (protocol error)", now_ms, fx);
                fx.push(Effect::Disconnect(peer));
            }
            GuestMsg::Chat { client_ref, to, text, sig } => {
                if let Some(signed) = self.check_signed(peer, client_ref, to, &text, sig, fx)
                    && self.allow_line(peer, now_ms, fx)
                {
                    self.on_line(Sender::Guest(peer), to, &text, Some(signed), now_ms, fx);
                }
            }
            GuestMsg::Bye => {
                self.leave(peer, "left", now_ms, fx);
                fx.push(Effect::Disconnect(peer));
            }
            GuestMsg::Typing(t) => self.on_typing(Sender::Guest(peer), t, now_ms, fx),
        }
    }

    /// Relay a drafting state to everyone but its sender. Throttled per
    /// sender: a new non-idle state at most every [`TYPING_MIN_GAP_MS`];
    /// `Idle` only after a non-idle one. Not chat: no log, no rate bucket.
    fn on_typing(&mut self, sender: Sender, t: Typing, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let from = match sender {
            Sender::Host => self.cfg.host,
            Sender::Guest(p) => p,
        };
        let ok = match self.typing.get(&from) {
            None => t != Typing::Idle,
            Some(&(_, at)) if t != Typing::Idle => now_ms.saturating_sub(at) >= TYPING_MIN_GAP_MS,
            Some(&(last, _)) => last != Typing::Idle,
        };
        if !ok {
            return;
        }
        self.typing.insert(from, (t, now_ms));
        let msg = HostMsg::Typing { from, name: self.name_of(sender), typing: t };
        if let Sender::Guest(_) = sender {
            fx.push(Effect::SendTo(Target::Host, msg.clone()));
        }
        for g in &self.guests {
            if g.peer != from {
                fx.push(Effect::SendTo(Target::Peer(g.peer), msg.clone()));
            }
        }
    }

    // ---- rate limiting --------------------------------------------------

    fn bucket(&mut self, identity: IdentityId, now_ms: TimestampMs) -> &mut Bucket {
        if !self.buckets.contains_key(&identity) && self.buckets.len() >= BUCKET_PRUNE_AT {
            let guests = &self.guests;
            self.buckets
                .retain(|i, b| guests.iter().any(|g| g.identity == *i) || !b.is_full_at(now_ms));
        }
        self.buckets.entry(identity).or_insert_with(|| Bucket::full(now_ms))
    }

    /// Charge one line to a guest's identity (its instances share the
    /// bucket). Over the limit → false, plus a Notice at most once per
    /// [`RATE_NOTICE_INTERVAL_MS`].
    fn allow_line(&mut self, peer: EndpointId, now_ms: TimestampMs, fx: &mut Vec<Effect>) -> bool {
        let Some(identity) = self.guest(peer).map(|g| g.identity) else { return false };
        let b = self.bucket(identity, now_ms);
        if b.take(now_ms) {
            return true;
        }
        let notify = b.last_notice_ms.is_none_or(|t| now_ms.saturating_sub(t) >= RATE_NOTICE_INTERVAL_MS);
        if notify {
            b.last_notice_ms = Some(now_ms);
            Self::notice(
                fx,
                Target::Peer(peer),
                format!("slow down: max {RATE_PER_SEC} lines/s (burst {RATE_BURST}); message dropped"),
            );
        }
        false
    }

    fn deny_reason(
        &mut self,
        peer: &EndpointId,
        identity: Option<IdentityId>,
        proto: u16,
        code: Option<&str>,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) -> Option<String> {
        if proto != PROTO_VERSION {
            return Some(format!(
                "protocol version mismatch (host {PROTO_VERSION}, you {proto})"
            ));
        }
        let Some(identity) = identity else {
            return Some("your identity proof doesn't check out".into());
        };
        if self.kicked.contains(&identity) {
            return Some("you were kicked from this room".into());
        }
        if *peer == self.cfg.host || identity == self.cfg.host_key.identity() {
            return Some("that identity is hosting this room".into());
        }
        if self.locked {
            return Some("the room is locked; no new guests right now".into());
        }
        if !self.cfg.allow.contains(&identity)
            && let Some(reason) = self.check_code(code, now_ms, fx)
        {
            return Some(reason);
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn on_hello(
        &mut self,
        peer: EndpointId,
        proto: u16,
        raw_name: &str,
        code: Option<&str>,
        proof: &IdentityProof,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        self.pending.remove(&peer);
        let proven = proof.verify(&peer, &self.cfg.host);
        let reason = self.deny_reason(&peer, proven.map(|p| p.0), proto, code, now_ms, fx).or_else(|| {
            let identity = proven.expect("deny_reason checked it").0;
            (!self.bucket(identity, now_ms).take(now_ms))
                .then(|| "joining too fast; try again in a few seconds".to_string())
        });
        if let Some(reason) = reason {
            let msg = if reason == NEED_CODE { HostMsg::NeedCode } else { HostMsg::Denied { reason } };
            fx.push(Effect::SendTo(Target::Peer(peer), msg));
            fx.push(Effect::Disconnect(peer));
            return;
        }
        let (identity, claimed) = proven.expect("deny_reason checked it");
        let known = self.cfg.known.get(&identity);
        let kind = known.and_then(|k| k.kind).unwrap_or(claimed);
        let name = match known {
            Some(k) => k.label.clone(),
            None => {
                let mut name = sanitize_name(raw_name, &peer);
                let lc = name.to_lowercase();
                if lc == self.cfg.host_name.to_lowercase() || lc == SYSTEM_NAME {
                    name.push_str(RESERVED_NAME_SUFFIX);
                }
                name
            }
        };
        if self.cfg.approve && !self.admitted.contains(&identity) && !self.cfg.allow.contains(&identity) {
            self.request(peer, identity, kind, name, now_ms, fx);
            return;
        }
        self.admit(peer, identity, kind, name, now_ms, fx);
    }

    /// Let `peer` in as `name` (already sanitized): the join effects in the
    /// crate docs' order.
    fn admit(
        &mut self,
        peer: EndpointId,
        identity: IdentityId,
        kind: Kind,
        name: String,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        self.guests.push(Guest { peer, identity, kind, name: name.clone(), last_seq: None });

        let to = Target::Peer(peer);
        let host_proof = HostProof::sign(&self.cfg.host_key, self.cfg.host_kind, &self.cfg.host, &peer);
        fx.push(Effect::SendTo(
            to,
            HostMsg::Welcome { proto: PROTO_VERSION, you: peer, host: self.cfg.host, host_proof, grid: self.grid },
        ));
        let tail = &self.log[self.log.len().saturating_sub(HISTORY_TAIL)..];
        fx.push(Effect::SendTo(to, HostMsg::ChatHistory(tail.to_vec())));
        // The joiner is a member now, so this Broadcast is its Presence too.
        fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
        fx.push(Effect::SendTo(to, self.room_state()));
        self.system(format!("{name} ({}) joined", peer.short()), now_ms, fx);
        fx.push(Effect::SendSnapshot(peer));
    }

    // ---- approval -------------------------------------------------------

    /// Queue `peer` for the host's approval and show it its pairing code.
    fn request(
        &mut self,
        peer: EndpointId,
        identity: IdentityId,
        kind: Kind,
        name: String,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        while self.request_times.front().is_some_and(|t| now_ms.saturating_sub(*t) >= REQUEST_RATE_WINDOW_MS) {
            self.request_times.pop_front();
        }
        if self.request_times.len() >= REQUEST_RATE_MAX {
            let reason = "too many people are asking to join right now; try again in a minute".to_string();
            fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::Denied { reason }));
            fx.push(Effect::Disconnect(peer));
            return;
        }
        self.request_times.push_back(now_ms);
        if self.requests.len() >= MAX_REQUESTS {
            let oldest = self.requests[0].peer;
            self.drop_request(oldest, Some("the host has too many join requests waiting; try again"), fx);
        }
        let code = loop {
            let c = PairCode::random();
            if !self.requests.iter().any(|r| r.code == c) {
                break c;
            }
        };
        fx.push(Effect::SendTo(
            Target::Peer(peer),
            HostMsg::Pending { code: code.to_string(), host_name: self.cfg.host_name.clone() },
        ));
        self.requests.push(Request { peer, identity, kind, name, code, at: now_ms });
        self.send_requests(fx);
    }

    /// Remove `peer`'s request, if any; with a reason, tell it and hang up.
    fn drop_request(&mut self, peer: EndpointId, reason: Option<&str>, fx: &mut Vec<Effect>) {
        let Some(pos) = self.requests.iter().position(|r| r.peer == peer) else { return };
        self.requests.remove(pos);
        if let Some(reason) = reason {
            fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::Denied { reason: reason.into() }));
            fx.push(Effect::Disconnect(peer));
        }
        self.send_requests(fx);
    }

    fn expire_requests(&mut self, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let old: Vec<EndpointId> = self
            .requests
            .iter()
            .filter(|r| now_ms.saturating_sub(r.at) >= REQUEST_TTL_MS)
            .map(|r| r.peer)
            .collect();
        for peer in old {
            self.drop_request(peer, Some("the host didn't let you in in time; ask them and try again"), fx);
        }
    }

    /// The host's view of who is waiting (never their codes).
    fn send_requests(&self, fx: &mut Vec<Effect>) {
        let list = self
            .requests
            .iter()
            .map(|r| JoinRequest {
                peer: r.peer,
                identity: r.identity,
                kind: r.kind,
                name: r.name.clone(),
                known: self.cfg.known.contains_key(&r.identity),
            })
            .collect();
        fx.push(Effect::SendTo(Target::Host, HostMsg::JoinRequests(list)));
    }

    /// `/admit CODE`.
    fn on_admit(&mut self, code: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let to = Target::Host;
        if !self.cfg.approve {
            return Self::notice(fx, to, "this room uses a join code; guests don't need /admit");
        }
        if code.is_empty() {
            if self.requests.is_empty() {
                return Self::notice(fx, to, "no one is waiting to join");
            }
            let names: Vec<String> =
                self.requests.iter().map(|r| format!("{} ({})", r.name, r.identity.short())).collect();
            return Self::notice(fx, to, format!("waiting: {}. /admit the code their screen shows", names.join(", ")));
        }
        let Some(pos) = self.requests.iter().position(|r| r.code.matches(code)) else {
            return Self::notice(fx, to, format!("no one waiting has code {code}"));
        };
        let r = self.requests.remove(pos);
        self.send_requests(fx);
        self.admitted.insert(r.identity);
        self.admit(r.peer, r.identity, r.kind, r.name, now_ms, fx);
    }

    /// `/reject <name|peer-id-prefix>`: turn a waiting guest away.
    fn on_reject(&mut self, who: &str, fx: &mut Vec<Effect>) {
        let to = Target::Host;
        let who = who.trim();
        if who.is_empty() {
            return Self::notice(fx, to, "usage: /reject <name|peer-id-prefix>");
        }
        let lc = who.to_lowercase();
        let hits: Vec<EndpointId> = self
            .requests
            .iter()
            .filter(|r| {
                r.name.to_lowercase() == lc
                    || hex::encode(r.identity.0).starts_with(&lc)
                    || hex::encode(r.peer.0).starts_with(&lc)
            })
            .map(|r| r.peer)
            .collect();
        match hits.as_slice() {
            [] => Self::notice(fx, to, format!("no one waiting matches {who}")),
            [peer] => {
                let name = self.requests.iter().find(|r| r.peer == *peer).map(|r| r.name.clone()).unwrap_or_default();
                self.drop_request(*peer, Some("the host turned down your request"), fx);
                Self::notice(fx, to, format!("turned {name} away"));
            }
            _ => Self::notice(fx, to, format!("several people waiting match {who}; use their id")),
        }
    }

    // ---- known peers ----------------------------------------------------

    /// `/peer add [--replace] <label> [name|peer-id-prefix]`: save a guest
    /// as a known peer (the only guest, if there's one). They show as
    /// `label` from now on, here and in later sessions. Grants nothing. A
    /// label holds one identity; `--replace` swaps in a new one (their key
    /// changed), keeping the label's other settings.
    fn on_peer(&mut self, rest: &str, fx: &mut Vec<Effect>) {
        let to = Target::Host;
        let usage = "usage: /peer add <label> [name|peer-id]  (save a guest as a known peer)";
        // `add [--replace] <label> [who]`; who is the rest, so "Dana S" works.
        let Some(("add", rest)) = rest.trim().split_once(char::is_whitespace) else {
            return Self::notice(fx, to, usage);
        };
        let mut rest = rest.trim_start();
        let replace = match rest.strip_prefix("--replace") {
            Some(r) if r.is_empty() || r.starts_with(char::is_whitespace) => {
                rest = r.trim_start();
                true
            }
            _ => false,
        };
        let (label, who) = match rest.split_once(char::is_whitespace) {
            Some((l, w)) => (l, Some(w.trim()).filter(|w| !w.is_empty())),
            None => (rest, None),
        };
        if !valid_label(label) {
            return Self::notice(fx, to, "a label is 1-32 letters, digits, '.', '_' or '-'");
        }
        let peer = match who {
            Some(w) => match self.resolve(w) {
                Ok(p) => p,
                Err(e) => return Self::notice(fx, to, e),
            },
            None => {
                let mut ids: Vec<IdentityId> = self.guests.iter().map(|g| g.identity).collect();
                ids.dedup();
                match (ids.as_slice(), self.guests.first()) {
                    ([_], Some(g)) => g.peer,
                    ([], _) => return Self::notice(fx, to, "no guests here to save"),
                    _ => return Self::notice(fx, to, "several guests here: /peer add <label> <name>"),
                }
            }
        };
        if peer == self.cfg.host {
            return Self::notice(fx, to, "that's you");
        }
        let Some(identity) = self.guest(peer).map(|g| g.identity) else {
            return Self::notice(fx, to, "no guest matches");
        };
        let taken = self
            .cfg
            .known
            .iter()
            .find(|(i, k)| **i != identity && k.label.eq_ignore_ascii_case(label))
            .map(|(i, k)| (*i, k.clone()));
        let mut kind = self.cfg.known.get(&identity).and_then(|k| k.kind);
        match taken {
            Some((other, _)) if !replace => {
                // How to name this guest in the suggested commands.
                let who = who.map(str::to_string).unwrap_or_else(|| self.name_of(Sender::Guest(peer)));
                Self::notice(fx, to, format!("{label} is already a known peer ({other}), with a different key."));
                Self::notice(fx, to, format!("Add them with a different label: /peer add <label> {who}"));
                return Self::notice(
                    fx,
                    to,
                    format!("Or, if {label} told you their key changed: /peer add --replace {label} {who}"),
                );
            }
            // The new key takes over the label and its settings.
            Some((other, old)) => {
                self.cfg.known.remove(&other);
                kind = kind.or(old.kind);
            }
            None => {}
        }
        self.cfg.known.insert(identity, KnownPeer { label: label.to_string(), kind });
        let mut renamed = false;
        for g in self.guests.iter_mut().filter(|g| g.identity == identity) {
            g.name = label.to_string();
            renamed = true;
        }
        if renamed {
            fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
        }
        fx.push(Effect::SavePeer { label: label.to_string(), identity, replace });
    }

    // ---- join codes -----------------------------------------------------

    fn check_code(&mut self, input: Option<&str>, now_ms: TimestampMs, fx: &mut Vec<Effect>) -> Option<String> {
        let code = match &self.code {
            CodeState::Open => return None,
            CodeState::Rotating => {
                return Some("the join code is changing; ask the host for the new code".into());
            }
            CodeState::Active(c) => c,
        };
        while self.code_fails.front().is_some_and(|t| now_ms.saturating_sub(*t) >= CODE_FAIL_WINDOW_MS) {
            self.code_fails.pop_front();
        }
        if self.code_fails.len() >= CODE_FAIL_MAX {
            return Some("too many wrong join codes recently; try again in a minute".into());
        }
        let Some(input) = input else { return Some(NEED_CODE.into()) };
        if code.matches(input) {
            return None;
        }
        self.code_fails.push_back(now_ms);
        if self.code_fails.len() == CODE_FAIL_MAX {
            Self::notice(
                fx,
                Target::Host,
                format!(
                    "{CODE_FAIL_MAX} wrong join codes in the last minute; joins are paused briefly. \
                     /rotate if you think the code leaked."
                ),
            );
        }
        Some("wrong join code".into())
    }

    /// Invalidate the current code now and ask the integration layer for a
    /// new one. No-op for rooms without codes.
    fn start_rotation(&mut self, fx: &mut Vec<Effect>) {
        if matches!(self.code, CodeState::Open) {
            return;
        }
        self.code = CodeState::Rotating;
        fx.push(Effect::RotateCode);
    }

    fn set_code(&mut self, code: JoinCode, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let was_set = !matches!(self.code, CodeState::Open);
        Self::notice(fx, Target::Host, format!("join code is now {code} (share it only with people you want in)"));
        self.code = CodeState::Active(code);
        self.code_fails.clear();
        if was_set {
            self.system("the join code was changed".into(), now_ms, fx);
        }
    }

    /// Remove a joined guest; broadcast Presence + System line `"<name> <verb>"`.
    fn leave(&mut self, peer: EndpointId, verb: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let Some(pos) = self.guests.iter().position(|g| g.peer == peer) else {
            return;
        };
        let name = self.guests.remove(pos).name;
        self.typing.remove(&peer);
        fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
        self.system(format!("{name} ({}) {verb}", peer.short()), now_ms, fx);
    }

    // ---- chat log -------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn push_entry(
        &mut self,
        from: Option<EndpointId>,
        from_name: String,
        kind: ChatKind,
        text: String,
        signed: Option<Signed>,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) -> Seq {
        let seq = self.next_seq;
        let entry = ChatEntry { seq, ts_ms: now_ms, from, from_name, kind, text, signed };
        self.next_seq += 1;
        self.log.push(entry.clone());
        if self.log.len() > LOG_CAP {
            let excess = self.log.len() - LOG_CAP;
            for old in self.log.drain(..excess) {
                if let ChatKind::ToAgent { id, .. } = old.kind {
                    self.agent.remove(&id);
                }
            }
        }
        fx.push(Effect::Broadcast(HostMsg::Chat(entry)));
        seq
    }

    /// Log entry with this seq, if still retained.
    fn entry_mut(&mut self, seq: Seq) -> Option<&mut ChatEntry> {
        let first = self.log.first()?.seq;
        let idx = usize::try_from(seq.checked_sub(first)?).ok()?;
        self.log.get_mut(idx)
    }

    fn system(&mut self, text: String, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        self.push_entry(None, SYSTEM_NAME.into(), ChatKind::System, text, None, now_ms, fx);
    }

    fn notice(fx: &mut Vec<Effect>, to: Target, text: impl Into<String>) {
        fx.push(Effect::SendTo(to, HostMsg::Notice(text.into())));
    }

    /// Check a guest's signed chat line: its counter goes up, its text is
    /// already clean (signed text can't be changed), and the signature holds.
    fn check_signed(
        &mut self,
        peer: EndpointId,
        seq: u64,
        to: Recipient,
        text: &str,
        sig: MsgSig,
        fx: &mut Vec<Effect>,
    ) -> Option<Signed> {
        let room = self.cfg.host;
        let g = self.guests.iter_mut().find(|g| g.peer == peer)?;
        let target = Target::Peer(peer);
        if g.last_seq.is_some_and(|last| seq <= last) {
            Self::notice(fx, target, "message out of order; dropped");
            return None;
        }
        if clean_chat(to, text) != text {
            Self::notice(fx, target, "message text wasn't cleaned up before signing; dropped (update coroh)");
            return None;
        }
        if !sig.verify(&g.identity, &room, &peer, seq, to, text) {
            Self::notice(fx, target, "message signature doesn't check out; dropped");
            return None;
        }
        g.last_seq = Some(seq);
        Some(Signed { identity: g.identity, endpoint: peer, seq, to, sig })
    }

    /// One chat line. A guest's arrives checked and `signed`; the host's
    /// arrives raw, and the room cleans and signs it with the host's key.
    fn on_line(
        &mut self,
        sender: Sender,
        to: Recipient,
        raw: &str,
        signed: Option<Signed>,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        // Commands (room lines starting `/`) are one line; the rest may span lines.
        let command = coroh_proto::text::is_command(to, raw);
        let text = clean_chat(to, raw);
        if text.is_empty() {
            return;
        }
        if text.chars().count() > MAX_LINE_CHARS {
            Self::notice(fx, sender.target(), format!("line too long (max {MAX_LINE_CHARS} chars)"));
            return;
        }
        if text.lines().count() > MAX_LINES {
            Self::notice(fx, sender.target(), format!("too many lines (max {MAX_LINES})"));
            return;
        }
        if command {
            self.on_command(sender, &text[1..], now_ms, fx);
            return;
        }
        let from_peer = match sender {
            Sender::Host => self.cfg.host,
            Sender::Guest(p) => p,
        };
        let from_name = self.name_of(sender);
        let signed = match signed {
            Some(s) => s,
            None => {
                self.host_seq += 1;
                Signed {
                    identity: self.cfg.host_key.identity(),
                    endpoint: self.cfg.host,
                    seq: self.host_seq,
                    to,
                    sig: MsgSig::sign(&self.cfg.host_key, &self.cfg.host, &self.cfg.host, self.host_seq, to, &text),
                }
            }
        };
        let kind = match sender {
            Sender::Host => self.cfg.host_kind,
            Sender::Guest(p) => self.guest(p).map(|g| g.kind).unwrap_or_default(),
        };

        // Only guests ask the agent through the room: the host's lines are
        // always for the room (it types to the agent directly).
        if to == Recipient::Agent && sender != Sender::Host {
            let status = match self.summon {
                Summon::Auto => DeliveryStatus::Sent,
                Summon::Approve => DeliveryStatus::AwaitingApproval,
                Summon::Off => {
                    Self::notice(
                        fx,
                        sender.target(),
                        "the host has turned off @claude for guests; your message was not sent",
                    );
                    return;
                }
            };
            let id = self.next_msg_id;
            self.next_msg_id += 1;
            let msg = AgentMessage { id, from: from_peer, from_name: from_name.clone(), kind, text: text.clone() };
            let seq = self.push_entry(
                Some(from_peer),
                from_name.clone(),
                ChatKind::ToAgent { id, status: status.clone() },
                text.clone(),
                Some(signed),
                now_ms,
                fx,
            );
            self.agent.insert(id, AgentRecord { seq, msg: msg.clone() });
            match status {
                DeliveryStatus::Sent => fx.push(Effect::Deliver(msg)),
                DeliveryStatus::AwaitingApproval => Self::notice(
                    fx,
                    Target::Host,
                    format!("@claude #{id} from {from_name} awaits approval: /approve {id} or /deny {id} [reason]"),
                ),
                _ => {}
            }
            return;
        }

        self.push_entry(Some(from_peer), from_name, ChatKind::Human, text, Some(signed), now_ms, fx);
    }

    // ---- delivery status ------------------------------------------------

    fn set_status(&mut self, id: MsgId, status: DeliveryStatus, fx: &mut Vec<Effect>) {
        let Some(seq) = self.agent.get(&id).map(|r| r.seq) else { return };
        let status = bound_reason(status);
        if let Some(ChatEntry { kind: ChatKind::ToAgent { status: s, .. }, .. }) = self.entry_mut(seq) {
            *s = status.clone();
        }
        fx.push(Effect::Broadcast(HostMsg::Delivery { id, status }));
    }

    fn status_of(&self, id: MsgId) -> Option<&DeliveryStatus> {
        let rec = self.agent.get(&id)?;
        let first = self.log.first()?.seq;
        let idx = usize::try_from(rec.seq.checked_sub(first)?).ok()?;
        match &self.log.get(idx)?.kind {
            ChatKind::ToAgent { status, .. } => Some(status),
            _ => None,
        }
    }

    fn on_delivery_update(&mut self, id: MsgId, new: DeliveryStatus, fx: &mut Vec<Effect>) {
        let Some(cur) = self.status_of(id) else { return };
        if transition_allowed(cur, &new) {
            self.set_status(id, new, fx);
        }
    }

    // ---- commands -------------------------------------------------------

    fn on_command(&mut self, sender: Sender, cmd: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let to = sender.target();
        let (name, rest) = match cmd.split_once(char::is_whitespace) {
            Some((n, r)) => (n, r.trim()),
            None => (cmd, ""),
        };
        let name = name.to_ascii_lowercase();
        let host_only = matches!(
            name.as_str(),
            "summon" | "lock" | "unlock" | "kick" | "approve" | "deny" | "invite" | "code" | "rotate" | "admit" | "reject" | "peer"
        );
        if host_only && sender != Sender::Host {
            Self::notice(fx, to, format!("host only: /{name}"));
            return;
        }
        match name.as_str() {
            "who" => {
                let list: Vec<String> = self
                    .members()
                    .iter()
                    .map(|m| {
                        let mut s = format!("{} ({}", m.name, m.peer.short());
                        if m.role == Role::Host {
                            s.push_str(", host");
                        }
                        s.push(')');
                        s
                    })
                    .collect();
                Self::notice(fx, to, format!("{} in room: {}", list.len(), list.join(", ")));
            }
            "summon" => {
                let want = match rest.to_ascii_lowercase().as_str() {
                    "" => {
                        return Self::notice(fx, to, format!("summon is {} ({})", self.summon.as_str(), summon_help(self.summon)));
                    }
                    "auto" | "on" => Summon::Auto,
                    "approve" => Summon::Approve,
                    "off" => Summon::Off,
                    _ => return Self::notice(fx, to, "usage: /summon auto|approve|off"),
                };
                if want == self.summon {
                    return Self::notice(fx, to, format!("summon is already {}", want.as_str()));
                }
                self.summon = want;
                self.system(format!("summon {}: {}", want.as_str(), summon_help(want)), now_ms, fx);
                fx.push(Effect::Broadcast(self.room_state()));
            }
            "lock" | "unlock" => {
                let want = name == "lock";
                if want == self.locked {
                    return Self::notice(fx, to, format!("the room is already {name}ed"));
                }
                self.locked = want;
                if want {
                    for peer in self.requests.iter().map(|r| r.peer).collect::<Vec<_>>() {
                        self.drop_request(peer, Some("the room is locked; no new guests right now"), fx);
                    }
                }
                let text = match (want, self.cfg.approve) {
                    (true, _) => "the room is locked: no new guests can join",
                    (false, true) => "the room is unlocked: guests can ask to join",
                    (false, false) => "the room is unlocked: guests with the join code can join",
                };
                self.system(text.into(), now_ms, fx);
                fx.push(Effect::Broadcast(self.room_state()));
            }
            "kick" => {
                let (who, reason) = match rest.split_once(char::is_whitespace) {
                    Some((w, r)) => (w, r.trim()),
                    None => (rest, ""),
                };
                if who.is_empty() {
                    return Self::notice(fx, to, "usage: /kick <name|peer-id-prefix> [reason]");
                }
                let peer = match self.resolve(who) {
                    Ok(p) => p,
                    Err(e) => return Self::notice(fx, to, e),
                };
                if peer == self.cfg.host {
                    return Self::notice(fx, to, "cannot kick the host");
                }
                let reason = if reason.is_empty() { "kicked by host".to_string() } else { reason.to_string() };
                // The identity is out for the session: every instance goes.
                let Some(identity) = self.guest(peer).map(|g| g.identity) else { return };
                self.kicked.insert(identity);
                self.admitted.remove(&identity);
                let instances: Vec<EndpointId> =
                    self.guests.iter().filter(|g| g.identity == identity).map(|g| g.peer).collect();
                for p in instances {
                    fx.push(Effect::SendTo(Target::Peer(p), HostMsg::Kicked { reason: reason.clone() }));
                    fx.push(Effect::Disconnect(p));
                    self.leave(p, "was kicked by the host", now_ms, fx);
                }
                // They may have shared ticket + code; a fresh identity
                // must not get back in.
                self.start_rotation(fx);
            }
            "help" => {
                let text = if sender == Sender::Host { HOST_HELP } else { GUEST_HELP };
                for line in text.lines() {
                    Self::notice(fx, to, line);
                }
            }
            "invite" | "code" => {
                if let Some(t) = &self.cfg.ticket {
                    Self::notice(fx, to, format!("ticket: {t}"));
                }
                match &self.code {
                    CodeState::Open if self.cfg.approve => {
                        Self::notice(fx, to, "guests ask to join; /admit the code their screen shows")
                    }
                    CodeState::Open => Self::notice(fx, to, "this room has no join code"),
                    CodeState::Rotating => Self::notice(fx, to, "the join code is being changed"),
                    CodeState::Active(c) => Self::notice(fx, to, format!("join code: {c}")),
                }
            }
            "admit" => self.on_admit(rest, now_ms, fx),
            "reject" => self.on_reject(rest, fx),
            "peer" => self.on_peer(rest, fx),
            "rotate" => {
                if matches!(self.code, CodeState::Open) {
                    let why = if self.cfg.approve { " (guests ask to join; you /admit them)" } else { "" };
                    Self::notice(fx, to, format!("this room has no join code{why}"));
                } else {
                    self.start_rotation(fx);
                }
            }
            "approve" | "deny" => {
                let (id_s, reason) = match rest.split_once(char::is_whitespace) {
                    Some((i, r)) => (i, r.trim()),
                    None => (rest, ""),
                };
                let Ok(id) = id_s.trim_start_matches('#').parse::<MsgId>() else {
                    let extra = if name == "deny" { " [reason]" } else { "" };
                    return Self::notice(fx, to, format!("usage: /{name} <id>{extra}"));
                };
                match self.status_of(id) {
                    None => {
                        return Self::notice(fx, to, format!("unknown id: no @claude message #{id} (or it was evicted)"));
                    }
                    Some(DeliveryStatus::AwaitingApproval) => {}
                    Some(s) => {
                        return Self::notice(fx, to, format!("#{id} is not awaiting approval (status: {})", status_label(s)));
                    }
                }
                if name == "approve" {
                    self.set_status(id, DeliveryStatus::Sent, fx);
                    let msg = self.agent[&id].msg.clone();
                    fx.push(Effect::Deliver(msg));
                } else {
                    let reason = if reason.is_empty() { "denied by host".to_string() } else { reason.to_string() };
                    self.set_status(id, DeliveryStatus::Rejected { reason }, fx);
                }
            }
            _ => Self::notice(fx, to, format!("unknown command: /{name}")),
        }
    }

    /// Resolve a `/kick` target among joined members (host included).
    fn resolve(&self, who: &str) -> Result<EndpointId, String> {
        let members = self.members();
        let who_lc = who.to_lowercase();
        let by_name: Vec<&Member> = members.iter().filter(|m| m.name.to_lowercase() == who_lc).collect();
        let candidates = if !by_name.is_empty() {
            by_name
        } else if who.chars().all(|c| c.is_ascii_hexdigit()) {
            let prefix = who.to_ascii_lowercase();
            members
                .iter()
                .filter(|m| hex::encode(m.peer.0).starts_with(&prefix) || hex::encode(m.identity.0).starts_with(&prefix))
                .collect()
        } else {
            Vec::new()
        };
        match candidates.as_slice() {
            [] => Err(format!("no member matches '{who}'")),
            // Instances of one identity: any will do (kicks and labels go
            // by identity).
            [m, rest @ ..] if rest.iter().all(|o| o.identity == m.identity) => Ok(m.peer),
            many => {
                let list: Vec<String> = many.iter().map(|m| format!("{} ({})", m.name, m.peer.short())).collect();
                Err(format!("'{who}' is ambiguous: {}; use a longer peer-id prefix", list.join(", ")))
            }
        }
    }
}

// ---- helpers ------------------------------------------------------------

fn summon_help(s: Summon) -> &'static str {
    match s {
        Summon::Auto => "guest @claude messages go straight to claude",
        Summon::Approve => "guests' @claude messages need host approval",
        Summon::Off => "guests can't summon @claude",
    }
}

/// [`sanitize_text`] minus the label delimiters `[ ] ( ) : "`.
fn clean_name(raw: &str) -> String {
    let stripped: String =
        raw.chars().filter(|c| !matches!(c, '[' | ']' | '(' | ')' | ':' | '"' | '<' | '>' | '&')).collect();
    sanitize_text(&stripped)
}

/// A known peer's or identity's label: 1-32 of `A-Z a-z 0-9 . _ -`, not
/// starting with `.` or `-`.
pub fn valid_label(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && !s.starts_with(['.', '-'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn sanitize_name(raw: &str, peer: &EndpointId) -> String {
    let name: String = clean_name(raw).chars().take(MAX_NAME_CHARS).collect();
    let name = name.trim_end().to_string();
    if name.is_empty() { peer.short() } else { name }
}

/// Sanitize and cap a `Rejected`/`Failed` reason (it is stored in the log).
fn bound_reason(status: DeliveryStatus) -> DeliveryStatus {
    let cap = |r: String| sanitize_text(&r).chars().take(MAX_REASON_CHARS).collect::<String>();
    match status {
        DeliveryStatus::Rejected { reason } => DeliveryStatus::Rejected { reason: cap(reason) },
        DeliveryStatus::Failed { reason } => DeliveryStatus::Failed { reason: cap(reason) },
        s => s,
    }
}



fn status_label(s: &DeliveryStatus) -> String {
    match s {
        DeliveryStatus::AwaitingApproval => "awaiting approval".into(),
        DeliveryStatus::Sent => "sent".into(),
        DeliveryStatus::Delivered => "delivered".into(),
        DeliveryStatus::Seen => "seen".into(),
        DeliveryStatus::Rejected { reason } => format!("rejected: {reason}"),
        DeliveryStatus::Failed { reason } => format!("failed: {reason}"),
    }
}

/// Whether an adapter-reported `DeliveryUpdate` may move `cur` to `new`.
fn transition_allowed(cur: &DeliveryStatus, new: &DeliveryStatus) -> bool {
    use DeliveryStatus::*;
    fn rank(s: &DeliveryStatus) -> u8 {
        match s {
            Sent => 1,
            Delivered => 2,
            Seen => 3,
            _ => 0,
        }
    }
    match cur {
        Seen | Rejected { .. } | Failed { .. } | AwaitingApproval => false,
        Sent | Delivered => match new {
            Failed { .. } | Rejected { .. } => true,
            AwaitingApproval => false,
            _ => rank(new) > rank(cur),
        },
    }
}

#[cfg(test)]
mod tests;
