import { expect, mock, test } from 'claude-code/testing'

import {
  GUEST_OFFER_ROW,
  NOTHING_OFFERED_MINE,
  NO_BASE_LINE,
  NO_BASE_SAME,
  OFFER_OTHER,
  OFFER_SENTENCES,
  OFFER_TOOLS_HOLD_MS,
} from '../hooks/guestoffer'
import { eventText } from '../hooks/events'
import { WORK_TAKEN } from '../hooks/feed'
import { USAGE } from '../hooks/register'
import { OFFERS_NEED, SENT_TITLE } from '../hooks/view'

// Offering work to the host, guest side (hooks/guestoffer.ts, the Offer
// section in view.tsx), against a stand-in guest daemon: nothing turns it on,
// the two tools (registered exactly while the
// host takes offers and there is something to offer from), their answers (own
// values and fixed words), the row that tells the guest's Claude, and the
// pane. Every pane test runs on both surfaces.

const CMD = { origin: { kind: 'composer' }, presentation: { isFullscreen: false, columns: 100 } } as const
const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = '9c'.repeat(32)
const ME = 'aa'.repeat(32)
const HOST_ID = 'bb'.repeat(32)
const HOST = 'MARKER-HOSTNAME-W2'
const TICKET = 'corohTICKETGUEST0x2'
const ROOT = '/work/MARKER-FOLDER-G8'
const DATA = '/data/coroh-plugin'
const SURFACES = ['terminal', 'desktop'] as const
const NAMES = ['code_offer', 'code_offer_status']
const IDS = NAMES.map(n => `mcp__coroh__${n}`)
const TIP = 'def5678'.padEnd(40, '0')
const BASE = 'abc1234'.padEnd(40, '1')
const mine = (n: number, extra: object = {}) => ({ n, tip: TIP, base: BASE, commits: 3, settings: 0, state: 'listed', ...extra })

type Call = { path: string; method: string; body: any }

type D = {
  state: any
  offer: { host_open: boolean; list: any[] }
  /** This session's side of the daemon's `code`: its repository, what it is to the host's, its clone. */
  code: { repo: string; same_repo: string | null; clone: object | null; copy?: object }
  /** What POST /v1/offer answers next: a new offer, the open one again, or a refusal. */
  make: { ok: true; settings?: number; commits?: number; objects?: number; isNew?: boolean } | { ok: false; code: string }
  feeds: object[][]
  wake?: () => void
}

type Opts = { kept?: Record<string, unknown>; state?: any; offer?: Partial<D['offer']>; code?: Partial<D['code']> }

const joinedState = (d: D) => ({
  role: 'guest',
  me: ME,
  cursor: 0,
  requests: [],
  exposure: [],
  chat_seq: 0,
  row_first: 0,
  row_seq: 0,
  last_row: null,
  state: 'joined',
  host: { id: HOST_ID, identity: HOST_ID, name: HOST },
  join: null,
  ended: null,
  members: [
    { peer: HOST_ID, identity: HOST_ID, kind: 'person', name: HOST, role: 'host' },
    { peer: ME, identity: ME, kind: 'person', name: 'Gus', role: 'guest' },
  ],
  session: { status: 'idle' },
  offer: d.offer,
  code: { grant: { commits: true, uncommitted: false }, host_head: BASE, host_branch: 'main', fetched: null, job: null, ...d.code },
  can_open_ports: false,
})

function world(on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  const session = mock.session(on)
  const calls: Call[] = []
  const regs: any[] = []
  const answers: string[] = []
  const places: any[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  for (const [k, v] of Object.entries(opts.kept ?? {})) kv.set(k, { value: v, version: 1 })
  const d: D = {
    state: opts.state ?? { role: 'none', state: 'idle', cursor: 0, members: [], requests: [], exposure: [] },
    offer: { host_open: true, list: [], ...opts.offer },
    code: { repo: 'ok', same_repo: 'same', clone: null, ...opts.code },
    make: { ok: true },
    feeds: [],
  }
  const live = () => (d.state?.state === 'joined' ? joinedState(d) : d.state)
  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.cwd', () => ({ value: ROOT }))
  on('session.repo', () => ({ value: { root: ROOT, remote: null, internal: false, name: null } }))
  on('process.hookEnv', () => ({ value: { CLAUDE_PLUGIN_DATA: DATA } as Record<string, string> }))
  on('vcs.detect', () => null)
  on('session.messages', () => ({ value: [] as any }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', () => ({ value: undefined }))
  on('ui.status', () => ({ value: undefined }))
  on('ui.place', (_, e) => {
    places.push(e)
    return { value: { isPlaced: true, requestId: `r-${places.length}` } } as any
  })
  on('tool.register', (_, e) => {
    regs.push(e)
    return { value: { tool: `mcp__coroh__${e.name}` } }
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
    if (a1 === 'daemon' && a2 === 'stop') d.state = { role: 'none', state: 'idle', cursor: 0, members: [], requests: [], exposure: [] }
    return ok('{}\n')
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
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: raw ? JSON.parse(raw) : undefined }
    calls.push(c)
    if ((init.headers as Record<string, string>)?.['x-coroh-token'] !== TOKEN) return reply(401, { error: { code: 'bad_token' } })
    switch (`${c.method} ${u.pathname}`) {
      case 'GET /v1/state':
        return reply(200, live())
      case 'POST /v1/join':
        d.state = { role: 'guest', state: 'joined' }
        return reply(202, { state: 'connecting' })
      case 'POST /v1/stop':
        return reply(200, { ok: true })
      case 'GET /v1/feed': {
        if (u.searchParams.has('wait')) return { deny: 'no long-poll here' }
        if (d.feeds.length === 0) await new Promise<void>(res => ((d.wake = res), clock.sleep(3000).then(() => res())))
        const events = d.feeds.shift() ?? []
        return reply(200, [{ t: 'open', cursor: 0 }, ...events, { t: 'reopen' }].map(x => JSON.stringify(x)).join('\n') + '\n')
      }
      case 'GET /v1/chat':
        return reply(200, { entries: [], first: 0, last: 0 })
      case 'GET /v1/rows':
        return reply(200, { rows: [], first: 0, last: 0 })
      case 'POST /v1/offer': {
        const m = d.make
        if (!m.ok) return reply(m.code === 'bad_commit' ? 400 : 409, { error: { code: m.code, message: 'MARKER-DAEMON-MESSAGE' } })
        if (m.isNew === false) return reply(200, { ok: true, offer: d.offer.list[0], new: false })
        const o = mine(d.offer.list.length + 1, { settings: m.settings ?? 0, objects: m.objects, state: 'sent', ...(m.commits ? { commits: m.commits } : {}) })
        d.offer.list = [o, ...d.offer.list]
        return reply(200, { ok: true, offer: o, new: true })
      }
      case 'POST /v1/offer/withdraw': {
        const gone = d.offer.list.filter(m => (c.body?.all === true || m.n === c.body?.n) && ['sent', 'listed', 'failed'].includes(m.state)).map(m => m.n)
        d.offer.list = d.offer.list.map(m => (gone.includes(m.n) ? { ...m, state: 'withdrawn' } : m))
        return reply(200, { ok: true, withdrawn: gone })
      }
      default:
        return reply(200, { ok: true })
    }
  })
  const run = async ($: Engine, args: string, origin: any = CMD.origin) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD, origin })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    answers.push(out.text ?? '')
    return out.text ?? ''
  }
  const posts = (path: string) =>
    calls.filter(c => c.method === 'POST' && c.path === path).map(c => c.body)
  const room = (): any => (kv.get('coroh.room')?.value as any)?.value
  const appended = () => session.appended().map(a => (a.message.content as any[]).map(b => b.text).join(''))
  const feed = async (events: object[]) => {
    d.feeds.push(events)
    d.wake?.()
    await clock.settle()
    await clock.advance(10)
    await clock.settle()
  }
  /** The rows placed in the transcript, as they are drawn; their ids alone were given to the engine. */
  const placed = (): string[] => {
    const { rows } = (kv.get('coroh.placed')?.value as any)?.value ?? { rows: {} }
    expect(places.map(p => p.id)).toEqual(Object.keys(rows))
    expect(JSON.stringify(places).includes(HOST)).toBe(false)
    return Object.values(rows).map(r => eventText(r as any))
  }
  const timeline = (): any[] => (kv.get('coroh.chat')?.value as any)?.value ?? []
  const toolrows = (): any[] => (kv.get('coroh.toolrows')?.value as any)?.value ?? []
  return { clock, d, calls, regs, answers, placed, timeline, toolrows, session, run, posts, room, appended, feed }
}

type W = ReturnType<typeof world>

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 100, placement: 'dock', scroll: { offset: 0, bodyRows: 60 }, view: {} },
} as const

async function roomTab($: Engine, surface: (typeof SURFACES)[number]) {
  const ui = await $.ui.mount({ ...PANE, surface })
  if ((await ui.find({ type: 'Button', key: 'tab' }))?.text !== 'Room') return ui
  await ui.press({ key: 'tab' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}
const texts = async (ui: any): Promise<string[]> => (await ui.findAll({ type: 'Text' })).map((t: any) => t.text)
const keysOf = async (ui: any): Promise<string[]> => (await ui.findAll({ type: 'Button' })).map((b: any) => b.key ?? '')
const call = ($: Engine, tool: string, input: Record<string, unknown> = {}) => $.tool.call({ tool, ...input } as any) as Promise<any>
const offerCalls = (w: W) => w.calls.filter(c => c.path.startsWith('/v1/offer'))
const offerRegs = (w: W) => w.regs.filter(r => NAMES.includes(r.name)).map(r => r.name)

async function joined($: Engine, w: W) {
  await $.session.start(START)
  w.d.feeds.push([
    { n: 1, t: 'join', state: 'pending', code: 'J7DK', host_name: HOST },
    { n: 2, t: 'join', state: 'joined' },
  ])
  expect(await w.run($, `join ${TICKET}`)).toBe("Asking to join. Read the code in the coroh pane to the host. Once you are in, everyone there sees your prompts and your Claude's notes and replies, your Claude can read the session and the host's code, and each Claude is told when both change the same file.")
  await w.clock.settle()
  await w.clock.advance(10)
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
}

function nothingOfPeers(w: W, extra: string[] = []) {
  for (const t of [...w.answers, ...w.appended(), ...extra]) {
    expect(t.includes(HOST)).toBe(false)
    expect(t.includes('MARKER-DAEMON-MESSAGE')).toBe(false)
  }
}

// ---- Nothing to turn on ------------------------------------------------------------------------

test('joining is enough: the tools and the row with no gesture and no request to turn offering on; code_offer works', async ($, on) => {
  const w = world(on)
  await joined($, w)
  expect(offerRegs(w)).toEqual(NAMES)
  expect(w.appended().at(-1)).toBe(GUEST_OFFER_ROW)
  expect((await call($, IDS[0]!)).result).toContain('offered commit def5678 to the host as offer 1')
  expect(offerCalls(w).map(c => c.path)).toEqual(['/v1/offer'])
  nothingOfPeers(w)
})

test('a removed verb of a guest: the usage line, nothing offered, withdrawn or read', async ($, on) => {
  const w = world(on, { offer: { list: [mine(2)] } })
  await joined($, w)
  const [calls, before] = [w.calls.length, JSON.stringify(w.room())]
  for (const args of ['offer', 'offer send', `offer send ${TIP}`, 'offer withdraw 2', 'offer withdraw all', 'take', 'clone', 'worktree', 'worktree leave', 'worktree discard']) {
    for (const origin of [{ kind: 'composer' }, { kind: 'plugin', name: 'other' }] as const) expect(await w.run($, args, origin)).toBe(USAGE)
  }
  expect(w.calls.length).toBe(calls)
  expect(JSON.stringify(w.room())).toBe(before)
})

test('an offer whose own fetch failed: its sentence, and the pane\'s line until a fetch finishes or an offer is made', async ($, on) => {
  const w = world(on)
  await joined($, w)
  const lineShown = async () => {
    const shown: boolean[] = []
    for (const surface of SURFACES) {
      const ui = await roomTab($, surface)
      shown.push((await texts(ui)).includes(NO_BASE_LINE))
      await ui.unmount()
    }
    expect(shown[0]).toBe(shown[1])
    return shown[0]
  }
  expect(await lineShown()).toBe(false)
  w.d.make = { ok: false, code: 'no_base' }
  expect((await call($, IDS[0]!)).text).toBe(NO_BASE_SAME)
  expect(NO_BASE_SAME).toContain('mcp__coroh__code_fetch')
  expect(await lineShown()).toBe(true)
  await w.feed([{ n: 5, t: 'job', id: 1, state: 'done', head: BASE }])
  expect(await lineShown()).toBe(false)
  expect((await call($, IDS[0]!)).text).toBe(NO_BASE_SAME)
  expect(await lineShown()).toBe(true)
  w.d.make = { ok: true }
  expect((await call($, IDS[0]!)).result).toContain('offered commit def5678')
  expect(await lineShown()).toBe(false)
})

test('an offer with no base outside the host\'s repository never names code_fetch, which this session does not have', async ($, on) => {
  const w = world(on, { code: { same_repo: 'copy', copy: { path: '/work/clone', tip: TIP } } })
  await joined($, w)
  w.d.make = { ok: false, code: 'no_base' }
  const { text } = await call($, IDS[0]!)
  expect(text).toBe(OFFER_SENTENCES.no_base)
  expect(text).toContain('from a clone of it')
  expect(text.includes('code_fetch')).toBe(false)
})

const keptRoom = {
  shape: 'room-13',
  value: {
    role: 'guest',
    state: 'joined',
    hostName: HOST,
    locked: false,
    members: [],
    requests: [],
    session: { status: 'idle' }, sessions: {},
    exposure: [],
    bin: '/opt/coroh',
    told: { join: true, end: false, offer: true },
    tools: true,
    offerTools: [...NAMES].sort(),
  },
}
const KEPT_LINK = { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 5, transport: 'stream' } }

test('after a reload: the tools come back, the row not again, offering and withdrawing work', async ($, on) => {
  const w = world(on, { kept: { 'coroh.room': keptRoom, 'coroh.link': KEPT_LINK }, offer: { list: [mine(1)] } })
  w.d.state = { role: 'guest', state: 'joined' }
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
  expect(offerRegs(w)).toEqual(NAMES)
  expect(w.appended().filter(r => r === GUEST_OFFER_ROW)).toEqual([])
  const ui = await roomTab($, 'terminal')
  await ui.press({ key: 'offer-withdraw:1' })
  await ui.unmount()
  expect(w.room().notice).toBe('withdrew offer 1')
  expect((await call($, IDS[0]!)).result).toContain('offered commit def5678 to the host as offer 2')
})

test('a reload into a room with offers closed: each tool registered again and disposed at once', async ($, on) => {
  const w = world(on, { kept: { 'coroh.room': keptRoom, 'coroh.link': KEPT_LINK }, offer: { host_open: false } })
  w.d.state = { role: 'guest', state: 'joined' }
  await $.session.start(START)
  await w.clock.settle()
  expect(offerRegs(w)).toEqual(NAMES)
  expect(w.room().offerTools).toEqual([])
})

// ---- The tools ---------------------------------------------------------------------------------

test('the tools exist exactly while the host takes offers', async ($, on) => {
  const w = world(on, { offer: { host_open: false } })
  await joined($, w)
  expect(offerRegs(w)).toEqual([])
  const before = w.calls.length
  expect((await call($, IDS[0]!)).text).toBe(OFFER_SENTENCES.host_closed)
  expect(w.calls.length).toBe(before)
  // The host opens: the tools and the row.
  w.d.offer.host_open = true
  await w.feed([{ n: 3, t: 'offer', ...w.d.offer }])
  expect(offerRegs(w)).toEqual(NAMES)
  expect(w.room().offerTools).toEqual([...NAMES].sort())
  expect(w.appended().filter(r => r === GUEST_OFFER_ROW).length).toBe(1)
  // The host closes: held out OFFER_TOOLS_HOLD_MS from the registration
  // (the guard answers host_closed meanwhile), then gone.
  w.d.offer.host_open = false
  await w.feed([{ n: 4, t: 'offer', ...w.d.offer }])
  expect(w.room().offerTools).toEqual([...NAMES].sort())
  expect((await call($, IDS[0]!)).text).toBe(OFFER_SENTENCES.host_closed)
  await w.clock.advance(OFFER_TOOLS_HOLD_MS)
  await w.clock.settle()
  expect(w.room().offerTools).toEqual([])
  // Open again: back, the row not again.
  w.d.offer.host_open = true
  await w.feed([{ n: 5, t: 'offer', ...w.d.offer }])
  expect(w.room().offerTools).toEqual([...NAMES].sort())
  expect(w.appended().filter(r => r === GUEST_OFFER_ROW).length).toBe(1)
  // The room ends: gone, and the guard answers.
  w.d.state = { role: 'guest', state: 'ended', ended: { reason: 'host_closed' } }
  await w.feed([{ n: 6, t: 'ended', reason: 'host_closed' }])
  expect(w.room().offerTools).toEqual([])
  expect(w.room().guestOffer).toBe(undefined)
  expect((await call($, IDS[0]!)).text).toBe(OFFER_SENTENCES.wrong_state)
})

test('the tools need something to offer from: the host\'s repository, or this join\'s clone of it', async ($, on) => {
  const w = world(on, { code: { repo: 'ok', same_repo: null } })
  await joined($, w)
  // Not known yet what this folder is to the host's repository.
  expect(offerRegs(w)).toEqual([])
  w.d.code.same_repo = 'other'
  await w.feed([{ n: 3, t: 'same_repo', relation: 'other' }])
  expect(offerRegs(w)).toEqual([])
  // Clones are allowed, but none is made yet.
  w.d.code.same_repo = 'copy'
  await w.feed([{ n: 4, t: 'same_repo', relation: 'copy' }])
  expect(offerRegs(w)).toEqual([])
  w.d.code.clone = { id: 1, state: 'running', phase: 'receiving', received: 0 }
  await w.feed([{ n: 5, t: 'clone', id: 1, state: 'running' }])
  expect(offerRegs(w)).toEqual([])
  w.d.code.clone = { id: 1, state: 'done', path: '/work/clone', tip: TIP, files: 3 }
  w.d.code.copy = { path: '/work/clone', tip: TIP }
  await w.feed([{ n: 6, t: 'clone', id: 1, state: 'done', path: '/work/clone', tip: TIP, files: 3 }])
  expect(offerRegs(w)).toEqual(NAMES)
  expect(w.appended().at(-1)).toBe(GUEST_OFFER_ROW)
})

for (const code of [{ repo: 'none', same_repo: 'other' }, { repo: 'none', same_repo: null }, { repo: 'shallow', same_repo: 'copy' }]) {
  test(`no tools and no row with a ${code.repo} repository that is ${code.same_repo}`, async ($, on) => {
    const w = world(on, { code })
    await joined($, w)
    expect(offerRegs(w)).toEqual([])
    expect(w.appended().filter(r => r === GUEST_OFFER_ROW)).toEqual([])
  })
}

test('the host saying this is its repository brings the tools', async ($, on) => {
  const w = world(on, { code: { same_repo: null } })
  await joined($, w)
  expect(offerRegs(w)).toEqual([])
  w.d.code.same_repo = 'same'
  await w.feed([{ n: 3, t: 'same_repo', relation: 'same' }])
  expect(offerRegs(w)).toEqual(NAMES)
})

test('a host that turns offers on and off again and again: one registration and one dispose each hold, not one each', async ($, on) => {
  const w = world(on)
  await joined($, w)
  expect(offerRegs(w)).toEqual(NAMES)
  for (let i = 0; i < 40; i++) {
    w.d.offer.host_open = i % 2 === 1
    await w.feed([{ n: 10 + i, t: 'offer', ...w.d.offer }])
    await w.clock.advance(100)
  }
  // 40 toggles over 4 s: still the first registration of each tool.
  expect(offerRegs(w)).toEqual(NAMES)
  w.d.offer.host_open = false
  await w.feed([{ n: 60, t: 'offer', ...w.d.offer }])
  await w.clock.advance(OFFER_TOOLS_HOLD_MS)
  await w.clock.settle()
  expect(w.room().offerTools).toEqual([])
  // Nothing left to offer from is not held: gone at once.
  w.d.offer.host_open = true
  await w.feed([{ n: 61, t: 'offer', ...w.d.offer }])
  expect(w.room().offerTools).toEqual([...NAMES].sort())
  w.d.code.same_repo = 'other'
  await w.feed([{ n: 62, t: 'same_repo', relation: 'other' }])
  expect(w.room().offerTools).toEqual([])
})

test('the tools: fixed descriptions and schemas', async ($, on) => {
  const w = world(on)
  await joined($, w)
  const byName = Object.fromEntries(w.regs.map(r => [r.name, r]))
  expect(byName.code_offer.description).toBe(
    "Offer a commit of this session's repository to the host of the shared session, with the commits under it that the host does not have. Use it only when your user asks. The host decides whether to copy it. Only committed work is offered; commit first.",
  )
  expect(GUEST_OFFER_ROW.endsWith(' Only committed work is offered; commit first.')).toBe(true)
  expect(byName.code_offer.inputSchema.properties.commit.type).toBe('string')
  expect(byName.code_offer.inputSchema.required).toBe(undefined)
  expect(byName.code_offer_status.isReadOnly).toBe(true)
})

test('code_offer: ids, counts and fixed words only; the body names the session folder', async ($, on) => {
  const w = world(on)
  await joined($, w)
  const r = await call($, IDS[0]!)
  expect(r.result).toBe("offered commit def5678 to the host as offer 1: 3 commits on top of the host's abc1234. The host decides whether to take it; nothing was sent yet.")
  expect(w.posts('/v1/offer')).toEqual([{ work_tree: ROOT }])
  w.d.make = { ok: true, settings: 2, objects: 2140 }
  const s = await call($, IDS[0]!, { commit: TIP })
  expect(s.result).toBe(
    "offered commit def5678 to the host as offer 2: 3 commits, 2,140 objects on top of the host's abc1234. The host decides whether to take it; nothing was sent yet. 2 of the changed paths are project settings or .env files; they go with the commits.",
  )
  expect(w.posts('/v1/offer')[1]).toEqual({ commit: TIP, work_tree: ROOT })
  w.d.make = { ok: true, isNew: false }
  expect((await call($, IDS[0]!)).result).toBe('that commit is already offered as offer 2 (sent to the host)')
  expect((await call($, IDS[1]!)).result).toBe(['offer 1 · def5678 · 3 commits · sent to the host', 'offer 2 · def5678 · 3 commits · sent to the host'].join('\n'))
  nothingOfPeers(w)
})

test('code_offer: a commit that is not 40 lowercase hex is refused before any call; refusals are the mod\'s sentences', async ($, on) => {
  const w = world(on)
  await joined($, w)
  for (const commit of ['HEAD', TIP.toUpperCase(), TIP.slice(0, 7), `${TIP}0`, 42]) {
    const n = w.calls.length
    const r = await call($, IDS[0]!, { commit })
    expect(r.isError).toBe(true)
    expect(r.text).toBe(OFFER_SENTENCES.bad_commit)
    expect(w.calls.length).toBe(n)
  }
  for (const code of ['offers_full', 'no_base', 'brand_new']) {
    w.d.make = { ok: false, code }
    const r = await call($, IDS[0]!)
    expect(r.text).toBe(code === 'brand_new' ? OFFER_OTHER : code === 'no_base' ? NO_BASE_SAME : OFFER_SENTENCES[code])
  }
  expect(w.room().guestOffer.noBase).toBe(true)
  nothingOfPeers(w)
})

test("code_offer over the host's default size warning is still offered, and says the host's person may have to allow it", async ($, on) => {
  const w = world(on)
  await joined($, w)
  const over = "this is over the default size warning for taking work (1,000 commits, 200,000 objects): the host's person may have to allow it before it can be taken"
  for (const [commits, objects, says] of [[1000, 200_000, false], [1001, 5, true], [3, 200_001, true]] as const) {
    w.d.make = { ok: true, commits, objects }
    const r = await call($, IDS[0]!)
    expect(r.isError).toBe(undefined)
    expect(r.result.endsWith(` nothing was sent yet. ${over}`)).toBe(says)
    expect(r.result.includes('size warning')).toBe(says)
  }
})

test('code_offer_status and Work you sent say how many older offers they leave out', async ($, on) => {
  const w = world(on, { offer: { list: Array.from({ length: 70 }, (_, i) => mine(i + 1)) } })
  await joined($, w)
  const lines = (await call($, IDS[1]!)).result.split('\n')
  expect([lines.length, lines[0], lines.at(-1)]).toEqual([33, 'offer 39 · def5678 · 3 commits · offered', '38 older not listed'])
  const ui = await roomTab($, 'terminal')
  expect(await texts(ui)).toContain('6 older not listed')
  await ui.unmount()
  w.d.offer.list = w.d.offer.list.slice(0, 32)
  expect((await call($, IDS[1]!)).result).not.toContain('not listed')
})

test('code_offer_status with nothing offered, and each state in words', async ($, on) => {
  const w = world(on, {
    offer: {
      list: [
        mine(5, { state: 'refused', code: 'rate' }),
        mine(4, { state: 'pushing' }),
        mine(3, { state: 'taken' }),
        mine(2, { state: 'dropped' }),
        mine(1, { state: 'failed', code: 'timeout' }),
        mine(6, { state: 'withdrawn', code: 'local' }),
        mine(7, { state: 'withdrawn', code: 'no_answer' }),
      ],
    },
  })
  await joined($, w)
  // Oldest first, whatever order the daemon sent.
  expect((await call($, IDS[1]!)).result).toBe(
    [
      'offer 1 · def5678 · 3 commits · the host could not copy it',
      'offer 2 · def5678 · 3 commits · dropped by the host',
      'offer 3 · def5678 · 3 commits · taken by the host',
      'offer 4 · def5678 · 3 commits · being copied by the host',
      'offer 5 · def5678 · 3 commits · refused by the host (too many offers at once)',
      'offer 6 · def5678 · 3 commits · withdrawn (it could not be sent from this machine)',
      'offer 7 · def5678 · 3 commits · withdrawn (the host did not answer it)',
    ].join('\n'),
  )
  w.d.offer.list = []
  expect((await call($, IDS[1]!)).result).toBe(NOTHING_OFFERED_MINE)
})

// ---- The pane ----------------------------------------------------------------------------------

for (const surface of SURFACES) {
  test(`Room (${surface}): no section with nothing sent and nothing in the way; the host not taking work says so`, async ($, on) => {
    const w = world(on)
    await joined($, w)
    let ui = await roomTab($, surface)
    expect(await texts(ui)).not.toContain(SENT_TITLE)
    expect((await keysOf(ui)).filter(k => k.startsWith('offer'))).toEqual([])
    await ui.unmount()
    w.d.offer.host_open = false
    await w.feed([{ n: 3, t: 'offer', ...w.d.offer }])
    ui = await roomTab($, surface)
    const t = await texts(ui)
    expect(t).toContain(SENT_TITLE)
    expect(t).toContain(`${w.room().hostName} is not taking work right now.`)
    expect((await keysOf(ui)).filter(k => k.startsWith('offer'))).toEqual([])
    await ui.unmount()
  })

  test(`Room (${surface}): with nothing to offer from, what an offer needs`, async ($, on) => {
    const w = world(on, { code: { same_repo: 'other' } })
    await joined($, w)
    const drawn = async () => {
      const ui = await roomTab($, surface)
      const t = (await texts(ui)).filter(x => /offers|taking work/i.test(x))
      await ui.unmount()
      return t
    }
    expect(await drawn()).toEqual([OFFERS_NEED])
    expect(OFFERS_NEED).toBe("Offers need the host's repository, or a clone of it.")
    w.d.offer.host_open = false
    await w.feed([{ n: 3, t: 'offer', ...w.d.offer }])
    expect(await drawn()).toEqual([`${w.room().hostName} is not taking work right now.`])
    w.d.offer.host_open = true
    await w.feed([{ n: 4, t: 'offer', ...w.d.offer }, { n: 5, t: 'same_repo', relation: 'same' }])
    expect(await drawn()).toEqual([])
  })

  test(`Room (${surface}): each thing I sent by its state, Withdraw on the open ones, the settings warning, keys with numbers only`, async ($, on) => {
    const w = world(on, {
      offer: {
        list: [
          mine(4, { settings: 2 }),
          mine(3, { state: 'taken', commits: 1 }),
          mine(2, { state: 'refused', code: 'closed' }),
          mine(1, { state: 'withdrawn' }),
          mine(5, { state: 'pushing' }),
          mine(6, { state: 'failed', code: 'timeout' }),
        ],
      },
    })
    await joined($, w)
    const host = w.room().hostName
    const ui = await roomTab($, surface)
    const t = await texts(ui)
    expect(t.filter(x => x.includes(' · ') && /commit/.test(x))).toEqual([
      '3 commits · not taken: withdrawn',
      '3 commits · not taken: refused by the host (it is not taking offers)',
      `1 commit · ${host} took it`,
      `3 commits · waiting for ${host}`,
      `3 commits · ${host} is copying it`,
      '3 commits · not taken: the host could not copy it',
    ])
    expect(t).toContain('! includes project settings or .env files (2 paths)')
    const keys = (await keysOf(ui)).filter(k => k.startsWith('offer'))
    expect(keys).toEqual(['offer-withdraw:4', 'offer-withdraw:5', 'offer-withdraw:6', 'offer-withdraw-all'])
    await ui.press({ key: 'offer-withdraw:4' })
    expect(w.posts('/v1/offer/withdraw')).toEqual([{ n: 4 }])
    await ui.unmount()
  })
  test(`pane (${surface}): Withdraw all, from two open offers on, takes every one back`, async ($, on) => {
    const w = world(on, { offer: { list: [mine(1), mine(2), mine(3, { state: 'taken' })] } })
    await joined($, w)
    let ui = await roomTab($, surface)
    expect((await keysOf(ui)).filter(k => k.startsWith('offer'))).toEqual(['offer-withdraw:1', 'offer-withdraw:2', 'offer-withdraw-all'])
    expect((await ui.find({ type: 'Button', key: 'offer-withdraw-all' }))?.text).toBe('Withdraw all')
    await ui.press({ key: 'offer-withdraw-all' })
    expect(w.posts('/v1/offer/withdraw')).toEqual([{ all: true }])
    expect(w.room().notice).toBe('withdrew 2 offers')
    await ui.unmount()
    ui = await roomTab($, surface)
    expect((await keysOf(ui)).filter(k => k.startsWith('offer'))).toEqual([])
    await ui.unmount()
  })
}

test('the host taking what I sent: the sound, a fixed toast, one timeline line; never for one already taken', async ($, on) => {
  const w = world(on, { offer: { list: [mine(1), mine(2, { state: 'taken' })] } })
  const played: string[] = []
  const toasts: string[] = []
  on('audio.play', (_, e) => {
    played.push((e as any).clip.asset)
    return { value: undefined } as any
  })
  on('ui.toast', (_, e) => {
    toasts.push(e.text)
    return { value: undefined }
  })
  await joined($, w)
  played.length = toasts.length = 0
  w.d.offer.list = [mine(1, { state: 'pushing' }), mine(2, { state: 'taken' })]
  await w.feed([{ n: 3, t: 'offer', ...w.d.offer }])
  expect([played, toasts]).toEqual([[], []])
  w.d.offer.list = [mine(1, { state: 'taken' }), mine(2, { state: 'taken' })]
  await w.feed([{ n: 4, t: 'offer', ...w.d.offer }, { n: 5, t: 'offer', ...w.d.offer }])
  expect([played, toasts]).toEqual([['sounds/in.wav'], [WORK_TAKEN]])
  expect(WORK_TAKEN).toBe('The host took your work')
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  expect((await texts(ui)).filter(x => x.includes('took your'))).toEqual([`· ${w.room().hostName} took your 3 commits`])
  await ui.unmount()
})

// ---- The transcript ----------------------------------------------------------------------------

test('the transcript has a row for joining, work sent and taken, what was pulled, and the end; none of it goes to a model', async ($, on) => {
  const w = world(on)
  await joined($, w)
  // Who is there already did not just join.
  const members = joinedState(w.d).members
  await w.feed([{ n: 3, t: 'presence', members }])
  const before = w.appended()
  expect((await call($, IDS[0]!)).result).toContain('offered commit def5678')
  expect(w.toolrows()).toEqual([{ id: expect.any(String), kind: 'offer', name: HOST, color: expect.any(String), n: 1, tip: TIP, commits: 3 }])
  // The open offer again is no news, and its call has its own line.
  w.d.make = { ok: true, isNew: false }
  await call($, IDS[0]!)
  expect(w.toolrows().length).toBe(2)
  await w.feed([{ n: 4, t: 'offer', ...w.d.offer }])
  w.d.offer.list = [{ ...w.d.offer.list[0], state: 'taken' }]
  await w.feed([{ n: 5, t: 'offer', ...w.d.offer }])
  await w.feed([{ n: 6, t: 'job', id: 1, state: 'running' }])
  await w.feed([{ n: 7, t: 'job', id: 1, state: 'done', head: BASE, commits: 4 }])
  // A fetch that brought nothing says nothing.
  await w.feed([{ n: 8, t: 'job', id: 2, state: 'done', head: BASE, commits: 0 }])
  const rows = [`You joined ${HOST}'s session`, `You sent ${HOST} 3 commits`, `${HOST} took your 3 commits`, `You pulled 4 commits from ${HOST}`]
  expect(w.placed()).toEqual(rows)
  expect(w.timeline().map(l => l.text)).toEqual(rows)
  await w.clock.advance(2 * 60_000)
  w.d.state = { role: 'guest', state: 'ended', ended: { reason: 'host_closed' } }
  await w.feed([{ n: 9, t: 'ended', reason: 'host_closed' }])
  expect(w.placed()).toEqual([...rows, `Session with ${HOST} ended · 2 min · 3 commits sent, 3 taken`])
  expect(w.appended().slice(0, before.length)).toEqual(before)
  nothingOfPeers(w)
})
