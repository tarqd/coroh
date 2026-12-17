# coroh — session handoff (2026-12-16, session 2)

Read `DESIGN.md` first for the full architecture + UX. This file is the
"where we are / how to resume" layer.

## Session 2 status — working v1 of the Rust binary + hardened mod
`coroh host` ⇄ `coroh join` works end to end over iroh (verified in tmux on
loopback): mirrored agent pane, chat, `@claude` routing (PtyStdin path),
`/summon approve` + `/approve`, `/kick`, resize propagation, clean quit.
111 Rust tests + 10 mod tests + 6 sidecar tests pass; clippy clean. Two
independent reviews found 25 issues (incl. a guest→shell newline injection and
a host wedge); all fixed and re-verified with a hostile client.

```
cargo build && target/debug/coroh host [--summon auto|approve|off] [--allow <peer-hex>] [-- <claude args>]
target/debug/coroh join <ticket> [code]   # prompts for the code; coroh id → peer id for --allow
# keys: Ctrl-] claude/chat focus (host) · Ctrl-\ invite (c copies) · Ctrl-C twice / Ctrl-Q quit
# chat: plain text = human chat · "@claude …" = to agent · /who /summon /approve N /deny N /kick /lock /unlock /invite /rotate /help
# testing without claude: coroh host --agent bash -- --norc   (hidden flag)
```
Workspace (`crates/`): `coroh-proto` (wire v3, codec) · `coroh-mirror` (PTY +
vt100 snapshot/stream) · `coroh-room` (sans-IO room + ClaudeSocket/PtyStdin
adapters) · `coroh-net` (iroh 1.7, tickets) · `coroh-tui` (ratatui view) ·
`coroh-cli` (binary `coroh`, all IO/wiring). Each crate's lib.rs doc is its
contract.

### Not yet verified / open
- **ClaudeSocket path with a real Claude** inside `coroh host -- claude` (unit +
  fake-socket tested only). `--deliver auto` picks it for `claude`; non-claude
  agents default to delivery **off** (`--deliver pty` to opt in).
- **Mod with a real Claude**: chat rows (`coroh.chat`) and `/aside` are unit
  tested (`claude plugin test plugin/coroh`) and the bridge was checked live
  with a fake agent; not yet watched in a real `coroh host` session.
- Join = ticket (address) + join code; `/kick` rotates the code (done, session 2).
  Per-guest mute was dropped (identities are free); `/summon off` stops all
  guests summoning claude, `/lock` keeps the session but refuses new joins.
  Wire protocol is v3.
- `seen` ack (UserPromptSubmit hook) not implemented; status stops at ✓.
- Guest pane blanks Claude Code's input box (in place) by scraping for `─`
  rules with a `❯` row or a `↑/↓ N more` label (`coroh_tui::find_prompt_box`);
  `/promptbox` toggles. Breaks if CC restyles it; no match → nothing hidden.
  Tried mod-painted markers instead (`$.prompt.paint` virtualText): zero-width
  chars and escape/OSC sequences never reach the terminal (cell renderer,
  controls stripped); only a cell-taking marker survives (a space with a
  unique RGB fg is invisible and kept by vt100), at the cost of a 1-col shift
  per draft line, and trailing markers are trimmed. Not worth it over the
  border check.
- `/aside`: the message text never reaches the model, but the harness's
  local-command record (empty `/aside` + its output row) does;
  `isTextDisplayOnly` doesn't remove it, and `prompt.submit` never fires for a
  registered command. See the header of `plugin/coroh/hooks/register.tsx`.
- Snapshot can't encode scroll regions / charsets (vt100 limits).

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
  (`/summon auto|approve|off` + kick + lock). `@claude` is the natural veto point.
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
1. ~~Harden the probe mod~~ — done (session 2).
2. ~~Rust scaffold~~ — done; v1 working (session 2).
2b. Try `coroh host -- claude` + guest `@claude` for real; implement `seen`.
3. **Wire the mod↔daemon sidecar** over `$.process` stdio; stream `$.session`
   events out, inject `@claude` via socket.
4. **Mine claude-share's `protocol.d.ts` + `docs/rules/host.md`** for patterns.

## How to resume
```
cat DESIGN.md HANDOFF.md
# test the plugin standalone:
claude --plugin-dir plugin/coroh   # from the repo root
# then /coroh a few times; band appears above the prompt
```
Toolchain: cargo 1.96.1, Claude Code 2.1.349/2.1.350. Git repo (session 2);
`reference/` and the plugin's generated types are gitignored.
