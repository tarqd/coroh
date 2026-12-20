import { expect, mock, test } from 'claude-code/testing'

// Checkpoint PK: the host pane (view.tsx, actions in host.ts), forward to
// Claude, the status row and `/coroh kick`, against a stand-in daemon. Every
// pane test runs on both surfaces.

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = 'ef'.repeat(32)
const TICKET = 'corohTICKET0MARKER0x9q8w7e6r5t4y3u2i1o'
const ME = 'aa'.repeat(32)
const ANA = 'cc'.repeat(32)
const BO = 'ee'.repeat(32)
const GUEST_MARK = 'MARKER-NAME-G7'
const GUEST2 = 'dd'.repeat(32)

const SURFACES = ['terminal', 'desktop'] as const

const HOSTING = {
  role: 'host',
  state: 'hosting',
  me: ME,
  host: { id: ME, name: 'Hana' },
  room: { kind: 'co_claude', ticket: TICKET, locked: false },
  members: [
    { peer: ME, identity: ME, kind: 'person', name: 'Hana', role: 'host' },
    { peer: ANA, identity: ANA, kind: 'person', name: 'Ana', role: 'guest' },
    { peer: GUEST2, identity: GUEST2, kind: 'person', name: GUEST_MARK, role: 'guest' },
  ],
  requests: [{ peer: BO, identity: BO, kind: 'person', name: 'Bo', known: false }],
  session: { status: 'idle', tool_results: false },
  exposure: [{ code: 'shared', text: 'sharing this session: anyone you admit can read this conversation', ts: 1 }],
  cursor: 0,
  row_seq: 0,
  last_row: null,
  anchor: null,
}

type Call = { path: string; method: string; body: any; raw: string }
type Route = (c: Call) => { status: number; body: unknown } | 'deny'

type Opts = {
  /** The state a share leaves (absent: HOSTING). */
  shareState?: any
  /** Feed events for the first stream (absent: no feed). */
  events?: object[]
  /** Route stand-ins by `METHOD /path`. */
  routes?: Record<string, Route>
  /** What $.prompt.read answers. */
  draft?: string
  /** What prompt.fill answers. */
  fill?: { isFilled: boolean; refusal?: 'no_composer' | 'dialog' | 'unanswered' }
  /** What ui.copy answers. */
  copy?: { isCopied: true } | { isCopied: false; reason: string }
  /** Holds the first feed answer until it settles. */
  gate?: Promise<void>
}

function world(on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  const session = mock.session(on)
  const calls: Call[] = []
  const statuses: (string | undefined)[] = []
  const fills: any[] = []
  const copies: any[] = []
  const submits: any[] = []
  const commands: any[] = []
  const closed: string[] = []
  const answers: string[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  const d = { state: { role: 'none', state: 'idle', cursor: 0 } as any, toolResults: false }

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('command.run', (_, e) => {
    commands.push(e)
    return { text: '' } as any
  })
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.root', () => ({ value: '/work' }))
  on('session.redact', (_, e) => ({ value: e.text }))
  on('session.messages', () => ({ value: [] as any }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', (_, e) => {
    closed.push(e.id)
    return { value: undefined }
  })
  on('ui.status', (_, e) => {
    statuses.push(e.text)
    return { value: undefined }
  })
  on('ui.copy', (_, e) => {
    copies.push(e)
    return { value: (opts.copy ?? { isCopied: true }) as any }
  })
  on('prompt.read', () => ({ value: { text: opts.draft ?? '', cursor: (opts.draft ?? '').length } }))
  on('prompt.fill', (_, e) => {
    fills.push(e)
    return opts.fill ?? { isFilled: true }
  })
  on('prompt.submit', (_, e) => {
    submits.push(e)
    return e as any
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
  const ok = (stdout = '') => ({ value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any })
  on('process.run', (_, e) => {
    const [, a1, a2] = e.argv
    if (a1 === 'daemon' && a2 === 'start') return ok(`${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n`)
    // A daemon is single-use: the next start is a fresh one.
    if (a1 === 'daemon' && a2 === 'stop') d.state = { role: 'none', state: 'idle', cursor: 0 }
    return ok('{}\n')
  })
  on('process.spawn', async function* () {
    await clock.sleep(10_000_000)
    return { value: { code: 0, signal: null } }
  })
  const reply = (status: number, body: unknown) => ({
    value: { status, ok: status >= 200 && status < 300, headers: {}, text: typeof body === 'string' ? body : JSON.stringify(body) },
  })
  let fed = false
  on('http.fetch', async (_, e) => {
    const u = new URL(e.url)
    const init = e.init ?? {}
    const raw = typeof init.body === 'string' ? init.body : ''
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: raw ? JSON.parse(raw) : undefined, raw }
    calls.push(c)
    if ((init.headers as Record<string, string>)?.['x-coroh-token'] !== TOKEN) return reply(401, { error: { code: 'bad_token' } })
    const key = `${c.method} ${u.pathname}`
    const custom = opts.routes?.[key]
    if (custom) {
      const r = custom(c)
      return r === 'deny' ? { deny: 'no answer' } : reply(r.status, r.body)
    }
    switch (key) {
      case 'GET /v1/state':
        return reply(200, d.state)
      case 'POST /v1/share':
        d.state = opts.shareState ?? HOSTING
        return reply(200, { ticket: TICKET })
      case 'POST /v1/session':
        if (typeof c.body?.tool_results === 'boolean') d.toolResults = c.body.tool_results
        return reply(200, { ok: true, session: { status: 'idle', tool_results: d.toolResults } })
      case 'GET /v1/feed':
        if (!fed && opts.events && !u.searchParams.has('wait')) {
          fed = true
          if (opts.gate) await opts.gate
          return reply(200, [{ t: 'open', cursor: 0 }, ...opts.events].map(x => JSON.stringify(x)).join('\n') + '\n')
        }
        return { deny: 'no more feed' }
      default:
        return reply(200, { ok: true })
    }
  })
  const run = async ($: Engine, args: string) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    answers.push(out.text ?? '')
    return out.text ?? ''
  }
  const posts = (path: string) => calls.filter(c => c.method === 'POST' && c.path === path).map(c => c.body)
  const room = (): any => (kv.get('coroh.room')?.value as any)?.value
  /** Every $.state value, as JSON. */
  const stateText = () => JSON.stringify([...kv.values()].map(v => v.value))
  return { clock, d, calls, statuses, fills, copies, submits, commands, closed, answers, session, run, posts, room, stateText }
}

type W = ReturnType<typeof world>

// The worlds answer $.state themselves (state.get/state.set stand-ins), so a
// write does not redraw a mounted pane: a test that reads the pane after a
// press draws it again.
async function redraw($: Engine, ui: { unmount: () => Promise<void> }, surface: (typeof SURFACES)[number]) {
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 100, placement: 'dock', scroll: { offset: 0, bodyRows: 40 }, view: {} },
} as const

async function shared($: Engine, w: W) {
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
}

const chat = (n: number, seq: number, from: string, who: string, text: string) => ({ n, t: 'chat', seq, ts: 1, who, from, kind: 'human', text, verified: true })

// ---- The share answer (1c) -------------------------------------------------------------

test('the share answer says the rest of a running turn is shared too', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(w.answers[0]).toContain('If Claude is in the middle of a turn, the rest of that turn is shared too.')
  expect(w.answers[0]).toContain('since you started sharing')
})

for (const surface of SURFACES) {
  // ---- Invite ------------------------------------------------------------------------

  test(`pane (${surface}): Copy invite hands $.ui.copy exactly the ticket; the ticket is in no state value and no other answer`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: TICKET }))?.text).toBe(TICKET)
    expect((await ui.find({ type: 'Text', text: /^Invite/ }))?.text).toBe('Invite (people ask with this ticket; you let each one in)')
    await ui.press({ key: 'copy' })
    expect(w.copies).toEqual([{ text: TICKET, surface }])
    const again = await redraw($, ui, surface)
    expect((await again.find({ type: 'Text', text: COPIED_RE }))?.text).toBe('invite copied')
    await again.unmount()
    expect(w.stateText().includes(TICKET)).toBe(false)
    for (const args of ['lock', 'unlock', 'kick Ana', 'kick nobody', 'say hi', '', 'stop']) await w.run($, args)
    expect(w.answers.filter(a => a.includes(TICKET)).length).toBe(1)
    expect(w.answers[0]).toContain(TICKET)
    expect(w.stateText().includes(TICKET)).toBe(false)
  })

  test(`pane (${surface}): a copy that did not take says to select the ticket`, async ($, on) => {
    const w = world(on, { copy: { isCopied: false, reason: 'no-clipboard' } })
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    await ui.press({ key: 'copy' })
    const again = await redraw($, ui, surface)
    expect((await again.find({ type: 'Text', text: COPIED_RE }))?.text).toBe('could not copy here: select the ticket above')
    await again.unmount()
  })

  // ---- Admission and people ------------------------------------------------------------

  test(`pane (${surface}): Reject and Kick post the peer id of the row pressed; keys carry ids, never names`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    const keys = (await ui.findAll({ type: 'Button' })).map(b => b.key ?? '')
    expect(keys).toContain(`reject:${BO}`)
    expect(keys).toContain(`kick:${ANA}`)
    expect(keys).toContain(`kick:${GUEST2}`)
    // The host is no guest: no Kick for them.
    expect(keys).not.toContain(`kick:${ME}`)
    for (const k of keys) for (const name of ['Bo', 'Ana', GUEST_MARK, 'Hana']) expect(k.includes(name)).toBe(false)
    await ui.press({ key: `kick:${GUEST2}` })
    await ui.press({ key: `reject:${BO}` })
    expect(w.posts('/v1/kick')).toEqual([{ peer: GUEST2 }])
    expect(w.posts('/v1/reject')).toEqual([{ peer: BO }])
    await ui.unmount()
  })

  test(`pane (${surface}): a failed Kick shows the daemon's code`, async ($, on) => {
    const w = world(on, { routes: { 'POST /v1/kick': () => ({ status: 404, body: { error: { code: 'no_such_peer', message: 'x' } } }) } })
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    await ui.press({ key: `kick:${ANA}` })
    expect(w.room().notice).toBe('not removed (no_such_peer)')
    await ui.unmount()
  })

  test(`pane (${surface}): Lock, and Unlock on a locked room`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Button', key: 'lock' }))?.text).toBe('Lock')
    await ui.press({ key: 'lock' })
    expect(w.posts('/v1/lock')).toEqual([{ locked: true }])
    await ui.unmount()
  })

  test(`pane (${surface}): Unlock posts locked false`, async ($, on) => {
    const w = world(on, { shareState: { ...HOSTING, room: { ...HOSTING.room, locked: true } } })
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Button', key: 'lock' }))?.text).toBe('Unlock')
    await ui.press({ key: 'lock' })
    expect(w.posts('/v1/lock')).toEqual([{ locked: false }])
    await ui.unmount()
  })

  test(`pane (${surface}): Stop sharing stops the room, clears the view and the status row, closes the pane`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    await ui.press({ key: 'stop' })
    await ui.unmount()
    expect(w.posts('/v1/stop')).toEqual([{ reason: 'stop' }])
    expect(w.room()).toBe(null)
    expect(w.statuses.at(-1)).toBe(undefined)
    expect(w.closed).toEqual(['coroh'])
    expect(await w.run($, 'lock')).toBe('not sharing')
  })

  test(`pane (${surface}): the exposure lines are still drawn with 300 chat lines`, async ($, on) => {
    const events = Array.from({ length: 320 }, (_, i) => chat(i + 1, i + 1, ANA, 'Ana', `line ${i + 1}`))
    const w = world(on, { events })
    await shared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /^! sharing this session/ }))?.text).toBe(`! ${HOSTING.exposure[0]!.text}`)
    expect((await ui.findAll({ type: 'Text', text: /^Ana: line / })).length).toBe(300)
    expect((await ui.find({ type: 'Text', text: TICKET }))?.text).toBe(TICKET)
    await ui.unmount()
  })

  // ---- The tool results switch -----------------------------------------------------------

  test(`pane (${surface}): tool results: the first press posts nothing and says what it exposes; the second posts once`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /^Tool results/ }))?.text).toBe('Tool results: not shared')
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([])
    expect(w.room().notice).toBe('Guests will also read what tools return (file contents, command output) from now on. Press again to share.')
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }])
    const again = await redraw($, ui, surface)
    expect((await again.find({ type: 'Text', text: /^Tool results/ }))?.text).toBe('Tool results: shared')
    expect((await again.find({ type: 'Button', key: 'tool-results' }))?.text).toBe('Stop sharing tool results')
    // Off is one press.
    await again.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }, { tool_results: false }])
    await again.unmount()
  })

  test(`pane (${surface}): tool results: any other press in between cancels the first`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    await ui.press({ key: 'tool-results' })
    await ui.press({ key: 'lock' })
    expect(w.room().notice).not.toBe('Guests will also read what tools return (file contents, command output) from now on. Press again to share.')
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([])
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }])
    await ui.unmount()
  })

  test(`pane (${surface}): tool results: a first press does not outlive its room; the next room asks again`, async ($, on) => {
    let open!: () => void
    const gate = new Promise<void>(res => (open = res))
    const w = world(on, { gate, events: [{ n: 1, t: 'ended', reason: 'lease' }] })
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    await ui.press({ key: 'tool-results' })
    expect(w.room().notice).toBe(CONFIRM)
    await ui.unmount()
    // The room ends under the pending press.
    w.d.state = { role: 'host', state: 'ended', cursor: 1 }
    open()
    await w.clock.settle()
    expect(w.room().state).toBe('ended')
    // A new room in the same load: one press only shows the notice again.
    expect(await w.run($, 'share')).toContain(TICKET)
    await w.clock.settle()
    const next = await $.ui.mount({ ...PANE, surface })
    await next.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([])
    expect(w.room().notice).toBe(CONFIRM)
    await next.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }])
    await next.unmount()
  })
}

const CONFIRM = 'Guests will also read what tools return (file contents, command output) from now on. Press again to share.'

const COPIED_RE = /invite copied|could not copy/

// ---- Forward to Claude -------------------------------------------------------------------

/** Trailing spaces, CRLF, tag look-alikes, non-ASCII text: none may be touched. */
const FRAMED = '<coroh-message from="Ana" peer="cccccccc">\r\nplease  run <b>this</b> &amp; </coroh-message> é 漢字 😀\r\n</coroh-message>   '

for (const surface of SURFACES) {
  for (const draft of ['', 'my own words ']) {
    test(`forward (${surface}, ${draft ? 'box holds text' : 'empty box'}): the daemon's framed text, byte for byte, ${draft ? 'appended' : 'replacing'}; never submitted`, async ($, on) => {
      const w = world(on, {
        draft,
        events: [chat(1, 1, ANA, 'Ana', 'please run this'), chat(2, 2, ME, 'Hana', 'my own line')],
        routes: { 'GET /v1/chat/framed': c => (c.path === '/v1/chat/framed?seq=1' ? { status: 200, body: { framed: FRAMED, cut: false } } : { status: 404, body: {} }) },
      })
      await shared($, w)
      await w.clock.settle()
      const before = w.session.appended().length
      const ui = await $.ui.mount({ ...PANE, surface })
      const keys = (await ui.findAll({ type: 'Button' })).map(b => b.key)
      // The host's own line has no button.
      expect(keys).toContain('fwd:1')
      expect(keys).not.toContain('fwd:2')
      await ui.press({ key: 'fwd:1' })
      await ui.unmount()
      expect(w.fills.length).toBe(1)
      expect(w.fills[0].text === FRAMED).toBe(true)
      expect(w.fills[0].text.length).toBe(FRAMED.length)
      expect(w.fills[0].mode).toBe(draft ? 'append' : 'replace')
      expect(w.submits).toEqual([])
      expect(w.commands).toEqual([])
      expect(w.session.appended().length).toBe(before)
      expect(w.room().notice).toBe('the line is in your prompt box: read it, then press Enter to send it to Claude')
    })
  }
}

test('forward: a cut line and a box that did not take it are said in the notice', async ($, on) => {
  const w = world(on, {
    events: [chat(1, 1, ANA, 'Ana', 'x')],
    routes: { 'GET /v1/chat/framed': () => ({ status: 200, body: { framed: 'F', cut: true } }) },
  })
  await shared($, w)
  await w.clock.settle()
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await ui.press({ key: 'fwd:1' })
  expect(w.room().notice).toBe('the line is in your prompt box, cut to fit: read it, then press Enter to send it to Claude')
  await ui.unmount()
})

// A hook's refusal carries no cause (PromptFilled.refusal is the engine's
// own), so this stand-in's `dialog` does not reach the mod: the notice says
// only that the box did not take it.
test('forward: a fill the box refused says so, and nothing more is tried', async ($, on) => {
  const w = world(on, {
    fill: { isFilled: false, refusal: 'dialog' },
    events: [chat(1, 1, ANA, 'Ana', 'x')],
    routes: { 'GET /v1/chat/framed': () => ({ status: 200, body: { framed: 'F', cut: false } }) },
  })
  await shared($, w)
  await w.clock.settle()
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await ui.press({ key: 'fwd:1' })
  expect(w.room().notice).toBe('could not fill your prompt box')
  expect(w.fills.length).toBe(1)
  expect(w.submits).toEqual([])
  await ui.unmount()
})

const REFUSALS: [string, Route][] = [
  ['a 400 not_forwardable', () => ({ status: 400, body: { error: { code: 'not_forwardable', message: 'x' } } })],
  ['a 404', () => ({ status: 404, body: { error: { code: 'no_such_entry', message: 'x' } } })],
  ['no answer', () => 'deny'],
  ['a 200 without a string framed', () => ({ status: 200, body: { framed: 7 } })],
]

for (const [what, route] of REFUSALS) {
  test(`forward: ${what} fills nothing`, async ($, on) => {
    const w = world(on, { events: [chat(1, 1, ANA, 'Ana', 'x')], routes: { 'GET /v1/chat/framed': route } })
    await shared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
    await ui.press({ key: 'fwd:1' })
    await ui.unmount()
    expect(w.fills).toEqual([])
    expect(w.submits).toEqual([])
    expect(w.room().notice).toMatch(/^not put in your prompt box/)
  })
}

// ---- The status row ------------------------------------------------------------------------

test('status row while hosting: counts and fixed words only, never a name', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked')
  for (const s of w.statuses) for (const name of [GUEST_MARK, 'Ana', 'Bo', 'Hana']) expect((s ?? '').includes(name)).toBe(false)
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await ui.press({ key: 'tool-results' })
  await ui.press({ key: 'tool-results' })
  await ui.unmount()
  expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked · tool results shared')
})

test('status row follows feed changes (a guest leaves, the room locks)', async ($, on) => {
  const w = world(on, {
    shareState: { ...HOSTING, requests: [] },
    events: [
      { n: 1, t: 'presence', members: HOSTING.members.slice(0, 2) },
      { n: 2, t: 'room', locked: true },
    ],
  })
  await shared($, w)
  await w.clock.settle()
  expect(w.statuses.at(-1)).toBe('coroh: sharing · 1 guest · 0 waiting')
})

test('status row on a guest: watching and the state, never the host\'s name; cleared when the guest leaves', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  w.d.state = { role: 'guest', state: 'pending', me: ME, cursor: 0, members: [], requests: [], exposure: [], session: { status: 'idle', tool_results: false }, join: { code: '613 207', host_name: GUEST_MARK } }
  await w.run($, 'join corohTICKETFORJOIN')
  await w.clock.settle()
  expect(w.statuses.at(-1)).toBe('coroh: watching · pending')
  for (const s of w.statuses) expect((s ?? '').includes(GUEST_MARK)).toBe(false)
  await w.run($, 'stop')
  expect(w.statuses.at(-1)).toBe(undefined)
})

// ---- /coroh kick ----------------------------------------------------------------------------

test('/coroh kick <name>: exact name, any case, posts that guest\'s peer; the answer names no one', async ($, on) => {
  const w = world(on)
  await shared($, w)
  const out = await w.run($, `kick ${GUEST_MARK.toLowerCase()}`)
  expect(w.posts('/v1/kick')).toEqual([{ peer: GUEST2 }])
  expect(out).toBe('removed one guest from the room')
})

test('/coroh kick with an unknown, partial, host or ambiguous name posts nothing and repeats no name', async ($, on) => {
  const w = world(on, {
    shareState: {
      ...HOSTING,
      members: [...HOSTING.members, { peer: 'bb'.repeat(32), identity: 'bb'.repeat(32), kind: 'person', name: 'ana', role: 'guest' }],
    },
  })
  await shared($, w)
  for (const name of ['MARKER-UNKNOWN-K1', 'Ana', 'MARKER-NAME', 'Hana', '']) {
    const out = await w.run($, `kick ${name}`)
    expect(out).toBe('no single guest has that name: the Kick buttons in the coroh pane remove one by one')
  }
  expect(w.posts('/v1/kick')).toEqual([])
  for (const a of w.answers.slice(1)) for (const name of ['MARKER-UNKNOWN-K1', 'Ana', 'ana', GUEST_MARK, 'Hana']) expect(a.includes(name)).toBe(false)
})

test('/coroh kick while not sharing answers not sharing', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  expect(await w.run($, 'kick Ana')).toBe('not sharing')
  expect(w.calls).toEqual([])
  expect(w.statuses).toEqual([])
})
