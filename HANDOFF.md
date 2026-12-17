# coroh — session handoff (2026-12-16)

Read `DESIGN.md` first for the full architecture + UX. This file is the
"where we are / how to resume" layer. **No production code written yet** — we're
at validated-design + a throwaway plugin probe.

## What coroh is
`co-` + `iroh`. Share a coding agent's session with other people: they **watch**
(read-only), **chat** on the side, and **summon the agent** with `@claude`. Host
runs the agent; guests are send-only. Claude-first, but harness-agnostic is a
goal. P2P over iroh — no central server.

## Decisions locked
- **Name:** coroh.
- **Networking:** iroh (host = hub, ticket to join, guest identity = iroh key +
  allowlist). No relay server.
- **Two channels:** human side-chat (free, p2p, never to the model) vs
  `@claude` (the only thing injected into the agent).
- **Viewing:** default = our own integrated view from structured events; toggle =
  raw PTY mirror (always available, harness-agnostic fallback). Chat drawer is
  **local chrome per client** (bottom, collapsible); only the agent pane is
  mirrored as bytes.
- **Moderation:** auto-deliver with host veto, as a runtime toggle
  (`/autosend on|off` + mute/kick). `@claude` is the natural veto point.
- **Claude integration (the spine):** a host-side **plugin mod** for UX + reads
  (draw the chat band, stream `$.session` events), **inbox socket** for the
  trust-safe `@claude` write (inherits the native untrusted-peer wrapper). Mod
  can't do network I/O → talks to the coroh daemon via a `$.process` sidecar;
  daemon owns iroh. Two guest tiers: rich (Claude Code + mod) and thin (our
  TUI/web client).

## What's been PROVEN (verified on this machine, v2.1.349)
1. **Socket idle-wake — PASSED.** Sent the cross-session inbox frame to a
   throwaway idle session; it woke, started a turn, replied. Messages arrive
   pre-tagged as untrusted peer messages. Details + frame shape in DESIGN.md
   "Verified interop reference". The frame body must be **nested**:
   `{"type":"user","message":{"role":"user","content":"…"}}` (flat is rejected).
2. **Mod-based side-chat — WORKS.** The probe plugin draws a chat band above the
   prompt from plugin UI state; it renders in the Claude Code display but is
   never appended to the conversation (zero tokens, never sent to Anthropic).
   Confirmed visually in this session.
3. **Mod loads via `--plugin-dir`** (and auto-loads from `~/.claude/dev-mods/`
   in-session, or `<project>/.claude/skills/<name>/` per-project).

## Key gotchas / facts to remember
- `session.append` (mod) **queues** a message for the next turn; it does **not**
  wake an idle session. The **socket does** wake it. → socket for the `@claude`
  write, mod for UX/reads.
- A mod cannot open sockets/network directly → spawn a Node sidecar via
  `$.process` (claude-share proves this with `plugin/relay/*.mts`).
- `claude plugin validate` shows 9 TS `never` warnings on the probe — a
  validate-only type-resolution artifact (atom generic doesn't infer the
  PluginState contract); runtime is fine. Fix with an explicit atom type when
  hardening.
- Inbox socket hold gate: messages are held on `crossSessionInbound: hold`, or
  permission-mode mismatch, or sender asserts no mode while receiver bypasses.
  Declare sender mode honestly; don't forge `from-mode` (that's the bypass we
  rejected — see below).
- We deliberately do **not** use the `from-mode` attestation forgery from the
  `claudemessaging`/ccforge PoC. Keep the hold gate as a feature.

## File layout
```
agent-multiplayer/
├── DESIGN.md                     # full architecture + UX + verified interop ref
├── HANDOFF.md                    # this file
├── plugin/coroh/                 # canonical plugin mod (the probe)
│   ├── .claude-plugin/plugin.json
│   ├── hooks/{hooks.json,register.tsx}
│   ├── types/index.d.ts          # PluginState contract
│   └── (.claude-plugin/types/, tsconfig.json = engine-generated, gitignore these)
└── reference/
    ├── claude-share/             # cloned prior art (Paradigm-Study/claude-share)
    └── claude-code-plugin-api/   # preserved plugin mod API docs (ephemeral source)
        ├── types/claude-code.d.ts   # authoritative API (~32k lines; grep it)
        ├── reference.md, look.md
        └── examples/                # band.tsx, pane.tsx, tool-call.ts, menu.tsx
```
Also live this session only: `~/.claude/dev-mods/<session>/coroh-probe/` (the
hot-reloaded copy you can see). Safe to delete.

## Documentation pointers
- Plugin mod API (`$`, events): https://code.claude.com/docs/en/plugins/mods/reference
  · https://code.claude.com/docs/en/plugins/mods/events — and the preserved
  `reference/claude-code-plugin-api/`.
- Cross-session messaging: https://code.claude.com/docs/en/cross-session-messaging
- Classic shell hooks (separate): https://code.claude.com/docs/en/hooks
- Prior art to mine: `reference/claude-share/docs/guide.md`,
  `docs/rules/{host,guest,engine,server,rooms}.md`,
  `plugin/types/protocol.d.ts`, `plugin/relay/*.mts`, `plugin/hooks/rows.ts`
  (transcript→rows). Skip `register.tsx` (743 KB, bundled).

## Open questions / decisions pending
- Full structured integrated view vs. raw mirror as the **default** first build
  (leaning integrated via mod `$.session` + streaming events).
- Can a mod host a truly focusable in-band chat **input** that feels native, or
  do we augment + intercept `prompt.submit`? (`Backdrop` is the lever to probe
  for replacing the composer.)
- Thin-guest client: terminal TUI first (decided), web later.
- Whether/when a CRDT (Loro) is needed — only for collaboratively editable state
  (e.g. a votable `@claude` queue). Not in v1.

## Next steps (suggested order)
1. **Harden the probe mod:** add a focusable in-band chat input (type real
   chat), give the atom an explicit type, gitignore the generated bits. Wire a
   `/coroh` → socket-injection demo for the `@claude` path.
2. **Rust scaffold:** Cargo workspace `coroh-proto` (frames), `coroh-host`
   (daemon + PTY + iroh), `coroh-cli` (join/TUI). First milestone:
   `coroh host` ⇄ `coroh join` exchanging chat + agent events over iroh.
3. **Wire the mod↔daemon sidecar** over `$.process` stdio; stream `$.session`
   events out, inject `@claude` via socket.
4. **Mine claude-share's `protocol.d.ts` + `docs/rules/host.md`** for patterns.

## How to resume
```
cat DESIGN.md HANDOFF.md
# test the plugin standalone:
cd /home/tarq/agent-multiplayer && claude --plugin-dir /home/tarq/agent-multiplayer/plugin/coroh
# then /coroh a few times; band appears above the prompt
```
Toolchain: cargo 1.96.1, Claude Code 2.1.349/2.1.350. Working dir is not yet a
git repo (`git init` when ready; gitignore the plugin's generated types +
`reference/` if you don't want the clone vendored).
