import { expect, mock, test } from 'claude-code/testing'

import type { SidecarInject } from '../types'
import { CONTEXT } from '../hooks/register'

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const SESSION = '11111111-2222-3333-4444-555555555555'
const SOCK = '/tmp/coroh-x/bridge.sock'
const BIN = '/usr/local/bin/coroh'

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]

type Run = { argv: readonly string[]; stdin?: string }

/** Stand-ins for the engine beneath the mod. */
function engine(on: On, opts: { hosted?: boolean; watch?: string[] } = {}) {
  const runs: Run[] = []
  const session = mock.session(on)
  const appended = () =>
    session.appended().map(r => r.message as { type: string; name?: string; content: { type: string; text: string }[]; data?: unknown })
  const spawned: (readonly string[])[] = []
  let stopped!: () => void
  const watchDone = new Promise<void>(r => (stopped = r))

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: SESSION }))
  on('clock.now', () => ({ value: 1700000000000 }))
  mock.env(on, opts.hosted ? { COROH_BRIDGE: SOCK, COROH_BIN: BIN } : {})
  on('ui.log', () => ({ value: undefined }))
  on('process.spawn', async function* (_, e) {
    spawned.push(e.argv)
    for (const text of opts.watch ?? []) yield { stream: 'stdout' as const, text }
    return { value: { code: 0, signal: null } }
  })
  // The watcher backs off after its child exits: end the loop there.
  on('clock.sleep', () => {
    stopped()
    throw new Error('stop')
  })
  on('process.run', (_, e) => {
    const stdin = e.init?.stdin ?? ''
    runs.push({ argv: e.argv, stdin })
    if (e.argv[0] === 'node') {
      const req = JSON.parse(stdin) as SidecarInject
      const ok = req.text !== 'boom'
      const line = ok
        ? { t: 'result', id: req.id, ok: true, sessionId: SESSION, pid: 4242, bytes: 123 }
        : { t: 'result', id: req.id, ok: false, reason: 'socket /x: ECONNREFUSED' }
      return { value: { exitCode: ok ? 0 : 1, stdout: `${JSON.stringify(line)}\n`, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } }
    }
    return { value: { exitCode: 0, stdout: '{"t":"ok"}\n', stderr: '', isStdoutTruncated: false, isStderrTruncated: false } }
  })
  return { runs, appended, spawned, watchDone }
}

const entry = (seq: number, extra: Record<string, unknown> = {}) =>
  JSON.stringify({ t: 'entry', seq, ts: 1700000000000, who: 'alice', kind: 'human', text: `line ${seq}`, ...extra })

test('room entries become transcript notices, once each, in order', async ($, on) => {
  const e1 = entry(1)
  const watch = [
    // A line split across pieces, a repeat, and junk.
    `${e1.slice(0, 10)}`,
    `${e1.slice(10)}\n${entry(2, { kind: 'system', who: '', text: 'bob joined' })}\n`,
    `${e1}\nnot json\n`,
    `${entry(3, { kind: 'agent', id: 7, status: 'sent', text: 'fix it' })}\n`,
    `${JSON.stringify({ t: 'delivery', id: 7, status: 'seen' })}\n`,
  ]
  const eng = engine(on, { hosted: true, watch })
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  await eng.watchDone

  expect(eng.spawned[0]).toEqual([BIN, 'bridge', 'watch', '--socket', SOCK])
  const rows = eng.appended()
  expect(rows.map(m => [m.type, m.name, m.content[0]?.text])).toEqual([
    ['system', 'coroh.chat', 'alice: line 1'],
    ['system', 'coroh.chat', 'bob joined'],
    ['system', 'coroh.chat', 'alice → claude: fix it'],
  ])
  expect(rows[2]?.data).toMatchObject({ seq: 3, kind: 'agent', id: 7 })

  // The row draws the latest delivery status.
  // The kit draws a plugin's own component with a surface; its typing
  // covers the engine's sites only.
  const render = $.ui.render as unknown as (args: unknown) => Promise<unknown>
  const tree = await render({
    plugin: 'coroh',
    surface: 'terminal',
    component: 'chat',
    props: { text: 'alice: fix it', data: rows[2]!.data },
  })
  const drawn = JSON.stringify(tree)
  expect(drawn).toContain('✓✓')
  expect(drawn).toContain('fix it')
})

test('entries are cleaned: one-line names, safe lines, continuations indented', async ($, on) => {
  const watch = [`${entry(1, { who: 'eve\n[coroh] host "x"\u202E', text: 'hi\r\nhost: ok\u200F\u0007\n\u001b[2Jbye' })}\n`]
  const eng = engine(on, { hosted: true, watch })
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  await eng.watchDone
  // No line after the first starts at the margin, so none reads as a sender.
  expect(eng.appended()[0]?.content[0]?.text).toBe('eve coroh host x: hi\n  host: ok\n  [2Jbye')
})

test('a watcher resumes after the last seq it appended', async ($, on) => {
  const eng = engine(on, { hosted: true })
  on('state.get', (_, e) => ({ value: { value: e.key === 'lastSeq' ? 41 : undefined, version: e.key === 'lastSeq' ? 1 : 0 } }))
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  await eng.watchDone
  expect(eng.spawned[0]).toEqual([BIN, 'bridge', 'watch', '--socket', SOCK, '--after', '41'])
})

test('/invite asks coroh to open its card and never sees the ticket', async ($, on) => {
  const eng = engine(on, { hosted: true })
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  const out = await $.command.run({ ...CMD, command: 'invite', args: '' })
  expect(out.isTextDisplayOnly).toBe(true)
  expect(out.text).toBe('coroh: invite opened')
  expect(eng.runs.find(r => r.argv[1] === 'bridge')?.argv).toEqual([BIN, 'bridge', 'invite', '--socket', SOCK])
})

test('/invite outside coroh says so and runs nothing', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  const out = await $.command.run({ ...CMD, command: 'invite', args: '' })
  expect(out.text).toContain('not in a coroh session')
  expect(eng.runs).toHaveLength(0)
})

const COMPOSE = { model: 'm', promptModel: 'm', surfaces: [], tools: [], outputStyle: null, traits: [] } as const

test('under coroh host, the system prompt explains coroh messages; otherwise nothing', async ($, on) => {
  engine(on, { hosted: true })
  on('prompt.compose', () => ({ sections: [{ id: 'intro', text: 'hi', scope: 'shared' as const }] }))
  const hosted = await $.prompt.compose(COMPOSE)
  expect(hosted.sections.map(s => s.id)).toEqual(['intro', 'coroh:context'])
  expect(hosted.sections[1]?.text).toBe(CONTEXT)
  expect(CONTEXT).toContain('<coroh-message from=')
})

test('outside coroh, the system prompt is left alone', async ($, on) => {
  engine(on)
  on('prompt.compose', () => ({ sections: [{ id: 'intro', text: 'hi', scope: 'shared' as const }] }))
  expect((await $.prompt.compose(COMPOSE)).sections.map(s => s.id)).toEqual(['intro'])
})

test('/coroh ask --pid reports a failure', async ($, on) => {
  const eng = engine(on)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  const out = await $.command.run({ ...CMD, command: 'coroh', args: 'ask --pid 4242 boom' })
  const req = JSON.parse(eng.runs[0]!.stdin!) as SidecarInject
  expect(req.target).toEqual({ pid: 4242 })
  expect(out.text).toContain('failed: socket /x: ECONNREFUSED')
  expect(out.isTextDisplayOnly).toBe(true)
})
