import { atom, read, update } from 'claude-code'
import type { Atom, EngineInterface, Register } from 'claude-code'

import type { BridgeLine, ChatRowData, Delivery, SidecarInject, SidecarResult, InjectTarget } from '../types'

// coroh host mod.
//
// The coroh room's chat lives in this session's transcript, as rows the model
// never reads:
// - `coroh host` passes its bridge socket ($COROH_BRIDGE) and binary
//   ($COROH_BIN). At session start the mod spawns `coroh bridge watch` and
//   appends each room entry as a `system` row named `coroh.chat` ("a notice
//   the model never reads": SessionAppendArgs in the API types), drawn by
//   this mod's `ui.render` hook for `{ plugin: 'coroh', component: 'chat' }`.
//   The terminal is mirrored to guests, so they read the chat there too.
// - `/aside <text>` sends a line to the room as the host (chat, `@claude …`
//   or a room `/command`); the row comes back through the watcher. The hook
//   blanks the command's arguments before it runs (`next({ ...e, args: '' })`),
//   so the stored rows and the history line never hold the text. What the
//   model does read is the harness's local-command record: a caveat, the
//   command with empty args, and this hook's answer — `isTextDisplayOnly`
//   doesn't take those rows out of requests. Avoiding even that would mean a
//   `prompt.submit` drop, which never fires for a registered command at the
//   interactive prompt (and an unregistered one shows "Unknown command"
//   noise). Checked on this build with canaries: the text never reaches it.
// - `@claude` lines reach the model only through the room's delivery adapter
//   (the inbox socket), as an untrusted peer message.
//
// `/coroh ask [--pid N] <text>` (inject via the socket sidecar) stays.

/** Max characters in a sender name, as the Rust room's MAX_NAME_CHARS. */
const MAX_NAME = 32
/** Longest back-off between bridge reconnects. */
const MAX_BACKOFF_MS = 30_000

// Characters that could forge or hide a line: C0 controls, DEL, C1 controls,
// zero-width and directional marks (U+200B-200F), bidi embeddings/overrides
// (U+202A-202E), bidi isolates (U+2066-2069), BOM (U+FEFF). Line breaks,
// tabs and U+2028/2029 become spaces first, so text stays one line.
// Keep in step with relay/inject.mts.
const BREAKS = /[\r\n\t\v\f\u0085\u2028\u2029]+/g
const UNSAFE = /[\u0000-\u001F\u007F-\u009F\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF\u2028\u2029]/g
/** Name-only: characters that could close or fake a `name:` label. */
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

const lastSeq: Atom<number> = atom({ plugin: 'coroh', key: 'lastSeq' } as const, -1)
const deliveries: Atom<Record<string, Delivery>> = atom(
  { plugin: 'coroh', key: 'deliveries' } as const,
  {} as Record<string, Delivery>,
  { shape: 'deliveries-1' },
)

type $ = EngineInterface

const HELP = [
  'coroh (the room\'s chat shows here; Claude never reads it):',
  '  /aside <msg>                  chat with the room (also @claude <msg>, /who, /help …)',
  '  /coroh ask [--pid N] <text>   inject <text> via the inbox socket (default: this session)',
].join('\n')

/** `/aside`'s answer when the line reached the room. */
export const ASIDE_SENT = 'sent to the room (Claude sees only that /aside ran)'

/** Where the host's bridge is, when this session runs under `coroh host`. */
async function bridge($: $): Promise<{ bin: string; socket: string } | undefined> {
  const socket = await $.env.get('COROH_BRIDGE')
  const bin = await $.env.get('COROH_BIN')
  return socket && bin ? { bin, socket } : undefined
}

async function setDelivery($: $, id: number, d: Delivery): Promise<void> {
  await update($, deliveries, all => ({ ...all, [String(id)]: d }))
}

/** One line from `coroh bridge watch`. */
async function onBridgeLine($: $, raw: string): Promise<void> {
  let m: BridgeLine
  try {
    m = JSON.parse(raw) as BridgeLine
  } catch {
    return
  }
  if (m.t === 'delivery') {
    await setDelivery($, m.id, { status: m.status, reason: m.reason })
    return
  }
  if (m.t !== 'entry' || !(m.seq > (await read($, lastSeq)))) return
  // Claim the seq first, so a reconnect racing this append can't double it.
  await update($, lastSeq, () => m.seq)
  if (m.kind === 'agent' && m.id !== undefined && m.status) {
    await setDelivery($, m.id, { status: m.status, reason: m.reason })
  }
  const data: ChatRowData = {
    seq: m.seq,
    ts: m.ts,
    who: cleanName(m.who),
    kind: m.kind,
    text: cleanText(m.text),
    ...(m.id !== undefined ? { id: m.id } : {}),
  }
  const text = data.kind === 'system' ? data.text : `${data.who}: ${data.text}`
  await $.session.append({
    message: { type: 'system', name: 'coroh.chat', content: [{ type: 'text', text }], data },
  })
}

/** Stream the room's chat into the transcript for the module's life. */
async function watchRoom($: $, bin: string, socket: string): Promise<void> {
  for (let attempt = 0; ; attempt += 1) {
    const after = await read($, lastSeq)
    const argv = [bin, 'bridge', 'watch', '--socket', socket, ...(after >= 0 ? ['--after', String(after)] : [])]
    let pending = ''
    try {
      for await (const { stream, text } of $.process.spawn({ argv })) {
        if (stream !== 'stdout') continue
        pending += text
        let nl: number
        while ((nl = pending.indexOf('\n')) >= 0) {
          const line = pending.slice(0, nl)
          pending = pending.slice(nl + 1)
          if (line.trim()) {
            attempt = 0
            await onBridgeLine($, line)
          }
        }
      }
    } catch (err) {
      $.ui.log(`coroh: bridge watch: ${(err as Error).message}`, { to: 'debug' })
    }
    // Outside the try: once the module unloads, sleep rejects and ends this.
    await $.clock.sleep(Math.min(MAX_BACKOFF_MS, 500 * 2 ** Math.min(attempt, 6)))
  }
}

/** Send one host line to the room. */
async function say($: $, text: string): Promise<string | undefined> {
  const b = await bridge($)
  if (!b) return 'coroh: not in a coroh session (start Claude with `coroh host`).'
  try {
    const run = await $.process.run([b.bin, 'bridge', 'say', '--socket', b.socket], {
      stdin: `${text}\n`,
      timeoutMs: 10000,
    })
    if (run.exitCode === 0) return undefined
    return `coroh: could not send: ${run.stderr.trim().split('\n').pop() || `exit ${run.exitCode}`}`
  } catch (err) {
    return `coroh: could not send: ${(err as Error).message}`
  }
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

async function ask($: $, text: string, pid?: number): Promise<string> {
  const body = text.trim()
  if (!body) return 'usage: /coroh ask [--pid N] <text>'
  const target: InjectTarget = pid ? { pid } : { sessionId: await $.session.id() }
  const res = await inject($, target, 'host', body)
  const where = pid ? `pid ${pid}` : 'this session'
  return res.ok
    ? `@claude sent to ${where} (${res.sessionId?.slice(0, 8) ?? '?'}…, ${res.bytes ?? 0} bytes)`
    : `@claude failed: ${res.reason}`
}

function parseAsk(args: string): { pid?: number; text: string } {
  const m = /^--pid\s+(\d+)\s*([\s\S]*)$/.exec(args.trim())
  return m ? { pid: Number(m[1]), text: m[2] ?? '' } : { text: args }
}

/** Local `HH:MM`. */
function hhmm(ms: number): string {
  const d = new Date(ms)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`
}

const NAME_COLORS = ['claude', 'suggestion', 'success', 'warning', 'permission', 'ide'] as const

/** A stable color per name, as the coroh TUI does. */
function nameColor(name: string): (typeof NAME_COLORS)[number] {
  let h = 0
  for (const c of name) h = (h * 31 + c.codePointAt(0)!) >>> 0
  return NAME_COLORS[h % NAME_COLORS.length]!
}

/** `✓` style glyph for an `@claude` entry's delivery. */
function glyph(d: Delivery | undefined): { mark: string; color: 'inactive' | 'success' | 'error' | 'warning' } {
  switch (d?.status) {
    case 'awaiting':
      return { mark: '⏸ awaiting host', color: 'warning' }
    case 'sent':
      return { mark: '…', color: 'inactive' }
    case 'delivered':
      return { mark: '✓', color: 'inactive' }
    case 'seen':
      return { mark: '✓✓', color: 'success' }
    case 'rejected':
    case 'failed':
      return { mark: `✗ ${cleanText(d.reason ?? d.status)}`, color: 'error' }
    default:
      return { mark: '', color: 'inactive' }
  }
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    await $.command.register({
      name: 'aside',
      description: 'chat with the coroh room (Claude never sees it): /aside <msg>, /aside @claude <msg>',
      argumentHint: '<message>',
      immediate: true,
      isWorkspaceFree: true,
    })
    await $.command.register({
      name: 'coroh',
      description: 'coroh: ask (@claude via the inbox socket), help',
      argumentHint: '[ask [--pid N] <text>]',
      immediate: true,
    })
    const b = await bridge($)
    // Ends with the module (its sleep then rejects); nothing to report.
    if (b) watchRoom($, b.bin, b.socket).catch(() => undefined)
    return started
  })

  on('command.run', { command: 'aside' }, async ($, e, next) => {
    const text = e.args.trim()
    // Keep the text out of the command's stored rows (see the header). The
    // engine has no command beneath to run; its answer is discarded.
    await next({ ...e, args: '' }).catch(() => undefined)
    if (!text) return { text: 'usage: /aside <message>', isTextDisplayOnly: true as const }
    const err = await say($, text)
    // The model reads this row too (see the header): say nothing it shouldn't.
    return { text: err ?? ASIDE_SENT, isTextDisplayOnly: true as const }
  })

  // Every answer is display-only.
  on('command.run', { command: 'coroh' }, async ($, e) => {
    const [word = ''] = e.args.trim().split(/\s+/)
    const tail = e.args.trim().slice(word.length).trim()
    const shown = (text: string) => ({ text, isTextDisplayOnly: true as const })
    if (word.toLowerCase() === 'ask') {
      const { pid, text } = parseAsk(tail)
      return shown(`coroh: ${await ask($, text, pid)}`)
    }
    return shown(HELP)
  })

  on('ui.render', { plugin: 'coroh', component: 'chat' }, async ($, e) => {
    const { Box, Text } = $.ui.resolve(e)
    const d = e.props.data
    if (!d) return <Text dimColor>{cleanText(e.props.text)}</Text>
    const time = <Text dimColor>{hhmm(d.ts)} </Text>
    const who = cleanName(d.who)
    const text = cleanText(d.text)
    if (d.kind === 'system') {
      return (
        <Box>
          {time}
          <Text dimColor>{text}</Text>
        </Box>
      )
    }
    if (d.kind === 'agent') {
      const all = await read($, deliveries)
      const g = glyph(d.id !== undefined ? all[String(d.id)] : undefined)
      return (
        <Box>
          {time}
          <Text bold color={nameColor(who)}>{who} </Text>
          <Text color="claude">→ </Text>
          <Text>{text} </Text>
          <Text color={g.color}>{g.mark}</Text>
        </Box>
      )
    }
    return (
      <Box>
        {time}
        <Text bold color={nameColor(who)}>{who}: </Text>
        <Text>{text}</Text>
      </Box>
    )
  })
}
