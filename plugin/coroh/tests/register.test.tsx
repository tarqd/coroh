import { expect, mock, test } from 'claude-code/testing'

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]

/** Stand-ins for the engine; records every network call and process run. */
function engine(on: On, env: Record<string, string> = {}) {
  const registered: Record<string, unknown>[] = []
  const fetches: unknown[] = []
  const runs: unknown[] = []
  mock.env(on, env)
  on('command.register', (_, e) => {
    registered.push(e as unknown as Record<string, unknown>)
    return { value: { command: e.name } }
  })
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('http.fetch', (_, e) => {
    fetches.push(e)
    return { deny: 'no network in this test' }
  })
  on('process.run', (_, e) => {
    runs.push(e)
    return { deny: 'no processes in this test' }
  })
  return { registered, fetches, runs }
}

// Checkpoint G: the usage line lists the verbs, and `share` with no
// binary answers with its own fixed line: while the committed release is the
// placeholder, that COROH_BIN names the binary (checkpoint M); after the
// first release, that there is no data folder (none is stood in here).
const ANSWERS = [
  'not sharing (COROH-ANSWER-7Q)',
  'use the chat box in the coroh pane',
  'usage: /coroh share | join <ticket> | lock | unlock | kick <name> | stop | trust | install',
  'coroh is not installed: set COROH_BIN to a coroh binary',
  'coroh could not find its data folder; nothing was run',
]

test('session.start registers /coroh only, queued by default, and touches nothing else', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  expect(eng.registered.length).toBe(1)
  expect(eng.registered[0]?.name).toBe('coroh')
  expect(eng.registered[0]?.argumentHint).toBe('share | join <ticket> | stop')
  expect(eng.registered[0]?.immediate).toBe(undefined)
  expect(eng.fetches).toEqual([])
  expect(eng.runs).toEqual([])
})

test('COROH_TEST_IMMEDIATE=1 no longer changes anything: /coroh stays queued', async ($, on) => {
  const eng = engine(on, { COROH_TEST_IMMEDIATE: '1' })
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  expect(eng.registered.length).toBe(1)
  expect(eng.registered[0]?.name).toBe('coroh')
  expect(eng.registered[0]?.immediate).toBe(undefined)
})

test('every /coroh answer is display-only, has no context and does not echo the typed text', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  for (const args of ['say hello MARKER-T1', 'say', '', 'share', 'nonsense words']) {
    const out = await $.command.run({ command: 'coroh', args, ...CMD })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    expect(ANSWERS).toContain(out.text)
    expect(out.text?.includes('MARKER-T1')).toBe(false)
  }
  expect(eng.fetches).toEqual([])
  expect(eng.runs).toEqual([])
})

test('say refuses and points at the pane while TYPED_SAY_OK is false (typed text reaches the model)', async ($, on) => {
  engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  const out = await $.command.run({ command: 'coroh', args: 'say hi', ...CMD })
  expect(out.text).toBe('use the chat box in the coroh pane')
})
