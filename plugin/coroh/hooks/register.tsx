import { atom, read, update } from 'claude-code'
import type { Atom, EngineInterface, Register } from 'claude-code'

import type { ChatKind, ChatLine, InjectTarget, SidecarInject, SidecarResult } from '../types'

// coroh host mod.
//
// Two channels, kept apart on purpose:
// - Side-chat: lives only in this mod's $.state and is drawn in the band above
//   the prompt. It is never appended to the conversation, never returned as
//   model-visible command output, so it costs zero tokens and never reaches
//   the model.
// - @claude: the one thing that does reach a model. It goes through the target
//   session's cross-session inbox socket (via the relay/inject.mts sidecar),
//   never $.session.append, so the receiver wraps it as an untrusted peer
//   message.
//
// Chat-prefix scheme at the normal prompt (only for what the host types,
// origin `composer` or `bridge`; slash commands, peers, plugins pass untouched).
// Leading whitespace is ignored when looking for the prefix:
//   ;hello            -> side-chat line "hello" (dropped before the model)
//   ;@claude fix it   -> side-chat line + inject "fix it" into this session's inbox
//   ;;literal         -> sent to the model as ";literal" (escape)
//   anything else     -> untouched
// In the band's own chat field (focus it with ctrl+x tab, or click it):
//   hello             -> side-chat line
//   @claude fix it    -> inject, as above
//
// `@claude` is matched as the Rust room does (crates/coroh-room parse_agent):
// `@claude`, any case, then whitespace or the end of the line. `@claude's`,
// `@claude-code`, `@claude.` and `@claudette` are human chat. A bare `@claude`
// is a usage notice, never an injection.
//
// There is deliberately no `/coroh say <msg>`. `isTextDisplayOnly` keeps only a
// command's *output* row out of requests ("the output row is drawn and kept,
// and goes in no request": CommandRunResult.isTextDisplayOnly in
// reference/claude-code-plugin-api/types/claude-code.d.ts). The typed line is a
// row of its own: reference.md ("both of the command's rows and its
// prompt-history line then hold the arguments") stores the arguments in the
// command's rows, and nothing in the API says that input row stays out of the
// next request. A `{ drop }` at `prompt.submit` cannot stop it either: for a
// local command that event fires after the command ran (PromptSubmitInput.
// command: a drop stops only a skill/prompt command, or a model-asking
// built-in's turn). And without `isWorkspaceFree` a terminal attached to a
// cloud session sends the whole line on to that session (CommandSpec.
// isWorkspaceFree). So chat text never travels as a command argument: use
// `;msg` or the band field. `/coroh ask <text>` stays: its text is for the
// model anyway.

const MAX_LINES = 200
const PREFIX = ';'
/** Max characters in a sender name, as the Rust room's MAX_NAME_CHARS. */
const MAX_NAME = 32

/**
 * Origins whose `;` lines are side-chat. `composer` is the host's Enter at
 * this terminal; `bridge` is "the user's message through the Remote Control
 * bridge (a phone or web client)" (PromptOrigin in the API types): the same
 * person typing from another device, so a `;` line from there is chat too and
 * must not reach the model. Every other origin (peer, sdk, plugin, ...) is
 * not the host typing and passes untouched.
 */
const CHAT_ORIGINS: ReadonlySet<string> = new Set(['composer', 'bridge'])

// Characters that could forge or hide a line: C0 controls, DEL, C1 controls,
// zero-width and directional marks (U+200B-200F), bidi embeddings/overrides
// (U+202A-202E), bidi isolates (U+2066-2069), BOM (U+FEFF). Line breaks,
// tabs and U+2028/2029 become spaces first, so text stays one line.
// Keep in step with relay/inject.mts.
const BREAKS = /[\r\n\t\v\f\u0085\u2028\u2029]+/g
const UNSAFE = /[\u0000-\u001F\u007F-\u009F\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF\u2028\u2029]/g
/** Name-only: characters that could close or fake the `host "<name>":` label. */
const NAME_PUNCT = /["'`\[\](){}<>:]/g

/** One display-safe line: no controls, bidi or zero-width characters. */
function cleanText(raw: string): string {
  return raw.replace(BREAKS, ' ').replace(UNSAFE, '').trim()
}

/** A display- and label-safe sender name, at most MAX_NAME characters. */
function cleanName(raw: string, fallback = '?'): string {
  const name = Array.from(cleanText(raw).replace(NAME_PUNCT, ''))
    .slice(0, MAX_NAME)
    .join('')
    .trim()
  return name || fallback
}

/** `@claude <body>` -> body (trimmed, possibly ''); anything else -> undefined. */
function parseMention(text: string): string | undefined {
  const m = /^@claude(?:\s+([\s\S]*))?$/i.exec(text)
  return m ? (m[1] ?? '').trim() : undefined
}

/** The `;` side-chat line a host typed, or undefined when it is not one. */
function chatLine(e: { text: string; command?: unknown; isMeta?: true; origin?: { kind: string } }):
  | { escaped: string }
  | { chat: string }
  | undefined {
  if (e.command || e.isMeta || !CHAT_ORIGINS.has(e.origin?.kind ?? '')) return undefined
  const text = e.text.trimStart()
  if (!text.startsWith(PREFIX)) return undefined
  if (text.startsWith(PREFIX + PREFIX)) return { escaped: text.slice(1) }
  return { chat: text.slice(1) }
}

// Explicit atom types: the contract (types/index.d.ts) declares chat as
// Shaped<ChatLine[]>, which is what lets `atom` infer instead of `never`.
// Bump the shape tag when ChatLine's fields change.
const chat: Atom<ChatLine[]> = atom({ plugin: 'coroh', key: 'chat' } as const, [] as ChatLine[], {
  shape: 'chat-2',
})
const isCollapsed: Atom<boolean> = atom({ plugin: 'coroh', key: 'isCollapsed' } as const, false)
const draft: Atom<string> = atom({ plugin: 'coroh', key: 'draft' } as const, '')

type $ = EngineInterface

const USAGE = 'usage: @claude <message>'

/** Canned guest lines for `/coroh demo`. */
const DEMO: readonly (readonly [string, string])[] = [
  ['alice', 'joining — watching the refactor'],
  ['bob', 'the N+1 fix looks clean'],
  ['alice', 'ship it?'],
]

const HELP = [
  'coroh side-chat (never sent to the model):',
  '  ;<msg>                 chat from the prompt   (;;text sends ";text" to Claude)',
  '  ;@claude <text>        inject <text> into this session via its inbox socket',
  '  band field             ctrl+x tab (or click) to focus, Enter sends, Esc returns',
  '  /coroh ask [--pid N] <text>   inject via socket (default: this session)',
  '  /coroh collapse|expand toggle the band   /coroh clear   /coroh demo',
].join('\n')

async function addLine($: $, who: string, text: string, kind: ChatKind): Promise<void> {
  const at = await $.clock.now()
  const line: ChatLine = { who: cleanName(who), text: cleanText(text), at, kind }
  await update($, chat, list => [...list, line].slice(-MAX_LINES))
}

let seq = 0

/** Spawn the sidecar once for one inject; resolve its `result`. */
async function inject($: $, target: InjectTarget, from: string, text: string): Promise<SidecarResult> {
  const id = `inj-${(await $.clock.now()).toString(36)}-${(seq += 1)}`
  const req: SidecarInject = { t: 'inject', id, target, from, text }
  try {
    const run = await $.process.run(['node', `${$.plugin.root}/relay/inject.mts`], {
      stdin: `${JSON.stringify(req)}\n`,
      timeoutMs: 15000,
    })
    for (const line of run.stdout.split('\n')) {
      if (!line.trim()) continue
      try {
        const msg = JSON.parse(line) as SidecarResult
        if (msg.t === 'result' && msg.id === id) return msg
      } catch {}
    }
    const why = run.stderr.trim().split('\n').pop() || `sidecar exited ${run.exitCode} with no result`
    return { t: 'result', id, ok: false, reason: why }
  } catch (err) {
    return { t: 'result', id, ok: false, reason: `could not run sidecar: ${(err as Error).message}` }
  }
}

/** Log an @claude line, inject it, log the outcome. Returns a one-line summary. */
async function askClaude($: $, text: string, pid?: number): Promise<string> {
  const body = text.trim()
  if (!body) {
    await addLine($, 'coroh', USAGE, 'system')
    return USAGE
  }
  await addLine($, 'host', `@claude ${body}`, 'claude')
  const target: InjectTarget = pid ? { pid } : { sessionId: await $.session.id() }
  const res = await inject($, target, 'host', body)
  const where = pid ? `pid ${pid}` : 'this session'
  const summary = res.ok
    ? `sent to ${where} (${res.sessionId?.slice(0, 8) ?? '?'}…, ${res.bytes ?? 0} bytes)`
    : `failed: ${res.reason}`
  await addLine($, 'coroh', `@claude ${summary}`, 'result')
  return `@claude ${summary}`
}

/** One line typed in the band field or after the `;` prefix. */
async function handleChatLine($: $, raw: string): Promise<void> {
  const text = raw.trim()
  if (!text) return
  const body = parseMention(text)
  if (body !== undefined) {
    await askClaude($, body)
  } else {
    await addLine($, 'host', text, 'chat')
  }
}

function parseAsk(args: string): { pid?: number; text: string } {
  const m = /^--pid\s+(\d+)\s*([\s\S]*)$/.exec(args.trim())
  return m ? { pid: Number(m[1]), text: m[2] ?? '' } : { text: args }
}

const COLORS: Record<ChatKind, 'text' | 'claude' | 'suggestion' | 'inactive'> = {
  chat: 'text',
  claude: 'claude',
  result: 'suggestion',
  system: 'inactive',
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    await $.command.register({
      name: 'coroh',
      description: 'coroh side-chat band: ask (@claude via socket), collapse, clear, demo; chat with ;msg',
      argumentHint: '[ask [--pid N] <text> | collapse | expand | clear | demo]',
      immediate: true,
    })
    await update($, chat, list =>
      list.length ? list : [{ who: 'coroh', text: 'room open — ;msg or the band field to chat (never sent to the model)', at: 0, kind: 'system' as const }],
    )

    return next(e)
  })

  // Every answer is display-only: neither the line nor its output enters a request.
  on('command.run', { command: 'coroh' }, async ($, e) => {
    const [word = ''] = e.args.trim().split(/\s+/)
    const tail = e.args.trim().slice(word.length).trim()
    const sub = word.toLowerCase()
    const shown = (text: string) => ({ text, isTextDisplayOnly: true as const })

    switch (sub) {
      case 'say':
      case 'chat':
        // Removed (see the header): a command's typed line may reach the model.
        // The text is not added to the band, so nobody relies on this path.
        return shown('coroh: /coroh say was removed because a command line can reach Claude. Chat with ;msg or the band field.')
      case 'ask': {
        const { pid, text } = parseAsk(tail)
        return shown(`coroh: ${await askClaude($, text, pid)}`)
      }
      case 'collapse':
      case 'expand':
      case 'toggle': {
        const want = sub === 'collapse' ? true : sub === 'expand' ? false : undefined
        await update($, isCollapsed, was => want ?? !was)
        return shown(`coroh: band ${(await read($, isCollapsed)) ? 'collapsed' : 'expanded'}.`)
      }
      case 'clear':
        await update($, chat, () => [])
        return shown('coroh: chat cleared.')
      case 'demo': {
        const list = await read($, chat)
        const [who, text] = DEMO[list.length % DEMO.length]!
        await addLine($, who, text, 'chat')
        return shown('coroh: demo guest line added.')
      }
      default:
        return shown(HELP)
    }
  })

  // `;`-prefixed lines the host types (here or over Remote Control) become
  // chat and never reach the model. Fails closed: if this hook breaks on a `;`
  // line, the line is dropped, not sent.
  on('prompt.submit', async ($, e, next) => {
    const line = chatLine(e)
    if (!line) return next(e)
    if ('escaped' in line) return next({ ...e, text: line.escaped })
    await handleChatLine($, line.chat)
    return { drop: 'coroh: side-chat (not sent to Claude)' }
  }).catch(($, e, next) => {
    const line = next.called ? undefined : chatLine(e)
    return line && 'chat' in line ? { drop: 'coroh: chat hook failed; line not sent to Claude' } : next(e)
  })

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    if (e.props.hasSurvey) return next(e)

    const { Box, Text, Button, Input } = $.ui.resolve(e)
    const list = await read($, chat)
    const folded = await read($, isCollapsed)
    const value = await read($, draft)
    const width = Math.max(20, e.props.bodyColumns)

    if (folded) {
      const last = list[list.length - 1]
      return (
        <Box gap="sm">
          <Button key="expand" plain onPress={() => update($, isCollapsed, () => false)}>
            +
          </Button>
          <Text dimColor wrap="truncate-end">
            coroh · {list.length} line{list.length === 1 ? '' : 's'}
            {last ? ` · ${cleanName(last.who)}: ${cleanText(last.text)}` : ''}
          </Text>
        </Box>
      )
    }

    // Header + field take 2 rows; show what fits, at most 8 lines of log.
    const room = Math.max(1, Math.min(8, e.props.maxRows - 2))

    return (
      <Box flexDirection="column" width={width}>
        <Box gap="sm">
          <Button key="collapse" plain onPress={() => update($, isCollapsed, () => true)}>
            -
          </Button>
          <Text dimColor>coroh side-chat · never sent to the model · ;msg or ctrl+x tab</Text>
        </Box>
        {list.slice(-room).map(line => (
          <Text color={COLORS[line.kind]} dimColor={line.kind === 'system'} wrap="truncate-end">
            {cleanName(line.who)}: {cleanText(line.text)}
          </Text>
        ))}
        <Input
          key="msg"
          label="chat> "
          placeholder="type a side-chat line, or @claude <text>"
          submitLabel="send"
          value={value}
          onInput={text => void update($, draft, () => text)}
          onSubmit={async text => {
            await update($, draft, () => '')
            await handleChatLine($, text)
          }}
        />
      </Box>
    )
  })
}
