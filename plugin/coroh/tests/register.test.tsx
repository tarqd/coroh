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
  'usage: /coroh share [--as <identity>] | join <ticket> [--as <identity>] | lock | unlock | kick <name> | code on|off | code uncommitted on|off | code allow|deny <name> | forward [<port> | off [<port>]] | worktree [leave | discard] | clone [cancel] | take [<n> | drop <n>|all] | offer [send [<commit>] | withdraw <n>|all] | stop | trust | install',
  'coroh is not installed: set COROH_BIN to a coroh binary',
  'coroh could not find its data folder; nothing was run',
]

test('session.start registers /coroh only, queued by default, and touches nothing else', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  expect(eng.registered.length).toBe(1)
  expect(eng.registered[0]?.name).toBe('coroh')
  expect(eng.registered[0]?.argumentHint).toBe('share | join <ticket> | clone | take | offer | stop')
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

// `/coroh code` is a person-only verb, save `code off`, `code uncommitted off`
// and `code deny <name>`, which only narrow and so run from any origin. None
// reaches the network while nothing is shared.
test('/coroh code is person-only; /coroh code off runs from any origin; neither echoes what was typed', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  const run = (args: string, origin: any) => $.command.run({ command: 'coroh', args, ...CMD, origin })
  for (const origin of [{ kind: 'plugin', name: 'other' }, { kind: 'peer' }, { kind: 'sdk' }, { kind: 'channel', server: 's' }]) {
    for (const args of ['code', 'code on', 'code on MARKER-T2', 'code allow MARKER-T2', 'code uncommitted on', 'code off now']) {
      const out = await run(args, origin)
      expect(out.isTextDisplayOnly).toBe(true)
      expect(out.context).toBe(undefined)
      expect(out.text).toBe('only you, typing it, can run that /coroh command; nothing was done')
    }
    for (const args of ['code off', 'code uncommitted off', 'code deny MARKER-T2']) expect((await run(args, origin)).text).toBe('not sharing')
  }
  for (const origin of [{ kind: 'composer' }, { kind: 'bridge' }]) {
    expect((await run('code on', origin)).text).toBe('not sharing')
    expect((await run('code allow MARKER-T2', origin)).text).toBe('not sharing')
    const usage = await run('code on MARKER-T2', origin)
    expect(usage.text).toMatch(/^usage: \/coroh code on \| off \| uncommitted on/)
    expect(usage.text?.includes('MARKER-T2')).toBe(false)
  }
  expect(eng.fetches).toEqual([])
  expect(eng.runs).toEqual([])
})

// NF-3: `/coroh clone` is a person-only verb; `clone cancel` only narrows and
// runs from any origin. Neither reaches the network while not a guest.
test('/coroh clone is person-only; /coroh clone cancel runs from any origin; neither echoes what was typed', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  const run = (args: string, origin: any) => $.command.run({ command: 'coroh', args, ...CMD, origin })
  for (const origin of [{ kind: 'plugin', name: 'other' }, { kind: 'peer' }, { kind: 'sdk' }, { kind: 'channel', server: 's' }]) {
    for (const args of ['clone', 'clone now MARKER-T3', 'clone cancel now']) {
      const out = await run(args, origin)
      expect(out.isTextDisplayOnly).toBe(true)
      expect(out.context).toBe(undefined)
      expect(out.text).toBe('only you, typing it, can run that /coroh command; nothing was done')
    }
    expect((await run('clone cancel', origin)).text).toBe('no copy is being made')
  }
  for (const origin of [{ kind: 'composer' }, { kind: 'bridge' }]) {
    expect((await run('clone', origin)).text).toBe('not in a room: /coroh clone works once you have joined a room and been let in; nothing was made')
    const usage = await run('clone now MARKER-T3', origin)
    expect(usage.text).toBe('usage: /coroh clone (asks first, then a second /coroh clone makes the copy) | /coroh clone cancel')
    expect(usage.text?.includes('MARKER-T3')).toBe(false)
  }
  expect(eng.fetches).toEqual([])
  expect(eng.runs).toEqual([])
})

// `--as <name>`: the name and the words are checked before anything runs; a
// refusal starts no process and makes no request, and never repeats the name.
const SHARE_USAGE = 'usage: /coroh share [--as <identity>]'
const JOIN_USAGE = 'usage: /coroh join <ticket> [--as <identity>]'
const BAD_IDENTITY_NAME =
  'that is not a coroh identity name (1 to 32 letters, digits, ".", "_" or "-", not starting with "." or "-"); nothing was done'
const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'

test('--as: a bad name, a bad word or a missing ticket answers a fixed line and runs nothing', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  const run = async (args: string) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    return out.text ?? ''
  }
  const long = 'a'.repeat(33)
  for (const args of ['share --as bad/name', 'share --as .x', `share --as ${long}`, 'share --as=-x', 'join t --as bad/name', `join --as ${long} t`]) {
    expect(await run(args)).toBe(BAD_IDENTITY_NAME)
  }
  for (const args of ['share --as', 'share extra', 'share --as a --as b', 'share --other', 'share --as=', 'share --as a b']) {
    expect(await run(args)).toBe(SHARE_USAGE)
  }
  for (const args of ['join', 'join t1 t2', 'join --as a', 'join t --as', 'join t --as a --as b', 'join t --other', 'join --as=']) {
    expect(await run(args)).toBe(JOIN_USAGE)
  }
  expect(eng.fetches).toEqual([])
  expect(eng.runs).toEqual([])
})

test('--as adds no exemption: share and join with --as stay person-only', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/work', surface: 'terminal', isInteractive: true })
  for (const origin of [{ kind: 'channel', server: 's' }, { kind: 'peer' }, { kind: '' }]) {
    for (const args of ['share --as work', 'join t --as work', 'join --as=work t']) {
      const out = await $.command.run({ command: 'coroh', args, ...CMD, origin: origin as any })
      expect(out.text).toBe(FROM_PERSON_ONLY)
    }
  }
  expect(eng.fetches).toEqual([])
  expect(eng.runs).toEqual([])
})
