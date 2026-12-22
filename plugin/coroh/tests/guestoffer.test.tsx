import { expect, mock, test } from 'claude-code/testing'

import {
  GUEST_OFFER_ROW,
  NOTHING_OFFERED_MINE,
  NO_BASE_LINE,
  NO_BASE_SAME,
  OFFER_OTHER,
  OFFER_SENTENCES,
  OFFER_TOOLS_HOLD_MS,
  OFFER_USAGE,
} from '../hooks/guestoffer'
import { TAKE_NOT_HOST } from '../hooks/offers'
import { OFFERS_NEED, guestSummary } from '../hooks/view'

// Offering work to the host, guest side (hooks/guestoffer.ts, the Offer
// section in view.tsx), against a stand-in guest daemon: nothing turns it on,
// `/coroh offer` and its forms, the two tools (registered exactly while the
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
const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'
const TIP = 'def5678'.padEnd(40, '0')
const BASE = 'abc1234'.padEnd(40, '1')
const mine = (n: number, extra: object = {}) => ({ n, tip: TIP, base: BASE, commits: 3, settings: 0, state: 'listed', ...extra })

type Call = { path: string; method: string; body: any }

type D = {
  state: any
  offer: { host_open: boolean; list: any[] }
  /** This session's side of the daemon's `code`: its repository, what it is to the host's, its copy. */
  code: { repo: string; same_repo: string | null; clone: object | null }
  /** What POST /v1/offer answers next: a new offer, the open one again, or a refusal. */
  make: { ok: true; settings?: number; isNew?: boolean } | { ok: false; code: string }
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
        const o = mine(d.offer.list.length + 1, { settings: m.settings ?? 0, state: 'sent' })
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
  return { clock, d, calls, regs, answers, session, run, posts, room, appended, feed }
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
  const button = await ui.find({ type: 'Button', key: 'tab:room' })
  if (!button || button.text.startsWith('• ')) return ui
  await ui.press({ key: 'tab:room' })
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
    { n: 1, t: 'join', state: 'pending', code: '613 207', host_name: HOST },
    { n: 2, t: 'join', state: 'joined' },
  ])
  expect(await w.run($, `join ${TICKET}`)).toBe('asking to join: the coroh pane shows a pairing code to read to the host')
  await w.clock.settle()
  await w.clock.advance(10)
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
}

const NOT_PERSON = [
  { kind: 'sdk' },
  { kind: 'peer' },
  { kind: 'channel', server: 'slack' },
  { kind: 'scheduled-trigger' },
  { kind: 'unclassified' },
  { kind: 'plugin', name: 'other' },
] as const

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
  expect(await w.run($, 'offer')).toBe(NOTHING_OFFERED_MINE)
  expect((await call($, IDS[0]!)).result).toContain('offered commit def5678 to the host as offer 1')
  expect(offerCalls(w).map(c => c.path)).toEqual(['/v1/offer'])
  nothingOfPeers(w)
})

test('/coroh offer lists this session\'s offers; a form it does not have is the usage', async ($, on) => {
  const w = world(on, { offer: { list: [mine(2)] } })
  await joined($, w)
  expect(await w.run($, 'offer')).toBe('offer 2 · def5678 · 3 commits · offered')
  for (const args of ['offer on', 'offer off', 'offer nonsense', 'offer withdraw', 'offer withdraw x']) expect(await w.run($, args)).toBe(OFFER_USAGE)
  expect(offerCalls(w)).toEqual([])
})

for (const origin of NOT_PERSON) {
  test(`/coroh offer from ${origin.kind}: refused and nothing read; the bare list reads and withdraw narrows from anywhere`, async ($, on) => {
    const w = world(on, { offer: { list: [mine(2)] } })
    await joined($, w)
    for (const args of ['offer send', `offer send ${TIP}`, 'offer off', 'offer withdraw', 'offer withdraw 2 3']) {
      expect(await w.run($, args, origin)).toBe(FROM_PERSON_ONLY)
    }
    expect(offerCalls(w)).toEqual([])
    expect(await w.run($, 'offer', origin)).toBe('offer 2 · def5678 · 3 commits · offered')
    expect(await w.run($, 'offer withdraw 2', origin)).toBe('withdrew offer 2')
    expect(await w.run($, 'offer withdraw all', origin)).toBe('no offer was open; nothing was withdrawn')
    expect(w.posts('/v1/offer')).toEqual([])
  })
}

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
  expect(await w.run($, 'offer send')).toBe(NO_BASE_SAME)
  expect(NO_BASE_SAME).toContain('mcp__coroh__code_fetch')
  expect(await lineShown()).toBe(true)
  await w.feed([{ n: 5, t: 'job', id: 1, state: 'done', head: BASE }])
  expect(await lineShown()).toBe(false)
  expect((await call($, IDS[0]!)).text).toBe(NO_BASE_SAME)
  expect(await lineShown()).toBe(true)
  w.d.make = { ok: true }
  expect(await w.run($, 'offer send')).toContain('offered commit def5678')
  expect(await lineShown()).toBe(false)
})

test('an offer with no base outside the host\'s repository never names code_fetch, which this session does not have', async ($, on) => {
  const w = world(on, { code: { same_repo: 'copy' } })
  await joined($, w)
  w.d.make = { ok: false, code: 'no_base' }
  const text = await w.run($, 'offer send')
  expect(text).toBe(OFFER_SENTENCES.no_base)
  expect(text).toContain('/coroh clone')
  expect(text.includes('code_fetch')).toBe(false)
})

const keptRoom = {
  shape: 'room-9',
  value: {
    role: 'guest',
    state: 'joined',
    hostName: HOST,
    locked: false,
    members: [],
    requests: [],
    session: { status: 'idle' },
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
  expect(await w.run($, 'offer withdraw 1')).toBe('withdrew offer 1')
  expect(await w.run($, 'offer send')).toContain('offered commit def5678 to the host as offer 2')
})

test('a reload into a room with offers closed: each tool registered again and disposed at once', async ($, on) => {
  const w = world(on, { kept: { 'coroh.room': keptRoom, 'coroh.link': KEPT_LINK }, offer: { host_open: false } })
  w.d.state = { role: 'guest', state: 'joined' }
  await $.session.start(START)
  await w.clock.settle()
  expect(offerRegs(w)).toEqual(NAMES)
  expect(w.room().offerTools).toEqual([])
})

test('/coroh take as a guest: the fixed refusal, nothing read', async ($, on) => {
  const w = world(on)
  await joined($, w)
  expect(await w.run($, 'take')).toBe(TAKE_NOT_HOST)
  expect(w.calls.filter(c => c.path.startsWith('/v1/offers'))).toEqual([])
})

// ---- The tools ---------------------------------------------------------------------------------

test('the tools exist exactly while the host takes offers', async ($, on) => {
  const w = world(on, { offer: { host_open: false } })
  await joined($, w)
  expect(offerRegs(w)).toEqual([])
  expect(await w.run($, 'offer')).toBe(NOTHING_OFFERED_MINE)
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

test('the tools need something to offer from: the host\'s repository, or a copy made in this room', async ($, on) => {
  const w = world(on, { code: { repo: 'ok', same_repo: null } })
  await joined($, w)
  // Not known yet what this folder is to the host's repository.
  expect(offerRegs(w)).toEqual([])
  w.d.code.same_repo = 'other'
  await w.feed([{ n: 3, t: 'same_repo', relation: 'other' }])
  expect(offerRegs(w)).toEqual([])
  // Allowed a copy, but none made yet.
  w.d.code.same_repo = 'copy'
  await w.feed([{ n: 4, t: 'same_repo', relation: 'copy' }])
  expect(offerRegs(w)).toEqual([])
  w.d.code.clone = { id: 1, state: 'running', phase: 'receiving', received: 0 }
  await w.feed([{ n: 5, t: 'clone', id: 1, state: 'running' }])
  expect(offerRegs(w)).toEqual([])
  w.d.code.clone = { id: 1, state: 'done', path: `${DATA}/clone/coroh-${HOST_ID.slice(0, 8)}` }
  await w.feed([{ n: 6, t: 'clone', id: 1, state: 'done' }])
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

test('code_offer: ids, counts and fixed words only; the body names the session folder and the data folder', async ($, on) => {
  const w = world(on)
  await joined($, w)
  const r = await call($, IDS[0]!)
  expect(r.result).toBe("offered commit def5678 to the host as offer 1: 3 commits on top of the host's abc1234. The host decides whether to take it; nothing was sent yet.")
  expect(w.posts('/v1/offer')).toEqual([{ work_tree: ROOT, data_dir: DATA }])
  w.d.make = { ok: true, settings: 2 }
  const s = await call($, IDS[0]!, { commit: TIP })
  expect(s.result).toBe(
    "offered commit def5678 to the host as offer 2: 3 commits on top of the host's abc1234. The host decides whether to take it; nothing was sent yet. 2 of the changed paths are project settings or .env files; they go with the commits.",
  )
  expect(w.posts('/v1/offer')[1]).toEqual({ commit: TIP, work_tree: ROOT, data_dir: DATA })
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
  for (const code of ['too_many', 'offers_full', 'no_base', 'brand_new']) {
    w.d.make = { ok: false, code }
    const r = await call($, IDS[0]!)
    expect(r.text).toBe(code === 'brand_new' ? OFFER_OTHER : code === 'no_base' ? NO_BASE_SAME : OFFER_SENTENCES[code])
  }
  expect(w.room().guestOffer.noBase).toBe(true)
  nothingOfPeers(w)
})

test('/coroh offer send: the tool\'s answer; a bad id is refused here', async ($, on) => {
  const w = world(on)
  await joined($, w)
  expect(await w.run($, `offer send ${TIP}`)).toContain('offered commit def5678 to the host as offer 1')
  expect(await w.run($, 'offer send xyz')).toBe(OFFER_SENTENCES.bad_commit)
  expect(w.posts('/v1/offer').length).toBe(1)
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
  test(`pane (${surface}): whether the host takes offers, and no switch`, async ($, on) => {
    const w = world(on)
    await joined($, w)
    let ui = await roomTab($, surface)
    expect(await texts(ui)).toContain('The host is taking offers.')
    expect((await keysOf(ui)).filter(k => k.startsWith('offer'))).toEqual([])
    await ui.unmount()
    w.d.offer.host_open = false
    await w.feed([{ n: 3, t: 'offer', ...w.d.offer }])
    ui = await roomTab($, surface)
    expect(await texts(ui)).toContain('The host is not taking offers.')
    expect((await keysOf(ui)).filter(k => k.startsWith('offer'))).toEqual([])
    await ui.unmount()
  })

  test(`pane (${surface}): with nothing to offer from, what an offer needs`, async ($, on) => {
    const w = world(on, { code: { same_repo: 'other' } })
    await joined($, w)
    const drawn = async () => {
      const ui = await roomTab($, surface)
      const t = (await texts(ui)).filter(x => /offers/i.test(x))
      await ui.unmount()
      return t
    }
    expect(await drawn()).toEqual([OFFERS_NEED])
    expect(OFFERS_NEED).toBe("Offers need the host's repository, or a copy made with /coroh clone.")
    w.d.offer.host_open = false
    await w.feed([{ n: 3, t: 'offer', ...w.d.offer }])
    expect(await drawn()).toEqual(['The host is not taking offers.'])
    w.d.offer.host_open = true
    await w.feed([{ n: 4, t: 'offer', ...w.d.offer }, { n: 5, t: 'same_repo', relation: 'same' }])
    expect(await drawn()).toEqual(['The host is taking offers.'])
  })

  test(`pane (${surface}): each of my offers, Withdraw on the open ones, the settings warning, keys with numbers only`, async ($, on) => {
    const w = world(on, {
      offer: {
        list: [mine(4, { settings: 2 }), mine(3, { state: 'taken' }), mine(2, { state: 'refused', code: 'closed' }), mine(1, { state: 'withdrawn' })],
      },
    })
    await joined($, w)
    const ui = await roomTab($, surface)
    const t = await texts(ui)
    expect(t).toContain('#4 def5678 · 3 commits on abc1234 · offered')
    expect(t).toContain('    ! includes project settings or .env files (2 paths)')
    expect(t).toContain('#3 def5678 · 3 commits on abc1234 · taken by the host')
    expect(t).toContain('#2 def5678 · 3 commits on abc1234 · refused by the host (it is not taking offers)')
    expect(t).toContain('#1 def5678 · 3 commits on abc1234 · withdrawn')
    const keys = (await keysOf(ui)).filter(k => k.startsWith('offer'))
    expect(keys).toEqual(['offer-withdraw:4'])
    expect(guestSummary(w.room(), undefined).text).toContain('Offers: 1')
    await ui.press({ key: 'offer-withdraw:4' })
    expect(w.posts('/v1/offer/withdraw')).toEqual([{ n: 4 }])
    await ui.unmount()
    expect(guestSummary(w.room(), undefined).text).not.toContain('Offers')
  })
}

test('guestSummary counts open offers', async ($, on) => {
  const w = world(on, { offer: { list: [mine(2), mine(1, { state: 'taken' })] } })
  await joined($, w)
  expect(guestSummary(w.room(), undefined).text).toBe('Code: on · Offers: 1')
})
