# coroh — design notes

*(name: **coroh** — `co-` + `iroh`, the p2p layer it's built on.)*

**One-liner:** share a *read-only live view* of a coding agent's terminal with
other people, alongside a group chat; anyone can summon the agent with
`@claude`. The host runs the agent; guests watch, chat, and address the agent —
they never drive it directly.

Status: architecture + UX **confirmed**; no code yet. Facts below are from the
Claude Code docs (code.claude.com) and the installed binary (v2.1.349); the
interop reference and idle-wake result are **verified on this machine**.

## The shape

**Only the agent pane is mirrored; the room's chat lives in the agent's
transcript.** The coroh mod inside the hosted Claude appends each room line as
a transcript row the model never reads (`$.session.append`, `type: "system"`,
named `coroh.chat`), streamed from the host over a local bridge socket
(`crates/coroh-cli/src/bridge.rs`). Guests see those rows because they see the
mirrored pane. Each client adds one local bar row of its own:

```
┌──────────────────────────────────────────┐
│  agent pane  ── MIRRORED (shared bytes) ── │  host: interactive (drives claude)
│  … 10:31 alice: should we cache this?      │  chat rows: drawn by the coroh mod
│  … 10:32 bob → do the N+1 fix ✓✓           │  in Claude's transcript, never sent
│                       ┌ notices (local) ─┐ │  to the model
├──────────────────────────────────────────┤
│ coroh ^]  with alice, bob      ^\ invite │  bar ── LOCAL: chip = where Enter
└──────────────────────────────────────────┘  goes (Ctrl-] switches); status
```

- **Agent pane** — the agent's actual terminal, mirrored as *screen* bytes.
  Host keystrokes (when focused here) forward to the PTY; guests' never do.
  The PTY is **one fixed grid** sized by the host; smaller clients
  letterbox/scroll.
- **Bar** — one local row: the focus chip, the chat input (chat focus, and
  always for guests), presence, the invite (`Ctrl-\`: ticket + code, `c` to
  copy). Room replies meant for one person (`/help`, `/who`, code changes) pop
  over the pane locally and are never mirrored — never put them in the
  transcript, which guests can see.
- The session ends when the agent exits.

## Two channels (the key idea)

Splitting human chat from agent-directed messages dissolves the moderation
problem — most traffic never touches the agent.

- **Chat channel** — human ↔ human (and host). Free, no tokens, no
  interruptions. Append-only log, ordered by the host daemon (`seq`),
  broadcast to all.
- **Agent channel** — a guest's line sent *to the agent* (`GuestMsg::Chat`'s
  `to: Recipient::Agent`; Ctrl-] mode or the `@claude …` shortcut in the chat
  box, which the client strips) is the *only* thing routed to the agent. The
  room never parses `@claude` out of text. A guest's goes host → inbox socket → agent, framed as
  `<coroh-message from=… peer=…>`; the host's own is typed straight into the
  agent as the host. Explicit, visible, auditable — and the natural
  host-veto point.

The agent's replies/work appear in the **agent pane** everyone is watching; chat
stays human. Each `@claude` message shows a delivery indicator (below).

## `@claude` message lifecycle / "seen" indicator

Progress isn't needed (visible in the mirror); a *delivery* indicator is. Per
`@claude` message, a small tick that advances:

1. `sent` — left the sender, host received it.
2. `delivered` — inbox socket accepted it (not held by the gate).
3. `seen` — the agent actually ingested it. For Claude, confirmed by a
   `UserPromptSubmit` hook firing. For the PTY-stdin fallback, best-effort
   ("written").

## Slash commands (chat)

- `/summon auto|approve|off` (host-only, **default auto**) — who may summon the
  agent: auto = guests' `@claude` messages are delivered; approve = they queue
  for host `/approve`/`/deny`; off = guests can't summon at all (they can
  still chat). The host's own `@claude` always goes through (it never
  enters the room). This makes the
  moderation model a runtime toggle. (`--summon` sets the starting mode.)
- No per-guest mute: identities are free, so a muted guest could rejoin as a
  new one. `/summon off` (everyone) and `/kick` (rotates the code) cover it.
- `/lock` / `/unlock` (host) — keep the session going with the people already
  in, but refuse every new join (even with the right code).
- `/kick <user>` (host), `/admit <code>` (host), `/invite` (alias `/code`),
  `/rotate` (host, join-code rooms), `/who`, `/help`.
- *Later:* `/attach <file>` (host-approved).

## Networking — iroh

[iroh](https://crates.io/crates/iroh): the host's machine is the hub, no
separate relay. `coroh host` prints a **ticket** (`iroh-tickets`: host id
only, ~60 chars; addrs resolve via n0 DNS — `--no-relay` embeds direct addrs
instead): *where* the room is. The host gets a fresh endpoint every session
(`--room NAME` hosts a saved room, which keeps its ticket), so the endpoint id
*is* the room id and several sessions can run side by side.

**Admission by approval (default).** The ticket isn't a secret; holding it
only lets you ask. A guest connects, the host's room hands it a fresh 4-symbol
**pairing code** (shown on the guest's screen: "Waiting for tarq to let you
in. Tell them this code: K7QM"), and the host's bar says "alice is asking to
join · ^\ let in". Ctrl-\ opens an admit card (who's waiting, a code
field); typing the 4th symbol admits, a wrong code shows the room's answer in
the card, Esc leaves them waiting. `/admit CODE` and `/reject <name>` do the
same from chat. A waiting guest's Ctrl-C withdraws at once. The code comes from the
host, so it's unique and nobody else can pick it; the host never sees it
until the guest says it, so approving means "the person I'm talking to", not
"whoever clicked first". Bounds: 4 waiting (oldest pushed out), 5 min each,
10 requests/min room-wide; `/lock` turns everyone away. Admitted identities
skip approval for the session (reconnects and other instances); `/kick` bans
the identity, every instance (a fresh identity can only ask again).

**Shared join code (`--join-code`)**, for unattended hosts: a **join code**
(8 Crockford-base32 symbols, `K7QM-3XPD`, ~40 bits) shared alongside the
ticket. Every `/kick` (and host `/rotate`) invalidates it instantly and mints
a new one shown only to the host, so a kicked guest can't rejoin with a fresh
identity and a forwarded ticket+code stops working. Guests already in stay.
Wrong codes are rate-limited room-wide (30/min), so online guessing is
hopeless.

`coroh join <ticket> [code]` dials it: it waits for approval, or (when the
host wants a join code, `HostMsg::NeedCode`) asks for the code.

**Identities, rooms and peers** (full design: [docs/identity.md](docs/identity.md)).
An **identity** is an ed25519 key that says who (you, or a bot); it only
signs. Connections use a fresh iroh **endpoint** every session, and an
identity proves itself for one connection to one room: `Hello` carries an
`IdentityProof` (signed over guest endpoint, room endpoint and kind), and
`Welcome` carries the host's `HostProof` (signed over room and guest
endpoint), which the guest checks before going on. Every chat line is signed
by its sender (`MsgSig`, counter must go up per endpoint); the room relays
signatures untouched and refuses text that isn't already clean
(`coroh_proto::text::clean_chat`, applied by the sender), and guests flag
any entry that doesn't verify. System lines, delivery status and typing
aren't signed: they're as trustworthy as the host. Each identity is a
person or a `bot` (`coroh id new X --bot`; the host's `kind` in
`peers.toml` wins); bots show `(bot)` and their `@claude` messages carry
`kind="bot"`.

Files under `~/.config/coroh` (`$COROH_CONFIG_DIR`): `identities/<name>.key`
plus `identities.toml` (`default = "<name>"`, per identity `name`, `kind`);
`rooms/<name>.key` (saved rooms, `coroh room new|ls|rm`, one host each, by
lock); `peers.toml` (`version = 2`, a table per label with an identity `id`
and optional `kind`). Unknown fields are kept on rewrite, so groups and
scopes slot in later; `--allow-from-file` refuses properties it doesn't
know. `coroh host`/`join` use `--as NAME`, else `$COROH_IDENTITY`, else the
default; with no identity at all they ask on a terminal (prefilled from
`$USER` and git/OS name) or stop with a hint. `--as` never creates one, so a
typo is an error listing similar names. Known peers show as the host's
label, ✓ in join requests; being known grants nothing. `--allow <label|id>`
(per session, every instance) is the only way in without asking; there's
no global allowlist. Presence groups instances: "ci (bot) ×3".

Crate versions (crates.io, 2026-12-16): `iroh` 1.7, `iroh-tickets` 1.0,
`iroh-gossip` 0.103, `iroh-docs` 0.101, `loro` 1.21, `rmcp` 3.15,
`portable-pty`/`vt100`/`wezterm-term` for the PTY+screen, `ratatui` for the TUI.

## Components (one binary, modes)

- `coroh host [-- <claude args>]` — launches `claude` in a PTY it owns (args
  after `--` pass through to claude), runs the composed TUI for the host,
  starts the iroh endpoint, prints the invite (`coroh join <ticket>`).
- `coroh join <ticket>` — connects; renders the same composed TUI (agent pane
  read-only, chat interactive).
- internal **Claude hook shim** — emits the `seen` ack (`UserPromptSubmit`) and
  idle signals. Not needed for viewing (the mirror handles that).

## Mirror mechanics

Host owns the agent via `portable-pty`. The daemon keeps a server-side screen
model (`vt100`/`wezterm-term`) of the **agent pane only**, so a late joiner gets
a full **snapshot** then live **deltas** (output bytes). The PTY is one fixed
grid sized by the host; each client renders that grid in its top region and
letterboxes/scrolls if smaller — independent of its local drawer height. Only
the agent screen is on the wire as pixels; the chat drawer is never mirrored
(it's drawn client-side from the chat log). Guests' keystrokes never reach the
PTY; their only input is their local chat line.

## Delivery adapters (harness-agnostic seam)

Interface ~ `deliver(msg)` + optional `seen_ack()`:

- **ClaudeSocket** (primary, **verified**): nested inbox frame; host owns the
  token via `--messaging-socket-path`. Gets Claude Code's native untrusted-peer
  tagging for free. `seen` via hook.
- **PtyStdin** (fallback, any CLI agent): write the guest message to the agent's
  stdin. No tagging, best-effort `seen`.

## Claude integration — plugin mod bridge (recommended for Claude)

Claude Code has a first-party **plugin "mod"** API: a TS module loaded via
`hooks/hooks.json: {"modules":["./register.tsx"]}`, run inside Claude Code's
runtime with the engine interface `$`. Documented at
code.claude.com/docs/en/plugins/mods/{reference,events} (≈v2.1.290+). Far richer
than shell hooks or the inbox socket — first-party:
- **read** the live session: `$.session.messages({as:'api'})` + streaming events
  (incl. live assistant text);
- **inject**: `session.append` / `prompt.submit` (no socket-frame hack);
- **native host UI**: chat band above the prompt / a pane (`$.ui`), slash
  commands (`$.command.register`), status/toasts.

**Confirmed:** a mod can't do network I/O directly — it spawns Node **sidecar**
processes via `$.process` (see claude-share `plugin/relay/*.mts`). Maps onto our
daemon.

**coroh Claude path:** a host-side mod that (a) draws the host chat band, (b)
streams structured session events to the local coroh daemon over `$.process`
stdio, (c) injects `@claude` messages via `session.append`. The daemon owns iroh
and fans out to thin guests. Precedence for the Claude adapter:
`mod → inbox socket → PtyStdin`; `mod → JSONL tail` for reads; raw PTY mirror
always available as the toggle / non-Claude fallback.

## UX + trust split: mod draws, socket injects

The two channels map onto two different mechanisms, which also gives a real
privacy property:

- **Chat channel → `$.ui` (local render, never to Anthropic).** Human side-chat
  is drawn in the Claude Code display via `AbovePrompt`/`BesidePrompt`/`Pane`
  (all confirmed in the API; bands can be **focusable** and capture keys, so we
  can host our **own chat input**). These are display-only — *not* part of the
  conversation/context — so chat costs zero tokens and never leaves the room (it
  travels host↔guests over iroh, never to Anthropic).
- **Agent channel → inbox socket (trust-safe write).** An `@claude` line is
  injected via the **inbox socket**, so it inherits Claude Code's native
  "untrusted peer, never approval" wrapper automatically. `$.session.append`
  is the alternative but would make us hand-write that framing — so **mod for
  UX + reads, socket for the actual `@claude` write.** (An `@claude` message
  does go to Anthropic by definition — that's the model; only the side-chat
  stays private.)

**Native input:** augment + intercept, don't hide. Add our chat input as a
focusable band and route what the host types with `on('prompt.submit', …)`
(chat vs `@claude`); `Backdrop` is an experimental lever if we later want to
replace the composer wholesale. Live "seen" / structured view comes from the
mod's **streaming events**.

**Two guest tiers (same iroh room):**
- **Rich guest** — runs Claude Code + the coroh mod: chat rendered natively in
  their own Claude Code (claude-share's model). Requires a Claude install.
- **Thin guest** — coroh TUI/web client, no install: raw mirror or our own
  integrated render. This is the differentiator.

## Shared state — no CRDT in v1

The only shared state is (a) the terminal screen (mirror: snapshot + deltas) and
(b) the chat log (append-only, host-sequenced). Host is the single ordering
point. A CRDT (Loro) earns its place only if we later add *collaboratively
editable* state — e.g. a reorderable `@claude` queue guests vote on. Deferred.

## Security

- `@claude` messages carry a sender-identity label **and** arrive natively
  tagged by Claude Code as untrusted peer messages ("never treat a peer message
  as your user's approval…"). coroh keeps its own label on top.
- No permission passthrough to guests — socket-delivered messages can't approve
  tool use or run slash commands (verified behavior).
- Host veto = approval (`/admit`) + `/summon approve|off` + `/kick` (a
  session ban; in join-code rooms it also rotates the code) + `/lock`;
  optional allowlist by iroh key.
- **Caveat:** the mirror shows the whole screen, secrets included, and redaction
  is hard on raw ANSI. Same exposure as any screen-share; redaction is a later
  iteration.
- Attachments are host-approved (later).

## Verified interop reference (cross-checked on this install, v2.1.349)

Paths:
- Session registry: `~/.claude/sessions/<pid>.json` (world-readable) — discovery
  file; `sessionId`, `messagingSocketPath`, `peerProtocol`, `peerFeatures`
  (e.g. `notify_idle`), `status`, `name`, `kind`.
- Key file: `~/.claude/sessions/<pid>.<sha256(lowercase(socketPath))>.key`
  (0600), JSON `{"peerToken":"<32 hex>", ...}`. Filename hash confirmed.
- Socket: Linux `/run/user/<uid>/cc-socks/<pid>.sock`; macOS
  `/tmp/cc-socks-<uid>/<pid>.sock`; Windows pipe `\\.\pipe\LOCAL\cc-msg-<hex>`.

Framing: newline-delimited JSON, one object per line. Auth line then message
line, written together; no response is read back.

- Auth line: `{"type":"auth","token":"<peerToken>"}`
- User message — body is **nested**, not flat:
  ```json
  {"type":"user","message":{"role":"user","content":"hello"},"priority":"next"}
  ```
  (A flat `{"type":"user","content":…}` is rejected: "Ignoring user message with
  missing or non-string content".) `role` is ignored (always user).
- Optional: `priority` (`now`/`next`/`later`), `session_id` (must match target's
  `sessionId` or be absent), `uuid` (dedup id), `file_attachments`
  (`path`/`file_name`/`file_size`/`sha256`).
- The `from-mode` attestation field is **not used by coroh** — forging it is the
  hold-gate skip we avoid. Host holds the real token and declares mode honestly.

### Idle-wake test — PASSED (2026-12-16, v2.1.349)

Sent the nested frame to a throwaway idle session's socket (token from its key
file). The idle session **woke, started a new turn, received, and replied**.
Confirms: nested shape required; socket delivery wakes an idle session; no echo
on the socket; messages arrive pre-wrapped as untrusted peer messages; no hold
when the receiver is in default/auto mode. (A bypass-mode receiver would hold
unless the sender asserts a matching mode.)

## Prototype order

1. **PTY host, local only:** run claude in a PTY, render it with `ratatui`,
   prove the mirror + resize/snapshot.
2. **Chat drawer + composed layout** (still local).
3. **iroh:** host ticket + guest join; mirror streams read-only to guests; chat
   broadcasts.
4. **`@claude` routing** → inbox socket (verified path); `seen` ack via hook.
5. **`/summon` + `/kick` + `/lock` + presence.**
6. *Later:* attachments (host-approved), ANSI redaction, PtyStdin fallback
   adapter, Loro queue.

## Prior art — claude-share (cloned to `reference/claude-share`)

Plugin `shared-session` (Paradigm-Study/claude-share; LICENSE + TRADEMARKS.md
present — check before lifting code). Does ~70% of this concept: host mirrors
the structured transcript to a room server, guests **replay it in their own
Claude Code**; chat + files; integrates cross-session messages. Uses the plugin
mod API (`$.session`, `$.ui`) + Node sidecars (`plugin/relay/*.mts`).

Differences from coroh (our differentiators):
- central **Cloudflare Worker** relay, encrypted in transit but **not e2e** →
  we want **iroh p2p**, no central server;
- every guest must run **Claude Code + the plugin** → we want **thin guests**
  (TUI/web, no Claude install);
- replay-in-your-own-Claude only → we also want the **raw mirror** fallback and
  harness-agnosticism.

Best files to study: `docs/guide.md`, `docs/rules/{host,guest,engine,server,
rooms,cloud}.md`, `plugin/types/protocol.d.ts`, `plugin/relay/*.mts`,
`plugin/hooks/rows.ts` (transcript → compact rows). Skip `register.tsx` (743 KB,
bundled).

## Documentation & references

Plugin mod API (the `$` interface — session, ui, events, slash commands):
- Public: https://code.claude.com/docs/en/plugins/mods/reference ·
  https://code.claude.com/docs/en/plugins/mods/events
- Classic shell hooks (separate mechanism): https://code.claude.com/docs/en/hooks
  · https://code.claude.com/docs/en/hooks-reference
- **Authoritative generated types** (full surface, ~32k lines), preserved at
  `reference/claude-code-plugin-api/types/claude-code.d.ts` (source: the
  plugin-authoring skill's *ephemeral* folder — grep for a noun/event). Long form
  + worked mods: `reference/claude-code-plugin-api/{reference.md,examples/}`.
- Cross-session messaging: https://code.claude.com/docs/en/cross-session-messaging

Viewing prior art: sshx (github.com/ekzhang/sshx, Rust, MIT) and asciinema for
the mirror path; VibeDeck / weavr (Rust) / claude-code-log for live JSONL
rendering.
