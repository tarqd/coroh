import { expect, mock, test } from 'claude-code/testing'

// Checkpoint NF-3: `/coroh clone` (hooks/clone.ts), the guest with no
// folder of its own. A stand-in guest daemon answers the three clone routes
// (POST /v1/sync/clone with and without `dry`, GET /v1/sync/clone?wait=15,
// POST /v1/sync/clone/cancel). The command is the person's and takes two
// runs; it never calls a tool, runs a process or touches `vcs`; every answer
// is a fixed sentence plus the guest's own path, counts and hex. The pane
// draws the copy's lines from the guest daemon's `code.clone` and the `clone`
// feed event, only for the path this session expects.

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
const PATH = `${DATA}/clone/coroh-${ROOM8}`
const TIP = 'c0ffee'.repeat(6) + 'c0ff'
const DAEMON_MSG = 'MARKER-DAEMON-MESSAGE-C2'
const SURFACES = ['terminal', 'desktop'] as const

// The fixed texts (clone.ts, workspace.ts), spelled out so a change is seen here.
const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'
const USAGE = 'usage: /coroh clone (asks first, then a second /coroh clone makes the copy) | /coroh clone cancel'
const ask = (p: string) =>
  [
    `coroh can copy the host's committed code into a new folder of its own: ${p}`,
    "It downloads the full history of the commit the host's checkout is on (at most 512 MiB) and writes its files there. Files Claude Code loads by itself are left out: .claude folders, .mcp.json, CLAUDE.md, CLAUDE.local.md, AGENTS.md and .env files stay in git and are not written to disk. Symbolic links are written as plain files.",
    'This session does not move, and coroh runs nothing from that folder. Everything in it is written by the host: opening it in Claude Code, an editor or a shell, or running anything in it, is like doing that in any repository someone else wrote.',
    'Run /coroh clone again to make it; nothing was made.',
  ].join('\n')
const lastFailed = (s: string) => `The last copy was not made: ${s}`
const TOO_SOON =
  'that was too soon after the first /coroh clone to count as your answer; read the text above, then run /coroh clone again. Nothing was made.'
const started = (p: string) =>
  `coroh is copying the host's code to ${p}; this session has not moved. The coroh pane shows when it is done; /coroh clone waits for it, /coroh clone cancel stops it.`
const done = (p: string, objects: number, n: number) =>
  [
    `coroh copied the host's code to ${p} (${objects} objects), on branch coroh/${ROOM8} at ${TIP.slice(0, 7)}. The folder is yours: coroh never changes or deletes it.`,
    ...(n === 1
      ? [
          `1 file Claude Code loads by itself is in git but was not written to disk. git -C '${p}' sparse-checkout disable writes it, and so can a worktree or a clone made from that folder with other tools; Claude Code then reads it when it opens there. Do that only if you trust the host with your machine.`,
        ]
      : n > 1
        ? [
            `${n} files Claude Code loads by itself are in git but were not written to disk. git -C '${p}' sparse-checkout disable writes them, and so can a worktree or a clone made from that folder with other tools; Claude Code then reads them when it opens there. Do that only if you trust the host with your machine.`,
          ]
        : []),
    `This session has not moved. To work there, start a new Claude Code session in that folder: cd '${p}'`,
  ].join('\n')
const exists = (p: string) =>
  `coroh already made a copy for this room at ${p}; nothing was made. To work there, start a new Claude Code session in that folder: cd '${p}'`
const CANCELLED = 'the copy was stopped; nothing was made'
const NOTHING_RUNNING = 'no copy is being made'
const NOT_JOINED = 'not in a room: /coroh clone works once you have joined a room and been let in; nothing was made'
const NO_KEY = 'this session no longer holds the key of its join (a reload loses it); leave, join again and run /coroh clone; nothing was made'
const NO_DATA = 'coroh could not find its data folder; nothing was made'
const FAILED = 'coroh could not make the copy; nothing was made'
const RUNNING_LINE = (p: string) => `Copying the host's code to ${p}`
const DONE_LINE = (p: string) => `coroh's copy of the host's code: ${p}`

/** CLONE_SENTENCES, by the daemon's code (plan 1.6). */
const SENTENCES: [string, string][] = [
  ['join_key', NO_KEY],
  ['rejoin', 'the host let this join in without asking its person; leave, join again and run /coroh clone; nothing was made'],
  ['wrong_state', NOT_JOINED],
  ['not_granted', 'the host is not sharing its commits; nothing was made'],
  ['not_same', 'the host has not allowed a full copy; nothing was made'],
  ['copy_denied', 'the host said no to a full copy; asking again within three minutes does not reach them; nothing was made'],
  ['fetch_running', 'a fetch from the host is running; run /coroh clone again when it has finished; nothing was made'],
  ['same_repo', "this session's folder already shares history with the host's, so its commits can be fetched into it; nothing was made"],
  ['clone_place', "coroh's data folder is inside a git repository or is not a plain folder; nothing was made"],
  [
    'exists',
    'something that is not a copy coroh made for this room is already where the copy would go; coroh did not touch it. Move or delete it yourself and run /coroh clone again.',
  ],
  ['clone_busy', 'another coroh is making this copy; nothing was made'],
  ['room_limit', "this room's fetches have already kept as much on disk as coroh allows for one room; nothing was made"],
  ['busy', 'the host is busy; try again shortly'],
  ['unavailable', "the host's repository can't share its commits right now; nothing was made"],
  ['too_big', "the host's history is over coroh's pack bounds (512 MiB); nothing was made"],
  ['tree_too_big', "the host's files are more than coroh writes out (2 GiB, 200,000 files or 200,000 folders); nothing was made"],
  ['odd_names', "the host's code has files whose names imitate files Claude Code loads by itself; nothing was made"],
  ['collision', "the host's code has file names this file system cannot tell apart; nothing was made"],
  ['revoked', 'the host stopped the copy; nothing was made'],
  ['timeout', 'the link to the host was too slow, or the copy took too long; nothing was made'],
  ['connection', 'the connection to the host failed during the copy; nothing was made'],
  ['bad_answer', "the host sent an answer outside the protocol's bounds; nothing was made"],
  ['bad_pack', "the host sent a pack that failed coroh's checks; nothing was made"],
  ['low_disk', 'there is not enough free disk space for the copy; nothing was made'],
  ['cancelled', 'the copy was cancelled; nothing was made'],
  ['ended', 'the room ended during the copy; nothing was made'],
  ['local', 'the copy failed on this machine (its folder or disk); nothing was made'],
]

/**
 * The daemon's codes a copy can answer, but `bad_request` (the mod never
 * sends one): the same list as `codes_are_fixed_unique_and_their_sentences_say_nothing_was_made`
 * in crates/coroh-cli/src/daemon/clone_guest.rs, which also reads this
 * plugin's clone.ts and checks its CLONE_SENTENCES keys against the
 * daemon's CloneFailure codes.
 */
const DAEMON_CODES = [
  'join_key', 'rejoin', 'wrong_state', 'not_granted', 'not_same', 'copy_denied', 'fetch_running', 'same_repo', 'clone_place', 'exists',
  'clone_busy', 'room_limit', 'busy', 'unavailable', 'too_big', 'tree_too_big', 'odd_names', 'collision',
  'revoked', 'timeout', 'connection', 'bad_answer', 'bad_pack', 'low_disk', 'cancelled', 'ended', 'local',
]

const STATE = {
  base: { role: 'guest', me: ME, cursor: 0, members: [], requests: [], exposure: [], session: { status: 'idle' }, chat_seq: 0, row_first: 0, row_seq: 0, last_row: null },
  connecting(): any {
    return { ...this.base, state: 'connecting', host: null, join: null, ended: null }
  },
  pending(): any {
    return { ...this.base, state: 'pending', host: null, join: { code: 'J7DK', host_name: HOST }, ended: null }
  },
  joined(code: any = { grant: { commits: true, uncommitted: false }, repo: 'none' }, hostId = HOST_ID): any {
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
    path: PATH,
    ...(state === 'done' ? { tip: TIP, objects: 42, withheld: 3 } : {}),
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
    /** How long a dry POST /v1/sync/clone takes to answer (on the mock clock). */
    dryDelayMs: 0,
    /** The clone routes. */
    dry: (() => ({ status: 200, body: { exists: false, path: PATH, last_error: null } })) as Route,
    post: (() => ({ status: 202, body: { clone: job('running'), new: true } })) as Route,
    wait: (() => ({ status: 200, body: { clone: job('done') } })) as Route,
    cancel: (() => ({ status: 200, body: { cancelled: true } })) as Route,
    calls: [] as Call[],
    runs: [] as string[][],
    regs: [] as any[],
    toolCalls: [] as any[],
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
  on('tool.call', (_, e: any) => {
    w.toolCalls.push({ ...e })
    return { deny: 'no tools here' }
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
        if (c.body?.dry === true && w.dryDelayMs) await clock.sleep(w.dryDelayMs)
        return answer(c.body?.dry === true ? w.dry(c) : w.post(c))
      case 'GET /v1/sync/clone':
        return answer(w.wait(c))
      case 'POST /v1/sync/clone/cancel':
        return answer(w.cancel(c))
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
  /** Every call to a clone route, in order. */
  const cloneCalls = () => w.calls.filter(c => c.path.startsWith('/v1/sync/clone'))
  /** The bodies of the POST /v1/sync/clone calls, without the join key (checked to be the key of the join before it). */
  const posts = () => {
    let key: string | undefined
    const out: any[] = []
    for (const c of w.calls) {
      if (c.path === '/v1/join') key = c.body?.join_key
      if (c.method !== 'POST' || c.path !== '/v1/sync/clone') continue
      const { join_key, ...rest } = c.body ?? {}
      expect(join_key).toBe(key)
      out.push(rest)
    }
    return out
  }
  /** The key of the latest join. */
  const joinKey = (): string => w.calls.filter(c => c.path === '/v1/join').at(-1)?.body?.join_key
  return Object.assign(w, { run, room, cloneCalls, posts, joinKey })
}

type W = ReturnType<typeof world>

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 100, placement: 'dock', scroll: { offset: 0, bodyRows: 60 }, view: {} },
} as const

/** The pane with its Room view shown: the person's own press (unless it is shown already), then drawn again (this world's $.state does not redraw). */
async function roomTab($: Engine, surface: 'terminal' | 'desktop') {
  const ui = await $.ui.mount({ ...PANE, surface })
  if ((await ui.find({ type: 'Button', key: 'tab' }))?.text !== 'Room') return ui
  await ui.press({ key: 'tab' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}

const joinEvents = () => [
  { n: 1, t: 'join', state: 'pending', code: 'J7DK', host_name: HOST },
  { n: 2, t: 'presence', members: STATE.joined().members },
  { n: 3, t: 'join', state: 'joined' },
]

/** /coroh join, then let in. */
async function joined($: Engine, w: W, state: any = STATE.joined()) {
  await $.session.start(START)
  w.d.feeds.push(joinEvents())
  expect(await w.run(`join ${TICKET}`)).toBe("Asking to join. Read the code in the coroh pane to the host. Once you are in, everyone there sees your prompts and your Claude's notes and replies.")
  w.d.state = state
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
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

const texts = async (ui: any): Promise<string[]> => (await ui.findAll({ type: 'Text' })).map((t: any) => t.text)
const buttonKeys = async (ui: any): Promise<string[]> => (await ui.findAll({ type: 'Button' })).map((b: any) => b.key)

/** The two steps, a second apart: the ask, then the copy. */
async function twoSteps(w: W): Promise<[string, string]> {
  const first = await w.run('clone')
  await w.clock.advance(1500)
  const second = await w.run('clone')
  return [first, second]
}

// ---- 1. Who may run it ---------------------------------------------------------------------

test('/coroh clone from any origin but the person\'s answers FROM_PERSON_ONLY and calls nothing', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const calls = w.calls.length
  for (const origin of [{ kind: 'plugin', name: 'other' }, { kind: 'peer' }, { kind: 'sdk' }, { kind: 'channel', server: 's' }, { kind: 'schedule' }, {}]) {
    for (const args of ['clone', 'clone MARKER-C3 now', 'clone  ']) {
      const out = await w.run(args, origin)
      expect(out).toBe(FROM_PERSON_ONLY)
      expect(out.includes('MARKER-C3')).toBe(false)
    }
  }
  expect(w.calls.length).toBe(calls)
  expect(w.runs.filter(r => r[1] !== 'daemon')).toEqual([])
  expect(w.toolCalls).toEqual([])
})

test('/coroh clone cancel runs from any origin and only posts the cancel', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  let cancelled = true
  w.cancel = () => ({ status: 200, body: { cancelled } })
  for (const origin of [{ kind: 'plugin', name: 'other' }, { kind: 'peer' }, { kind: 'channel', server: 's' }, { kind: 'composer' }]) {
    const calls = w.calls.length
    cancelled = true
    expect(await w.run('clone cancel', origin)).toBe(CANCELLED)
    cancelled = false
    expect(await w.run('clone cancel', origin)).toBe(NOTHING_RUNNING)
    expect(w.calls.slice(calls).map(c => `${c.method} ${c.path}`)).toEqual(['POST /v1/sync/clone/cancel', 'POST /v1/sync/clone/cancel'])
    expect(w.calls.slice(calls).map(c => c.body)).toEqual([{}, {}])
  }
  // A daemon that does not answer: nothing was running as far as anyone knows.
  w.cancel = () => 'deny'
  expect(await w.run('clone cancel')).toBe(NOTHING_RUNNING)
})

test('/coroh clone cancel outside a room posts nothing', async ($, on) => {
  const w = world($, on)
  await $.session.start(START)
  expect(await w.run('clone cancel', { kind: 'peer' })).toBe(NOTHING_RUNNING)
  expect(w.calls).toEqual([])
})

// ---- 2. Two steps --------------------------------------------------------------------------

test('the first /coroh clone only asks (a dry run); the second makes the copy and waits for it', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const from = w.calls.length
  const first = await w.run('clone')
  expect(first).toBe(ask(PATH))
  expect(w.posts()).toEqual([{ data_dir: DATA, dry: true }])
  expect(w.cloneCalls().length).toBe(1)
  await w.clock.advance(1500)
  const second = await w.run('clone')
  expect(second).toBe(done(PATH, 42, 3))
  expect(w.posts()).toEqual([{ data_dir: DATA, dry: true }, { data_dir: DATA }])
  const waits = w.cloneCalls().filter(c => c.method === 'GET')
  expect(waits.map(c => c.path)).toEqual(['/v1/sync/clone?wait=15'])
  expect(waits[0]!.timeoutMs).toBe(30_000)
  // Nothing but the state reads and the clone routes (the feed loop aside).
  const paths = w.calls.slice(from).map(c => c.path.split('?')[0]).filter(p => p !== '/v1/feed' && p !== '/v1/hello')
  expect(new Set(paths)).toEqual(new Set(['/v1/state', '/v1/sync/clone']))
  // A third run is a new first step.
  w.dry = () => ({ status: 200, body: { exists: true, path: PATH, tip: TIP, withheld: 3 } })
  expect(await w.run('clone')).toBe(exists(PATH))
})

test('a host who has not allowed a copy is asked: the answer says it is waiting; the next run waits for it again', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.wait = () => ({ status: 200, body: { clone: job('running', { phase: 'asking_host' }) } })
  const [, second] = await twoSteps(w)
  expect(second).toBe(
    'waiting for the host to allow a copy: their coroh pane shows that you asked. The copy starts by itself if they allow it within two minutes; ' +
      '/coroh clone cancel stops asking. Nothing was made yet.',
  )
  w.dry = () => ({ status: 200, body: { running: true, path: PATH } })
  w.wait = () => ({ status: 200, body: { clone: job('failed', { error: { code: 'not_same', message: DAEMON_MSG } }) } })
  expect(await w.run('clone')).toBe('the host has not allowed a full copy; nothing was made')
})

test('a copy still running after the 15 s wait answers that it started; a later /coroh clone waits for it again', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.wait = () => ({ status: 200, body: { clone: job('running') } })
  const [, second] = await twoSteps(w)
  expect(second).toBe(started(PATH))
  // The next run: the dry run finds it running, waits, reports it done.
  w.dry = () => ({ status: 200, body: { running: true, path: PATH } })
  w.wait = () => ({ status: 200, body: { clone: job('done', { withheld: 0 }) } })
  expect(await w.run('clone')).toBe(done(PATH, 42, 0))
  expect(w.posts().map(b => b.dry === true)).toEqual([true, false, true])
  // One withheld file: the singular sentence.
  w.wait = () => ({ status: 200, body: { clone: job('done', { withheld: 1 }) } })
  expect(await w.run('clone')).toBe(done(PATH, 42, 1))
})

test('a failed copy answers its sentence; a copy found already made answers that; a second call joining a running one waits', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.wait = () => ({ status: 200, body: { clone: job('failed', { error: { code: 'odd_names', message: DAEMON_MSG } }) } })
  const [, second] = await twoSteps(w)
  expect(second).toBe(SENTENCES.find(([c]) => c === 'odd_names')![1])
  expect(second.includes(DAEMON_MSG)).toBe(false)
  // The real call finds the copy already there (another session made it meanwhile).
  w.post = () => ({ status: 200, body: { exists: true, path: PATH, tip: TIP, withheld: 0 } })
  const [, again] = await twoSteps(w)
  expect(again).toBe(exists(PATH))
  // The real call joins a running copy (202, new: false): it waits like a new one.
  w.post = () => ({ status: 202, body: { clone: job('running'), new: false } })
  w.wait = () => ({ status: 200, body: { clone: job('done') } })
  const [, joinedRun] = await twoSteps(w)
  expect(joinedRun).toBe(done(PATH, 42, 3))
})

test('a second /coroh clone sooner than a second answers TOO_SOON, calls nothing and starts the clock again', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  expect(await w.run('clone')).toBe(ask(PATH))
  const n = w.cloneCalls().length
  await w.clock.advance(500)
  expect(await w.run('clone')).toBe(TOO_SOON)
  await w.clock.advance(700)
  // 1.2 s after the first, 0.7 s after the one too soon: still too soon.
  expect(await w.run('clone')).toBe(TOO_SOON)
  expect(w.cloneCalls().length).toBe(n)
  await w.clock.advance(1100)
  expect(await w.run('clone')).toBe(done(PATH, 42, 3))
  expect(w.posts()).toEqual([{ data_dir: DATA, dry: true }, { data_dir: DATA }])
})

test('the second /coroh clone is timed from when the ask was shown, not from before a slow dry run', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.dryDelayMs = 1500
  const first = w.run('clone')
  await w.clock.advance(1500)
  expect(await first).toBe(ask(PATH))
  w.dryDelayMs = 0
  // A line queued straight after: 1.5 s after the first began, but none after the ask showed.
  const n = w.cloneCalls().length
  expect(await w.run('clone')).toBe(TOO_SOON)
  expect(w.cloneCalls().length).toBe(n)
})

test('after five minutes, after another verb, after a room change or for another path, /coroh clone asks again and makes nothing', { timeoutMs: 60_000 }, async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const dryOnly = () => expect(w.posts().every(b => b.dry === true)).toBe(true)
  // Stale.
  expect(await w.run('clone')).toBe(ask(PATH))
  await w.clock.advance(5 * 60_000 + 1)
  expect(await w.run('clone')).toBe(ask(PATH))
  dryOnly()
  // Another verb between.
  await w.clock.advance(1500)
  await w.run('say hi')
  await w.clock.advance(1500)
  expect(await w.run('clone')).toBe(ask(PATH))
  dryOnly()
  // Another data folder: another path.
  await w.clock.advance(1500)
  w.dataDir = '/data/other'
  const other = `/data/other/clone/coroh-${ROOM8}`
  w.dry = () => ({ status: 200, body: { exists: false, path: other, last_error: null } })
  expect(await w.run('clone')).toBe(ask(other))
  dryOnly()
  // Another room (another host): another path.
  await w.clock.advance(1500)
  const host2 = 'cc'.repeat(32)
  w.d.state = STATE.joined(undefined, host2)
  const third = `/data/other/clone/coroh-cccccccc`
  w.dry = () => ({ status: 200, body: { exists: false, path: third, last_error: null } })
  expect(await w.run('clone')).toBe(ask(third))
  dryOnly()
  expect(w.posts().length).toBe(5)
})

test('a room boundary drops the first step: the room ends, a new join, and the next /coroh clone asks again', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  expect(await w.run('clone')).toBe(ask(PATH))
  await feedLater(w, [{ n: 4, t: 'ended', reason: 'host_closed' }])
  w.d.state = { ...STATE.joined(), state: 'ended', ended: { reason: 'host_closed' } }
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  expect(await w.run('clone')).toBe(NOT_JOINED)
  w.d.state = { role: 'none', state: 'idle', cursor: 0, members: [], requests: [], exposure: [] }
  w.d.feeds.push(joinEvents())
  expect(await w.run(`join ${TICKET}`)).toBe("Asking to join. Read the code in the coroh pane to the host. Once you are in, everyone there sees your prompts and your Claude's notes and replies.")
  w.d.state = STATE.joined()
  await w.clock.settle()
  await w.clock.advance(1500)
  expect(await w.run('clone')).toBe(ask(PATH))
  expect(w.posts().map(b => b.dry === true)).toEqual([true, true])
})

// ---- 3. Other words ------------------------------------------------------------------------

test('extra words answer CLONE_USAGE, never echo, and end the pending first step', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  expect(await w.run('clone')).toBe(ask(PATH))
  await w.clock.advance(1500)
  for (const args of ['clone now', 'clone MARKER-C4', 'clone cancel now', 'clone yes']) {
    const out = await w.run(args)
    expect(out).toBe(USAGE)
    expect(out.includes('MARKER-C4')).toBe(false)
  }
  await w.clock.advance(1500)
  expect(await w.run('clone')).toBe(ask(PATH))
  expect(w.posts().every(b => b.dry === true)).toBe(true)
})

// ---- 4. Preconditions ----------------------------------------------------------------------

test('not joined (no room, asking, pending): CLONE_NOT_JOINED, and no clone route is called', async ($, on) => {
  const w = world($, on)
  await $.session.start(START)
  expect(await w.run('clone')).toBe(NOT_JOINED)
  expect(w.calls).toEqual([])
  w.d.feeds.push([{ n: 1, t: 'join', state: 'pending', code: 'J7DK', host_name: HOST }])
  await w.run(`join ${TICKET}`)
  w.d.state = STATE.pending()
  await w.clock.settle()
  expect(await w.run('clone')).toBe(NOT_JOINED)
  // The view says joined but the daemon does not.
  w.d.feeds.push([{ n: 2, t: 'join', state: 'joined' }])
  await w.clock.advance(600)
  await w.clock.settle()
  expect(await w.run('clone')).toBe(NOT_JOINED)
  expect(w.cloneCalls()).toEqual([])
})

test('no data folder: CLONE_NO_DATA, and no clone route is called', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const d of [undefined, 'relative/data', '/data/../etc', '/data/./x']) {
    w.dataDir = d
    expect(await w.run('clone')).toBe(NO_DATA)
  }
  expect(w.cloneCalls()).toEqual([])
})

const KEPT_LINK = { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 5, transport: 'stream' } }
const KEPT_ROOM = {
  shape: 'room-10',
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

test('after a reload the join key is gone: CLONE_NO_KEY, and no clone route is called', async ($, on) => {
  const w = world($, on, { kept: { 'coroh.link': KEPT_LINK, 'coroh.room': KEPT_ROOM }, state: STATE.joined() })
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('joined')
  expect(await w.run('clone')).toBe(NO_KEY)
  expect(w.cloneCalls()).toEqual([])
})

// ---- 5. The daemon's codes -----------------------------------------------------------------

test('each daemon code answers its own sentence, at the dry run, the real call and the job; an unknown code is CLONE_FAILED; the daemon\'s message never shows', { timeoutMs: 60_000 }, async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const [code, sentence] of [...SENTENCES, ['something_new', FAILED] as [string, string], ['', FAILED] as [string, string]]) {
    w.dry = () => ({ status: code === 'join_key' || code === 'rejoin' ? 403 : 409, body: { error: { code, message: DAEMON_MSG } } })
    const out = await w.run('clone')
    expect(out).toBe(sentence)
    expect(out.includes(DAEMON_MSG)).toBe(false)
  }
  w.dry = () => ({ status: 200, body: { exists: false, path: PATH, last_error: null } })
  for (const [code, sentence] of SENTENCES) {
    w.post = () => ({ status: 409, body: { error: { code, message: DAEMON_MSG } } })
    const [, out] = await twoSteps(w)
    expect(out).toBe(sentence)
  }
  w.post = () => ({ status: 202, body: { clone: job('running'), new: true } })
  for (const [code, sentence] of SENTENCES) {
    w.wait = () => ({ status: 200, body: { clone: job('failed', { error: { code, message: DAEMON_MSG } }) } })
    const [, out] = await twoSteps(w)
    expect(out).toBe(sentence)
  }
  for (const bad of ['deny', { status: 500, body: 'oops' }, { status: 200, body: { what: 1 } }] as Answer[]) {
    w.dry = () => bad
    expect(await w.run('clone')).toBe(FAILED)
  }
  expect(w.answers.some(a => a.includes(DAEMON_MSG))).toBe(false)
})

test('the last failed copy leads the next ask, by its code\'s sentence', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  w.dry = () => ({ status: 200, body: { exists: false, path: PATH, last_error: 'low_disk' } })
  expect(await w.run('clone')).toBe(`${lastFailed('there is not enough free disk space for the copy; nothing was made')}\n${ask(PATH)}`)
  await w.run('say hi')
  w.dry = () => ({ status: 200, body: { exists: false, path: PATH, last_error: 'MARKER-C5 odd' } })
  expect(await w.run('clone')).toBe(`${lastFailed(FAILED)}\n${ask(PATH)}`)
})

// ---- 6. The daemon's path ------------------------------------------------------------------

const BAD_PATHS: unknown[] = [
  '/elsewhere/clone/coroh-bbbbbbbb',
  `${DATA}/clone/coroh-cccccccc`,
  `${DATA}/clone/../clone/coroh-${ROOM8}`,
  `${DATA}/./clone/coroh-${ROOM8}`,
  'data/coroh/clone/coroh-bbbbbbbb',
  `${PATH}/inner`,
  `${PATH}\nMARKER-C6`,
  42,
  null,
]

test('a daemon path that is not the expected one answers CLONE_FAILED and shows nothing of it', { timeoutMs: 60_000 }, async ($, on) => {
  const w = world($, on)
  await joined($, w)
  for (const p of BAD_PATHS) {
    w.dry = () => ({ status: 200, body: { exists: false, path: p, last_error: null } })
    expect(await w.run('clone')).toBe(FAILED)
    w.dry = () => ({ status: 200, body: { exists: true, path: p, tip: TIP, withheld: 0 } })
    expect(await w.run('clone')).toBe(FAILED)
    w.dry = () => ({ status: 200, body: { running: true, path: p } })
    expect(await w.run('clone')).toBe(FAILED)
  }
  // A good ask, then a job whose path differs.
  w.dry = () => ({ status: 200, body: { exists: false, path: PATH, last_error: null } })
  for (const p of BAD_PATHS) {
    w.wait = () => ({ status: 200, body: { clone: job('done', { path: p }) } })
    const [, out] = await twoSteps(w)
    expect(out).toBe(FAILED)
  }
  // A /private prefix on macOS is the same folder (the daemon canonicalises
  // the data folder's parent).
  w.dataDir = '/var/folders/x/data'
  const canon = '/private/var/folders/x/data/clone/coroh-bbbbbbbb'
  w.dry = () => ({ status: 200, body: { exists: false, path: canon, last_error: null } })
  expect(await w.run('clone')).toBe(ask(canon))
  // A Claude config folder behind a symbolic link: the daemon answers the
  // resolved folder, which keeps the data folder's name and the last parts.
  w.dataDir = '/srv/u/.claude/plugins/data/coroh'
  const linked = '/Volumes/x/claude/plugins/data/coroh/clone/coroh-bbbbbbbb'
  w.dry = () => ({ status: 200, body: { exists: false, path: linked, last_error: null } })
  expect(await w.run('clone')).toBe(ask(linked))
  w.post = () => ({ status: 202, body: { clone: job('running', { path: linked }), new: true } })
  w.wait = () => ({ status: 200, body: { clone: job('done', { path: linked }) } })
  await w.clock.advance(1500)
  expect(await w.run('clone')).toBe(done(linked, 42, 3))
  // Not when the data folder's name, the room or the shape differs.
  for (const p of [
    '/Volumes/x/claude/plugins/data/other/clone/coroh-bbbbbbbb',
    '/Volumes/x/claude/plugins/data/coroh/clone/coroh-cccccccc',
    '/Volumes/x/claude/plugins/data/coroh/copy/coroh-bbbbbbbb',
    '/Volumes/x/../plugins/data/coroh/clone/coroh-bbbbbbbb',
    '/Volumes/x/claude/plugins/data/coroh/clone/coroh-bbbbbbbb/',
    'Volumes/x/claude/plugins/data/coroh/clone/coroh-bbbbbbbb',
  ]) {
    w.dry = () => ({ status: 200, body: { exists: false, path: p, last_error: null } })
    expect(await w.run('clone')).toBe(FAILED)
  }
})

// ---- 7. The join key -----------------------------------------------------------------------

test('the join key goes only to the join and the clone route, and is in no answer, state write, log or status', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  await twoSteps(w)
  await w.run('clone cancel')
  const key = w.joinKey()
  const holding = w.calls.filter(c => JSON.stringify(c).includes(key)).map(c => `${c.method} ${c.path}`)
  expect(new Set(holding)).toEqual(new Set(['POST /v1/join', 'POST /v1/sync/clone']))
  for (const a of w.answers) expect(a.includes(key)).toBe(false)
  for (const x of w.writes) expect(JSON.stringify(x).includes(key)).toBe(false)
  for (const l of [...w.logs, ...w.status.map(s => s ?? '')]) expect(l.includes(key)).toBe(false)
})

// ---- 8. Nothing but the routes -------------------------------------------------------------

test('no clone path calls a tool, runs a process, registers a tool or touches vcs', async ($, on) => {
  const w = world($, on)
  await joined($, w)
  const runs = w.runs.length
  const regs = w.regs.length
  await twoSteps(w)
  w.wait = () => ({ status: 200, body: { clone: job('running') } })
  await twoSteps(w)
  await w.run('clone cancel')
  await w.run('clone x')
  w.dry = () => ({ status: 200, body: { exists: true, path: PATH, tip: TIP, withheld: 1 } })
  await w.run('clone')
  expect(w.runs.slice(runs)).toEqual([])
  expect(w.regs.slice(regs)).toEqual([])
  expect(w.toolCalls).toEqual([])
  expect(w.vcs).toEqual([])
})

// ---- 9. The codes are the daemon's ---------------------------------------------------------

test('CLONE_SENTENCES has exactly the daemon\'s codes', () => {
  expect(SENTENCES.map(([c]) => c).sort()).toEqual([...DAEMON_CODES].sort())
})

// ---- 10. The pane --------------------------------------------------------------------------

/** Joined with the daemon's `code.clone` set to `clone`, then a `clone` feed event. */
async function withClone($: Engine, w: W, clone: any) {
  await joined($, w)
  w.d.state = STATE.joined({ grant: { commits: true, uncommitted: false }, repo: 'none', clone })
  await feedLater(w, [{ n: 4, t: 'clone', id: 7, state: clone.state, ...(clone.error ? { code: clone.error.code } : {}) }])
}

for (const surface of SURFACES) {
  test(`pane (${surface}): a running copy, then a done one with its cd line and Copy cd command`, async ($, on) => {
    const w = world($, on)
    await withClone($, w, job('running'))
    let ui = await roomTab($, surface)
    expect(await texts(ui)).toContain(RUNNING_LINE(PATH))
    expect(await buttonKeys(ui)).not.toContain('copy-clone-cd')
    await ui.unmount()
    w.d.state = STATE.joined({ grant: { commits: true, uncommitted: false }, repo: 'none', clone: job('done') })
    await feedLater(w, [{ n: 5, t: 'clone', id: 7, state: 'done' }])
    ui = await $.ui.mount({ ...PANE, surface })
    const all = await texts(ui)
    expect(all).toContain(DONE_LINE(PATH))
    expect(all).toContain(`cd '${PATH}'`)
    expect(all).not.toContain(RUNNING_LINE(PATH))
    await ui.press({ key: 'copy-clone-cd' })
    await ui.unmount()
    expect(w.copies).toEqual([`cd '${PATH}'`])
    expect(w.room().notice).toBe('cd command copied')
  })

  test(`pane (${surface}): a failed copy shows its sentence until the next one starts`, async ($, on) => {
    const w = world($, on)
    await withClone($, w, job('failed', { error: { code: 'collision', message: DAEMON_MSG } }))
    let ui = await roomTab($, surface)
    const all = await texts(ui)
    expect(all).toContain(SENTENCES.find(([c]) => c === 'collision')![1])
    expect(all.some(t => t.includes(DAEMON_MSG))).toBe(false)
    await ui.unmount()
    w.d.state = STATE.joined({ grant: { commits: true, uncommitted: false }, repo: 'none', clone: job('running') })
    await feedLater(w, [{ n: 5, t: 'clone', id: 8, state: 'running' }])
    ui = await $.ui.mount({ ...PANE, surface })
    const now = await texts(ui)
    expect(now).toContain(RUNNING_LINE(PATH))
    expect(now).not.toContain(SENTENCES.find(([c]) => c === 'collision')![1])
    await ui.unmount()
  })

  test(`pane (${surface}): no line for a path that is not the expected one, or with no data folder`, async ($, on) => {
    const w = world($, on)
    await withClone($, w, job('done', { path: '/elsewhere/clone/coroh-bbbbbbbb' }))
    let ui = await roomTab($, surface)
    let all = await texts(ui)
    expect(all.some(t => t.includes('/elsewhere') || t.startsWith("coroh's copy") || t.startsWith('Copying'))).toBe(false)
    expect(await buttonKeys(ui)).not.toContain('copy-clone-cd')
    await ui.unmount()
    // The right path, but the data folder is not known.
    w.d.state = STATE.joined({ grant: { commits: true, uncommitted: false }, repo: 'none', clone: job('done') })
    await feedLater(w, [{ n: 5, t: 'clone', id: 7, state: 'done' }])
    w.dataDir = undefined
    ui = await $.ui.mount({ ...PANE, surface })
    all = await texts(ui)
    expect(all.some(t => t.includes(PATH))).toBe(false)
    expect(await buttonKeys(ui)).not.toContain('copy-clone-cd')
    await ui.unmount()
  })
}

test('the room end takes the copy\'s lines off the pane', async ($, on) => {
  const w = world($, on)
  await withClone($, w, job('done'))
  await feedLater(w, [{ n: 5, t: 'ended', reason: 'host_closed' }])
  const ui = await roomTab($, 'terminal')
  expect((await texts(ui)).some(t => t.includes(PATH))).toBe(false)
  await ui.unmount()
})
