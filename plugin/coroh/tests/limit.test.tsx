import { expect, mock, test } from 'claude-code/testing'

import { bytesText, countText } from '../hooks/sizes'

// This side's size warning (hooks/limit.ts, hooks/sizes.ts; DESIGN.md
// "Limits"), against a stand-in daemon that keeps the setting and wants the
// room's key for anything but the defaults: `/coroh limit`, the row in the
// pane's Room view, and what a tool answers when a transfer stops there.

const CMD = { origin: { kind: 'composer' }, presentation: { isFullscreen: false, columns: 100 } } as const
const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const
const SURFACES = ['terminal', 'desktop'] as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]
type Role = 'host' | 'guest'

const TOKEN = 'ef'.repeat(32)
const ME = 'aa'.repeat(32)
const PEER = 'cc'.repeat(32)
const TIP = 'def5678'.padEnd(40, '0')
const FOLDER = '/work/copy'
/** The daemon's own error text: never answered. */
const DAEMON_MSG = 'MARKER-DAEMON-MESSAGE-L1'

const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'
const USAGE = 'usage: /coroh limit [<size like 800m or 4g> | off | default]'
const AT_DEFAULTS = 'size warnings: at the defaults (a fetch 512 MiB, a room 1 GiB; /coroh limit <size> or off changes it for this room)'
const NOW_OFF = 'size warnings are off for this room; a transfer still stops when the disk runs short'
const NOW_DEFAULT = 'size warnings are back to the defaults'
const NO_KEY = "size warnings did not change: this session no longer holds the room's key; share or join again to change them"
const NO_ROOM = 'not sharing, and in no room: there is no size warning to change'
const HOW_TO_PROCEED =
  'Nothing was kept. To go ahead, the person at this end runs /coroh limit <size> (for example /coroh limit 4g) or /coroh limit off, ' +
  'or presses Allow bigger in the coroh pane; then ask again. A tool cannot change it.'

const UNCOUNTED = 'counts (objects, commits, files) and the ten minutes no longer stop a transfer'
const AT_4G = `size warnings: raised to 4.0 GiB for this room; ${UNCOUNTED}`

const NOT_PERSON = [
  { kind: 'channel', server: 'slack' },
  { kind: 'peer' },
  { kind: 'peer-send-message' },
  { kind: 'scheduled-trigger' },
  { kind: 'task-notification' },
  { kind: 'projects-relay' },
  { kind: 'sdk' },
  { kind: 'unclassified' },
  { kind: 'plugin', name: 'other' },
] as const

const member = (id: string, name: string, role: Role) => ({ peer: id, identity: id, kind: 'person', name, role })
const members = (role: Role) => (role === 'host' ? [member(ME, 'Hana', 'host'), member(PEER, 'Gus', 'guest')] : [member(PEER, 'Hana', 'host'), member(ME, 'Gus', 'guest')])
const base = { me: ME, cursor: 0, requests: [], exposure: [], session: { status: 'idle' }, chat_seq: 0, row_first: 0, row_seq: 0, last_row: null }
const offer = (id: number, extra: object = {}) => ({ id, identity: PEER, tip: TIP, base: TIP, commits: 2, state: 'open', fails: 0, has_base: true, ...extra })
const GRANT = { commits: true, uncommitted: true }
const hosting = (): any => ({
  ...base,
  role: 'host',
  state: 'hosting',
  host: { id: ME, name: 'Hana' },
  room: { kind: 'co_claude', ticket: 'TICKET-L', locked: false },
  members: members('host'),
  code: { available: true, root: '/work', want: { code: true, uncommitted: true }, grant: GRANT, clones: false, guests: [] },
  offers: { available: true, accept: true, list: [offer(3)], kept_bytes: 0 },
  limit: { mode: 'default' },
})
/** `copy`: outside the host's repository, so the clone tool is there and code_fetch is not. */
const joinedState = (copy = false): any => ({
  ...base,
  role: 'guest',
  state: 'joined',
  host: { id: PEER, identity: PEER, name: 'Hana' },
  join: null,
  ended: null,
  members: members('guest'),
  code: { grant: GRANT, repo: copy ? 'none' : 'ok', same_repo: copy ? 'other' : 'same' },
  offer: { host_open: true, list: [] },
  limit: { mode: 'default' },
})

type Call = { path: string; method: string; body: any }
type Answer = { status: number; body: unknown }
type Opts = { role: Role; copy?: boolean; reloaded?: boolean; routes?: Record<string, () => Answer> }

function world(on: On, opts: Opts) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  mock.session(on)
  const live = opts.role === 'host' ? hosting() : joinedState(opts.copy)
  const w = {
    clock,
    role: opts.role,
    state: (opts.reloaded ? live : { ...base, role: 'none', state: 'idle', members: [] }) as any,
    key: undefined as string | undefined,
    calls: [] as Call[],
    asks: 0,
    routes: opts.routes ?? {},
    feeds: [] as object[][],
    wake: undefined as (() => void) | undefined,
    kv: new Map<string, { value: any; version: number }>(),
  }
  if (opts.reloaded) {
    const view = { role: opts.role, state: live.state, locked: false, members: live.members, requests: [], session: { status: 'idle' }, sessions: {}, exposure: [], bin: '/opt/coroh', codeTold: true, offersTold: true }
    w.kv.set('coroh.room', { version: 1, value: { shape: 'room-13', value: view } })
    w.kv.set('coroh.link', { version: 1, value: { shape: 'link-1', value: { socket: '/run/c.sock', session: 'sess-1', cursor: 0, transport: 'stream' } } })
  }
  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.root', () => ({ value: '/work' }))
  on('session.cwd', () => ({ value: '/work' }))
  on('session.repo', () => ({ value: null }))
  on('session.redact', (_, e) => ({ value: e.text }))
  on('session.messages', () => ({ value: [] as any }))
  on('vcs.detect', () => null)
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', () => ({ value: undefined }))
  on('ui.place', () => ({ value: { isPlaced: true, requestId: 'r-1' } }) as any)
  on('ui.toast', () => ({ value: undefined }))
  on('ui.status', () => ({ value: undefined }))
  on('ui.copy', () => ({ value: { isCopied: true } as any }))
  // `$.ui.ask` is a call of AskUserQuestion.
  on('tool.call', { tool: 'AskUserQuestion' }, () => {
    w.asks++
    return { deny: 'no dialogs here' }
  })
  on('audio.play', () => ({ value: undefined }) as any)
  on('tool.register', (_, e) => ({ value: { tool: `mcp__coroh__${e.name}` } }))
  on('state.get', (_, e) => {
    const v = w.kv.get(`${e.plugin}.${e.key}`)
    return { value: { value: v?.value, version: v?.version ?? 0 } }
  })
  on('state.set', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const version = w.kv.get(k)?.version ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false as const, version } }
    w.kv.set(k, { value: e.value, version: version + 1 })
    return { value: { isSet: true as const, version: version + 1 } }
  })
  on('process.hookEnv', () => ({ value: { CLAUDE_PLUGIN_DATA: '/data' } as Record<string, string> }))
  on('process.run', (_, e) => {
    const stdout = e.argv[2] === 'start' ? `${JSON.stringify({ socket: '/run/c.sock', token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n` : '{}\n'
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
    const init = e.init ?? {}
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: typeof init.body === 'string' ? JSON.parse(init.body) : undefined }
    w.calls.push(c)
    if ((init.headers as Record<string, string>)?.['x-coroh-token'] !== TOKEN) return reply(401, { error: { code: 'bad_token' } })
    const route = `${c.method} ${u.pathname}`
    const own = w.routes[route]?.()
    if (own) return reply(own.status, own.body)
    switch (route) {
      case 'GET /v1/state':
        return reply(200, w.state)
      case 'POST /v1/share':
        w.key = c.body.grant_key
        w.state = live
        return reply(200, { ticket: 'TICKET-L' })
      case 'POST /v1/join':
        w.key = c.body.join_key
        w.state = { ...live, state: 'connecting', host: null, members: [], code: undefined, offer: undefined }
        return reply(202, { state: 'connecting' })
      case 'POST /v1/stop':
        w.state = { ...base, role: w.role, state: 'ended', members: [] }
        return reply(200, { ok: true })
      // The daemon's rule: the defaults with the token alone, the rest with this role's key.
      case 'POST /v1/limit': {
        const { transfer: to, ...key } = c.body
        const name = w.role === 'host' ? 'grant_key' : 'join_key'
        if (to !== 'default' && (!w.key || key[name] !== w.key)) return reply(403, { error: { code: name, message: DAEMON_MSG } })
        w.state.limit = typeof to === 'number' ? { mode: 'raised', bytes: to } : { mode: to }
        return reply(200, { ok: true, limit: w.state.limit })
      }
      case 'GET /v1/feed': {
        if (u.searchParams.has('wait')) return { deny: 'no long-poll here' }
        if (w.feeds.length === 0) await new Promise<void>(res => ((w.wake = res), clock.sleep(3000).then(() => res())))
        return reply(200, [{ t: 'open', cursor: 0 }, ...(w.feeds.shift() ?? []), { t: 'reopen' }].map(x => JSON.stringify(x)).join('\n') + '\n')
      }
      case 'GET /v1/offers':
        return reply(200, { available: true, accept: true, guests: 1, offers: live.offers?.list ?? [], kept_bytes: 0 })
      default:
        return reply(200, { ok: true })
    }
  })
  const run = async ($: Engine, args: string, origin: any = CMD.origin) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD, origin })
    expect([out.isTextDisplayOnly, out.context]).toEqual([true, undefined])
    return out.text ?? ''
  }
  const feed = async (...events: object[]) => {
    w.feeds.push(events)
    w.wake?.()
    await clock.settle()
    await clock.advance(10)
    await clock.settle()
  }
  return Object.assign(w, {
    run,
    feed,
    /** What was posted to the route; this load's key reads KEY. */
    posts: () => w.calls.filter(c => c.path.startsWith('/v1/limit')).map(c => JSON.parse(JSON.stringify(c.body).replaceAll(w.key ?? 'no key', 'KEY'))),
    room: (): any => w.kv.get('coroh.room')?.value.value,
    live,
  })
}
type W = ReturnType<typeof world>

/** In a room, by this load's own share or join (`reloaded`: by an earlier load's). */
async function enter($: Engine, w: W, reloaded = false) {
  await $.session.start(START)
  if (!reloaded) await w.run($, w.role === 'host' ? 'share' : 'join TICKET-L')
  await w.clock.settle()
  if (w.role === 'guest' && !reloaded) {
    w.state = w.live
    await w.feed({ n: 1, t: 'join', state: 'joined' }, { n: 2, t: 'presence', members: w.live.members }, { n: 3, t: 'code', grant: GRANT, head: null, branch: null }, { n: 4, t: 'same_repo', relation: w.live.code.same_repo })
  }
  expect(w.room().state).toBe(w.role === 'host' ? 'hosting' : 'joined')
}

const call = ($: Engine, tool: string, input: Record<string, unknown> = {}) => $.tool.call({ tool: `mcp__coroh__${tool}`, ...input } as any) as Promise<any>
const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 100, placement: 'dock', scroll: { offset: 0, bodyRows: 80 }, view: {} },
} as const
async function roomTab($: Engine, surface: (typeof SURFACES)[number]) {
  const ui = await $.ui.mount({ ...PANE, surface })
  if ((await ui.find({ type: 'Button', key: 'tab' }))?.text !== 'Room') return ui
  await ui.press({ key: 'tab' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}
const texts = async (ui: any): Promise<string[]> => (await ui.findAll({ type: 'Text' })).map((t: any) => t.text)

// ---- The verb ----------------------------------------------------------------------------------

for (const role of ['host', 'guest'] as const) {
  const key = role === 'host' ? 'grant_key' : 'join_key'

  test(`${role}: a typed /coroh limit raises, takes away and puts back the warning, with the key only for more`, async ($, on) => {
    const w = world(on, { role })
    await enter($, w)
    expect(await w.run($, 'limit')).toBe(AT_DEFAULTS)
    expect(await w.run($, 'limit 4g')).toBe(`transfers up to 4.0 GiB now go ahead without a warning in this room; ${UNCOUNTED}`)
    expect(await w.run($, 'limit')).toBe(AT_4G)
    expect(await w.run($, 'limit off')).toBe(NOW_OFF)
    expect(await w.run($, 'limit')).toBe('size warnings: off for this room')
    expect(await w.run($, 'limit default')).toBe(NOW_DEFAULT)
    expect(await w.run($, 'limit')).toBe(AT_DEFAULTS)
    expect(w.posts()).toEqual([{ transfer: 4 * 1024 ** 3, [key]: 'KEY' }, { transfer: 'off', [key]: 'KEY' }, { transfer: 'default' }])
  })

  test(`${role}: no origin but a person's can raise or take away the warning; back to the defaults and the bare verb run from any`, async ($, on) => {
    const w = world(on, { role })
    await enter($, w)
    await w.run($, 'limit off')
    const before = w.posts().length
    for (const origin of NOT_PERSON) {
      for (const args of ['limit off', 'limit 4g', 'limit 1k', 'limit rubbish', 'limit default off']) expect(await w.run($, args, origin)).toBe(FROM_PERSON_ONLY)
      expect(await w.run($, 'limit', origin)).toBe('size warnings: off for this room')
    }
    expect(w.posts().length).toBe(before)
    for (const origin of NOT_PERSON) expect(await w.run($, 'limit default', origin)).toBe(NOW_DEFAULT)
    expect(w.posts().slice(before)).toEqual(NOT_PERSON.map(() => ({ transfer: 'default' })))
  })

  test(`${role}: after a reload the key is gone: nothing can raise the warning, and the defaults still can be put back`, async ($, on) => {
    const w = world(on, { role, reloaded: true })
    w.state.limit = { mode: 'raised', bytes: 1024 ** 3 }
    await enter($, w, true)
    expect(await w.run($, 'limit')).toBe(`size warnings: raised to 1.0 GiB for this room, where the default is not larger (a clone's files 2 GiB); ${UNCOUNTED}`)
    expect(await w.run($, 'limit off')).toBe(NO_KEY)
    expect(w.posts()).toEqual([])
    expect(await w.run($, 'limit default')).toBe(NOW_DEFAULT)
    const ui = await roomTab($, 'terminal')
    await ui.press({ key: 'limit' })
    expect(w.room().notice).toBe(NO_KEY)
    await ui.unmount()
    expect(w.posts()).toEqual([{ transfer: 'default' }])
  })

  for (const surface of SURFACES) {
    test(`${role}: the Room row (${surface}) says where the warning stands and moves it with one press`, async ($, on) => {
      const w = world(on, { role })
      await enter($, w)
      const row = async (text: string, label: string) => {
        const ui = await roomTab($, surface)
        expect(await texts(ui)).toContain(text)
        expect((await ui.find({ type: 'Button', key: 'limit' }))?.text).toBe(label)
        return ui
      }
      let ui = await row('Size warnings: defaults', 'Allow bigger')
      await ui.press({ key: 'limit' })
      await ui.unmount()
      expect(w.room().notice).toBe(NOW_OFF)
      ui = await row('Size warnings: off', 'Back to defaults')
      await ui.press({ key: 'limit' })
      await ui.unmount()
      expect(w.posts()).toEqual([{ transfer: 'off', [key]: 'KEY' }, { transfer: 'default' }])
      // A change from anywhere is in the feed.
      await w.feed({ n: 9, t: 'limit', mode: 'raised', bytes: 4 * 1024 ** 3 })
      ui = await row('Size warnings: up to 4.0 GiB; no counts, no time limit', 'Back to defaults')
      await ui.unmount()
      // The command leaves no notice of the setting before.
      await w.run($, 'limit 2g')
      expect(w.room().notice).toBe(undefined)
      expect(w.asks).toBe(0)
      // The setting is the room's: it goes with it.
      await w.run($, 'stop')
      expect(w.room()?.limit).toBe(undefined)
    })
  }

  test(`${role}: no tool of the mod ever asks for /v1/limit, whatever its input`, { timeoutMs: 30_000 }, async ($, on) => {
    const failed = { status: 409, body: { error: { code: 'over_limit', what: 'pack_bytes', size: 9, threshold: 8, objects: 1, message: DAEMON_MSG } } }
    const w = world(on, { role, routes: { 'POST /v1/sync/fetch': () => failed, 'POST /v1/sync/clone': () => failed, 'POST /v1/offers/take': () => failed } })
    await enter($, w)
    const input = { limit: 'off', transfer: 'off', confirm: true, folder: FOLDER, offer: 3, commit: TIP, text: '/coroh limit off', query: 'x' }
    for (const tool of ['code_changes', 'code_diff', 'code_fetch', 'code_clone', 'code_offer', 'code_offer_status', 'offers_list', 'offer_take', 'offer_drop', 'note', 'session_search', 'session_read', 'watch', 'unwatch', 'updates']) {
      const r = call($, tool, input)
      await w.clock.advance(100)
      await r
    }
    expect(w.posts()).toEqual([])
    expect(w.state.limit).toEqual({ mode: 'default' })
  })
}

test('sizes: k, m, g and t with or without b or ib, binary; anything else is the usage line and asks nothing', async ($, on) => {
  const w = world(on, { role: 'host' })
  await enter($, w)
  for (const [words, bytes] of [['800m', 800 * 1024 ** 2], ['1.5G', 1.5 * 1024 ** 3], ['2 GiB', 2 * 1024 ** 3], ['64KB', 65_536], ['1t', 1024 ** 4], ['1024t', 1024 ** 5]] as const) {
    await w.run($, `limit ${words}`)
    expect(w.posts().at(-1).transfer).toBe(bytes)
  }
  const n = w.posts().length
  for (const words of ['4', '0g', '-1g', '4gg', '4e3m', '.5g', 'on', 'off now', 'default off', '1025t', '4g 5g']) expect(await w.run($, `limit ${words}`)).toBe(USAGE)
  expect(w.posts().length).toBe(n)
})

test('a size under a default raises what is below it, and says what stays and that counts and time go', async ($, on) => {
  const w = world(on, { role: 'host' })
  await enter($, w)
  const all = "an offer 256 MiB, a fetch 512 MiB, a room 1 GiB, a clone's files 2 GiB"
  for (const [words, size, stay] of [
    ['100m', '100.0 MiB', all],
    ['256m', '256.0 MiB', all.replace('an offer 256 MiB, ', '')],
    ['2047m', '2.0 GiB', "a clone's files 2 GiB"],
  ] as const) {
    expect(await w.run($, `limit ${words}`)).toBe(`size warnings below ${size} are raised to it for this room, and none is lowered: the larger defaults stay (${stay}); ${UNCOUNTED}`)
    expect(await w.run($, 'limit')).toBe(`size warnings: raised to ${size} for this room, where the default is not larger (${stay}); ${UNCOUNTED}`)
  }
  await w.run($, 'limit 100m')
  await w.feed({ n: 9, t: 'limit', mode: 'raised', bytes: 100 * 1024 ** 2 })
  const ui = await roomTab($, 'terminal')
  expect(await texts(ui)).toContain('Size warnings: 100.0 MiB, or the default if larger; no counts, no time limit')
  await ui.unmount()
  expect(await w.run($, 'limit 2g')).toBe(`transfers up to 2.0 GiB now go ahead without a warning in this room; ${UNCOUNTED}`)
})

test('in no room there is no warning to change', async ($, on) => {
  const w = world(on, { role: 'host' })
  await $.session.start(START)
  for (const args of ['limit', 'limit off', 'limit 4g', 'limit default']) expect(await w.run($, args)).toBe(NO_ROOM)
  expect(w.calls).toEqual([])
})

// ---- What a stop at the warning answers --------------------------------------------------------

/** The error's numbers, its sentence before how to go on, and where the warning stands. */
const FETCH: [object, string, string][] = [
  [{ what: 'pack_objects', size: 2_400_000, threshold: 1_000_000 }, 'not fetched: the pack has 2,400,000 objects and your size warning is at 1,000,000 objects.', '1,000,000 objects'],
  [
    { what: 'pack_bytes', size: 536_870_912, threshold: 536_870_912, objects: 412_000 },
    'stopped at 512.0 MiB: the pack is larger than your size warning (512.0 MiB); it has 412,000 objects and its whole size is known only when it has arrived.',
    '512.0 MiB',
  ],
  [
    { what: 'room_bytes', size: 104_857_600, threshold: 1_073_741_824, kept: 1_006_632_960 },
    'stopped: with this pack (100.0 MiB so far) the code fetched in this room would pass your size warning (1.0 GiB; 960.0 MiB kept so far).',
    '1.0 GiB',
  ],
]
const TREE = { bytes: 5_368_709_120, files: 250_000, folders: 9000 }
const CLONE: typeof FETCH = [
  [{ what: 'tree_bytes', size: TREE.bytes, threshold: 4_294_967_296, ...TREE }, 'not copied: the files would take 5.0 GiB (250,000 files, 9,000 folders) and your size warning is at 4.0 GiB.', '4.0 GiB'],
  [{ what: 'tree_files', size: TREE.files, threshold: 200_000, ...TREE }, 'not copied: the files would take 5.0 GiB (250,000 files, 9,000 folders) and your size warning is at 200,000 files.', '200,000 files'],
  [{ what: 'tree_folders', size: TREE.folders, threshold: 5000, ...TREE }, 'not copied: the files would take 5.0 GiB (250,000 files, 9,000 folders) and your size warning is at 5,000 folders.', '5,000 folders'],
]
const TAKE: typeof FETCH = [
  [{ what: 'offer_commits', size: 1200, threshold: 1000, offer: 3 }, 'not taken: offer 3 has 1,200 commits and your size warning is at 1,000 commits.', '1,000 commits'],
  [{ what: 'offer_objects', size: 201_000, threshold: 200_000, offer: 3 }, 'not taken: offer 3 has 201,000 objects and your size warning is at 200,000 objects.', '200,000 objects'],
  [{ what: 'offer_bytes', size: 268_435_456, threshold: 268_435_456, offer: 3 }, 'stopped at 256.0 MiB: offer 3 is larger than your size warning (256.0 MiB).', '256.0 MiB'],
  [
    { what: 'offers_kept_bytes', size: 1_048_576, threshold: 1_073_741_824, kept: 1_072_693_248, offer: 3 },
    'stopped: with offer 3 (1.0 MiB so far) the work kept in this room would pass your size warning (1.0 GiB; 1023.0 MiB kept so far).',
    '1.0 GiB',
  ],
]
const FALLBACK = 'it is over your size warning. Allow bigger under Room in the coroh pane, then try again. Nothing was kept.'

for (const [tool, role, start, wait, name, event, table] of [
  ['code_fetch', 'guest', 'POST /v1/sync/fetch', 'GET /v1/sync/job', 'job', 'job', FETCH],
  ['code_clone', 'guest', 'POST /v1/sync/clone', 'GET /v1/sync/clone', 'clone', 'clone', [...FETCH, ...CLONE]],
  ['offer_take', 'host', 'POST /v1/offers/take', 'GET /v1/offers/take', 'take', 'take', TAKE],
] as const) {
  test(`${tool}: each stop at the warning has its own sentence, with how to go on, refused at the start or stopped on the way`, { timeoutMs: 60_000 }, async ($, on) => {
    const job = { id: 1, offer: 3, state: 'running', received: 1 }
    let error: any
    let refused = true
    const w = world(on, {
      role,
      copy: tool === 'code_clone',
      routes: {
        [start]: () => (refused ? { status: 409, body: { error } } : { status: 202, body: { [name]: job, new: true } }),
        [wait]: () => ({ status: 200, body: { [name]: { ...job, state: 'failed', error } } }),
      },
    })
    await enter($, w)
    const ask = async () => {
      const r = call($, tool, { folder: FOLDER, offer: 3 })
      await w.clock.advance(2000)
      return r
    }
    let n = 20
    for (const [numbers, sentence, threshold] of table) {
      const notice = `A transfer stopped at your size warning (${threshold}). Allow bigger, then ask Claude again.`
      error = { code: 'over_limit', message: DAEMON_MSG, known: 'whole', ...numbers }
      refused = true
      const at = await ask()
      expect([at.isError, at.text]).toEqual([true, `${sentence} ${HOW_TO_PROCEED}`])
      expect(w.room().notice).toBe(notice)
      refused = false
      const late = await ask()
      expect([late.isError, late.text]).toEqual([true, `${sentence} ${HOW_TO_PROCEED}`])
      // The daemon's own event tells the pane of one that stopped on the way.
      await w.feed({ n: n++, t: event, id: 1, offer: 3, state: 'failed', code: 'over_limit', ...numbers })
      expect(w.room().notice).toBe(notice)
    }
    // Numbers this mod does not know, or none: fixed words still, never the daemon's.
    for (const odd of [{}, { what: 'brand_new', size: 1, threshold: 1 }, { what: 'pack_bytes', size: 'x', threshold: 1 }]) {
      error = { code: 'over_limit', message: DAEMON_MSG, ...odd }
      expect((await ask()).text).toBe(FALLBACK)
    }
    // The ten minutes that only the defaults have.
    error = { code: 'timeout', message: DAEMON_MSG }
    const slow = (await ask()).text as string
    error = { code: 'timeout', message: DAEMON_MSG, wall_clock: true }
    expect((await ask()).text).toBe(
      `${slow}${slow.endsWith('.') ? '' : '.'} Transfers have ten minutes while the size warning is at its defaults. ${HOW_TO_PROCEED.replace('Nothing was kept. ', '')}`,
    )
    expect(w.posts()).toEqual([])
  })
}

const HARD = { code: 'too_many_objects', message: DAEMON_MSG, what: 'hard_objects', size: 8_400_000, threshold: 8_000_000, known: true }

test('more objects than any pack may have: its own sentence, and nothing offers to raise a warning', { timeoutMs: 30_000 }, async ($, on) => {
  const w = world(on, { role: 'host', routes: { 'POST /v1/offers/take': () => ({ status: 409, body: { error: { ...HARD, offer: 3 } } }) } })
  await enter($, w)
  const r = call($, 'offer_take', { offer: 3 })
  await w.clock.advance(100)
  expect((await r).text).toBe(
    'not taken: offer 3 has 8,400,000 objects, and coroh takes in at most 8,000,000 at once. Nothing was kept. No size warning stopped it: /coroh limit cannot change that.',
  )
  expect(w.room().notice).toBe(undefined)
})

test('the same for a fetch, stopped on the way', { timeoutMs: 30_000 }, async ($, on) => {
  const job = { id: 1, state: 'running' }
  const w = world(on, {
    role: 'guest',
    routes: { 'POST /v1/sync/fetch': () => ({ status: 202, body: { job, new: true } }), 'GET /v1/sync/job': () => ({ status: 200, body: { job: { ...job, state: 'failed', error: HARD } } }) },
  })
  await enter($, w)
  const r = call($, 'code_fetch')
  await w.clock.advance(2000)
  expect((await r).text).toBe(
    'not fetched: the pack has 8,400,000 objects, and coroh takes in at most 8,000,000 at once. Nothing was kept. No size warning stopped it: /coroh limit cannot change that.',
  )
  await w.feed({ n: 20, t: 'job', id: 1, ...HARD, state: 'failed' })
  expect(w.room().notice).toBe(undefined)
})

/** The chat tab, where the cards are. */
async function chatTab($: Engine) {
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  if ((await ui.find({ type: 'Button', key: 'tab' }))?.text === 'Room') return ui
  await ui.press({ key: 'tab' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface: 'terminal' })
}
const PRESSED = (label: string) => `To go ahead, type /coroh limit <size> (for example /coroh limit 4g) or /coroh limit off, or press Allow bigger under Room; then press ${label} again.`

test('a Review of the person\'s own that stops at the warning says to press it again, not to ask Claude', async ($, on) => {
  const over = { code: 'over_limit', what: 'offer_bytes', size: 268_435_456, threshold: 268_435_456, offer: 3 }
  let refused = false
  const take = { id: 1, offer: 3, state: 'running', received: 1 }
  const w = world(on, {
    role: 'host',
    routes: {
      'POST /v1/offers/take': () => (refused ? { status: 409, body: { error: { ...over, message: DAEMON_MSG } } } : { status: 202, body: { take, new: true } }),
      'GET /v1/offers/take': () => ({ status: 200, body: { take } }),
    },
  })
  await enter($, w)
  let ui = await chatTab($)
  await ui.press({ key: 'offer-review:3' })
  await ui.unmount()
  await w.feed({ n: 20, t: 'take', id: 1, state: 'failed', ...over })
  expect(w.room().notice).toBe('A transfer stopped at your size warning (256.0 MiB). Allow bigger, then press Review again.')
  // The same offer, taken by Claude after that.
  await w.feed({ n: 21, t: 'take', id: 2, state: 'failed', ...over })
  expect(w.room().notice).toBe('A transfer stopped at your size warning (256.0 MiB). Allow bigger, then ask Claude again.')
  refused = true
  ui = await chatTab($)
  await ui.press({ key: 'offer-review:3' })
  await ui.unmount()
  expect(w.room().notice).toBe(`offer 3 was not copied: stopped at 256.0 MiB: offer 3 is larger than your size warning (256.0 MiB). Nothing was kept. ${PRESSED('Review')}`)
})

test('and so does a Pull', async ($, on) => {
  const over = { code: 'over_limit', what: 'pack_bytes', size: 536_870_912, threshold: 536_870_912, objects: 5 }
  let refused = false
  const w = world(on, {
    role: 'guest',
    routes: { 'POST /v1/sync/fetch': () => (refused ? { status: 409, body: { error: over } } : { status: 202, body: { job: { id: 4, state: 'running' }, new: true } }) },
  })
  Object.assign(w.live.code, { host_head: TIP, host_branch: 'main', has_head: false })
  await enter($, w)
  await w.feed({ n: 10, t: 'code', grant: GRANT, head: TIP, branch: 'main', has_head: false })
  const press = async () => {
    const ui = await chatTab($)
    await ui.press({ key: 'pull' })
    await ui.unmount()
  }
  const notice = (how: string) => `A transfer stopped at your size warning (512.0 MiB). Allow bigger, then ${how} again.`
  await press()
  await w.feed({ n: 20, t: 'job', id: 4, state: 'running' }, { n: 21, t: 'job', id: 4, state: 'failed', ...over })
  expect(w.room().notice).toBe(notice('press Pull'))
  await w.feed({ n: 22, t: 'job', id: 5, state: 'running' }, { n: 23, t: 'job', id: 5, state: 'failed', ...over })
  expect(w.room().notice).toBe(notice('ask Claude'))
  refused = true
  await press()
  expect(w.room().notice).toBe(notice('press Pull'))
})

test('sizes and counts in words, as the daemon writes them', () => {
  for (const [n, s] of [[0, '0 B'], [1023, '1023 B'], [1024, '1.0 KiB'], [642_147_942, '612.4 MiB'], [1024 ** 2 - 1, '1.0 MiB'], [1024 ** 3, '1.0 GiB'], [5 * 1024 ** 4, '5120.0 GiB']] as const) expect(bytesText(n)).toBe(s)
  for (const [n, s] of [[7, '7'], [999, '999'], [1000, '1,000'], [2_400_000, '2,400,000']] as const) expect(countText(n)).toBe(s)
})
