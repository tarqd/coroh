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
// origin `composer`; slash commands, peers, plugins pass untouched):
//   ;hello            -> side-chat line "hello" (dropped before the model)
//   ;@claude fix it   -> side-chat line + inject "fix it" into this session's inbox
//   ;;literal         -> sent to the model as ";literal" (escape)
//   anything else     -> untouched
// In the band's own chat field (focus it with ctrl+x tab, or click it):
//   hello             -> side-chat line
//   @claude fix it    -> inject, as above

const MAX_LINES = 200
const PREFIX = ';'

// Explicit atom types: the contract (types/index.d.ts) declares chat as
// Shaped<ChatLine[]>, which is what lets `atom` infer instead of `never`.
// Bump the shape tag when ChatLine's fields change.
const chat: Atom<ChatLine[]> = atom({ plugin: 'coroh', key: 'chat' } as const, [] as ChatLine[], {
  shape: 'chat-2',
})
const isCollapsed: Atom<boolean> = atom({ plugin: 'coroh', key: 'isCollapsed' } as const, false)
const draft: Atom<string> = atom({ plugin: 'coroh', key: 'draft' } as const, '')

type $ = EngineInterface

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
  '  /coroh say <msg>       chat line',
  '  /coroh ask [--pid N] <text>   inject via socket (default: this session)',
  '  /coroh collapse|expand toggle the band   /coroh clear   /coroh demo',
].join('\n')

async function addLine($: $, who: string, text: string, kind: ChatKind): Promise<void> {
  const at = await $.clock.now()
  await update($, chat, list => [...list, { who, text, at, kind }].slice(-MAX_LINES))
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
    await addLine($, 'coroh', '@claude needs a message', 'result')
    return '@claude needs a message'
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
  const m = /^@claude\b\s*([\s\S]*)$/i.exec(text)
  if (m) {
    await askClaude($, m[1] ?? '')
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
      description: 'coroh side-chat band: say, ask (@claude via socket), collapse, clear, demo',
      argumentHint: '[say <msg> | ask [--pid N] <text> | collapse | expand | clear | demo]',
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
        if (!tail) return shown('usage: /coroh say <msg>')
        await addLine($, 'host', tail, 'chat')
        return shown('coroh: chat line added to the band (not sent to Claude).')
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

  // `;`-prefixed lines the host types become chat and never reach the model.
  // Fails closed: if this hook breaks on a `;` line, the line is dropped, not sent.
  on('prompt.submit', async ($, e, next) => {
    if (e.command || e.isMeta || e.origin?.kind !== 'composer' || !e.text.startsWith(PREFIX)) {
      return next(e)
    }
    if (e.text.startsWith(PREFIX + PREFIX)) {
      return next({ ...e, text: e.text.slice(1) })
    }
    await handleChatLine($, e.text.slice(1))
    return { drop: 'coroh: side-chat (not sent to Claude)' }
  }).catch(($, e, next) =>
    next.called || e.origin?.kind !== 'composer' || !e.text.startsWith(PREFIX) || e.text.startsWith(PREFIX + PREFIX)
      ? next(e)
      : { drop: 'coroh: chat hook failed; line not sent to Claude' },
  )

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
            {last ? ` · ${last.who}: ${last.text}` : ''}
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
            {line.who}: {line.text}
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
