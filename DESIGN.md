# coroh: design

*(name: **coroh**, `co-` + `iroh`, the p2p layer it's built on.)*

## 1. Status

coroh is being rebuilt for **co-clauding**: two people, each in their own
Claude Code session, connected over iroh. The plan, its decisions and its
phases are in [docs/co-clauding-plan.md](docs/co-clauding-plan.md). This file
says what is decided and what is built; it does not repeat the plan.

Phase 0 (probes) and Phase 1 (clear the ground) are done. Phase 2 (host
shares, people chat) is built and tested on Claude Code 2.1.353 in a
terminal, against a mock Messages API: the mod (`plugin/coroh`), the
per-session daemon, binary delivery and the release workflow (written,
never run). What only a person at the desktop app can check is listed in
[docs/phase2-desktop-checklist.md](docs/phase2-desktop-checklist.md). macOS
and Linux only.

Phase 3 (code sync) is built, in the same terminal-and-mock-API way: code
shared by default with guests in the same repository, the guest's fetch and read tools, and the
guest's worktree with leave and discard, over protocol v9 and the new crate
`coroh-git`. The guest with no folder was built after Phase 4: `/coroh clone`
makes a copy of the host's committed code in a folder of coroh's own, with no
protocol change (§3, §10). Offering work back (a guest's commits to the
host as a ref) was built last, over protocol v11 (below). Nothing was run
on the desktop app, on Linux or over a relay; the hand-run steps are in
[docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md) and
[docs/phase5-desktop-checklist.md](docs/phase5-desktop-checklist.md).

Phase 4 (port forwarding) is built the same way, over protocol v10: a host
shares a TCP port of its own loopback with the room's admitted guests, and a
guest opens it on its own loopback by one press. Tested on one Mac, on
loopback, against the mock Messages API. Not run: the desktop app, Linux or
musl, a relayed link, real browsers and dev servers; the hand-run steps are
in [docs/phase4-desktop-checklist.md](docs/phase4-desktop-checklist.md).

Offering work back is built the same way, over protocol v11, with nothing
to turn on: while the host shares its code, a guest's Claude (or the
guest) in the same repository offers a
commit, and the host's Claude (or the host) takes it as one ref,
`refs/coroh/<room16>/from/<guest16>/<n>`, in the host's repository; coroh
merges and checks out nothing. Tested on one Mac, on loopback, in a
terminal against the mock Messages API (§9, §13). Not run: the desktop
app, Linux, a relay, packs at the real size limits; the hand-run steps are
in [docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md)
(steps 11 to 14).

One shared view of everyone's session is built too, over protocol v13: the
row log says who wrote each row, a turn ends with a row
that says how its reply opens, and what the host's Claude is doing travels
as state instead of tool rows; a guest's session is shared the same way,
from the moment they are let in; and each side's Claude posts notes and
reads the others' rows with the same three tools (§7, §8, §10). The host and
every guest see it in one pane, the same for both: who is here, what each
Claude is doing, prompts, notes and chat in one timeline (§12). Joining has
the invite copied at the share, a `Join request` dialog and a row above the
prompt for the host, the code drawn large for the guest, and two chimes (§6,
§12). Tested in a terminal against the mock Messages API. Not checked: the
desktop app, and whether the sounds and the notification are heard and seen;
the hand-run steps are the Milestone A list in
[docs/phase2-desktop-checklist.md](docs/phase2-desktop-checklist.md).

The old design (a read-only terminal mirror of the host's agent plus a group
chat, with `@claude` summoning) and its mod, TUI, PTY mirror and end-to-end
terminal harness are in git history at commit **89485ba**.

## 2. What coroh is

- The **host** shares their Claude Code session: the conversation, a chat,
  their commits, and optionally local ports.
- A **guest** joins from their own Claude Code. They watch and chat in a
  pane, and their own Claude works beside the session in a worktree of the
  same repo, with tools to follow what the host is doing.

coroh becomes a Claude Code mod plus a small Rust daemon. The mod is the
entry point on both sides; the daemon owns iroh, the room and git transfer.
Claude Code only; nothing else is a target.

## 3. Decisions

The decision table is in [the plan](docs/co-clauding-plan.md#decisions).
Decisions that came later:

- **Where a guest may join from (as built):** anywhere. A session in a
  different repository, or in none, joins and chats, and reads none of the
  host's code; `/coroh worktree` needs a repository. Such a guest can ask
  for a copy of the host's committed code with `/coroh clone` (next items).
  "Same repo" is checked by shared history, never by remote URL, and is
  weak evidence (§10, "What the simplified model trusts").
- **Code sharing needs no consent step in the same repository (as built,
  the owner's simplification).** Two people who are co-clauding trust each
  other; admission is where that is decided. So in a room where the host
  admits every guest, sharing the session shares its repository, commits
  and uncommitted changes, with admitted guests who are in the same
  repository, from the start and with nothing to turn on. The host has two
  switches that narrow it (`/coroh code off`, `/coroh code uncommitted
  off`), each undone in one step. Guests' offers follow the same switch
  (below). For code, one consent of the host's is left: a **full copy** for a
  guest who is not in the repository, given to that guest alone, in two
  person-only steps. Several repositories at once, each with a consent of
  its own, is a later idea, not built.
- **The guest with no folder (as built): `/coroh clone`.** Two person-only
  runs, one second to five minutes apart, and the host's consent to a full
  copy for that guest make a new repository at
  `<plugin data>/clone/coroh-<room8>` holding the full history of the host's
  HEAD, on branch `coroh/<room8>`, with the files Claude Code loads by itself
  left out of the checkout. The session never moves, nothing runs from the
  folder, and the daemon's clone job asks the same SYNC pack a fetch does. One history mode; no destination argument; never
  uncommitted work; a guest whose folder already shares history is told to
  fetch instead. Design and threats: §10, "The guest with no folder".
- **Not handled, and said so in the UI or the README:** submodules (their
  contents are not shared), LFS and line-ending filters (they refuse the
  uncommitted level), sparse indexes, shallow and partial clones.
- **Guest tools (Phase 2):** search over the rows the guest already holds,
  and a summary run on the guest's own model. The guest's model is never
  called on the host's behalf.
- **The mod does nothing in sessions that are not sharing.**
- **Offering work back (as built): commits only, as one ref.** A guest's
  commit and the commits under it that the host lacks reach the host's
  repository only while the host shares its code and once the host's person
  or Claude takes that offer (no switch and no consent step on either side:
  the owner's simplification, as for code sharing); the host's daemon checks the
  pack in quarantine and writes `refs/coroh/<room16>/from/<guest16>/<n>`
  and nothing else. The host asks on the control stream and the guest
  still opens the stream (PUSH, kind `3`); the host names only the guest's
  own offer number, so it cannot pull more than was offered. Taken refs
  outlive the room until dropped. No uncommitted work, no note, no merge.
  Decisions in
  [the plan](docs/co-clauding-plan.md#offering-work-back-built-protocol-v11);
  design and threats: §7 and §10, "Offering work back".
- **Later, not planned in detail:** "ask the session" (a fork on the host's
  model, with its own gate), a resolver entry for `*.localhost` where the
  browser defers to the system, and a coroh-owned guest client for people
  without Claude Code. See [Later](docs/co-clauding-plan.md#later).

## 4. Architecture (built for Phase 2)

```
host's Claude Code                         guest's Claude Code
  coroh mod  ── daemon socket ──┐       ┌── daemon socket ──  coroh mod
                                │       │
                         coroh daemon ─ iroh ─ coroh daemon
                         (room)                (row store)
```

- The **mod** ([plugin/coroh](plugin/coroh)) is the entry point on both
  sides: the `/coroh` command, the room pane and a status line, capture of
  transcript rows into wire rows (host), and the guest's tools (guest). It
  is only an HTTP client of its own local daemon; nothing it does is on the
  wire.
- The **pane** is one tree for everyone in the room (`drawRoom` in
  `hooks/view.tsx`): the host's and a guest's differ in the header's last
  button (`End`, `Leave`), the `→ Claude` beside a chat line, the header's
  `N asking to join` and the sentences that name a side. Its regions, top to bottom:
  a header (the people, each with a dot in a colour picked from their peer
  id, and the buttons), a live line for each Claude that is not idle, an
  attention block (only faults, a guest who asked for a full copy, and
  before a guest is let in the code to read out or the end sentence), the
  body, the last notice
  and the chat input. The body is the timeline (prompts, notes and chat,
  oldest first, the newest just above the chat input, as the engine's own)
  or the `Room` view (people, Code, Offers or Offer, Ports, the worktree or
  copy, the invite, and Details with the identity and what is shared). The
  view is the person's own choice, changed only by their press on one
  button named after the other view (`tab`), which writes that choice
  alone, calls no daemon route and shares no prefix with a consent key.
  A note's `Show reply` reads the final reply of its turn from this
  session's own daemon (`GET /v1/rows/turn`, `hooks/notes.ts`), on the
  press and never before, one open at a time.
  On the terminal everything but the body stays put around its one scroll
  Box; elsewhere the whole tree scrolls, and the faults are drawn at both
  ends. The mod moves the pane (the
  Box, or elsewhere the whole tree) to its end (on open, the first rows,
  the person's own sent line, the `Chat` press) or start (`Room`) with
  `$.ui.scroll`, never from a render hook, a refusal or failure changing
  nothing. While the host is alone the timeline is the empty room: the
  invite, cut in its middle, that it was copied, and what letting someone in
  gives.
  On the terminal no control that comes and goes stands before a field the
  person may be typing in (§12): the chat input is the first control of the
  tree (drawn last by a reversed column), then the header's buttons, then
  what comes and goes.
- The **join dialog** is a second pane, `coroh-join` (`hooks/join.tsx`,
  host only): who asks, the pairing-code input, what they get, `Reject`. A
  new request opens it. The **band** above the prompt has one row while
  hosting: who is asking, with `1: Enter code` and `2: Reject`, or, while
  the room is empty, `1: Copy invite`. §6 has the rules.
- The **daemon** runs detached (a mod reload doesn't end the room), owns the
  iroh endpoint and the [`Room`](crates/coroh-room/src/lib.rs) state
  machine (host) or the guest's connection and row store (guest), and
  listens on a Unix socket in a private directory
  ([daemon/mod.rs](crates/coroh-cli/src/daemon/mod.rs)).
- The mod's feed of room events arrives by an HTTP stream, long-poll on the
  same route, or the spawned `coroh bridge watch`, in that order of
  preference (§8).
- Git transfer is `gix` in the daemon, through the crate `coroh-git`
  (Phase 3, built, §10). Port forwarding (Phase 4, built, §7 and §10) adds
  two local ends to the daemon, a loopback connect on the host
  (`host/forward.rs`) and a loopback listener on the guest
  (`daemon/forward_guest.rs`); every byte between machines still goes over
  iroh.

## 5. What is built today

| Crate | What it is |
| --- | --- |
| [coroh-proto](crates/coroh-proto/src/lib.rs) | Wire types, codec, signatures, text cleaning. |
| [coroh-git](crates/coroh-git/src/lib.rs) | Every git operation, with `gix` and no git binary and no networking: opening exactly one folder, status, diff, snapshot, building and ingesting packs, the ref ledger and sweep, the guest's worktree, the guest's copy, an offer's plan and a taken offer's ref. |
| [coroh-net](crates/coroh-net/src/lib.rs) | iroh transport: tickets, the host endpoint, dialing, framed streams. |
| [coroh-room](crates/coroh-room/src/lib.rs) | The room, sans-IO: admission, chat, presence, kick, lock, join codes, the authored row log and what each Claude is doing, shared ports, offers. Also the parked inbox-socket adapter ([delivery.rs](crates/coroh-room/src/delivery.rs), §11). |
| [coroh-cli](crates/coroh-cli/src/main.rs) | The `coroh` binary: identities, saved rooms, known peers, `host`, `join`, the daemon and its feed client (`coroh bridge watch`). |
| [coroh-testkit](crates/coroh-testkit/src/lib.rs) | Dev-only: a mock Messages API, a throwaway Claude Code home, a PTY driver, an HTTP client over a Unix socket. |
| [plugin/coroh](plugin/coroh) | The Claude Code mod: hooks module `hooks/register.tsx` and its siblings (daemon client, feed, capture, pane, host actions, session tools, guest tools, install), its own tests, and a [README](plugin/coroh/README.md). |

Each crate's `lib.rs` (or `main.rs`) module doc is its contract; the mod's
is the head comment of each file in `plugin/coroh/hooks`.

**Commands** (`coroh --help` is authoritative): `coroh id` (identities),
`coroh room` (saved rooms, which keep their ticket), `coroh peer` (labels
for other people's identities), `coroh host`, `coroh join <ticket> [code]`,
`coroh daemon start|stop` (the per-session daemon, §8), the one-shot
`coroh workspace add|status|release|hold|sweep` (the guest's worktree, run by the
mod, JSON on stdout), and the hidden `coroh bridge watch`.

**The mod's command** (`/coroh`, never registered `immediate`; every
answer display-only, a fixed sentence plus host-owned values): `share`,
`join <ticket>`, `lock`, `unlock`, `kick <name>`, `code [off]`,
`forward [<port> | off [<port>]]`, `worktree`, `clone [cancel]`,
`take [<n> | drop <n>|all]`, `offer [send [<commit>] | withdraw
<n>|all]`, `stop`, `trust`, `install`; `say` refuses and points at the pane. Chat, pairing codes, the
invite and moderation (Reject, Kick, Lock) live in the pane. The
[README](plugin/coroh/README.md) is the person-facing summary.

**Line mode (kept as a test and fallback interface).** `coroh host` and
`coroh join` stay a plain line interface over the same room code, so the
room can be used and tested end to end without Claude Code (`coroh join`
refuses a room the daemon hosts for a Claude session):

- stdin: each line is a chat line or a `/command` (the host's `/help` lists
  them).
- stdout: the room, one entry per line (formats in
  [lineio.rs](crates/coroh-cli/src/lineio.rs)): `[name] text` for chat
  (continuation lines indented), `* text` for system lines (joins, leaves,
  kicks, lock), `- text` for notices meant only for you (command replies,
  join requests, the new join code).
- stderr: status, prefixed `coroh:` (the ticket, and with `--join-code`
  the code, "hosting as …", "joined as …", "session ended.").
- Stdin EOF stops input but keeps the session. Ctrl-C or SIGTERM ends it:
  the host closes the room; a guest says
  goodbye. A kicked or refused guest exits 1, and so does one whose host
  ended the session before letting it in; a joined guest whose host ended
  the session exits 0. Ctrl-C while waiting to be let in withdraws and
  exits 0.
- A guest flags, on its own `-` line before the entry, any chat line whose
  signature or counter doesn't check out.
- The host's room and accept loops do no line IO; the line loop talks to
  them through channels only, so the daemon can replace it
  ([host.rs](crates/coroh-cli/src/host.rs)).

## 6. Rooms and admission (built)

The full rules are the module doc of
[coroh-room](crates/coroh-room/src/lib.rs); identities and proofs are in
[docs/identity.md](docs/identity.md). In short:

- The **ticket** is only the room's address. The host gets a fresh iroh
  endpoint every session, so the endpoint id is the room id; `--room NAME`
  hosts a saved room, which keeps its ticket.
- **Approval (default).** Holding the ticket only lets you ask. A waiting
  guest is shown a 4-symbol pairing code; they tell the host, who types
  `/admit CODE`. The host never sees the code until the guest says it, so
  approving means "the person I'm talking to". In the mod the code goes into
  the join dialog. There are three ways to it: it opens by itself on a new
  request (with a knock and a notification), the band's `1` opens it, and so
  does the pane's `N asking to join`. The rules: only a submit of that
  input admits, no button and no other surface does; the input is the
  dialog's only one and its first control, and stays drawn while the dialog
  is open; a wrong code leaves everything as it was; Escape closes the
  dialog and the request keeps waiting; it closes by itself once no one
  waits; it opens by itself, taking the keys, at most once in 30 seconds
  until someone is let in, so asking again and again can't keep taking them
  from the prompt. Where the dialog cannot be opened at all (another plugin holds its
  id) the coroh pane draws the same fields. Waiting requests are bounded
  in number, age and rate (`MAX_REQUESTS`, `REQUEST_TTL_MS`,
  `REQUEST_RATE_MAX` in coroh-room). Admitted identities skip approval for
  the rest of the session, except in a `CoClaude` room after a polite leave
  by the identity's last joined instance (see §9 and §10).
- **Join code (`--join-code`)**, for unattended hosts: an 8-symbol code
  shared with the ticket. `/kick` and `/rotate` replace it at once; the new
  one goes to the host only. Wrong codes are limited room-wide
  (`CODE_FAIL_MAX` per `CODE_FAIL_WINDOW_MS`).
- **Moderation:** `/kick` (bans the identity for the session), `/lock` (no
  new joins, waiting guests turned away), `/unlock`. There is no mute:
  identities are free, so kick and lock are the levers.
- **Who:** every connection proves an identity for that connection to that
  room (`IdentityProof` in `Hello`, `HostProof` in `Welcome`). Known peers
  show the host's label and ✓; being known grants nothing. `--allow` lets a
  peer in without asking, for one session.
- **Bounds on hostile guests** (connection level, in
  [host.rs](crates/coroh-cli/src/host.rs)): Hello within `HELLO_TIMEOUT` and
  under `HELLO_MAX` bytes, later frames under `WAITING_FRAME_MAX` (64 KiB)
  until the guest is let into a `CoClaude` room, then `GUEST_FRAME_MAX` (one row of any size;
  the guest's daemon splits a longer batch into several frames), at most
  `MAX_PENDING` connections before Hello, `SEND_TIMEOUT` per write, eviction
  when a guest's queue (`GUEST_QUEUE`) fills. Room level: names, line length
  and lines per message are capped, a name another identity already goes by
  (a member, a waiting request, a known label, the author of a held row) gets
  the start of the guest's identity id appended before anyone is shown it, so
  a name in a `<coroh-session>` block is one person's, chat is rate-limited
  per identity, and
  the log keeps `LOG_CAP` entries (constants in coroh-room).

## 7. Wire protocol v13 (built)

[coroh-proto](crates/coroh-proto/src/lib.rs): postcard frames, length
prefixed, on each guest's **control stream**: the first bidirectional QUIC
stream it opens (ALPN in [coroh-net](crates/coroh-net/src/lib.rs)). Versions must match exactly
(`PROTO_VERSION`). `GuestMsg::Hello` (variant 0, `proto` its first field)
and `HostMsg::Denied` (variant 1) never move or change shape, so any version
can say why it refuses another; every other variant may be renumbered on a
bump. A proto unit test pins both.

- Guest → host: `Hello` (version, name, optional join code, identity proof),
  `Chat` (text plus signature), `Typing`, `Bye`.
- Host → guest: `Welcome` (version, the guest's endpoint, host identity and
  proof, and the **room kind**), then `ChatHistory`, `Presence`,
  `RoomState`; after that `Chat`, `Presence`, `RoomState`, `Typing`,
  `Notice`. Admission frames: `Pending` (pairing code), `NeedCode`,
  `Denied`, `Kicked`, and `JoinRequests` (host's own client only).
- **Room kind** (`RoomKind`): `Chat` (what `coroh host` makes) or
  `CoClaude` (a shared Claude Code session, Phase 2). A client that can't
  handle the kind it joined leaves; `coroh join` refuses anything but
  `Chat`. Bots can't join a `CoClaude` room.
- **Transcript rows** (`CoClaude` only). A `Row` has an author (`from`,
  the member's endpoint, and `from_name`, both written by the room) and is
  a prompt, a reply, a note (a step worth saying) or the end of a turn; a
  note or end is at most 6 lines and 400 characters, and an end may be
  empty. A tool call has no row kind, and neither has what it answered.
  Live rows travel as `Rows`, one frame per batch the host's client hands
  the room (one `POST /v1/rows`): at most `ROW_BATCH_MAX` (64) rows and
  `ROW_BATCH_BYTES` (2 MiB) of text, seqs ascending, never empty
  (`coroh_proto::check_rows`). The host's own client gets them too. A
  joiner gets its backlog as
  `RowHistory` (byte-bounded chunks, the last marked `done`). Rows are host-sequenced in their own space
  and unsigned, as trustworthy as the host; their size and cleanliness
  bounds are `coroh_proto::Row::check` (layout-keeping `text::clean_block`),
  and a guest hangs up on a frame that fails them. The room keeps a bounded
  row log, dedupes on the author, entry id and block index, takes notes at
  a bounded rate (a burst of 5, one more per 20 s), takes a turn's end over
  its own rate (10, one more per 10 s) without its text, and reports per batch
  what it accepted, counted as a duplicate or refused (coroh-room
  `Room::host_rows`).
- **Activity** (`CoClaude` only): what a member's Claude is doing, as state
  and not as rows: `HostMsg::Activity { from, activity }` (variant 14),
  idle, busy or waiting and, while a tool runs, a verb of a closed list
  (`Verb`) with the file's path for the verbs that have one (one clean
  line, at most 200 characters). Never a command, a pattern, an address or
  a tool's name. It is broadcast on a change; a joiner gets one for each
  member who is doing something, before its backlog. Idle clears the tool.
- `GuestMsg::Rows` (6) and `GuestMsg::Activity` (7) carry a joined guest's
  own session (`CoClaude` only). The room writes the author itself, numbers
  the rows into the one log and sends them to everyone, their author
  included. A frame with a draft that fails its check, or over the guest's
  rate (§10), is dropped whole, the second with a notice; an activity over
  its rate is dropped with no answer.
- **Guest queues:** each guest's outbound queue on the host is bounded by
  frames (`GUEST_QUEUE`, 256) and by bytes of frame cost
  (`GUEST_QUEUE_BYTES`, 8 MiB: row text plus a per-row overhead). A guest
  whose next frame would pass either bound is evicted as too slow; a frame
  into an empty queue is always taken. Broadcast frames are shared between
  guests, not copied.
- **Streams:** any bidi stream after the control stream starts with one
  stream-kind byte. Three are defined: `1` = SYNC (code sync), `2` =
  FORWARD (port forwarding, below) and `3` = PUSH (a taken offer's pack,
  below); the host refuses every other byte
  (reset and stop with `STREAM_REFUSED`). (Kind bytes and reset codes are
  different number spaces: `STREAM_REFUSED = 2` is a reset code.) A
  per-connection dispatcher reads only that byte and hands the stream,
  unread, to a bounded queue; a second SYNC stream on one connection, or a
  full queue, is reset with `SYNC_BUSY`, the same for a forward stream
  past its per-connection count or a full queue, with `FWD_BUSY`, and for
  a second PUSH stream or a full PUSH queue (`PUSH_QUEUE`, 4), with
  `PUSH_BUSY`. The host's endpoint allows `MAX_BIDI_STREAMS` (41) bidi
  streams per guest and no uni streams (**uni streams are never
  accepted**); a guest's endpoint accepts none: the host never opens a
  stream, the guest opens every SYNC, forward and PUSH stream (a host that
  wants a pack asks on the control stream), so the guest's zero stream
  limits stay and need no raising (an earlier version of this paragraph
  said they would). The
  control-stream framing and the kind-byte rule stay, and new stream kinds
  come with a `PROTO_VERSION` bump, because versions must match exactly.
  `MAX_BIDI_STREAMS` is 41: control 1, SYNC 1, PUSH 1,
  `FWD_STREAMS_PER_GUEST` (32) and 6 of slack for streams being refused; the QUIC limit is the backstop
  and the host's counters are the rule.
- **Flow control (v10, v11).** Both endpoints set both receive windows
  explicitly: `STREAM_RECV_WINDOW` (256 KiB) per stream and
  `CONN_RECV_WINDOW` (16 MiB) per connection, with `CONTROL_HEADROOM`
  (4 MiB). The invariant, a compile-time assert and a unit test over the
  constants in coroh-net: `CONN_RECV_WINDOW >= MAX_BIDI_STREAMS *
  STREAM_RECV_WINDOW + CONTROL_HEADROOM` (41 x 256 KiB is 10.25 MiB, plus 4
  MiB, within 16 MiB; v10's 40 made 10 MiB). So every stream can be stalled at a full window and
  the control stream still has connection credit: a guest that stops reading
  its forwards cannot stop `Chat`, `Ports` or `Kicked` reaching it, and a
  host server that stops reading cannot stop the guest's control frames. The
  windows apply to the SYNC stream too. The control stream also has a higher
  send priority (`CONTROL_PRIORITY`) on both ends; that is ordering only,
  it grants no credit, and the windows are what keep the control stream
  alive. `send_window` is set too (`SEND_WINDOW`, 10.25 MiB, the same product
  of streams and window): it bounds what an endpoint holds written but
  unacknowledged per connection even if the peer advertises huge windows
  and reads slowly. It is not in the plan; see "where the code departs".
  Writes of a frame larger than a stream window go as fast as the peer
  reads, so a sender's deadline is on progress, not on the whole frame
  (`FrameSender::send_within`, also not in the plan).
- **Port forwarding (v10).** `HostMsg::Ports { ports }` (variant 16; `Code`
  stays 15, `Session` 14; pinned by `ports_frame_is_pinned`) is the host's
  whole list of shared ports: at most `PORTS_MAX` (8), ascending, no
  duplicates, no 0, else the guest treats it as empty. It goes to every
  joined guest on each change and to a guest on admission or reconnect
  while the list is not empty (never to a waiting or kicked peer); a join
  code set later empties it. A forward stream is a bidi stream the guest
  opens with kind byte `2`, then one `FwdReq { port }` (length-prefixed
  postcard, at most `FWD_REQ_MAX` = 16 bytes, port 0 refused). The host
  answers with one byte, `FWD_OPEN`, once its loopback connect succeeded;
  after that both directions are raw bytes and a half-close passes through
  (TCP shutdown on one side is the stream finishing on the other). Every
  failure is a stream reset (send reset plus receive stop) with a code, and
  no error text crosses the wire: `STREAM_REFUSED` (2: not a joined guest,
  or no port shared), `FWD_NOT_SHARED` 16 (the port is not on the list
  now), `FWD_BUSY` 17 (the guest's, the room's or the queue's cap),
  `FWD_RATE` 18 (the host's backstop rate), `FWD_REVOKED` 19 (port stopped,
  guest kicked or left, room ended), `FWD_BAD_REQUEST` 20, `FWD_TIMEOUT` 21
  (request late, or idle past the bound), `FWD_CONNECT` 22 (the host could
  not connect to its own port). `FWD_NOT_SHARED` and `FWD_CONNECT` are
  distinct on purpose: a guest learns that a shared port is down and
  nothing about any other port, which is never connected to. There is no
  guest-to-host control message, and `Hello` and `Denied` did not move.
- **Forward limits** (`coroh_proto::forward`): 8 ports per room; 32 open
  forward streams per guest identity across its endpoint instances and 128
  per room; a queue of 64 new forward streams between the net dispatcher and
  the room loop; the request within 5 s of the kind byte, the loopback
  connect within 5 s; a stream with no byte either way for 30 minutes is
  reset (`FWD_TIMEOUT`; no minimum rate: a quiet websocket is normal); no
  byte cap per stream or room (the pane counts bytes each way per port). The
  guest paces its own opens: a token bucket of burst 64 and 32 a second, a
  new local connection waits up to 2 s for a token and is closed if none
  comes. The host's rate is a backstop only, a bucket per identity of burst
  128 and 64 a second answering `FWD_RATE`: a server without keep-alive
  costs one TCP connection per asset, so a tight host rate would reset a
  page of a few hundred assets, and the concurrency caps already bound the
  host's work. A well-behaved guest never meets it. The guest holds at most
  32 local connections in total; past that its listener accepts and closes
  at once and never queues behind `open_bi`.
- **The host decides before it reads a request byte** (the SYNC shape): the
  net layer checks the kind byte within 5 s, the per-connection forward count
  and the queue; the room loop checks that the peer is a joined guest, that
  the list is not empty, the identity's and the room's counts and the
  backstop rate; `serve_fwd` then reads the request under its timeout and
  size cap, checks the port against the list as it is now, connects, writes
  `FWD_OPEN` and copies. A port not on the list is never connected to.
- **Cuts.** The room loop publishes a third watch value, the set of shared
  ports, next to the joined set, after every input. Every forward task
  selects on its port leaving the list, its peer leaving the joined set, and
  either sender going away, in every phase from spawn on (request read,
  loopback connect, `FWD_OPEN` write, copy), not only the copy. Any of them
  resets the stream with `FWD_REVOKED` and drops the TCP socket at once;
  a kicked guest's forwards are cut at once, not after its connection has
  finished closing (the tests bound it at 1 s). Stopping the daemon or
  ending the room closes the endpoint. **The host's cut is the authority; the guest's
  is a courtesy.** A guest daemon that ignores a `Ports` frame, a stop or a
  kick gains nothing: every stream is checked against the list when it is
  opened, and the watch resets the open ones. On a well-behaved guest a
  `Ports` frame without a port closes that listener and its connections,
  and a `Kicked`, a leave, the room's end, a lost connection and the
  daemon's exit close all of them.
- **The lease.** Forward streams and local TCP connections count as nothing
  for the lease, on either side. The lease stays "no mod attached for 2
  minutes ends the room" (§8), and ending the room cuts the forwarded
  connections, so a guest who quits Claude Code loses the port within 2
  minutes. If an open stream held the lease, a peer could keep an
  unattended room alive for as long as it liked.
- **Offering work back (v11, `CoClaude` only).** Two guest frames are
  appended, `Offer { n, tip, base, commits }` (variant 4) and
  `OfferWithdraw { n }` (5), and three host frames, `Offers { open }` (17),
  `OfferState { n, state }` (18) and `OfferList(entries)` (19, the host's
  own client only, never to a guest, like `JoinRequests`); variant 14,
  `Code` 15 and `Ports` 16 do not move (`offer_frames_are_pinned`). An
  offer carries no text: the guest's own number `n` (ascending per
  identity), the offered commit, the host commit it builds on and the
  count of commits between. `Offers` goes to every joined guest on each
  change of whether the host takes offers (it does exactly while it shares
  its commits and its repository can take one) and to a joiner right after
  `Ports` while it does (never to a waiting or kicked peer); a join code set
  later closes offers. `OfferState` is `Listed`, `Refused(closed | too_many | rate
  | bad)`, `Take` (the host asks for the pack), `Taken`, `Failed` or
  `Dropped`. While offers are closed the room answers an offer
  `Refused(closed)` and stores nothing. A PUSH stream is one the guest
  opens with kind byte `3` after `OfferState { n, Take }`, then one
  `PushHead { n, objects }` (length-prefixed postcard, at most
  `PUSH_HEAD_MAX` = 16 bytes), then the raw pack until the guest finishes
  its send half. The host's clean finish of its own send half, with no
  byte, is the only success. Every failure is a reset with a code and no
  text: `STREAM_REFUSED` (2: not a joined guest, or not taking offers),
  `PUSH_NOT_ASKED` 23 (no take outstanding for this peer),
  `PUSH_BUSY` 24, `PUSH_BAD_REQUEST` 25 (head too big, undecodable, the
  wrong `n`, objects over the cap), `PUSH_TIMEOUT` 26 (head late, idle,
  wall clock), `PUSH_REVOKED` 27 (offers closed, kicked, left, dropped,
  withdrawn, cancelled, room ended) and `PUSH_REJECTED` 28 (the pack failed
  a check or a bound, or the host failed locally: one code for all, so a
  guest learns nothing of the host's objects). The host decides before it
  reads a byte of the head: a joined guest, offers open, a take
  outstanding for that exact peer, the room's one push slot free.
- **Offer limits** (`coroh_proto::offer`): 1000 commits an offer; a pack of
  at most 256 MiB and 200,000 objects; 1 GiB of taken packs a room; 4 open
  offers a guest identity, 16 a room, 32 taken kept a room; 3 take attempts
  an offer; one take at a time in a room; offers per identity at a burst of
  4, one more every 15 s (past it, dropped with no answer); 30 s for the
  PUSH stream to come after `Take`, 10 s for its head, 30 s idle, 10
  minutes in all.
- **Signed chat:** each line is signed by its sender over
  `"coroh-msg-v2" ‖ room ‖ sender endpoint ‖ seq ‖ text`, with `seq` going up
  per endpoint. The room relays signatures untouched and refuses text the
  sender didn't already clean (`coroh_proto::text::clean_chat`). System lines
  and typing aren't signed: they are as trustworthy as the host.
- **Code sync (v9, `CoClaude` only):** the host's grant (`CodeGrant`: two
  levels, `commits` and `uncommitted`) travels as `HostMsg::Code { grant,
  rev }`, sent to a joiner before its backlog while not empty and
  broadcast when it changes. `rev` counts up whenever the host's HEAD or
  branch moves, or the host changes what one guest may copy; the frame
  never holds a commit id (v12: before, it told every admitted guest the
  host's HEAD). A grant needs an approval room with no join code and an
  empty allow list (coroh-room `OpenRoom`); it follows admission, not the
  lock. A SYNC stream carries one
  `SyncReq` (`Info`, `Status`, `Diff`, `Fetch`; at most 16 KiB) and one
  `SyncResp`; the bounds both sides check and the reset codes are in
  `coroh_proto::sync`. The host decides before reading a request byte:
  a peer that is not an admitted guest, or no grant, gets `STREAM_REFUSED`;
  a guest identity with a SYNC stream already open, from any of its
  instances, `SYNC_BUSY`; past the per-identity rate, `SYNC_RATE`. There
  are no offer or push
  messages in v9 (v11 adds them, below). An op the grant does not cover is answered
  `Refused(not_granted)`; the daemon answers every op from the repository
  fixed at share (§10). `Info { ids }` carries at most 73 of the guest's own
  commit ids (`INFO_IDS_MAX`: its HEAD, then roots and sparse ancestors);
  the host answers with its HEAD, roots and ancestors, and `same`, only when
  one of them is a commit with history in common with its HEAD, or when the
  host allowed that guest a full copy (`same` says which). Anything else, and
  every other op from a guest that is neither, is `Refused(not_same)`, or
  `Refused(copy_denied)` for a `Fetch` within three minutes of a person's
  no; `Status` or `Diff` while the host's index has
  unmerged entries is `Refused(unmerged)` ("try again later"). A `Fetch` answer is `Pack { tip, wip, objects }`
  followed by the raw pack until the stream finishes; a `wip` (snapshot)
  is sent only while both levels are on, and narrowing either resets the
  stream, as taking a guest's full copy back resets that guest's. A pack the host cannot finish after its header (byte cap, a
  failed read) is reset with `SYNC_ABORTED`.
- v7 dropped the recipient from chat lines and signatures, and everything
  that served the terminal mirror and `@claude` delivery (snapshots, output,
  resize, agent exit, delivery status, summon), and added the room kind to
  `Welcome`. v8 added transcript rows, session state and the stream
  contract; v9 (Phase 3) adds code sync; v10 (Phase 4) adds port
  forwarding: kind `2`, `HostMsg::Ports` and reset codes 16 to 22; v11
  adds offering work back: kind `3`, the two guest and three host frames,
  `PushHead` and reset codes 23 to 28, and `MAX_BIDI_STREAMS` 41. v12
  drops the sharing of what tools answer (the row kind that carried it and
  the flag in `Session`), takes the HEAD out of `HostMsg::Code`, and gates
  every code answer on `Info { ids }` (`not_same`). v13 gives rows an
  author, drops tool rows, adds notes and turn ends, and puts `Activity`
  in the place of `Session`.
- Nothing on the wire changed after v8 in Phase 2: the mod, the guest tools
  and `framed` on `GET /v1/rows` are HTTP between a mod and its own daemon.

## 8. The daemon and its feed client (built)

**The daemon**: `coroh daemon start --session <id>` starts one detached
daemon per Claude Code session (or finds the live one) and prints one JSON
line with its socket, token, pid and versions. The mod talks to it over
HTTP/1.1 on that Unix socket. What it serves, in short (the routes, state
and event shapes, feed and attach rules and lifetime are the module doc of
[daemon/mod.rs](crates/coroh-cli/src/daemon/mod.rs); this file doesn't
copy them):

- **Host:** share (with an opaque `anchor`, the id of the newest transcript
  row at share time, kept for the room's life and served by `/v1/state`, so
  a reloaded mod knows the share point), say, admit, reject, kick, lock,
  stop, state, transcript rows (`POST /v1/rows`, whose answer is the
  acknowledgement), what its Claude is doing (`POST /v1/session`), chat
  recovery after a feed reset
  (`GET /v1/chat`), `GET /v1/chat/framed`, the text a guest's line
  becomes for the host's Claude, and code sharing: the share names the
  session's repository (`repo_root`, `work_tree`) and turns on every level
  it can, `POST /v1/sync/grant` is the person's two switches, `POST
  /v1/sync/copy` allows one guest a full copy or takes that back, and the
  daemon answers guests' SYNC streams (§10); and
  port sharing: `GET /v1/forward/preview` (does something listen on the
  port on loopback, and on which family), `POST /v1/forward` (share, needs
  the share's key) and `POST /v1/forward/stop`, with `ports` in
  `/v1/state`, a `ports` feed event and the daemon answering guests'
  forward streams (§7, §10); and offers back: `GET /v1/offers` (the list,
  with `framed`),
  `POST /v1/offers/take` and `GET /v1/offers/take` (a take is a job, with
  `framed` once done), `POST /v1/offers/take/cancel` and
  `POST /v1/offers/drop`, with `offers` in `/v1/state` and `offers` and
  `take` feed events.
- **Guest** of someone else's room (`POST /v1/join` with the ticket,
  `POST /v1/code` for a join-code room, say, stop):
  the host's offered ports: `ports` and `can_open_ports` in
  `/v1/state`, a `ports` feed event, `POST /v1/forward/open` (needs the
  join's key) and `POST /v1/forward/close`; and offering work back:
  `POST /v1/offer` (which fetches the host's commits first when none were
  fetched yet),
  `POST /v1/offer/withdraw`, with `offer` in `/v1/state` and an `offer`
  feed event. No route of either role names a guest, a subject or a path
  outside a `framed` block.
- **Both roles** send their own session's rows (`POST /v1/rows`) and
  activity (`POST /v1/session`): the host once it shares, a guest while
  joined (409 `wrong_state` before and after, and in a chat room). A
  guest's activity is coalesced, one frame each 250 ms at most. Its
  `/v1/state` has `last_row`, its own newest prompt or reply as the room
  echoed it, which capture resumes after. Only a row this daemon sent on this
  connection counts, and only a newer one: a host can't name an older row of
  the conversation and be sent what the guest did between two joins.
- **Both roles** keep the room's rows in memory (capped like the room's
  own log), their own among them, and serve them: `GET /v1/rows` (after a
  seq, up to `to`, or the newest `tail`), `GET /v1/rows/search` and
  `GET /v1/rows/turn` (the whole turn a row belongs to, with its last
  reply), each with a `framed` block, and with `others=1` without this
  daemon's own rows. A block's entry is `[seq] WHO kind: text`; a turn's
  end is `[seq] WHO end` alone, since its text repeats the reply. The feed
  carries a `row` event for every row but a reply (`view=pane` reads the
  same choice) and a `session` event with `from` for each activity;
  `/v1/state` has `sessions`, one per member, and `session`, the host's
  status.
- **Which identity.** A share and a join run as the identity `as` names
  (one of the person's own saved identities, by its exact name: another
  casing is unknown even where the file system ignores case), else the
  default one; the daemon picks it before any role is taken, never by
  asking and never by making one, and refuses with a fixed 400 that never
  repeats the name: `bad_identity`, `unknown_identity`, `identity_failed`
  or `no_identity`. A malformed `as` is refused first, then a role already
  held (409 or 403, the identity store unread), then the identity.
  The identity's name is `identity_name` in both answers and in either
  role's `/v1/state` (an own-machine value). A room refuses the identity
  that hosts it, so sharing and joining on one machine needs two
  identities (`/coroh join <ticket> --as <second>`).
- **Why a join ended.** A guest's `/v1/state` `ended` carries the reason,
  a fixed `detail` for `failed` only, and for `denied` a `code` from a
  closed set (`same_identity`, `wrong_code`, `locked`, `kicked`,
  `proto_mismatch` with the parsed `host_proto` and this build's
  `own_proto`, `rate_limited`, `request_timeout`, `requests_full`,
  `rejected`, `no_bots`, `identity_proof`, `other`); the guest's `kicked`
  feed event has no reason. No host-written text is in either.
- **Every frame a model sees is built by the daemon**, once per kind: the
  `<coroh-message …>` a forwarded chat line becomes, the
  `<coroh-session host="…">` block of every guest tool's answer, the
  `<coroh-code …>` blocks of the code tools, and the host's
  `<coroh-offer kind="list">` and `<coroh-offer kind="take" from="…">`
  blocks of the offer tools. The mod passes them on untouched and has no
  escaping code of its own.
- **Single-use.** One role and one room per daemon, never reused: after the
  room ends the daemon lingers 30 s (its `/v1/hello` still names the old
  role) and exits. The mod decides on `/v1/state`'s `state`, never the
  hello's role, and before a new share or join it runs `daemon stop` and
  then `daemon start` whenever that state is `ended`.
- A room no mod is attached to ends after 2 minutes (the lease), for a
  guest as for a host. A route of the other role answers 403 `host_only` or
  `guest_only`. Every request carries the token. Only the feed, the job wait
  and authenticated requests hold the lease: forward streams and local TCP
  connections hold nothing, so a guest who quits Claude Code loses an open
  port within 2 minutes (§7).

**`coroh bridge watch`** ([bridge.rs](crates/coroh-cli/src/bridge.rs),
hidden) is a client of that feed and the mod's third transport, after the
HTTP stream and long-poll: the mod spawns it and reads its stdout.
`--socket` is the daemon socket, `--token-file` the daemon's info file
(the token never goes on the command line), `--after` the resume point
(default 0). It prints every feed event as the daemon wrote it, one line
each, never `open`, `hb` or `reopen`; a reset is printed as
`{"t":"reset","cursor":<n>}`. It re-opens after each response from the
last event printed, exits 0 after `ended` or when its reader hangs up, and
exits 1 on a refused token or a daemon gone for 10 s. `coroh host` no
longer serves the raw NDJSON chat socket it had before.

## 9. Phases

The phases, their steps and their "done when" are in
[the plan](docs/co-clauding-plan.md#phase-0-probes). In one line each:

- **Phase 0, probes:** done; results below.
- **Phase 1, clear the ground:** done. Terminal sharing, summon and delivery
  are gone; proto v7 carries the room kind; CI runs what remains.
- **Phase 2, host shares, people chat:** built; results below. The
  desktop checklist and the first release are left.
- **Phase 3, code sync:** built; results below. The no-folder guest clone
  and offering work back to the host (protocol v11) were built after Phase
  4 (below).
- **Phase 4, port forwarding:** built; results below. Explicit per port, raw
  TCP over iroh, shown as `<port>.<host8>.coroh.localhost` (display only).

**Phase 0 results.** Probe sources: [docs/phase0/](docs/phase0/). All runs
were against Claude Code 2.1.353, the terminal ones driven in a PTY against
the mock Messages API.

| # | Question | Result | How verified | Still unverified |
| --- | --- | --- | --- | --- |
| 1 | Pane with an `Input` as the chat box | Works in a terminal session: the pane opens and takes typed chat; keyboard focus reaches it only by clicking. | Probe mod `/probe`, PTY run (`pane` scenario); notes in `DESKTOP-CHECKLIST.md`. | Nothing on the terminal; desktop is below. |
| 2 | Long-lived stream from the daemon without holding later prompts | Yes, with a limit. A spawned child's stdout and an `$.http` stream over a Unix socket (`socketPath`) both kept delivering while later prompts were submitted and answered. An `$.http` stream is held to its `timeoutMs` (ten minutes at most, per the types; a 12 s limit ended a live stream at 12 s), so the mod must re-watch with `after`, or keep the spawned `coroh bridge watch`. | Probe mod `spawn`, `http` and `http-long` scenarios, PTY runs. | Whether a prompt sent during a stream is held on desktop; runs longer than about 13 s. |
| 3 | Mod-initiated EnterWorktree, also in auto mode | Went through with no permission dialog in auto and manual mode; the mod's `vcs.isolate` hook answered with its own copy. | Probe mod `enter` scenarios, PTY runs. | Manual permission mode on desktop. |
| 4 | Following a session into a worktree; resume | `claude --worktree NAME --resume ID` reopened in the copy (`vcs.isolate` asked again, copy reused); `claude --continue` reopened in the original folder. A dirty copy asks keep/remove on exit; a clean one is released. | PTY runs. | Resume on desktop. |
| 5 | Delivering and running the daemon binary | A plugin's `bin/` is on the Bash tool's PATH but not on `$.process.run`'s; a copy into the plugin data folder ran after restoring its exec bit (`$.fs.copy` drops it); a detached child outlived Claude Code. | Probe mod `env` and `bin-bash` scenarios, PTY runs. | Marketplace install. |
| 6 | Does `gix` cover pack, ingest, worktree, status | Status matched `git status` (modified, deleted, added, untracked) on a clone of a mid-sized repo, in about 60 ms; the spike wrote packs for 20, 200 and 2000 commits next to git's. | gix-spike, `cmp.sh` (the saved outputs are identical). | Ingest and worktree checkout results were not kept; delta quality against git's packs; very large repos. |
**On the desktop app (Phase 0).** The probe mod was installed at user
scope and typed by hand into a Code session of the desktop app (same day,
same version, real model, one Mac). Slash commands had to be typed there:
a `/probe` line sent from another session arrived as ordinary text.

- **Probe 1:** the pane is placed as a docked tab and its chat field takes
  typed text.
- **Probe 2:** the spawned child and the `$.http` stream over a Unix socket
  both opened and stopped. No prompt was sent while one ran.
- **Probe 3:** the mod's EnterWorktree call went through with no dialog.
  Claude's tools, `cwd` and `root` moved to the copy. The engine repeats the
  `branch` the mod's `vcs.isolate` answer gives without checking it, so the
  mod must report the real one.
- **Probe 4:** the app does not follow all the way. The person's own `!`
  shell stays in the original checkout until they `cd` themselves, and the
  Changes panel still read "main → working tree". So the guest mod tells the
  guest to `cd` into the worktree after the move. Whether the Changes panel
  follows a copy made on a real branch was not tested.
- **Probe 5:** `$.process` works on desktop. On this Mac the app had the
  login shell's full PATH. A plugin's `bin/` is still not on it, and
  `$.fs.copy` still drops the exec bit.

**Phase 2 results** (Claude Code 2.1.353, terminal, mock Messages API; §13
lists the tests): a host shares by `/coroh share`, lets a guest in by the
pairing code typed into the pane, chats both ways, forwards a guest's line
into their own prompt box and sends it with Enter, kicks, unlocks and
stops; `/clear` ends the room; a mod hot reload keeps the room and resumes
capture with nothing sent twice; a prompt entered while a turn runs is
captured once; a guest's own Claude reads the session only
through the three tools, which exist only while it is in the room. No chat
line or pairing code reached any model request except the one line the
host forwarded. Not verified: anything on the desktop app
([docs/phase2-desktop-checklist.md](docs/phase2-desktop-checklist.md)), a
real download (no release has been made: the release workflow has never
run), a marketplace install, and real relays (every test runs on loopback
without one).

**Phase 3 results** (Claude Code 2.1.353, macOS, terminal, mock Messages
API; §13 lists the tests). Built:

- **Host.** Two levels, `commits` and `uncommitted`, on from the share
  (at first the host turned each on in two steps; dropped by the owner's
  simplification, §3), narrowed by `/coroh code` or the pane's two
  switches; the daemons of admitted guests in the same repository are
  served over SYNC streams (§7, §10). What a repository's state refuses
  (`filters`, `sparse`, `unmerged`) comes back by itself when it clears.
  Turning a switch back on and allowing a full copy need the share's grant
  key, held in the mod's memory, which the plan did not have: a mod reload
  loses it, after which code can be turned off but not on in that room.
- **Guest.** Three tools, `code_changes`, `code_diff` and `code_fetch`, and a
  Code section in the pane; a fetch stores the host's commits under a
  private ref and merges nothing. The guest's daemon shows the host which
  commits it has at join, and the tools appear once the host has answered
  that it is the same repository.
- **Guest worktree.** `/coroh worktree` moves the session into a coroh-made
  worktree on branch `coroh/<room8>`; `leave` goes back; `discard` removes
  it, two steps. Quitting inside it releases an untouched copy and keeps one
  with work. This is stricter than the plan in one place: the quit dialog's
  Remove does not discard work (§10). Ignored files do not count as work and
  go with a released copy, as with `git worktree remove`.
- **Where the code departs from the plan:** the grant key; three more bounds
  (tree entry names at most 1024 bytes at ingest, the fetch summary's 32 MiB
  of name and path bytes, and 1 GiB of kept packs per room join on the guest);
  a fetch summary that counts from an earlier unread fetch's base; the
  `same_repo` feed event; the quit dialog's Remove; the
  engine's refusal to remove a mod's copy after a resume. A guest in a
  different repository joins instead of being refused.
- **Deferred** at first and built later (results after Phase 4): offering
  work back to the host (protocol v11) and the guest with no folder.

Not verified: the desktop app (the Code section, the switches, the move, the
cd notice, the Changes panel, quit dialogs), Linux, a relayed or slow link,
the 512 MiB and 1 GiB limits at real size (tests lower them), and the engine's
`$.session.repo()` for a session in a subfolder of a repository or in a plain
folder inside an outer one. The checklist for the manual part is
[docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md).

**Phase 4 results** (macOS, terminal, mock Messages API, loopback iroh with
no relay; §13 lists the tests). Built:

- **Host.** `/coroh forward <port>`, two person-only runs (the first answers
  a display-only consent, built from `GET /v1/forward/preview`, naming the
  loopback address that answered and how many guests are in; the second,
  one second to five minutes later, in the same room, for the same port,
  with the preview unchanged, posts the share with the share's widening
  key); `/coroh forward off [<port>]` from any origin; bare
  `/coroh forward` lists. The pane has a "Ports" section (per port: the
  address in use, whether something listens, connections, bytes each way, a
  Stop button with key `port-stop:<port>`), a standing exposure line, and an
  activity line per guest and port at most once a minute. Ports are added by
  command only.
- **Guest.** A "Ports" section lists what the host offers. Nothing listens
  until the guest person presses Open (key `port-open:<port>`), which names
  the local port it will take or says "another port". An open port shows
  two links (the named one first, the plain one second), a Copy button each,
  connections and bytes, and Close (key `port-close:<port>`). The guest's
  Claude gets no tool, no appended row and no host text from any of it.
- **Where the code departs from the plan** (each is in the code and its
  tests; the plan's text is `docs/co-clauding-plan.md` and the Phase 4
  review that followed it):
  - `SEND_WINDOW` (10 MiB, `coroh-net`) and `FrameSender::send_within`
    (a deadline on progress, not on the whole frame): the plan set the two
    receive windows only.
  - `FWD_INSTANCES_PER_GUEST = 4`: at most four endpoint instances of one
    identity hold forward streams at once; a fifth gets `FWD_BUSY`. It
    bounds what the host buffers toward one identity, since the send window
    is per connection.
  - Address-family pinning: a share keeps to the loopback family that
    answered the person's consent. A server that later comes up on the other
    family is never reached, and once the shown one is gone the port shows
    `listening: false` until it is stopped and shared again.
  - Forget on `Bye` in `CoClaude` rooms: a polite leave ends the admission,
    but only once no other instance of the identity is still joined. Joining
    again asks the host, and the code grant is given again only on that
    admit. This changes Phase 2 and 3 behaviour (a returning guest used to
    skip approval), made so that the host person's press can be told from a
    silent rejoin. A dropped connection still keeps the admission. Accepted
    effect: after a guest daemon crashes or is killed, the host keeps the
    dead instance in its joined set until the QUIC idle timeout (about
    30 s), so a rejoin in that window is let straight in (no press, so
    `can_open_ports` false), and a polite leave then is not the last
    instance's and keeps the admission too. The guest's fixed line says to
    wait a minute before leaving and joining again.
  - The Pending gate and `can_open_ports`: a guest daemon may open a port
    only if its join was made with a join key and the host asked it to wait
    (the host person's press); a join the host let in at once gets 403
    `rejoin` and may only close ports.
  - The open contract: `POST /v1/forward/open` carries `local`, the number
    the button named (null for "another port"). The daemon takes the host's
    number only when `local` names it and it is still free on both families,
    else 409 `changed` with the fresh `local` and nothing bound; the mod
    redraws the button and waits for a new press. A button that said
    "another port" never gets the host's number.
  - `DONE_IDLE` (60 s): once a local client has finished sending, a host
    that stays silent longer than that is cut, so a host that answers and
    never finishes holds no slot. A client that half-closes and then waits
    more than 60 s for the first byte is cut too.
  - Probes of the guest's own servers: to name the number a button will
    take, the guest daemon connects to `127.0.0.1:P` and `[::1]:P` for each
    offered port and hangs up. They are bounded: one round at a time, at
    least `PREDICT_GAP` (2 s) apart, and only a `Ports` frame that changes
    the list, a close, or a state read when none ran for `REFRESH_EVERY`
    (10 s) asks for one; at most 8 ports, two connects each, per round. A
    host can therefore cause a bounded trickle of connection attempts to
    local servers of its guest's own, with nothing sent.
  - Retries: a host's `FWD_BUSY` or `FWD_RATE` is tried again three times
    (after 0.1, 0.25 and 0.5 s) within the open wait, each try taking a
    pacing token like the first.
  - Fourteen fixed reason codes for a failed connection (`refused`,
    `not_shared`, `busy`, `rate`, `revoked`, `bad_request`, `timeout`,
    `host_connect`, `other`, `connection`, `bad_answer`, `no_answer`,
    `paced`, `full`); a reset with code 0 after the open is an ordinary
    close. The pane says each in its own sentence; none carries host text.
  - Three environment variables are read in release builds, not only in
    tests: `COROH_FWD_OPEN_WAIT_MS` and `COROH_FWD_IDLE_MS` can only
    lower the open wait and the host's idle bound, and `COROH_FWD_NO_V6=1`
    makes the guest daemon bind `127.0.0.1` alone. A process that can set
    the daemon's environment can already do more.
  - The local name, `<port>.<host8>.coroh.localhost`: `host8` is the first
    8 hex digits (32 bits) of the identity the host proved, never
    host-written text; it differs from the plan's `<room>`. It gives the
    host's app its own host name, so its own origin, in browsers that map
    `*.localhost` to loopback. It is **not** a cookie jar of its own: a page
    there can set a cookie with `Domain=coroh.localhost` that the other
    hosts' ports on the same machine receive, and 32 bits can collide. The
    plain link stays for Safari and tools. The guest's pane says "own
    origin", not "own cookies".
  - The exposure code is `ports`; the daemon's routes keep `forward`; the
    mod's pane, state and types say "ports".
  - The IPv6 family tests count only when `COROH_REQUIRE_IPV6` is set: on a
    machine without `::1` they skip, with a message, and CI does not set it,
    so a family case can pass by skipping there.
- **Done when** a guest opens a host's dev server in a browser over
  loopback iroh; stop, kick, leave and the lease each close it on both
  machines; the hostile-peer tests pass; no forwarded byte and no peer text
  reaches either model. The first is not shown yet (no browser or dev
  server was run; a Rust test server and a raw TCP client stand in), and
  the rest is shown on one Mac, on loopback.
- **Accepted risks** (the owner accepted the decisions that cause them):
  - **`POST /v1/admit` needs only the token** while ports or code are
    shared. The admit-time statement is the mitigation: the join
    dialog and the admitted notice name the ports (and the code) the guest
    gets, drawn from the latest `requests` event or `/v1/state`.
  - **A token holder can still open a port, once the host person admits
    it.** The guest's own Claude can read the daemon's token. With the token
    alone it can close ports, not open one (403 `join_key`). It can also
    leave politely, join again with a join key of its own (the daemon is
    the same binary), and then needs the host person to admit that join
    again; once the host does, it can press Open itself. The guest person's
    press is then replaced by the host person's admit. Closing this fully
    would need a guest-side secret that the guest's Claude cannot reach.
  - **The guest's feed is not protected from the host.** A host that
    alternates two port lists puts one `ports` event on the guest's feed per
    frame (only an identical list is dropped) and makes the daemon close and
    offer again. Probes stay bounded, as above. A host can flood chat the
    same way, so this is not a new class.
  - **Software on the guest's machine** (other processes, other users) can
    connect to an open port: loopback TCP has no peer credentials. The
    guest's Claude can reach an open port through Bash or a fetch like any
    local process; coroh cannot stop that and does not say otherwise.
  - **What the host's server sees and logs.** Guests' bytes reach the host's
    server, whose logs the host's Claude may read; what a guest's Claude
    fetches from a port is ordinary tool output from an untrusted server.
- **Not verified.** The desktop app (the Ports sections, the presses and
  whether the app's runs carry a person origin); Linux and musl (binding
  `[::1]` next to `127.0.0.1`, the port number after a cut, the whole Phase
  4 test set); a relayed or slow link (32 streams over a relay, the windows
  and the priority setting, a saturated forward next to chat; every test
  here runs on loopback); real browsers and dev servers (`*.localhost` in
  Safari and curl, Chrome, Firefox and Edge, Vite, Next, webpack-dev-server
  and Rails accepting the `coroh.localhost` Host header, websocket
  hot-reload across the idle bound, a no-keep-alive server under the
  guest's pacing); macOS prompts for the loopback listener and a
  wildcard-bound server on the guest keeping its number; a machine with
  several users; and the `SO_REUSEADDR` case with a real Node server, and
  on Linux (a Rust wildcard listener is tested on macOS). The hand steps are in
  [docs/phase4-desktop-checklist.md](docs/phase4-desktop-checklist.md).

**The guest with no folder, results** (macOS, terminal, mock Messages API,
loopback iroh with no relay; §13 lists the tests). Built after Phase 4; the
host's consent came with protocol v12:

- **coroh-git** (`src/clone.rs`): where the copy goes and the checks on that
  place, the staging folder, the per-room lock, a `.git` written by coroh,
  the withheld set, the sparse checkout and the atomic rename (§10).
- **Daemon** (`daemon/clone_guest.rs`, `daemon/http/sync.rs`): `POST
  /v1/sync/clone` (a dry run, then the real one), `GET /v1/sync/clone?wait=`,
  `POST /v1/sync/clone/cancel`, a `clone` feed event and `code.clone` in the
  state. A clone is a job of its own in its own slot; a fetch during one
  answers `clone_running`. When the host answers `not_same` the job waits in
  phase `asking_host` for up to two minutes (`COROH_COPY_ASK_MS`), asking
  again every 2 s, and then fails `not_same`; a person's Refuse ends it at the
  next ask as `copy_denied`, and so does a retry within three minutes. Stop on
  an allowed copy ends one being made as `revoked`; cancelling works throughout, and no pack byte moves before
  the host allows it.
- **Mod** (`hooks/clone.ts`): `/coroh clone` (two person-only runs, one
  second to five minutes apart, waiting at most 15 s for the job) and
  `/coroh clone cancel` (any origin); the host gets a toast of fixed words and
  its pane opened again without the focus, and who asked in
  a box in the pane, with `Allow a full copy` and `Refuse`; the guest's pane draws the copy's line,
  its `cd` command and a "Copy cd command" button.
- **Where the code departs from the plan:** a daemon path is accepted when it
  names the same folder as the one the mod derived (the daemon canonicalises
  the data folder's parent, which on macOS adds `/private`), not only when
  the strings are equal; one withheld file is told in the singular; the
  pane's clone lines are drawn while joined whatever the grant, so a revoke
  does not hide a finished copy; a finished job whose object count is
  missing (the copy was already there) is answered as already made; a wait
  that gets no answer is answered as still running.
- **Not verified.** Everything in a real engine session opened in the copy
  (no engine was started there), the desktop app, Linux and case-sensitive
  file systems, real git versions other than the local one, the caps at real
  size, a slow or relayed link. The hand steps are in
  [docs/phase5-desktop-checklist.md](docs/phase5-desktop-checklist.md).

**Offering work back, results** (macOS, terminal, mock Messages API,
loopback iroh with no relay; §13 lists the tests). Built after the guest
with no folder, over protocol v11 (§7), with the decisions of
[the plan](docs/co-clauding-plan.md#offering-work-back-built-protocol-v11);
the switch each side first had, with its two presses and its key, was
removed with protocol v12:

- **Wire** (`coroh-proto/src/offer.rs`, `coroh-net`): the five frames,
  `PushHead`, the caps, the PUSH stream kind and its reset codes,
  `MAX_BIDI_STREAMS` 41.
- **Room** (`coroh-room`): whether offers are open (`AcceptOffers`, only in a
  room that admits every guest; a join code ends it), the table of offers
  with its numbers, caps and rate, the take state machine, and every end
  path (leave, kick, withdraw, offers closed, room end) dropping open offers
  and keeping taken ones.
- **Git** (`coroh-git`): `Repo::offer_plan` on the guest (read-only: what
  an offer would send, its commit and object counts, the project-setting
  paths it changes, the refusals), the quarantined ingest on the host with
  the commit count it carried, and `set_offer_ref` / `delete_offer_ref`
  for the one ref a take writes.
- **Host** (`host/push.rs`, `daemon/offer_host.rs`, `daemon/http/offer.rs`):
  the PUSH server, which decides before it reads a byte; a take as a job of
  its own; the `<coroh-offer>` frames. `daemon/host_role.rs` opens and
  closes offers where it applies the code grant.
- **Guest** (`daemon/offer_guest.rs`): offers from the join's repository, or
  from this room's copy when the join has none, a shallow or partial one, or
  one that is not the host's; the fetch of the host's commits an offer needs first (commits
  only; the offer waits at most 4 minutes for it, and the fetch may go on
  after that); the push on `Take`.
- **Mod** (`hooks/offers.ts` on the host, `hooks/guestoffer.ts` on the
  guest): `/coroh take` and `/coroh offer` (bare, they list) with their
  one-shot forms, the tools, registered only while they can work: the
  host's (`offers_list`, `offer_take`, `offer_drop`) while it hosts and
  offers are open, so from the share on; the guest's (`code_offer`,
  `code_offer_status`) while it is joined, the host takes offers and there
  is something to offer from (the same repository, or a finished copy of
  this room). One appended row per room on each side, and the pane's Offers
  and Offer sections (lists with keyed Buttons, no switch). The host's
  standing `shared` line says guests may offer commits.
- **Where the code departs from the plan:** the host counts a take's
  commits again in quarantine, the way the guest counted them (the commits
  from the tip not under the base, through the host's objects; a root
  commit among them is `unrelated`), and keeps it only at exactly the
  offered count (`mismatch` otherwise); a tip the host's repository
  already has is `have_it`, nothing copied, and offering a tip this guest's
  host already took is `already_taken`; the guest's
  answers and pane give a count of the project-setting paths an offer
  changes, not their list; after the host's
  code sharing goes off (or the room ends) the engine keeps the tool list a
  thread was already sent (§12), so the guest's Claude may still call
  `code_offer` in that thread: the engine refuses the call ("No such tool
  available") and nothing is offered, and a new thread (`/clear`) lists no
  offer tool. `e2e_offer.rs` asserts that rather than the plan's "the next
  request no longer lists `code_offer`". With no commit given, the offer
  is of the HEAD of the checkout the session works in: the session's
  folder picks the main checkout or one of the repository's own linked
  worktrees (`Repo::checkout_of`), and a folder in neither is
  `other_folder` (a commit must be named). Only a commit on a branch (HEAD or a local branch,
  at or under its tip) is offered: a stash or a commit no branch holds is
  `not_on_branch`. A take's ref counts as kept only once the room, asked
  after the ref is written, still had that offer being taken; otherwise
  (withdrawn, dropped, offers closed, ended or cancelled meanwhile) the ref
  is deleted again. A take of an offer already taken answers that take
  again (its frame read once more). An offer the guest could not build
  and one the host never answers (60 s) are `withdrawn` with a code,
  not left open. Offer lists run oldest first everywhere (the pane, the
  list frame, `/coroh take`, `code_offer_status`), as the transcript does.
  The guest's tools stay at least 5 s once registered when only the host
  closes offers, so a host flipping code sharing cannot churn the guest's
  tool list.
- **Not verified.** The desktop app (the Offers and Offer sections, the
  tools appearing, the scroll position with the new
  sections), offering from this room's copy end to end with a real engine
  session in the copy (`a_guest_offers_from_coroh_s_copy` covers the two
  daemons and `open_copy_opens_only_this_rooms_copy` the copy itself),
  Linux, a relayed or slow link, and the 256 MiB, 200,000-object
  and 1 GiB caps at real size (tests lower them). The hand steps are steps
  11 to 14 of
  [docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md).

## 10. Security

- **Four consents, and no others.** Admission is where trust is decided, so
  within one repository nothing more is asked in either direction. What a
  person still has to say yes to:
  1. **Admit** (host): each guest, by their pairing code. It gives the
     conversation since the share and, in the same repository, the code
     shared, and lets the guest offer commits.
  2. **A full copy** (host): for one guest who is not in this repository
     (`/coroh code allow <name>` twice, or two presses).
  3. **Receiving a copy** (guest): `/coroh clone`, twice, since it writes a
     new folder on the guest's machine.
  4. **Ports** (both ends): the host shares each port in two steps, the
     guest opens each one with a press.
  (`/coroh install`, `/coroh trust` and `/coroh worktree discard` ask about
  this machine's own binary and files, not about another person.)
- **Admission is the boundary.** Being admitted means being trusted to read
  (plan decision "Trust"). Approval, signed identities, kick and lock are
  the controls (§6). Rooms the mod opens are approval rooms only.
- **The ticket is not a secret** in an approval room: holding it only lets
  you ask. `/coroh share` puts the whole `/coroh join` line on the clipboard
  and says so; its answer does not hold the ticket. The pane draws the line
  (cut in its middle, whole in the Room view) with a button that copies it
  again. A guest's typed
  `/coroh join <ticket>` does reach the guest's own model (§12). In a
  join-code room (`coroh host --join-code`) the code is the secret, and it
  rotates on every kick.
- **Pairing codes and chat never enter a transcript.** Whatever is typed
  after `/coroh` reaches the model (§12), so codes and chat are typed only
  into the panes' inputs; `/coroh say` refuses. The host's mod never holds
  the code (the daemon's notice about a wrong one, which repeats it, is
  dropped); a guest's holds it in `$.state` and draws it in its own pane
  only, never in a toast, notification, status line, band row, answer or
  row. Command answers are fixed
  sentences plus host-owned values (counts, the local daemon's
  own error text, the binary's path), never peer text.
- **Person-only verbs.** `share`, `join`, `trust`, `install`, `unlock`
  and `code` run only from the person's own Enter or their Remote Control
  (origin `composer` or `bridge`); from a channel, a peer session, a
  schedule, the SDK or another plugin they answer a fixed refusal and
  change nothing. `lock`, `stop`, `kick`, `code off`, `code uncommitted
  off` and `code deny <name>` only narrow or end a room and run from any
  origin. `/coroh code on`, `code uncommitted on` and the pane's two
  switches are one step each: they undo what the person turned off. A full
  copy takes two: `/coroh code allow <name>` twice, or two presses of that
  guest's Button. The first only says what it gives; the second counts from
  one second to five minutes after it, for the same guest in the same room
  (sooner, it was not read and starts over), and any other `/coroh` verb
  and every room boundary drops it. No answer repeats the guest's name.
- **What a join request shows, and where.** The name of whoever asks is
  drawn in the dialog, the band and the pane, by Text alone; no control's
  key, label or property holds it. The toast, the notification (at most one
  in 30 seconds) and the status row are fixed words. Other mods that hook
  the drawing of those surfaces can read the name, as they can the pane.
- Peer text is untrusted everywhere it is shown: the room sanitizes names
  and lines, the CLI strips control characters before printing, guests
  verify every signed line, and the pane is never sent to a model. The
  pane gives peer text to Text elements only, never to a Markdown, Link,
  Code or image element: those can open a link on a click or fetch what the
  text names. A reply someone opened is plain text, its fenced blocks dim
  and monospaced, and no other markup in it is read. How much
  a peer can make the pane draw is bounded, since the engine refuses a Pane
  of more than 20,000 elements (and draws only its first 100,000
  characters): a prompt is cut to 12 lines, an open reply to 40 lines and
  4,000 characters in at most 24 pieces, and the timeline to its newest 200
  items and 60,000 characters (`plugin/coroh/hooks/timeline.tsx`).
  Not verified: the desktop app. The panes' layout and the band were
  checked through the test kit's tree for the desktop surface and on a real
  terminal only; whether `$.ui.scroll` moves the desktop pane to its end is unverified (the kit
  has no scroll beneath the plugins).
- **The daemon socket: same-uid socket trust plus the token.** Its
  directory is 0700 (checked with `lstat`: a real directory, ours, mode
  exactly 0700), the socket and info file are 0600, and the daemon drops
  connections from other uids. The token (32 random bytes, required on
  every request, compared in constant time) stops a blind request, such as
  a `curl --unix-socket` the host's own Claude might run; it does not stop
  a same-uid process that first reads the info file, where the token is
  kept so `daemon start` can hand it to a reloaded mod. The token and the
  ticket are never kept in the mod's `$.state`.
- **Other mods are in the same trust domain.** An installed mod that hooks
  `http.fetch` can read and rewrite the coroh mod's daemon traffic (token
  included), as it can any mod's; coroh does not try to defend against
  another mod the person installed.
- **Exposure changes are always announced, and stay on record.** Every
  change that lets guests read more puts a feed notice marked
  `exposure: true` with a `code`, and stands in `GET /v1/state`'s
  `exposure` list (one entry per code), so a feed reset or a mod reload
  can't lose it. Only faults (capture stopped, rows not shared) stay pinned
  in the pane; these standing sentences are in the Room view, under Details,
  `What is shared`, and what letting someone in gives is said where the host
  acts on it (the empty room, the join dialog): `shared` ("sharing this session: anyone you admit can read
  this conversation from this point on, including the rest of a turn that
  is running now", until the room ends; while code is shared it goes on
  ", copy the commits your checkout is on, and offer you commits" and, while
  uncommitted changes are, ", and read your uncommitted changes, including
  new files that .gitignore does not exclude; they are not checked for
  secrets", and it is replaced as the grant changes), `admitted` ("a guest
  was let in: they can read this conversation since you started sharing",
  until the room ends; "..., and the code you share" when code was shared
  at the admit), `unlocked` (until the room is locked again) and `copy`
  ("a guest outside this repository may take a full copy of it", while any
  guest is allowed one). The `shared` line says "anyone you admit" for code
  too: it claims more than a guest outside the repository gets, never less.
  Reads of uncommitted work also put up a plain activity notice, at most
  once a minute per guest. A guest admitted later reads the backlog since the share
  point, so no consent text says "from now on".
- **Sharing during a running turn is allowed, and shares the rest of that
  turn**: its later replies and its end are captured, because
  sharing is "from the share point on". The `shared` notice says so.
- **What leaves a session is an allow-list, and it fails closed**
  ([plugin/coroh/hooks/capture.ts](plugin/coroh/hooks/capture.ts), one
  file, reviewed alone). It is the same for the host from the share on and
  for a guest from the moment they are let in; a guest's rows go to the host
  and to every other guest, and the join answer says so. Capture takes the row **as stored, after the rest
  of the hook chain** (`next(e)` first), so a mod further down that masks a
  row masks it for guests too, and a row refused or failed is never sent.
  Only the person's own prompt (door `prompt`, origin `composer` or
  `bridge`, not `isMeta`) and the main loop's response (door `response`,
  origin `model`: its text) make wire rows, and the end of a main-loop
  turn (`turn.complete`) makes one more: the first 3 lines of its answer
  (fenced code and heading marks left out),
  at most 280 characters, cut after they were redacted, or no text when the
  turn posted a note. A note is the text this session's Claude passes to
  `note`, redacted, then cut to 6 lines and 400 characters. Every other door (`command`, so a typed `/coroh …` line
  and its answer, `queue`, `delivery`, `attachment`, `hook-context`,
  `compaction`, `note`, `notice`, `tool-message`), every other origin,
  every `isMeta` row and every subagent row make none; thinking and media
  blocks are dropped. Capture starts at the share point: armed after the
  newest row's id is read as the anchor and before the share is opened, it
  never reads existing rows for sending (the `/coroh share` command row
  itself lands after that point, so only the door keeps it out). After a
  reload it backfills from the daemon's `last_row`, else the anchor,
  through `$.session.messages({ after })`; those rows carry no door or
  origin, so only assistant rows are backfilled. With neither, or when the
  read is denied, it restarts at the newest row and backfills nothing: rows
  may be lost, none from before the share can leak. A guest's share point is
  their admission. The mod does nothing outside a room.
- **Capture health is shown.** Rows that do not reach the others (an id that
  is not a uuid, a row the daemon refused, a batch dropped on a 4xx, rows
  held when a 401 stopped capture, rows over the queue's cap) are counted
  in the pane, and while capture has stopped in an open room a standing
  line and the status row say so, on the host and on a guest.
- **What a tool answered never leaves its machine, and no tool call is a
  row.** What leaves of a call is state, replaced by the next response's
  (`doingOf`): a verb of a closed list and, for the tools that read or
  change one file, its path, relative to the project root or the name alone
  outside it, passed through redaction (left out when that fails). Never a
  command, a pattern, an address or a tool's name. There
  is no switch for it. Capture reads no answer from the transcript and
  never hooks the door `tool-result`: a hook that may run there marks every
  tool result of every session `screened_by_plugin`, and hooks can't be
  added or removed after `session.start`.
- **Redaction has limits.** Every text passes `$.session.redact` in pieces
  of at most 100,000 characters before it is posted; a piece that rejects
  withholds the whole row ("[withheld: could not be checked for secrets]").
  It is lexical and best effort, masks credentials only, and works piece
  by piece (a secret with no whitespace across a piece boundary could be
  split).
- **Forward to Claude passes the daemon's frame untouched and never
  submits.** The only path from a guest's words to the host's Claude is the
  host pressing `→ Claude` beside a line: the mod fetches
  `GET /v1/chat/framed` and puts that text in the host's own prompt box
  with `$.prompt.fill`, byte for byte, and calls nothing that submits; the
  host reads it and presses Enter. A guest can never reach the host's
  Claude or shell. A guest reaches the host's repository only once
  admitted, only to read, and only through the host's daemon, which decides
  what is served.
- **Code sharing, host side** (`crates/coroh-cli/src/daemon/sync_host.rs`,
  `crates/coroh-git`). The repository is fixed at share: `repo_root` (the
  engine's own repository for the session) is opened exactly, never by an
  upward search and never through `GIT_*` variables, so a session in a
  plain folder inside a home-directory repository shares nothing;
  `work_tree` can only pick one of that repository's own linked worktrees.
  No later route takes a folder. The share turns on every level the
  repository allows, and only in an approval room with no join code and an
  empty allow list, so the grant follows admission: a new identity always
  needs the host's press, a guest the host already let in
  can come back unless kicked or the room is locked, and locking does not
  stop serving guests already in. Before reading one request byte the
  daemon checks that the peer is an admitted guest and the grant is not
  empty, that the guest (any of its instances) has no other SYNC stream
  open, then the guest's rate; it re-checks that the grant covers the op
  before answering and while writing, and narrowing it resets the stream
  (`SYNC_REVOKED`) and interrupts the read in progress. For each op it then
  checks what that guest is: `same` (its `Info` named a commit with history
  in common with HEAD; one that is only in the object store, as after
  fetching another project's remote, does not count), `copy` (the host allowed it a full copy) or neither,
  which is `not_same` and gets no id, path or byte. The answer is kept per
  identity for the room. Ops the grant does
  not cover never reach the repository. No path a guest sends is joined to
  a folder or opened: `Status` takes no argument, and `Diff.path` is only
  compared byte for byte with the host's own list of changed paths (status
  honours ignore rules, records links without following them, skips nested
  repositories, and leaves out the repository's own git dir when it sits
  in the working tree under another name, as with `--separate-git-dir`),
  so `..`, absolute paths and ignored files are simply not in it.
  Working-tree files are read without following links; a diff compares
  files of at most 8 MiB a side and reads at most 64 MiB in all. `Status`
  and `Diff` answers are cached for 2 s per HEAD and index, and at most
  two not in the cache are made at once per room (else `busy`). `Status`,
  `Diff` and `Info` write nothing to the repository. `Fetch` writes only
  for a snapshot (asked for, both levels on, something uncommitted): its
  blobs, trees and one commit on HEAD, and `refs/coroh/<room>/wip`, after a
  ledger entry in `<git common dir>/coroh/rooms/`; the snapshot and its ref
  are serialized per repository, and room end (or the next share's sweep
  after a crash) deletes the ref, also when the repository has become
  unavailable since (the sweep runs before a share's checks). HEAD, the index and the person's
  branches never change. Haves only shrink a pack (unknown ids, blobs and
  trees are ignored; a commit outside HEAD's history reveals only that it
  exists here). At most two packs build at once per room, each holding
  its slot until its last byte was sent or the transfer cut; a build runs
  off the runtime behind a channel bounded in bytes whose drop interrupts
  it, so revoke, kick, stop, the lease, a guest stalled 30 s, and a guest
  taking the pack slower than 16 KiB a second (after 30 s of waiting on
  it) each stop it at once. Diffs are not redacted and nothing is checked for
  secrets; the standing `shared` line says so.
- **The full copy.** `POST /v1/sync/copy { identity, allow }` allows one
  guest, by identity, what a guest in the repository gets, whose `Info`
  named nothing related to the host's HEAD or who has no repository. Taking
  it back resets what is being answered to that guest then, a running copy
  included (`SYNC_REVOKED`; an unmodified guest keeps nothing of it; a modified client keeps
  the bytes already sent), and makes it
  `not_same` again; kicking the guest closes its connection. After that it stays refused for the room even if it names a commit, until
  the host allows it. A guest who leaves politely and comes back keeps an
  allowance; the Code section lists it, with its Stop, whether or not the
  guest is there. Each `/coroh clone` from a guest that is not allowed asks
  the host in the pane; after a `Refuse`, further asks from that guest do
  not reach the pane for three minutes, and are answered `copy_denied`.
- **The grant key.** Turning a switch back on and allowing a full copy need,
  besides the token, the share's grant key: 32
  random bytes the mod makes at `/coroh share`, sends in `POST /v1/share`
  and holds in memory only (never `$.state`, the info file, an answer or a
  log). So a same-uid process that reads the info file (the host's own
  Claude, through Bash, included) can turn levels off, and admit guests
  (the socket trust above), but not undo a narrowing or allow a copy; it cannot point
  the grant at another folder either. A mod reload loses the key: in that
  room code sharing can be turned off but not back on, and no copy allowed
  (the mod says so; a new share makes a new key). A same-uid process that can read the mod's or
  the daemon's memory, or type into the person's terminal, is beyond
  this.
- **What the simplified model trusts.** Said plainly, since nothing in the
  UI asks about it:
  - **Admission is the only real gate.** Whoever the host lets in gets the
    conversation, the commits and the uncommitted changes, if they are in
    the repository. There is no later moment where the host is asked.
  - **"In the same repository" means knowing one commit id.** The host's
    daemon asks for ids and checks that one of them is a commit with history
    in common with its HEAD (it is in HEAD's history, or shares a root commit
    with it); it cannot check that the guest has the commit. Any such id will
    do: a public upstream's first commit, one seen earlier, one that appears
    in the conversation the guest was just let in to read. A guest running a
    modified client who knows one is treated as `same` and can copy the
    whole history of the host's HEAD and read the uncommitted changes with
    no consent asked. Forks, and anything else that shares a root commit,
    count as the same repository too. A checkout on a branch with a history
    of its own (an orphan branch, `gh-pages` say) counts as another
    repository, on either side: that guest needs a full copy allowed.
  - **A shallow or partial clone of the host's repository is `same` too.**
    It names the commits it has and may read the uncommitted changes; it
    cannot fetch or offer (`shallow`, `partial`), but may make a copy with
    `/coroh clone` and offer from that.
  - **So the full-copy consent is not a defence against an admitted
    adversary.** It guards against honest mistakes (the wrong folder, no
    folder) and against a guest who has never seen an id of that
    repository. Do not admit someone you would not hand the repository.
  - **Uncommitted changes are shared by default** with those guests, new
    files that no ignore rule excludes included, and nothing checks them for
    secrets.
  - **`Info` is an oracle** for "is commit X related to the host's HEAD":
    for admitted guests only, 73 ids a request, at the SYNC rate limits. A
    refusal carries no id, and the host's HEAD id is not broadcast, so a
    guest is not handed the proof.
  - **What does not rest on it.** A room anyone can enter without the host's
    press shares no code at all. The guest's daemon decides for itself, from
    the ids in the host's answer, what goes into its own repository. That
    check is weaker than it was: the guest names its own ids first, so a
    modified host can echo one back and pass it. What such a host gains is
    one quarantined, capped pack under `refs/coroh/<room>/host`, nothing
    else. Not tested against a hostile host. Every
    byte cap, the quarantine, the withheld files and the rule that coroh
    writes only refs it names and their packs hold for `same` and `copy`
    alike.
- **Code sharing, guest side: the fetch**
  (`crates/coroh-cli/src/daemon/fetch_guest.rs`, `crates/coroh-git`). The
  guest's repository is the one its join named, opened exactly, with the
  stale-ref sweep first; shallow and partial clones are refused. Before
  any pack is asked for, the guest asks the host `Info`, naming commits of
  its own, and needs history in common with the host's answer
  (`Repo::related`), so a folder
  that is another repository is told so and never receives a byte of the
  host's objects. A fetch is a job of its own (it outlives the client that
  asked), one at a time; its pack goes through coroh-git's ingest
  (quarantine folder, a 512 MiB byte cap, a wall clock, free disk, a full
  walk that refuses a missing object, an unreferenced one, a bad name
  (including one over 1024 bytes, which no file system takes), mode or
  tree, a special `.gitmodules`, a depth over 1024). The packs one room's
  fetches keep are counted together, up to 1 GiB (an accepted pack stays
  on disk even once a later tip leaves it unreachable, until `git gc`):
  past it a pack, and then a start, answers `room_limit`. The pack's
  own header must claim the count the host's answer did, and the pack is
  kept only when the stream finished cleanly: any reset, timeout, cancel,
  kick or room end after the header deletes the quarantine and moves no
  ref. Refs are `refs/coroh/<room>/host` and, for the uncommitted
  snapshot, `refs/coroh/<room>/host-wip`, written only by coroh-git's
  builder, the ledger entry before `host-wip`; room end deletes
  `host-wip`. Nothing is merged or checked out. What a model sees is one
  daemon-built block: ref names, ids, a count, cleaned subjects and paths,
  and a warning naming changed project settings (`.claude/`, `.mcp.json`,
  `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.gitmodules`, `.gitattributes`,
  `.env…` at any depth; one table, `summary::is_project_setting`, shared with
  the clone's withheld set), since
  those act on the session only once merged or checked out. The summary
  behind it is bounded in commits, tree entries and bytes of names and
  paths (32 MiB; no path past 4096 bytes is built), since a small pack can
  name one tree from many paths; when it stops early the block says to
  look at project settings before merging. A finished fetch whose block
  was never handed out (the tool's wait ended, a reload) passes its base
  on: the next fetch counts and warns from there, and says so. Two guest
  sessions of one room in one repository share `host-wip` and its ledger
  entry; one leaving removes the other's ref (accepted; the next fetch
  sets it again). On the guest's worktree: a release also counts commits
  kept beyond HEAD (the recorded branch, the copy's private refs); a copy
  is held by the Claude Code process working in it (`--pid`, `coroh
  workspace hold`), and one held by another live process is not entered
  and not released, discard included; `add` writes its record first and
  an unfinished one is cleared later; mutating one-shots take a per-copy
  lock. While a clone runs a fetch answers `clone_running`, and while a
  fetch runs a clone answers `fetch_running`; the two never share the slot.
- **The guest's worktree** (`plugin/coroh/hooks/workspace.ts`, the
  one-shot `coroh workspace add`). `/coroh worktree` is person-only and
  needs a joined room and a repository; no grant. It arms the mod's
  `vcs.isolate` hook for one `EnterWorktree` call of its own (cleared in a
  `finally`). The hook, registered in `register()`, passes every other ask
  on with `next(e)` before reading anything (not armed, a subagent's ask,
  another name), so a session that is not moving cannot tell it exists.
  An armed ask from a folder outside the repository the join named (kept
  in `$.state`, so a reload between join and move keeps the guard), or
  outside the linked worktree of it the session runs in, is refused rather
  than passed on, since `next` would make the engine's own worktree under
  coroh's name wherever a shell `cd` had gone. The one-shot makes branch
  `coroh/<room8>` at the HEAD of the asking folder (a linked worktree's
  own HEAD for a session in one) and a linked worktree under the plugin's
  data folder; nothing of the host's is checked out. The engine keeps the
  session id, raises no `session.end` and keeps the mod loaded, so the room
  and its tools carry on (`e2e_code.rs`). In a session that runs in a
  linked worktree, `$.session.repo().root` is the main checkout, which is
  what the join names and the daemon opens. The one-shot refuses a base
  repository that is a coroh clone (`clone_base`, answered as
  `WT_CLONE_BASE`): its worktree would be a full checkout, the withheld
  files included, with the session moved into it.
- **Leaving, quitting and discarding the guest's worktree** (C9b, the
  same file; the one-shots `coroh workspace status`, `release`, `add
  --existing`, `sweep`). `vcs.status` and `vcs.release` are registered with
  `{ vcs: 'coroh' }`, so they hear only copies the mod answered; each
  passes on for a name that is not `coroh-<8 hex>`, an agent's ask, no data
  folder or no trusted binary (the engine then keeps a mod's copy), and
  calls the one-shot with arguments derived from the data folder and the
  name only, run from the data folder, within the exit budget (an installed
  binary verified once per load is reused at exit; the large-copy test in
  `tests/workspace.rs` measures status plus release well under 1.5 s).
  Release decides clean from the copy's actual HEAD and status, and from the
  commits the copy keeps beyond HEAD (on the recorded branch once HEAD has
  left it, and on its private `refs/worktree/`, `refs/bisect/` and
  `refs/rewritten/`, which go with its registration); `status` counts all
  of them in `unpublished`, so the discard question and the quit dialog
  name them. A clean copy goes with its record and branch (to `trash/`,
  swept later), a copy with work is kept with a fixed reason. Ignored files
  are not work: a copy whose only new files are ignored is clean, and they
  are deleted with it, as `git worktree remove` does. One session works in
  a copy at a time: each one-shot gets `--pid` (the engine's `CLAUDE_PID`),
  the session that enters a copy holds it (`wt/<name>.hold`) until it
  leaves (`coroh workspace hold --drop`) or its process ends, and while
  another live process holds it the move and a reopen are refused
  (`in_use`), the start names it as in use, and release keeps it with or
  without `--discard` (the engine leaves this to the mod for a mod's
  copies). `add` writes its record first, marked as being made, and
  `add`, `release` and `hold` run one at a time per copy (a `flock`, `busy`
  otherwise); an `add` stopped part way is finished if its marker was
  written, else cleared by the next `add` or `release` (the start runs
  one and says so): the folder, the registration for the derived path, and
  the branch only while it is still at the base with `add`'s one reflog
  line. `--discard` is passed only while
  the person's second `/coroh worktree discard` runs for that copy, so an
  `isDiscard` from anywhere else (the model's ExitWorktree `remove` with
  `discard_changes`, the quit dialog's Remove) keeps a copy with work and
  says how to discard it. This is stricter than the plan, which let the
  dialog's Remove discard: the dialog is the person's, but the same event
  also comes from the model's tool call, and the hook cannot tell them
  apart. Discard is person-only and two-step like `/coroh code` (1 s to
  5 min apart, what the copy holds unchanged, any other `/coroh` run in
  between drops the first step). `leave` (any origin) is ExitWorktree
  `keep`. Both find the copy from `$.session.cwd()` under `<data>/wt/`, not
  from mod state, so they work after a reload or a resume. The room's end
  moves nothing. An ask under a `coroh-<8 hex>` name that `/coroh worktree`
  did not arm (a launch's or resume's `--worktree`) is answered only with
  the copy the record names, through `add --existing`, which makes nothing
  and refuses a folder of another repository; else it passes on. After a
  hard kill, `--resume ID` alone is back in the copy and the engine will
  not remove it (it can't check a mod's copy it did not see made): discard
  says to restart with `--worktree NAME`, and quitting keeps it. At each
  start the mod names every copy it kept (a transcript line, never sent to
  a model), and runs the sweep when only trash is left or when
  `<data>/clone` holds a staging folder a stopped clone left. The
  real-engine runs are in `e2e_code.rs`.
- **The guest with no folder** (`crates/coroh-git/src/clone.rs`,
  `daemon/clone_guest.rs`, `plugin/coroh/hooks/clone.ts`). `/coroh clone`
  copies the host's committed code into a new repository of coroh's making;
  the session never moves and coroh never runs anything from the folder.
  - **Where.** `<data>/clone/coroh-<room8>`, derived only from the plugin's
    data folder and the checked room id; no argument and no peer text names
    a path. Every folder from the data folder down must be a real folder at
    its canonical path, and none from `<data>/clone` up to the root may hold
    a `.git` entry, else `clone_place`. Something already there that is not
    a copy coroh made for this room is never touched (`exists`). The copy is
    made in `<data>/clone/.making-coroh-<room8>-<16 hex>` under a per-room
    `flock` (`clone_busy` for a second maker) and renamed into place with
    `RENAME_NOREPLACE` only once whole, so a folder made meanwhile is not
    replaced. A staging folder left by a killed daemon is deleted, under its
    room's lock, by the next clone or `coroh workspace sweep`. coroh never
    changes, updates, lists or deletes a finished copy; a further `/coroh
    clone` reports it.
  - **What is in it.** The full history of the host's HEAD through the same
    SYNC pack and ingest walk as a fetch (512 MiB, the 1 GiB room budget it
    shares with fetches), never uncommitted work, on branch `coroh/<room8>`.
    `.git` is coroh's: its `config` is fixed text (no remote, include,
    filter, hooks path or fsmonitor; `symlinks=false`, sparse checkout on),
    there is no `hooks/` folder, and the repository is opened with its own
    configuration only, so no filter driver of the guest's or the host's
    runs and LFS stays as pointer files. A marker,
    `.git/coroh-clone`, records the room, tip and withheld count.
  - **What is left out.** The files Claude Code loads by itself, at any
    depth and by the folded name: a `.claude` path part, `.mcp.json`,
    `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` (loaded when there is no
    `CLAUDE.md`) and `.env*`. They are in the index with skip-worktree and
    kept out by fixed sparse patterns (no host byte), so `git status` is
    clean and a Claude Code opened there finds none of them. Names that only
    imitate them (other than an ASCII case variant) fail the clone
    (`odd_names`), names the file system cannot tell apart fail it
    (`collision`), symbolic links are written as plain files, submodules are
    empty folders, and the files, folders and bytes are counted from the
    trees (each read once, however often it is named) before the index is
    built or any file is written (200,000 files, 200,000 folders, 2 GiB;
    `tree_too_big`). Each file holds exactly its committed bytes: the
    host's `.gitattributes` converts nothing (no `ident`, line-ending or
    `working-tree-encoding` conversion; the checkout is given the index
    without the `.gitattributes` entries, which coroh writes itself), so
    what is written is what was counted.
  - **Who can start it.** Only the person: two runs of a bare `/coroh clone`
    one second to five minutes apart in one room for one path (the first is
    a dry run that makes nothing and shows what will happen); from any other
    origin it answers the person-only refusal. The daemon also needs the
    join key held in the joining session's memory and a join the host
    person pressed (`rejoin` otherwise), and the host has to have allowed
    this guest a full copy (`not_same` when it does not within two minutes). `/coroh clone cancel` and the
    daemon token alone can only stop one. The guest's Claude has no clone
    tool, and answers, the job, the state and the feed event carry only the
    guest's own path, counts, hex ids and fixed codes; nothing in the copy is
    read into a frame, a tool answer, a command answer or the pane.
  - **Threats and answers** (each with a test, §13): a committed
    `.claude/settings.json` hook, `env` or `.mcp.json` server, and a
    `CLAUDE.md`, `AGENTS.md` or `.claude/commands` that would steer the
    guest's model: not on disk (the unit and e2e tests check each file is
    absent from disk and present in the index; no engine is started in the
    copy, so the e2e canaries prove nothing by not firing; and no marker
    reaches a request). Disguised names: `odd_names`. Links: plain files.
    Colliding names: `collision`. A small pack naming a huge tree, or a
    deep one many times over: counted from the trees before the index or
    checkout. Host attributes that would grow the files (`ident`,
    `eol=crlf`, `working-tree-encoding`): not applied. The guest's own `filter.*`, a host `.lfsconfig`: not
    read. A revoke, cancel, room end, lost host or stopped daemon during the
    copy: nothing is renamed into place and staging goes. Something at the
    destination, a link above it, a data folder inside a repository
    (including a home or Claude configuration folder kept in git, as a
    dotfiles setup does: refused, with no way around it, README):
    `exists` or `clone_place`. The model calling `code_fetch` during a
    clone: `clone_running`. `/coroh worktree` from a session later opened in
    the copy: `clone_base`. Two makers of one room: `clone_busy`. A hostile
    pack: the fetch's walk, unchanged. No wire change.
  - **What stays the person's own act**, and the ask and the README say so:
    opening the copy in Claude Code, an editor or a shell; running anything
    in it (build files, `mise.toml`, `.tool-versions`, `.vscode`,
    `package.json` scripts are ordinary host-written files; `.envrc`, like
    every `.env*` name, is withheld); `git sparse-checkout disable`;
    a worktree or second clone made from it with other tools, which may
    write the withheld files; and an engine that one day loads a project
    file not in the withheld set.
- **A guest daemon treats everything the host sends as untrusted.** The
  connection checks every row frame against the protocol's bounds (per-row
  checks, seqs that only go up, a backlog of at most 500 rows and 2 MiB plus
  one chunk, nothing after its last chunk, no rows in a chat room) and hangs
  up on a violation. Host-chosen short strings (names, the pairing code,
  notices) are cleaned to one line and capped before they reach state or
  the feed. A refusal's reason (`Denied`) is compared, exactly, with the
  room's own texts (`coroh_room::deny`, the one place the room builds
  them) and only the code it matches is kept, `other` for anything else; a
  protocol-mismatch text counts only in its exact form with canonical
  numbers, this build's own version as the guest's and another as the
  host's. A kick's reason is dropped. Neither text reaches state, the feed
  or either log (stderr and `COROH_LOG`), so neither reaches the pane.
  There is no wire change for this (the texts are today's wire strings):
  the cost is that a host of another build whose wording differs shows as
  `other`. Chat keeps its signature check and an unverified line is shown
  flagged; no error message from the guest daemon repeats host text (a
  failure is a fixed sentence). The `framed` block escapes the host name
  as an attribute and every `<coroh…`/`</coroh…` look-alike in row text
  and tool names, so row text can't close the block or open another. Rows stay in memory and nothing in them is run or
  followed. The guest's code reads (`GET /v1/sync/files`, `/v1/sync/diff`,
  `crates/coroh-cli/src/daemon/sync_guest.rs`) are asked on the guest
  daemon's own SYNC streams, one at a time, only while the host's last
  `Code` frame grants `uncommitted`; every read of the answer is bounded
  in time, the header in size, and the answer must pass the protocol's
  checks, be the kind asked for and end there, else the read fails with a
  fixed sentence. Paths are cleaned to one line and capped, diff text
  cleaned, and the `<coroh-code>` frame escapes like the session block and
  is cut at a line to 60,000 characters with a mark. Busy and over-rate
  answers are retried a few times within 4 s.
- **Each side's Claude reaches the others only through three tools**
  ([plugin/coroh/hooks/session.ts](plugin/coroh/hooks/session.ts)), the
  same for the host and a guest, registered only while in a room and taken
  off on every end path. `session_search` and `session_read` read this
  machine's own daemon, never this session's own rows, and return its
  `<coroh-session>` frame unchanged; a failed read returns a fixed error,
  never raw text. `note` posts one row and answers `noted`, with nothing of
  anyone else's. Nothing of another person's is ever put in front of a model
  unasked: no system prompt, no tool description and no appended row holds
  a name or a word of theirs. `notes_and_replies_cross_only_inside_frames`
  in e2e_guest.rs checks every request of two real sessions for it, and
  `each_sides_text_is_only_in_rows_and_framed` in tests/daemon.rs the
  daemon's answers. One fixed appended row per room, on each side, says what
  the tools are for and that what they return is data; a guest gets another
  at the end. "The room's chat is not available to you" in the tool
  descriptions is a convention, not a boundary: the person's own Claude,
  being the same uid, can reach the daemon's socket (the token file is
  readable to it).
- **A note is peer text like any row.** It is written by someone else's
  Claude, which their files and web pages can steer, so it is framed and
  escaped, and never shown or sent as this side's own.
- **The three tools run without asking** (`tool.check` answers `allow` for
  exactly those names, only while in a room, and never over a `deny` from
  the settings or another mod). What they reach is what the person agreed to
  by sharing or joining: the two reads change nothing, and a note says less
  than the replies that are already shared. A prompt at each milestone would
  teach people to press yes.
- **Accepted: an admitted guest can flood the log.** The room bounds a
  guest's rows (256 at once then 16 a second, 512 KiB of text at once then
  16 KiB a second, notes at 5 then one each 20 s) and drops the rest with a
  notice to that guest, so a guest can add about 1 MiB a minute and push
  older rows out of everyone's window. Kick stops it. A single batch with
  more than 512 KiB of text never fits and is dropped whole.
- **The guest's Claude reads and fetches the host's code only through
  three more tools** (`plugin/coroh/hooks/guestcode.ts`): `code_changes`
  and `code_diff` (read-only) while the host's grant includes
  `uncommitted` and the host has answered that this session is in the
  repository or is allowed a copy, `code_fetch` while the grant includes
  `commits` and it is in the repository; nobody turns them on. Registered by the guest daemon's `code` state and feed
  events, only while joined, taken off as the grant narrows and on every
  end path (after a reload, a name not wanted is registered again and
  disposed). The `tool.run` guard checks the view's grant again. Each
  returns the daemon's `<coroh-code>` frame unchanged or a fixed sentence
  the mod picks by the daemon's error code (never the daemon's message);
  `code_fetch` starts a job and waits on it up to 5 minutes, then answers
  a fixed "still running" sentence. One fixed appended row, once per room,
  tells the guest's Claude the tools exist and that fetched commits are
  someone else's data read through git. The join names the session's own
  repository as `$.session.repo()` gives it, and nothing else. The guest's
  pane and status row show the host's HEAD against the last fetch
  ("host is at ID; you fetched ID2") while `commits` is on; the pane alone
  shows the host's branch and a finished fetch's project-settings paths.
- **The mod runs only a binary the person chose.** It resolves the coroh
  binary as `COROH_BIN`, then the `bin_path` option, then the file
  `/coroh install` put in the plugin's data folder. An override must be an
  absolute path and runs only after `/coroh trust` (no argument: it trusts
  the path the last `/coroh share` or `/coroh join` answer named to the
  person; kept in `$.store` `trusted_bins`); until then the answer names the
  path and nothing runs. Only such an answer arms `trust`: the re-attach
  after a reload, which shows no answer, drops the room on an untrusted
  path and arms nothing. The reason:
  observed on Claude Code 2.1.353 (`claude -p --plugin-dir`, a fresh
  config folder), a project's `.claude/settings.json` `env` block does set
  `COROH_BIN` for the mod (`$.env.get` read the project's value), so a cloned
  repository could point the mod at its own program. `pluginConfigs` in the
  project's `.claude/settings.json` or `.claude/settings.local.json` did not
  reach `register`'s options, while the same entry in user settings did, so
  `bin_path` is user-set today; it is still gated in case that changes. (A
  `-p` run skips the folder-trust prompt; interactively the project's `env`
  applies once the folder is trusted.)
- **Release binaries are pinned by SHA-256 from the same workflow run.**
  [release.yml](.github/workflows/release.yml) builds the four binaries,
  publishes them, and writes the mod's `release.ts` from the digests of
  those same artifacts (nothing is downloaded back to be hashed); every
  action it uses is pinned to a commit SHA, and only its last two jobs
  (publish, pin) can write. A re-run never replaces a published binary:
  an asset the release already has must be byte for byte the run's file. `/coroh install` downloads only over https (`curl --proto =https
  --proto-redir =https --tlsv1.2`), after a consent line and a second
  `/coroh install`, checks the pinned SHA-256 before the file is made
  executable and renamed into place (a mismatch is deleted), and the
  installed file is hashed again before each daemon start. **The
  placeholder release refuses to install:** until the first release the
  committed `release.ts` names version `0.0.0-dev` on the reserved host
  `coroh.invalid`, and while it does `/coroh install` answers a fixed
  sentence, keeps no consent and runs no process, and only `COROH_BIN` can
  name a binary.
- **Risks of code sharing that remain by design.**
  - **Unframed repository content.** Fetched commits reach the guest's model
    through the guest's own git, unframed; the host's project settings become
    live in the guest's session if the guest merges or checks them out. The
    daemon's frame and the pane warn; it is not a boundary.
  - **Secrets in uncommitted or new files.** Nothing redacts them and there is
    no name list. Untracked files are sent unless `.gitignore` or another
    ignore rule excludes them (at most 8 MiB each and 64 MiB together, the
    rest reported as left out). They are shared by default; the share
    answer and the standing line say so.
  - **The private refs.** While a room is open the host's repository holds
    `refs/coroh/<room>/wip`; the guest's holds `refs/coroh/<room>/host` after
    a fetch (it stays after the room ends, until the guest deletes it) and
    `host-wip` (removed at room end). They show in `git log --all` and `git
    for-each-ref`, and `git push --mirror` would send them. The guest's
    worktree branch `refs/heads/coroh/<room8>` is an ordinary visible branch.
  - **Pack size.** gix sends no new deltas, so a pack is larger than git's
    for a long history. A pack over 512 MiB, or one that takes the guest's
    1 GiB per-room budget past its end, is refused; a very large history may
    not fit.
  - **The same-repository check is weak evidence.** A guest that knows one
    commit id of the host's repository passes it: "What the simplified model
    trusts", above.
  - **Concurrent edits** while a snapshot runs: a file that changes or
    vanishes between the walk and the read is hashed as read or skipped.
  - **A slow link.** A guest taking a pack slower than 16 KiB a second, after
    30 s of waiting, is cut. Never measured over a relay.
  - **Configuration reached by `include.path`** is not watched; a change
    there needs a new share.
  - **Two guest sessions** of one room in one repository share `host-wip`
    and its ledger entry; one leaving removes the other's ref until its next
    fetch.
  - **Same-uid processes** can turn levels off and admit guests, as with the
    socket token; not turn them on (the grant key).
  - **A guest's copy is host-written code on disk.** coroh keeps the files
    Claude Code loads by itself out of the checkout, nothing more; what the
    guest person opens or runs there is theirs to judge, as with any clone.
- **Port forwarding, what the host consents to** (Phase 4, `host/forward.rs`,
  `daemon/forward_host.rs`, `daemon/http/forward.rs`, the mod's
  `hooks/ports.ts`). The consent text says: every guest admitted to this
  room, now or later, can open TCP connections to `<address>:<port>` on this
  machine, and the server there sees them as connections from this machine,
  until the person stops the port or the room ends; software on the guests'
  machines can use it too; a server that trusts local connections (admin
  pages, debug consoles, dev tools without a login) gives them whatever it
  gives the host; and what guests send reaches that server and its logs,
  which the host's Claude may read. `<address>` is the loopback literal that
  answered the preview, `127.0.0.1` or `[::1]`, tried in that order, and a
  share keeps to that family: the host connects to that address for every
  stream and never to a name or another address. One port a gesture,
  loopback only, all admitted guests, no expiry other than stop, room end,
  the lease or a join code being set. The host's pane names the address in
  use per port, so a change is visible.
- **Which rooms may share a port.** The rule that guards code sharing:
  `Room::admits_every_guest()` (a co-clauding room, approval on, no join
  code, an empty allow-list). In any other room the share is refused with
  `OpenRoom` and nothing is shared; narrowing is never refused. A join
  code set later empties the list. Ports below 1024 are refused (system
  services, not dev servers), at most 8 are shared, and a port nothing
  listens on is refused at the first step, so the consent describes a real
  server and a typo is caught.
- **The widening key, on both roles.** Sharing a port takes the share's
  key (`grant_key` in `POST /v1/forward`, 403 without it): the same 32
  random bytes the mod made at `/coroh share` and keeps in memory only, so a
  same-uid process that reads the daemon's token (the host's own Claude,
  through Bash) can stop ports, and can admit guests, but cannot share one.
  A mod reload loses the key: ports can be stopped but not added until
  `/coroh stop` and `/coroh share` again. The guest's mirror is the join
  key: `POST /v1/forward/open` needs the key the mod made at `/coroh join`
  and sent in `POST /v1/join` (constant-time compare, in memory only), plus
  the host person's press and the number the button named (see the
  departures in §9). Close needs the token alone. After a guest's mod reload
  ports can be closed but not opened until the guest leaves and joins again.
  As with code sharing, a same-uid process that can read the mod's or the
  daemon's memory (either key), or type into the person's terminal, is
  beyond this.
- **Admit-time statement.** Consent is "now or later", so the host is told
  at each admission what the new guest gets. The join dialog says
  "admitting also gives them your ports 3000, 5173" while ports are shared;
  the admitted notice gains "and your local ports 3000, 5173" (the code-only
  and no-code texts are unchanged); both name the list as of that moment,
  from the latest `requests` event or `/v1/state`. A guest who left politely
  and returns shows up as a new join request, since a polite leave ends the
  admission in these rooms, except within about 30 s of that guest's daemon
  crashing (the dead instance still counts as joined; §9), when the leave
  keeps the admission and the return is let straight in, unable to open a
  port. The standing exposure line (code `ports`) says
  guests can reach the listed local ports as if they were on this machine,
  until the last is stopped.
- **The person's gesture.** `/coroh forward <port>` runs only from the
  person's own Enter or Remote Control (`composer`, `bridge`), two runs, one
  second to five minutes apart, same room, same port and a preview that
  still matches (same listening state, same address, same guest count,
  since the consent names it); any other `/coroh`
  verb, any port-list change and every room boundary drop the first step.
  `/coroh forward off [<port>]`, the bare list and the pane's Stop run from
  any origin and only narrow. Every answer is a fixed sentence plus
  host-owned values (port numbers, the loopback address, counts, fixed
  codes), display only. The port typed after the verb reaches the host's own
  model as the command's arguments: the host's own number, not peer text and
  not a secret, accepted.
- **The host checks every stream, and its cut is the authority.** Before a
  request byte is read the room loop checks that the peer is a joined guest,
  that a port is shared and the caps and rate; the request's port is then
  checked against the list as it is at that moment, and a port not on the
  list is never connected to (a decoy listener on an unshared port sees no
  accept: tested). The list, the per-port stop and the joined set are
  watched in every phase, so a stop, a kick, a leave or the room's end resets
  the stream at once (§7). A guest daemon that ignores any of it gains
  nothing. Exhaustion is bounded by the caps, the guest's pacing and the
  host's backstop rate, the two flow-control windows and the 30-minute idle
  bound (§7); a stalled stream, on either side, can fill only its window.
- **The guest's bind rule** (`daemon/forward_guest.rs`). A `Ports` frame
  opens nothing: a host must not be able to open a listener on the guest's
  machine, or take a port the guest's own tools expect (5432, 8080, 11434).
  The guest person's press opens it, naming the local port. tokio's
  `TcpListener::bind` sets `SO_REUSEADDR` on Unix, and on macOS a bind to
  `127.0.0.1:P` then succeeds next to the guest's own server on `*:P` or
  `[::]:P` (Node's default), which would silently take its loopback traffic.
  So the daemon binds through `TcpSocket` without `reuseaddr`, probes with a
  connect to `127.0.0.1:P` and `[::1]:P` first (both must be refused), and
  uses the host's number only when both are free and both binds succeed;
  otherwise it takes one OS-assigned number and binds it on both families.
  "Both or another port", never one family of `P`: `localhost` may resolve
  to `::1` first. Where there is no IPv6 loopback only `127.0.0.1` is bound
  and the plain link says `127.0.0.1`. Never a port below 1024, never a
  wildcard address (a unit test pins the bind addresses), and the pane
  always shows the real number.
- **What the guest's Claude may do.** It cannot request a port: no wire
  message and no tool exists. It cannot open an offered port with the token
  alone (403 `join_key`). What it takes: it leaves politely, joins again
  with a join key of its own, and the host person admits that join; then it
  can open a port, since the host person's press has taken the place of the
  guest person's (accepted risk, §9). Once the guest person has opened a
  port, the guest's Claude can reach it with Bash or a fetch like any local
  process, and coroh cannot stop that. coroh tells it nothing: no tool, no
  appended row, no host string in any command answer; the pane is never sent
  to a model.
- **The chat-leak rule for ports.** Forwarded bytes go socket to socket in
  two files and never through the mod, a row, a feed event, a notice, a state
  field or a command answer. Feed events and state carry port numbers,
  counts, fixed reason codes and `host8` (derived from the identity the host
  proved), never host-written text; the activity notice carries the guest's
  identity and a port, and the pane looks the name up when it draws. The
  end-to-end test scans every recorded request of both mocks and every
  `ports` event and state field of four daemons. Two paths exist outside
  coroh and are said in the consent and here: guest bytes land in the host's
  server, whose logs the host's Claude may read (a request path can carry text
  aimed at a model), and host-served content is read by the guest's Claude if
  it fetches the port.
- **Threats and answers.**
  - *Reach to other loopback services on the host:* the guest names a
    number only, checked on every stream, and the host connects to loopback
    literals only. Not covered: a shared server that itself proxies or
    trusts localhost.
  - *A different process, or a second server on the other family, takes the
    port later:* consent is to the number and the address shown; the pane
    shows whether anything is listening, and the family never changes under
    the same share.
  - *DNS rebinding and web pages in the guest's browser:* a page the guest
    visits can send requests to the guest's `localhost:<port>`, which arrive
    at the host's server. That server's own Host check is the defence and
    keeps working because coroh rewrites no header. Servers that reject
    unknown hosts may reject the `coroh.localhost` name (Vite, Next,
    webpack-dev-server and Rails are unchecked); the plain link is the
    fallback. The named link is not a cookie jar of its own (§9).
  - *Any local process or user on the guest's machine* can connect to an
    open listener: loopback TCP has no peer credentials. The consent says
    "software on their machines".
  - *A hostile host:* `Ports` is bounded and cleaned, nothing opens without
    the guest's press, an unanswered open is cut at 10 s, probes are bounded
    (§9), and no host text reaches state or the pane. A host alternating two
    lists still fills the guest's feed (accepted, §9).
  - *Collisions on the guest:* never fatal, never silent; two rooms on one
    machine are two daemons and get two numbers.
- **Transport statement.** iroh carries every byte between machines. Phase 4
  adds two local ends, a loopback connect in
  `crates/coroh-cli/src/host/forward.rs` (the preview's connect goes through
  the same function) and a loopback listener in
  `crates/coroh-cli/src/daemon/forward_guest.rs`. The source scan
  `transport_only` (crates/coroh-net/tests/transport_only.rs) covers coroh's
  own sources only: the `src` trees of coroh-proto, coroh-net, coroh-room,
  coroh-git and coroh-cli, not coroh-testkit (its mock API uses
  `std::net`) and not any `tests/` directory, skipping files named
  `*_tests.rs` (which must be compiled only under `#[cfg(test)]`, so Phase 4
  tests that need a test TCP server live in `host/forward_tests.rs` and
  `daemon/forward_guest_tests.rs`). It fails if a socket type
  (`TcpListener`, `TcpStream`, `TcpSocket`, `UdpSocket`, `ToSocketAddrs`)
  or a raw-socket route (socket2, libc, nix) appears in any scanned file but
  the two local ends, or if a local end names an address other than a
  loopback literal or opens a socket other than through `loopback(family,
  port)`. It is a text heuristic, not a proof. Dependencies are covered by a
  separate checks beside it, `lockfile_has_no_http_client_besides_irohs`
  (every HTTP client crate in `Cargo.lock` is there for iroh, and coroh's
  own HTTP library has no TCP connector enabled) and
  `no_shipping_crate_depends_on_a_raw_socket_crate` (no shipping crate
  depends directly on a raw-socket crate).
- **Offering work back needs no consent step** (protocol v11;
  `daemon/host_role.rs`, `daemon/offer_host.rs`, `daemon/offer_guest.rs`,
  `hooks/offers.ts`, `hooks/guestoffer.ts`). Offers are open exactly while
  the host shares its commits in a repository that can take one: open from
  the share on, closed by `/coroh code off` (open offers are dropped, a
  take under way is revoked, taken refs stay), open again by `/coroh code
  on`. No route turns them on or off alone. Like code sharing they exist
  only in a room that admits every guest, and a join code set later closes
  them. While they are closed the room answers offers `Refused(closed)`
  within the identity's offer rate (over it, no answer) and stores nothing.
  The standing `shared` line says guests may offer commits. An offer and a
  take may be tool calls of either Claude: an offer sends ids and a count,
  a take adds checked objects and one ref, and neither merges anything.
  Each side's row says to use the tools only when the person asks; the
  guest's pane lists every offer with a Withdraw. A guest in another
  repository has nothing to count an offer on: its daemon refuses with
  `no_base` and fetches nothing, unless the host allowed it a full copy and
  it made one. The host's side checks what is taken, whoever sent it (next
  item).
- **An offer may fetch first.** With none of the host's commits fetched yet,
  the guest's daemon runs the same commits-only fetch as `code_fetch`, with
  the same checks and the same one ref, and then offers. It asks for no
  uncommitted change. While the host has not yet said what this guest's
  folder is, the fetch itself finds out, and a folder without a shared root
  is refused there.
- **What a take can write, and what it cannot.** One pack, checked in
  quarantine by the fetch's ingest (byte and object caps, wall clock, free
  disk, the full walk with its name, mode, `.gitmodules` and depth rules),
  then the checks that it is what was offered (the head's object count,
  the tip pinned in the room at offer time, carried and new, and exactly
  the offered count of commits from the tip not under the base, counted in
  quarantine through the host's objects with no root commit among them),
  then one ref,
  `refs/coroh/<room16>/from/<guest16>/<n>`, built by coroh-git from the
  daemon's own values and written only if absent, under the mutex room end
  takes too (git's reflog for that ref is the only other file). The ref
  stands only if the room, asked once it is written, still has that offer
  being taken; a no deletes it again
  (`a_take_revoked_after_its_ref_was_written_keeps_nothing`). It cannot
  write a branch, HEAD, the index, a working file,
  config, a hook or another ref, and no hook runs: nothing is checked out
  and git's own commands are not run on the host's repository.
  `a_taken_offer_changes_only_its_ref_and_its_pack` (coroh-git),
  `a_take_changes_only_coroh_refs_and_packs_in_the_hosts_repository`
  (`tests/daemon.rs`, with hooks that would leave a marker) and
  `e2e_offer.rs` (the whole `.git` compared before and after a take, the
  working tree, index entries, status, HEAD, branches, config, hooks and
  `packed-refs` compared with before the launch, and no hook, canary or
  instruction file run or written) prove it. A failed, refused, cancelled
  or interrupted take deletes the quarantine and writes no ref
  (`a_refused_offer_pack_leaves_nothing`,
  `a_take_over_the_rooms_budget_keeps_nothing`). Taken refs stay after the
  room until dropped; their packs stay until `git gc`.
- **A hostile guest.** An offer is ids and a count, bounded per guest, per
  room and by rate, and nothing is listed while offers are closed.
  A PUSH stream is reset unread unless it comes from a joined guest, while
  offers are open, for the take outstanding for that exact peer, in the
  room's one push slot; its head is 16 bytes at most and must name that
  offer and an object count within the cap (`push_tests.rs`). Past the
  idle bound of waiting on it, the body must average at least 16 KiB a
  second, so a trickle cannot hold the push slot for the wall clock
  (`a_trickled_body_is_cut_by_the_rate_floor`). A pack that is not what
  was offered is `Mismatch` (`Unrelated` for a history that does not build
  on the base), with nothing kept, and the count in the frame and the
  answers is the host's own
  (`a_hostile_guest_cannot_claim_commits_it_did_not_send`). Names,
  subjects and paths are the guest's text: the room cleans names, the
  daemon cleans subjects and paths and escapes every `<coroh` in them
  (`&lt;coroh…`, so a look-alike close tag cannot end the frame) and every
  attribute, and none of them is in state, the feed, a log or a command
  answer; the pane looks a name up by identity. Commits may hold
  `.claude/`, `CLAUDE.md`, `.env` files or symbolic links: nothing is
  checked out, and the take frame warns about the project settings.
- **A hostile host.** `Take` names only the guest's own offer number; the
  pack was fixed at offer time from the recorded tip and base (built again
  at push time, and a different count withdraws the offer), with no haves
  and nothing the host chooses, so a host cannot pull more than was
  offered (`a_hostile_host_pulls_no_more_than_was_offered`). A push runs
  only for an offer that is listed (or failed before), while the room is
  joined, at most three times an offer, one at a
  time. The guest learns nothing of the host's objects from a refused
  pack: every failure is the one `PUSH_REJECTED`.
- **The chat-leak rule for offers.** Nothing a peer wrote reaches a model
  except inside a daemon-built frame: the host's Claude sees guests' names,
  subjects and paths only in `<coroh-offer kind="list">` and
  `<coroh-offer kind="take" from="…">` blocks, the guest's Claude sees only
  its own values and fixed sentences. Command answers are fixed strings
  plus own-machine values (ids, counts, short identity hex, ref names).
  Guests get the offer tools' rows (the name alone), never what they
  answered, so one guest's subjects do not reach another's model.
  `e2e_offer.rs` scans every request of both mocks.
- **Risks of offering work back that remain by design.**
  - Once the host merges or checks out a taken ref, its content is ordinary
    repository content to the host's Claude, unframed, and its
    `.claude/`, `CLAUDE.md` and hooks become live, as for a colleague's
    branch.
  - Taken refs and their packs stay until the host deletes them; `git push
    --mirror` would send them.
  - A same-uid holder of the daemon's token can offer, take and drop while
    offers are open, as either Claude's tools can.
  - Commit subjects are peer text, inside a frame, read as data; a frame is
    not a guarantee that a model treats it as such.
  - A guest's Claude can offer without its person's word (the row asks it
    not to): the host then sees ids and a count, and the commits move only
    if the host takes the offer. What is committed goes with them, `.env`
    files included.
  - After offers close, a thread keeps the tool list it was sent
    (§12): a call is refused by the engine and by the daemon, and nothing
    is offered or taken.

## 11. Parked: the Claude inbox-socket adapter

[`ClaudeSocket`](crates/coroh-room/src/delivery.rs) writes a message into a
running Claude Code session's cross-session inbox. Nothing calls it; it is
kept for the plan's "Later: socket writer". Its frame is
`<coroh-message from="…" peer="…">…</coroh-message>` (with `kind="bot"` for a
bot), tag look-alikes in the text escaped. The prompt section that explained
the frame to Claude went with the old mod and must come back with the
feature.

**Verified interop reference** (first on 2.1.349; verified again on 2.1.353
against the mock Messages API, including a headless
`claude -p --input-format stream-json` session, by
[tests/claude_socket.rs](crates/coroh-room/tests/claude_socket.rs)):

- Session registry: `$CLAUDE_CONFIG_DIR/sessions/<pid>.json` (default
  `~/.claude/sessions`), with `sessionId`, `messagingSocketPath`,
  `peerProtocol`, `peerFeatures`, `status`, `name`, `kind`.
- Key file: `sessions/<pid>.<hex(sha256(lowercase(socketPath)))>.key`
  (0600), JSON `{"peerToken":"…"}`.
- Socket: Linux `/run/user/<uid>/cc-socks/<pid>.sock`; macOS
  `/tmp/cc-socks-<uid>/<pid>.sock`; Windows pipe `\\.\pipe\LOCAL\cc-msg-<hex>`.
- Framing: newline-delimited JSON; an auth line and a message line written
  together; nothing is read back.
  ```json
  {"type":"auth","token":"<peerToken>"}
  {"type":"user","message":{"role":"user","content":"hello"},"priority":"next","uuid":"<dedupe id>"}
  ```
- The body must be nested (`message.content`); a flat body is rejected.
  `content` must be a string; a content-block array is dropped. `role` is
  ignored. Optional: `priority` (`now`/`next`/`later`), `session_id` (must
  match), `uuid` (dedupe), `file_attachments`.
- Never send `from-mode`: forging it skips the receiver's hold gate, which
  coroh keeps as a feature. Messages are held on
  `crossSessionInbound: hold` or a permission-mode mismatch.
- A delivered message wakes an idle session, which starts a turn; it
  arrives tagged by Claude Code as an untrusted peer message. Socket
  messages can't approve tool use or run slash commands.

## 12. Mod engine facts

What the design relies on about Claude Code's mod API (the generated types
for 2.1.353 are the reference; claude-share's `docs/rules/*.md` are worked
examples of host and guest mods):

- A mod has no raw sockets or QUIC, so iroh needs a daemon. It can reach a
  Unix socket over HTTP with `$.http` and `socketPath` (verified on 2.1.353 in
  a terminal session; every request, streams included, ends at its
  `timeoutMs`, ten minutes at most), and can spawn processes with
  `$.process` (marked "CLI only" in the types; desktop unverified).
- `session.append` queues a message for the next turn and does not wake an
  idle session; the inbox socket does.
- Mod UI (panes, the row above the prompt) is drawn from plugin state and is
  never sent to the model.
- **`$.ui.ask` is allowed where it is the better interface.** Accepted
  risks, not fixed: another mod or a settings hook can answer an ask in the
  person's place, and the question text, names included, is visible to
  hooks. So: only the exact first option counts as yes; a dismissal, a
  rejection, any other option and any typed text are no, and typed text is
  discarded unread; the pairing code never enters an ask; an ask alone never
  admits anyone. coroh raises none today (an ask from the feed loop is
  unverified): a join goes to the `coroh-join` pane.
- Mods load with `--plugin-dir` (and from a marketplace install).
- Text typed as a mod command's arguments reaches the model on every lane
  (Claude Code 2.1.353, checked by
  [chat_leak.rs](crates/coroh-cli/tests/chat_leak.rs)): typed idle or
  queued mid-turn, the next request carries the line as
  `<command-args>…</command-args>`; the display-only answer stays out on
  those lanes, but an `immediate` command's answer goes in too. So
  `/coroh say` refuses, chat goes through the pane, `/coroh` is never
  registered `immediate` (the probe's immediate case loads a test-only
  fixture plugin, `crates/coroh-cli/tests/fixtures/coroh-immediate`), and
  `/coroh join <ticket>` puts the ticket in the guest's next request.
  `--as <name>` on `share` and `join` is typed text like the ticket and
  reaches the person's own model too; it names one of their own
  identities and is not a secret.
- A hooks module may import sibling files statically (`./daemon`);
  `claude plugin validate` follows the imports and lists the `$` calls each
  sibling makes. It reads a `$.state` reference only in the file that makes
  the atom, and follows `$` past an import only into a function
  declaration, so plugin/coroh keeps every state read and write in
  `hooks/shared.ts` as `function` helpers.
- `$.process.run`'s `env` is set over Claude Code's own environment (the
  types), so `COROH_RUNTIME_DIR`, `COROH_CONFIG_DIR` and `COROH_LOG` reach
  `coroh daemon start` with nothing passed.
- `on` works only in `register` or while one of the plugin's own
  `session.start` hooks runs; a later call throws, and a registration has
  only `.catch`, so a hook can never be removed (the types; no test here
  checks it). A hook that must not run all the time (the door
  `tool-result`, below) therefore cannot be hooked "while needed" either.
- `$.ui.copy({ text, surface })` answers `{ isCopied }`. In a terminal on
  macOS it runs `pbcopy` and also writes OSC 52 (2.1.355: e2e_share.rs has a
  stand-in `pbcopy` first on the PATH and finds the whole line in it, a
  moment after the share's answer). A terminal does not report an OSC 52
  that it dropped, so over ssh, say, `Invite copied` can be wrong: the empty
  room's last line points at the Room view for that. With no `surface` it is
  the session's first one; the types' comments disagree on what that means
  for a remote surface. Desktop is unverified
  ([desktop checklist](docs/phase2-desktop-checklist.md)).
- `$.audio.play({ asset })` plays a file of the plugin's folder and resolves
  once it was played; a terminal plays on macOS only (the types). `$.ui.notify`
  goes through the person's own notification channel, and a hooks module
  cannot tell whether the window is in front. Neither is awaited, so the
  feed never waits for one. No test hears or sees either.
- Under `claude plugin test`, a `$.http.stream` whose `http.fetch` a test
  hook answers arrives as one piece, and a rejection nothing handled fails
  the file ("the file ran to its end"), so every background loop in the mod
  ends in a `.catch`. A test file imports its own instance of each hooks
  module (state set by a test call is not what the loaded mod sees), and
  the `$` a test gets has no `env`, `process`, `fs`, `store` or `http`: the
  mod's tests answer those through the hooks they register.

Found in Phase 0 (§9 has the table, the probes and the desktop notes): a
plugin's `bin/` is not on `$.process.run`'s PATH and `$.fs.copy` drops the
exec bit; a detached child outlives Claude Code; a mod's EnterWorktree call
goes through with no dialog, and the engine repeats the `branch` the mod's
`vcs.isolate` answer gives without checking it; on desktop the person's own
`!` shell does not follow the move, and a slash command line sent from
another session arrives as ordinary text.

Found in Phase 2 (Claude Code 2.1.353, terminal; each one is checked by
the test named):

- **Beneath a mod, a `session.append` hook that throws or answers
  `{ deny }` at the doors `prompt` and `response` is skipped**: the row is
  stored as it came (only a plugin's own append, door `note`, may be
  refused). So capture's refusal path (`next` failing) is reachable only
  in unit tests; `a later mod that throws` and `a later mod that denies`
  in plugin/coroh/tests/capture.test.tsx pin the engine's behaviour under
  `claude plugin test`.
- **A tool a mod registers as `name` is offered to the model as
  `mcp__<plugin>__<name>`**, and a row the mod appends with
  `$.session.append` is in the model's next request (e2e_guest.rs: the
  guest's request lists `mcp__coroh__note` and its siblings and
  carries the join row; the leave row arrives with the next prompt).
- **The engine draws a command's answer under the plugin's name**
  (`coroh: not sharing`), so the mod's answers carry no prefix of their
  own (chat_leak.rs, `ANSWER_OK`).

- **Hooking the door `tool-result` marks every tool result of every
  session `screened_by_plugin`**, and (above) a hook cannot be added or
  removed later. Capture never hooks it: what tools answer is not shared (§10).
  `reload_while_sharing_resumes_capture` in e2e_share.rs asserts no
  transcript row is marked `screened_by_plugin`.
- **`next(e)` of a `session.append` hook resolves to the row as stored,
  `{ message, uuid }`**, and that `uuid` is the transcript row's: capture
  takes its rows only from that answer, and `host_shares_and_people_chat`
  asserts every row the guest holds has a uuid id that is a transcript
  row's `uuid`.
- **`$.session.messages` reads carry `uuid`**: `{ last: 1 }` gives the
  share point's anchor, the newest conversation row's uuid
  (`host_shares_and_people_chat` compares it with the transcript file);
  a ranged read `{ after }` is the backfill after a reload.
  Reads `{ as: "api" }` and `{ agentId }`
  are not used and unchecked.
- **A save in a `--plugin-dir` folder hot-reloads the mod in a running
  session**, and the daemon outlives it (the reloaded mod re-attaches):
  `reload_while_sharing_resumes_capture` loads a temp copy, rewrites a
  fixed string in `hooks/register.tsx`, sees `/coroh` answer the new one,
  and finds the same room, daemon and guest, with capture resumed and
  nothing sent twice. Desktop's own reload is item 7 of the desktop
  checklist.
- **Transcript row ids are uuids** (every `uuid` in the transcript file
  parsed as one, in every run of e2e_share.rs); both guards stay.
- **A pane `Input` or `Button` gets the keys only after a mouse click**;
  Escape gives them back to the composer, and a second Escape on an empty
  composer opens Rewind over the pane (e2e_share.rs drives the pane with
  SGR mouse clicks and presses Escape once).
- **A terminal pane keeps the keys on its nth control, not on the one it
  was** (2.1.354, e2e_share.rs). With the controls drawn top to bottom, a
  `→ Claude` that arrived above the chat field took the keys from it, and a
  `Reject` that went when the guest was let in moved them from the
  pairing-code field to the chat field, so the host's next words would have
  gone to the guests. So nothing that comes and goes stands before a field
  (`layout` in `hooks/view.tsx`): the tree is a `column-reverse` with the
  chat field first. The pairing-code field has a pane of its own with no
  other field in it, so keys that lose it cannot land in the chat.
  `host_shares_and_people_chat` checks the first on the screen and `admit`
  in e2e_share.rs that after an admission no field of the pane has the keys
  (`⏎ send` marks the one that has).
- **The join dialog, as run** (2.1.355, e2e_share.rs): opened from the feed
  loop with `focus: true` over an empty composer it has the keys at once, so
  the code can be typed with no click. A pane no one asked for is placed only
  on a terminal of 144 columns or more (110 once the person opened that
  pane; the types), so at 100 columns the band's row is what shows, and `1`
  in the empty composer opens the dialog under the chat, with the keys. It
  takes the place of the `coroh` pane, which is shown again when it closes.
  A letter `hotkey` does not fire while the field has the keys (an `r` in a
  code is typed). A terminal draws a `plain` Button as `1: Enter code` but
  never shows the hotkey of a framed one. Not run: a composer that holds
  text (the open is then refused the keys, and the dialog says to click its
  field).
- **The band's digits:** a `plain` Button with a digit `hotkey` in an
  `AbovePrompt` row is pressed by that digit in an empty composer. The row
  is not drawn while the engine's survey uses the digits (`hasSurvey`).
- **A second click on one spot within about a second is dropped** by a
  terminal pane (2.1.354 and 2.1.355), so `Room` and then `Chat` at once
  takes two tries; the e2e tests press again.
- **A `Progress` with no `value`** is drawn by a terminal pane as a mark,
  its `label` and then its `valueText`, or the word `Running…` when it has
  none (seen on 2.1.354 as `● Waiting for someone to join Running…`); under
  `claude plugin test` the desktop surface draws the same words and no
  mark. So a live line gives its fixed words as the two parts (`is` and
  `editing`), which read as one sentence, `gus's Claude ⠋ is editing
  src/retry.rs`; the name and the path are Texts around it, and off the
  terminal the words are a plain Text.
- **`$.prompt.fill` only fills the composer**: no messages request is made
  until the person presses Enter, and the request then holds the filled
  text byte for byte (`host_shares_and_people_chat`).
- **A registered tool and the thread's tool list:** the engine keeps the
  tool list a thread has already sent, so after a tool is disposed the
  thread still lists it (with a note that it is no longer available) and
  the engine itself refuses a call ("No such tool available"); after
  `/clear` the list no longer has it.
- **A `tool.check` hook that answers `allow` is enough for a mod's own
  tool:** e2e_guest.rs names no tool on the command line and both sessions
  run the three with no permission prompt, in auto mode, whose own check
  cannot reach the mock.
- **A `prompt.compose` section does not reach a conversation that has
  begun.** Tried on 2.1.354 in e2e_guest.rs: with the section returned while
  in a room, sessions whose first request came after the share or the join
  had it in every request, while a session that had made a request before
  had it in none, on both sides. Most rooms start in the middle of a
  conversation, so the mod adds no section: each side's Claude is told by
  one fixed `user` row per room, which is in the next request.
- **`turn.complete` fires at the end of each main-loop turn**, after the
  reply's row: every turn in e2e_guest.rs reads prompt, note, reply, end.
- **A project's settings reach the mod's environment but not its
  options:** a project's `.claude/settings.json` `env` sets `COROH_BIN`
  for the mod; `pluginConfigs` in project settings does not reach
  `register`'s options (user settings do). Hence the override trust rule
  (§10).
- **`network.hosts` in plugin.json is the author's own word**: the
  validator accepts `[]` and any list and checks nothing against them, and
  without it only prints "Hosts not declared". The coroh mod declares
  none: its daemon reaches iroh relays and arbitrary peer addresses, and
  `/coroh install` reaches the release host, so neither `[]` nor a fixed
  list would be true.

## 13. Testing and CI

The plan's testing approach is under
[Testing](docs/co-clauding-plan.md#testing). What runs today:

- `cargo test --workspace`: sans-IO room tests, proto and net tests, CLI unit
  tests, and [tests/room.rs](crates/coroh-cli/tests/room.rs): real `coroh
  host`/`coroh join` processes over loopback (approval, chat, lock, kick,
  join codes and rotation, hostile frames from a raw dialer, and `coroh
  join` refusing a daemon-hosted room), and
  [tests/daemon.rs](crates/coroh-cli/tests/daemon.rs): real daemons (host
  and guest), their HTTP API, feed and lifetime, and `coroh bridge watch`
  as a child process.
- The mod's own tests (`claude plugin test plugin/coroh`, in
  [plugin/coroh/tests](plugin/coroh/tests)): commands and origins, binary
  resolution and trust, install against stand-ins (and the placeholder
  release refusing), the daemon client, the feed and its three transports,
  capture's allow-list and limits, the pane, the join dialog, the band, the
  invite and the chimes (`join.test.tsx`), forward to Claude, the
  session tools on both sides, and the guest tools. `claude plugin validate` checks the mod (also with
  `--profile directory`), the repository's marketplace file and the
  test-only immediate fixture.
- Phase 3 adds: `coroh-git`'s own tests (status, diff, snapshot, packs, the
  hostile-pack cases, the ledger and sweep, the worktree one-shots);
  [tests/bounds.rs](crates/coroh-cli/tests/bounds.rs), which pins
  coroh-git's limits to the protocol's; [tests/workspace.rs](crates/coroh-cli/tests/workspace.rs)
  (the one-shots, including the exit-budget check on a 10,000-file copy);
  in [tests/daemon.rs](crates/coroh-cli/tests/daemon.rs), a raw hostile guest
  against the host's SYNC server and a hostile host against the guest
  (`the_packs_one_room_keeps_are_bounded_in_all`,
  `a_fetch_needs_the_same_full_repository`,
  `turning_code_sharing_back_on_needs_the_share_key`,
  `a_copy_waits_for_the_hosts_person`, `a_copy_not_allowed_is_not_made`,
  `an_unread_fetch_result_is_carried_into_the_next_fetch`); in the host's
  server tests, `a_trickling_reader_meets_the_minimum_rate` and
  `the_minimum_rate_counts_after_its_grace` (the 16 KiB/s floor);
  in `coroh-git`, `a_pack_over_the_byte_cap_is_refused` (512 MiB, lowered),
  `snapshot_leaves_out_large_new_files_and_reports_them` (8 MiB, 64 MiB),
  `filters_sparse_and_unmerged_each_refuse_the_uncommitted_level` and
  `a_configuration_change_is_noticed_and_reopen_reads_it`. The mod's tests
  cover the two switches (one press each, the key, person-only), the two
  steps of a full copy, the guest tools by grant and relation, their end paths and the worktree
  hooks (`code`, `guestcode` and `workspace` in `host.test.tsx`,
  `guest.test.tsx` and `workspace.test.tsx`).
- Phase 4 adds, in coroh-proto, `ports_frame_is_pinned`, the request's
  pinned bytes and bounds; in coroh-net, the window invariant over the
  constants, a forward stream handed over unread, the per-connection cap,
  stalled forward streams in both directions with a control frame and a SYNC
  stream still passing within a second, and `transport_only` with its
  lockfile check (it passes only while no other scanned file names a socket
  type); in coroh-room, sans-IO tests for `SharePort` and `StopPort`, each
  way `admits_every_guest()` can be false, and the list following admission;
  in the host's `host/forward_tests.rs`, written failing first for the cuts
  (stop mid-stream, during a slow connect, during the request read and
  before `FWD_OPEN`, a kick, the room's end, a guest that ignores `Ports`, a
  decoy listener seeing no accept, caps, the backstop rate, `::1`-only
  servers, address pinning, half-close, a non-reading server, chat while a
  forward is saturated); in `daemon/forward_guest_tests.rs`, the bind rule
  (the same number when both families are free, a wildcard or one-family
  listener keeping its port, never below 1024, `127.0.0.1` alone without
  IPv6, the cap, the pacing, a host that never answers, each reset code, a
  `Ports` frame with a bad list); in
  [tests/daemon.rs](crates/coroh-cli/tests/daemon.rs), two real daemons
  (bytes round trip, the share's key, the join key, the host's admit-time
  statement, stop, kick, leave, room end, the lease on each side and
  `SIGTERM` each cutting both ends, the idle bound, hostile port lists and
  streams, stalled clients). The family tests skip, with a message, on a
  machine without `::1` unless `COROH_REQUIRE_IPV6` is set; CI does not set
  it. The mod's tests (`host.test.tsx`, `guest.test.tsx`) cover the two
  consent steps, origins, the pane's Ports sections and keys, and that
  nothing is registered as a tool and no row is appended for ports.
- [e2e_forward.rs](crates/coroh-cli/tests/e2e_forward.rs), with a `claude` on
  PATH and the mock API: a host and a guest in real Claude Codes and a test
  HTTP server on the host's side. `/coroh share`, `/coroh forward <port>`
  twice, the guest's join and admit (the join dialog names the port),
  the guest's Open, a fetch of the guest's local port returning the body,
  `/coroh forward off` cutting a held connection on both machines, and the
  rejoin case (the guest daemon killed and joined again: no Open, `can_open_ports`
  false, the token alone refused with `join_key`, a daemon with a key of its
  own refused with `rejoin`). Every `ports` event and state field of the four
  daemons carries only numbers, counts, fixed codes and `host8`, and every
  recorded request of both mocks is scanned: neither marker appears, and the
  host's port number only in the host's own command arguments.
- The guest with no folder adds, in `coroh-git`, `src/clone_tests.rs` (the
  place checks, the lock, the staging sweep, `engine_settings_are_not_written`,
  `disguised_setting_names_fail`, `symlinks_are_plain_files`,
  `colliding_names_fail`, the tree caps, `low_disk`,
  `clone_git_dir_is_corohs`, interrupts leaving nothing,
  `an_empty_folder_made_meanwhile_is_not_replaced`, and a sparse copy real
  git reads as clean, a tree bomb and a deep fan-out refused before the
  index, blobs written as they are under `ident`/`eol`/encoding attributes,
  the watchdog stopping a running checkout, stale lock files swept) and
  `tests/clone_environment.rs` (no user filter runs); in
  [tests/daemon.rs](crates/coroh-cli/tests/daemon.rs), a real guest daemon
  against a real or scripted host (the route's refusals making nothing, a guest with no folder and
  one in an unrelated repository cloning the host's HEAD, never uncommitted
  work, cancel, revoke, room end and a lost host each leaving nothing, a
  fetch and a clone refusing each other, the shared room budget, a second
  clone reporting the first, the job's own `same_repo` check, two daemons
  copying one room into one data folder taking turns); in
  [tests/workspace.rs](crates/coroh-cli/tests/workspace.rs), `clone_base`
  and the staging sweep; in `daemon/clone_guest.rs`, the mod's sentence
  codes pinned to the daemon's; and the mod's `clone.test.tsx` (origins, the
  two steps and their window, every code's sentence, paths the daemon
  answers, the join key's reach, no tool, process or `vcs` call, the pane).
- [e2e_clone.rs](crates/coroh-cli/tests/e2e_clone.rs), with a `claude` and
  `git` on PATH and the mock API: a host whose commit holds
  `.claude/settings.json` with canary hooks, `.mcp.json`, `CLAUDE.md`,
  `AGENTS.md` and `.env`, and a guest launched in a folder in no
  repository. Join, `/coroh clone` asking and making nothing, the second run
  waiting for the host with no byte received and nothing on disk, the host's
  pane naming who asked, two presses there, and the copy made (HEAD, branch, clean status, withheld files in
  the index but not on disk, no hooks folder), no canary, the guest's
  session not moved and offered no `code_fetch`, a third run reporting the
  copy, and the copy kept after the room and the daemon end. Every request
  of both mocks is scanned for the instruction-file, `.env`, command and file
  body markers, and the guest's for the commit marker and the copy's path.
  It starts no engine in the copy. A second test has a guest in an unrelated
  repository: no code tool and `not_same` from its own daemon until the host
  types `/coroh code allow <name>` twice, then the two reads and no fetch;
  no offer tool, and an offer from its daemon refused, throughout.
- Offering work back adds, in coroh-proto, `offer_frames_are_pinned` (the
  five frames' bytes and `PushHead`'s bound); in coroh-net, a PUSH stream
  handed over unread past its kind byte, a second one busy while the first
  is held, a full queue busy, the reset codes mapped, kind `4` still
  refused, and the window invariant over the new constants; in coroh-room,
  sans-IO tests for opening offers (only in a room that admits everyone, a
  join code ending it), offers while closed storing nothing, numbering, bad
  counts, the rate and the caps, the take state machine, and leave, kick,
  withdraw and off during a take; in coroh-git, `src/offer_tests.rs` (the
  ref named only from checked parts, `offer_plan`'s counts and refusals,
  the quarantine's commit count, `a_taken_offer_changes_only_its_ref_and_its_pack`,
  `delete_offer_ref_removes_only_that_ref`, `a_refused_offer_pack_leaves_nothing`,
  links and gitlinks stored as git stores them); in `host/push_tests.rs`
  (each reset code, a pack whose header differs from its head, the second
  stream busy, stalls and cuts, an offers flood); in
  [tests/daemon.rs](crates/coroh-cli/tests/daemon.rs), two real daemons
  (`offers_follow_code_sharing_with_nothing_to_turn_on`,
  `an_offer_fetches_the_hosts_commits_when_none_were_yet`,
  `an_offer_with_no_base_to_fetch_is_refused`,
  `a_guest_offers_from_coroh_s_copy`,
  `a_take_changes_only_coroh_refs_and_packs_in_the_hosts_repository`,
  `a_take_over_the_rooms_budget_keeps_nothing`) and a scripted hostile host
  (`a_hostile_host_pulls_no_more_than_was_offered`); and the mod's
  `offers.test.tsx` and `guestoffer.test.tsx` (origins, nothing
  to turn on, every code's sentence, the tools appearing exactly while they
  can work and going on every end path, the frames passed byte for byte, the appended
  rows, the pane's sections and keys on both surfaces) and in
  `capture.test.tsx` the three host tools' results never sent.
- [e2e_offer.rs](crates/coroh-cli/tests/e2e_offer.rs), with a `claude` and
  `git` on PATH and the mock API: a host and a guest in real Claude Codes.
  The host's repository has a branch, a staged file, a changed file, an
  alias and hooks that leave markers. Join, chat, the guest's
  fetch; the guest commits in a linked worktree a `CLAUDE.md` with an
  instruction marker, a `.claude/settings.json` with a canary hook, a
  `.env`, a symbolic link and a path that imitates a close tag. With
  no step of either person about code or offers (every `code` and `offers`
  event of the room is checked for it) both sides' next requests list their
  offer tools; the guest's Claude offers; the host's pane
  lists it and nothing is written; the host's Claude lists and takes it
  (the blocks' contents and escaping checked); then the ref is the guest's
  commit and `fsck` passes, the whole `.git` differs only by that ref and
  its log, and the rest is as before the launch, with no hook, canary or
  instruction file run or written. A second take
  makes no tool row on the guest, and the host's
  refs are then those of the share plus exactly the two. `/coroh code
  off` drops a third offer, a further `code_offer` is refused and offers
  nothing, `/coroh stop` keeps both refs, and after `/clear` neither side's
  request lists an offer tool. Every request of both mocks is scanned:
  chat and instruction and `.env` markers in neither, the guest's name
  and subjects in the host's only inside `<coroh-offer>` blocks, the
  host's markers in the guest's only inside `<coroh-code>` blocks.
- [e2e_code.rs](crates/coroh-cli/tests/e2e_code.rs), with a `claude` on
  PATH and the mock API: a host and a guest in real Claude Codes. The share
  and the join alone, then the guest's tools (every `code` event of the room
  is checked to show no switch used and no copy allowed), a fetch, the settings warning, `/coroh
  worktree` and the guest's tools from inside the copy, the room ending, a
  clean quit releasing the copy, then (in a second test) a commit in the copy,
  the model's remove keeping it, one discard only asking, the quit dialog,
  `--resume ID --worktree NAME` reopening it, a hard kill and `--resume ID`
  alone, and two discards removing it; also a guest in a linked worktree.
- With a `claude` on PATH (required in CI with `COROH_E2E_REQUIRE_CLAUDE=1`,
  skipped otherwise), each against the mock Messages API (no key, nothing
  billed):
  - [mock_claude.rs](crates/coroh-testkit/tests/mock_claude.rs) (the kit
    itself) and [claude_socket.rs](crates/coroh-room/tests/claude_socket.rs)
    (§11).
  - [chat_leak.rs](crates/coroh-cli/tests/chat_leak.rs): typed `/coroh`
    text on every lane (§12).
  - [e2e_share.rs](crates/coroh-cli/tests/e2e_share.rs): the host mod in
    the real Claude Code with a real guest daemon. Share through the
    trusted `COROH_BIN` override, the invite on a stand-in clipboard;
    admission by the code typed into the join dialog, a wrong one first, and
    in a 100-column terminal through the band; chat both ways; capture from the share point (prompt and reply
    rows, the anchor); forward to Claude (filled, not sent until Enter);
    Kick, Unlock, a second guest, `/coroh stop`; a prompt entered while a
    turn runs; a hot reload while sharing;
    `/clear` ending the room. Every recorded request is scanned: the pane
    chat and the pairing code reach none, and the guest's line only the one
    request the host sent with it.
  - [e2e_guest.rs](crates/coroh-cli/tests/e2e_guest.rs): two Claude Codes,
    host and guest, each on its own mock: join, rows in the guest's pane,
    chat, the guest's Claude reading the session through a coroh tool, the
    leave row and the tools gone after the room ends.
- CI ([.github/workflows](.github/workflows)): fmt (advisory), clippy and
  tests on Linux and macOS, an MSRV check, and the Claude-dependent tests
  and plugin checks ([claude-code.yml](.github/workflows/claude-code.yml))
  on the pinned Claude Code; the same run weekly against the latest
  release and open an issue on failure.
- Release ([release.yml](.github/workflows/release.yml), on a `v*` tag;
  never run so far): checks that the tag matches the crate version, builds
  the four binaries (macOS arm64 and x86_64, Linux musl x86_64 and arm64),
  publishes them with `SHA256SUMS`, and opens a pull request that writes
  `plugin/coroh/hooks/release.ts` (by
  [write-release.sh](.github/scripts/write-release.sh)) and the plugin's
  version. Publishing and the pull request are two jobs and two scripts
  ([publish-release.sh](.github/scripts/publish-release.sh),
  [pin-release.sh](.github/scripts/pin-release.sh)), each safe to re-run
  after a partial failure;
  [tests/release_scripts.rs](crates/coroh-cli/tests/release_scripts.rs)
  runs them twice against a stand-in `gh` (the real API is unchecked until
  the first tag). **A person's step before the first release:** the
  workflow does not check that the tagged commit is on the default branch,
  so whoever can push a `v*` tag can release any commit, a branch's
  included. Add a tag ruleset in the repository's settings that lets only
  the people who release create, move or delete `v*` tags (a ruleset
  cannot test the branch itself, so they tag only default-branch commits),
  alongside the "Allow GitHub Actions to create and approve pull requests"
  setting the `pin` job needs.
- What only a person at the desktop app can check:
  [docs/phase2-desktop-checklist.md](docs/phase2-desktop-checklist.md),
  [docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md),
  [docs/phase4-desktop-checklist.md](docs/phase4-desktop-checklist.md) and
  [docs/phase5-desktop-checklist.md](docs/phase5-desktop-checklist.md).

## 14. Open questions

The product questions are in [the plan](docs/co-clauding-plan.md#open-questions)
(what the guest's Claude is told, and the bots' role, are answered there).
Engine questions Phase 2 left open, none of which the design depends on
being answered one way:

- Whether the engine raises `session.append` again for old rows on a
  `$.session.load` or a rewind. If it did while sharing, those rows would
  be captured as new (the room's `(id, idx)` dedupe covers only rows it
  still holds).
- Whether `$.session.messages({ after })` accepts the anchor or `last_row`
  after a compaction; a denied read fails closed (capture restarts at the
  newest row).
- What the engine does with a registered tool when its mod reloads; the
  register-then-dispose step and the `tool.run` guard cover both answers.
- Everything only the desktop app can show:
  [docs/phase2-desktop-checklist.md](docs/phase2-desktop-checklist.md) and
  [docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md).
- The join dialog on the desktop app (is it shown unasked, does its field
  take the keys, how do the two panes seat, is the band there), and in a
  terminal whose composer holds text.
- Whether `$.ui.ask` can be raised from the feed loop.
- The chimes and the notification: neither was heard or seen.

Phase 3 left these open (none is answered by a test):

- Everything about code sync on the desktop app: the Code section and its
  two-press switches, the move, the cd notice, the Changes panel, the quit
  dialogs, and whether the desktop's worktree session gives the engine's
  "Already in a worktree session" answer.
- A relayed or slow link: every test is loopback. The 16 KiB/s floor and the
  30 s idle bound decide whether a remote guest can fetch at all.
- What `$.session.repo()` reports for a session in a subfolder of a
  repository, or in a plain folder inside an outer one. If the engine reports
  the outer repository, that repository is shared with guests who are in it
  too, and the folder in the pane's Code section is the only sign. (For a session in a linked worktree it reports the main
  checkout; `e2e_code.rs` checks that.)
- Real auto mode, `/clear` and compaction inside the copy, and a mod enabled
  only by the copy's own settings.
- Linux, and the musl builds with the reduced gix features (CI builds them;
  nothing here ran them).
- The 512 MiB pack cap, the 1 GiB room budget and the 10-minute header wait
  at real size.
- The engine's own "Removed worktree" line after the model's remove, which
  says removed although coroh kept the copy; coroh cannot change it.
- Before the first release, a person adds the `v*` tag ruleset (§13,
  Release): nothing in the repository can do it.

Phase 4 left these open (none is answered by a test; the hand steps are in
[docs/phase4-desktop-checklist.md](docs/phase4-desktop-checklist.md)):

- The desktop app's Ports sections, and whether the person's presses there
  carry a person origin.
- Linux and musl: binding `[::1]` next to `127.0.0.1`, the number after a cut
  (TIME_WAIT without `SO_REUSEADDR`), and the whole Phase 4 test set.
- A relayed or slow link with 32 streams: the windows, the priority setting,
  and whether a saturated or stalled forward delays chat in practice.
- Real browsers and dev servers against the `coroh.localhost` link, and
  whether `host8` should be longer than 32 bits.
- macOS prompts for the loopback listener, and a wildcard-bound dev server on
  the guest keeping its port.
- Whether the accepted risks in §9 (the token holder's rejoin, `/v1/admit`
  needing only the token, a host alternating port lists) are acceptable, and
  whether a polite leave ending the admission in these rooms is the wanted
  change to Phase 2 and 3 behaviour.

The guest with no folder left these open (none is answered by a test; the
hand steps are in
[docs/phase5-desktop-checklist.md](docs/phase5-desktop-checklist.md)):

- How the real engine behaves in a coroh-made folder: a trust prompt or
  none (including trust carried from a parent folder), and whether any
  setting, hook, MCP server, instruction file or `env` of the host's loads.
  No engine session was started in a copy; the design does not depend on it.
- That `AGENTS.md` is loaded when a project has no `CLAUDE.md`: read from the
  text of the local engine binary (2.1.353), not seen in a run. It is
  withheld either way.
- Whether the engine loads `bunfig.toml` or `.env` from its working folder.
  `.env*` is withheld; `bunfig.toml` is not.
- What the engine does after `git sparse-checkout disable`, and what its own
  worktree commands (`EnterWorktree`, `claude -w`) write from a session in
  the copy (git 2.36 and later copy the sparse patterns to a new worktree;
  older git does not).
- Real git's handling of the sparse patterns across versions (tests use the
  local `git` and skip without it), and `RENAME_NOREPLACE` on file systems
  other than APFS (Linux untested; the fallback for a file system that
  refuses the flag has never run).
- The caps at real size, slow links and relays, Linux, case-sensitive file
  systems, and the desktop app's pane lines and copy button.

Offering work back left these open (none is answered by a test; the hand
steps are 11 to 14 of
[docs/phase3-desktop-checklist.md](docs/phase3-desktop-checklist.md)):

- The desktop app: the Offers and Offer sections, the tools appearing and the
  engine's permission ask at their first use, the Copy ref button, and the
  pane's scroll position with the new sections.
- A relayed or slow link: the 30 s idle bound and the 10-minute wall clock
  against a real pack.
- The caps at real size (256 MiB, 200,000 objects, 1 GiB a room; tests
  lower them), and whether they are the right sizes.
- Linux and musl.
- Open choices built on their defaults, not yet confirmed by the owner: taken
  refs at room end, uncommitted work, a note, and refusing `.env`-like
  files.
- A take revoked after its ref was written deletes the ref, but its pack
  stays in `objects/pack` until `git gc` and still counts against the
  room's 1 GiB; "nothing was kept" there means no ref was kept.

One product question is open for later: a room over several repositories
(say, one person on the frontend and one on the backend). It can reuse the
per-guest relation: a guest that is not `same` for a repository is the case
that needs consent, given for that repository and that guest, as a full
copy is today.

## 15. References

- Plan: [docs/co-clauding-plan.md](docs/co-clauding-plan.md); identities:
  [docs/identity.md](docs/identity.md); Phase 0 sources:
  [docs/phase0/](docs/phase0/).
- Claude Code mods: https://code.claude.com/docs/en/plugins/mods/reference ·
  https://code.claude.com/docs/en/plugins/mods/events
- Cross-session messaging: https://code.claude.com/docs/en/cross-session-messaging
- Prior art: claude-share (Paradigm-Study/claude-share), a host/guest mod
  pair over a relay; read `docs/guide.md` and `docs/rules/*.md`, and check
  its LICENSE and TRADEMARKS.md before lifting code.
- iroh: https://crates.io/crates/iroh
