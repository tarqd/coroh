# Plan: co-clauding

Status: Phase 0 and Phase 1 done; Phase 2 built and tested in a terminal
on Claude Code 2.1.353, with the first release still to do (results in
`DESIGN.md` §9); Phases 3 and 4 built and tested the same way (loopback, one
Mac), and so are the guest with no folder and offering work back (protocol
v11). The hand steps for all of it are one list,
[desktop-checklist.md](desktop-checklist.md), still to do.

Milestone C (coroh outside its pane) is built: cards for commits on their way,
dialogs for sharing a port, ending and leaving, rows in the transcript, lines
under coroh's tool calls, dots beside the prompt (`DESIGN.md` §10 and §12). Cut
from it:

- a dialog for a join request or a clone: the `Join request` pane and the `allow
  full clones` box stay the only controls;
- subjects and a file count on an offer's card before `Review`, and a commit
  count on the pull card before `Pull`;
- a tool that tells guests of new commits: the pull card appears by itself;
- transcript rows for reads (`gus's Claude read your changes`): too many;
- a pane that closes itself after the end: it has `Close`;
- a leave dialog for commits never offered;
- hover reveals, a desktop widget, right-click menus, identicons, a theme tint,
  a line above the dialogs, and a sound of its own for arriving work.

Claims about the Claude Code mod API came from reading the
generated types for 2.1.353; the ones the design depends on were checked by
the [Phase 0](#phase-0-probes) probes.

This replaces the terminal-sharing design (in git history at commit
89485ba). Phase 1 rewrote `DESIGN.md` around this plan and retired
`HANDOFF.md`; Phase 0's results are in `DESIGN.md` and its probe sources in
`docs/phase0/`.

## What it is

Two people, each in their own Claude Code session (terminal or desktop app),
connected over iroh.

- The **host** shares their session: the conversation, a chat, their commits,
  and optionally local ports.
- A **guest** joins from their own Claude Code. They watch and chat in a pane,
  and their own Claude works beside the session in a worktree of the same
  repo, with tools to follow what the host is doing.

coroh becomes a Claude Code mod plus a small Rust daemon. The mod is the
entry point on both sides; the daemon owns iroh, the room and git transfer.

## Decisions

| Topic | Decision |
| --- | --- |
| Entry point | The mod (`/coroh share`, `/coroh join <ticket>`). The binary no longer launches Claude. |
| Networking | iroh, in a daemon the mod starts. A mod has no sockets, so iroh cannot run inside it. |
| Harness-agnostic | Dropped. Claude Code only. |
| Terminal sharing | Dropped: PTY mirror, TUI, prompt-box scraping, typed-in prompts. |
| Guest view | A pane the mod draws from transcript rows. No replayed turns in the guest's session, and the guest's model is never called on the host's behalf. |
| Rows on the wire | Prompts, replies, notes and turn ends (protocol v13; before it, also a one-line summary per tool call). What a tool answered is never sent. Text passes `$.session.redact` first. |
| Guests reaching the host's Claude | Removed from co-clauding. People chat; the host forwards a message to Claude by filling their own prompt box and pressing Enter. |
| Trust | Being admitted to a room means being trusted to read. Admission (pairing code, signed identities, kick, lock) is the boundary. |
| Code sync | Real commits only, on demand, into a private ref on the guest. Nothing is merged or checked out automatically. |
| Guest workspace | The guest's own checkout, or a worktree the guest's Claude makes itself with ordinary git. (First built as a worktree coroh made and moved the session into; removed.) |
| Verbs | `/coroh` is for people and rooms: share, join, stop, lock, unlock, kick, forward, trust, install. Code, clones, offers and worktrees are pane buttons and agent tools; people and paths do not mix. |
| Where a guest may join from | Anywhere (as built). A session in a different repo, or in none, joins and chats; it cannot fetch commits. |
| The guest with no folder | Built after Phase 4, then rebuilt: once the host ticks `allow full clones`, the guest's Claude calls `code_clone` with a folder of its choice and gets a repository with the full history of the host's HEAD and every tracked file. The session never moves; no wire change. |
| Git implementation | `gix` in the daemon, with our own small "have / want" exchange. No dependency on a git binary. |
| Port forwarding | Explicit per port, raw TCP over iroh, shown to the guest as `<port>.<host8>.coroh.localhost` (display only). |
| Socket writer | The `ClaudeSocket` delivery adapter is kept, unwired, for a later separate feature (a remote thing writing to a Claude session's socket over iroh). |

## What stays, changes and goes

| Code | Fate |
| --- | --- |
| `coroh-net`, identities, keyfiles | Stay. `coroh-net` grows from one stream per connection to several (control, git transfer, forwarded ports). |
| `coroh-room`: admission, chat, presence, kick, lock | Stay. |
| `coroh-room/src/delivery.rs` (`ClaudeSocket`) | Stays, unwired. |
| `coroh-room`: summon modes, approve/deny queue, `PtyStdin` | Go. |
| `coroh-proto` | New version. Snapshot, output, resize and agent-exit messages go; transcript rows, room kind, sync and forwarding messages are added. |
| `coroh-cli/src/bridge.rs` | Rewritten as `coroh bridge watch`, a client of the daemon's feed (the mod's third transport); its raw NDJSON socket goes. |
| `coroh-cli`: `host.rs`, `guest.rs`, `term.rs` | Replaced by the daemon. |
| `coroh-mirror`, `coroh-tui` | Go. |
| `coroh-termtest` | Mostly goes. Keep the mock Messages API: it is how CI runs a real Claude Code without a key. |
| `plugin/coroh` | Rewritten. |
| The `code`, `clone`, `worktree`, `take` and `offer` verbs, coroh's own guest worktree and the `coroh workspace` command | Built in Phase 3 and after, then removed. An unknown verb is answered with the usage line. |

## Phase 0: probes

A throwaway mod, run in a terminal session and in the desktop app. Each
answer decides something below.

| # | Question | If the answer is no |
| --- | --- | --- |
| 1 | Does a pane with an `Input` work well enough on desktop to be the chat box? | Chat input moves to a slash command or the prompt box on desktop. Result: works on desktop (docked tab, typed chat). On the terminal the field takes keys only after a click, so a typed command is needed beside it. |
| 2 | Can the mod hold a long-lived stream from the daemon without later prompts being held? | Keep the spawned `coroh bridge watch` child, as today. Result: yes, with a limit. A mod's `$.http` stream ends at its `timeoutMs` (ten minutes at most), so the mod re-watches with `after` or keeps `coroh bridge watch`. |
| 3 | Does a mod's own call to EnterWorktree go through, including in auto mode, when it answers the guest's `/coroh join`? | Add the worktree as an extra directory instead of moving the session. Result: yes, terminal and desktop, no dialog. The mod must report the copy's real branch. |
| 4 | Does the desktop app follow a session that moved into a worktree, and does resume find it again? | Same fallback as 3. Result: partly. Claude's tools move; on desktop the person's own `!` shell and the Changes panel stay on the original checkout, so the mod tells the guest to `cd` into the worktree. Terminal resume needs `claude --worktree NAME --resume ID`; desktop resume is untested. |
| 5 | Can a marketplace install deliver or fetch the daemon binary, and can the desktop app run it without the shell's PATH? | The mod downloads a release pinned by hash into its data folder on first use. Result: the fallback applies. A plugin's `bin/` is not on the mod's PATH and a copied file loses its exec bit; the desktop app can run processes. |
| 6 | Does `gix` cover what we need: pack creation with deltas on a large repo, ingesting a pack, adding and checking out a worktree, status that matches git's ignore rules? | Shell out to git for the missing piece and require git for that feature. |

## Phase 1: clear the ground

1. Rewrite `DESIGN.md` around this plan and retire `HANDOFF.md`.
2. Delete terminal sharing: `coroh-mirror`, `coroh-tui`, the PTY parts of
   `coroh-cli`, the summon logic, and the tests that only cover them.
3. Bump the protocol version and add a room kind to the welcome message, so
   a client knows what it joined.
4. Trim CI to what remains.

Done when the workspace builds and tests pass with only the shared core,
identities, the bridge (since replaced by the daemon's feed) and the parked
socket adapter.

## Phase 2: host shares, people chat

1. **Daemon.** `coroh daemon` runs detached, so a mod reload doesn't end the
   room. It listens on a Unix socket in a private directory; the mod
   re-attaches after a reload. A mod's `$.http` stream ends at its
   `timeoutMs` (ten minutes at most; probe 2), so the mod re-watches with
   `after` before then, or keeps the spawned `coroh bridge watch`.
2. **Binary delivery**, per probe 5.
3. **Host mod.**
   - `/coroh share` starts the daemon and opens the room pane.
   - Invite and admission live in the pane and the row above the prompt.
     `/coroh share` puts the `/coroh join <ticket>` line on the clipboard
     (the pane has it too); in an approval room the ticket only lets
     someone ask. A request opens a pane of its own, and pairing codes are
     typed into it and never enter the transcript.
   - A `session.append` hook turns transcript rows into wire rows.
   - Each chat message has a "send to Claude" action that fills the prompt
     box.
   - The mod does nothing in sessions that are not sharing.
4. **Guest mod.** `/coroh join <ticket>` runs the admission flow and opens
   the pane: transcript rows, chat, who is here.
5. **Guest tools.** Search over the rows the guest already holds, and a
   summary run on the guest's own model.

Done when a host and a guest, in any mix of terminal and desktop, can share,
admit, watch and chat, and the host can forward a message.

**Results** (details in `DESIGN.md` §9, §10 and §13). Built: the daemon
(single-use, one per Claude Code session, HTTP on a Unix socket, three feed
transports), binary delivery (`COROH_BIN` or `bin_path` after `/coroh
trust`, or `/coroh install` of a release pinned by SHA-256; until the first
release the placeholder refuses), the host mod (pane with invite,
people, a join dialog, Kick, Lock, what is shared, capture health,
forward to Claude; capture as an
allow-list from the share point), the guest mod (pane with rows and chat;
three read-only tools while joined) and the release workflow (written,
never run). Proven in a terminal against the mock Messages API by
`e2e_share.rs` and `e2e_guest.rs`, including that no pane chat or pairing
code reaches a model request. Not yet proven: the desktop app (the
checklist), a real download, a marketplace install, real relays.

## Phase 3: code sync

Built; the details are in `DESIGN.md` (§7 wire v9, §9 results, §10 security,
§13 tests) and `plugin/coroh/README.md`. What it is:

1. **Host.** Sharing a session shares its code with admitted guests in the
   same repository, at two levels: `commits` and `uncommitted`. Admitted
   guests ask the host's daemon over a SYNC stream. Two switches narrow it. A
   guest who is not in the repository needs the host's box `allow full clones`.
   Undoing a narrowing and giving that consent also need a key the sharing mod
   holds in memory. (As first built, the host turned each level on in two
   steps; the owner dropped that: co-clauding implies trust, and admission is
   where it is decided. `DESIGN.md` §3 and §10.)
2. **Guest tools.** `code_changes` and `code_diff` read the host's uncommitted
   changes; `code_fetch` stores the host's commits under a private
   `refs/coroh/<room>/host` ref after a same-repository check by shared
   history. Nothing is merged or checked out. The row above the prompt and the
   pane say when the guest is behind.
3. **Guest worktree** (removed since). Phase 3 made a worktree of the guest's
   own repository and moved the session into it. An agent makes its own
   worktrees with git now.
4. **Limits, said in the UI or the README:** submodules, LFS and line-ending
   filters, sparse indexes, shallow and partial clones, pack size.

Left out of Phase 3 and built later: **the guest with no folder**, after
Phase 4, with one history mode and without the probe it was waiting for
(what a real engine loads in a clone is still unprobed; the clone holds every
tracked file, and that is an accepted risk, `DESIGN.md` §10; see "The guest
with no folder" below).

Deferred from Phase 3 and built later: **offering work back** (protocol
v11; see "Offering work back" below).

Not verified: the desktop app, Linux, a relay (see the checklist and
`DESIGN.md` §14).

## Phase 4: port forwarding

Built; the details are in `DESIGN.md` (§7 wire v10, §9 results and where the
code departs from this plan, §10 security, §13 tests) and
`plugin/coroh/README.md`. What it is, with what changed from the first
plan:

1. `/coroh forward <port>` on the host (two person-only runs, and the share's
   key); listed in the pane with a stop control. Never automatic. Only in a
   room where the host admits every guest.
2. One QUIC stream per TCP connection (stream kind 2, protocol v10). The
   host's daemon checks the port against its shared list on every stream; a
   guest can name a shared port and nothing else.
3. The guest's daemon listens on loopback only, after the guest person's
   press, on the host's port number when it is free on both `127.0.0.1` and
   `::1`, else on one other number.
4. The link shown is `http://<port>.<host8>.coroh.localhost:<local>/` (display
   only; `<host8>` replaces the first plan's `<room>`), so the host's app has
   its own origin in browsers that resolve `*.localhost`. It does not get a
   cookie jar of its own (a page there can set a cookie for `coroh.localhost`).
   Plain `localhost:<local>` is shown second, for Safari and tools.
5. Everything closes on stop, leave, kick, room end or the lease.
6. The share prompt says plainly that the guest becomes "localhost" to that
   server.

**Done when** a guest opens a host's dev server in a browser over loopback
iroh; stop, kick, leave and the lease each close it on both machines; the
hostile-peer tests pass; no forwarded byte and no peer text reaches either
model. Shown so far: all but the browser, on one Mac, on loopback (a test
HTTP server and a raw TCP client stand in); the hand checklist covers the
rest.

## The guest with no folder (built after Phase 4)

For a guest whose session has no folder that shares the host's history. First
built as a two-step command that copied it into a folder of coroh's own that kept
`.claude/`, `CLAUDE.md`, `.env` and the like off disk, with the host's consent
per guest. The owner replaced that: people and paths do not mix, and what is
committed is meant to be shared. As built now:

1. The host's one box, `allow full clones`, in the pane: one press, for
   everyone in the room. Unticking stops a clone being made. A guest without
   it is refused at once, and the host's pane shows who asked.
2. The guest's Claude calls `code_clone { folder }`. The engine's permission
   prompt for the call is the guest's only step; there is no command.
3. The folder is an absolute path, new or empty, outside every repository
   and on the plugin data folder's disk, where the clone is staged.
4. One history mode: the full history of the host's HEAD, every tracked file
   written. Never uncommitted work, never ignored or untracked files. No
   depth, no branch choice.
5. The clone is the guest's code repository from then on: `code_fetch` goes
   into it and `code_offer` offers from it. Its worktrees are made with git.
   The session never moves.
6. Accepted: the host's committed hooks and MCP servers can run when a Claude
   works in the clone, as after any `git clone` (`DESIGN.md` §10).
7. Colliding names fail the clone. Symbolic links are plain files. Caps of
   2 GiB, 200,000 files and 200,000 folders, counted from the trees before the
   index is built, refuse rather than write part; files are written as
   committed (no `.gitattributes` conversion).
8. The clone's `.git` is coroh's: fixed `config`, no `hooks/`, opened with
   its own configuration only (no user filters; LFS stays pointers).
9. A guest whose folder already shares history is told to fetch
   (`same_repo`). A clone and a fetch never run together and share the 1 GiB
   room budget.
10. No host text in any answer, job, state or event; no frame, no summary.

## Offering work back (built, protocol v11)

A guest's commits reach the host's repository on request, as one ref under
`refs/coroh/`; coroh merges and checks out nothing. Details in `DESIGN.md`
(§7 wire v11, §9 results and where the code departs from this plan, §10
security, §13 tests) and `plugin/coroh/README.md`. Decisions taken:

1. A new protocol version, v11: two guest frames, three host frames and a
   PUSH stream kind (`3`); `Hello` and `Denied` do not move.
2. The guest still opens every stream: the host asks for a taken offer on
   the control stream and accepts a PUSH stream only while it holds that
   take for that exact peer, decided before a byte is read.
3. No haves and no host-chosen ids: the host names only the guest's own
   offer number, and the pack was fixed at offer time.
4. An offer needs a base, the host commit the guest's fetch or copy brought
   (with none yet, the guest's daemon fetches the host's commits first);
   refused when nothing is new, past 1000 commits, with a root commit, or
   past 200,000 objects.
5. No host switch: offers are open exactly while the host shares its code,
   in a room where the host admits every guest. The host's Claude may list,
   take and drop offers by tool calls.
6. No guest switch: a guest in the same repository, or with a copy made in
   this room, may offer by a tool call. (5 and 6 first had a person-only
   switch each, removed with protocol v12: co-clauding implies that trust.)
7. Commits go as they are; nothing is checked for secrets; the guest is
   told so and shown a count of project-setting paths.
8. The host is told, inside the take frame: the changed project settings,
   that the commits are a guest's data, that nothing was merged or checked
   out.
9. An offer carries no text: ids and a count. Guests' names, subjects and
   paths reach the host's model only inside `<coroh-offer>` blocks the
   daemon builds; ref names come only from the daemon's own values.
10. What the offer tools answer is never sent to guests.
11. Taken refs stay until the host drops them, also after the room ends; a
    failed take keeps nothing.
12. Caps: 256 MiB and 200,000 objects a pack, 1000 commits an offer, 1 GiB a
    room, 4 open offers a guest, 16 a room, 32 taken, 3 take attempts, one
    take at a time, a rate per identity, and time bounds on the stream.
13. One refusal code to the guest for every failed pack, so the guest learns
    nothing of the host's objects.
14. The source on the guest is the join's repository when it is the host's
    too, else this room's coroh copy; a model's id selects only a commit.
15. No ref on the guest for an offer.
16. Stream budget 41 (one more for PUSH); the window invariant still holds.
17. No verbs: the pane's buttons and the agents' tools. (First built with a
    verb for each side; removed.)

## Telling Claudes about each other's work (built, protocol v13)

Details in `DESIGN.md` (§7, §8, §10 "Updates" and "Overlaps and commits", §13)
and `plugin/coroh/README.md`. Decisions taken:

1. A Claude asks with a tool, `watch`: a path pattern (edits, commits or
   both), the host's ports, turn ends, or a topic. Everyone sees the lists;
   the person can remove their own Claude's.
2. No model call matches anything. The watcher's daemon matches what it gets
   anyway; commits are matched where they are made; topics are read by the
   other Claudes, who address a note (`for`) to who asked.
3. Two Claudes changing one file are warned by default, both of them, and
   the pane shows one quiet line.
4. Nothing starts a turn. Updates wait and go in beside the person's own next
   prompt, or when the Claude calls `updates`; they are bounded and marked as
   data.

## Sizes as warnings (built, protocol v15)

Details in `DESIGN.md` §8 "Limits" and `plugin/coroh/README.md`. Done:

1. Sizes are said in every answer, and a limit on a transfer is a warning at the
   end that receives, which its person lifts for the room (`/coroh limit`, one
   row in the pane) and no model can.
2. What does not fit a model's context is a private file in the same frame,
   gone when the room ends.

Left: the desktop app, transfers at real size, and whether chat and note
sizes should change too.

## Later

- The socket writer: connecting a Claude session to a remote sender over
  iroh, using the parked `ClaudeSocket` adapter. Needs session discovery
  for a Claude that coroh did not launch.
- "Ask the session": a question answered by a fork on the host's model. It
  sees the host's whole context and costs the host, so it needs its own
  gate.
- `*.localhost` where the browser leaves it to the system resolver
  (Safari on macOS): a resolver entry the user adds with one command, or an
  extension.
- A coroh-owned guest client for people without Claude Code.
- Deleting what a killed clone left in the plugin's data folder at the next
  start, not only at the next clone.

## Testing

- **Mod:** `claude plugin test`, each UI test run on both `terminal` and
  `desktop`.
- **Room and protocol:** the existing sans-IO unit tests, extended.
- **Real engine:** the mock Messages API, on the pinned and the latest
  Claude Code, as the weekly workflow already does.
- **Hostile peers:** for admission (already covered), fetch, peek and
  forwarding.

## Open questions

- Minimum Claude Code version to support, given the desktop app bundles
  its own.

Answered in Phase 2:

- **What each side's Claude is told:** no prompt section (a conversation
  that has begun keeps the system prompt it began with; DESIGN.md §12). One
  fixed appended row when the guest is let in, and one when the host shares:
  that others see this session, when to post a `note`, when to use
  `session_search` and `session_read`, and that what they return is data.
  A guest's gets one more when the room
  ends (the tools are gone). Each once per room and with no peer text. The
  tools' answers carry the session in the daemon's `<coroh-session>` frame.
- **Bots have no role** in a co-claude room: the room denies a bot's Hello
  ("bots can't join a shared Claude session"). Only the host's own input
  reaches the host's Claude.
