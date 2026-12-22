import { expect, mock, test } from 'claude-code/testing'

// `code_clone` (hooks/clone.ts): the guest whose folder is not the host's
// repository. A stand-in guest daemon answers POST /v1/sync/clone and
// GET /v1/sync/clone?wait=15. The tool is the guest's own Claude's, in one
// call: it posts the folder it was given with the join's key, waits, and
// answers a fixed sentence plus this machine's own values. No step is a
// person's, no process runs, `vcs` is not touched and the session stays.
// Cloning has no command.

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const START = { cwd: '/nowhere/in/particular', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = '9c'.repeat(32)
const ME = 'aa'.repeat(32)
const HOST_ID = 'bb'.repeat(32)
const ROOM8 = 'bbbbbbbb'
const HOST = 'MARKER-HOSTNAME-C1'
const TICKET = 'corohTICKETGUEST0x1'
const BIN = '/opt/coroh'
const DATA = '/data/coroh'
const TIP = 'c0ffee'.repeat(6) + 'c0ff'
const DAEMON_MSG = 'MARKER-DAEMON-MESSAGE-C2'
const FOLDER = '/work/hosts-code'
const TOOL = 'mcp__coroh__code_clone'

// The fixed texts (clone.ts), spelled out so a change is seen here.
const ENDED = 'the shared session has ended'
const NO_DATA = 'coroh could not find its data folder. Nothing was made.'
const FAILED = 'the copy could not be made just now; try again'
const STILL = 'still copying: 1.2 KiB received so far, 42 objects in all; call mcp__coroh__code_clone again with the same folder to see how it stands'
const STILL_UNCOUNTED = 'still copying; call mcp__coroh__code_clone again with the same folder to see how it stands'
const done = (p: string, files: string) =>
  `copied the host's repository to ${p}: ${files} at ${TIP.slice(0, 7)}, on branch coroh/${ROOM8}. ` +
  "Make worktrees of it with git as you need; mcp__coroh__code_fetch brings the host's later commits." +
  ` (612.4 MiB fetched, ${files}, 3.1 GiB on disk)`
const exists = (p: string) =>
  `a copy of this session's repository is already at ${p} (${TIP.slice(0, 7)}); mcp__coroh__code_fetch brings the host's later commits.`

/** The sentence of each daemon code. */
const SENTENCES: [string, string][] = [
  ['join_key', 'this session was reloaded since it joined, so it can no longer ask for a copy; leave and join again. Nothing was made.'],
  ['rejoin', 'the host let this join in without asking its person, so it can not ask for a copy; leave and join again. Nothing was made.'],
  ['wrong_state', 'not in the room. Nothing was made.'],
  ['not_granted', 'the host is not sharing its commits. Nothing was made.'],
  ['clone_running', 'a copy into another folder is still being made; wait for it. Nothing was made.'],
  ['fetch_running', 'a fetch from the host is running; call this again when it has finished. Nothing was made.'],
  ['same_repo', "this session's folder already is the host's repository; use mcp__coroh__code_fetch. Nothing was made."],
  ['not_allowed', 'the host has not allowed full clones of this repository. Tell your user to ask the host to tick "allow full clones" in their coroh pane, then call this again. Nothing was made.'],
  ['bad_folder', 'give folder as an absolute path with no . or .. part. Nothing was made.'],
  ['no_parent', "that folder's parent does not exist or is not a real folder; choose a place whose parent exists. Nothing was made."],
  ['in_repo', 'that folder is inside a git repository; choose a folder outside any repository. Nothing was made.'],
  ['other_disk', "that folder is on a different disk from coroh's own data, so a copy cannot be moved into it; choose a folder under your home folder. Nothing was made."],
  ['not_empty', 'that folder exists and is not empty; choose a new or empty folder. Nothing was made.'],
  ['clone_place', "coroh's data folder is inside a git repository or is not a plain folder. Nothing was made."],
  ['clone_busy', 'another coroh is making a copy for this room. Nothing was made.'],
  ['over_limit', 'it is over your size warning. Allow bigger under Room in the coroh pane, then try again. Nothing was kept.'],
  ['too_many_objects', 'it has more objects than the 8,000,000 coroh takes in at once, which /coroh limit cannot change. Nothing was kept.'],
  ['busy', 'the host is busy; try again shortly. Nothing was made.'],
  ['unavailable', "the host's repository can't share its commits right now. Nothing was made."],
  ['collision', "the host's code has file names this file system cannot tell apart. Nothing was made."],
  ['revoked', 'the host stopped allowing full clones while the copy was being made. Nothing was made.'],
  ['timeout', 'the link to the host was too slow, or the copy took too long. Nothing was made.'],
  ['connection', 'the connection to the host failed during the copy. Nothing was made.'],
  ['bad_answer', "the host sent an answer outside the protocol's bounds. Nothing was made."],
  ['bad_pack', "the host sent a pack that failed coroh's checks. Nothing was made."],
  ['low_disk', 'there is not enough free disk space for the copy. Nothing was made.'],
  ['cancelled', 'the copy was cancelled. Nothing was made.'],
  ['ended', 'the room ended during the copy. Nothing was made.'],
  ['local', 'the copy failed on this machine (its folder or disk). Nothing was made.'],
]

const STATE = {
  base: { role: 'guest', me: ME, cursor: 0, members: [], requests: [], exposure: [], session: { status: 'idle' }, chat_seq: 0, row_first: 0, row_seq: 0, last_row: null },
  connecting(): any {
    return { ...this.base, state: 'connecting', host: null, join: null, ended: null }
  },
  pending(): any {
    return { ...this.base, state: 'pending', host: null, join: { code: 'J7DK', host_name: HOST }, ended: null }
  },
  joined(code: any = { grant: { commits: true, uncommitted: false }, repo: 'none', same_repo: 'other' }, hostId = HOST_ID): any {
    return {
      ...this.base,
      state: 'joined',
      host: { id: hostId, identity: hostId, name: HOST },
      join: null,
      ended: null,
      can_open_ports: true,
      code,
      members: [
        { peer: hostId, identity: hostId, kind: 'person', name: HOST, role: 'host' },
        { peer: ME, identity: ME, kind: 'person', name: 'Gus', role: 'guest' },
      ],
    }
  },
}

/** A clone job as the daemon's JSON shows it. */
function job(state: 'running' | 'done' | 'failed', extra: Record<string, unknown> = {}): any {
  return {
    id: 7,
    state,
    phase: state === 'running' ? 'receiving' : 'finished',
    received: 1234,
    path: FOLDER,
    ...(state === 'done' ? { tip: TIP, objects: 42, files: 9, bytes: 642_147_942, disk_bytes: 3_328_599_655 } : {}),
    ...extra,
  }
}

type Call = { path: string; method: string; body: any; timeoutMs: number | undefined }
type Answer = { status: number; body: unknown } | 'deny'
type Route = (c: Call) => Answer

type Opts = {
  /** $.state values a reload kept (raw, shape-wrapped). */
  kept?: Record<string, unknown>
  /** The daemon's /v1/state before anything (absent: idle). */
  state?: any
}

function world($: Engine, on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: BIN })
  mock.session(on)
  const w = {
    clock,
    /** CLAUDE_PLUGIN_DATA (absent: none). */
    dataDir: DATA as string | undefined,
    d: { state: opts.state ?? ({ role: 'none', state: 'idle', cursor: 0, members: [], requests: [], exposure: [] } as any), feeds: [] as object[][] },
    /** Wakes a feed request parked on an empty queue (`feedLater`). */
    wake: undefined as (() => void) | undefined,
    /** The clone routes. */
    post: (() => ({ status: 202, body: { clone: job('running'), new: true } })) as Route,
    wait: (() => ({ status: 200, body: { clone: job('done') } })) as Route,
    calls: [] as Call[],
    runs: [] as string[][],
    regs: [] as any[],
    vcs: [] as string[],
    copies: [] as string[],
    logs: [] as string[],
    status: [] as (string | undefined)[],
    writes: [] as { key: string; value: unknown }[],
    answers: [] as string[],
    kv: new Map<string, { value: unknown; version: number }>(),
    store: new Map<string, unknown>([['trusted_bins', [BIN]]]),
  }
  for (const [k, v] of Object.entries(opts.kept ?? {})) w.kv.set(k, { value: v, version: 1 })
  on('store.get', (_, e) => ({ value: w.store.get(e.key) }))
  on('store.set', (_, e) => {
    w.store.set(e.key, e.value)
    return { value: undefined }
  })
  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.cwd', () => ({ value: START.cwd }))
  // A session with no folder of its own: no repository.
  on('session.repo', () => ({ value: null }))
  on('session.messages', () => ({ value: [] as any }))
  on('vcs.detect', (_, e) => {
    w.vcs.push(`detect ${e.path}`)
    return null
  })
  on('vcs.isolate', (_, e) => {
    w.vcs.push(`isolate ${e.name}`)
    return { deny: 'not here' }
  })
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', () => ({ value: undefined }))
  on('ui.status', (_, e) => {
    w.status.push(e.text)
    return { value: undefined }
  })
  on('ui.copy', (_, e) => {
    w.copies.push(e.text)
    return { value: { isCopied: true } as any }
  })
  on('ui.log', (_, e) => {
    w.logs.push(e.text)
    return { value: undefined }
  })
  on('tool.register', (_, e) => {
    w.regs.push(e)
    return { value: { tool: `mcp__coroh__${e.name}` } }
  })
  on('state.get', (_, e) => {
    const v = w.kv.get(`${e.plugin}.${e.key}`)
    return { value: { value: v?.value, version: v?.version ?? 0 } }
  })
  on('state.set', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const version = w.kv.get(k)?.version ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false as const, version } }
    w.kv.set(k, { value: e.value, version: version + 1 })
    w.writes.push({ key: k, value: e.value })
    return { value: { isSet: true as const, version: version + 1 } }
  })
  on('process.hookEnv', () => ({ value: { ...(w.dataDir ? { CLAUDE_PLUGIN_DATA: w.dataDir } : {}) } as Record<string, string> }))
  const ran = (stdout: string) => ({ value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any })
  on('process.run', (_, e) => {
    const [, a1, a2] = e.argv
    w.runs.push([...e.argv])
    if (a1 === 'daemon' && a2 === 'start') return ran(`${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n`)
    return ran('{}\n')
  })
  on('fs.list', () => ({ deny: 'no such folder' }))
  on('fs.exists', () => ({ value: false }))
  on('process.spawn', async function* () {
    await clock.sleep(10_000_000)
    return { value: { code: 0, signal: null } }
  })
  const reply = (status: number, body: unknown) => ({
    value: { status, ok: status >= 200 && status < 300, headers: {}, text: typeof body === 'string' ? body : JSON.stringify(body) },
  })
  const answer = (a: Answer) => (a === 'deny' ? { deny: 'no answer' } : reply(a.status, a.body))
  on('http.fetch', async (_, e) => {
    const u = new URL(e.url)
    const init = e.init ?? {}
    const raw = typeof init.body === 'string' ? init.body : ''
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: raw ? JSON.parse(raw) : undefined, timeoutMs: init.timeoutMs }
    w.calls.push(c)
    if ((init.headers as Record<string, string>)?.['x-coroh-token'] !== TOKEN) return reply(401, { error: { code: 'bad_token' } })
    switch (`${c.method} ${u.pathname}`) {
      case 'GET /v1/state':
        return reply(200, w.d.state)
      case 'POST /v1/join':
        w.d.state = STATE.connecting()
        return reply(202, { state: 'connecting' })
      case 'POST /v1/stop':
        return reply(200, { ok: true })
      case 'GET /v1/feed': {
        if (u.searchParams.has('wait')) return { deny: 'no long-poll here' }
        // An empty queue parks the stream until `feedLater` has more (so a
        // clock advance does not spin the feed loop's backoff).
        if (w.d.feeds.length === 0) await Promise.race([clock.sleep(10_000_000), new Promise<void>(r => (w.wake = r))])
        const events = w.d.feeds.shift()
        if (!events) return { deny: 'no more feed' }
        return reply(200, [{ t: 'open', cursor: 0 }, ...events, { t: 'reopen' }].map(x => JSON.stringify(x)).join('\n') + '\n')
      }
      case 'GET /v1/chat':
        return reply(200, { entries: [], first: 0, last: 0 })
      case 'GET /v1/rows':
        return reply(200, { rows: [], first: 0, last: 0 })
      case 'POST /v1/sync/clone':
        return answer(w.post(c))
      case 'GET /v1/sync/clone':
        return answer(w.wait(c))
      default:
        return reply(200, { ok: true })
    }
  })
  const run = async (args: string, origin: any = CMD.origin) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD, origin })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    w.answers.push(out.text ?? '')
    return out.text ?? ''
  }
  const room = (): any => (w.kv.get('coroh.room')?.value as any)?.value
  const toolrows = (): any[] => (w.kv.get('coroh.toolrows')?.value as any)?.value ?? []
  /** Every call to a clone route, in order. */
  const cloneCalls = () => w.calls.filter(c => c.path.startsWith('/v1/sync/clone'))
  /** The key of the latest join. */
  const joinKey = (): string => w.calls.filter(c => c.path === '/v1/join').at(-1)?.body?.join_key
  return Object.assign(w, { run, room, toolrows, cloneCalls, joinKey })
}

type W = ReturnType<typeof world>

const joinEvents = () => [
  { n: 1, t: 'join', state: 'pending', code: 'J7DK', host_name: HOST },
  { n: 2, t: 'presence', members: STATE.joined().members },
  { n: 3, t: 'join', state: 'joined' },
]

/** /coroh join, then let in. */
async function joined($: Engine, w: W, state: any = STATE.joined()) {
  await $.session.start(START)
  w.d.feeds.push(joinEvents())
  expect(await w.run(`join ${TICKET}`)).toBe("Asking to join. Read the code in the coroh pane to the host. Once you are in, everyone there sees your prompts and your Claude's notes and replies, your Claude can read the session and the host's code, and each Claude is told when both change the same file.")
  w.d.state = state
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
  const { grant, same_repo } = state.code
  await feedLater(w, [{ n: 4, t: 'code', grant, head: null, branch: null }, ...(same_repo ? [{ n: 5, t: 'same_repo', relation: same_repo }] : [])])
  expect(/^[0-9a-f]{64}$/.test(w.joinKey())).toBe(true)
}

/** The next feed answer delivers `events`, after the loop's backoff. */
async function feedLater(w: W, events: object[]) {
  w.d.feeds.push(events)
  const wake = w.wake
  w.wake = undefined
  wake?.()
  await w.clock.advance(600)
  await w.clock.settle()
}

const call = ($: Engine, input: Record<string, unknown> = { folder: FOLDER }) => $.tool.call({ tool: TOOL, ...input } as any) as Promise<any>
const registered = (w: W) => w.regs.map(r => r.name)

// ---- 1. When it is there -------------------------------------------------------------------

test('code_clone is registered for a guest outside the repository while commits are shared, whether or not clones are allowed', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  expect(registered(w)).toContain('code_clone')
  expect(registered(w)).not.toContain('code_fetch')
  const reg = w.regs.find(r => r.name === 'code_clone')
  expect(reg.inputSchema.required).toEqual(['folder'])
  expect(reg.isReadOnly).toBe(undefined)
  expect(JSON.stringify(reg).includes(HOST)).toBe(false)
  // Nothing of a clone was asked before the call.
  expect(w.cloneCalls()).toEqual([])
})

for (const [what, code] of [
  ['in the host\'s repository', { grant: { commits: true, uncommitted: false }, repo: 'ok', same_repo: 'same' }],
  ['of a host that shares no commits', { grant: { commits: false, uncommitted: false }, repo: 'none', same_repo: null }],
  ['the host has not answered yet', { grant: { commits: true, uncommitted: false }, repo: 'none', same_repo: null }],
] as const) {
  test(`no code_clone for a guest ${what}`, async ($, on) => {
    const w = world($, on)
    await joined($, w, STATE.joined(code))
    expect(registered(w)).not.toContain('code_clone')
  })
}

test('a finished clone brings code_fetch', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.d.state = STATE.joined({ grant: { commits: true, uncommitted: false }, repo: 'none', same_repo: 'copy', clone: job('running') })
  await feedLater(w, [{ n: 6, t: 'clone', id: 7, state: 'running', path: FOLDER }])
  expect(w.room().guestCode.cloning).toBe(true)
  expect(registered(w)).not.toContain('code_fetch')
  w.d.state = STATE.joined({ grant: { commits: true, uncommitted: false }, repo: 'none', same_repo: 'copy', copy: { path: FOLDER, tip: TIP } })
  await feedLater(w, [{ n: 7, t: 'clone', id: 7, state: 'done', path: FOLDER, tip: TIP, files: 9 }])
  expect(w.room().guestCode.cloning).toBe(undefined)
  expect(w.room().guestCode.copy).toEqual({ tip: TIP })
  expect(registered(w)).toContain('code_fetch')
  // Its folder is never kept.
  for (const x of w.writes) expect(JSON.stringify(x).includes(FOLDER)).toBe(false)
})

// ---- 2. The call ---------------------------------------------------------------------------

test('one call posts the folder, the data folder and the join key, waits, and answers only own values', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const waits = [job('running'), job('running'), job('done')]
  w.wait = () => ({ status: 200, body: { clone: waits.shift() } })
  const p = call($)
  await w.clock.advance(3000)
  expect((await p).result).toBe(done(FOLDER, '9 files'))
  expect(w.toolrows()).toMatchObject([{ kind: 'clone', name: HOST }])
  expect(w.cloneCalls().map(c => `${c.method} ${c.path}`)).toEqual([
    'POST /v1/sync/clone',
    'GET /v1/sync/clone?wait=15',
    'GET /v1/sync/clone?wait=15',
    'GET /v1/sync/clone?wait=15',
  ])
  expect(w.cloneCalls()[0]!.body).toEqual({ folder: FOLDER, data_dir: DATA, join_key: w.joinKey() })
  w.wait = () => ({ status: 200, body: { clone: job('done', { files: 1 }) } })
  expect((await call($)).result).toBe(done(FOLDER, '1 file'))
})

test('a copy there already is named with its commit, and nothing is waited for', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.post = () => ({ status: 200, body: { exists: true, path: FOLDER, tip: TIP } })
  expect((await call($)).result).toBe(exists(FOLDER))
  expect(w.cloneCalls().length).toBe(1)
})

test('a copy still being made after ten minutes answers so, not as an error', { timeoutMs: 60_000 }, async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const [objects, answer] of [[42, STILL], [null, STILL_UNCOUNTED]] as const) {
    w.wait = () => ({ status: 200, body: { clone: job('running', { objects }) } })
    const p = call($)
    await w.clock.advance(601_000)
    expect((await p).result).toBe(answer)
  }
})

test('each daemon code answers its own sentence as the call\'s error, at the post and from the job; the daemon\'s message never shows', { timeoutMs: 60_000 }, async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const [code, sentence] of SENTENCES) {
    w.post = () => ({ status: 409, body: { error: { code, message: DAEMON_MSG } } })
    expect((await call($)).text).toBe(sentence)
    w.post = () => ({ status: 202, body: { clone: job('running'), new: true } })
    w.wait = () => ({ status: 200, body: { clone: job('failed', { error: { code, message: DAEMON_MSG } }) } })
    expect((await call($)).text).toBe(sentence)
  }
  for (const code of ['MARKER-C5 odd', 'toString', undefined]) {
    w.post = () => ({ status: 409, body: { error: { code, message: DAEMON_MSG } } })
    expect((await call($)).text).toBe(FAILED)
  }
})

test('answers with no path, no tip or another job\'s id answer the generic sentence', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const extra of [{ path: 'relative' }, { path: 42 }, { tip: 'MARKER-C6' }, { id: 8 }]) {
    w.wait = () => ({ status: 200, body: { clone: job('done', extra) } })
    expect((await call($)).text).toBe(FAILED)
  }
  w.post = () => 'deny'
  expect((await call($)).text).toBe(FAILED)
})

test('a folder that cannot be one is refused here, and nothing is posted', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const sentence = SENTENCES.find(([c]) => c === 'bad_folder')![1]
  for (const folder of [undefined, 42, '', 'relative/x', '~/x', '/a/../b', '/a/./b', '/a/..', '/a\nb']) expect((await call($, { folder })).text).toBe(sentence)
  expect(w.cloneCalls()).toEqual([])
})

test('no data folder: its sentence, and nothing is posted', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const d of [undefined, 'relative/data', '/data/../etc', '/data/./x']) {
    w.dataDir = d
    expect((await call($)).text).toBe(NO_DATA)
  }
  expect(w.cloneCalls()).toEqual([])
})

test('not joined, before or after the room: the ended sentence, and nothing is posted', async ($, on) => {
  const w = world($, on)
  await $.session.start(START)
  expect((await call($)).text).toBe(ENDED)
  await joined($, w)
  await feedLater(w, [{ n: 6, t: 'ended', reason: 'host_closed' }])
  expect((await call($)).text).toBe(ENDED)
  expect(w.cloneCalls()).toEqual([])
})

const KEPT_LINK = { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 5, transport: 'stream' } }
const KEPT_ROOM = {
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
    bin: BIN,
    told: { join: true, end: false },
    tools: true,
  },
}

test('after a reload the join key is gone: its sentence, and nothing is posted', async ($, on) => {
  const w = world($, on, { kept: { 'coroh.link': KEPT_LINK, 'coroh.room': KEPT_ROOM }, state: STATE.joined() })
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
  expect((await call($)).text).toBe(SENTENCES.find(([c]) => c === 'join_key')![1])
  expect(w.cloneCalls()).toEqual([])
})

// ---- 3. What it does not do ----------------------------------------------------------------

test('the join key goes only to the join and the clone route, and is in no answer, state write, log or status', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const out = await call($)
  const key = w.joinKey()
  const holding = w.calls.filter(c => JSON.stringify(c).includes(key)).map(c => `${c.method} ${c.path}`)
  expect(new Set(holding)).toEqual(new Set(['POST /v1/join', 'POST /v1/sync/clone']))
  for (const x of [out, ...w.answers, ...w.writes, ...w.logs, ...w.status]) expect((JSON.stringify(x) ?? '').includes(key)).toBe(false)
})

test('a clone runs no process and touches no vcs', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const runs = w.runs.length
  await call($)
  w.wait = () => ({ status: 200, body: { clone: job('failed', { error: { code: 'local' } }) } })
  await call($)
  expect(w.runs.slice(runs)).toEqual([])
  expect(w.vcs).toEqual([])
})
