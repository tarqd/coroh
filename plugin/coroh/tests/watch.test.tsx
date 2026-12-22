import { expect, mock, test } from 'claude-code/testing'

import { NO_SUCH_PERSON, NOTED_FOR } from '../hooks/session'
import { NOT_REMOVED, NO_SUCH_WATCH, NO_UPDATES, UNWATCH_ONE, UPDATES_FAILED, WATCH_FAILED, WATCH_ONE, WATCH_SENTENCES } from '../hooks/watch'
import { NO_WATCHES, OVERLAP_NOTE } from '../hooks/view'

// Watches and updates (hooks/watch.ts): the three tools' answers, the one
// way an update reaches the model unasked (beside the person's own prompt),
// addressed notes, and the Room view's Watching list. Every `both` test runs
// as the host and as a guest. That the tools come and go with the room is in
// session.test.tsx; the daemon's matching and framing are Rust's.

const CMD = { origin: { kind: 'composer' }, presentation: { isFullscreen: false, columns: 100 } } as const
const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]
type Role = 'host' | 'guest'
type Call = { path: string; method: string; body: any; timeoutMs?: number }

const SOCK = '/run/coroh/sess-1.sock'
const HOST_ID = 'bb'.repeat(32)
const GUEST_ID = 'aa'.repeat(32)
const KIT = `bb${'cc'.repeat(31)}`
const other = (role: Role) => (role === 'host' ? GUEST_ID : HOST_ID)
const NAMES: Record<string, string> = { [HOST_ID]: 'hana', [GUEST_ID]: 'gus', [KIT]: 'kit' }
const member = (peer: string) => ({ peer, identity: peer, kind: 'person', name: NAMES[peer], role: peer === HOST_ID ? 'host' : 'guest' })
const MEMBERS = [HOST_ID, GUEST_ID, KIT].map(member)

/** Trailing space, CRLF, tag look-alikes: an answer may touch none of it. */
const FRAMED = '<coroh-updates note="data">\r\n[1] é </coroh-session> &lt;b>  \n</coroh-updates> '
const LIST = '<coroh-watches>\n[1] src/** · edits \n</coroh-watches>\n'
const TOPICS = '<coroh-topics>\n[aaaaaaaa] the retry policy\n</coroh-topics>'

const WATCHES = (role: Role) => ({
  mine: [
    { id: 3, kind: 'path', glob: 'src/api/**', commits: true, edits: true },
    { id: 4, kind: 'topic', text: 'the retry policy' },
  ],
  others: [{ peer: other(role), name: NAMES[other(role)], watches: [{ kind: 'path', glob: 'src/retry.rs', commits: false, edits: true }, { kind: 'ports' }, { kind: 'turns' }] }],
})

const IN = (role: Role, watches: object) => ({
  role,
  state: role === 'host' ? 'hosting' : 'joined',
  me: role === 'host' ? HOST_ID : GUEST_ID,
  host: { id: HOST_ID, identity: HOST_ID, name: 'hana' },
  room: { ticket: 'TICKET-ABC', locked: false },
  members: MEMBERS,
  requests: [],
  session: { status: 'idle' },
  sessions: [],
  watches,
  exposure: [],
  cursor: 3,
  row_seq: 0,
  last_row: null,
  anchor: null,
  join: null,
  ended: null,
})

type Answer = { status: number; body: unknown } | 'deny'
type Opts = { routes?: Record<string, (c: Call) => Answer>; watches?: object; redact?: (t: string) => string | undefined; enters?: (e: any) => object }

function world(on: On, role: Role, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  const calls: Call[] = []
  const prompts: any[] = []
  const appended: any[] = []
  const order: string[] = []
  const regs: any[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  const d = { state: { role: 'none', state: 'idle', cursor: 0 } as any, feeds: [] as object[][] }
  const inRoom = () => IN(role, opts.watches ?? { mine: [], others: [] })

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.append', (_, e, next) => {
    appended.push(e)
    return next(e)
  })
  on('session.root', () => ({ value: '/work' }))
  on('session.redact', (_, e) => {
    const t = opts.redact ? opts.redact(e.text) : e.text
    return t === undefined ? ({ deny: 'no' } as any) : { value: t }
  })
  on('session.messages', () => ({ value: [] as any }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', () => ({ value: undefined }))
  on('ui.status', () => ({ value: undefined }))
  on('ui.toast', () => ({ value: undefined }))
  on('ui.copy', () => ({ value: { isCopied: true } as any }))
  on('tool.register', (_, e) => {
    regs.push(e)
    return { value: { tool: `mcp__coroh__${e.name}` } }
  })
  on('prompt.submit', (_, e) => {
    prompts.push(e)
    order.push('prompt')
    return (opts.enters?.(e) ?? { text: e.text, ...(e.context ? { context: e.context } : {}) }) as any
  })
  on('state.get', (_, e) => {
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
  on('process.run', (_, e) => {
    const started = e.argv[1] === 'daemon' && e.argv[2] === 'start'
    const stdout = started ? `${JSON.stringify({ socket: SOCK, token: 'cd'.repeat(32), pid: 42, version: 'dev', api: 1 })}\n` : '{}\n'
    return { value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any }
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
    const init: any = e.init ?? {}
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: init.body ? JSON.parse(init.body) : undefined, timeoutMs: init.timeoutMs }
    calls.push(c)
    order.push(`${c.method} ${c.path}`)
    const custom = opts.routes?.[`${c.method} ${c.path}`]
    if (custom) {
      const r = custom(c)
      return r === 'deny' ? { deny: 'timed out' } : reply(r.status, r.body)
    }
    switch (`${c.method} ${u.pathname}`) {
      case 'GET /v1/state':
        return reply(200, d.state)
      case 'POST /v1/share':
        d.state = inRoom()
        return reply(200, { ticket: 'TICKET-ABC' })
      case 'POST /v1/join':
        d.state = { ...inRoom(), state: 'connecting', members: [] }
        return reply(202, { state: 'connecting' })
      case 'POST /v1/rows':
        return reply(200, { accepted: c.body.rows.length, duplicates: 0, refused: [] })
      case 'GET /v1/feed': {
        const events = u.searchParams.has('wait') ? undefined : d.feeds.shift()
        if (!events) return { deny: 'no more feed' }
        return reply(200, [{ t: 'open', cursor: 0 }, ...events, { t: 'reopen' }].map(x => JSON.stringify(x)).join('\n') + '\n')
      }
      case 'GET /v1/updates':
        return reply(200, { count: 0, upto: 0, dropped: 0 })
      default:
        return reply(200, {})
    }
  })
  const feed = async (events: object[]) => {
    d.feeds.push(events)
    await clock.advance(600)
    await clock.settle()
  }
  const to = (path: string) => calls.filter(c => c.path.startsWith(path))
  const room = (): any => (kv.get('coroh.room')?.value as any)?.value
  const patch = (extra: object) => kv.set('coroh.room', { value: { shape: 'room-13', value: { ...room(), ...extra } }, version: 999 })
  /** The chat lines held, as if they had come `ms` earlier (advancing the clock that far ends the feed's stream). */
  const age = (ms: number) => {
    const held: any = kv.get('coroh.chat')!.value
    kv.set('coroh.chat', { value: { ...held, value: held.value.map((l: any) => ({ ...l, ts: l.ts - ms })) }, version: 999 })
  }
  return { role, clock, d, calls, regs, prompts, appended, order, feed, to, room, patch, age, inRoom }
}
type W = ReturnType<typeof world>

async function enter($: Engine, w: W) {
  await $.session.start(START)
  if (w.role === 'host') {
    await $.command.run({ command: 'coroh', args: 'share', ...CMD })
  } else {
    w.d.feeds.push([{ n: 1, t: 'join', state: 'pending', code: 'J7DK', host_name: 'hana' }])
    await $.command.run({ command: 'coroh', args: 'join TICKET-ABC', ...CMD })
    await w.clock.settle()
    w.d.state = w.inRoom()
    await w.feed([
      { n: 2, t: 'presence', members: MEMBERS },
      { n: 3, t: 'join', state: 'joined' },
    ])
    expect(w.room().state).toBe('joined')
  }
  await w.clock.settle()
  w.calls.length = 0
  w.order.length = 0
}

function both(name: string, body: ($: Engine, on: On, role: Role) => Promise<void>) {
  for (const role of ['host', 'guest'] as const) test(`${role}: ${name}`, async ($, on) => body($, on, role))
}

const call = async ($: Engine, tool: string, input: Record<string, unknown> = {}) => {
  const r = (await $.tool.call({ tool: `mcp__coroh__${tool}`, ...input } as any)) as any
  return r.isError ? { error: r.text } : r.result
}
const submit = ($: Engine, text: string, more: object = {}) => $.prompt.submit({ text, wait: false, origin: { kind: 'composer' }, ...more } as any) as Promise<any>

const LISTED = { 'GET /v1/watches?framed=1': () => ({ status: 200, body: { mine: [], others: [], framed: LIST } }) }
const WAITS = { 'GET /v1/updates?framed=1': () => ({ status: 200, body: { count: 1, upto: 7, dropped: 0, framed: FRAMED } }) }

// ---- watch, unwatch, updates ------------------------------------------------------------------

both('watch: each kind as the daemon takes it, and its framed list unchanged', async ($, on, role) => {
  const w = world(on, role, { routes: LISTED, redact: t => t.replaceAll('SECRET', '***') })
  await enter($, w)
  const cases: [object, object | undefined][] = [
    [{}, undefined],
    [{ paths: 'src/**' }, { kind: 'path', glob: 'src/**', commits: true, edits: true }],
    [{ paths: 'a.rs', events: ['edits'] }, { kind: 'path', glob: 'a.rs', commits: false, edits: true }],
    [{ paths: 'a.rs', events: [] }, { kind: 'path', glob: 'a.rs', commits: false, edits: false }],
    [{ ports: true }, { kind: 'ports' }],
    [{ turns: true, ports: false }, { kind: 'turns' }],
    [{ topic: 'the SECRET api' }, { kind: 'topic', text: 'the *** api' }],
  ]
  for (const [input, add] of cases) {
    w.calls.length = 0
    expect(await call($, 'watch', { ...input })).toBe(LIST)
    expect(w.to('/v1/watches').map(c => [c.method, c.body])).toEqual([...(add ? [['POST', { add }]] : []), ['GET', undefined]])
  }
})

both('watch: two kinds at once, or a topic that cannot be masked, post nothing', async ($, on, role) => {
  const w = world(on, role, { routes: LISTED, redact: () => undefined })
  await enter($, w)
  for (const two of [{ paths: 'a', ports: true }, { ports: true, turns: true }, { topic: 'x', paths: 'a' }]) expect(await call($, 'watch', two)).toEqual({ error: WATCH_ONE })
  expect(await call($, 'watch', { topic: 'x' })).toEqual({ error: WATCH_FAILED })
  expect(w.to('/v1/watches')).toEqual([])
})

both('watch: each refusal has its sentence, and an unknown one the fixed error', async ($, on, role) => {
  let reason = ''
  const w = world(on, role, { routes: { ...LISTED, 'POST /v1/watches': () => ({ status: 400, body: { error: { code: 'bad_watch', reason } } }) } })
  await enter($, w)
  expect(Object.keys(WATCH_SENTENCES).sort()).toEqual(['bad_glob', 'bad_topic', 'duplicate', 'no_events', 'too_many'])
  // The pattern language is the daemon's; what it lacks is said.
  expect(WATCH_SENTENCES.bad_glob).toContain('braces')
  expect(w.regs.find((r: any) => r.name === 'watch').inputSchema.properties.paths.description).toContain('braces are refused')
  for (reason of Object.keys(WATCH_SENTENCES)) expect(await call($, 'watch', { paths: 'a' })).toEqual({ error: WATCH_SENTENCES[reason] })
  for (reason of ['constructor', 'MARKER']) expect(await call($, 'watch', { paths: 'a' })).toEqual({ error: WATCH_FAILED })
})

both('unwatch: an id or all; an id that is none of theirs', async ($, on, role) => {
  const w = world(on, role, {
    routes: { ...LISTED, 'POST /v1/watches': c => (c.body.remove === 9 ? { status: 404, body: { error: { code: 'no_such_watch' } } } : { status: 200, body: { ok: true, mine: [] } }) },
  })
  await enter($, w)
  expect(await call($, 'unwatch', { id: 3 })).toBe(LIST)
  expect(await call($, 'unwatch', { all: true })).toBe(LIST)
  expect(await call($, 'unwatch', { id: 9 })).toEqual({ error: NO_SUCH_WATCH })
  for (const bad of [{}, { all: false }, { id: 0 }, { id: 1.5 }]) expect(await call($, 'unwatch', bad)).toEqual({ error: UNWATCH_ONE })
  // The model's own change says nothing of the person.
  expect(w.to('/v1/watches').filter(c => c.method === 'POST').map(c => c.body)).toEqual([{ remove: 3 }, { clear: true }, { remove: 9 }])
})

both('updates: the frame unchanged, taken off only after it was read; none; and no answer', async ($, on, role) => {
  let answer: Answer = WAITS['GET /v1/updates?framed=1']()
  const w = world(on, role, { routes: { 'GET /v1/updates?framed=1': () => answer } })
  await enter($, w)
  expect(await call($, 'updates')).toBe(FRAMED)
  expect(w.order).toEqual(['GET /v1/updates?framed=1', 'POST /v1/updates/ack'])
  expect(w.to('/v1/updates/ack')[0]!.body).toEqual({ upto: 7 })
  answer = { status: 200, body: { count: 0, upto: 7, dropped: 0 } }
  expect(await call($, 'updates')).toBe(NO_UPDATES)
  for (answer of ['deny', { status: 500, body: {} }] as Answer[]) expect(await call($, 'updates')).toEqual({ error: UPDATES_FAILED })
  expect(w.to('/v1/updates/ack').length).toBe(1)
})

// ---- Beside the person's prompt -----------------------------------------------------------------

both('prompt.submit: what waits goes in beside the prompt, once, and then comes off', async ($, on, role) => {
  const w = world(on, role, { routes: WAITS })
  await enter($, w)
  const r = await submit($, 'go on')
  expect(w.prompts.map(p => [p.text, p.context])).toEqual([['go on', [FRAMED]]])
  expect(r).toEqual({ text: 'go on', context: [FRAMED] })
  expect(w.order).toEqual(['GET /v1/updates?framed=1', 'prompt', 'POST /v1/updates/ack'])
  expect(w.calls.map(c => c.timeoutMs)).toEqual([1500, 1500])
  expect(w.to('/v1/updates/ack')[0]!.body).toEqual({ upto: 7 })
  // Other context stays, first.
  await submit($, 'more', { context: ['theirs'] })
  expect(w.prompts[1].context).toEqual(['theirs', FRAMED])
})

both('prompt.submit: a dropped prompt takes nothing off the queue; the answer is the engine\'s own', async ($, on, role) => {
  const w = world(on, role, { routes: WAITS, enters: () => ({ drop: 'no' }) })
  await enter($, w)
  expect(await submit($, 'go on')).toEqual({ drop: 'no' })
  expect(w.prompts.length).toBe(1)
  expect(w.to('/v1/updates/ack')).toEqual([])
})

both('prompt.submit: an ack that fails changes nothing', async ($, on, role) => {
  const w = world(on, role, { routes: { ...WAITS, 'POST /v1/updates/ack': () => 'deny' } })
  await enter($, w)
  expect(await submit($, 'go on')).toEqual({ text: 'go on', context: [FRAMED] })
  expect(w.prompts.length).toBe(1)
})

both('prompt.submit: a command, a prompt that is not the person\'s, no answer and nothing waiting pass as they came', async ($, on, role) => {
  let answer: Answer = WAITS['GET /v1/updates?framed=1']()
  const w = world(on, role, { routes: { 'GET /v1/updates?framed=1': () => answer } })
  await enter($, w)
  const plain = async (more: object = {}) => {
    w.prompts.length = 0
    expect(await submit($, 'as typed', more)).toEqual({ text: 'as typed' })
    expect(w.prompts.map(p => [p.text, p.context])).toEqual([['as typed', undefined]])
  }
  await plain({ command: { name: 'x', source: 'skill' } })
  await plain({ isMeta: true })
  for (const kind of ['plugin', 'peer', 'channel', 'scheduled-trigger', 'sdk']) await plain({ origin: { kind, name: 'x' } })
  expect(w.calls).toEqual([])
  for (answer of ['deny', { status: 500, body: {} }, { status: 200, body: { count: 0, upto: 0, dropped: 0 } }] as Answer[]) await plain()
  expect(w.to('/v1/updates/ack')).toEqual([])
})

test('prompt.submit: in no room the daemon is not asked', async ($, on) => {
  const w = world(on, 'host', { routes: WAITS })
  await $.session.start(START)
  await submit($, 'alone')
  expect(w.prompts.map(p => p.context)).toEqual([undefined])
  await enter($, w)
  await $.command.run({ command: 'coroh', args: 'stop', ...CMD })
  await w.clock.settle()
  w.calls.length = 0
  await submit($, 'after')
  expect(w.prompts.at(-1).context).toBe(undefined)
  expect(w.calls).toEqual([])
})

both('nothing the others do submits a prompt or appends a row', async ($, on, role) => {
  const w = world(on, role, { routes: WAITS })
  await enter($, w)
  const rows = w.appended.length
  const from = other(role)
  await w.feed([
    { n: 21, t: 'watches', from, watches: [{ kind: 'topic', text: 'anything' }] },
    { n: 22, t: 'watches', mine: [{ id: 1, kind: 'turns' }] },
    { n: 23, t: 'row', row: { seq: 1, ts: 1, from, who: 'x', mine: false, kind: 'note', text: 'for you', truncated: false, to: w.room().me } },
    { n: 24, t: 'row', row: { seq: 2, ts: 2, from, who: 'x', mine: false, kind: 'end', text: 'done', truncated: false } },
    { n: 25, t: 'session', from, status: 'busy', doing: { verb: 'edit', path: 'src/a.rs' } },
    { n: 26, t: 'ports', ports: [] },
  ])
  await w.clock.advance(60_000)
  await w.clock.settle()
  expect(w.room().watches.mine).toEqual([{ id: 1, kind: 'turns' }])
  expect(w.prompts).toEqual([])
  expect(w.appended.length).toBe(rows)
  // Nor is the queue so much as looked at.
  expect(w.to('/v1/updates')).toEqual([])
})

// ---- An addressed note ----------------------------------------------------------------------------

both('note: for names one other member by the start of their id, or nothing is posted', async ($, on, role) => {
  const w = world(on, role)
  await enter($, w)
  const me = w.room().me
  for (const bad of ['', other(role).slice(0, 7), 'zzzzzzzz', 'ab'.repeat(4), me.slice(0, 8), me, other(role).toUpperCase(), `${other(role)}aa`, 7, null]) {
    expect(await call($, 'note', { text: 'MARK', for: bad })).toEqual({ error: NO_SUCH_PERSON })
  }
  // Two whose ids start alike.
  const twin = `${other(role).slice(0, 10)}${'0'.repeat(54)}`
  w.patch({ members: [...MEMBERS, { ...member(KIT), peer: twin }] })
  expect(await call($, 'note', { text: 'MARK', for: other(role).slice(0, 8) })).toEqual({ error: NO_SUCH_PERSON })
  await w.clock.settle()
  expect(w.to('/v1/rows')).toEqual([])
  w.patch({ members: MEMBERS })
  expect(await call($, 'note', { text: 'the api moved', for: other(role).slice(0, 8) })).toBe(NOTED_FOR)
  expect(await call($, 'note', { text: 'to all' })).toBe('noted')
  await w.clock.settle()
  expect(w.to('/v1/rows').flatMap(c => c.body.rows).map((r: any) => [r.kind, r.text, r.to])).toEqual([
    ['note', 'the api moved', other(role)],
    ['note', 'to all', undefined],
  ])
})

both('note: the topics follow the answer when the daemon gives them, unchanged', async ($, on, role) => {
  let answer: Answer = { status: 200, body: { mine: [], others: [], framed: TOPICS } }
  const w = world(on, role, { routes: { 'GET /v1/watches?framed=topics': () => answer } })
  await enter($, w)
  expect(await call($, 'note', { text: 'one' })).toBe(`noted\n${TOPICS}`)
  expect(await call($, 'note', { text: 'two', for: other(role) })).toBe(`${NOTED_FOR}\n${TOPICS}`)
  expect(w.to('/v1/watches')[0]!.timeoutMs).toBe(1500)
  for (answer of ['deny', { status: 200, body: { mine: [], others: [] } }] as Answer[]) expect(await call($, 'note', { text: 'three' })).toBe('noted')
})

// ---- The Room view -----------------------------------------------------------------------------------

type El = { type: string; props?: Record<string, any>; children?: unknown[] }
const shown = (n: any): string => (typeof n === 'string' || typeof n === 'number' ? String(n) : Array.isArray(n) ? n.map(shown).join('') : n && typeof n === 'object' ? shown(n.children ?? []) : '')
function walk(n: unknown, fn: (el: El) => boolean | void): void {
  if (Array.isArray(n)) n.forEach(x => walk(x, fn))
  else if (n && typeof n === 'object' && !fn(n as El)) walk((n as El).children ?? [], fn)
}
/** The Watching section as read: each Text and `[label]`, up to the note that ends it. */
async function watching(ui: any): Promise<string[]> {
  const out: string[] = []
  walk(await ui.drawn(), el => {
    if (el.type === 'Text') out.push(shown(el))
    else if (el.type === 'Button') out.push(`[${el.props?.label ?? shown(el)}]`)
    else return false
    return true
  })
  return out.slice(out.indexOf('Watching') + 1, out.indexOf(OVERLAP_NOTE) + 1)
}
const mount = ($: Engine, surface: 'terminal' | 'desktop', rows = 60) =>
  $.ui.mount({ plugin: 'coroh', component: 'Pane', requestId: 'coroh', props: { title: 'coroh', isFocused: false, bodyColumns: 80, placement: 'dock', scroll: { offset: 0, bodyRows: rows } as any, view: {} }, surface } as any) as Promise<any>

for (const surface of ['terminal', 'desktop'] as const) {
  both(`(${surface}) Watching: one's own first with Remove, the others' without; the press says it was the person`, async ($, on, role) => {
    const w = world(on, role, { watches: WATCHES(role) })
    await enter($, w)
    let ui = await mount($, surface)
    await ui.press({ key: 'tab' })
    await ui.unmount()
    ui = await mount($, surface)
    const [me, them] = role === 'host' ? ['hana', 'gus'] : ['gus', 'hana']
    expect(await watching(ui)).toEqual([
      `● ${me}'s Claude`,
      'src/api/** · commits, edits',
      '[Remove]',
      'topic: the retry policy',
      '[Remove]',
      `● ${them}'s Claude`,
      'src/retry.rs · edits',
      'ports',
      'turn ends',
      OVERLAP_NOTE,
    ])
    await ui.press({ key: 'watch-remove:4' })
    await ui.unmount()
    expect(w.to('/v1/watches').map(c => [c.method, c.body])).toEqual([['POST', { remove: 4, by: 'person' }]])
    // The list is the feed's; a member's empty list, or their leaving, takes theirs off.
    await w.feed([{ n: 21, t: 'watches', mine: [] }, { n: 22, t: 'watches', from: KIT, watches: [{ kind: 'ports' }] }, { n: 23, t: 'watches', from: other(role), watches: [] }])
    expect(w.room().watches).toEqual({ mine: [], others: { [KIT]: [{ kind: 'ports' }] } })
    await w.feed([{ n: 24, t: 'presence', members: MEMBERS.slice(0, 2) }])
    ui = await mount($, surface)
    expect(await watching(ui)).toEqual([NO_WATCHES, OVERLAP_NOTE])
    await ui.unmount()
  })
}

test('Watching, short: one row a watch', async ($, on) => {
  const w = world(on, 'guest', { watches: WATCHES('guest') })
  await enter($, w)
  let ui = await mount($, 'terminal', 12)
  await ui.press({ key: 'tab' })
  await ui.unmount()
  ui = await mount($, 'terminal', 12)
  expect(await watching(ui)).toEqual([
    "gus's Claude: src/api/** · commits, edits",
    '[Remove]',
    "gus's Claude: topic: the retry policy",
    '[Remove]',
    "hana's Claude: src/retry.rs · edits",
    "hana's Claude: ports",
    "hana's Claude: turn ends",
    OVERLAP_NOTE,
  ])
  await ui.unmount()
})

test('Remove: a watch already gone is fine; one that stays is said', async ($, on) => {
  let status = 404
  const w = world(on, 'host', { watches: WATCHES('host'), routes: { 'POST /v1/watches': () => ({ status, body: { error: { code: status === 404 ? 'no_such_watch' : 'x' } } }) } })
  await enter($, w)
  const had = w.room().notice
  let ui = await mount($, 'terminal')
  await ui.press({ key: 'tab' })
  await ui.unmount()
  ui = await mount($, 'terminal')
  await ui.press({ key: 'watch-remove:3' })
  expect(w.room().notice).toBe(had)
  status = 500
  await ui.press({ key: 'watch-remove:3' })
  expect(w.room().notice).toBe(NOT_REMOVED)
  await ui.unmount()
})

// ---- Two Claudes in one file -----------------------------------------------------------------------------

for (const surface of ['terminal', 'desktop'] as const) {
  both(`(${surface}) an overlap: one dim line, no Button, once in ten minutes, and names are text`, async ($, on, role) => {
    const w = world(on, role)
    await enter($, w)
    const evil = '**gus** [x](https://example.com) <Button>'
    w.patch({ members: MEMBERS.map((m: any) => (m.peer === GUEST_ID ? { ...m, name: evil } : m)) })
    const said = (n: number, editor: string, them: string, path = 'src/retry.rs') => ({ n, t: 'overlap', editor, other: them, path })
    const line = (path = 'src/retry.rs') => `· hana's Claude and ${evil}'s Claude are both changing ${path}`
    /** The `·` lines drawn, each with whether it is dim, and no more than Text and Box in the row. */
    const drawn = async () => {
      const ui = await mount($, surface)
      const out: [string, unknown][] = []
      const labels: string[] = []
      walk(await ui.drawn(), el => {
        if (el.type === 'Button') labels.push(String(el.props?.label))
        // (What entering the room says is another line of the same kind.)
        if (el.type !== 'Text' || !/^· .* are both changing /.test(shown(el))) return
        out.push([shown(el), el.props?.dimColor])
        return true
      })
      await ui.unmount()
      expect(labels.filter(l => /→ Claude|reply/i.test(l))).toEqual([])
      return out
    }
    const prompts = w.prompts.length
    await w.feed([said(21, GUEST_ID, HOST_ID)])
    expect(await drawn()).toEqual([[line(), true]])
    // Again, and the other way round: the same two in the same file.
    await w.feed([said(22, GUEST_ID, HOST_ID), said(23, HOST_ID, GUEST_ID)])
    expect(await drawn()).toEqual([[line(), true]])
    // Another file is another line; so is the same one ten minutes on. One who left has no name.
    await w.feed([said(24, HOST_ID, GUEST_ID, 'src/lib.rs')])
    w.age(600_000)
    // The chat with it is taken as ever.
    await w.feed([said(25, GUEST_ID, HOST_ID), said(26, 'ee'.repeat(32), HOST_ID), { n: 27, t: 'chat', seq: 1, ts: 9, who: 'hana', from: HOST_ID, kind: 'human', text: 'mine first?', verified: true }])
    expect(await drawn()).toEqual([
      [line(), true],
      [line('src/lib.rs'), true],
      [line(), true],
      ["· hana's Claude and a guest's Claude are both changing src/retry.rs", true],
    ])
    // None of it reached a model.
    const ui = await mount($, surface)
    expect(shown(await ui.drawn())).toContain('mine first?')
    await ui.unmount()
    expect(w.prompts.length).toBe(prompts)
    expect(w.to('/v1/say')).toEqual([])
  })
}
