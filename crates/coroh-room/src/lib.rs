//! coroh-room: the host's room logic, **sans-IO**.
//!
//! [`Room`] is a pure state machine: feed it [`RoomInput`]s, get back
//! [`Effect`]s. It never touches the network or the clock (the caller passes
//! `now_ms`). The integration layer (coroh-cli) owns the IO and executes
//! effects. This keeps every moderation rule unit-testable.
//!
//! Also here: [`delivery`], the Claude Code inbox-socket adapter. It is
//! parked: nothing in the workspace calls it (see its module docs).
//!
//! ## Rules (DESIGN.md "Rooms and admission")
//! - A line starting with `/` is a slash command, anything else is human
//!   chat. Empty/whitespace lines are ignored.
//! - Every accepted line becomes a [`coroh_proto::ChatEntry`] with the next
//!   `seq`, appended to the log, and broadcast to **all** members (including
//!   the sender and the host).
//! - There is no per-guest mute: identities are free, so a muted guest could
//!   just rejoin. `/kick` (which rotates the code) and `/lock` are the levers.
//! - Commands. Anyone: `/who` (Notice to sender), `/help`. Host only:
//!   `/lock`, `/unlock`, `/kick <name|peer-prefix> [reason]`, `/invite`
//!   (alias `/code`), `/rotate`, `/admit <code>`, `/reject <name>`,
//!   `/peer add …`. Non-host using host commands → Notice "host only".
//!   Locks and kicks produce a System chat line. Unknown command → Notice.
//! - Join: `GuestMsg::Hello` validated against proto version, the kicked
//!   set, the lock (`/lock`), the **join code** (see "Join codes"), and the
//!   rate limit. Reject → `SendTo` Denied (or `NeedCode`, for a missing
//!   code), then `Disconnect`. In an approval room the guest then waits for
//!   the host (see "Approval"). Accept → the effects below, **in this order** (the
//!   integration layer relies on `Welcome` being the first frame a joiner
//!   gets, and must treat the peer as joined for `Broadcast` from then on):
//!   1. `SendTo(joiner, Welcome)`, carrying the room's [`RoomKind`]
//!   2. `SendTo(joiner, ChatHistory)`: the last [`HISTORY_TAIL`] entries
//!   3. `Broadcast(Presence)`: the joiner's (only) copy of Presence
//!   4. `SendTo(joiner, RoomState { locked })`
//!   5. `CoClaude` rooms only: `SendTo(joiner, Activity)` for each member
//!      whose activity is not the default, then `SendTo(joiner, Watches)`
//!      for each member who watches anything (see "Watches"), then
//!      `SendTo(joiner, Code)` while code sharing is on (see "Code
//!      sharing"), then `SendTo(joiner, Ports)` while a port is shared
//!      (see "Ports"), then `SendTo(joiner, Offers { open: true })` while
//!      the host takes offers (see "Offers"), then `SendTo(joiner,
//!      RowHistory)` chunks (see "Transcript rows")
//!   6. `Broadcast(Chat)`: the System "x joined" line
//! - `/lock`, `/unlock` changing the value → System line +
//!   `Broadcast(RoomState)`.
//! - `/lock`: guests already in stay; every new Hello is denied ("the room is
//!   locked") until `/unlock`. Checked before the join code, so locked-room
//!   attempts don't count toward the wrong-code limiter.
//! - Any GuestMsg from a peer that hasn't completed Hello → Disconnect.
//! - Leave / Bye → remove, broadcast Presence + System line.
//! - Kick → `SendTo` Kicked + `Disconnect`, remember the identity in the
//!   kicked set, and **rotate the join code** (below).
//!
//! - Typed host actions ([`Room::host_action`], [`HostAction`]) run the same
//!   code as `/admit`, `/reject`, `/kick` and `/lock`/`/unlock`, with the
//!   same effects, and also say whether they found their target.
//!
//! ## Transcript rows (`RoomKind::CoClaude`)
//! One log for the room; every row has an author. The host's integration
//! feeds the host's own rows in batches through [`Room::host_rows`] (or
//! [`RoomInput::HostRows`], which drops the outcome), and what the host's
//! Claude is doing as [`RoomInput::HostSession`]. A joined guest sends the
//! same of its own session as `GuestMsg::Rows` and `GuestMsg::Activity`
//! (protocol v13). Everyone gets everyone's, the author included.
//! - A whole batch is refused, with no effect and nothing changed, in a
//!   `Chat` room ([`RowsError::NotCoClaude`]), with more than
//!   [`coroh_proto::ROW_BATCH_MAX`] rows ([`RowsError::TooMany`]) or more
//!   than [`coroh_proto::ROW_BATCH_BYTES`] of summed text
//!   ([`RowsError::TooBig`]).
//! - Otherwise each row in order: one whose `(id, idx)` is already held from
//!   the same author's identity (including earlier in the same batch) is
//!   counted as a duplicate; one that fails [`coroh_proto::Row::check`] is
//!   skipped and reported by its index with the [`RowError`]; so is a note
//!   over its author's rate ([`NOTE_BURST`], one more every
//!   [`NOTE_REFILL_MS`]; [`RowError::Rate`]). An `End` row's text is drawn
//!   like a note's, so a guest's (guests only: the host's own is never
//!   limited) over a rate of its own ([`END_TEXT_BURST`],
//!   [`END_TEXT_REFILL_MS`]) is taken with no text. The rest get the next row
//!   seqs (from 1, apart from chat seqs). No host Notice either way: the
//!   [`RowsOutcome`] is the report.
//! - Exactly one `Broadcast(HostMsg::Rows)` holding the accepted rows in
//!   order when at least one was accepted, nothing otherwise. The host's own
//!   client gets it too.
//! - A guest's `Rows` frame goes the same way, with the guest as the author
//!   and the room's own clock as the time. The frame is dropped whole when
//!   [`coroh_proto::check_drafts`] refuses it, or when it doesn't fit what
//!   its identity may send now: [`GUEST_ROW_BURST`] rows, refilled at
//!   [`GUEST_ROW_PER_SEC`]/s, and [`GUEST_ROW_BYTES_BURST`] of text,
//!   refilled at [`GUEST_ROW_BYTES_PER_SEC`]/s. The guest is told of the
//!   second case ([`ROWS_TOO_FAST`], at most once per
//!   [`ROWS_NOTICE_INTERVAL_MS`]); a note over its rate is refused alone,
//!   silently. Either way the guest gets one `HostMsg::RowsAck` for the
//!   frame, last: how many rows were taken and how many were held already
//!   (`0, 0` for a frame dropped whole). So an admitted guest can push older rows out of the log, at
//!   that pace, until the host kicks it.
//! - A note may name the member it is addressed to ([`Row::to`]): kept when
//!   that is a member now and not the author, otherwise cleared (the note is
//!   still taken). Everyone gets the note either way.
//! - The row log keeps at most [`ROW_LOG_CAP`] rows and [`ROW_LOG_BYTES`] of
//!   text, oldest dropped. [`Room::last_row`] and [`Room::row_seq`] survive
//!   eviction, so the integration can say where capture stopped. `last_row`
//!   is kept per author and follows `Prompt` and `Reply` rows only: a `Note`
//!   or `End` row is no place in a transcript.
//! - The room holds one [`Activity`] per member ([`Room::sessions`]).
//!   `HostSession` sets the host's and is broadcast as `HostMsg::Activity`
//!   when it changes; an idle one names no tool, one that fails
//!   [`Activity::check`] is ignored. A guest's `Activity` frame sets that
//!   guest's the same way, at most [`ACTIVITY_BURST`] frames, refilled at
//!   [`ACTIVITY_PER_SEC`]/s, the rest dropped with no answer. In a `Chat`
//!   room each of these (and a guest's `Rows`) changes nothing and is
//!   answered with a Notice. A member that leaves loses its entry, with no frame:
//!   receivers drop it by `Presence`.
//! - A joiner gets the last [`ROW_BACKLOG`] rows cut to
//!   [`ROW_BACKLOG_BYTES`] of text, ascending, in `RowHistory` chunks: a
//!   chunk closes when the next row would take its text past
//!   [`coroh_proto::ROW_HISTORY_CHUNK_BYTES`]; the last has `done: true`; an
//!   empty log sends one empty chunk with `done: true`.
//! - Bots can't join a `CoClaude` room: a Hello whose kind (after a known
//!   peer's override) is `Kind::Bot` is denied.
//!
//! ## Watches (`RoomKind::CoClaude`, protocol v13)
//! What each member's Claude asks to hear about ([`Watch`]). The room keeps
//! and relays the lists, and matches only commits against them (see
//! "Commits and overlaps").
//! - A guest's `Watch` frame, or [`RoomInput::HostWatches`], replaces that
//!   member's whole list. A list that changed is broadcast as
//!   `HostMsg::Watches`; the same list again does nothing.
//! - One that [`coroh_proto::check_watches`] refuses, or any in a `Chat`
//!   room, changes nothing and is not answered. A guest's changes are
//!   limited to [`WATCH_SET_BURST`], one more every [`WATCH_SET_REFILL_MS`];
//!   the rest are dropped with no answer (the next one taken is the whole
//!   list again). The host's own have no rate.
//! - A member that leaves loses its list, with no frame: receivers drop it
//!   by `Presence`.
//!
//! ## Commits and overlaps (`RoomKind::CoClaude`, protocol v13)
//! Two things only the member that has them can say. A frame that fails a
//! check here is dropped with no effect and no answer; a guest's cost its
//! identity one of [`TELL_BURST`], one more every [`TELL_REFILL_MS`], both
//! kinds together. The host's own `HostCommits` have no rate.
//! - `GuestMsg::Commits`, or [`RoomInput::HostCommits`], is for one other
//!   member, `to`. It goes on as `HostMsg::Commits`, to `to` alone, only when
//!   [`coroh_proto::check_commits`] passes and every path in it matches a
//!   `commits` pattern of the list the room holds for `to`: nobody is sent a
//!   path of a commit they did not ask about.
//! - `GuestMsg::Overlap`, or [`RoomInput::HostOverlap`], says the sender has
//!   changes in the file another member, `with`, is editing. It is broadcast
//!   as `HostMsg::Overlap` only while that member's [`Activity`] is an edit
//!   or a write of exactly that path, or was within [`EDITED_MS`] (finding
//!   the changes can take longer than the edit), so the path is one everybody
//!   was shown already. The same pair and path the same way round is not said
//!   again for [`OVERLAP_QUIET_MS`] (the last [`OVERLAPS_HELD`] are
//!   remembered). The editor picks what it announces, so the host's own are
//!   limited too: the same allowance for each editor's identity.
//!
//! ## Code sharing (`RoomKind::CoClaude`, protocol v9)
//! The room holds the host's [`CodeGrant`] (two levels, `commits` and
//! `uncommitted`) and a count of how often the host's HEAD or branch moved
//! ([`RoomInput::HeadMoved`]); it never holds where they are, so no frame
//! of the room can tell a guest. It serves no code itself: the
//! integration answers SYNC streams, and asks [`Room::code_grant`] and
//! [`Room::guest_identity`] before it reads a request.
//! - [`HostAction::CodeGrant`] sets the grant. Turning a level **on** is
//!   refused ([`HostActionError::OpenRoom`], nothing changes) unless the
//!   room is a `CoClaude` approval room with no join code and an empty
//!   allow list: in such a room every new identity needs the host's
//!   `/admit`, so the grant follows admission and nothing else. Turning
//!   levels off is always allowed. A join code set later
//!   ([`RoomInput::SetJoinCode`]) turns the grant off.
//! - A change of grant is broadcast as `HostMsg::Code`; so is a move of
//!   HEAD or its branch while `commits` is on. The frame carries the grant
//!   and the count, never an id or a name.
//! - The grant follows admission, not the lock. Locking or unlocking
//!   doesn't touch it; locking stops new joins, not serving guests already
//!   in. An identity the host let in this session gets `Code` again when it
//!   reconnects (unless kicked, or the room is locked), with no host
//!   action. A new identity always waits for `/admit`, and gets `Code`
//!   only then.
//!
//! ## Ports (`RoomKind::CoClaude`, protocol v10)
//! The room holds the set of TCP ports the host shares on its own loopback
//! with every admitted guest ([`Room::ports`]). It forwards nothing itself:
//! the integration answers forward streams and checks each one against
//! this set when it is opened.
//! - [`HostAction::SharePort`] adds a port. It is refused, with nothing
//!   changed, by the same rule as turning code sharing on
//!   ([`HostActionError::OpenRoom`]: a `CoClaude` approval room with no
//!   join code and an empty allow list), for port 0
//!   ([`HostActionError::BadPort`]), and past
//!   [`coroh_proto::forward::PORTS_MAX`] ports
//!   ([`HostActionError::TooManyPorts`]). A port already shared is no
//!   change.
//! - [`HostAction::StopPort`] removes one port, or all of them. Narrowing
//!   is never refused; stopping a port that isn't shared is no change.
//! - Each change is broadcast as `HostMsg::Ports` with the whole list,
//!   ascending (an empty list when the last port goes). A join code set
//!   later ([`RoomInput::SetJoinCode`]) empties the list, as it turns the
//!   code grant off.
//! - A joiner (a new admission or a reconnect) gets `Ports` right after
//!   `Code` while the list isn't empty. A waiting guest gets none until the
//!   host admits it; a kicked identity never does. Like the code grant, the
//!   list follows admission, not the lock, and a kick doesn't change it.
//!
//! ## Offers (`RoomKind::CoClaude`, protocol v11)
//! A guest can offer the host one commit back ([`coroh_proto::offer`]).
//! The room keeps the list; it moves no object itself: the integration
//! answers PUSH streams, and asks [`Room::accept_offers`],
//! [`Room::guest_identity`] and [`Room::taking_for`] before it reads one.
//! - [`HostAction::AcceptOffers`] turns taking offers on or off. On is
//!   refused ([`HostActionError::OpenRoom`]) by the same rule as code and
//!   port sharing. A change is broadcast as `HostMsg::Offers { open }`.
//!   Off removes every `Open` and `Taking` entry (each owner gets
//!   `OfferState { n, Dropped }`) and keeps `Taken` ones. A join code set
//!   later ([`RoomInput::SetJoinCode`]) turns it off the same way.
//! - `GuestMsg::Offer` counts only from a joined guest. Over the
//!   identity's offer rate ([`coroh_proto::offer::OFFER_RATE_BURST`], one
//!   more every [`coroh_proto::offer::OFFER_RATE_EVERY_MS`]) it is dropped
//!   with no answer, whether or not the host takes offers. While off it is
//!   answered `Refused(Closed)` and nothing is stored. A commit count outside the bounds, or an `n` not above this
//!   instance's last one, is `Refused(Bad)`; past
//!   [`coroh_proto::offer::OFFERS_PER_GUEST`] open for the identity,
//!   [`coroh_proto::offer::OFFERS_PER_ROOM`] open in the room or
//!   [`coroh_proto::offer::OFFERS_TAKEN_MAX`] taken, `Refused(TooMany)`.
//!   Else it is stored `Open` with the next id (from 1, never reused) and
//!   answered `Listed`.
//! - `GuestMsg::OfferWithdraw { n }` removes that instance's `Open` or
//!   `Taking` entry (`Dropped`); an unknown `n` is ignored. A guest instance
//!   leaving (Bye, disconnect, kick) loses its `Open` and `Taking` entries;
//!   `Taken` entries stay.
//! - [`HostAction::TakeOffer`] asks the offering instance for an `Open`
//!   entry (`OfferState { n, Take }`), one entry `Taking` at a time in the
//!   room ([`HostActionError::OfferBusy`]). [`HostAction::SettleOffer`] says
//!   how it went: taken (`Taken`), or failed (`Failed` and `Open` again,
//!   or `Dropped` and removed at the
//!   [`coroh_proto::offer::OFFER_TAKES_MAX`]th failure).
//!   [`HostAction::DropOffer`] removes an entry in any phase (`Dropped`
//!   to its owner unless it was taken).
//! - Every change of the list goes to the host's own client as
//!   `HostMsg::OfferList`, never to a guest. A joiner gets `Offers { open:
//!   true }` right after `Ports` while the host takes offers.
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
//!   identity can only ask again. In a `CoClaude` room a polite leave
//!   (`Bye`) by the last joined instance of an identity forgets the id
//!   (another instance still joined keeps it): joining again asks the
//!   host, whose press is
//!   what lets a guest daemon open a shared port (a dropped connection
//!   keeps the admission, and such a rejoin may close ports but not open
//!   one).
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
//! ## Sanitizing (terminal safety)
//! - Chat text (guest and host) may span lines: line breaks (`\r\n`, `\r`,
//!   `\n`) become `\n`; within each line every other C0/C1 control (incl.
//!   `\t`, ESC, NEL) becomes a space; invisible characters (every format
//!   character, Cf: bidi, zero-width, BOM, soft hyphen, the Tag block, …;
//!   Hangul fillers; supplementary variation selectors) and U+2028/2029
//!   are removed; runs of whitespace collapse to one ASCII space and each
//!   line is trimmed. Blank lines at the ends are dropped and inner runs of
//!   them become one. At most [`MAX_LINES`] lines. Room commands (`/…`) and
//!   names are one line. Text longer than [`MAX_LINE_CHARS`] (after
//!   sanitizing) is refused with a Notice. These rules live in
//!   [`coroh_proto::text`]: a guest's line is signed, so its client applies
//!   them before signing and the room refuses a line that isn't already
//!   clean (it can't change signed text). The host's lines are cleaned and
//!   signed here.
//! - Names (guest Hello names and the configured host name) get the same
//!   treatment, then `[ ] ( ) : " < > &` are removed, and they are capped at
//!   [`MAX_NAME_CHARS`]; empty → the peer's short hex id. A guest name equal
//!   (case-insensitive) to the host's name or [`SYSTEM_NAME`] gets
//!   [`RESERVED_NAME_SUFFIX`] appended. A name another identity goes by
//!   ([`Room::taken`]) gets `-` and the start of the guest's identity id
//!   before anyone is shown it, so a name is one person in the join request,
//!   the member list and the rows alike; two devices of one identity share
//!   theirs.
//!
//! ## Resource bounds (hostile guests)
//! - The log keeps the last [`LOG_CAP`] entries; older ones are evicted.
//!   `ChatHistory` carries only the last [`HISTORY_TAIL`]. Together with the
//!   line and name caps this keeps the worst-case `ChatHistory` frame well
//!   under `MAX_FRAME` (see the `worst_case_history_frame` test).
//! - Per-guest token bucket ([`RATE_BURST`] lines, refilled at
//!   [`RATE_PER_SEC`]/s, clocked by `now_ms`): every `Chat` frame and every
//!   accepted Hello costs one token. A Chat over the limit is dropped and the
//!   guest gets a Notice, at most one per [`RATE_NOTICE_INTERVAL_MS`]. A Hello
//!   over the limit is Denied ("joining too fast"). Buckets survive leave /
//!   rejoin (so reconnecting doesn't reset them). The host is exempt.
//! - Connection-level bounds (frame size, queue lengths, timeouts) live in
//!   the integration layer (`coroh-cli/src/host.rs`).
//!
//! ## Edge-case decisions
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
//! - `/lock` when locked / `/unlock` when unlocked → Notice, no System line.
//! - Typing states are relayed whatever their value; the room doesn't
//!   interpret them.
//! - Peer matching for `/kick`: exact name (case-insensitive) among
//!   joined members (host included, to give a clear "can't kick the host");
//!   if no name matches, hex prefix of the full peer id. >1 match → Notice
//!   listing candidates; 0 → Notice.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use coroh_proto::{
    forward::PORTS_MAX,
    offer::{
        OFFER_RATE_BURST, OFFER_RATE_EVERY_MS, OFFER_TAKES_MAX, OFFERS_PER_GUEST, OFFERS_PER_ROOM, OFFERS_TAKEN_MAX,
        OfferEntry, OfferPhase, OfferRefusal, OfferState, check_offer,
    },
    Activity, ChatEntry, ChatKind, CodeGrant, Doing, EndpointId, GuestMsg, HostMsg, HostProof, IdentityId, IdentityProof,
    JoinRequest, Kind, Member, MsgSig, Oid, PROTO_VERSION, ROW_BATCH_BYTES, ROW_BATCH_MAX, ROW_HISTORY_CHUNK_BYTES, Role, RoomKind,
    Row, RowDraft, RowError, RowKind, Seq, SessionStatus, Signed, TimestampMs, Typing, Verb, Watch, check_commits,
    check_drafts, check_path, check_watches, crypto::SigningKey, glob_matches,
    text::clean_chat,
};

pub(crate) use coroh_proto::text::{clean_line as sanitize_text, clean_multiline as sanitize_multiline};

pub mod code;
pub mod delivery;
pub mod deny;

pub use code::{JoinCode, PairCode};
pub use deny::{DenyCode, DenyReason};

/// Max characters kept from a guest's Hello name (before any
/// [`RESERVED_NAME_SUFFIX`]).
pub const MAX_NAME_CHARS: usize = 32;
/// Max characters in one chat line (after sanitizing).
pub const MAX_LINE_CHARS: usize = 2000;
/// Least gap between two relayed non-idle drafting states of one person.
pub const TYPING_MIN_GAP_MS: u64 = 500;
/// Most lines in one chat message.
pub const MAX_LINES: usize = 40;
/// `from_name` used for System chat lines.
pub const SYSTEM_NAME: &str = "coroh";
/// Appended to a guest name that would impersonate the host or the system.
pub const RESERVED_NAME_SUFFIX: &str = "-guest";
/// Chat log entries kept in memory; the oldest are evicted beyond this.
pub const LOG_CAP: usize = 1000;
/// Entries sent to a joiner in `ChatHistory`.
pub const HISTORY_TAIL: usize = 200;
/// Transcript rows kept in memory; the oldest are evicted beyond this.
pub const ROW_LOG_CAP: usize = 2000;
/// Summed row text bytes kept in memory; the oldest rows are evicted beyond
/// this.
pub const ROW_LOG_BYTES: usize = 8 * 1024 * 1024;
/// Most rows sent to a joiner.
pub const ROW_BACKLOG: usize = 500;
/// Most summed row text bytes sent to a joiner (the newest rows win).
pub const ROW_BACKLOG_BYTES: usize = 2 * 1024 * 1024;

/// Notes one author may post at once.
pub const NOTE_BURST: u64 = 5;
/// After [`NOTE_BURST`], one more note every this long.
pub const NOTE_REFILL_MS: u64 = 20_000;
/// `End` rows with text one guest may post at once (guests only: the host's
/// own are never limited; short turns come close together, so more than
/// notes)...
pub const END_TEXT_BURST: u64 = 10;
/// ...and one more every this long.
pub const END_TEXT_REFILL_MS: u64 = 10_000;

/// Rows one guest may send at once...
pub const GUEST_ROW_BURST: u64 = 256;
/// ...and per second after that.
pub const GUEST_ROW_PER_SEC: u64 = 16;
/// Row text bytes one guest may send at once...
pub const GUEST_ROW_BYTES_BURST: u64 = 512 * 1024;
/// ...and per second after that.
pub const GUEST_ROW_BYTES_PER_SEC: u64 = 16 * 1024;
/// `Activity` frames one guest may send at once...
pub const ACTIVITY_BURST: u64 = 20;
/// ...and per second after that.
pub const ACTIVITY_PER_SEC: u64 = 4;
/// Changes to its watch list one guest may make at once...
pub const WATCH_SET_BURST: u64 = 12;
/// ...and one more every this long.
pub const WATCH_SET_REFILL_MS: u64 = 5_000;
/// `Commits` and `Overlap` frames one guest may send at once...
pub const TELL_BURST: u64 = 6;
/// ...and one more every this long.
pub const TELL_REFILL_MS: u64 = 10_000;
/// How long after a member went on from an edit an overlap with it is said.
pub const EDITED_MS: u64 = 30_000;
/// Edits each member went on from that are remembered; the oldest go first.
const EDITED_HELD: usize = 8;
/// The same overlap is not said again sooner.
pub const OVERLAP_QUIET_MS: u64 = 600_000;
/// Overlaps remembered for [`OVERLAP_QUIET_MS`]; the oldest go first.
pub const OVERLAPS_HELD: usize = 64;
/// What a guest is told when its rows don't fit its rate.
pub const ROWS_TOO_FAST: &str =
    "your session is arriving faster than the room takes it: some of it was not shared";
/// Minimum gap between two [`ROWS_TOO_FAST`] notices to one guest.
pub const ROWS_NOTICE_INTERVAL_MS: u64 = 10_000;
const NOT_COCLAUDE: &str = "this room doesn't share a Claude session";

/// `/help` for guests (one notice per line).
const GUEST_HELP: &str = "\
/who  who's in the room
/help  this list";

/// `/help` for the host (one notice per line).
const HOST_HELP: &str = "\
/admit <code> · /reject <name>  let in / turn away someone asking to join
/peer add <label> [name]  save a guest as a known peer (shown as <label> from now on)
/rotate  new join code, for rooms that use one (old one stops working; also on /kick)
/lock · /unlock  refuse / allow new joins (and join requests)
/kick <name> [reason]  remove them; they can't come back this session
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
    /// What this room shares, told to every guest in `Welcome`.
    pub kind: RoomKind,
}

/// The host's own record of a known peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPeer {
    pub label: String,
    /// Overrides what the peer says it is.
    pub kind: Option<Kind>,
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
    /// A fresh join code, in answer to [`Effect::RotateCode`] (or to replace
    /// the code at any time).
    SetJoinCode(JoinCode),
    /// `CoClaude` rooms: a batch of transcript rows from the host's session
    /// ([`Room::host_rows`]; the outcome is dropped).
    HostRows(Vec<NewRow>),
    /// `CoClaude` rooms: what the host's Claude is doing now.
    HostSession(Activity),
    /// `CoClaude` rooms: the host's Claude's whole watch list.
    HostWatches(Vec<Watch>),
    /// `CoClaude` rooms: the host's new commits touch paths `to` watches.
    HostCommits { to: EndpointId, count: u32, paths: Vec<String>, more: bool },
    /// `CoClaude` rooms: the host has changes in the file `with` is editing.
    HostOverlap { with: EndpointId, path: String },
    /// The host repository's HEAD or its branch moved, as the integration
    /// saw it. Counted in any room; announced only while `commits` is
    /// shared.
    HeadMoved,
}

/// A row and its time, before the room gives it its seq and author.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRow {
    pub ts_ms: TimestampMs,
    pub draft: RowDraft,
}

/// Which block of which transcript entry a row is: its `(id, idx)`.
pub type RowKey = ([u8; 16], u16);

/// What [`Room::host_rows`] did with a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowsOutcome {
    /// Rows that got a seq and were broadcast.
    pub accepted: usize,
    /// Rows whose `(id, idx)` was already held.
    pub duplicates: usize,
    /// Rows skipped, by their index in the batch.
    pub refused: Vec<(usize, RowError)>,
    /// [`Room::row_seq`] after the batch.
    pub row_seq: Seq,
    /// [`Room::last_row`] after the batch.
    pub last_row: Option<RowKey>,
}

/// Why [`Room::host_rows`] refused a whole batch (nothing changed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RowsError {
    #[error("this room doesn't share a Claude session")]
    NotCoClaude,
    #[error("too many rows in one batch")]
    TooMany,
    #[error("too much row text in one batch")]
    TooBig,
}

/// What the host can do to the room without typing a command. Each runs
/// the same code as its slash command and has the same effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostAction {
    /// `/admit CODE`: let in the waiting guest whose screen shows `code`.
    Admit { code: String },
    /// `/reject`: turn this waiting guest away.
    Reject(EndpointId),
    /// `/kick`: remove this guest (every instance of its identity).
    Kick(EndpointId),
    /// `/lock` (`true`) or `/unlock` (`false`).
    Lock(bool),
    /// Set what the host shares of its code (see "Code sharing").
    CodeGrant(CodeGrant),
    /// Share this TCP port on the host's loopback with every admitted
    /// guest (see "Ports").
    SharePort(u16),
    /// Stop sharing this port (`Some`) or every port (`None`).
    StopPort(Option<u16>),
    /// Take offers from guests (`true`) or stop (see "Offers").
    AcceptOffers(bool),
    /// Ask the guest that made offer `id` to send it.
    TakeOffer(u32),
    /// How the take of offer `id` ended.
    SettleOffer { id: u32, taken: bool },
    /// Remove offer `id`, in any phase.
    DropOffer(u32),
}

/// Why a [`HostAction`] found nothing to act on. The effects still carry
/// the Notice its slash command would give.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HostActionError {
    #[error("no one waiting matches")]
    NoSuchRequest,
    #[error("no guest matches")]
    NoSuchPeer,
    /// Code or port sharing can't be widened in this room: it must be a
    /// `CoClaude` approval room with no join code and an empty allow list.
    #[error("sharing code or ports needs a room where the host admits every guest")]
    OpenRoom,
    /// Port 0 can't be shared.
    #[error("port 0 can't be shared")]
    BadPort,
    /// [`PORTS_MAX`] ports are shared already.
    #[error("at most {PORTS_MAX} ports can be shared at once")]
    TooManyPorts,
    /// No offer has that id.
    #[error("there is no offer with that number")]
    NoSuchOffer,
    /// The offer is not `Open` (taking, or taken).
    #[error("that offer is not open")]
    OfferNotOpen,
    /// Another offer is being taken.
    #[error("another offer is being taken")]
    OfferBusy,
}

/// Who a frame goes to. The host's own client is a recipient too, so the
/// host sees the same chat log as everyone (the integration layer routes
/// `Host`-addressed frames to the host's own client instead of the network).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Peer(EndpointId),
    /// The host's own client.
    Host,
}

/// Outputs for the integration layer to execute, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Send to every joined guest **and** the host's own client.
    Broadcast(HostMsg),
    /// Send to one recipient.
    SendTo(Target, HostMsg),
    /// Close this peer's connection (after flushing prior frames to it).
    Disconnect(EndpointId),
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

/// A token bucket, in thousandths of a token so integer refill is exact.
struct Bucket {
    burst: u64,
    per_sec: u64,
    milli: u64,
    last_ms: TimestampMs,
    last_notice_ms: Option<TimestampMs>,
}

impl Bucket {
    /// `burst` tokens at once, then `per_sec` a second.
    fn full(burst: u64, per_sec: u64, now_ms: TimestampMs) -> Self {
        Bucket { burst, per_sec, milli: burst * 1000, last_ms: now_ms, last_notice_ms: None }
    }

    /// What it would hold at `now_ms` (per_sec tokens/s == per_sec
    /// milli-tokens/ms).
    fn milli_at(&self, now_ms: TimestampMs) -> u64 {
        let elapsed = now_ms.saturating_sub(self.last_ms);
        self.milli.saturating_add(elapsed.saturating_mul(self.per_sec)).min(self.burst * 1000)
    }

    fn has(&self, n: u64, now_ms: TimestampMs) -> bool {
        self.milli_at(now_ms) >= n.saturating_mul(1000)
    }

    /// Take `n` tokens if they are all there.
    fn take(&mut self, n: u64, now_ms: TimestampMs) -> bool {
        let ok = self.has(n, now_ms);
        self.milli = self.milli_at(now_ms) - if ok { n * 1000 } else { 0 };
        self.last_ms = self.last_ms.max(now_ms);
        ok
    }

    fn is_full_at(&self, now_ms: TimestampMs) -> bool {
        self.has(self.burst, now_ms)
    }

    /// Whether to send a notice now: at most one every `gap_ms`.
    fn notify(&mut self, gap_ms: u64, now_ms: TimestampMs) -> bool {
        let ok = self.last_notice_ms.is_none_or(|t| now_ms.saturating_sub(t) >= gap_ms);
        if ok {
            self.last_notice_ms = Some(now_ms);
        }
        ok
    }
}

/// What one guest identity may still send.
struct GuestRate {
    /// Chat lines and Hellos.
    lines: Bucket,
    rows: Bucket,
    row_bytes: Bucket,
    activity: Bucket,
}

impl GuestRate {
    fn full(now_ms: TimestampMs) -> Self {
        GuestRate {
            lines: Bucket::full(RATE_BURST, RATE_PER_SEC, now_ms),
            rows: Bucket::full(GUEST_ROW_BURST, GUEST_ROW_PER_SEC, now_ms),
            row_bytes: Bucket::full(GUEST_ROW_BYTES_BURST, GUEST_ROW_BYTES_PER_SEC, now_ms),
            activity: Bucket::full(ACTIVITY_BURST, ACTIVITY_PER_SEC, now_ms),
        }
    }

    fn is_full_at(&self, now_ms: TimestampMs) -> bool {
        [&self.lines, &self.rows, &self.row_bytes, &self.activity].iter().all(|b| b.is_full_at(now_ms))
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
    /// Rate limits per guest identity (instances share one).
    rates: HashMap<IdentityId, GuestRate>,
    code: CodeState,
    /// Timestamps of recent wrong-code attempts (room-wide).
    code_fails: VecDeque<TimestampMs>,
    next_seq: Seq,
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
    /// `CoClaude` rooms: the retained transcript rows, ascending by seq,
    /// each with its author's identity.
    row_log: VecDeque<(IdentityId, Row)>,
    /// Summed text bytes of `row_log`.
    row_log_bytes: usize,
    /// The author and key of every row in `row_log`.
    row_keys: HashSet<(IdentityId, RowKey)>,
    /// The last assigned row seq (0 = none yet). Never reset.
    row_seq: Seq,
    /// Each author's last accepted `Prompt` or `Reply` row. Never reset.
    last_row: HashMap<IdentityId, RowKey>,
    /// Note rate per author: see [`spend`].
    note_rate: HashMap<IdentityId, (u64, TimestampMs)>,
    /// The same for `End` rows with text.
    end_rate: HashMap<IdentityId, (u64, TimestampMs)>,
    /// What each member's Claude is doing (no entry: the default).
    sessions: HashMap<EndpointId, Activity>,
    /// What each member watches (no entry: nothing).
    watches: HashMap<EndpointId, Vec<Watch>>,
    /// Watch list changes per guest: see [`spend`].
    watch_rate: HashMap<IdentityId, (u64, TimestampMs)>,
    /// `Commits` and `Overlap` frames per guest: see [`spend`].
    tell_rate: HashMap<IdentityId, (u64, TimestampMs)>,
    /// The host's own overlaps per editor: see [`spend`].
    host_overlap_rate: HashMap<IdentityId, (u64, TimestampMs)>,
    /// The paths each member edited before what it does now, and until when.
    edited: HashMap<EndpointId, VecDeque<(String, TimestampMs)>>,
    /// The overlaps said last (editor, other, path), and when.
    overlaps: VecDeque<((EndpointId, EndpointId, String), TimestampMs)>,
    /// What the host shares of its code.
    grant: CodeGrant,
    /// How often the host's HEAD or branch moved.
    head_rev: u32,
    /// The TCP ports the host shares (see "Ports"); at most [`PORTS_MAX`],
    /// never 0.
    ports: BTreeSet<u16>,
    /// The host takes offers (see "Offers").
    accept_offers: bool,
    /// The room's offers, ascending by id.
    offers: Vec<OfferEntry>,
    /// The next offer id (from 1, never reused).
    next_offer: u32,
    /// Each joined instance's last offer number.
    offer_last_n: HashMap<EndpointId, u32>,
    /// Offer rate per identity: see [`spend`].
    offer_rate: HashMap<IdentityId, (u64, TimestampMs)>,
}

impl Room {
    /// `cfg.host_name` is sanitized like a guest name (see crate docs).
    pub fn new(mut cfg: RoomConfig) -> Self {
        cfg.host_name = sanitize_name(&cfg.host_name, &cfg.host);
        let code = match cfg.code.take() {
            Some(c) => CodeState::Active(c),
            None => CodeState::Open,
        };
        Room {
            code,
            code_fails: VecDeque::new(),
            cfg,
            locked: false,
            pending: HashSet::new(),
            guests: Vec::new(),
            kicked: HashSet::new(),
            log: Vec::new(),
            rates: HashMap::new(),
            next_seq: 1,
            typing: HashMap::new(),
            requests: Vec::new(),
            admitted: HashSet::new(),
            request_times: VecDeque::new(),
            host_seq: 0,
            row_log: VecDeque::new(),
            row_log_bytes: 0,
            row_keys: HashSet::new(),
            row_seq: 0,
            last_row: HashMap::new(),
            note_rate: HashMap::new(),
            end_rate: HashMap::new(),
            sessions: HashMap::new(),
            watches: HashMap::new(),
            watch_rate: HashMap::new(),
            tell_rate: HashMap::new(),
            host_overlap_rate: HashMap::new(),
            edited: HashMap::new(),
            overlaps: VecDeque::new(),
            grant: CodeGrant::NONE,
            head_rev: 0,
            ports: BTreeSet::new(),
            accept_offers: false,
            offers: Vec::new(),
            next_offer: 1,
            offer_last_n: HashMap::new(),
            offer_rate: HashMap::new(),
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
            RoomInput::HostLine { text } => self.on_line(Sender::Host, &text, None, now_ms, &mut fx),
            RoomInput::HostTyping(t) => self.on_typing(Sender::Host, t, now_ms, &mut fx),
            RoomInput::SetJoinCode(c) => self.set_code(c, now_ms, &mut fx),
            RoomInput::HostRows(rows) => fx.extend(self.host_rows(rows, now_ms).1),
            RoomInput::HostSession(activity) => self.on_host_session(activity, now_ms, &mut fx),
            RoomInput::HostWatches(list) => self.set_watches(self.cfg.host, list, None, &mut fx),
            RoomInput::HostCommits { to, count, paths, more } => {
                self.on_commits(self.cfg.host, to, (count, paths, more), now_ms, &mut fx)
            }
            RoomInput::HostOverlap { with, path } => self.on_overlap(self.cfg.host, with, path, now_ms, &mut fx),
            RoomInput::HeadMoved => {
                self.head_rev = self.head_rev.wrapping_add(1);
                if self.grant.commits {
                    fx.push(Effect::Broadcast(self.code_msg()));
                }
            }
        }
        fx
    }

    /// Do `action` as the host. Same code, and so the same effects, as its
    /// slash command; the result says whether it found its target.
    pub fn host_action(
        &mut self,
        action: HostAction,
        now_ms: TimestampMs,
    ) -> (Result<(), HostActionError>, Vec<Effect>) {
        let mut fx = Vec::new();
        self.expire_requests(now_ms, &mut fx);
        let result = match action {
            HostAction::Admit { code } => self.on_admit(&sanitize_text(&code), now_ms, &mut fx),
            HostAction::Reject(peer) => self.reject_peer(peer, &mut fx),
            HostAction::Kick(peer) => self.kick_peer(peer, "", now_ms, &mut fx),
            HostAction::Lock(want) => {
                self.set_lock(want, now_ms, &mut fx);
                Ok(())
            }
            HostAction::CodeGrant(grant) => self.set_grant(grant, &mut fx),
            HostAction::SharePort(port) => self.share_port(port, &mut fx),
            HostAction::StopPort(port) => {
                self.stop_port(port, &mut fx);
                Ok(())
            }
            HostAction::AcceptOffers(on) => self.set_accept_offers(on, &mut fx),
            HostAction::TakeOffer(id) => self.take_offer(id, &mut fx),
            HostAction::SettleOffer { id, taken } => self.settle_offer(id, taken, &mut fx),
            HostAction::DropOffer(id) => self.drop_offer(id, &mut fx),
        };
        (result, fx)
    }

    /// Add a batch of the host's transcript rows (see "Transcript rows" in
    /// the crate docs). An `Err` changed nothing and has no effects.
    pub fn host_rows(
        &mut self,
        rows: Vec<NewRow>,
        now_ms: TimestampMs,
    ) -> (Result<RowsOutcome, RowsError>, Vec<Effect>) {
        if self.cfg.kind != RoomKind::CoClaude {
            return (Err(RowsError::NotCoClaude), Vec::new());
        }
        if rows.len() > ROW_BATCH_MAX {
            return (Err(RowsError::TooMany), Vec::new());
        }
        if rows.iter().map(|r| r.draft.text.len()).sum::<usize>() > ROW_BATCH_BYTES {
            return (Err(RowsError::TooBig), Vec::new());
        }
        let (mut accepted, mut duplicates, mut refused) = (Vec::new(), 0, Vec::new());
        let author = (self.cfg.host_key.identity(), self.cfg.host, self.cfg.host_name.clone());
        for (i, new) in rows.into_iter().enumerate() {
            match self.add_row(&author, new, false, now_ms) {
                Ok(Some(row)) => accepted.push(row),
                Ok(None) => duplicates += 1,
                Err(why) => refused.push((i, why)),
            }
        }
        let outcome = RowsOutcome {
            accepted: accepted.len(),
            duplicates,
            refused,
            row_seq: self.row_seq,
            last_row: self.last_row(),
        };
        let fx = if accepted.is_empty() { Vec::new() } else { vec![Effect::Broadcast(HostMsg::Rows(accepted))] };
        (Ok(outcome), fx)
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    fn room_state(&self) -> HostMsg {
        HostMsg::RoomState { locked: self.locked }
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

    /// The retained chat log (last [`LOG_CAP`] entries, ascending by seq).
    pub fn chat_log(&self) -> &[ChatEntry] {
        &self.log
    }

    /// The retained transcript rows (ascending by seq).
    pub fn row_log(&self) -> impl DoubleEndedIterator<Item = &Row> + ExactSizeIterator {
        self.row_log.iter().map(|(_, r)| r)
    }

    /// The host's last accepted `Prompt` or `Reply` row, for the life of the
    /// room (eviction doesn't change it).
    pub fn last_row(&self) -> Option<RowKey> {
        self.last_row.get(&self.cfg.host_key.identity()).copied()
    }

    /// The last assigned row seq (0 before the first row).
    pub fn row_seq(&self) -> Seq {
        self.row_seq
    }

    /// What a member's Claude is doing, as the room last said it (the
    /// default for anyone else).
    pub fn session(&self, peer: EndpointId) -> Activity {
        self.sessions.get(&peer).cloned().unwrap_or_default()
    }

    /// [`Room::session`] of every joined member, host first.
    pub fn sessions(&self) -> Vec<(EndpointId, Activity)> {
        self.members().iter().map(|m| (m.peer, self.session(m.peer))).collect()
    }

    /// What each member watches, host first; members who watch nothing left out.
    pub fn watches(&self) -> Vec<(EndpointId, Vec<Watch>)> {
        self.members().iter().filter_map(|m| Some((m.peer, self.watches.get(&m.peer)?.clone()))).collect()
    }

    /// What the host shares of its code now.
    pub fn code_grant(&self) -> CodeGrant {
        self.grant
    }

    /// Whether the host takes guests' offers now.
    pub fn accepts_offers(&self) -> bool {
        self.accept_offers
    }

    /// The TCP ports the host shares now, ascending.
    pub fn ports(&self) -> &BTreeSet<u16> {
        &self.ports
    }

    /// Whether the host takes offers now (see "Offers").
    pub fn accept_offers(&self) -> bool {
        self.accept_offers
    }

    /// The room's offers, ascending by id.
    pub fn offers(&self) -> &[OfferEntry] {
        &self.offers
    }

    /// The entry being taken from this guest instance, if any.
    pub fn taking_for(&self, peer: EndpointId) -> Option<&OfferEntry> {
        self.offers.iter().find(|e| e.peer == peer && e.phase == OfferPhase::Taking)
    }

    /// Identities let in and not kicked, online or not (the admitted and
    /// the allow-list): who gets what the host shares, now or when they
    /// next connect. Instances of one identity count once.
    pub fn admitted_identities(&self) -> usize {
        self.admitted.union(&self.cfg.allow).filter(|i| !self.kicked.contains(*i)).count()
    }

    /// The identity behind a joined guest's connection; `None` for anyone
    /// else (waiting, pre-Hello, gone, the host).
    pub fn guest_identity(&self, peer: EndpointId) -> Option<IdentityId> {
        self.guest(peer).map(|g| g.identity)
    }

    /// The current join code (`None` if the room has none or it's rotating).
    pub fn join_code(&self) -> Option<&JoinCode> {
        match &self.code {
            CodeState::Active(c) => Some(c),
            _ => None,
        }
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
            GuestMsg::Chat { client_ref, text, sig } => {
                if let Some(signed) = self.check_signed(peer, client_ref, &text, sig, fx)
                    && self.allow_line(peer, now_ms, fx)
                {
                    self.on_line(Sender::Guest(peer), &text, Some(signed), now_ms, fx);
                }
            }
            GuestMsg::Bye => {
                // In a co-clauding room a polite leave ends the admission
                // (see "Approval"): joining again asks the host. Only once
                // no other instance of the identity is still joined.
                if self.cfg.kind == RoomKind::CoClaude
                    && let Some(identity) = self.guest(peer).map(|g| g.identity)
                    && !self.guests.iter().any(|g| g.peer != peer && g.identity == identity)
                {
                    self.admitted.remove(&identity);
                }
                self.leave(peer, "left", now_ms, fx);
                fx.push(Effect::Disconnect(peer));
            }
            GuestMsg::Typing(t) => self.on_typing(Sender::Guest(peer), t, now_ms, fx),
            GuestMsg::Offer { n, tip, base, commits, objects } => {
                self.on_offer(peer, n, (tip, base), (commits, objects), now_ms, fx)
            },
            GuestMsg::OfferWithdraw { n } => self.on_offer_withdraw(peer, n, fx),
            GuestMsg::Rows(_) | GuestMsg::Activity(_) if self.cfg.kind != RoomKind::CoClaude => {
                Self::notice(fx, Target::Peer(peer), NOT_COCLAUDE);
            }
            GuestMsg::Rows(drafts) => self.on_guest_rows(peer, drafts, now_ms, fx),
            GuestMsg::Activity(activity) => {
                if let Some(identity) = self.guest(peer).map(|g| g.identity)
                    && self.rate(identity, now_ms).activity.take(1, now_ms)
                {
                    self.set_activity(peer, activity, now_ms, fx);
                }
            }
            GuestMsg::Watch(list) => {
                if let Some(identity) = self.guest(peer).map(|g| g.identity) {
                    self.set_watches(peer, list, Some((identity, now_ms)), fx);
                }
            }
            GuestMsg::Commits { to, count, paths, more } => self.on_commits(peer, to, (count, paths, more), now_ms, fx),
            GuestMsg::Overlap { with, path } => self.on_overlap(peer, with, path, now_ms, fx),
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

    fn rate(&mut self, identity: IdentityId, now_ms: TimestampMs) -> &mut GuestRate {
        if !self.rates.contains_key(&identity) && self.rates.len() >= BUCKET_PRUNE_AT {
            let guests = &self.guests;
            self.rates.retain(|i, r| guests.iter().any(|g| g.identity == *i) || !r.is_full_at(now_ms));
        }
        self.rates.entry(identity).or_insert_with(|| GuestRate::full(now_ms))
    }

    /// Charge one line to a guest's identity (its instances share the
    /// bucket). Over the limit → false, plus a Notice at most once per
    /// [`RATE_NOTICE_INTERVAL_MS`].
    fn allow_line(&mut self, peer: EndpointId, now_ms: TimestampMs, fx: &mut Vec<Effect>) -> bool {
        let Some(identity) = self.guest(peer).map(|g| g.identity) else {
            return false;
        };
        let lines = &mut self.rate(identity, now_ms).lines;
        if lines.take(1, now_ms) {
            return true;
        }
        if lines.notify(RATE_NOTICE_INTERVAL_MS, now_ms) {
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
    ) -> Option<Refusal> {
        if proto != PROTO_VERSION {
            return Some(Refusal::Deny(DenyReason::ProtoMismatch { host: PROTO_VERSION, you: proto }));
        }
        let Some(identity) = identity else {
            return Some(Refusal::Deny(DenyReason::IdentityProof));
        };
        if self.kicked.contains(&identity) {
            return Some(Refusal::Deny(DenyReason::Kicked));
        }
        if *peer == self.cfg.host || identity == self.cfg.host_key.identity() {
            return Some(Refusal::Deny(DenyReason::SameIdentity));
        }
        if self.locked {
            return Some(Refusal::Deny(DenyReason::Locked));
        }
        if !self.cfg.allow.contains(&identity)
            && let Some(refusal) = self.check_code(code, now_ms, fx)
        {
            return Some(refusal);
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
            (!self.rate(identity, now_ms).lines.take(1, now_ms)).then_some(Refusal::Deny(DenyReason::JoiningTooFast))
        });
        match reason {
            Some(Refusal::NeedCode) => {
                fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::NeedCode));
                fx.push(Effect::Disconnect(peer));
                return;
            }
            Some(Refusal::Deny(why)) => return Self::deny(fx, peer, why),
            None => {}
        }
        let (identity, claimed) = proven.expect("deny_reason checked it");
        let known = self.cfg.known.get(&identity);
        let kind = known.and_then(|k| k.kind).unwrap_or(claimed);
        if self.cfg.kind == RoomKind::CoClaude && kind == Kind::Bot {
            return Self::deny(fx, peer, DenyReason::NoBots);
        }
        let name = match known {
            Some(k) => self.distinct(k.label.clone(), identity),
            None => {
                let mut name = sanitize_name(raw_name, &peer);
                let lc = name.to_lowercase();
                if lc == self.cfg.host_name.to_lowercase() || lc == SYSTEM_NAME {
                    name.push_str(RESERVED_NAME_SUFFIX);
                }
                self.distinct(name, identity)
            }
        };
        if self.cfg.approve && !self.admitted.contains(&identity) && !self.cfg.allow.contains(&identity) {
            self.request(peer, identity, kind, name, now_ms, fx);
            return;
        }
        self.admit(peer, identity, kind, name, now_ms, fx);
    }

    /// `name`, or if another identity goes by it, with the start of
    /// `identity`'s id appended (as much of it as makes the name its own).
    fn distinct(&self, name: String, identity: IdentityId) -> String {
        if !self.taken(&name, identity) {
            return name;
        }
        let id = hex::encode(identity.0);
        let with = |n: usize| {
            // Cut to fit, so a guest's client doesn't cut the suffix off.
            let base: String = name.chars().take(MAX_NAME_CHARS - 1 - n).collect();
            format!("{}-{}", base.trim_end(), &id[..n])
        };
        [4, 8].into_iter().map(with).find(|s| !self.taken(s, identity)).unwrap_or_else(|| with(24))
    }

    /// Whether a member, a waiting request, a known peer's label or the
    /// author of a held row has this name (whatever its case) and another
    /// identity than `identity`.
    fn taken(&self, name: &str, identity: IdentityId) -> bool {
        let lc = name.to_lowercase();
        let is = |who: &IdentityId, n: &str| *who != identity && n.to_lowercase() == lc;
        self.guests.iter().any(|g| is(&g.identity, &g.name))
            || self.requests.iter().any(|r| is(&r.identity, &r.name))
            || self.cfg.known.iter().any(|(who, k)| is(who, &k.label))
            || self.row_log.iter().any(|(who, r)| is(who, &r.from_name))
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
            HostMsg::Welcome { proto: PROTO_VERSION, you: peer, host: self.cfg.host, host_proof, kind: self.cfg.kind },
        ));
        let tail = &self.log[self.log.len().saturating_sub(HISTORY_TAIL)..];
        fx.push(Effect::SendTo(to, HostMsg::ChatHistory(tail.to_vec())));
        // The joiner is a member now, so this Broadcast is its Presence too.
        fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
        fx.push(Effect::SendTo(to, self.room_state()));
        if self.cfg.kind == RoomKind::CoClaude {
            for (from, activity) in self.sessions() {
                if activity != Activity::default() {
                    fx.push(Effect::SendTo(to, HostMsg::Activity { from, activity }));
                }
            }
            for (from, watches) in self.watches() {
                fx.push(Effect::SendTo(to, HostMsg::Watches { from, watches }));
            }
            if !self.grant.is_empty() {
                fx.push(Effect::SendTo(to, self.code_msg()));
            }
            if !self.ports.is_empty() {
                fx.push(Effect::SendTo(to, self.ports_msg()));
            }
            if self.accept_offers {
                fx.push(Effect::SendTo(to, HostMsg::Offers { open: true }));
            }
            for chunk in self.row_backlog() {
                fx.push(Effect::SendTo(to, chunk));
            }
        }
        self.system(format!("{name} ({}) joined", peer.short()), now_ms, fx);
    }

    // ---- transcript rows ------------------------------------------------

    /// The joiner's `RowHistory` chunks (see the crate docs).
    fn row_backlog(&self) -> Vec<HostMsg> {
        let mut bytes = 0;
        let start = self
            .row_log()
            .rev()
            .take(ROW_BACKLOG)
            .take_while(|r| {
                bytes += r.text.len();
                bytes <= ROW_BACKLOG_BYTES
            })
            .count();
        let mut out = Vec::new();
        let (mut rows, mut chunk_bytes) = (Vec::new(), 0);
        for r in self.row_log().skip(self.row_log.len() - start) {
            if !rows.is_empty() && chunk_bytes + r.text.len() > ROW_HISTORY_CHUNK_BYTES {
                out.push(HostMsg::RowHistory { rows: std::mem::take(&mut rows), done: false });
                chunk_bytes = 0;
            }
            chunk_bytes += r.text.len();
            rows.push(r.clone());
        }
        out.push(HostMsg::RowHistory { rows, done: true });
        out
    }

    /// One row of a batch by `author`: `Ok(Some(row))` accepted, `Ok(None)`
    /// a duplicate, `Err` refused. `limited` (a guest's): an `End` text over
    /// its rate goes.
    fn add_row(
        &mut self,
        (identity, from, from_name): &(IdentityId, EndpointId, String),
        NewRow { ts_ms, draft }: NewRow,
        limited: bool,
        now_ms: TimestampMs,
    ) -> Result<Option<Row>, RowError> {
        let RowDraft { id, idx, kind, mut text, truncated, to } = draft;
        let key = (id, idx);
        if self.row_keys.contains(&(*identity, key)) {
            return Ok(None);
        }
        // Its text is drawn like a note's. Over the rate it goes, and the
        // turn still ends (text that would be refused anyway costs nothing).
        if limited
            && kind == RowKind::End
            && !text.is_empty()
            && kind.check(&text).is_ok()
            && !spend(&mut self.end_rate, *identity, (END_TEXT_BURST, END_TEXT_REFILL_MS), now_ms)
        {
            text = String::new();
        }
        let from_name = from_name.clone();
        // Addressed to nobody here (they left, or never were): a note like any other.
        let to = to.filter(|p| p != from && (*p == self.cfg.host || self.is_joined(p)));
        let row = Row { seq: self.row_seq + 1, ts_ms, from: *from, from_name, id, idx, kind, text, truncated, to };
        row.check()?;
        match kind {
            RowKind::Prompt | RowKind::Reply => {
                self.last_row.insert(*identity, key);
            }
            RowKind::Note if !spend(&mut self.note_rate, *identity, (NOTE_BURST, NOTE_REFILL_MS), now_ms) => {
                return Err(RowError::Rate);
            }
            RowKind::Note | RowKind::End => {}
        }
        self.row_seq = row.seq;
        self.row_keys.insert((*identity, key));
        self.row_log_bytes += row.text.len();
        self.row_log.push_back((*identity, row.clone()));
        while self.row_log.len() > ROW_LOG_CAP || self.row_log_bytes > ROW_LOG_BYTES {
            let Some((who, old)) = self.row_log.pop_front() else {
                break;
            };
            self.row_log_bytes -= old.text.len();
            self.row_keys.remove(&(who, (old.id, old.idx)));
        }
        Ok(Some(row))
    }

    /// A guest's `Rows` frame (see "Transcript rows"), then its `RowsAck`.
    fn on_guest_rows(&mut self, peer: EndpointId, drafts: Vec<RowDraft>, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let Some(g) = self.guest(peer) else { return };
        let author = (g.identity, g.peer, g.name.clone());
        let (taken, duplicates) = self.take_guest_rows(author, drafts, now_ms, fx);
        fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::RowsAck { taken, duplicates }));
    }

    /// How many of the rows were taken, and how many held already.
    fn take_guest_rows(
        &mut self,
        author: (IdentityId, EndpointId, String),
        drafts: Vec<RowDraft>,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) -> (u16, u16) {
        if check_drafts(&drafts).is_err() {
            return (0, 0);
        }
        let (n, bytes) = (drafts.len() as u64, drafts.iter().map(|d| d.text.len() as u64).sum());
        let rate = self.rate(author.0, now_ms);
        if !(rate.rows.has(n, now_ms) && rate.row_bytes.has(bytes, now_ms)) {
            if rate.rows.notify(ROWS_NOTICE_INTERVAL_MS, now_ms) {
                Self::notice(fx, Target::Peer(author.1), ROWS_TOO_FAST);
            }
            return (0, 0);
        }
        rate.rows.take(n, now_ms);
        rate.row_bytes.take(bytes, now_ms);
        let (mut accepted, mut duplicates) = (Vec::new(), 0);
        for draft in drafts {
            match self.add_row(&author, NewRow { ts_ms: now_ms, draft }, true, now_ms) {
                Ok(Some(row)) => accepted.push(row),
                Ok(None) => duplicates += 1,
                Err(_) => {}
            }
        }
        // At most `ROW_BATCH_MAX`, by `check_drafts`.
        let taken = accepted.len() as u16;
        if !accepted.is_empty() {
            fx.push(Effect::Broadcast(HostMsg::Rows(accepted)));
        }
        (taken, duplicates)
    }

    fn on_host_session(&mut self, activity: Activity, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        if self.cfg.kind != RoomKind::CoClaude {
            return Self::notice(fx, Target::Host, NOT_COCLAUDE);
        }
        self.set_activity(self.cfg.host, activity, now_ms, fx);
    }

    /// Set and broadcast what the Claude of `from` is doing, if that is in
    /// bounds and a change.
    fn set_activity(&mut self, from: EndpointId, mut activity: Activity, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        if activity.status == SessionStatus::Idle {
            activity.doing = None;
        }
        if activity.check().is_err() || activity == self.session(from) {
            return;
        }
        let was = self.sessions.insert(from, activity.clone());
        if let Some(d) = was.and_then(|a| a.doing).filter(is_edit) {
            let edited = self.edited.entry(from).or_default();
            if edited.len() == EDITED_HELD {
                edited.pop_front();
            }
            edited.push_back((d.path, now_ms));
        }
        fx.push(Effect::Broadcast(HostMsg::Activity { from, activity }));
    }

    /// Set and broadcast what `from` watches, if that is in bounds and a
    /// change. `limit`: a guest's identity and the time, for its rate.
    fn set_watches(
        &mut self,
        from: EndpointId,
        list: Vec<Watch>,
        limit: Option<(IdentityId, TimestampMs)>,
        fx: &mut Vec<Effect>,
    ) {
        let held = self.watches.get(&from).map_or(&[][..], Vec::as_slice);
        if self.cfg.kind != RoomKind::CoClaude || check_watches(&list).is_err() || list == held {
            return;
        }
        if let Some((identity, now_ms)) = limit
            && !spend(&mut self.watch_rate, identity, (WATCH_SET_BURST, WATCH_SET_REFILL_MS), now_ms)
        {
            return;
        }
        if list.is_empty() {
            self.watches.remove(&from);
        } else {
            self.watches.insert(from, list.clone());
        }
        fx.push(Effect::Broadcast(HostMsg::Watches { from, watches: list }));
    }

    /// Whether `from` may tell something about, or to, the member `other`.
    fn two_members(&self, from: EndpointId, other: EndpointId) -> bool {
        let here = |p: EndpointId| p == self.cfg.host || self.is_joined(&p);
        self.cfg.kind == RoomKind::CoClaude && from != other && here(from) && here(other)
    }

    /// Charge `from` one frame of [`TELL_BURST`]; the host's own cost nothing.
    fn may_tell(&mut self, from: EndpointId, now_ms: TimestampMs) -> bool {
        match self.guest(from).map(|g| g.identity) {
            Some(identity) => spend(&mut self.tell_rate, identity, (TELL_BURST, TELL_REFILL_MS), now_ms),
            None => from == self.cfg.host,
        }
    }

    /// Commits of `from`, for `to` alone (see "Commits and overlaps").
    fn on_commits(
        &mut self,
        from: EndpointId,
        to: EndpointId,
        (count, paths, more): (u32, Vec<String>, bool),
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        // The rate before the patterns: matching is the costly part.
        if !self.two_members(from, to) || !check_commits(count, &paths) || !self.may_tell(from, now_ms) {
            return;
        }
        let list = self.watches.get(&to).map_or(&[][..], Vec::as_slice);
        let asked = |p: &String| {
            list.iter().any(|w| matches!(w, Watch::Path { glob, commits: true, .. } if glob_matches(glob, p)))
        };
        if paths.iter().all(asked) {
            let target = if to == self.cfg.host { Target::Host } else { Target::Peer(to) };
            fx.push(Effect::SendTo(target, HostMsg::Commits { from, count, paths, more }));
        }
    }

    /// `other` has changes in `path`, which `editor` is editing (see
    /// "Commits and overlaps").
    fn on_overlap(
        &mut self,
        other: EndpointId,
        editor: EndpointId,
        path: String,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        let editing = self.sessions.get(&editor).and_then(|a| a.doing.as_ref());
        let is_it = editing.is_some_and(|d| is_edit(d) && d.path == path)
            || self.edited.get(&editor).is_some_and(|e| {
                e.iter().any(|(p, until)| *p == path && now_ms.saturating_sub(*until) < EDITED_MS)
            });
        if !self.two_members(other, editor) || !check_path(&path) || !is_it {
            return;
        }
        let said = (editor, other, path.clone());
        self.overlaps.retain(|(_, at)| now_ms.saturating_sub(*at) < OVERLAP_QUIET_MS);
        if self.overlaps.iter().any(|(o, _)| *o == said) || !self.may_tell(other, now_ms) {
            return;
        }
        if let (true, Some(identity)) = (other == self.cfg.host, self.guest(editor).map(|g| g.identity))
            && !spend(&mut self.host_overlap_rate, identity, (TELL_BURST, TELL_REFILL_MS), now_ms)
        {
            return;
        }
        if self.overlaps.len() == OVERLAPS_HELD {
            self.overlaps.pop_front();
        }
        self.overlaps.push_back((said, now_ms));
        fx.push(Effect::Broadcast(HostMsg::Overlap { editor, other, path }));
    }

    // ---- code sharing ---------------------------------------------------

    /// `HostMsg::Code` as guests see it now.
    fn code_msg(&self) -> HostMsg {
        HostMsg::Code { grant: self.grant, rev: self.head_rev }
    }

    /// Whether this room may share code at all: every new identity needs
    /// the host's `/admit` (see "Code sharing").
    pub fn admits_every_guest(&self) -> bool {
        self.cfg.kind == RoomKind::CoClaude
            && self.cfg.approve
            && matches!(self.code, CodeState::Open)
            && self.cfg.allow.is_empty()
    }

    /// [`HostAction::CodeGrant`].
    fn set_grant(&mut self, grant: CodeGrant, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        if grant.widens(self.grant) && !self.admits_every_guest() {
            return Err(HostActionError::OpenRoom);
        }
        if grant != self.grant {
            self.grant = grant;
            fx.push(Effect::Broadcast(self.code_msg()));
        }
        Ok(())
    }

    // ---- ports ----------------------------------------------------------

    /// `HostMsg::Ports` as guests see it now.
    fn ports_msg(&self) -> HostMsg {
        HostMsg::Ports { ports: self.ports.iter().copied().collect() }
    }

    /// [`HostAction::SharePort`]: widens, so only in a room where the host
    /// admits every guest. A port already shared is no change.
    fn share_port(&mut self, port: u16, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        if self.ports.contains(&port) {
            return Ok(());
        }
        if !self.admits_every_guest() {
            return Err(HostActionError::OpenRoom);
        }
        if port == 0 {
            return Err(HostActionError::BadPort);
        }
        if self.ports.len() >= PORTS_MAX {
            return Err(HostActionError::TooManyPorts);
        }
        self.ports.insert(port);
        fx.push(Effect::Broadcast(self.ports_msg()));
        Ok(())
    }

    /// [`HostAction::StopPort`]: narrows, so never refused. Stopping a port
    /// that isn't shared is no change.
    fn stop_port(&mut self, port: Option<u16>, fx: &mut Vec<Effect>) {
        let changed = match port {
            Some(p) => self.ports.remove(&p),
            None => !std::mem::take(&mut self.ports).is_empty(),
        };
        if changed {
            fx.push(Effect::Broadcast(self.ports_msg()));
        }
    }

    // ---- offers ---------------------------------------------------------

    /// The list to the host's own client (never to a guest).
    fn offer_list(&self, fx: &mut Vec<Effect>) {
        fx.push(Effect::SendTo(Target::Host, HostMsg::OfferList(self.offers.clone())));
    }

    fn offer_state(fx: &mut Vec<Effect>, peer: EndpointId, n: u32, state: OfferState) {
        fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::OfferState { n, state }));
    }

    /// [`HostAction::AcceptOffers`]: on widens, so only in a room where the
    /// host admits every guest; off is never refused.
    fn set_accept_offers(&mut self, on: bool, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        if on == self.accept_offers {
            return Ok(());
        }
        if on && !self.admits_every_guest() {
            return Err(HostActionError::OpenRoom);
        }
        self.accept_offers = on;
        fx.push(Effect::Broadcast(HostMsg::Offers { open: on }));
        if !on {
            self.drop_unsettled(|_| true, true, fx);
        }
        Ok(())
    }

    /// Remove the `Open` and `Taking` entries `which` picks (telling each
    /// owner `Dropped` when `tell`), and send the list if any went.
    fn drop_unsettled(&mut self, which: impl Fn(&OfferEntry) -> bool, tell: bool, fx: &mut Vec<Effect>) {
        let before = self.offers.len();
        let mut gone = Vec::new();
        self.offers.retain(|e| {
            let go = e.phase != OfferPhase::Taken && which(e);
            if go {
                gone.push((e.peer, e.n));
            }
            !go
        });
        if tell {
            for (peer, n) in gone {
                Self::offer_state(fx, peer, n, OfferState::Dropped);
            }
        }
        if self.offers.len() != before {
            self.offer_list(fx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_offer(
        &mut self,
        peer: EndpointId,
        n: u32,
        (tip, base): (Oid, Oid),
        (commits, objects): (u32, u32),
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        let Some(identity) = self.guest(peer).map(|g| g.identity) else {
            return;
        };
        // The rate first, so even the `Closed` answer costs a token: a
        // guest can't make the room answer frame for frame.
        if !spend(&mut self.offer_rate, identity, (OFFER_RATE_BURST, OFFER_RATE_EVERY_MS), now_ms) {
            return;
        }
        if !self.accept_offers {
            return Self::offer_state(fx, peer, n, OfferState::Refused(OfferRefusal::Closed));
        }
        if check_offer(commits).is_err() || self.offer_last_n.get(&peer).is_some_and(|last| n <= *last) {
            return Self::offer_state(fx, peer, n, OfferState::Refused(OfferRefusal::Bad));
        }
        let open = |e: &&OfferEntry| e.phase != OfferPhase::Taken;
        let mine = self.offers.iter().filter(open).filter(|e| e.identity == identity).count();
        let room = self.offers.iter().filter(open).count();
        let taken = self.offers.len() - room;
        if mine >= OFFERS_PER_GUEST || room >= OFFERS_PER_ROOM || taken >= OFFERS_TAKEN_MAX || self.next_offer == u32::MAX {
            return Self::offer_state(fx, peer, n, OfferState::Refused(OfferRefusal::TooMany));
        }
        self.offer_last_n.insert(peer, n);
        let id = self.next_offer;
        self.next_offer += 1;
        self.offers.push(OfferEntry { id, peer, identity, n, tip, base, commits, objects, phase: OfferPhase::Open, fails: 0 });
        Self::offer_state(fx, peer, n, OfferState::Listed);
        self.offer_list(fx);
    }

    fn on_offer_withdraw(&mut self, peer: EndpointId, n: u32, fx: &mut Vec<Effect>) {
        if self.offers.iter().any(|e| e.peer == peer && e.n == n && e.phase != OfferPhase::Taken) {
            self.drop_unsettled(|e| e.peer == peer && e.n == n, true, fx);
        }
    }

    /// [`HostAction::TakeOffer`].
    fn take_offer(&mut self, id: u32, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        let Some(i) = self.offers.iter().position(|e| e.id == id) else {
            return Err(HostActionError::NoSuchOffer);
        };
        if self.offers[i].phase != OfferPhase::Open {
            return Err(HostActionError::OfferNotOpen);
        }
        if self.offers.iter().any(|e| e.phase == OfferPhase::Taking) {
            return Err(HostActionError::OfferBusy);
        }
        let (peer, n) = (self.offers[i].peer, self.offers[i].n);
        if !self.is_joined(&peer) {
            return Err(HostActionError::NoSuchPeer);
        }
        self.offers[i].phase = OfferPhase::Taking;
        Self::offer_state(fx, peer, n, OfferState::Take);
        self.offer_list(fx);
        Ok(())
    }

    /// [`HostAction::SettleOffer`]: only for an entry being taken.
    fn settle_offer(&mut self, id: u32, taken: bool, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        let Some(i) = self.offers.iter().position(|e| e.id == id) else {
            return Err(HostActionError::NoSuchOffer);
        };
        if self.offers[i].phase != OfferPhase::Taking {
            return Err(HostActionError::OfferNotOpen);
        }
        let e = &mut self.offers[i];
        let (peer, n) = (e.peer, e.n);
        if taken {
            e.phase = OfferPhase::Taken;
            Self::offer_state(fx, peer, n, OfferState::Taken);
        } else {
            e.fails = e.fails.saturating_add(1);
            if e.fails >= OFFER_TAKES_MAX {
                self.offers.remove(i);
                Self::offer_state(fx, peer, n, OfferState::Dropped);
            } else {
                e.phase = OfferPhase::Open;
                Self::offer_state(fx, peer, n, OfferState::Failed);
            }
        }
        self.offer_list(fx);
        Ok(())
    }

    /// [`HostAction::DropOffer`].
    fn drop_offer(&mut self, id: u32, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        let Some(i) = self.offers.iter().position(|e| e.id == id) else {
            return Err(HostActionError::NoSuchOffer);
        };
        let e = self.offers.remove(i);
        if e.phase != OfferPhase::Taken {
            Self::offer_state(fx, e.peer, e.n, OfferState::Dropped);
        }
        self.offer_list(fx);
        Ok(())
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
            return Self::deny(fx, peer, DenyReason::RequestsRate);
        }
        self.request_times.push_back(now_ms);
        if self.requests.len() >= MAX_REQUESTS {
            let oldest = self.requests[0].peer;
            self.drop_request(oldest, Some(DenyReason::RequestsFull), fx);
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
    fn drop_request(&mut self, peer: EndpointId, reason: Option<DenyReason>, fx: &mut Vec<Effect>) {
        let Some(pos) = self.requests.iter().position(|r| r.peer == peer) else {
            return;
        };
        self.requests.remove(pos);
        if let Some(why) = reason {
            Self::deny(fx, peer, why);
        }
        self.send_requests(fx);
    }

    /// Refuse `peer` and hang up: the one place a refusal is sent.
    fn deny(fx: &mut Vec<Effect>, peer: EndpointId, why: DenyReason) {
        fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::Denied { reason: why.text() }));
        fx.push(Effect::Disconnect(peer));
    }

    fn expire_requests(&mut self, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let old: Vec<EndpointId> =
            self.requests.iter().filter(|r| now_ms.saturating_sub(r.at) >= REQUEST_TTL_MS).map(|r| r.peer).collect();
        for peer in old {
            self.drop_request(peer, Some(DenyReason::RequestTimeout), fx);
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

    /// `/admit CODE` and [`HostAction::Admit`].
    fn on_admit(&mut self, code: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        let to = Target::Host;
        let none = Err(HostActionError::NoSuchRequest);
        if !self.cfg.approve {
            Self::notice(fx, to, "this room uses a join code; guests don't need /admit");
            return none;
        }
        if code.is_empty() {
            if self.requests.is_empty() {
                Self::notice(fx, to, "no one is waiting to join");
                return none;
            }
            let names: Vec<String> =
                self.requests.iter().map(|r| format!("{} ({})", r.name, r.identity.short())).collect();
            Self::notice(fx, to, format!("waiting: {}. /admit the code their screen shows", names.join(", ")));
            return none;
        }
        let Some(pos) = self.requests.iter().position(|r| r.code.matches(code)) else {
            Self::notice(fx, to, format!("no one waiting has code {code}"));
            return none;
        };
        let r = self.requests.remove(pos);
        self.send_requests(fx);
        self.admitted.insert(r.identity);
        self.admit(r.peer, r.identity, r.kind, r.name, now_ms, fx);
        Ok(())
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
                let _ = self.reject_peer(*peer, fx);
            }
            _ => Self::notice(fx, to, format!("several people waiting match {who}; use their id")),
        }
    }

    /// Turn away the waiting guest on `peer` (`/reject`, [`HostAction::Reject`]).
    fn reject_peer(&mut self, peer: EndpointId, fx: &mut Vec<Effect>) -> Result<(), HostActionError> {
        let Some(name) = self.requests.iter().find(|r| r.peer == peer).map(|r| r.name.clone()) else {
            Self::notice(fx, Target::Host, format!("no one waiting matches {}", peer.short()));
            return Err(HostActionError::NoSuchRequest);
        };
        self.drop_request(peer, Some(DenyReason::Rejected), fx);
        Self::notice(fx, Target::Host, format!("turned {name} away"));
        Ok(())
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
                    _ => {
                        return Self::notice(fx, to, "several guests here: /peer add <label> <name>");
                    }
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

    fn check_code(&mut self, input: Option<&str>, now_ms: TimestampMs, fx: &mut Vec<Effect>) -> Option<Refusal> {
        let code = match &self.code {
            CodeState::Open => return None,
            CodeState::Rotating => {
                return Some(Refusal::Deny(DenyReason::CodeChanging));
            }
            CodeState::Active(c) => c,
        };
        while self.code_fails.front().is_some_and(|t| now_ms.saturating_sub(*t) >= CODE_FAIL_WINDOW_MS) {
            self.code_fails.pop_front();
        }
        if self.code_fails.len() >= CODE_FAIL_MAX {
            return Some(Refusal::Deny(DenyReason::CodeFailsMax));
        }
        let Some(input) = input else {
            return Some(Refusal::NeedCode);
        };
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
        Some(Refusal::Deny(DenyReason::WrongCode))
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
        // Anyone with the code could join now: code and port sharing need a
        // room where the host admits every guest.
        if !self.grant.is_empty() {
            self.grant = CodeGrant::NONE;
            fx.push(Effect::Broadcast(self.code_msg()));
        }
        self.stop_port(None, fx);
        let _ = self.set_accept_offers(false, fx);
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
        self.sessions.remove(&peer);
        self.edited.remove(&peer);
        self.watches.remove(&peer);
        // Its open offers go with it (nobody is there to send them);
        // taken ones stay.
        self.offer_last_n.remove(&peer);
        self.drop_unsettled(|e| e.peer == peer, false, fx);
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
    ) {
        let seq = self.next_seq;
        let entry = ChatEntry { seq, ts_ms: now_ms, from, from_name, kind, text, signed };
        self.next_seq += 1;
        self.log.push(entry.clone());
        if self.log.len() > LOG_CAP {
            let excess = self.log.len() - LOG_CAP;
            self.log.drain(..excess);
        }
        fx.push(Effect::Broadcast(HostMsg::Chat(entry)));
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
        if clean_chat(text) != text {
            Self::notice(fx, target, "message text wasn't cleaned up before signing; dropped (update coroh)");
            return None;
        }
        if !sig.verify(&g.identity, &room, &peer, seq, text) {
            Self::notice(fx, target, "message signature doesn't check out; dropped");
            return None;
        }
        g.last_seq = Some(seq);
        Some(Signed { identity: g.identity, endpoint: peer, seq, sig })
    }

    /// One chat line. A guest's arrives checked and `signed`; the host's
    /// arrives raw, and the room cleans and signs it with the host's key.
    fn on_line(
        &mut self,
        sender: Sender,
        raw: &str,
        signed: Option<Signed>,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        // Commands (lines starting `/`) are one line; the rest may span lines.
        let command = coroh_proto::text::is_command(raw);
        let text = clean_chat(raw);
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
                    sig: MsgSig::sign(&self.cfg.host_key, &self.cfg.host, &self.cfg.host, self.host_seq, &text),
                }
            }
        };
        self.push_entry(Some(from_peer), from_name, ChatKind::Human, text, Some(signed), now_ms, fx);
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
            "lock" | "unlock" | "kick" | "invite" | "code" | "rotate" | "admit" | "reject" | "peer"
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
            "lock" | "unlock" => self.set_lock(name == "lock", now_ms, fx),
            "kick" => {
                let (who, reason) = match rest.split_once(char::is_whitespace) {
                    Some((w, r)) => (w, r.trim()),
                    None => (rest, ""),
                };
                if who.is_empty() {
                    return Self::notice(fx, to, "usage: /kick <name|peer-id-prefix> [reason]");
                }
                match self.resolve(who) {
                    Ok(peer) => {
                        let _ = self.kick_peer(peer, reason, now_ms, fx);
                    }
                    Err(e) => Self::notice(fx, to, e),
                }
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
            "admit" => {
                let _ = self.on_admit(rest, now_ms, fx);
            }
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
            _ => Self::notice(fx, to, format!("unknown command: /{name}")),
        }
    }

    /// `/lock` (`want`) or `/unlock`, and [`HostAction::Lock`].
    fn set_lock(&mut self, want: bool, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        if want == self.locked {
            let name = if want { "lock" } else { "unlock" };
            return Self::notice(fx, Target::Host, format!("the room is already {name}ed"));
        }
        self.locked = want;
        if want {
            for peer in self.requests.iter().map(|r| r.peer).collect::<Vec<_>>() {
                self.drop_request(peer, Some(DenyReason::Locked), fx);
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

    /// Remove `peer` and every other instance of its identity, for the
    /// session (`/kick`, [`HostAction::Kick`]). An empty `reason` is "kicked
    /// by host".
    fn kick_peer(
        &mut self,
        peer: EndpointId,
        reason: &str,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) -> Result<(), HostActionError> {
        if peer == self.cfg.host {
            Self::notice(fx, Target::Host, "cannot kick the host");
            return Err(HostActionError::NoSuchPeer);
        }
        let Some(identity) = self.guest(peer).map(|g| g.identity) else {
            Self::notice(fx, Target::Host, format!("no member matches '{}'", peer.short()));
            return Err(HostActionError::NoSuchPeer);
        };
        let reason = if reason.is_empty() { "kicked by host".to_string() } else { reason.to_string() };
        // The identity is out for the session: every instance goes.
        self.kicked.insert(identity);
        self.admitted.remove(&identity);
        let instances: Vec<EndpointId> =
            self.guests.iter().filter(|g| g.identity == identity).map(|g| g.peer).collect();
        for p in instances {
            fx.push(Effect::SendTo(Target::Peer(p), HostMsg::Kicked { reason: reason.clone() }));
            fx.push(Effect::Disconnect(p));
            self.leave(p, "was kicked by the host", now_ms, fx);
        }
        // They may have shared ticket + code; a fresh identity must not get
        // back in.
        self.start_rotation(fx);
        Ok(())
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
                .filter(|m| {
                    hex::encode(m.peer.0).starts_with(&prefix) || hex::encode(m.identity.0).starts_with(&prefix)
                })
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

/// Whether it changes the file it names.
fn is_edit(d: &Doing) -> bool {
    matches!(d.verb, Verb::Edit | Verb::Write)
}

/// Take one of `identity`'s tokens, if there is one: `burst` at once, then
/// one more every `every_ms`. `rates` holds each identity's tokens in
/// milliseconds of refill (one costs `every_ms`), and when last refilled.
fn spend(
    rates: &mut HashMap<IdentityId, (u64, TimestampMs)>,
    identity: IdentityId,
    (burst, every_ms): (u64, u64),
    now_ms: TimestampMs,
) -> bool {
    let cap = burst * every_ms;
    if rates.len() >= BUCKET_PRUNE_AT && !rates.contains_key(&identity) {
        rates.retain(|_, (t, last)| t.saturating_add(now_ms.saturating_sub(*last)) < cap);
    }
    let (tokens, last) = rates.entry(identity).or_insert((cap, now_ms));
    *tokens = tokens.saturating_add(now_ms.saturating_sub(*last)).min(cap);
    *last = (*last).max(now_ms);
    let ok = *tokens >= every_ms;
    if ok {
        *tokens -= every_ms;
    }
    ok
}

/// Why a Hello is not let in.
enum Refusal {
    /// The room needs a join code and the Hello had none (sent as
    /// `HostMsg::NeedCode`; not counted as a wrong code).
    NeedCode,
    /// Refused, with this reason.
    Deny(DenyReason),
}

/// [`sanitize_text`] minus the label delimiters `[ ] ( ) : "`.
pub(crate) fn clean_name(raw: &str) -> String {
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

#[cfg(test)]
mod tests;
