import { expect, test } from 'claude-code/testing'

import type { SidecarInject } from '../types'

const BAND = {
  plugin: 'coroh',
  surface: 'terminal',
  component: 'AbovePrompt',
  props: {
    hasSurvey: false,
    isCollapsed: false,
    isWorking: false,
    maxRows: 12,
    bodyColumns: 80,
    scroll: { offset: 0, bodyRows: 11 },
    view: {},
  },
} as const

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const
const PROMPT = { origin: { kind: 'composer' }, wait: false } as const

const SESSION = '11111111-2222-3333-4444-555555555555'

// Stand-ins for the engine beneath the mod.
type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
function engine(on: Parameters<Body>[1], sent: SidecarInject[]) {
  on('command.register', () => ({ value: { command: 'coroh' } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: SESSION }))
  on('clock.now', () => ({ value: 1700000000000 }))
  on('process.run', (_, e) => {
    const req = JSON.parse(e.init?.stdin ?? '{}') as SidecarInject
    sent.push(req)
    const ok = req.text !== 'boom'
    const line = ok
      ? { t: 'result', id: req.id, ok: true, sessionId: SESSION, pid: 4242, bytes: 123 }
      : { t: 'result', id: req.id, ok: false, reason: 'socket /x: ECONNREFUSED' }
    return {
      value: {
        exitCode: ok ? 0 : 1,
        stdout: `${JSON.stringify(line)}\n`,
        stderr: '',
        isStdoutTruncated: false,
        isStderrTruncated: false,
      },
    }
  })
}

test('the band field adds a chat line and clears itself', async ($, on) => {
  const sent: SidecarInject[] = []
  engine(on, sent)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

  const ui = await $.ui.mount(BAND)
  expect(await ui.find({ type: 'Input', key: 'msg' })).toBeDefined()
  await ui.input({ key: 'msg', text: 'hi there', kind: 'change' })
  await ui.input({ key: 'msg', text: 'hi there' })

  expect((await ui.find({ type: 'Text', text: /host: hi there/ }))?.text).toBe('host: hi there')
  expect(sent).toHaveLength(0)
  await ui.unmount()
})

test('@claude in the band injects through the sidecar, defaulting to this session', async ($, on) => {
  const sent: SidecarInject[] = []
  engine(on, sent)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

  const ui = await $.ui.mount(BAND)
  await ui.input({ key: 'msg', text: '@claude summarize the diff' })

  expect(sent).toHaveLength(1)
  expect(sent[0]).toMatchObject({
    t: 'inject',
    target: { sessionId: SESSION },
    from: 'host',
    text: 'summarize the diff',
  })
  expect(await ui.find({ type: 'Text', text: /@claude sent to this session/ })).toBeDefined()
  await ui.unmount()
})

test('/coroh ask --pid reports a failure in the band', async ($, on) => {
  const sent: SidecarInject[] = []
  engine(on, sent)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

  const out = await $.command.run({ ...CMD, command: 'coroh', args: 'ask --pid 4242 boom' })
  expect(sent[0]?.target).toEqual({ pid: 4242 })
  expect(out.text).toContain('failed: socket /x: ECONNREFUSED')
  expect(out.isTextDisplayOnly).toBe(true)

  const ui = await $.ui.mount(BAND)
  expect(await ui.find({ type: 'Text', text: /failed: socket/ })).toBeDefined()
  await ui.unmount()
})

test('/coroh collapse folds the band to one line, the + button expands it', async ($, on) => {
  engine(on, [])
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  await $.command.run({ ...CMD, command: 'coroh', args: 'say first' })
  await $.command.run({ ...CMD, command: 'coroh', args: 'collapse' })

  const ui = await $.ui.mount(BAND)
  expect(await ui.find({ type: 'Input' })).toBeUndefined()
  expect((await ui.find({ type: 'Text', text: /coroh · 2 lines/ }))?.text).toContain('host: first')
  await ui.press({ key: 'expand' })
  expect(await ui.find({ type: 'Input', key: 'msg' })).toBeDefined()
  await ui.unmount()
})

test('composer lines: ;msg is chat and dropped, ;;x escapes, others untouched', async ($, on) => {
  const sent: SidecarInject[] = []
  const reached: string[] = []
  engine(on, sent)
  on('prompt.submit', (_, e) => (reached.push(e.text), { text: e.text }))
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

  const chat = await $.prompt.submit({ ...PROMPT, text: ';lunch?' })
  expect(chat.drop).toContain('side-chat')
  const ask = await $.prompt.submit({ ...PROMPT, text: ';@claude run the tests' })
  expect(ask.drop).toContain('side-chat')
  expect(sent[0]?.text).toBe('run the tests')
  const esc = await $.prompt.submit({ ...PROMPT, text: ';;semicolon' })
  expect(esc.text).toBe(';semicolon')
  const normal = await $.prompt.submit({ ...PROMPT, text: 'fix the bug' })
  expect(normal.text).toBe('fix the bug')
  const peer = await $.prompt.submit({ text: ';from a peer', origin: { kind: 'peer' }, wait: false })
  expect(peer.text).toBe(';from a peer')

  // Only the escaped, normal and peer prompts reached the model.
  expect(reached).toEqual([';semicolon', 'fix the bug', ';from a peer'])
  const ui = await $.ui.mount(BAND)
  expect(await ui.find({ type: 'Text', text: /host: lunch\?/ })).toBeDefined()
  await ui.unmount()
})
