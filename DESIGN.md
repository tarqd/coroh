# coroh: design

*(name: **coroh**, `co-` + `iroh`, the p2p layer it's built on.)*

## 1. Status

coroh is being rebuilt for **co-clauding**: two people, each in their own
Claude Code session, connected over iroh. The plan, its decisions and its
phases are in [docs/co-clauding-plan.md](docs/co-clauding-plan.md). This file
says what is decided and what is built; it does not repeat the plan.

Phase 0 (probes) and Phase 1 (clear the ground) are done. What is built today
is the shared core: identities, admission, chat, the bridge, and a line-mode
CLI standing in for the mod and daemon that Phase 2 adds.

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

- **Where a guest may join from:** a session inside the same repo, or one
  inside no repo. A session in a different repo is refused. "Same repo" is
  checked by shared history, never by remote URL.
- **History for a guest with no clone:** the current commit without history
  by default; full history needs the host's approval.
- **Not handled at first, and said so in the UI:** submodules, LFS,
  line-ending filters.
- **Guest tools (Phase 2):** search over the rows the guest already holds,
  and a summary run on the guest's own model. The guest's model is never
  called on the host's behalf.
- **The mod does nothing in sessions that are not sharing.**
- **Later, not planned in detail:** sending work back (a guest's branch
  offered to the host as a ref), "ask the session" (a fork on the host's
  model, with its own gate), a resolver entry for `*.localhost` where the
  browser defers to the system, and a coroh-owned guest client for people
  without Claude Code. See [Later](docs/co-clauding-plan.md#later).

## 4. Architecture (planned)

```
host's Claude Code                         guest's Claude Code
  coroh mod  ── bridge socket ──┐       ┌── bridge socket ──  coroh mod
                                │       │
                         coroh daemon ─ iroh ─ coroh daemon
                         (room, gix)           (worktree, gix)
```

- The **mod** draws the room pane and the row above the prompt, turns
  transcript rows into wire rows (host), and offers the guest's tools.
- The **daemon** runs detached (a mod reload doesn't end the room), owns the
  iroh endpoint, the [`Room`](crates/coroh-room/src/lib.rs) state machine and
  git transfer (`gix`), and listens on a Unix socket in a private directory.
- The **bridge** is the mod's link to the daemon (§8).

None of this is built yet; Phase 2 adds the daemon and the mod.

## 5. What is built today

| Crate | What it is |
| --- | --- |
| [coroh-proto](crates/coroh-proto/src/lib.rs) | Wire types, codec, signatures, text cleaning. |
| [coroh-net](crates/coroh-net/src/lib.rs) | iroh transport: tickets, the host endpoint, dialing, framed streams. |
| [coroh-room](crates/coroh-room/src/lib.rs) | The room, sans-IO: admission, chat, presence, kick, lock, join codes. Also the parked inbox-socket adapter ([delivery.rs](crates/coroh-room/src/delivery.rs), §11). |
| [coroh-cli](crates/coroh-cli/src/main.rs) | The `coroh` binary: identities, saved rooms, known peers, `host`, `join`, the bridge. |
| [coroh-testkit](crates/coroh-testkit/src/lib.rs) | Dev-only: a mock Messages API, a throwaway Claude Code home, a PTY driver. |

Each crate's `lib.rs` (or `main.rs`) module doc is its contract.

**Commands** (`coroh --help` is authoritative): `coroh id` (identities),
`coroh room` (saved rooms, which keep their ticket), `coroh peer` (labels
for other people's identities), `coroh host`, `coroh join <ticket> [code]`,
and the hidden `coroh bridge watch`.

**Line mode (interim).** Until the mod exists, `coroh host` and `coroh join`
are a plain line interface, so the room can be used and tested end to end:

- stdin: each line is a chat line or a `/command` (the host's `/help` lists
  them).
- stdout: the room, one entry per line (formats in
  [lineio.rs](crates/coroh-cli/src/lineio.rs)): `[name] text` for chat
  (continuation lines indented), `* text` for system lines (joins, leaves,
  kicks, lock), `- text` for notices meant only for you (command replies,
  join requests, the new join code).
- stderr: status, prefixed `coroh:` (the ticket, the bridge socket path,
  "joined as …", "session ended.").
- Stdin EOF stops input but keeps the session. Ctrl-C or SIGTERM ends it:
  the host closes the room and removes the bridge directory; a guest says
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
  approving means "the person I'm talking to". Waiting requests are bounded
  in number, age and rate (`MAX_REQUESTS`, `REQUEST_TTL_MS`,
  `REQUEST_RATE_MAX` in coroh-room). Admitted identities skip approval for
  the rest of the session.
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
  under `HELLO_MAX` bytes, later frames under `GUEST_FRAME_MAX`, at most
  `MAX_PENDING` connections before Hello, `SEND_TIMEOUT` per write, eviction
  when a guest's queue (`GUEST_QUEUE`) fills. Room level: names, line length
  and lines per message are capped, chat is rate-limited per identity, and
  the log keeps `LOG_CAP` entries (constants in coroh-room).

## 7. Wire protocol v7 (built)

[coroh-proto](crates/coroh-proto/src/lib.rs): postcard frames, length
prefixed, on one bidirectional QUIC stream per guest (ALPN in
[coroh-net](crates/coroh-net/src/lib.rs)). Versions must match exactly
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
- **Room kind** (`RoomKind`): `Chat` today; `CoClaude` is reserved for
  Phase 2's shared sessions. A client that can't handle the kind it joined
  leaves; this build's `coroh join` refuses anything but `Chat`.
- **Signed chat:** each line is signed by its sender over
  `"coroh-msg-v2" ‖ room ‖ sender endpoint ‖ seq ‖ text`, with `seq` going up
  per endpoint. The room relays signatures untouched and refuses text the
  sender didn't already clean (`coroh_proto::text::clean_chat`). System lines
  and typing aren't signed: they are as trustworthy as the host.
- v7 dropped the recipient from chat lines and signatures, and everything
  that served the terminal mirror and `@claude` delivery (snapshots, output,
  resize, agent exit, delivery status, summon), and added the room kind to
  `Welcome`. Phase 2 adds transcript rows; Phase 3 sync messages; Phase 4
  forwarding.

## 8. Bridge (built; grows in Phase 2)

[bridge.rs](crates/coroh-cli/src/bridge.rs): `coroh host` listens on a Unix
socket in a fresh 0700 directory (removed when the session ends) and prints
its path on stderr. Newline-delimited JSON; the client's first line is its
request, dispatched on `t`. Today there is one request, `watch` (every kept
chat entry after `after`, then live ones); anything else is closed without a
reply. Only what every guest sees crosses the bridge, never host-only
notices. `coroh bridge watch` is the client (`--socket`, default
`$COROH_BRIDGE`), kept as the fallback for probe 2.

Phase 2 makes it the mod's link to the daemon: write requests (send a line,
admit, kick, …) and maybe HTTP framing, since a mod can reach a Unix socket
over HTTP (§12).

## 9. Phases

The phases, their steps and their "done when" are in
[the plan](docs/co-clauding-plan.md#phase-0-probes). In one line each:

- **Phase 0, probes:** done; results below.
- **Phase 1, clear the ground:** done. Terminal sharing, summon and delivery
  are gone; proto v7 carries the room kind; CI runs what remains.
- **Phase 2, host shares, people chat:** the daemon, binary delivery, the
  host and guest mods, guest tools.
- **Phase 3, code sync:** same-repo check, the guest's worktree, fetch and
  peek tools, staleness, history.
- **Phase 4, port forwarding:** explicit per port, raw TCP over iroh, shown
  as `<port>.<room>.coroh.localhost`.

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
**On the desktop app.** The probe mod was installed at user scope and typed
by hand into a Code session of the desktop app (same day, same version, real
model, one Mac). Slash commands had to be typed there: a `/probe` line sent
from another session arrived as ordinary text.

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

## 10. Security

- **Admission is the boundary.** Being admitted means being trusted to read
  (plan decision "Trust"). Approval, signed identities, kick and lock are
  the controls (§6).
- The ticket is not a secret in approval rooms; in join-code rooms the code
  is, and it rotates on every kick.
- Peer text is untrusted everywhere it is shown: the room sanitizes names
  and lines, the CLI strips control characters before printing, and guests
  verify every signed line.
- The bridge socket's directory mode (0700) is its only access control.
- Planned: rows pass `$.session.redact` before leaving the host; tool
  results are off unless the host turns them on; peek tools refuse paths
  that lead outside the project; forwarded ports are explicit and checked on
  every stream; the share prompt says plainly that a guest becomes
  "localhost" to a forwarded server.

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
- Mods load with `--plugin-dir` (and from a marketplace install).

## 13. Testing and CI

The plan's testing approach is under
[Testing](docs/co-clauding-plan.md#testing). What runs today:

- `cargo test --workspace`: sans-IO room tests, proto and net tests, CLI unit
  tests, and [tests/room.rs](crates/coroh-cli/tests/room.rs): real `coroh
  host`/`coroh join` processes over loopback (approval, chat, the bridge,
  lock, kick, join codes and rotation, and hostile frames from a raw dialer).
- With a `claude` on PATH (required in CI with `COROH_E2E_REQUIRE_CLAUDE=1`,
  skipped otherwise): [mock_claude.rs](crates/coroh-testkit/tests/mock_claude.rs)
  (the kit itself) and
  [claude_socket.rs](crates/coroh-room/tests/claude_socket.rs) (§11). Both
  use the mock Messages API: no key, nothing billed.
- CI ([.github/workflows](.github/workflows)): fmt (advisory), clippy and
  tests on Linux and macOS, an MSRV check, and the Claude-dependent tests on
  the pinned Claude Code; the same tests run weekly against the latest
  release and open an issue on failure.

## 14. Open questions

In [the plan](docs/co-clauding-plan.md#open-questions).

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
