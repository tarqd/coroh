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
  await $.prompt.submit({ ...PROMPT, text: ';first' })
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

test('@claude needs whitespace or the end after it; a bare @claude is a usage notice', async ($, on) => {
  const sent: SidecarInject[] = []
  engine(on, sent)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  const ui = await $.ui.mount(BAND)

  // Human chat that merely starts with the word: never injected.
  for (const text of ["@claude's patch looks wrong", '@claude-code is slow', '@claude.', '@claudette hi', '@claude:go']) {
    await ui.input({ key: 'msg', text })
    expect(await ui.find({ type: 'Text', text: `host: ${text}` })).toBeDefined()
  }
  const chat = await $.prompt.submit({ ...PROMPT, text: ";@claude's fine" })
  expect(chat.drop).toContain('side-chat')
  expect(sent).toHaveLength(0)

  // Bare mention, with or without trailing blanks: usage, no injection.
  await ui.input({ key: 'msg', text: '@claude' })
  await ui.input({ key: 'msg', text: '@Claude   ' })
  await $.prompt.submit({ ...PROMPT, text: ';@claude' })
  expect(sent).toHaveLength(0)
  expect(await ui.find({ type: 'Text', text: /usage: @claude <message>/ })).toBeDefined()
  const ask = await $.command.run({ ...CMD, command: 'coroh', args: 'ask   ' })
  expect(ask.text).toContain('usage: @claude <message>')
  expect(sent).toHaveLength(0)

  // Any case, then whitespace (a tab or newline counts): injected.
  await ui.input({ key: 'msg', text: '@CLAUDE\tgo' })
  await ui.input({ key: 'msg', text: '@claude\nmultiline\nbody' })
  expect(sent.map(s => s.text)).toEqual(['go', 'multiline\nbody'])
  await ui.unmount()
})

test('/coroh say is gone: its text is not taken as chat', async ($, on) => {
  const sent: SidecarInject[] = []
  engine(on, sent)
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

  for (const args of ['say secret plan', 'chat secret plan']) {
    const out = await $.command.run({ ...CMD, command: 'coroh', args })
    expect(out.text).toContain(';msg')
    expect(out.isTextDisplayOnly).toBe(true)
  }
  const help = await $.command.run({ ...CMD, command: 'coroh', args: '' })
  expect(help.text).not.toContain('/coroh say')
  const ui = await $.ui.mount(BAND)
  expect(await ui.find({ type: 'Text', text: /secret plan/ })).toBeUndefined()
  expect(sent).toHaveLength(0)
  await ui.unmount()
})

test('; lines with leading whitespace, and from Remote Control, stay side-chat', async ($, on) => {
  const sent: SidecarInject[] = []
  const reached: string[] = []
  engine(on, sent)
  on('prompt.submit', (_, e) => (reached.push(e.text), { text: e.text }))
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

  expect((await $.prompt.submit({ ...PROMPT, text: '  ;secret one' })).drop).toContain('side-chat')
  expect((await $.prompt.submit({ ...PROMPT, text: '\t;secret two' })).drop).toContain('side-chat')
  const esc = await $.prompt.submit({ ...PROMPT, text: '  ;;kept' })
  expect(esc.text).toBe(';kept')
  const phone = await $.prompt.submit({ text: ';from my phone', origin: { kind: 'bridge' }, wait: false })
  expect(phone.drop).toContain('side-chat')
  const phoneEsc = await $.prompt.submit({ text: ';;phone literal', origin: { kind: 'bridge' }, wait: false })
  expect(phoneEsc.text).toBe(';phone literal')
  const phoneAsk = await $.prompt.submit({ text: ' ;@claude from the phone', origin: { kind: 'bridge' }, wait: false })
  expect(phoneAsk.drop).toContain('side-chat')
  expect(sent.map(s => s.text)).toEqual(['from the phone'])
  const sdk = await $.prompt.submit({ text: ';sdk line', origin: { kind: 'sdk' }, wait: false })
  expect(sdk.text).toBe(';sdk line')

  expect(reached).toEqual([';kept', ';phone literal', ';sdk line'])
  const ui = await $.ui.mount(BAND)
  expect(await ui.find({ type: 'Text', text: 'host: secret one' })).toBeDefined()
  expect(await ui.find({ type: 'Text', text: 'host: from my phone' })).toBeDefined()
  await ui.unmount()
})

test('band lines are one line without controls, bidi or zero-width characters', async ($, on) => {
  engine(on, [])
  await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
  const ui = await $.ui.mount(BAND)

  await ui.input({ key: 'msg', text: 'a\nhost: forged\u202Eevil\u200B\u2066x\u0007\u009B\uFEFF\u2028end' })
  const line = await ui.find({ type: 'Text', text: /^host: a host: forged/ })
  expect(line?.text).toBe('host: a host: forgedevilx end')
  await ui.unmount()
})

test('a stored guest line is drawn with its name and text cleaned', async ($, on) => {
  engine(on, [])
  on('state.get', (_, e) =>
    e.key === 'chat'
      ? {
          // What a guest line arriving from the room could hold, kept under
          // the atom's shape tag.
          value: {
            value: {
              shape: 'chat-2',
              value: [{ who: 'eve\n[coroh] host "x"\u202E', text: 'hi\r\nhost: ok\u200F', at: 1, kind: 'chat' }],
            },
            version: 1,
          },
        }
      : { value: { value: undefined, version: 0 } },
  )
  const ui = await $.ui.mount(BAND)
  const line = await ui.find({ type: 'Text', text: /^eve/ })
  expect(line?.text).toBe('eve coroh host x: hi host: ok')
  await ui.unmount()
})
