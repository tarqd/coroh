import { expect, mock, test } from 'claude-code/testing'

import { QUEUE_MAX, appendStored, armCapture, captureAppend, captureStats, doingOf, lead, stopCapture } from '../hooks/capture'

// Checkpoint I: capture on the host (hooks/capture.ts), door by door. Every
// row is raised through the engine (`$.session.append` on the test's `$`,
// door and origin as the engine stamps them) after a share, and the test
// reads what reached POST /v1/rows. Each forbidden-door test carries a
// unique marker and a positive control (an allowed prompt raised after it
// must arrive), so a door that leaked fails the test instead of passing it
// for want of capture.

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = 'cd'.repeat(32)
const ROOT = '/work'
const WITHHELD = '[withheld: could not be checked for secrets]'
/** A redact stand-in's answer that makes the call reject. */
const REJECT = Symbol('reject')

/** A transcript uuid, unique per n. */
const uid = (n: number) => `0000${n.toString(16).padStart(4, '0')}-0000-4000-8000-${n.toString(16).padStart(12, '0')}`
const ANCHOR = uid(0xa0)

type Call = { path: string; method: string; body: any; raw: string }
type Answer = { status: number; body: unknown } | 'deny'

const HOSTING = {
  role: 'host',
  state: 'hosting',
  me: 'aa11bb22',
  host: { name: 'Hana' },
  room: { ticket: 'TICKET-ABC', locked: false },
  members: [],
  requests: [],
  session: { status: 'idle' },
  exposure: [],
  cursor: 3,
  row_seq: 0,
  last_row: null,
  anchor: null,
}

type Opts = {
  /** The daemon's /v1/state before anything. */
  state?: any
  /** $.state values a reload kept (raw, shape-wrapped). */
  kept?: Record<string, unknown>
  /** What $.session.messages answers for its argument (absent: the anchor row alone). */
  messages?: (e: any) => unknown | Promise<unknown>
  /** What $.session.redact answers (absent: the text unchanged). */
  redact?: (text: string) => string | typeof REJECT
  /** The answer to the n-th POST /v1/rows (absent: all accepted). */
  rows?: (c: Call, n: number) => Answer | Promise<Answer>
  /** Runs while POST /v1/share is being answered. */
  duringShare?: () => Promise<void>
  /** The state the share leaves (absent: HOSTING). */
  shareState?: any
  /** What the engine answers a turn's end with (absent: the answer as text). */
  turn?: (answer: string) => { text: string } | undefined
  /** The body of the first feed stream (absent: every feed is refused). */
  feed?: string
}

function world(on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  const calls: Call[] = []
  const redacts: string[] = []
  const reads: any[] = []
  /** Every $.state read, as plugin.key. */
  const gets: string[] = []
  /** 'redact' and 'rows' in the order they happened. */
  const order: string[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  for (const [k, v] of Object.entries(opts.kept ?? {})) kv.set(k, { value: v, version: 1 })
  const d = { state: opts.state ?? ({ role: 'none', state: 'idle', cursor: 0 } as any), rowCalls: 0 }

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('turn.complete', (_, e) => opts.turn?.(e.answer) ?? { text: e.answer })
  on('session.root', () => ({ value: ROOT }))
  on('session.redact', (_, e) => {
    redacts.push(e.text)
    order.push('redact')
    const r = opts.redact ? opts.redact(e.text) : e.text
    return r === REJECT ? { deny: 'could not be masked' } : { value: r }
  })
  on('session.messages', async (_, e) => {
    reads.push(e)
    const v = opts.messages ? await opts.messages(e) : [{ role: 'user', text: 'hi', toolUses: [], uuid: ANCHOR }]
    return { value: v as any }
  })
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', () => ({ value: undefined }))
  const statuses: (string | undefined)[] = []
  on('ui.status', (_, e) => {
    statuses.push(e.text)
    return { value: undefined }
  })
  on('state.get', (_, e) => {
    gets.push(`${e.plugin}.${e.key}`)
    const v = kv.get(`${e.plugin}.${e.key}`)
    return { value: { value: v?.value, version: v?.version ?? 0 } }
  })
  on('state.set', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const version = kv.get(k)?.version ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false as const, version } }
    kv.set(k, { value: e.value, version: version + 1 })
    return { value: { isSet: true as const, version: version + 1 } }
  })
  const ok = (stdout = '') => ({ value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any })
  on('process.run', (_, e) => {
    const [, a1, a2] = e.argv
    if (a1 === 'daemon' && a2 === 'start') return ok(`${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n`)
    if (a1 === 'daemon' && a2 === 'stop') {
      d.state = { role: 'none', state: 'idle', cursor: 0 }
      return ok('{}\n')
    }
    return ok()
  })
  on('process.spawn', async function* () {
    await clock.sleep(10_000_000)
    return { value: { code: 0, signal: null } }
  })
  const reply = (status: number, body: unknown) => ({
    value: { status, ok: status >= 200 && status < 300, headers: {}, text: typeof body === 'string' ? body : JSON.stringify(body) },
  })
  on('http.fetch', async (_, e) => {
    const u = new URL(e.url)
    const init = e.init ?? {}
    const raw = typeof init.body === 'string' ? init.body : ''
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: raw ? JSON.parse(raw) : undefined, raw }
    calls.push(c)
    const headers = { ...(init.headers as Record<string, string>) }
    if (headers['x-coroh-token'] !== TOKEN || init.socketPath !== SOCK) return reply(401, { error: { code: 'bad_token' } })
    switch (`${c.method} ${u.pathname}`) {
      case 'GET /v1/hello':
        return reply(200, { api: 1 })
      case 'GET /v1/state':
        return reply(200, d.state)
      case 'POST /v1/share':
        if (opts.duringShare) await opts.duringShare()
        d.state = opts.shareState ?? { ...HOSTING }
        return reply(200, { ticket: 'TICKET-ABC' })
      case 'POST /v1/rows': {
        order.push('rows')
        const n = d.rowCalls++
        const a = opts.rows ? await opts.rows(c, n) : { status: 200, body: { accepted: c.body.rows.length, duplicates: 0, refused: [] } }
        return a === 'deny' ? { deny: 'no answer' } : reply(a.status, a.body)
      }
      case 'POST /v1/session':
        return reply(200, { ok: true, session: { status: c.body.status } })
      case 'GET /v1/feed':
        if (opts.feed !== undefined && !u.searchParams.has('wait')) {
          const body = opts.feed
          opts.feed = undefined
          return reply(200, body)
        }
        return { deny: 'no feed in these tests' }
      default:
        return reply(200, {})
    }
  })
  const run = async ($: Engine, args: string) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD })
    expect(out.isTextDisplayOnly).toBe(true)
    return out.text ?? ''
  }
  const rowCalls = () => calls.filter(c => c.path === '/v1/rows')
  /** Every row posted, in order. */
  const posted = (): any[] => rowCalls().flatMap(c => c.body.rows)
  /** Whether any POST /v1/rows body holds `needle` (raw JSON). */
  const sent = (needle: string) => rowCalls().some(c => c.raw.includes(needle) || JSON.stringify(c.body).includes(needle))
  /** Whether any request body at all holds `needle`. */
  const anywhere = (needle: string) => calls.some(c => c.raw.includes(needle))
  /** The bodies of every POST /v1/session, in order. */
  const sessions = (): any[] => calls.filter(c => c.path === '/v1/session').map(c => c.body)
  return { sessions, clock, d, calls, redacts, reads, gets, order, run, rowCalls, posted, sent, anywhere, statuses, kv }
}

type W = ReturnType<typeof world>

async function shared($: Engine, w: W, args = 'share') {
  await $.session.start(START)
  expect(await w.run($, args)).toBe('Sharing. The invite could not be copied from here: press Copy in the coroh pane.')
  await w.clock.settle()
}

const append = async ($: Engine, e: unknown) => {
  await $.session.append(e as any)
}

const text = (t: string) => ({ type: 'text', text: t })

const promptRow = (uuid: string, t: string, more: Record<string, unknown> = {}) => ({
  door: 'prompt',
  origin: { kind: 'composer' },
  uuid,
  message: { type: 'user', role: 'user', content: [text(t)] },
  ...more,
})

const responseRow = (uuid: string, content: unknown[], more: Record<string, unknown> = {}) => ({
  door: 'response',
  origin: { kind: 'model', model: 'claude-test' },
  uuid,
  message: { type: 'assistant', role: 'assistant', content },
  ...more,
})

const toolResultRow = (uuid: string, tool: string, content: unknown[], more: Record<string, unknown> = {}) => ({
  door: 'tool-result',
  origin: { kind: 'tool', tool },
  uuid,
  message: { type: 'user', role: 'user', content },
  ...more,
})

/** A turn's end, as the engine raises it. */
const end = ($: Engine, answer: string, more: { agentId?: string; reason?: 'answer' | 'aborted' } = {}) =>
  $.turn.complete({ answer, durationMs: 5, isAborted: false, turnId: 'turn-1', reason: 'answer', ...more })

/** The positive control: an allowed prompt raised now must be posted. */
async function control($: Engine, w: W, n = 0xfff) {
  const marker = `CONTROL-${n}`
  await append($, promptRow(uid(n), marker))
  await w.clock.settle()
  expect(w.sent(marker)).toBe(true)
}

// ---- The allow-list: forbidden doors ------------------------------------------

// `tool-result` too: the door is never hooked (checkpoint PK), and what a
// tool answered is never read from the transcript either (below).
const FORBIDDEN_DOORS = ['tool-result', 'queue', 'command', 'delivery', 'attachment', 'hook-context', 'compaction', 'note', 'notice', 'tool-message'] as const

for (const door of FORBIDDEN_DOORS) {
  test(`door ${door}: no row, whatever its shape`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const m = `MARK-DOOR-${door}`
    // Shaped as each allowed door's row, so only the door can stop it.
    await append($, { door, origin: { kind: 'composer' }, uuid: uid(1), message: { type: 'user', role: 'user', content: [text(`${m}-p`)] } })
    await append($, { door, origin: { kind: 'model', model: 'm' }, uuid: uid(2), message: { type: 'assistant', role: 'assistant', content: [text(`${m}-r`)] } })
    await append($, {
      door,
      origin: { kind: 'tool', tool: 'Bash' },
      uuid: uid(3),
      message: { type: 'user', role: 'user', content: [{ type: 'tool_result', tool_use_id: 'toolu_1', content: `${m}-t` }] },
    })
    await append($, { door, origin: { kind: 'engine' }, uuid: uid(4), message: { type: 'system', content: [text(`${m}-s`)] } })
    await w.clock.settle()
    await control($, w)
    expect(w.sent(m)).toBe(false)
  })
}

test('isMeta at door prompt: no row', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow(uid(1), 'MARK-META', { message: { type: 'user', role: 'user', isMeta: true, content: [text('MARK-META')] } }))
  await w.clock.settle()
  await control($, w)
  expect(w.sent('MARK-META')).toBe(false)
})

test('a subagent row (agentId) at each allowed door: no row', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow(uid(1), 'MARK-SUB-P', { agentId: 'agent-1' }))
  await append($, responseRow(uid(2), [text('MARK-SUB-R'), { type: 'tool_use', id: 'toolu_s', name: 'Bash', input: { command: 'MARK-SUB-T' } }], { agentId: 'agent-1' }))
  await append($, toolResultRow(uid(3), 'Bash', [{ type: 'tool_result', tool_use_id: 'toolu_s', content: 'MARK-SUB-X' }], { agentId: 'agent-1' }))
  await w.clock.settle()
  await control($, w)
  for (const m of ['MARK-SUB-P', 'MARK-SUB-R', 'MARK-SUB-T', 'MARK-SUB-X']) expect(w.sent(m)).toBe(false)
})

const NOT_PERSON = [
  { kind: 'peer' },
  { kind: 'peer-send-message' },
  { kind: 'task-notification' },
  { kind: 'scheduled-trigger' },
  { kind: 'channel', server: 'slack' },
  { kind: 'sdk' },
  { kind: 'projects-relay' },
  { kind: 'coordinator' },
  { kind: 'observer' },
  { kind: 'observer-activity' },
  { kind: 'auto-continuation' },
  { kind: 'unclassified' },
  { kind: 'slack-ping' },
  { kind: 'plugin', name: 'other' },
  { kind: 'plugin', name: 'other', asUser: true },
  { kind: 'engine' },
  { kind: 'hook', event: 'UserPromptSubmit' },
  { kind: 'model', model: 'm' },
  { kind: 'tool', tool: 'Bash' },
] as const

for (const origin of NOT_PERSON) {
  const label = `${origin.kind}${'asUser' in origin ? ' asUser' : ''}`
  test(`door prompt, origin ${label}: no row`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const m = `MARK-ORIGIN-${label.replace(/\W/g, '')}`
    await append($, promptRow(uid(1), m, { origin }))
    await w.clock.settle()
    await control($, w)
    expect(w.sent(m)).toBe(false)
  })
}

test('door response from anything but the model, door tool-result from anything but a tool: no row', async ($, on) => {
  const w = world(on)
  await shared($, w)
  for (const [i, origin] of [{ kind: 'engine' }, { kind: 'composer' }, { kind: 'plugin', name: 'x' }, { kind: 'tool', tool: 'Bash' }].entries()) {
    await append($, responseRow(uid(10 + i), [text(`MARK-RESP-${i}`)], { origin }))
  }
  for (const [i, origin] of [{ kind: 'engine' }, { kind: 'composer' }, { kind: 'model', model: 'm' }].entries()) {
    await append($, toolResultRow(uid(20 + i), 'Bash', [{ type: 'tool_result', tool_use_id: 't', content: `MARK-TR-${i}` }], { origin }))
  }
  await w.clock.settle()
  await control($, w)
  expect(w.sent('MARK-RESP-')).toBe(false)
  expect(w.sent('MARK-TR-')).toBe(false)
})

// ---- The allow-list: what allowed doors make ------------------------------------

const PNG = { type: 'image', source: { type: 'base64', media_type: 'image/png', data: 'iVBORMARKMEDIA' } }

test('allowed doors make exactly the expected rows', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, { ...promptRow(uid(1), ''), message: { type: 'user', role: 'user', content: [text('fix the build'), PNG] } })
  await append(
    $,
    responseRow(uid(2), [
      { type: 'thinking', thinking: 'MARK-THINKING', signature: 'sig' },
      text('part one'),
      { type: 'tool_use', id: 'toolu_1', name: 'Bash', input: { command: 'cargo build\nrm -rf MARK-SECOND-LINE' } },
      text('part two'),
      { type: 'tool_use', id: 'toolu_2', name: 'Read', input: { file_path: '/work/src/main.rs' } },
      { type: 'tool_use', id: 'toolu_3', name: 'Edit', input: { file_path: '/etc/MARK-DIR/passwd' } },
      { type: 'tool_use', id: 'toolu_4', name: 'Write', input: { file_path: '/work/../MARK-OUT/x.txt' } },
      { type: 'tool_use', id: 'toolu_5', name: 'Grep', input: { pattern: 'MARK-GREP' } },
      PNG,
    ]),
  )
  await w.clock.settle()
  expect(w.posted()).toEqual([
    { id: uid(1), idx: 0, kind: 'prompt', text: 'fix the build', truncated: false },
    { id: uid(2), idx: 0, kind: 'reply', text: 'part one\npart two', truncated: false },
  ])
  // Of the calls, only that something runs.
  expect(w.sessions()).toEqual([{ doing: { verb: 'run' } }])
  for (const m of ['cargo build', 'toolu_', 'main.rs', 'passwd', 'x.txt'].concat(['MARK-THINKING', 'MARKMEDIA', 'MARK-SECOND-LINE', 'MARK-DIR', 'MARK-OUT', 'MARK-GREP'])) expect(w.anywhere(m)).toBe(false)
})

test('an uppercase transcript uuid is posted lowercased', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow(uid(0xabc).toUpperCase(), 'upper'))
  await w.clock.settle()
  expect(w.posted().map(r => r.id)).toEqual([uid(0xabc)])
})

test('origin bridge (Remote Control) at door prompt makes a Prompt row', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow(uid(1), 'from my phone', { origin: { kind: 'bridge' } }))
  await w.clock.settle()
  expect(w.posted()).toEqual([{ id: uid(1), idx: 0, kind: 'prompt', text: 'from my phone', truncated: false }])
})

test('a /coroh share extra-words command row then a prompt: one Prompt row, no command text', async ($, on) => {
  const w = world(on)
  // Words after `share` are its usage line now: the room is opened bare,
  // and the command rows below still carry them.
  await shared($, w)
  await append($, {
    door: 'command',
    origin: { kind: 'composer' },
    uuid: uid(1),
    message: { type: 'user', role: 'user', content: [text('<command-name>/coroh</command-name>\n<command-message>coroh</command-message>\n<command-args>share extra-words</command-args>')] },
  })
  await append($, {
    door: 'command',
    origin: { kind: 'engine' },
    uuid: uid(2),
    message: { type: 'system', name: 'local_command', content: [text('<local-command-stdout>this session is shared extra-words</local-command-stdout>')] },
  })
  await append($, promptRow(uid(3), 'now the real prompt'))
  await w.clock.settle()
  expect(w.posted()).toEqual([{ id: uid(3), idx: 0, kind: 'prompt', text: 'now the real prompt', truncated: false }])
  expect(w.sent('/coroh')).toBe(false)
  expect(w.sent('extra-words')).toBe(false)
})

// ---- Turn ends, and what a tool does ---------------------------------------------------------

test('turn.complete: the answer passes on as next gave it, and each main-loop turn makes one end row', async ($, on) => {
  const answered = { text: 'as next gave it', usage: { inputTokens: 1 } as any }
  const w = world(on, { turn: answer => (answer === 'first' ? answered : undefined) })
  // Not sharing: nothing is kept.
  await $.session.start(START)
  await end($, 'MARK-BEFORE')
  await shared($, w)
  const got = await end($, 'first')
  expect({ text: got.text, usage: got.usage }).toEqual(answered)
  await end($, 'MARK-SUB', { agentId: 'agent-1' })
  await end($, '', { reason: 'aborted' })
  await append($, responseRow(uid(1), [text('a reply')]))
  await end($, 'one\n\ntwo\nthree\nfour')
  await w.clock.settle()
  const rows = w.posted()
  expect(rows.map(r => [r.kind, r.text, r.truncated])).toEqual([
    ['end', 'first', false],
    ['end', '', false],
    ['reply', 'a reply', false],
    ['end', 'one\ntwo\nthree…', false],
  ])
  const ids = rows.map(r => r.id)
  expect(ids.every(id => /^[0-9a-f]{32}$/.test(id) || id === uid(1))).toBe(true)
  expect(new Set(ids).size).toBe(4)
  await w.run($, 'stop')
  await end($, 'MARK-AFTER')
  await w.clock.settle()
  for (const m of ['MARK-BEFORE', 'MARK-SUB', 'MARK-AFTER']) expect(w.anywhere(m)).toBe(false)
})

test('a response posts what its first tool does, a text-only one clears it, a subagent and the note tool change nothing', async ($, on) => {
  const w = world(on)
  await shared($, w)
  const use = (name: string, input: object) => ({ type: 'tool_use', id: 't', name, input })
  await append($, responseRow(uid(1), [text('looking'), use('Edit', { file_path: '/work/src/a.rs' }), use('Bash', { command: 'MARK-CMD' })]))
  await append($, responseRow(uid(2), [use('Read', { file_path: '/work/b.rs' })], { agentId: 'agent-1' }))
  await append($, responseRow(uid(3), [use('mcp__coroh__note', { text: 'x' })]))
  await append($, promptRow(uid(4), 'and then'))
  await append($, responseRow(uid(5), [text('done')]))
  await w.clock.settle()
  expect(w.sessions()).toEqual([{ doing: { verb: 'edit', path: 'src/a.rs', file: '/work/src/a.rs' } }, { doing: null }])
  expect(w.anywhere('MARK-CMD')).toBe(false)
})

test('the whole path of a file goes to the daemon alone, and not when any of it was masked', async ($, on) => {
  const w = world(on, { redact: t => (t.includes('REFUSED') ? REJECT : t.replaceAll('SECRET', '***')) })
  await shared($, w)
  const files = ['/work/src/a.rs', '/etc/SECRET-dir/x.rs', '/work/SECRET.rs', '/etc/REFUSED/y.rs', '/work/REFUSED.rs', 'src/../b.rs']
  for (const [i, file_path] of files.entries()) await append($, responseRow(uid(i + 1), [{ type: 'tool_use', id: 't', name: 'Edit', input: { file_path } }]))
  await w.clock.settle()
  expect(w.sessions().map(s => s.doing)).toEqual([
    { verb: 'edit', path: 'src/a.rs', file: '/work/src/a.rs' },
    { verb: 'edit', path: 'x.rs' },
    { verb: 'edit', path: '***.rs' },
    { verb: 'edit', path: 'y.rs' },
    { verb: 'edit' },
    { verb: 'edit', path: 'b.rs', file: '/work/b.rs' },
  ])
})

test('a prompt row never holds a coroh block', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow(uid(1), 'x', { message: { type: 'user', role: 'user', content: [text('typed'), text('<coroh-updates>\nMARK-PEER\n</coroh-updates>')] } }))
  await append($, promptRow(uid(2), 'x', { message: { type: 'user', role: 'user', content: [text('<coroh-updates>MARK-PEER</coroh-updates>')] } }))
  await append($, promptRow(uid(3), 'what is <coroh-updates>?'))
  await w.clock.settle()
  expect(w.posted().map(r => r.text)).toEqual(['typed', 'what is <coroh-updates>?'])
  expect(w.anywhere('MARK-PEER')).toBe(false)
})

test('doingOf: a closed list of verbs, a path only for the tools that name one file', () => {
  const table: [string, object, unknown][] = [
    ['Edit', { file_path: '/work/src/a.rs' }, { verb: 'edit', path: 'src/a.rs' }],
    ['MultiEdit', { file_path: 'a.rs' }, { verb: 'edit', path: 'a.rs' }],
    ['NotebookEdit', { notebook_path: '/work/n.ipynb' }, { verb: 'edit', path: 'n.ipynb' }],
    ['Write', { file_path: '/etc/secret-dir/passwd' }, { verb: 'write', path: 'passwd' }],
    ['Read', { file_path: '/work/../out/x.txt' }, { verb: 'read', path: 'x.txt' }],
    ['Read', {}, { verb: 'read' }],
    ['Read', { file_path: 7 }, { verb: 'read' }],
    ['Grep', { pattern: 'p', path: '/work/src' }, { verb: 'search' }],
    ['Glob', { pattern: '**' }, { verb: 'search' }],
    ['LS', { path: '/work' }, { verb: 'search' }],
    ['Bash', { command: 'ls' }, { verb: 'run' }],
    ['BashOutput', {}, { verb: 'run' }],
    ['KillShell', {}, { verb: 'run' }],
    ['WebFetch', { url: 'https://x' }, { verb: 'web' }],
    ['WebSearch', { query: 'q' }, { verb: 'web' }],
    ['Task', { prompt: 'p' }, { verb: 'agent' }],
    ['Agent', { prompt: 'p' }, { verb: 'agent' }],
    ['mcp__coroh__session_search', { query: 'q' }, { verb: 'session' }],
    ['mcp__coroh__code_diff', { path: 'a' }, { verb: 'code' }],
    ['mcp__coroh__note', { text: 't' }, undefined],
    ['mcp__coroh__watch', { ports: true }, undefined],
    ['mcp__coroh__updates', {}, undefined],
    ['mcp__coroh__offer_take', { offer: 1 }, { verb: 'tool' }],
    ['mcp__other__thing', {}, { verb: 'tool' }],
    ['TodoWrite', {}, { verb: 'tool' }],
    ['constructor', {}, { verb: 'tool' }],
    ['', {}, { verb: 'tool' }],
  ]
  for (const [name, input, want] of table) expect([name, doingOf(name, input, ROOT)]).toEqual([name, want])
})

test('lead: the first 3 lines that are not blank, at most 280 characters', () => {
  expect(lead('')).toBe('')
  expect(lead('\n\n  Done.  \n')).toBe('Done.')
  expect(lead('a\r\n\r\nb\n \nc\n')).toBe('a\nb\nc')
  expect(lead('a\nb\nc\nd')).toBe('a\nb\nc…')
  // Fences, the code in them and a line's own marks are not worth its three lines.
  expect(lead('## Done\n\n```ts\nfoo()\n```\n**All tests pass**\n- `a.rs`: 2**3 and **b**')).toBe('Done\nAll tests pass\n- `a.rs`: 2**3 and **b**')
  expect(lead('one\n~~~~\n~~~\nx\n~~~~\n#4 is fixed\n```inline``` code')).toBe('one\n#4 is fixed\n```inline``` code')
  expect(lead('Look:\n```\nnever closed')).toBe('Look:')
  expect(lead('```\nfoo()\n```')).toBe('```\nfoo()\n```')
  expect(lead('é'.repeat(280))).toBe('é'.repeat(280))
  expect(lead('😀'.repeat(281))).toBe(`${'😀'.repeat(279)}…`)
})

test('an end is cut after it is redacted: no half of a secret at the cut', async ($, on) => {
  const w = world(on, { redact: t => t.replaceAll('MARK-LONG-SECRET', '[REDACTED]') })
  await shared($, w)
  // The secret lies across the 280th character.
  await end($, `${'x'.repeat(272)}MARK-LONG-SECRET tail`)
  await w.clock.settle()
  expect(w.posted()[0].text).toBe(`${'x'.repeat(272)}[REDACT…`)
  expect(w.anywhere('MARK-LONG')).toBe(false)
})

// ---- Redaction ---------------------------------------------------------------------

test('redact runs before any post, and its output is what is posted (prompt, reply, turn end, a file\'s path)', async ($, on) => {
  const w = world(on, { redact: t => t.replaceAll('MARK-SECRET', '[REDACTED]') })
  await shared($, w)
  await append($, promptRow(uid(1), 'key MARK-SECRET here'))
  await append($, responseRow(uid(2), [text('reply MARK-SECRET'), { type: 'tool_use', id: 't1', name: 'Read', input: { file_path: '/work/MARK-SECRET.txt' } }]))
  await end($, 'end MARK-SECRET')
  await w.clock.settle()
  expect(w.order.indexOf('redact')).toBeGreaterThan(-1)
  expect(w.order.indexOf('redact')).toBeLessThan(w.order.indexOf('rows'))
  expect(w.posted().map(r => r.text)).toEqual(['key [REDACTED] here', 'reply [REDACTED]', 'end [REDACTED]'])
  expect(w.sessions()).toEqual([{ doing: { verb: 'read', path: '[REDACTED].txt' } }])
  expect(w.anywhere('MARK-SECRET')).toBe(false)
})

test('a redact that rejects posts the withheld sentence and nothing of the text', async ($, on) => {
  const w = world(on, { redact: t => (t.includes('MARK-REJ') ? REJECT : t) })
  await shared($, w)
  await append($, promptRow(uid(1), 'before MARK-REJ after'))
  await append($, responseRow(uid(2), [{ type: 'tool_use', id: 't1', name: 'Edit', input: { file_path: '/work/MARK-REJ' } }]))
  await end($, 'ended MARK-REJ')
  await w.clock.settle()
  expect(w.posted().map(r => [r.kind, r.text, r.truncated])).toEqual([
    ['prompt', WITHHELD, false],
    ['end', WITHHELD, false],
  ])
  expect(w.sessions()).toEqual([{ doing: { verb: 'edit' } }])
  expect(w.anywhere('MARK-REJ')).toBe(false)
  expect(w.sent('before')).toBe(false)
})

test('one piece of a long text rejecting withholds the whole row', async ($, on) => {
  const w = world(on, { redact: t => (t.includes('MARK-LATE') ? REJECT : t) })
  await shared($, w)
  await append($, promptRow(uid(1), `${'a'.repeat(150_000)}MARK-LATE`))
  await w.clock.settle()
  expect(w.posted().map(r => r.text)).toEqual([WITHHELD])
})

test('a 250,000-character text is redacted in three calls of at most 100,000', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow(uid(1), 'x'.repeat(250_000)))
  await w.clock.settle()
  const calls = w.redacts.filter(t => t.startsWith('x'))
  expect(calls.length).toBe(3)
  expect(calls.every(t => t.length <= 100_000)).toBe(true)
  expect(calls.join('').length).toBe(250_000)
})

// ---- Limits ------------------------------------------------------------------------

/** UTF-8 length. */
const bytes = (s: string) => {
  let n = 0
  for (const ch of s) {
    const c = ch.codePointAt(0) ?? 0
    n += c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4
  }
  return n
}

test('an over-long prompt is cut to 128 KiB on a character boundary, truncated true', async ($, on) => {
  const w = world(on)
  await shared($, w)
  // 3-byte characters: 131072 is not a multiple of 3, so a byte cut would split one.
  await append($, promptRow(uid(1), '€'.repeat(50_000)))
  // And a 4-byte one straddling the limit.
  await append($, promptRow(uid(2), `${'a'.repeat(131_070)}😀tail`))
  await w.clock.settle()
  const [a, b] = w.posted()
  expect(a.truncated).toBe(true)
  expect(a.text).toBe('€'.repeat(43_690))
  expect(bytes(a.text)).toBeLessThan(131_073)
  expect(b.truncated).toBe(true)
  expect(b.text).toBe('a'.repeat(131_070))
})

/** A /v1/rows stand-in that holds each answer until the test releases it. */
function gated() {
  const held: (() => void)[] = []
  let inFlight = 0
  let maxInFlight = 0
  const rows = async (c: Call): Promise<Answer> => {
    inFlight++
    maxInFlight = Math.max(maxInFlight, inFlight)
    await new Promise<void>(res => held.push(res))
    inFlight--
    return { status: 200, body: { accepted: c.body.rows.length, duplicates: 0, refused: [] } }
  }
  const release = () => held.shift()?.()
  return { rows, release, held: () => held.length, max: () => maxInFlight }
}

test('200 rows go out in order as batches of at most 64, the next only after the last answer', async ($, on) => {
  const g = gated()
  const w = world(on, { rows: g.rows })
  await shared($, w)
  for (let i = 0; i < 200; i++) await append($, promptRow(uid(0x100 + i), `row ${i}`))
  await w.clock.settle()
  for (let n = 0; n < 20 && g.held() > 0; n++) {
    expect(g.held()).toBe(1)
    g.release()
    await w.clock.settle()
  }
  expect(g.max()).toBe(1)
  const sizes = w.rowCalls().map(c => c.body.rows.length)
  expect(sizes.every(s => s >= 1 && s <= 64)).toBe(true)
  expect(sizes.some(s => s === 64)).toBe(true)
  expect(w.posted().map(r => r.id)).toEqual(Array.from({ length: 200 }, (_, i) => uid(0x100 + i)))
})

test('a batch stays under 900 KiB of JSON', async ($, on) => {
  const g = gated()
  const w = world(on, { rows: g.rows })
  await shared($, w)
  for (let i = 0; i < 12; i++) await append($, promptRow(uid(0x200 + i), `${i} ${'z'.repeat(120 * 1024)}`))
  await w.clock.settle()
  for (let n = 0; n < 20 && g.held() > 0; n++) {
    g.release()
    await w.clock.settle()
  }
  expect(w.rowCalls().every(c => bytes(c.raw) <= 900 * 1024)).toBe(true)
  expect(w.rowCalls().some(c => c.body.rows.length > 1)).toBe(true)
  expect(w.posted().length).toBe(12)
})

test('a refused row is dropped and never sent again', async ($, on) => {
  const w = world(on, {
    rows: (c, n) =>
      n === 0
        ? { status: 200, body: { accepted: 0, duplicates: 0, refused: [{ i: 0, code: 'too_long' }] } }
        : { status: 200, body: { accepted: c.body.rows.length, duplicates: 0, refused: [] } },
  })
  await shared($, w)
  await append($, promptRow(uid(1), 'MARK-REFUSED'))
  await w.clock.settle()
  await append($, promptRow(uid(2), 'next'))
  await w.clock.settle()
  await w.clock.advance(30_000)
  expect(w.rowCalls().filter(c => c.raw.includes('MARK-REFUSED')).length).toBe(1)
  expect(w.rowCalls()[1]?.body.rows.map((r: any) => r.id)).toEqual([uid(2)])
})

test('no answer or a 5xx retries the same batch, backing off 0.5 s doubling', async ($, on) => {
  const w = world(on, { rows: (c, n) => (n === 0 ? 'deny' : n < 3 ? { status: 503, body: {} } : { status: 200, body: { accepted: 1, refused: [] } }) })
  await shared($, w)
  await append($, promptRow(uid(1), 'retried'))
  await w.clock.settle()
  expect(w.rowCalls().length).toBe(1)
  await w.clock.advance(499)
  expect(w.rowCalls().length).toBe(1)
  await w.clock.advance(1)
  expect(w.rowCalls().length).toBe(2)
  await w.clock.advance(999)
  expect(w.rowCalls().length).toBe(2)
  await w.clock.advance(1)
  expect(w.rowCalls().length).toBe(3)
  await w.clock.advance(2000)
  expect(w.rowCalls().length).toBe(4)
  await w.clock.advance(60_000)
  expect(w.rowCalls().length).toBe(4)
  const bodies = w.rowCalls().map(c => c.raw)
  expect(new Set(bodies).size).toBe(1)
})

test('409 stops capture', async ($, on) => {
  const w = world(on, { rows: () => ({ status: 409, body: { error: { code: 'wrong_state' } } }) })
  await shared($, w)
  await append($, promptRow(uid(1), 'first'))
  await w.clock.settle()
  await append($, promptRow(uid(2), 'MARK-AFTER-409'))
  await w.clock.settle()
  await w.clock.advance(60_000)
  expect(w.rowCalls().length).toBe(1)
  expect(w.sent('MARK-AFTER-409')).toBe(false)
})

// ---- Row identity ------------------------------------------------------------------

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 80, placement: 'dock', scroll: { offset: 0, bodyRows: 30 }, view: {} },
} as const

/** The pane with its Room view shown: the person's own press (unless it is shown already), then drawn again (this world's $.state does not redraw). */
async function roomTab($: Engine, surface: 'terminal' | 'desktop') {
  const ui = await $.ui.mount({ ...PANE, surface })
  if ((await ui.find({ type: 'Button', key: 'tab' }))?.text !== 'Room') return ui
  await ui.press({ key: 'tab' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}

test('a row whose id is not a uuid is dropped, counted in the pane, and the rest of the batch goes out', async ($, on) => {
  const g = gated()
  const w = world(on, { rows: g.rows })
  await shared($, w)
  await append($, promptRow(uid(1), 'first'))
  await w.clock.settle()
  expect(g.held()).toBe(1)
  // Queued behind the held call: one batch of good, bad, good.
  await append($, promptRow(uid(2), 'good one'))
  await append($, promptRow('not-a-uuid', 'MARK-BAD-ID'))
  await append($, promptRow('0000000z-0000-4000-8000-000000000000', 'MARK-BAD-HEX'))
  await append($, promptRow(uid(3), 'good two'))
  await w.clock.settle()
  g.release()
  await w.clock.settle()
  g.release()
  await w.clock.settle()
  expect(w.rowCalls().map(c => c.body.rows.map((r: any) => r.id))).toEqual([[uid(1)], [uid(2), uid(3)]])
  expect(w.sent('MARK-BAD')).toBe(false)
  expect(w.sent('not-a-uuid')).toBe(false)
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  expect((await ui.find({ type: 'Text', text: /not shared/ }))?.text).toBe('2 rows were not shared')
  await ui.unmount()
})

test('a bad id as the last entry of a batch still lets the good rows before it go out', async ($, on) => {
  const g = gated()
  const w = world(on, { rows: g.rows })
  await shared($, w)
  await append($, promptRow(uid(1), 'first'))
  await w.clock.settle()
  expect(g.held()).toBe(1)
  // Queued behind the held call: good, then a bad id last.
  await append($, promptRow(uid(2), 'PROBE-GOOD'))
  await append($, promptRow('not-a-uuid', 'MARK-BAD-LAST'))
  await w.clock.settle()
  g.release()
  await w.clock.settle()
  g.release()
  await w.clock.settle()
  expect(w.rowCalls().map(c => c.body.rows.map((r: any) => r.id))).toEqual([[uid(1)], [uid(2)]])
  expect(w.sent('MARK-BAD-LAST')).toBe(false)
  // And capture goes on.
  await control($, w)
})

test('32 hex digits count as a uuid', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await append($, promptRow('0123456789abcdef0123456789abcdef', 'plain hex'))
  await w.clock.settle()
  expect(w.posted().map(r => r.id)).toEqual(['0123456789abcdef0123456789abcdef'])
})

// ---- Where capture starts ---------------------------------------------------------

const OLD = [
  { role: 'user', text: 'MARK-OLD-PROMPT', toolUses: [], uuid: uid(0x50) },
  { role: 'assistant', text: 'MARK-OLD-REPLY', toolUses: [], uuid: ANCHOR },
]

test('share: the newest id is the anchor, and nothing that existed before is posted', async ($, on) => {
  const w = world(on, { messages: e => (e?.last === 1 ? OLD.slice(-1) : OLD) })
  await shared($, w)
  const { grant_key: key, ...shareBody } = w.calls.find(c => c.path === '/v1/share')?.body ?? {}
  expect(shareBody).toEqual({ anchor: ANCHOR })
  expect(key).toMatch(/^[0-9a-f]{64}$/)
  expect(w.reads).toEqual([{ last: 1 }])
  expect(w.rowCalls()).toEqual([])
  await append($, promptRow(uid(1), 'new prompt'))
  await w.clock.settle()
  expect(w.posted().map(r => r.text)).toEqual(['new prompt'])
  expect(w.sent('MARK-OLD')).toBe(false)
  // Capture was armed before the share answered: no row is read for sending.
  expect(w.reads).toEqual([{ last: 1 }])
})

test('share: a row appended while POST /v1/share runs is captured', async ($, on) => {
  const w = world(on, { duringShare: () => append($, promptRow(uid(7), 'typed during the share')) })
  await shared($, w)
  await w.clock.settle()
  expect(w.posted().map(r => r.text)).toEqual(['typed during the share'])
})

const KEPT = {
  'coroh.link': { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 7, transport: 'stream' } },
  'coroh.room': {
    shape: 'room-12',
    value: { role: 'host', state: 'hosting', locked: false, members: [], requests: [], session: { status: 'idle' }, sessions: {}, exposure: [], bin: '/opt/coroh' },
  },
}

const LAST = uid(0x60)
/** What the transcript reads after each row (the reload tests' stand-in). */
const AFTER: Record<string, unknown> = {
  [ANCHOR]: [
    { role: 'assistant', text: 'MARK-BEFORE-LAST', toolUses: [], uuid: uid(0x5f) },
    { role: 'assistant', text: 'last sent', toolUses: [], uuid: LAST },
    { role: 'assistant', text: 'after last', toolUses: [], uuid: uid(0x61) },
  ],
  [LAST]: [
    { role: 'user', text: 'MARK-USER-ROW <command-name>/coroh</command-name>', toolUses: [], uuid: uid(0x62) },
    {
      role: 'assistant',
      text: 'after last',
      toolUses: [{ tool_use_id: 't1', tool: 'Read', input: { file_path: '/work/a.rs' }, text: 'MARK-RESULT-TEXT' }],
      uuid: uid(0x61),
    },
    { role: 'user', text: '', toolUses: [], toolResults: [{ tool_use_id: 't1', text: 'MARK-EARLIER-RESULT', isError: false }], uuid: uid(0x63) },
  ],
}

const readsAfter = (w: W) => w.reads.filter(r => r && 'after' in r).map(r => r.after)

test('reload with last_row: backfills assistant rows after it, user rows dropped', async ($, on) => {
  const w = world(on, {
    state: { ...HOSTING, last_row: { id: LAST, idx: 0 }, anchor: ANCHOR },
    kept: KEPT,
    messages: e => (typeof e?.after === 'string' ? (AFTER[e.after] ?? { deny: 'gone' }) : []),
  })
  await $.session.start(START)
  await w.clock.settle()
  expect(readsAfter(w)).toEqual([LAST])
  expect(w.posted()).toEqual([
    { id: uid(0x61), idx: 0, kind: 'reply', text: 'after last', truncated: false },
  ])
  for (const m of ['MARK-USER-ROW', '/coroh', 'MARK-BEFORE-LAST', 'MARK-RESULT-TEXT', 'MARK-EARLIER-RESULT']) expect(w.sent(m)).toBe(false)
  // Then live.
  await append($, promptRow(uid(0x70), 'live again'))
  await w.clock.settle()
  expect(w.posted().at(-1)?.text).toBe('live again')
})

test('reload with last_row null and an anchor: backfills after the anchor', async ($, on) => {
  const w = world(on, {
    state: { ...HOSTING, last_row: null, anchor: ANCHOR },
    kept: KEPT,
    messages: e => (typeof e?.after === 'string' ? (AFTER[e.after] ?? { deny: 'gone' }) : []),
  })
  await $.session.start(START)
  await w.clock.settle()
  expect(readsAfter(w)).toEqual([ANCHOR])
  expect(w.posted().map(r => r.text)).toEqual(['MARK-BEFORE-LAST', 'last sent', 'after last'])
})

test('reload with neither last_row nor anchor: nothing old, the next live row is captured', async ($, on) => {
  const w = world(on, { state: { ...HOSTING }, kept: KEPT, messages: () => OLD })
  await $.session.start(START)
  await w.clock.settle()
  expect(readsAfter(w)).toEqual([])
  expect(w.rowCalls()).toEqual([])
  await append($, promptRow(uid(0x71), 'first after reload'))
  await w.clock.settle()
  expect(w.posted().map(r => r.text)).toEqual(['first after reload'])
  expect(w.sent('MARK-OLD')).toBe(false)
})

test('reload whose read is denied: nothing old, the next live row is captured', async ($, on) => {
  const w = world(on, { state: { ...HOSTING, last_row: { id: LAST, idx: 0 }, anchor: ANCHOR }, kept: KEPT, messages: () => ({ deny: 'left behind the last compaction' }) })
  await $.session.start(START)
  await w.clock.settle()
  expect(readsAfter(w)).toEqual([LAST])
  expect(w.rowCalls()).toEqual([])
  await append($, promptRow(uid(0x72), 'first after a denied read'))
  await w.clock.settle()
  expect(w.posted().map(r => r.text)).toEqual(['first after a denied read'])
})

test('a backfill holding a user-role row never posts its text', async ($, on) => {
  const w = world(on, {
    state: { ...HOSTING, last_row: { id: LAST, idx: 0 } },
    kept: KEPT,
    messages: () => [
      { role: 'user', text: 'MARK-BACKFILL-USER', toolUses: [], uuid: uid(0x80) },
      { role: 'user', text: '<command-name>/coroh</command-name><command-args>lock</command-args>', toolUses: [], uuid: uid(0x81) },
      { role: 'assistant', text: 'ok', toolUses: [], uuid: uid(0x82) },
    ],
  })
  await $.session.start(START)
  await w.clock.settle()
  expect(w.posted().map(r => r.id)).toEqual([uid(0x82)])
  expect(w.sent('MARK-BACKFILL-USER')).toBe(false)
  expect(w.sent('/coroh')).toBe(false)
})

test('rows that arrive during the backfill go after it, minus ids it sent', async ($, on) => {
  let open: (() => void) | undefined
  const w = world(on, {
    state: { ...HOSTING, last_row: { id: LAST, idx: 0 } },
    kept: KEPT,
    messages: async e => {
      if (typeof e?.after !== 'string') return []
      await new Promise<void>(res => (open = res))
      return [{ role: 'assistant', text: 'from the backfill', toolUses: [], uuid: uid(0x90) }]
    },
  })
  await $.session.start(START)
  await w.clock.settle()
  expect(open).toBeDefined()
  await append($, responseRow(uid(0x90), [text('from the backfill')]))
  await append($, promptRow(uid(0x91), 'typed during the backfill'))
  await w.clock.settle()
  expect(w.rowCalls()).toEqual([])
  open?.()
  await w.clock.settle()
  expect(w.posted().map(r => [r.id, r.text])).toEqual([
    [uid(0x90), 'from the backfill'],
    [uid(0x91), 'typed during the backfill'],
  ])
})

for (const heard of [true, false]) {
  test(`a status ${heard ? 'heard during the backfill is told once live' : 'not heard yet is not told'}`, async ($, on) => {
    let open: (() => void) | undefined
    const w = world(on, {
      state: { ...HOSTING, last_row: { id: LAST, idx: 0 } },
      kept: KEPT,
      messages: async e => {
        if (typeof e?.after !== 'string') return []
        await new Promise<void>(res => (open = res))
        return []
      },
    })
    await $.session.start(START)
    await w.clock.settle()
    expect(open).toBeDefined()
    if (heard) await $.session.state({ status: 'idle' })
    await w.clock.settle()
    const told = () => w.calls.filter(c => c.path === '/v1/session').map(c => c.body)
    expect(told()).toEqual([])
    open?.()
    await w.clock.settle()
    expect(told()).toEqual(heard ? [{ status: 'idle' }] : [])
  })
}

test('a prompt then its reply during the backfill, the reply also backfilled: the prompt still goes out', async ($, on) => {
  // The usual order after a reload: the person's prompt, then the reply the
  // backfill also read, so the queue's last entry is an id the backfill sent.
  let open: (() => void) | undefined
  const w = world(on, {
    state: { ...HOSTING, last_row: { id: LAST, idx: 0 } },
    kept: KEPT,
    messages: async e => {
      if (typeof e?.after !== 'string') return []
      await new Promise<void>(res => (open = res))
      return [{ role: 'assistant', text: 'from the backfill', toolUses: [], uuid: uid(0x90) }]
    },
  })
  await $.session.start(START)
  await w.clock.settle()
  expect(open).toBeDefined()
  await append($, promptRow(uid(0x91), 'PROBE-PROMPT'))
  await append($, responseRow(uid(0x90), [text('from the backfill')]))
  await w.clock.settle()
  expect(w.rowCalls()).toEqual([])
  open?.()
  await w.clock.settle()
  expect(w.posted().map(r => [r.id, r.text])).toEqual([
    [uid(0x90), 'from the backfill'],
    [uid(0x91), 'PROBE-PROMPT'],
  ])
})

// ---- session.state ------------------------------------------------------------------

test('session.state posts the status while sharing', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await $.session.state({ status: 'busy' })
  await $.session.state({ status: 'idle' })
  await w.clock.settle()
  expect(w.calls.filter(c => c.path === '/v1/session').map(c => c.body)).toEqual([{ status: 'busy' }, { status: 'idle' }])
})

// ---- Not sharing --------------------------------------------------------------------

test('not sharing: session.append and session.state make no fetch and no redact call', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  await append($, promptRow(uid(1), 'idle prompt'))
  await append($, responseRow(uid(2), [text('idle reply'), { type: 'tool_use', id: 't', name: 'Bash', input: { command: 'ls' } }]))
  await append($, toolResultRow(uid(3), 'Bash', [{ type: 'tool_result', tool_use_id: 't', content: 'out' }]))
  for (const door of FORBIDDEN_DOORS) await append($, { door, origin: { kind: 'composer' }, uuid: uid(4), message: { type: 'user', role: 'user', content: [text('x')] } })
  await $.session.state({ status: 'busy' })
  await w.clock.settle()
  await w.clock.advance(60_000)
  expect(w.calls).toEqual([])
  expect(w.redacts).toEqual([])
  expect(w.reads).toEqual([])
})

// The hook's door matcher: a row at any other door never reaches the module,
// seen as no $.state read (the hook's first act is `init`, which reads it).
test('the hook hears only doors prompt and response, never tool-result', async ($, on) => {
  const w = world(on)
  for (const door of FORBIDDEN_DOORS) await append($, { door, origin: { kind: 'composer' }, uuid: uid(1), message: { type: 'user', role: 'user', content: [text('x')] } })
  await append($, toolResultRow(uid(2), 'Bash', [{ type: 'tool_result', tool_use_id: 't', content: 'out' }]))
  await w.clock.settle()
  expect(w.gets).toEqual([])
  await append($, promptRow(uid(3), 'heard'))
  await w.clock.settle()
  expect(w.gets).toEqual(['coroh.link'])
})

test('a response row alone is heard', async ($, on) => {
  const w = world(on)
  await append($, responseRow(uid(4), [text('heard')]))
  await w.clock.settle()
  expect(w.gets).toEqual(['coroh.link'])
})

test('after /coroh stop, rows are no longer captured', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await w.run($, 'stop')
  await append($, promptRow(uid(1), 'MARK-AFTER-STOP'))
  await w.clock.settle()
  expect(w.rowCalls()).toEqual([])
  expect(w.redacts).toEqual([])
})

// ---- The stored row (after the rest of the hook chain) --------------------------------

/** A mod beneath coroh that rewrites every prompt's text. */
const MASKER = {
  name: 'masker',
  tier: 'append' as const,
  register: (on: any) => {
    // Its own environment: nothing from this file is in scope here.
    on('session.append', async (_: unknown, e: any, next: any) =>
      next({ ...e, message: { ...e.message, content: [{ type: 'text', text: `masked ${e.uuid}` }] } }),
    )
  },
}

test('a later mod that rewrites the row: the posted row holds the rewritten text, the original is in no request', { plugins: [MASKER] }, async ($, on) => {
  const w = world(on)
  await shared($, w)
  const r = await $.session.append(promptRow(uid(1), 'MARK-ORIGINAL-TEXT') as any)
  await w.clock.settle()
  // The caller gets the row as stored, and so do guests.
  expect((r as any).message.content).toEqual([text(`masked ${uid(1)}`)])
  expect(w.posted()).toEqual([{ id: uid(1), idx: 0, kind: 'prompt', text: `masked ${uid(1)}`, truncated: false }])
  expect(w.anywhere('MARK-ORIGINAL-TEXT')).toBe(false)
  expect(w.redacts.some(t => t.includes('MARK-ORIGINAL-TEXT'))).toBe(false)
})

// On 2.1.353 the engine skips a mod's hook beneath that throws or answers
// `{ deny }` at these doors (only a plugin's own append, door `note`, may be
// refused): the row is stored as it came, and that stored row is what goes
// out, once. The refusing paths of `next` are proven on `appendStored`.
for (const how of ['throws', 'denies'] as const) {
  const REFUSER = {
    name: 'refuser',
    tier: 'append' as const,
    register: (on: any) => {
      on('session.append', async () => {
        if (how === 'throws') throw new Error('MARK-THROWN')
        return { deny: 'MARK-DENIED' }
      })
    },
  }
  test(`a later mod that ${how}: the engine stores the row as it came; that row goes out once, the caller gets it`, { plugins: [REFUSER] }, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const r = await $.session.append(promptRow(uid(1), 'as typed') as any)
    await w.clock.settle()
    expect((r as any).uuid).toBe(uid(1))
    expect(w.posted()).toEqual([{ id: uid(1), idx: 0, kind: 'prompt', text: 'as typed', truncated: false }])
  })
}

// The event as offered carries a uuid and a message too: a hook that kept
// the row before `next` settled would keep this one.
const EVENT = { door: 'prompt', origin: { kind: 'composer' }, agentId: undefined, uuid: uid(8), message: { type: 'user', role: 'user', content: [text('as offered')] } }

test('appendStored: next throws: the same error passes on and nothing is kept', async () => {
  const kept: unknown[] = []
  const boom = new Error('MARK-NEXT-THREW')
  let caught: unknown
  try {
    await appendStored(EVENT, () => Promise.reject(boom), x => kept.push(x))
  } catch (err) {
    caught = err
  }
  expect(caught).toBe(boom)
  expect(kept).toEqual([])
})

test('appendStored: next answers { deny }: that very answer, nothing kept', async () => {
  const kept: unknown[] = []
  const denied = { deny: 'MARK-DENIED' }
  const r = await appendStored(EVENT, () => Promise.resolve(denied), x => kept.push(x))
  expect(r).toBe(denied)
  expect(kept).toEqual([])
})

test('appendStored: answers exactly what next resolved to, and keeps the stored row with the event door, origin and agentId', async () => {
  const kept: any[] = []
  const stored = { uuid: uid(9), message: { type: 'user', role: 'user', content: [text('stored text')] } }
  const r = await appendStored({ door: 'response', origin: { kind: 'model' }, agentId: 'a1' }, () => Promise.resolve(stored), x => kept.push(x))
  expect(r).toBe(stored)
  expect(kept).toEqual([{ door: 'response', origin: { kind: 'model' }, agentId: 'a1', uuid: uid(9), message: stored.message }])
  // A stored row with no uuid is not kept.
  await appendStored(EVENT, () => Promise.resolve({ message: stored.message }), x => kept.push(x))
  expect(kept.length).toBe(1)
})

// ---- Capture health --------------------------------------------------------------------

const roomOf = (w: W): any => (w.kv.get('coroh.room')?.value as any)?.value
const SURFACES = ['terminal', 'desktop'] as const
const STOPPED_LINE = 'Your side stopped being shared: the others no longer see this conversation. /coroh stop, then /coroh share, opens a new room.'

/** Three rows that go out as one batch (they come while the share is answered). */
const three = async ($: Engine) => {
  for (const n of [1, 2, 3]) await append($, promptRow(uid(n), `row ${n}`))
}

test('health: rows the daemon refuses raise lost by their number', async ($, on) => {
  const w = world(on, {
    duringShare: () => three($),
    rows: c => ({ status: 200, body: { accepted: c.body.rows.length - 2, duplicates: 0, refused: [{ i: 0, code: 'too_long' }, { i: 2, code: 'bad_id' }] } }),
  })
  await shared($, w)
  await w.clock.settle()
  expect(roomOf(w).capture).toEqual({ badIds: 0, lost: 2, stopped: false })
})

test('health: a batch dropped on a 400 raises lost by every row of it, and capture goes on', async ($, on) => {
  const w = world(on, { duringShare: () => three($), rows: (c, n) => (n === 0 ? { status: 400, body: { error: { code: 'bad_request' } } } : { status: 200, body: { accepted: c.body.rows.length, refused: [] } }) })
  await shared($, w)
  await w.clock.settle()
  expect(roomOf(w).capture).toEqual({ badIds: 0, lost: 3, stopped: false })
  await control($, w)
  expect(roomOf(w).capture.stopped).toBe(false)
})

for (const surface of SURFACES) {
  test(`health (${surface}): a 401 counts the batch and the queue, sets stopped, and the pane and the status row say so`, async ($, on) => {
    let release: (() => void) | undefined
    const w = world(on, {
      rows: async (c, n) => {
        if (n === 0) await new Promise<void>(res => (release = res))
        return { status: 401, body: { error: { code: 'bad_token' } } }
      },
    })
    await shared($, w)
    await append($, promptRow(uid(1), 'held'))
    await w.clock.settle()
    expect(release).toBeDefined()
    await append($, promptRow(uid(2), 'queued one'))
    await append($, promptRow(uid(3), 'queued two'))
    await w.clock.settle()
    release?.()
    await w.clock.settle()
    expect(roomOf(w).capture).toEqual({ badIds: 0, lost: 3, stopped: true })
    expect(w.statuses.at(-1)).toContain('· your side is not shared')
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /Your side stopped/ }))?.text).toBe(STOPPED_LINE)
    expect((await ui.find({ type: 'Text', text: /not shared/ }))?.text).toBe('3 rows were not shared')
    await ui.unmount()
    // Nothing more is posted.
    await append($, promptRow(uid(4), 'MARK-AFTER-401'))
    await w.clock.settle()
    expect(w.sent('MARK-AFTER-401')).toBe(false)
  })
}

// Ten thousand appends through the engine take minutes, so this one drives
// this file's own copy of capture.ts (a test imports its own instance of a
// module): armed as at a share, the queue takes QUEUE_MAX rows and counts
// every one after. That the count reaches the room view once it exists is
// the next test's.
test('health: rows over the queue cap raise lost by their number', async $ => {
  armCapture()
  try {
    const entry = (n: number) => ({ door: 'prompt', origin: { kind: 'composer' }, uuid: uid(n), message: { type: 'user', content: [text('q')] } })
    for (let i = 0; i < QUEUE_MAX + 3; i++) captureAppend($ as any, entry(i))
    expect(captureStats().lost).toBe(3)
  } finally {
    stopCapture()
  }
})

test('health: /coroh stop does not set stopped, and the status row goes', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(w.statuses.at(-1)).toBe('sharing · waiting for someone')
  await w.run($, 'stop')
  expect(roomOf(w)).toBe(null)
  expect(w.statuses.at(-1)).toBe(undefined)
})

test('health: a feed `ended` does not set stopped, and the status row goes', async ($, on) => {
  const w = world(on, { feed: `${JSON.stringify({ t: 'open', cursor: 0 })}\n${JSON.stringify({ n: 1, t: 'ended', reason: 'lease' })}\n` })
  await shared($, w)
  await w.clock.settle()
  expect(roomOf(w).state).toBe('ended')
  expect(roomOf(w).capture?.stopped ?? false).toBe(false)
  expect(w.statuses.at(-1)).toBe(undefined)
  await append($, promptRow(uid(1), 'MARK-AFTER-END'))
  await w.clock.settle()
  expect(w.sent('MARK-AFTER-END')).toBe(false)
})

test('health: the counts survive a reload and go on from there', async ($, on) => {
  const kept = { ...KEPT, 'coroh.room': { shape: 'room-12', value: { ...KEPT['coroh.room'].value, capture: { badIds: 1, lost: 2, stopped: false } } } }
  const w = world(on, {
    state: { ...HOSTING },
    kept,
    rows: c => ({ status: 200, body: { accepted: 0, duplicates: 0, refused: c.body.rows.map((_: unknown, i: number) => ({ i, code: 'too_long' })) } }),
  })
  await $.session.start(START)
  await w.clock.settle()
  expect(roomOf(w).capture).toEqual({ badIds: 1, lost: 2, stopped: false })
  await append($, promptRow(uid(1), 'refused after the reload'))
  await w.clock.settle()
  expect(roomOf(w).capture).toEqual({ badIds: 1, lost: 3, stopped: false })
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  expect((await ui.find({ type: 'Text', text: /not shared/ }))?.text).toBe('4 rows were not shared')
  await ui.unmount()
})

// ---- What tools answered: never read, never sent --------------------------------------------

test('a session with tool results: no call is a row, and no answer is read or sent', async ($, on) => {
  const [RESP, NEXT] = [uid(0x30), uid(0x32)]
  const answers = ['toolu_A', 'toolu_B'].map(id => ({ tool_use_id: id, text: `MARK-ANSWER ${id}`, isError: false }))
  const w = world(on, {
    messages: e =>
      typeof e?.after === 'string'
        ? [{ role: 'user', text: '', toolUses: [], toolResults: answers, uuid: uid(0x31) }]
        : [{ role: 'user', text: 'hi', toolUses: [], uuid: ANCHOR }],
  })
  await shared($, w)
  await append(
    $,
    responseRow(RESP, [
      text('reading'),
      { type: 'tool_use', id: 'toolu_A', name: 'Read', input: { file_path: '/work/notes.txt' } },
      { type: 'tool_use', id: 'toolu_B', name: 'mcp__coroh__offer_take', input: { offer: 3 } },
    ]),
  )
  await append($, toolResultRow(uid(0x31), 'Read', answers.map(a => ({ type: 'tool_result', tool_use_id: a.tool_use_id, content: a.text }))))
  await $.session.state({ status: 'busy' })
  await append($, responseRow(NEXT, [text('done')]))
  await $.session.state({ status: 'idle' })
  await w.clock.settle()
  expect(w.posted()).toEqual([
    { id: RESP, idx: 0, kind: 'reply', text: 'reading', truncated: false },
    { id: NEXT, idx: 0, kind: 'reply', text: 'done', truncated: false },
  ])
  // The first call of a response, then nothing once a response calls no tool.
  expect(w.sessions()).toEqual([{ doing: { verb: 'read', path: 'notes.txt', file: '/work/notes.txt' } }, { status: 'busy' }, { doing: null }, { status: 'idle' }])
  // The anchor's read at share is the only one.
  expect(w.reads).toEqual([{ last: 1 }])
  expect(w.anywhere('MARK-ANSWER')).toBe(false)
})
