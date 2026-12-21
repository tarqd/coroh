import { expect, mock, test } from 'claude-code/testing'

// Checkpoint C9a: the guest's worktree move (hooks/workspace.ts). The test
// stands in for the engine's EnterWorktree: a `tool.call` at the bottom of
// the chain raises `vcs.isolate` through every plugin, as the engine does,
// and answers what the chain made (or the engine's own refusal). The
// bottom of `vcs.isolate` is the engine's own Git worktree, recorded, so a
// test sees whether coroh answered or passed the ask on. The one-shot
// `coroh workspace add` is a stand-in `process.run`.

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const START = { cwd: '/work/proj', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = '9c'.repeat(32)
const ME = 'aa'.repeat(32)
const HOST_ID = 'bb'.repeat(32)
const HOST = 'MARKER-HOSTNAME-W1'
const TICKET = 'corohTICKETGUEST0x1'
const BIN = '/opt/coroh'
const DATA = '/data/coroh'
const NAME = 'coroh-bbbbbbbb'
const ROOT = '/work/proj'
const COPY = `${DATA}/wt/${NAME}`
const BRANCH = 'coroh/bbbbbbbb'
const REV = 'c0ffee'.repeat(6) + 'c0ff'
const SURFACES = ['terminal', 'desktop'] as const

// The fixed texts (workspace.ts), spelled out so a change is seen here.
const USAGE = 'usage: /coroh worktree [leave | discard]'
const NOT_JOINED = 'not in a room: /coroh worktree works once you have joined a room and been let in; nothing was moved'
const NO_REPO = 'this session has no repository; coroh cannot make a worktree for it yet'
const DIFFERENT_REPO = "this session's folder is not in the repository it joined the room with; coroh did not move it"
const IN_WORKTREE = 'this session is already in a worktree; coroh did not move it'
const FAILED = 'the session could not be moved into a worktree; nothing was moved'
const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'
const ALREADY = 'Already in a worktree session. Pass `path` to switch into another existing worktree, or use ExitWorktree to leave this one before creating a new worktree.'
const cdNotice = (path: string, branch: string) =>
  `This session now works in ${path} on branch ${branch}. Your own shell (! commands) and the Changes panel may still be in the old folder: run cd '${path}'`
const movedAnswer = (from: string) =>
  `${cdNotice(COPY, BRANCH)}\nIt starts at your own HEAD (${REV.slice(0, 7)}) and holds committed files only: your uncommitted edits stay in ${from}.`

const STATE = {
  base: { role: 'guest', me: ME, cursor: 0, members: [], requests: [], exposure: [], session: { status: 'idle', tool_results: false }, chat_seq: 0, row_first: 0, row_seq: 0, last_row: null },
  connecting(): any {
    return { ...this.base, state: 'connecting', host: null, join: null, ended: null }
  },
  pending(): any {
    return { ...this.base, state: 'pending', host: null, join: { code: '613 207', host_name: HOST }, ended: null }
  },
  joined(): any {
    return {
      ...this.base,
      state: 'joined',
      host: { id: HOST_ID, identity: HOST_ID, name: HOST },
      join: null,
      ended: null,
      members: [
        { peer: HOST_ID, identity: HOST_ID, kind: 'person', name: HOST, role: 'host' },
        { peer: ME, identity: ME, kind: 'person', name: 'Gus', role: 'guest' },
      ],
    }
  },
}

type Enter = 'isolate' | 'already' | 'throw'

const NOOP = 'No-op: there is no active EnterWorktree session to exit.'
/** What the engine answered a remove after a hard kill and `--resume ID` (seen in the e2e). */
const RESUMED = `This tool will not remove the worktree at “${COPY}”. A mod made it before this session was resumed, and Claude Code can't check what it holds now, so it is kept. Use action: "keep" to exit and leave it on disk.`
const NOT_OWNER = `This session is not the owner of the worktree at ${COPY}. Use action: "keep" to leave it.`

/** `coroh workspace status` of a fresh copy. */
function cleanStatus(): Record<string, unknown> {
  return {
    path: COPY,
    exists: true,
    branch: BRANCH,
    recorded_branch: BRANCH,
    head: REV,
    base: REV,
    dirty: false,
    changes: [],
    changes_more: false,
    unpublished: 0,
    unpublished_more: false,
    releasable: true,
  }
}

type Opts = {
  /** No COROH_BIN: a session that never shares or joins. */
  bare?: boolean
  /** What $.session.repo answers (absent: a repository at ROOT). */
  repo?: { root: string } | null
  /** $.state values a reload kept (raw, shape-wrapped). */
  kept?: Record<string, unknown>
  /** The daemon's /v1/state before anything (absent: idle). */
  state?: any
}

function world($: Engine, on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, opts.bare ? {} : { COROH_BIN: BIN })
  mock.session(on)
  const w = {
    clock,
    /** What $.session.cwd answers. */
    cwd: ROOT,
    /** The folder the engine's EnterWorktree asks `vcs.isolate` from (absent: `cwd`; a shell `cd` changes it). */
    from: undefined as string | undefined,
    /** What $.vcs.detect answers, by path. */
    detect: {} as Record<string, { root: string; mainRoot: string | null } | null>,
    /** How the stand-in EnterWorktree behaves. */
    enter: 'isolate' as Enter,
    /** Asks the stand-in EnterWorktree raises before its own, while the mod is armed. */
    extraAsks: [] as any[],
    /** CLAUDE_PLUGIN_DATA (absent: none). */
    dataDir: DATA as string | undefined,
    /** CLAUDE_PID (absent: none, as in most tests). */
    pid: undefined as string | undefined,
    /** The name the stand-in EnterWorktree asks `vcs.isolate` under (absent: the one it was given). */
    askName: undefined as string | undefined,
    /** What `$.ui.copy` answers. */
    copyOk: true,
    /** The `timeoutMs` each `process.run` was given, beside `runs`. */
    timeouts: [] as (number | undefined)[],
    /** What `coroh workspace add` answers. */
    add: { exitCode: 0, deny: false, stdout: `${JSON.stringify({ path: COPY, branch: BRANCH, revision: REV, existing: false })}\n` },
    /** What `coroh workspace add --existing` answers. */
    existing: { exitCode: 0, json: { path: COPY, branch: BRANCH, revision: REV, existing: true } as any },
    /** What `coroh workspace status` answers. */
    st: { exitCode: 0, json: cleanStatus() as any },
    /** What `coroh workspace release` answers (`deny`: the binary cannot run). */
    rel: { exitCode: 0, deny: false, json: { released: true, branch_deleted: BRANCH } as any },
    /** The `cwd` each `process.run` was given, beside `runs`. */
    cwds: [] as (string | undefined)[],
    /** Paths `$.fs.exists` finds, and what `$.fs.list` lists by folder. */
    files: new Set<string>(),
    dirs: {} as Record<string, string[]>,
    /** Every `$.ui.log` line. */
    logs: [] as string[],
    /** How the stand-in ExitWorktree answers: as the engine, or its two refusals. */
    exitMode: 'ok' as 'ok' | 'noop' | 'owner' | 'resumed' | 'throw' | 'deny',
    exits: [] as any[],
    /** What the chain answered the stand-in ExitWorktree's `vcs.status` and `vcs.release`. */
    statusAnswers: [] as any[],
    releaseAnswers: [] as any[],
    /** Asks that reached the engine's own `vcs.status` / `vcs.release` (passed on). */
    engineStatus: [] as any[],
    engineRelease: [] as any[],
    d: { state: opts.state ?? ({ role: 'none', state: 'idle', cursor: 0, members: [], requests: [], exposure: [] } as any), feeds: [] as object[][] },
    runs: [] as string[][],
    calls: [] as { path: string; method: string; body: any }[],
    /** Every `vcs.isolate` the engine's own worktree answered (the ask was passed on). */
    engineMade: [] as any[],
    /** What the chain answered each EnterWorktree's ask. */
    isolated: [] as any[],
    enters: [] as any[],
    copies: [] as string[],
    stateReads: [] as string[],
    kv: new Map<string, { value: unknown; version: number }>(),
    /** The plugin's $.store (a test may take the trust back). */
    store: new Map<string, unknown>(opts.bare ? [] : [['trusted_bins', [BIN]]]),
  }
  on('store.get', (_, e) => ({ value: w.store.get(e.key) }))
  on('store.set', (_, e) => {
    w.store.set(e.key, e.value)
    return { value: undefined }
  })
  for (const [k, v] of Object.entries(opts.kept ?? {})) w.kv.set(k, { value: v, version: 1 })

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.cwd', () => ({ value: w.cwd }))
  const repo = opts.repo === undefined ? { root: ROOT } : opts.repo
  on('session.repo', () => ({ value: repo ? { root: repo.root, remote: null, internal: false, name: null } : null }))
  on('vcs.detect', (_, e) => {
    const c = w.detect[e.path]
    return c ? { vcs: 'git', root: c.root, mainRoot: c.mainRoot, revision: null, branch: null, defaultBranch: null, remote: null } : null
  })
  on('session.messages', () => ({ value: [] as any }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('ui.close', () => ({ value: undefined }))
  on('ui.status', () => ({ value: undefined }))
  on('ui.copy', (_, e) => {
    w.copies.push(e.text)
    return { value: { isCopied: w.copyOk } as any }
  })
  on('tool.register', (_, e) => ({ value: { tool: `mcp__coroh__${e.name}` } }))
  on('state.get', (_, e) => {
    w.stateReads.push(`${e.plugin}.${e.key}`)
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
  on('process.hookEnv', () => ({
    value: { ...(w.dataDir ? { CLAUDE_PLUGIN_DATA: w.dataDir } : {}), ...(w.pid ? { CLAUDE_PID: w.pid } : {}) } as Record<string, string>,
  }))
  const ran = (exitCode: number, stdout: string) => ({ value: { exitCode, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any })
  on('process.run', (_, e) => {
    const [, a1, a2] = e.argv
    w.runs.push([...e.argv])
    w.cwds.push(e.init?.cwd)
    w.timeouts.push(e.init?.timeoutMs)
    if (a1 === 'daemon' && a2 === 'start') return ran(0, `${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n`)
    if (a1 === 'workspace' && a2 === 'add' && e.argv.includes('--existing')) return ran(w.existing.exitCode, `${JSON.stringify(w.existing.json)}\n`)
    if (a1 === 'workspace' && a2 === 'add') return w.add.deny ? { deny: 'the binary could not run' } : ran(w.add.exitCode, w.add.stdout)
    if (a1 === 'workspace' && a2 === 'status') return ran(w.st.exitCode, `${JSON.stringify(w.st.json)}\n`)
    if (a1 === 'workspace' && a2 === 'release') return w.rel.deny ? { deny: 'the binary could not run' } : ran(w.rel.exitCode, `${JSON.stringify(w.rel.json)}\n`)
    if (a1 === 'workspace' && a2 === 'sweep') return ran(0, '{"removed":1}\n')
    return ran(0, '{}\n')
  })
  on('fs.exists', (_, e) => ({ value: w.files.has(e.path) }))
  on('fs.list', (_, e) => {
    const names = w.dirs[e.path]
    if (!names) return { deny: 'no such folder' }
    return { value: names.map(name => ({ name, kind: name.endsWith('.json') ? 'file' : 'dir', size: 0, mtimeMs: 0 }) as any) }
  })
  on('ui.log', (_, e) => {
    w.logs.push(e.text)
    return { value: undefined }
  })
  // The engine's own answers for a copy no hook answered: unknown, kept.
  on('vcs.status', (_, e) => {
    w.engineStatus.push({ ...e })
    return { unknown: 'not a Git folder of this session' }
  })
  on('vcs.release', (_, e) => {
    w.engineRelease.push({ ...e })
    return { kept: 'a mod made this working copy' }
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
    w.calls.push({ path: u.pathname + u.search, method: init.method ?? 'GET', body: raw ? JSON.parse(raw) : undefined })
    if ((init.headers as Record<string, string>)?.['x-coroh-token'] !== TOKEN) return reply(401, { error: { code: 'bad_token' } })
    switch (`${init.method ?? 'GET'} ${u.pathname}`) {
      case 'GET /v1/state':
        return reply(200, w.d.state)
      case 'POST /v1/join':
        w.d.state = STATE.connecting()
        return reply(202, { state: 'connecting' })
      case 'GET /v1/feed': {
        if (u.searchParams.has('wait')) return { deny: 'no long-poll here' }
        const events = w.d.feeds.shift()
        if (!events) return { deny: 'no more feed' }
        return reply(200, [{ t: 'open', cursor: 0 }, ...events, { t: 'reopen' }].map(x => JSON.stringify(x)).join('\n') + '\n')
      }
      case 'GET /v1/chat':
        return reply(200, { entries: [], first: 0, last: 0 })
      case 'GET /v1/rows':
        return reply(200, { rows: [], first: 0, last: 0 })
      default:
        return reply(200, { ok: true })
    }
  })
  // The engine's own Git worktree: what `next(e)` makes at the bottom.
  on('vcs.isolate', (_, e) => {
    w.engineMade.push({ ...e })
    return { path: `${ROOT}/.claude/worktrees/${e.name.replace(/\//g, '+')}`, vcs: 'git', branch: `worktree-${e.name}` }
  })
  // The engine's EnterWorktree, at the bottom of `tool.call`.
  on('tool.call', async (_, e: any) => {
    if (e.tool === 'ExitWorktree') {
      w.exits.push({ tool: e.tool, action: e.action, ...(e.discard_changes === undefined ? {} : { discard_changes: e.discard_changes }) })
      if (w.exitMode === 'throw') throw new Error('ExitWorktree failed')
      if (w.exitMode === 'deny') return { deny: 'a hook refused ExitWorktree' }
      if (w.exitMode === 'noop') return { isError: true as const, result: `Error: ${NOOP}`, text: `<tool_use_error>${NOOP}</tool_use_error>` }
      if (w.exitMode === 'owner') return { isError: true as const, result: `Error: ${NOT_OWNER}`, text: `<tool_use_error>${NOT_OWNER}</tool_use_error>` }
      if (w.exitMode === 'resumed' && e.action === 'remove') return { isError: true as const, result: `Error: ${RESUMED}`, text: `<tool_use_error>${RESUMED}</tool_use_error>` }
      const path = w.cwd
      if (e.action === 'remove') {
        w.statusAnswers.push(await $.vcs.status({ path, name: NAME, vcs: 'coroh', since: REV }))
        w.releaseAnswers.push(await $.vcs.release({ path, name: NAME, vcs: 'coroh', isDiscard: e.discard_changes === true, reason: 'the session left its worktree' }))
      }
      w.cwd = ROOT
      const message = `Exited worktree. The session is back in ${ROOT}.`
      return { result: { action: e.action, originalCwd: ROOT, worktreePath: path, worktreeBranch: BRANCH, message }, text: message } as any
    }
    if (e.tool !== 'EnterWorktree') return { deny: 'no such tool here' }
    w.enters.push({ ...e })
    if (w.enter === 'throw') throw new Error('EnterWorktree failed')
    if (w.enter === 'already') return { isError: true as const, result: `Error: ${ALREADY}`, text: `<tool_use_error>${ALREADY}</tool_use_error>` }
    for (const ask of w.extraAsks) w.isolated.push(await $.vcs.isolate(ask))
    const made = await $.vcs.isolate({ name: w.askName ?? e.name, from: w.from ?? w.cwd, for: 'session', base: 'fresh' })
    w.isolated.push(made)
    if (made.deny !== undefined) return { isError: true as const, result: `Error: ${made.deny}`, text: `<tool_use_error>${made.deny}</tool_use_error>` }
    w.cwd = made.path
    const message = `Created worktree at ${made.path}. The session is now working in the worktree.`
    return { result: { worktreePath: made.path, worktreeBranch: made.branch, message }, text: message } as any
  })

  const run = async (args: string, origin: any = CMD.origin) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD, origin })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    return out.text ?? ''
  }
  const workspace = (): any => (w.kv.get('coroh.workspace')?.value as any)?.value
  const room = (): any => (w.kv.get('coroh.room')?.value as any)?.value
  const adds = () => w.runs.filter(r => r[1] === 'workspace')
  return Object.assign(w, { run, workspace, room, adds })
}

type W = ReturnType<typeof world>

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 100, placement: 'dock', scroll: { offset: 0, bodyRows: 60 }, view: {} },
} as const

/** The pane with its Room tab shown: the person's own press (unless it is shown already), then drawn again (this world's $.state does not redraw). */
async function roomTab($: Engine, surface: (typeof SURFACES)[number]) {
  const ui = await $.ui.mount({ ...PANE, surface })
  const button = await ui.find({ type: 'Button', key: 'tab:room' })
  if (!button || button.text.startsWith('• ')) return ui
  await ui.press({ key: 'tab:room' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}

const joinEvents = () => [
  { n: 1, t: 'join', state: 'pending', code: '613 207', host_name: HOST },
  { n: 2, t: 'presence', members: STATE.joined().members },
  { n: 3, t: 'join', state: 'joined' },
]

/** /coroh join, then let in. */
async function joined($: Engine, t: W) {
  await $.session.start(START)
  t.d.feeds.push(joinEvents())
  expect(await t.run(`join ${TICKET}`)).toBe('asking to join: the coroh pane shows a pairing code to read to the host')
  t.d.state = STATE.joined()
  await t.clock.settle()
  expect(t.room().state).toBe('joined')
}

/** Nothing was made or moved: no one-shot ran, the engine made nothing, the record holds no move. */
function nothingMoved(t: W) {
  expect(t.adds()).toEqual([])
  expect(t.engineMade).toEqual([])
  expect(t.workspace()?.moved).toBe(undefined)
}

// ---- Pass-through: a session that is not moving cannot tell the hook exists ----------------

test('a session that is not a guest: an ask (claude --worktree, a model\'s EnterWorktree) is the engine\'s, and nothing is read', async ($, on) => {
  const t = world($, on, { bare: true })
  const reads = t.stateReads.length
  // A launch-time ask comes before session.start.
  const early = await $.vcs.isolate({ name: 'launch1', from: ROOT, for: 'session', base: 'fresh' })
  expect(early).toEqual({ path: `${ROOT}/.claude/worktrees/launch1`, vcs: 'git', branch: 'worktree-launch1' })
  await $.session.start(START)
  const r = await $.tool.call({ tool: 'EnterWorktree', name: 'feature' } as any)
  expect((r as any).isError).toBe(undefined)
  expect(t.isolated).toEqual([{ path: `${ROOT}/.claude/worktrees/feature`, vcs: 'git', branch: 'worktree-feature' }])
  expect(t.engineMade.map(e => e.name)).toEqual(['launch1', 'feature'])
  expect(t.runs).toEqual([])
  expect(t.calls).toEqual([])
  // The hook read no state for either ask (session.start's own init reads `link`).
  expect(t.stateReads.slice(reads).filter(k => k !== 'coroh.link')).toEqual([])
})

test('a joined guest: an ordinary worktree, a coroh-looking name and a subagent\'s isolate all pass through untouched', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  const runs = t.runs.length
  for (const ask of [
    { name: 'feature', from: ROOT, for: 'session', base: 'fresh' },
    { name: NAME, from: ROOT, for: 'session', base: 'fresh' },
    { name: NAME, from: ROOT, for: 'agent', agentId: 'a1', base: 'head' },
    { name: 'agent-x', from: ROOT, for: 'agent', agentId: 'a2', parentAgentId: 'p', base: 'head' },
  ] as const) {
    const r = await $.vcs.isolate(ask as any)
    expect(r.vcs).toBe('git')
  }
  expect(t.engineMade.length).toBe(4)
  expect(t.runs.length).toBe(runs)
  // A model's own EnterWorktree too.
  await $.tool.call({ tool: 'EnterWorktree', name: 'mine' } as any)
  expect(t.isolated.at(-1)).toEqual({ path: `${ROOT}/.claude/worktrees/mine`, vcs: 'git', branch: 'worktree-mine' })
  expect(t.runs.length).toBe(runs)
  expect(t.workspace()?.moved).toBe(undefined)
})

test('while /coroh worktree is armed, a subagent\'s ask and another name still go to the engine', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.extraAsks = [
    { name: NAME, from: ROOT, for: 'agent', agentId: 'a1', base: 'head' },
    { name: 'other', from: ROOT, for: 'session', base: 'fresh' },
  ]
  expect(await t.run('worktree')).toBe(movedAnswer(ROOT))
  expect(t.engineMade.map(e => [e.name, e.for])).toEqual([
    [NAME, 'agent'],
    ['other', 'session'],
  ])
  expect(t.isolated.at(-1)).toEqual({ path: COPY, vcs: 'coroh', branch: BRANCH, revision: REV })
  expect(t.adds().length).toBe(1)
})

// ---- The move -------------------------------------------------------------------------------------

/** A POST /v1/join body without its join key, which must be this load's fresh 64-hex key (P4-11). */
function keyless(b: any): any {
  const { join_key, ...rest } = b ?? {}
  expect(/^[0-9a-f]{64}$/.test(join_key)).toBe(true)
  return rest
}

test('/coroh worktree: the one-shot with derived arguments only, the copy answered as coroh\'s, the record, then disarmed', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  // The join recorded the repository it named (the folder the daemon got).
  expect(keyless(t.calls.find(c => c.path === '/v1/join')?.body)).toEqual({ ticket: TICKET, repo_root: ROOT })
  expect(t.workspace()).toEqual({ session: 'sess-1', repoRoot: ROOT })
  expect(await t.run('worktree')).toBe(movedAnswer(ROOT))
  expect(t.enters.map(e => [e.tool, e.name, e.path])).toEqual([['EnterWorktree', NAME, undefined]])
  expect(t.adds()).toEqual([[BIN, 'workspace', 'add', '--data-dir', DATA, '--name', NAME, '--from', ROOT]])
  expect(t.isolated).toEqual([{ path: COPY, vcs: 'coroh', branch: BRANCH, revision: REV }])
  expect(t.engineMade).toEqual([])
  expect(t.workspace()).toEqual({ session: 'sess-1', repoRoot: ROOT, moved: { path: COPY, branch: BRANCH, revision: REV, from: ROOT } })
  // Disarmed: the same name asked again is the engine's.
  await $.vcs.isolate({ name: NAME, from: ROOT, for: 'session', base: 'fresh' })
  expect(t.engineMade.map(e => e.name)).toEqual([NAME])
  expect(t.adds().length).toBe(1)
  // The room is still joined and nothing was posted to the daemon for the move.
  expect(t.room().state).toBe('joined')
  expect(t.calls.filter(c => c.method === 'POST').map(c => c.path)).toEqual(['/v1/join'])
})

test('a guest whose session is in a linked worktree of the recorded repository: the copy starts from that worktree', async ($, on) => {
  const t = world($, on)
  const linked = '/wt/feature'
  await joined($, t)
  t.cwd = `${linked}/src`
  t.detect[`${linked}/src`] = { root: linked, mainRoot: ROOT }
  const answer = await t.run('worktree')
  expect(answer).toBe(
    `${movedAnswer(`${linked}/src`)} This session's folder was the linked worktree ${linked}/src of the repository at ${ROOT}, so the new worktree starts from that worktree's HEAD.`,
  )
  expect(t.adds()).toEqual([[BIN, 'workspace', 'add', '--data-dir', DATA, '--name', NAME, '--from', `${linked}/src`]])
})

test('macOS /private spellings of the same folder count as inside', async ($, on) => {
  const t = world($, on, { repo: { root: '/var/folders/x/work' } })
  await $.session.start({ ...START, cwd: '/var/folders/x/work' })
  t.cwd = '/private/var/folders/x/work'
  t.d.feeds.push(joinEvents())
  await t.run(`join ${TICKET}`)
  t.d.state = STATE.joined()
  await t.clock.settle()
  expect(await t.run('worktree')).toBe(movedAnswer('/private/var/folders/x/work'))
})

test('a reload between the join and the move: the repository kept in $.state guards the move', async ($, on) => {
  const kept = {
    'coroh.link': { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 3, transport: 'stream' } },
    'coroh.room': {
      shape: 'room-6',
      value: { role: 'guest', state: 'joined', hostName: HOST, locked: false, members: [], requests: [], session: { status: 'idle', tool_results: false }, exposure: [], bin: BIN, told: { join: true, end: false }, tools: true },
    },
    'coroh.workspace': { shape: 'workspace-1', value: { session: 'sess-1', repoRoot: ROOT } },
  }
  // $.session.repo now answers nothing: only the kept record names the repository.
  const t = world($, on, { state: STATE.joined(), kept, repo: null })
  await $.session.start(START)
  await t.clock.settle()
  expect(await t.run('worktree')).toBe(movedAnswer(ROOT))
  expect(t.adds().length).toBe(1)
})

test('with no record (a join by an older load) the repository is read again from $.session.repo()', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.kv.delete('coroh.workspace')
  expect(await t.run('worktree')).toBe(movedAnswer(ROOT))
})

// ---- Refusals: each a fixed sentence, nothing made ----------------------------------------------

test('not joined: no room, asking to join, or waiting for the pairing code', async ($, on) => {
  const t = world($, on)
  await $.session.start(START)
  expect(await t.run('worktree')).toBe(NOT_JOINED)
  t.d.feeds.push([{ n: 1, t: 'join', state: 'pending', code: '613 207', host_name: HOST }])
  await t.run(`join ${TICKET}`)
  t.d.state = STATE.pending()
  await t.clock.settle()
  expect(await t.run('worktree')).toBe(NOT_JOINED)
  expect(t.enters).toEqual([])
  nothingMoved(t)
})

test('no repository: a session whose join named none', async ($, on) => {
  const t = world($, on, { repo: null })
  await joined($, t)
  expect(await t.run('worktree')).toBe(NO_REPO)
  expect(t.enters).toEqual([])
  nothingMoved(t)
})

test('a different repository: the session\'s folder is in no checkout of the recorded repository', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.cwd = '/elsewhere/other'
  t.detect['/elsewhere/other'] = { root: '/elsewhere/other', mainRoot: null }
  expect(await t.run('worktree')).toBe(DIFFERENT_REPO)
  // A folder in no repository at all.
  t.cwd = '/tmp/plain'
  expect(await t.run('worktree')).toBe(DIFFERENT_REPO)
  // A linked worktree of ANOTHER repository.
  t.cwd = '/wt/x'
  t.detect['/wt/x'] = { root: '/wt/x', mainRoot: '/work/other' }
  expect(await t.run('worktree')).toBe(DIFFERENT_REPO)
  expect(t.enters).toEqual([])
  nothingMoved(t)
})

test('an ask from outside the recorded repository while armed (a shell cd) is refused, never passed on to the engine', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.from = '/elsewhere/repo'
  expect(await t.run('worktree')).toBe(DIFFERENT_REPO)
  expect(t.isolated).toEqual([{ deny: DIFFERENT_REPO }])
  nothingMoved(t)
})

test('already in a worktree session: the engine\'s refusal becomes the fixed sentence', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.enter = 'already'
  expect(await t.run('worktree')).toBe(IN_WORKTREE)
  nothingMoved(t)
})

test('already moved by coroh: a second /coroh worktree names the worktree and makes nothing', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  expect(await t.run('worktree')).toBe(movedAnswer(ROOT))
  expect(await t.run('worktree')).toBe(`this session already works in coroh's worktree at ${COPY}`)
  expect(t.enters.length).toBe(1)
  expect(t.adds().length).toBe(1)
})

test('an untrusted binary runs nothing: the usual trust sentence, and /coroh trust is armed with it', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.store.set('trusted_bins', [])
  const answer = await t.run('worktree')
  expect(answer).toBe(`coroh would run ${BIN} (set by COROH_BIN), which is not trusted yet, so nothing was run. If you put that binary there, type /coroh trust to allow it.`)
  expect(t.enters).toEqual([])
  nothingMoved(t)
  expect(await t.run('trust')).toBe(`trusted ${BIN}: /coroh share and /coroh join will run it`)
})

test('the one-shot refuses: its fixed code in the answer, the engine makes nothing', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.add = { exitCode: 1, deny: false, stdout: `${JSON.stringify({ error: 'exists_foreign', message: 'MARKER-ONESHOT-TEXT' })}\n` }
  const answer = await t.run('worktree')
  expect(answer).toBe('coroh could not make the worktree (exists_foreign); nothing was moved')
  expect(t.isolated).toEqual([{ deny: answer }])
  expect(t.engineMade).toEqual([])
  expect(t.workspace()?.moved).toBe(undefined)
})

test('a session in a copy coroh made of a host\'s code: the one-shot\'s clone_base answers WT_CLONE_BASE, and nothing moves', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.add = { exitCode: 1, deny: false, stdout: `${JSON.stringify({ error: 'clone_base', message: 'MARKER-ONESHOT-TEXT' })}\n` }
  const answer = await t.run('worktree')
  expect(answer).toBe(
    'this folder is a copy coroh made of a host\'s code, and a worktree of it would write the files the copy left out; nothing was moved',
  )
  expect(t.isolated).toEqual([{ deny: answer }])
  expect(t.engineMade).toEqual([])
  expect(t.workspace()?.moved).toBe(undefined)
})

test('at the session start, a staging folder a stopped copy left starts the sweep, even with no worktree kept', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/clone`] = [`.making-coroh-${'ab'.repeat(4)}-${'0123456789abcdef'}`]
  await $.session.start(START)
  await t.clock.settle()
  expect(t.runs.filter(r => r[1] === 'workspace')).toEqual([[BIN, 'workspace', 'sweep', '--data-dir', DATA]])
  expect(t.logs).toEqual([])
})

test('at the session start, a finished copy alone (no staging folder) starts nothing', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/clone`] = [`coroh-${'ab'.repeat(4)}`, `.coroh-${'ab'.repeat(4)}.lock`]
  await $.session.start(START)
  await t.clock.settle()
  expect(t.runs).toEqual([])
  expect(t.logs).toEqual([])
})

for (const [what, stdout] of [
  ['a path outside the data folder', { path: '/etc/x', branch: BRANCH, revision: REV }],
  ['a path with ..', { path: `${DATA}/wt/../wt/${NAME}`, branch: BRANCH, revision: REV }],
  ['a branch outside coroh/', { path: COPY, branch: 'main', revision: REV }],
  ['a revision that is not 40 hex', { path: COPY, branch: BRANCH, revision: 'HEAD' }],
  ['no JSON', 'MARKER-NOT-JSON'],
] as const) {
  test(`the one-shot answers ${what}: refused as bad_answer`, async ($, on) => {
    const t = world($, on)
    await joined($, t)
    t.add = { exitCode: 0, deny: false, stdout: typeof stdout === 'string' ? stdout : JSON.stringify(stdout) }
    expect(await t.run('worktree')).toBe('coroh could not make the worktree (bad_answer); nothing was moved')
    expect(t.engineMade).toEqual([])
    expect(t.workspace()?.moved).toBe(undefined)
  })
}

test('the one-shot cannot run at all: refused, never passed on to the engine', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.add = { ...t.add, deny: true }
  expect(await t.run('worktree')).toBe(FAILED)
  expect(t.isolated).toEqual([{ deny: FAILED }])
  expect(t.engineMade).toEqual([])
  expect(t.workspace()?.moved).toBe(undefined)
})

test('EnterWorktree throws: the fixed sentence, and the arm is cleared', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.enter = 'throw'
  expect(await t.run('worktree')).toBe(FAILED)
  await $.vcs.isolate({ name: NAME, from: ROOT, for: 'session', base: 'fresh' })
  expect(t.engineMade.map(e => e.name)).toEqual([NAME])
  expect(t.adds()).toEqual([])
})

test('no data folder: nothing is armed or called', async ($, on) => {
  const t = world($, on)
  t.dataDir = undefined
  await joined($, t)
  expect(await t.run('worktree')).toBe('coroh could not find its data folder; nothing was moved')
  expect(t.enters).toEqual([])
})

test('words after worktree are the usage line and move nothing', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  for (const args of ['worktree now', 'worktree leave now', 'worktree discard all', 'worktree MARKER-W2']) {
    const out = await t.run(args)
    expect(out).toBe(USAGE)
  }
  expect(t.enters).toEqual([])
})

// ---- Origins -------------------------------------------------------------------------------------

const NOT_PERSON = [
  { kind: 'sdk' },
  { kind: 'task-notification' },
  { kind: 'scheduled-trigger' },
  { kind: 'peer' },
  { kind: 'peer-send-message' },
  { kind: 'channel', server: 'slack' },
  { kind: 'unclassified' },
  { kind: 'plugin', name: 'other' },
] as const

for (const origin of NOT_PERSON) {
  test(`origin ${origin.kind}: /coroh worktree does nothing`, async ($, on) => {
    const t = world($, on)
    await joined($, t)
    const runs = t.runs.length
    expect(await t.run('worktree', origin)).toBe(FROM_PERSON_ONLY)
    expect(t.enters).toEqual([])
    expect(t.runs.length).toBe(runs)
    expect(t.workspace()?.moved).toBe(undefined)
  })
}

test('origin bridge (Remote Control) moves the session like the person\'s own Enter', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  expect(await t.run('worktree', { kind: 'bridge' })).toBe(movedAnswer(ROOT))
})

// ---- The pane -------------------------------------------------------------------------------------

for (const surface of SURFACES) {
  test(`pane (${surface}): where the session works, the shell note, and Copy cd command`, async ($, on) => {
    const t = world($, on)
    await joined($, t)
    const before = await roomTab($, surface)
    expect(await before.findAll({ type: 'Text', text: 'This session works in' })).toEqual([])
    await before.unmount()
    await t.run('worktree')
    const ui = await roomTab($, surface)
    expect((await ui.findAll({ type: 'Text', text: `This session works in ${COPY} on branch ${BRANCH}.` })).length).toBe(1)
    expect((await ui.findAll({ type: 'Text', text: 'Your own shell (! commands) and the Changes panel may still be in the old folder:' })).length).toBe(1)
    expect((await ui.findAll({ type: 'Text', text: `cd '${COPY}'` })).length).toBe(1)
    await ui.press({ key: 'copy-cd' })
    await ui.unmount()
    expect(t.copies).toEqual([`cd '${COPY}'`])
    expect(t.room().notice).toBe('cd command copied')
  })
}

test('a path with a quote is quoted for the shell in the cd command', async ($, on) => {
  const t = world($, on)
  const odd = `${DATA}/it's/wt/${NAME}`
  t.add = { exitCode: 0, deny: false, stdout: JSON.stringify({ path: odd, branch: BRANCH, revision: REV }) }
  await joined($, t)
  const answer = await t.run('worktree')
  expect(answer.includes(`run cd '${DATA}/it'\\''s/wt/${NAME}'`)).toBe(true)
})

// ==== C9b: status, release, leave, discard, room end, reopen, the start's notice ====

const STATUS_ARGV = [BIN, 'workspace', 'status', '--data-dir', DATA, '--name', NAME]
const releaseArgv = (path: string, discard = false) => [BIN, 'workspace', 'release', '--data-dir', DATA, '--name', NAME, '--path', path, ...(discard ? ['--discard'] : [])]
const REV2 = 'ab12'.repeat(10)
const NOT_IN_COPY = 'this session is not in a worktree coroh made; nothing changed'
const TOO_SOON = 'nothing was removed: this /coroh worktree discard came less than a second after the question it answers, too soon to have been read. Type /coroh worktree discard again to remove the worktree.'
const backNote = `\nYour own shell (! commands) and the Changes panel may still be in the worktree: run cd '${ROOT}'`
const LEFT = `This session left coroh's worktree and is back in ${ROOT}. The worktree stays at ${COPY} on branch ${BRANCH}, with everything in it. Start Claude Code in your repository with --worktree ${NAME} to open it again; there, /coroh worktree discard removes it.${backNote}`
const consent = (what?: string) =>
  `/coroh worktree discard removes coroh's worktree at ${COPY} and its branch ${BRANCH}` +
  (what ? `, with ${what}: they will be lost.` : '. It holds no changes and no commits of its own.') +
  ' Type /coroh worktree discard again to remove it.'
const DISCARDED = `coroh removed the worktree at ${COPY} and its branch; this session is back in ${ROOT}.${backNote}`
const STAYS = "The room ended; this session stays in coroh's worktree, which is yours."
const LEAVE_HINT = `/coroh worktree leave goes back to ${ROOT} and keeps the worktree; /coroh worktree discard removes it and its branch.`

/** A copy with one commit beyond its base and one changed file. */
function workStatus(): Record<string, unknown> {
  return { ...cleanStatus(), head: REV2, dirty: true, changes: [{ path: 'notes.txt', state: 'untracked' }], unpublished: 1, releasable: false }
}

/** Joined, then moved by /coroh worktree. */
async function moved($: Engine, t: W) {
  await joined($, t)
  expect(await t.run('worktree')).toBe(movedAnswer(ROOT))
  expect(t.cwd).toBe(COPY)
}

const runsOf = (t: W, verb: string) => t.runs.filter(r => r[1] === 'workspace' && r[2] === verb)

/** What the engine asks at a quit inside the copy: status, then (when clean, or after the dialog) release. */
async function quitAsks($: Engine, isDiscard: boolean) {
  const status = await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })
  const release = await $.vcs.release({ path: COPY, name: NAME, vcs: 'coroh', isDiscard, reason: 'the session is exiting' })
  return { status, release }
}

// ---- vcs.status and vcs.release: the one-shots, derived arguments only ----------------------

test('quit inside a clean copy: status reads clean (no dialog), release removes it, all through the one-shots with derived arguments', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  const runs = t.runs.length
  const { status, release } = await quitAsks($, false)
  expect(status).toEqual({ changes: [], unpublished: 0, revision: REV })
  expect(release).toEqual({ isReleased: true })
  expect(t.runs.slice(runs)).toEqual([STATUS_ARGV, releaseArgv(COPY)])
  // Run from the data folder: the session may still stand in the copy.
  expect(t.cwds.slice(runs)).toEqual([DATA, DATA])
  expect(t.engineStatus).toEqual([])
  expect(t.engineRelease).toEqual([])
  // The record no longer holds the move, so the pane stops naming it.
  expect(t.workspace()).toEqual({ session: 'sess-1', repoRoot: ROOT })
  const ui = await roomTab($, 'terminal')
  expect(await ui.findAll({ type: 'Text', text: 'This session works in' })).toEqual([])
  await ui.unmount()
})

test('quit inside a copy with a commit: status counts it (the engine asks the person), and release keeps it, even for the exit dialog\'s Remove', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st.json = workStatus()
  t.rel.json = { released: false, kept: `it has changes on branch ${BRANCH}`, branch: BRANCH }
  const runs = t.runs.length
  const { status, release } = await quitAsks($, true)
  expect(status).toEqual({ changes: [{ path: 'notes.txt', state: 'untracked' }], unpublished: 1, revision: REV2 })
  // isDiscard from anything but the person's two-step discard: no --discard.
  expect(release).toEqual({ kept: `it has changes on branch ${BRANCH}; coroh removes work only when you type /coroh worktree discard twice inside the worktree` })
  expect(t.runs.slice(runs)).toEqual([STATUS_ARGV, releaseArgv(COPY)])
  // Kept: the record still holds the move.
  expect(t.workspace()?.moved?.path).toBe(COPY)
  // Keep (no release asked) changes nothing either.
  t.rel.json = { released: false, kept: `it has changes on branch ${BRANCH}`, branch: BRANCH }
  expect(await $.vcs.release({ path: COPY, name: NAME, vcs: 'coroh', isDiscard: false, reason: 'the session is exiting' })).toEqual({ kept: `it has changes on branch ${BRANCH}` })
  expect(runsOf(t, 'release').every(r => !r.includes('--discard'))).toBe(true)
})

test('status: changes past the list, a dirty copy the one-shot listed nothing for, a copy already gone, a failure', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st.json = { ...workStatus(), unpublished: 1000, unpublished_more: true, changes_more: true }
  expect(await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })).toEqual({
    changes: [{ path: 'notes.txt', state: 'untracked' }],
    unpublished: 1001,
    revision: REV2,
  })
  t.st.json = { ...cleanStatus(), dirty: true, changes: [] }
  expect((await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })).changes).toEqual([{ path: '.', state: 'modified' }])
  // A malformed change is left out (a state the engine does not know, a path that is not a string).
  t.st.json = { ...cleanStatus(), dirty: true, changes: [{ path: 'ok.txt', state: 'added' }, { path: 'x', state: 'MARKER-STATE' }, { path: 7, state: 'added' }] }
  expect((await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })).changes).toEqual([{ path: 'ok.txt', state: 'added' }])
  t.st.json = { ...cleanStatus(), exists: false, head: null, branch: null }
  expect(await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })).toEqual({ changes: [], unpublished: 0 })
  t.st = { exitCode: 1, json: { error: 'record_mismatch', message: 'MARKER-ONESHOT-TEXT' } }
  expect(await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })).toEqual({ unknown: 'coroh could not read its worktree (record_mismatch)' })
})

test('release: a one-shot that refuses or cannot run keeps the copy with a fixed reason', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.rel = { exitCode: 1, deny: false, json: { error: 'path_mismatch', message: 'MARKER-ONESHOT-TEXT' } }
  expect(await $.vcs.release({ path: '/elsewhere', name: NAME, vcs: 'coroh', isDiscard: false, reason: 'x' })).toEqual({
    kept: 'coroh could not check its worktree (path_mismatch), so it is kept',
  })
  expect(runsOf(t, 'release').at(-1)).toEqual(releaseArgv('/elsewhere'))
  t.rel = { exitCode: 0, deny: true, json: {} }
  expect(await $.vcs.release({ path: COPY, name: NAME, vcs: 'coroh', isDiscard: false, reason: 'x' })).toEqual({
    kept: 'coroh could not check its worktree (no_run), so it is kept',
  })
  expect(t.workspace()?.moved?.path).toBe(COPY)
})

test('status and release pass on (and run nothing) for a name that is not coroh\'s, an agent\'s copy, or an untrusted binary', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  const runs = t.runs.length
  for (const name of ['feature', 'coroh-xyz', 'coroh-bbbbbbbb-2', `${NAME}/x`]) {
    expect(await $.vcs.status({ path: COPY, name, vcs: 'coroh' })).toEqual({ unknown: 'not a Git folder of this session' })
    expect(await $.vcs.release({ path: COPY, name, vcs: 'coroh', isDiscard: true, reason: 'x' })).toEqual({ kept: 'a mod made this working copy' })
  }
  expect(await $.vcs.release({ path: COPY, name: NAME, vcs: 'coroh', agentId: 'a1', isDiscard: true, reason: 'x' })).toEqual({ kept: 'a mod made this working copy' })
  expect(t.runs.length).toBe(runs)
  expect(t.engineRelease.length).toBe(5)
})

test('an untrusted binary at exit: status and release pass on to the engine, which keeps a mod\'s copy', async ($, on) => {
  const t = world($, on)
  await $.session.start(START)
  t.store.set('trusted_bins', [])
  const { status, release } = await quitAsks($, true)
  expect(status).toEqual({ unknown: 'not a Git folder of this session' })
  expect(release).toEqual({ kept: 'a mod made this working copy' })
  expect(runsOf(t, 'status')).toEqual([])
  expect(runsOf(t, 'release')).toEqual([])
})

test('the model\'s own ExitWorktree remove with discard_changes: no --discard, so a copy with work is kept', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st.json = workStatus()
  t.rel.json = { released: false, kept: `it has changes on branch ${BRANCH}`, branch: BRANCH }
  const r: any = await $.tool.call({ tool: 'ExitWorktree', action: 'remove', discard_changes: true } as any)
  expect(r.isError).toBe(undefined)
  expect(t.releaseAnswers).toEqual([{ kept: `it has changes on branch ${BRANCH}; coroh removes work only when you type /coroh worktree discard twice inside the worktree` }])
  expect(runsOf(t, 'release')).toEqual([releaseArgv(COPY)])
  // The session left the copy: the pane stops naming it.
  expect(t.workspace()?.moved).toBe(undefined)
})

// ---- /coroh worktree leave -------------------------------------------------------------------

for (const origin of [CMD.origin, { kind: 'bridge' }, ...NOT_PERSON]) {
  test(`/coroh worktree leave from ${origin.kind}: ExitWorktree keep, the copy stays, and the answer says where it is`, async ($, on) => {
    const t = world($, on)
    await moved($, t)
    const runs = t.runs.length
    expect(await t.run('worktree leave', origin)).toBe(LEFT)
    expect(t.exits).toEqual([{ tool: 'ExitWorktree', action: 'keep' }])
    expect(t.runs.length).toBe(runs)
    expect(t.workspace()).toEqual({ session: 'sess-1', repoRoot: ROOT })
  })
}

test('/coroh worktree leave outside coroh\'s worktree: nothing is called', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  expect(await t.run('worktree leave')).toBe(NOT_IN_COPY)
  // A worktree that is not coroh's (the engine's own, or another name under the data folder).
  for (const cwd of [`${ROOT}/.claude/worktrees/feature`, `${DATA}/wt/feature`, `${DATA}/wt`, `${DATA}/wtx/${NAME}`]) {
    t.cwd = cwd
    expect(await t.run('worktree leave')).toBe(NOT_IN_COPY)
  }
  expect(t.exits).toEqual([])
  // In coroh's copy, but the engine knows of no worktree session (a resume after Claude Code stopped).
  t.cwd = `${COPY}/src`
  t.exitMode = 'noop'
  expect(await t.run('worktree leave')).toBe(
    "this session was reopened in coroh's worktree after Claude Code stopped, so it can't go back from here; nothing changed. Quit, then start Claude Code in your repository.",
  )
})

// ---- /coroh worktree discard: the person's, in two steps -------------------------------------

test('/coroh worktree discard: the first run shows what is lost and removes nothing; the second, a second later, removes it with --discard', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st.json = workStatus()
  const runs = t.runs.length
  expect(await t.run('worktree discard')).toBe(consent('1 commit beyond where it started and 1 changed file'))
  expect(t.runs.slice(runs)).toEqual([STATUS_ARGV])
  expect(t.exits).toEqual([])
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(DISCARDED)
  expect(t.exits).toEqual([{ tool: 'ExitWorktree', action: 'remove', discard_changes: true }])
  expect(runsOf(t, 'release')).toEqual([releaseArgv(COPY, true)])
  expect(t.releaseAnswers).toEqual([{ isReleased: true }])
  expect(t.workspace()).toEqual({ session: 'sess-1', repoRoot: ROOT })
  // Disarmed: a later isDiscard from anything else passes no --discard.
  await $.vcs.release({ path: COPY, name: NAME, vcs: 'coroh', isDiscard: true, reason: 'x' })
  expect(runsOf(t, 'release').at(-1)).toEqual(releaseArgv(COPY))
})

test('/coroh worktree discard of a clean copy still takes both steps', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  expect(await t.run('worktree discard')).toBe(consent())
  expect(t.exits).toEqual([])
  await t.clock.advance(1500)
  expect(await t.run('worktree discard')).toBe(DISCARDED)
})

test('/coroh worktree discard: a second run under a second is too soon and restarts the clock; one after five minutes asks again', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st.json = workStatus()
  await t.run('worktree discard')
  await t.clock.advance(400)
  expect(await t.run('worktree discard')).toBe(TOO_SOON)
  await t.clock.advance(800)
  // Only 0.8 s since the refused one.
  expect(await t.run('worktree discard')).toBe(TOO_SOON)
  expect(t.exits).toEqual([])
  await t.clock.advance(5 * 60_000 + 1)
  expect(await t.run('worktree discard')).toBe(consent('1 commit beyond where it started and 1 changed file'))
  expect(t.exits).toEqual([])
  expect(runsOf(t, 'release')).toEqual([])
})

test('/coroh worktree discard: work added between the steps shows the consent again, as a new first step', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  await t.run('worktree discard')
  t.st.json = workStatus()
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(`The worktree changed since you were asked. ${consent('1 commit beyond where it started and 1 changed file')}`)
  expect(t.exits).toEqual([])
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(DISCARDED)
})

test('/coroh worktree discard: any other /coroh run between the steps drops the first', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  for (const between of ['stop', 'worktree leave now', 'code', 'worktree']) {
    await t.run('worktree discard')
    await t.clock.advance(1000)
    await t.run(between)
    await t.clock.advance(1000)
    expect(await t.run('worktree discard')).toBe(consent())
    await t.clock.advance(1000)
    t.exits = []
    // Each loop starts over from a first step.
    await t.run(between)
  }
  expect(runsOf(t, 'release')).toEqual([])
})

for (const origin of NOT_PERSON) {
  test(`origin ${origin.kind}: /coroh worktree discard does nothing, and neither spends nor makes the person's first step`, async ($, on) => {
    const t = world($, on)
    await moved($, t)
    const runs = t.runs.length
    expect(await t.run('worktree discard', origin)).toBe(FROM_PERSON_ONLY)
    expect(t.runs.length).toBe(runs)
    // Not a first step: the person's next run is.
    await t.clock.advance(1000)
    expect(await t.run('worktree discard')).toBe(consent())
    await t.clock.advance(1000)
    // Nor a second step.
    expect(await t.run('worktree discard', origin)).toBe(FROM_PERSON_ONLY)
    expect(t.exits).toEqual([])
    expect(await t.run('worktree discard')).toBe(DISCARDED)
  })
}

test('/coroh worktree discard where the engine will not remove it: the session was reopened into the copy, or is in none', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.exitMode = 'owner'
  await t.run('worktree discard')
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(
    "this session did not enter coroh's worktree itself (it was reopened after Claude Code stopped), so it can't remove it from here; nothing was removed. " +
      `Quit, then start Claude Code in your repository with --worktree ${NAME}: there, /coroh worktree discard removes it.`,
  )
  expect(runsOf(t, 'release')).toEqual([])
  // After a hard kill and `--resume ID`: the engine will not remove a mod's copy it can't check.
  for (const mode of ['resumed', 'noop'] as const) {
    t.exitMode = mode
    await t.clock.advance(1000)
    await t.run('worktree discard')
    await t.clock.advance(1000)
    expect(await t.run('worktree discard')).toContain("this session did not enter coroh's worktree itself")
  }
  // No worktree session at all: the same.
  t.exitMode = 'noop'
  await t.clock.advance(1000)
  await t.run('worktree discard')
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toContain("this session did not enter coroh's worktree itself")
  expect(runsOf(t, 'release')).toEqual([])
  t.cwd = ROOT
  expect(await t.run('worktree discard')).toBe(NOT_IN_COPY)
})

test('/coroh worktree discard: a release the one-shot refuses keeps the copy and says so', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.rel = { exitCode: 1, deny: false, json: { error: 'record_mismatch' } }
  await t.run('worktree discard')
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(`the session left the worktree, but coroh kept it at ${COPY} (record_mismatch); nothing was removed.${backNote}`)
  expect(runsOf(t, 'release')).toEqual([releaseArgv(COPY, true)])
})

test('/coroh worktree discard with an untrusted binary runs nothing', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.store.set('trusted_bins', [])
  const runs = t.runs.length
  expect(await t.run('worktree discard')).toBe(
    `coroh would run ${BIN} (set by COROH_BIN), which is not trusted yet, so nothing was run. If you put that binary there, type /coroh trust to allow it.`,
  )
  expect(t.runs.length).toBe(runs)
})

// ---- The room ends: the session stays where it is ---------------------------------------------

for (const surface of SURFACES) {
  test(`room end (${surface}): the session stays in the copy, and the pane says so and how to go back`, async ($, on) => {
    const t = world($, on)
    await moved($, t)
    const ui0 = await roomTab($, surface)
    expect((await ui0.findAll({ type: 'Text', text: LEAVE_HINT })).length).toBe(1)
    expect(await ui0.findAll({ type: 'Text', text: STAYS })).toEqual([])
    await ui0.unmount()
    t.d.state = { ...STATE.joined(), state: 'ended', ended: { reason: 'host_closed' } }
    t.d.feeds.push([{ n: 9, t: 'ended', reason: 'host_closed' }])
    await t.clock.advance(600)
    await t.clock.settle()
    expect(t.room().state).toBe('ended')
    // Nothing moved the session or touched the copy.
    expect(t.exits).toEqual([])
    expect(t.cwd).toBe(COPY)
    expect(runsOf(t, 'release')).toEqual([])
    expect(t.workspace()?.moved?.path).toBe(COPY)
    const ui = await roomTab($, surface)
    expect((await ui.findAll({ type: 'Text', text: STAYS })).length).toBe(1)
    expect((await ui.findAll({ type: 'Text', text: `This session works in ${COPY} on branch ${BRANCH}.` })).length).toBe(1)
    expect((await ui.findAll({ type: 'Text', text: LEAVE_HINT })).length).toBe(1)
    await ui.unmount()
    // And leave still works after the end.
    expect(await t.run('worktree leave')).toBe(LEFT)
  })
}

// ---- A kept copy asked for again: launch, resume, re-entry by name -----------------------------

test('a launch-time ask for a recorded name answers the kept copy through add --existing, and makes nothing', async ($, on) => {
  const t = world($, on, { bare: false })
  t.files.add(`${COPY}.json`)
  t.files.add(`${COPY}/.git`)
  // Before session.start, as `claude --worktree NAME` and `--resume ID --worktree NAME` ask.
  const r = await $.vcs.isolate({ name: NAME, from: ROOT, for: 'session', base: 'fresh' })
  expect(r).toEqual({ path: COPY, vcs: 'coroh', branch: BRANCH, revision: REV })
  expect(t.runs).toEqual([[BIN, 'workspace', 'add', '--existing', '--data-dir', DATA, '--name', NAME, '--from', ROOT]])
  expect(t.cwds).toEqual([DATA])
  expect(t.engineMade).toEqual([])
  // No session id was recorded.
  expect(t.workspace()).toBe(undefined)
})

test('a recorded name passes on when the copy is not there, its record is not, the one-shot refuses, or it answers a new copy', async ($, on) => {
  const t = world($, on)
  const ask = () => $.vcs.isolate({ name: NAME, from: ROOT, for: 'session', base: 'fresh' })
  expect((await ask()).vcs).toBe('git')
  t.files.add(`${COPY}.json`)
  expect((await ask()).vcs).toBe('git')
  expect(t.runs).toEqual([])
  t.files.add(`${COPY}/.git`)
  t.existing = { exitCode: 1, json: { error: 'other_repo' } }
  expect((await ask()).vcs).toBe('git')
  t.existing = { exitCode: 0, json: { path: COPY, branch: BRANCH, revision: REV, existing: false } }
  expect((await ask()).vcs).toBe('git')
  t.existing = { exitCode: 0, json: { path: '/etc/x', branch: BRANCH, revision: REV, existing: true } }
  expect((await ask()).vcs).toBe('git')
  expect(t.engineMade.length).toBe(5)
  // An agent's ask under the name, and an untrusted binary.
  t.existing = { exitCode: 0, json: { path: COPY, branch: BRANCH, revision: REV, existing: true } }
  expect((await $.vcs.isolate({ name: NAME, from: ROOT, for: 'agent', agentId: 'a1', base: 'head' })).vcs).toBe('git')
  t.store.set('trusted_bins', [])
  const runs = t.runs.length
  expect((await ask()).vcs).toBe('git')
  expect(t.runs.length).toBe(runs)
})

test('a name that is not coroh\'s is passed on before anything is read', async ($, on) => {
  const t = world($, on)
  t.files.add(`${DATA}/wt/feature.json`)
  for (const name of ['feature', 'coroh-1234', 'coroh-bbbbbbbb-2', 'COROH-BBBBBBBB']) {
    expect((await $.vcs.isolate({ name, from: ROOT, for: 'session', base: 'fresh' })).vcs).toBe('git')
  }
  expect(t.runs).toEqual([])
})

// ---- The next start: kept copies are named ------------------------------------------------

test('the start names each copy coroh kept: where, on which branch, what it holds, how to open or remove it', async ($, on) => {
  const t = world($, on)
  const OTHER = 'coroh-cccccccc'
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME, `${OTHER}.json`, OTHER, 'stray.json', 'coroh-dddddddd']
  t.st.json = workStatus()
  await $.session.start(START)
  await t.clock.settle()
  expect(runsOf(t, 'status').map(r => r[6])).toEqual([NAME, OTHER])
  expect(t.logs).toEqual([
    `coroh kept a worktree with your work at ${COPY} on branch ${BRANCH}: 1 commit beyond where it started and 1 changed file. Start Claude Code in your repository with --worktree ${NAME} to open it; there, /coroh worktree discard removes it.`,
    `coroh kept a worktree with your work at ${DATA}/wt/${OTHER} on branch ${BRANCH}: 1 commit beyond where it started and 1 changed file. Start Claude Code in your repository with --worktree ${OTHER} to open it; there, /coroh worktree discard removes it.`,
  ])
})

test('the start: a clean kept copy, a gone one, an untrusted binary', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  await $.session.start(START)
  await t.clock.settle()
  expect(t.logs).toEqual([
    `coroh kept a worktree at ${COPY} on branch ${BRANCH}; it holds no changes and no commits of its own. Start Claude Code in your repository with --worktree ${NAME} to open it; quitting there removes it.`,
  ])
})

test('the start in the kept copy itself (a resume into it) does not name that copy', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  t.cwd = `${COPY}/src`
  await $.session.start(START)
  await t.clock.settle()
  expect(t.logs).toEqual([])
})

test('the start with a record whose copy is gone says nothing', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`]
  t.st.json = { ...cleanStatus(), exists: false }
  await $.session.start(START)
  await t.clock.settle()
  expect(t.logs).toEqual([])
})

test('the start with an untrusted binary names the copy without running anything', async ($, on) => {
  const t = world($, on)
  t.store.set('trusted_bins', [])
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  t.files.add(`${COPY}/.git`)
  await $.session.start(START)
  await t.clock.settle()
  expect(t.runs).toEqual([])
  expect(t.logs).toEqual([`coroh kept a worktree at ${COPY}. Start Claude Code in your repository with --worktree ${NAME} to open it.`])
})

test('the start with nothing kept says nothing and runs nothing; with only trash left it runs the sweep', async ($, on) => {
  const t = world($, on)
  await $.session.start(START)
  await t.clock.settle()
  expect(t.logs).toEqual([])
  expect(t.runs).toEqual([])
})

test('the start with only trash left runs the sweep, and says nothing', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/wt`] = []
  t.dirs[`${DATA}/trash`] = [`${NAME}-1-2-3`]
  await $.session.start(START)
  await t.clock.settle()
  expect(t.runs).toEqual([[BIN, 'workspace', 'sweep', '--data-dir', DATA]])
  expect(t.logs).toEqual([])
})

test('/coroh worktree again after a leave: the kept copy is entered again, and the answer says it is the one kept', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  expect(await t.run('worktree leave')).toBe(LEFT)
  t.add = { exitCode: 0, deny: false, stdout: `${JSON.stringify({ path: COPY, branch: BRANCH, revision: REV2, existing: true })}\n` }
  expect(await t.run('worktree')).toBe(`${cdNotice(COPY, BRANCH)}\nIt is the worktree coroh kept for this room, with everything you left in it.`)
  expect(t.workspace()?.moved).toEqual({ path: COPY, branch: BRANCH, revision: REV2, from: ROOT })
})

test('leave forgets the move when the engine spells the copy through a symlink (/private/var and /var)', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  const held = t.kv.get('coroh.workspace')!
  const v = held.value as any
  held.value = { ...v, value: { ...v.value, moved: { ...v.value.moved, path: `/private${COPY}` } } }
  expect(await t.run('worktree leave')).toBe(LEFT)
  expect(t.workspace()).toEqual({ session: 'sess-1', repoRoot: ROOT })
})

// ---- Fixed-sentence paths not reached above ------------------------------------------------

const NOT_COROHS = 'the session moved into a worktree that coroh did not make; coroh made nothing'
const LEAVE_FAILED = 'the session could not leave the worktree; nothing changed'
const DISCARD_FAILED = 'the worktree could not be removed; coroh deleted nothing'

test('EnterWorktree succeeds but its ask was answered below coroh (another name): WT_NOT_COROHS, nothing recorded', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  t.askName = 'worktree-slug'
  expect(await t.run('worktree')).toBe(NOT_COROHS)
  expect(t.adds()).toEqual([])
  expect(t.engineMade.map(e => e.name)).toEqual(['worktree-slug'])
  expect(t.workspace()?.moved).toBe(undefined)
})

for (const mode of ['throw', 'deny'] as const) {
  test(`/coroh worktree leave where ExitWorktree ${mode === 'throw' ? 'throws' : 'is refused'}: WT_LEAVE_FAILED, the move is still recorded and nothing is let go`, async ($, on) => {
    const t = world($, on)
    t.pid = '4242'
    await moved($, t)
    const runs = t.runs.length
    t.exitMode = mode
    expect(await t.run('worktree leave')).toBe(LEAVE_FAILED)
    expect(t.exits).toEqual([{ tool: 'ExitWorktree', action: 'keep' }])
    expect(t.workspace()?.moved?.path).toBe(COPY)
    expect(t.runs.length).toBe(runs)
    // The pane still names the worktree.
    const ui = await roomTab($, 'terminal')
    expect((await ui.findAll({ type: 'Text', text: `This session works in ${COPY} on branch ${BRANCH}.` })).length).toBe(1)
    await ui.unmount()
  })
}

for (const mode of ['throw', 'deny'] as const) {
  test(`/coroh worktree discard where ExitWorktree remove ${mode === 'throw' ? 'throws' : 'is refused'} before any release: DISCARD_FAILED`, async ($, on) => {
    const t = world($, on)
    await moved($, t)
    await t.run('worktree discard')
    await t.clock.advance(1000)
    t.exitMode = mode
    expect(await t.run('worktree discard')).toBe(DISCARD_FAILED)
    expect(runsOf(t, 'release')).toEqual([])
    expect(t.workspace()?.moved?.path).toBe(COPY)
    // Disarmed: a later isDiscard passes no --discard.
    await $.vcs.release({ path: COPY, name: NAME, vcs: 'coroh', isDiscard: true, reason: 'x' })
    expect(runsOf(t, 'release').at(-1)).toEqual(releaseArgv(COPY))
  })
}

test('/coroh worktree discard whose status one-shot fails: its code in a fixed sentence, no first step set', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st = { exitCode: 1, json: { error: 'record_mismatch', message: 'MARKER-ONESHOT-TEXT' } }
  expect(await t.run('worktree discard')).toBe('coroh could not read the worktree (record_mismatch); nothing was removed')
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe('coroh could not read the worktree (record_mismatch); nothing was removed')
  expect(t.exits).toEqual([])
  // Readable again: a first step, not a removal.
  t.st = { exitCode: 0, json: cleanStatus() }
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(consent())
  expect(t.exits).toEqual([])
})

test('Copy cd command where the surface could not copy: CD_NOT_COPIED in the pane', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  await t.run('worktree')
  t.copyOk = false
  const ui = await roomTab($, 'desktop')
  await ui.press({ key: 'copy-cd' })
  await ui.unmount()
  expect(t.copies).toEqual([`cd '${COPY}'`])
  expect(t.room().notice).toBe('could not copy here: select the cd command above')
})

// ---- Work kept beyond HEAD (review finding: a discard after HEAD left coroh's branch) ----------

test('/coroh worktree discard with HEAD back at the base and a commit left on the branch: the question counts it', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  // `git checkout --detach main` after committing on coroh/…: the one-shot
  // counts the branch's commit and says where the branch points.
  t.st.json = { ...cleanStatus(), branch: null, unpublished: 1, recorded_tip: REV2, releasable: false }
  expect(await t.run('worktree discard')).toBe(consent('1 commit beyond where it started'))
  // The branch moved between the steps (same count): asked again.
  t.st.json = { ...cleanStatus(), branch: null, unpublished: 1, recorded_tip: 'cd34'.repeat(10), releasable: false }
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(`The worktree changed since you were asked. ${consent('1 commit beyond where it started')}`)
  expect(t.exits).toEqual([])
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(DISCARDED)
})

test('a quit with HEAD back at the base and a commit left on the branch: status counts it, so the engine asks', async ($, on) => {
  const t = world($, on)
  await moved($, t)
  t.st.json = { ...cleanStatus(), branch: null, unpublished: 1, recorded_tip: REV2, releasable: false }
  expect(await $.vcs.status({ path: COPY, name: NAME, vcs: 'coroh', since: REV })).toEqual({ changes: [], unpublished: 1, revision: REV })
})

// ---- A `coroh workspace add` stopped part way ------------------------------------------------

test('the move gives the one-shot as long as $.process.run allows', async ($, on) => {
  const t = world($, on)
  await joined($, t)
  await t.run('worktree')
  const i = t.runs.findIndex(r => r[1] === 'workspace' && r[2] === 'add')
  expect(t.timeouts[i]).toBe(600_000)
})

test('the start clears a copy whose add was stopped part way, and says so', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  t.st.json = { ...cleanStatus(), unfinished: true, head: null, branch: null, releasable: false }
  t.rel.json = { released: true, branch_deleted: null }
  await $.session.start(START)
  await t.clock.settle()
  expect(runsOf(t, 'release')).toEqual([releaseArgv(COPY)])
  expect(t.logs).toEqual([`coroh removed a worktree it had not finished making at ${COPY} (its run was stopped part way); nothing of yours was in it.`])
})

test('the start: an unfinished copy the release could not clear is not offered', async ($, on) => {
  const t = world($, on)
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  t.st.json = { ...cleanStatus(), unfinished: true, head: null, branch: null, releasable: false }
  t.rel = { exitCode: 1, deny: false, json: { error: 'busy' } }
  await $.session.start(START)
  await t.clock.settle()
  expect(runsOf(t, 'release').length).toBe(1)
  expect(t.logs).toEqual([])
})

// ---- One session per copy (review finding: a second session's quit removed the first's copy) --

const PID = '4242'
const WT_IN_USE = "another Claude Code session is working in coroh's worktree for this room; nothing was moved"

test('with CLAUDE_PID: every one-shot is told which Claude Code process asks', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  await moved($, t)
  expect(t.adds()[0]).toEqual([BIN, 'workspace', 'add', '--data-dir', DATA, '--name', NAME, '--from', ROOT, '--pid', PID])
  await quitAsks($, false)
  expect(runsOf(t, 'status').at(-1)).toEqual([...STATUS_ARGV, '--pid', PID])
  expect(runsOf(t, 'release').at(-1)).toEqual([...releaseArgv(COPY), '--pid', PID])
})

test('the move into a copy another live session holds: WT_IN_USE, never passed on to the engine', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  await joined($, t)
  t.add = { exitCode: 1, deny: false, stdout: `${JSON.stringify({ error: 'in_use', message: 'MARKER-ONESHOT-TEXT' })}\n` }
  expect(await t.run('worktree')).toBe(WT_IN_USE)
  expect(t.isolated).toEqual([{ deny: WT_IN_USE }])
  expect(t.engineMade).toEqual([])
  expect(t.workspace()?.moved).toBe(undefined)
})

test('a launch-time ask for a copy another live session holds is refused, not passed on', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  t.files.add(`${COPY}.json`)
  t.files.add(`${COPY}/.git`)
  t.existing = { exitCode: 1, json: { error: 'in_use' } }
  expect(await $.vcs.isolate({ name: NAME, from: ROOT, for: 'session', base: 'fresh' })).toEqual({ deny: WT_IN_USE })
  expect(t.runs).toEqual([[BIN, 'workspace', 'add', '--existing', '--data-dir', DATA, '--name', NAME, '--from', ROOT, '--pid', PID]])
  expect(t.engineMade).toEqual([])
})

test('a quit in a copy another live session holds: status unknown and release kept, so nothing is removed', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  await moved($, t)
  t.st.json = { ...cleanStatus(), in_use: true, releasable: false }
  t.rel.json = { released: false, in_use: true, kept: 'MARKER-ONESHOT-TEXT' }
  const { status, release } = await quitAsks($, true)
  expect(status).toEqual({ unknown: "another Claude Code session is working in coroh's worktree" })
  expect(release).toEqual({ kept: 'another Claude Code session is working in it, so it is kept' })
  expect(t.workspace()?.moved?.path).toBe(COPY)
})

test('/coroh worktree discard of a copy another live session holds removes nothing', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  await moved($, t)
  t.st.json = { ...cleanStatus(), in_use: true, releasable: false }
  const answer = `another Claude Code session is working in coroh's worktree at ${COPY}, so coroh will not remove it; nothing was removed`
  expect(await t.run('worktree discard')).toBe(answer)
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(answer)
  expect(t.exits).toEqual([])
  expect(runsOf(t, 'release')).toEqual([])
  // And a discard whose release finds it held keeps it, saying why.
  t.st.json = cleanStatus()
  t.rel.json = { released: false, in_use: true, kept: 'MARKER-ONESHOT-TEXT' }
  await t.clock.advance(1000)
  await t.run('worktree discard')
  await t.clock.advance(1000)
  expect(await t.run('worktree discard')).toBe(`the session left the worktree, but coroh kept it at ${COPY} (in_use); nothing was removed.${backNote}`)
})

test('the start names a copy another live session holds as in use, without offering to open it', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  t.st.json = { ...cleanStatus(), in_use: true, releasable: false }
  await $.session.start(START)
  await t.clock.settle()
  expect(t.logs).toEqual([`coroh's worktree at ${COPY} is in use by another Claude Code session.`])
  expect(runsOf(t, 'status').at(-1)).toEqual([...STATUS_ARGV, '--pid', PID])
})

test('leaving lets go of the copy (the command, and the hook after any ExitWorktree, each drop this process\'s hold)', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  await moved($, t)
  expect(await t.run('worktree leave')).toBe(LEFT)
  const holds = runsOf(t, 'hold')
  expect(holds.length).toBeGreaterThan(0)
  for (const r of holds) expect(r).toEqual([BIN, 'workspace', 'hold', '--data-dir', DATA, '--name', NAME, '--pid', PID, '--drop'])
})

test('the model\'s own ExitWorktree keep lets go of the copy too', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  await moved($, t)
  await $.tool.call({ tool: 'ExitWorktree', action: 'keep' } as any)
  expect(runsOf(t, 'hold')).toEqual([[BIN, 'workspace', 'hold', '--data-dir', DATA, '--name', NAME, '--pid', PID, '--drop']])
})

test('a start inside the kept copy (a resume into it) holds it for this session', async ($, on) => {
  const t = world($, on)
  t.pid = PID
  t.dirs[`${DATA}/wt`] = [`${NAME}.json`, NAME]
  t.cwd = `${COPY}/src`
  await $.session.start(START)
  await t.clock.settle()
  expect(runsOf(t, 'hold')).toEqual([[BIN, 'workspace', 'hold', '--data-dir', DATA, '--name', NAME, '--pid', PID]])
  expect(t.logs).toEqual([])
})
