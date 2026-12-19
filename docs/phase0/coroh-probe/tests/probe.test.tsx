import { expect, mock, test } from 'claude-code/testing'

const DATA = '/data/coroh-probe'
const ROOT_FROM = '/work/repo'
const SURFACES = ['terminal', 'desktop'] as const

const PANE = {
  plugin: 'coroh-probe',
  component: 'Pane',
  requestId: 'coroh-probe',
  props: {
    title: 'coroh probe',
    isFocused: true,
    bodyColumns: 60,
    placement: 'dock',
    scroll: { offset: 0, bodyRows: 20 },
    view: {},
  },
} as const

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]

const ok = (stdout = '') => ({
  value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false },
})

/** Stand-ins for the engine beneath the mod. */
function engine(on: On, onLog: (text: string) => void = () => {}) {
  const written: Record<string, string> = {}
  const runs: (readonly string[])[] = []
  const tools: Record<string, unknown>[] = []
  mock.store(on)
  mock.env(on, { USER: 'tester', PATH: '/usr/bin:/bin' })
  on('clock.now', () => ({ value: 1_700_000_000_000 }))
  on('ui.log', (_, e) => {
    onLog(String(e.text))
    return { value: undefined }
  })
  on('process.hookEnv', () => ({ value: { CLAUDE_PLUGIN_DATA: DATA, CLAUDE_PLUGIN_ROOT: '/plugin' } }))
  on('fs.write', (_, e) => {
    written[e.path] = e.base64 === undefined ? e.text : '(bytes)'
    return { value: undefined }
  })
  on('fs.exists', (_, e) => ({ value: e.path in written }))
  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.root', () => ({ value: ROOT_FROM }))
  on('session.cwd', () => ({ value: ROOT_FROM }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('process.run', (_, e) => {
    runs.push(e.argv)
    if (e.argv.includes('rev-parse') && e.argv.includes('HEAD')) return ok('abc123\n')
    if (e.argv.includes('status')) return ok(' M a.txt\n?? new.txt\n')
    return ok(`${ROOT_FROM}\n`)
  })
  on('tool.call', (_, e) => {
    tools.push(e as unknown as Record<string, unknown>)
    return { result: { worktreePath: `${DATA}/copies/x`, message: 'entered' } }
  })
  return { written, runs, tools }
}

test('the pane holds a chat Input and a list, on terminal and desktop', async ($, on) => {
  engine(on)
  for (const surface of SURFACES) {
    const ui = await $.ui.mount({ ...PANE, surface })
    expect(await ui.find({ type: 'Input', key: 'chat' })).toBeDefined()
    await ui.input({ key: 'chat', text: `hello from ${surface}` })
    const row = await ui.find({ type: 'Text', text: `chat: hello from ${surface}` })
    expect(row).toBeDefined()
    expect(await ui.find({ type: 'Text', text: new RegExp(`coroh probe · ${surface}`) })).toBeDefined()
    await ui.unmount()
  }
})

test('a ticker child streams lines into the pane', async ($, on) => {
  let ended!: () => void
  const done = new Promise<void>(r => (ended = r))
  engine(on, text => text.includes('spawn: loop ended') && ended())
  let spawned: readonly string[] = []
  on('process.spawn', async function* (_, e) {
    spawned = e.argv
    yield { stream: 'stdout' as const, text: 'tick 1\n' }
    yield { stream: 'stdout' as const, text: 'tick 2\n' }
    return { value: { code: 0, signal: null } }
  })
  await $.session.start({ cwd: ROOT_FROM, surface: 'terminal', isInteractive: true })
  const out = await $.command.run({ command: 'probe', args: 'spawn', ...CMD })
  expect(out.text).toBe('spawned ticker')
  await done
  expect(spawned[1]).toMatch(/scripts\/ticker\.sh$/)
  for (const surface of SURFACES) {
    const ui = await $.ui.mount({ ...PANE, surface })
    const all = (await ui.findAll({ type: 'Text' })).map(t => t.text)
    expect(all).toContain('tick stdout tick 2')
    expect(await ui.find({ type: 'Text', text: /spawn loop ended/ })).toBeDefined()
    await ui.unmount()
  }
})

test('vcs.isolate for the session answers a copy the mod made; list, status and release follow it', async ($, on) => {
  const eng = engine(on)
  // What core would make, were the mod to pass on.
  on('vcs.isolate', () => ({ deny: 'core was asked' }))
  on('vcs.list', () => [])

  const made = await $.vcs.isolate({ name: 'coroh-probe-1', from: ROOT_FROM, for: 'session', base: 'head' })
  expect(made).toEqual({ path: `${DATA}/copies/coroh-probe-1`, vcs: 'coroh', branch: 'coroh/probe', revision: 'abc123' })
  expect(eng.runs).toContainEqual(['git', '-C', ROOT_FROM, 'worktree', 'add', '--detach', `${DATA}/copies/coroh-probe-1`, 'HEAD'])

  // Another name is not ours: core answers.
  expect(await $.vcs.isolate({ name: 'other', from: ROOT_FROM, for: 'session', base: 'head' })).toEqual({ deny: 'core was asked' })

  const listed = await $.vcs.list({ path: ROOT_FROM })
  expect(listed).toContainEqual({ path: `${DATA}/copies/coroh-probe-1`, vcs: 'coroh', branch: 'coroh/probe' })

  const status = await $.vcs.status({ path: `${DATA}/copies/coroh-probe-1`, name: 'coroh-probe-1', vcs: 'coroh' })
  expect(status).toEqual({
    changes: [
      { path: 'a.txt', state: 'modified' },
      { path: 'new.txt', state: 'untracked' },
    ],
    unpublished: 0,
    revision: 'abc123',
  })

  const released = await $.vcs.release({
    path: `${DATA}/copies/coroh-probe-1`,
    name: 'coroh-probe-1',
    vcs: 'coroh',
    isDiscard: false,
    reason: 'test',
  })
  expect(released).toEqual({ isReleased: true, note: 'coroh-probe removed its copy' })
  expect(await $.vcs.list({ path: ROOT_FROM })).toEqual([])
})

test('/probe enter calls EnterWorktree by name, from a typed command', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: ROOT_FROM, surface: 'terminal', isInteractive: true })
  const out = await $.command.run({ command: 'probe', args: 'enter coroh-probe-7', ...CMD })
  expect(eng.tools).toHaveLength(1)
  expect(eng.tools[0]).toMatchObject({ tool: 'EnterWorktree', name: 'coroh-probe-7' })
  expect(out.text).toMatch(/^EnterWorktree:/)
})

test('/probe env reports hookEnv and the data folder', async ($, on) => {
  engine(on)
  on('session.machine', () => ({ value: { system: 'Darwin' } as never }))
  on('fs.copy', () => ({ value: undefined }))
  await $.session.start({ cwd: ROOT_FROM, surface: 'desktop', isInteractive: true })
  const out = await $.command.run({ command: 'probe', args: 'env', ...CMD })
  expect(out.text).toContain(`CLAUDE_PLUGIN_DATA=${DATA}`)
  expect(out.text).toContain('hookEnv keys=CLAUDE_PLUGIN_DATA,CLAUDE_PLUGIN_ROOT')
})
