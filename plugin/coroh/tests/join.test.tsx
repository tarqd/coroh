import { expect, mock, test } from 'claude-code/testing'

import { SOMEONE_JOINED } from '../hooks/feed'
import { YOU_ARE_IN } from '../hooks/guest'
import { NOTIFY_EVERY_MS, REQUEST_NOTIFICATION, REQUEST_TOAST } from '../hooks/join'
import { ALREADY_SHARING, COPIED_AGAIN, SHARING_COPIED, SHARING_NOT_COPIED } from '../hooks/register'

// Joining, from both sides, against a stand-in daemon: the invite the share
// copies and the room that waits (view.tsx), the `coroh-join` dialog and the
// band (join.tsx), the chimes (chime.ts), and the guest's code to read out.
// That the dialog has the keys with no click is seen on a real terminal
// (crates/coroh-cli/tests/e2e_share.rs), not here.

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]
type Surface = 'terminal' | 'desktop'
const SURFACES = ['terminal', 'desktop'] as const

const CMD = { origin: { kind: 'composer' }, presentation: { isFullscreen: false, columns: 100 } } as const
const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const
const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = 'ef'.repeat(32)
const TICKET = 'corohTICKET0MARKER0x9q8w7e6r5t4y3u2i1o'
const LINE = `/coroh join ${TICKET}`
const CODE = 'JDS9'
const HANA = '00'.repeat(32)
const peer = (n: number) => `${n}`.padStart(2, '0').repeat(32)
const GUS = peer(1)

const asks = (n: number, name: string, extra: object = {}) => ({ peer: peer(n), identity: peer(n), kind: 'person', name, known: false, ...extra })
const member = (p: string, name: string, role: string) => ({ peer: p, identity: p, kind: 'person', name, role })
const HOST = member(HANA, 'hana', 'host')
const IN = member(GUS, 'gus', 'guest')
const HOSTING = {
  role: 'host',
  state: 'hosting',
  me: HANA,
  host: { id: HANA, name: 'hana' },
  room: { kind: 'co_claude', ticket: TICKET, locked: false },
  members: [HOST],
  requests: [] as object[],
  sessions: [],
  exposure: [],
  cursor: 0,
}

type Opts = {
  requests?: object[]
  members?: object[]
  code?: object
  /** What $.ui.open answers for the dialog: placed or not, or it rejects. */
  open?: 'placed' | 'not-placed' | 'unasked-not-placed' | 'rejects'
  copy?: { isCopied: boolean }
  /** POST /v1/admit's status (absent: 200). */
  admit?: () => number | 'dead'
  /** $.audio.play and $.ui.notify never resolve. */
  hang?: boolean
}

function world(on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  const said = { opens: [] as any[], closed: [] as string[], toasts: [] as string[], notices: [] as any[], played: [] as string[], copies: [] as any[], focused: [] as unknown[], statuses: [] as string[], answers: [] as string[], rows: [] as string[], fills: [] as unknown[] }
  const posts: { path: string; body: any }[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  const d = { state: { role: 'none', state: 'idle', cursor: 0 } as any, open: opts.open ?? 'placed' }
  let deliver: ((events: object[]) => void) | undefined
  const forever = () => new Promise<never>(() => undefined)

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('tool.register', (_, e) => ({ value: { tool: `mcp__coroh__${e.name}` } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.root', () => ({ value: '/work' }))
  on('session.redact', (_, e) => ({ value: e.text }))
  on('session.messages', () => ({ value: [] as any }))
  on('session.append', (_, e, next) => {
    said.rows.push(JSON.stringify(e.message))
    return next(e)
  })
  on('prompt.fill', (_, e) => {
    said.fills.push(e)
    return { isFilled: true }
  })
  on('ui.open', (_, e) => {
    said.opens.push(e)
    if (e.id === 'coroh') return { value: { isPlaced: true } }
    if (d.open === 'rejects') throw new Error('held by another plugin')
    return { value: { isPlaced: d.open === 'placed' || (d.open === 'unasked-not-placed' && said.opens.filter(o => o.id !== 'coroh').length > 1) } as any }
  })
  on('ui.close', (_, e) => {
    said.closed.push(e.id)
    return { value: undefined }
  })
  on('ui.toast', (_, e) => {
    said.toasts.push(e.text)
    return { value: undefined }
  })
  on('ui.status', (_, e) => {
    said.statuses.push(e.text ?? '')
    return { value: undefined }
  })
  on('ui.focus', { plugin: '*' }, (_, e) => {
    said.focused.push([e.requestId, e.element])
    return { value: {} } as any
  })
  on('ui.notify', (_, e) => {
    said.notices.push(e)
    return opts.hang ? forever() : ({ value: undefined } as any)
  })
  on('audio.play', (_, e) => {
    said.played.push((e as any).clip.asset)
    return opts.hang ? forever() : ({ value: undefined } as any)
  })
  on('ui.copy', (_, e) => {
    said.copies.push(e)
    return { value: (opts.copy ?? { isCopied: true }) as any }
  })
  on('state.get', (_, e) => {
    const v = kv.get(`${e.plugin}.${e.key}`)
    return { value: { value: v?.value, version: v?.version ?? 0 } }
  })
  on('state.set', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const version = kv.get(k)?.version ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false as const, version } }
    kv.set(k, { value: e.value, version: version + 1 })
    return { value: { isSet: true as const, version: version + 1 } }
  })
  const ok = (stdout: string) => ({ value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any })
  on('process.run', (_, e) => ok(e.argv[2] === 'start' ? `${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n` : '{}\n'))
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
    const body = typeof init.body === 'string' && init.body ? JSON.parse(init.body) : undefined
    if (init.method === 'POST') posts.push({ path: u.pathname, body })
    switch (`${init.method ?? 'GET'} ${u.pathname}`) {
      case 'GET /v1/state':
        return reply(200, d.state)
      case 'POST /v1/share':
        d.state = { ...HOSTING, requests: opts.requests ?? [], members: [HOST, ...(opts.members ?? [])], ...(opts.code ? { code: opts.code } : {}) }
        return reply(200, { ticket: TICKET })
      case 'POST /v1/join':
        d.state = { role: 'guest', state: 'connecting', me: null, identity_name: 'gus', members: [], requests: [], sessions: [], exposure: [], cursor: 0 }
        return reply(202, { state: 'connecting' })
      case 'POST /v1/admit': {
        const a = opts.admit?.() ?? 200
        return a === 'dead' ? { deny: 'no answer' } : reply(a, a === 200 ? {} : { error: { code: a === 404 ? 'no_such_request' : 'busy' } })
      }
      case 'GET /v1/feed': {
        if (u.searchParams.has('wait')) return { deny: 'no long-poll here' }
        // Held until the test has events for it.
        const events = await new Promise<object[]>(res => (deliver = res))
        return reply(200, [{ t: 'open', cursor: 0 }, ...events, { t: 'reopen' }].map(x => JSON.stringify(x)).join('\n') + '\n')
      }
      default:
        return reply(200, {})
    }
  })
  const run = async ($: Engine, args: string) => {
    const text = (await $.command.run({ command: 'coroh', args, ...CMD })).text ?? ''
    said.answers.push(text)
    return text
  }
  let n = 0
  const feed = async (...events: object[]) => {
    if (!deliver) throw new Error('no feed is open')
    const send = deliver
    deliver = undefined
    send(events.map(x => ({ n: ++n, ...x })))
    await clock.settle()
    // The next stream opens after the loop's backoff.
    await clock.advance(600)
    await clock.settle()
  }
  const requests = (...list: object[]) => feed({ t: 'requests', requests: list })
  const room = (): any => (kv.get('coroh.room')?.value as any)?.value
  const setRoom = (patch: object) => kv.set('coroh.room', { value: { shape: 'room-13', value: { ...room(), ...patch } }, version: 999 })
  /** Everything a person or a model could be told outside a pane, and every kept value. */
  const outside = () => JSON.stringify([said.toasts, said.notices, said.statuses, said.answers, said.rows, said.fills, said.copies])
  const dialogs = () => said.opens.filter(o => o.id === 'coroh-join')
  const admits = () => posts.filter(p => p.path === '/v1/admit').map(p => p.body)
  return { ...said, clock, d, posts, run, feed, requests, room, setRoom, outside, dialogs, admits }
}
type W = ReturnType<typeof world>

async function shared($: Engine, w: W, answer: string = SHARING_COPIED) {
  await $.session.start(START)
  expect(await w.run($, 'share')).toBe(answer)
  await w.clock.settle()
}

const mount = ($: Engine, id: 'coroh' | 'coroh-join', surface: Surface = 'terminal', rows = 40, isFocused = true) =>
  $.ui.mount({
    plugin: 'coroh',
    component: 'Pane',
    requestId: id,
    props: { title: id, isFocused, bodyColumns: 70, placement: 'dock', scroll: { offset: 0, bodyRows: rows } as any, view: {} },
    surface,
  } as any)
const band = ($: Engine, surface: Surface = 'terminal', hasSurvey = false) =>
  $.ui.mount({
    plugin: 'coroh',
    component: 'AbovePrompt',
    props: { hasSurvey, isCollapsed: false, isWorking: false, maxRows: 4, bodyColumns: 100, scroll: { offset: 0, bodyRows: 4 } as any, view: {} },
    surface,
  } as any)

type El = { type: string; props?: Record<string, any>; children?: unknown[]; key?: string }
function walk(n: unknown, fn: (el: El) => void): void {
  if (Array.isArray(n)) n.forEach(x => walk(x, fn))
  else if (n && typeof n === 'object' && typeof (n as El).type === 'string') {
    fn(n as El)
    walk((n as El).children ?? [], fn)
  }
}
const shown = (n: unknown): string =>
  typeof n === 'string' ? n : typeof n === 'number' ? String(n) : Array.isArray(n) ? n.map(shown).join('') : n && typeof n === 'object' ? shown((n as El).children ?? []) : ''
const keyOf = (x: El) => String(x.key ?? x.props?.key ?? '')
/** As a person reads it: Texts, `[button]`, `<input>` and `⠋ spinner`, a row Box's on one line. */
async function lines(ui: any): Promise<string[]> {
  const go = (n: unknown): string[] => {
    if (Array.isArray(n)) return n.flatMap(go)
    if (!n || typeof n !== 'object') return []
    const el = n as El
    if (el.type === 'Text') return [shown(el)]
    if (el.type === 'Button') return [`[${el.props?.label ?? shown(el)}]`]
    if (el.type === 'Input') return [`<${el.props?.label}>`]
    if (el.type === 'Progress') return [`⠋ ${el.props?.label} ${el.props?.valueText}`]
    const kids = /reverse/.test(el.props?.flexDirection ?? '') ? [...(el.children ?? [])].reverse().flatMap(go) : go(el.children ?? [])
    return el.type === 'Box' && /^row/.test(el.props?.flexDirection ?? '') && kids.length ? [kids.join(' ')] : kids
  }
  return go(await ui.drawn()).filter(x => !/^─+$/.test(x))
}
/** Every control in tree order: its key and its hotkey. */
async function controls(ui: any): Promise<[string, string | undefined][]> {
  const out: [string, string | undefined][] = []
  walk(await ui.drawn(), x => {
    if (x.type === 'Button' || x.type === 'Input') out.push([keyOf(x), x.props?.hotkey])
  })
  return out
}
/** Types `code` into the dialog, then reads it drawn again. */
async function enter($: Engine, code: string): Promise<string[]> {
  const ui = await mount($, 'coroh-join')
  await ui.input({ key: 'admit', text: code })
  await ui.unmount()
  return look(mount($, 'coroh-join'))
}
async function look(mounted: Promise<any>): Promise<string[]> {
  const ui = await mounted
  const t = await lines(ui)
  await ui.unmount()
  return t
}

const THEY = "They'll see this conversation since you started sharing."
const ESC = 'esc closes; the request keeps waiting'
const ASK_GUS = 'Ask gus for the 4-character code on their screen.'
const ASK_ANY = 'Ask whoever you want to let in for the 4-character code on their screen.'

// ---- The invite ---------------------------------------------------------------------------

test('share copies the whole invite line unasked; the answer never holds the ticket', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(w.copies).toEqual([{ text: LINE }])
  expect(await w.run($, 'share')).toBe(COPIED_AGAIN)
  expect(w.copies).toEqual([{ text: LINE }, { text: LINE }])
  expect(w.answers.some(a => a.includes(TICKET))).toBe(false)
  expect(JSON.stringify(w.room()).includes(TICKET)).toBe(false)
})

test('a copy that did not take: both answers say where to press', async ($, on) => {
  const w = world(on, { copy: { isCopied: false } })
  await shared($, w, SHARING_NOT_COPIED)
  expect(await w.run($, 'share')).toBe(ALREADY_SHARING)
  expect(w.toasts).toEqual([])
})

for (const surface of SURFACES) {
  const wait = surface === 'terminal' ? '⠋ Waiting for someone to join' : 'Waiting for someone to join'
  for (const isCopied of [true, false]) {
    test(`the empty room (${surface}), ${isCopied ? 'copied' : 'not copied'}: the invite cut in its middle, that it waits, what letting someone in gives; whole under Room`, async ($, on) => {
      const w = world(on, { copy: { isCopied }, code: { available: true, root: '/work', want: { code: true, uncommitted: false }, grant: { commits: true, uncommitted: false }, guests: [] } })
      await shared($, w, isCopied ? SHARING_COPIED : SHARING_NOT_COPIED)
      expect(await look(mount($, 'coroh', surface))).toEqual([
        '● hana (you) [Room] [End]',
        isCopied ? '· Sharing started · invite copied' : '· Sharing started',
        isCopied ? "Invite copied. Paste it to whoever you're pairing with." : "Send this invite to whoever you're pairing with.",
        `/coroh join ${TICKET.slice(0, 11)}…${TICKET.slice(-10)} [${isCopied ? 'Copy again' : 'Copy invite'}]`,
        wait,
        'Whoever you let in sees this conversation since you started sharing, and can read this repository.',
        'If paste gives nothing, the whole invite is under Room.',
        '<chat>',
      ])
      let ui = await mount($, 'coroh', surface)
      expect((await ui.find({ type: 'Button', key: 'copy' }))?.props.hotkey).toBe('c')
      await ui.press({ key: 'copy' })
      expect(w.copies.at(-1)).toEqual({ text: LINE, surface })
      expect(w.toasts).toEqual(isCopied ? ['Invite copied'] : [])
      expect(w.room().notice).toBe(isCopied ? undefined : 'could not copy here: select the invite under Room')
      await ui.press({ key: 'tab' })
      await ui.unmount()
      ui = await mount($, 'coroh', surface)
      const t = await lines(ui)
      expect(t).toContain(LINE)
      expect(t).toContain('[Copy]')
      await ui.unmount()
    })
  }
}

test('the empty room, short: the invite and the wait, one row each', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(await look(mount($, 'coroh', 'terminal', 6))).toEqual([
    '● hana (you) [Room] [End]',
    '· Sharing started · invite copied',
    `Invite copied. /coroh join ${TICKET.slice(0, 11)}…${TICKET.slice(-10)} [Copy again]`,
    '⠋ Waiting for someone to join',
    '<chat>',
  ])
})

// ---- The dialog's trees -------------------------------------------------------------------

for (const surface of SURFACES) {
  test(`dialog (${surface}): one waiting: who, what to ask, the field, what they get, Reject`, async ($, on) => {
    const w = world(on, { requests: [asks(1, 'gus')] })
    await shared($, w)
    expect(await look(mount($, 'coroh-join', surface))).toEqual(['● gus wants to join', ASK_GUS, '<code>', THEY, `[Reject] ${ESC}`])
    const ui = await mount($, 'coroh-join', surface)
    expect(await controls(ui)).toEqual([
      ['admit', undefined],
      [`reject:${GUS}`, 'r'],
    ])
    expect((await ui.find({ type: 'Input', key: 'admit' }))?.props).toMatchObject({ label: 'code', placeholder: '4 characters', submitLabel: 'Let in', autoFocus: true })
    await ui.unmount()
  })

  test(`dialog (${surface}): known, a bot, with code and ports shared`, async ($, on) => {
    const code = { available: true, root: '/work', want: { code: true, uncommitted: true }, grant: { commits: true, uncommitted: true }, guests: [] }
    const w = world(on, { requests: [asks(1, 'gus', { kind: 'bot', known: true, ports: [3000, 5173] })], code })
    await shared($, w)
    expect(await look(mount($, 'coroh-join', surface))).toEqual([
      "● gus (a bot) wants to join (you've paired before)",
      ASK_GUS,
      '<code>',
      "They'll see this conversation since you started sharing and can read this repository, uncommitted changes included.",
      'admitting also gives them your ports 3000, 5173',
      `[Reject] ${ESC}`,
    ])
    // The latest request event is what it draws from.
    await w.requests(asks(1, 'gus', { ports: [3000] }))
    expect(await look(mount($, 'coroh-join', surface))).toContain('admitting also gives them your port 3000')
  })
}

test('dialog: two and four waiting: the field stays the first control; three are drawn, the rest counted; no hotkey rejects', async ($, on) => {
  const all = [asks(1, 'gus'), asks(2, 'kit', { ports: [3000] }), asks(3, 'ana'), asks(4, 'bo')]
  const w = world(on, { requests: all.slice(0, 2) })
  await shared($, w)
  expect(await look(mount($, 'coroh-join'))).toEqual([ASK_ANY, '<code>', '● gus wants to join [Reject]', '● kit wants to join [Reject]', 'admitting also gives them your port 3000', THEY, ESC])
  await w.requests(...all)
  const t = await look(mount($, 'coroh-join'))
  expect(t.filter(x => x.includes('wants to join')).length).toBe(3)
  expect(t).toContain('and 1 more waiting')
  expect(t.some(x => x.includes('bo '))).toBe(false)
  const ui = await mount($, 'coroh-join')
  expect(await controls(ui)).toEqual([
    ['admit', undefined],
    [`reject:${peer(1)}`, undefined],
    [`reject:${peer(2)}`, undefined],
    [`reject:${peer(3)}`, undefined],
  ])
  await ui.unmount()
})

test('dialog, short: seven rows at most, the field first', async ($, on) => {
  const w = world(on, { requests: [asks(1, 'gus', { ports: [3000] })] })
  await shared($, w)
  const t = await look(mount($, 'coroh-join', 'terminal', 7))
  expect(t).toEqual([`● gus wants to join. ${ASK_GUS}`, '<code> [Reject]', THEY, 'admitting also gives them your port 3000', ESC])
  const ui = await mount($, 'coroh-join', 'terminal', 7)
  expect((await controls(ui))[0]?.[0]).toBe('admit')
  await ui.unmount()
})

test('dialog without the keys: it says to click the field; with no one waiting it says so and keeps the field', async ($, on) => {
  const w = world(on, { requests: [asks(1, 'gus')] })
  await shared($, w)
  expect(await look(mount($, 'coroh-join', 'terminal', 40, false))).toContain('Click the code field to type.')
  await w.requests()
  expect(await look(mount($, 'coroh-join'))).toEqual(['No one is waiting.', '<code>'])
  await w.run($, 'stop')
  expect(await look(mount($, 'coroh-join'))).toEqual(['No one is waiting.'])
})

// ---- Admitting and rejecting --------------------------------------------------------------

test('the code goes to /v1/admit exactly as typed; a wrong one says so and stays, a right one closes the dialog', async ($, on) => {
  let status: number | 'dead' = 404
  const w = world(on, { requests: [asks(1, 'gus')], admit: () => status })
  await shared($, w)
  await enter($, ' ')
  expect(w.admits()).toEqual([])
  expect(await enter($, ' jd s9 ')).toContain("That's not it. Ask gus to read it again.")
  expect(w.admits()).toEqual([{ code: ' jd s9 ' }])
  expect(w.closed).toEqual([])
  status = 'dead'
  expect(await enter($, CODE)).toContain('Not let in: the coroh daemon did not answer.')
  status = 409
  expect(await enter($, CODE)).toContain('Not let in (busy).')
  status = 200
  await enter($, CODE)
  expect(w.closed).toEqual(['coroh-join'])
  expect(w.room().joinUi?.note).toBe(undefined)
  // In the dialog there is no chat field for the keys to land in.
  expect(w.focused).toEqual([])
  expect(w.outside().includes(CODE)).toBe(false)
  expect(w.outside().includes('jd s9')).toBe(false)
  expect(JSON.stringify(w.room()).includes(CODE)).toBe(false)
})

test('several waiting: a wrong code matches no one; a right one leaves the dialog for the others', async ($, on) => {
  let status = 404
  const w = world(on, { requests: [asks(1, 'gus'), asks(2, 'kit')], admit: () => status })
  await shared($, w)
  expect(await enter($, 'AAAA')).toContain('That code matches no one waiting.')
  status = 200
  await enter($, CODE)
  expect(w.closed).toEqual([])
  const ui = await mount($, 'coroh-join')
  await ui.press({ key: `reject:${peer(2)}` })
  expect(w.posts.filter(p => p.path === '/v1/reject').map(p => p.body)).toEqual([{ peer: peer(2) }])
  await ui.unmount()
  await w.requests()
  expect(w.closed).toEqual(['coroh-join'])
})

for (const open of ['placed', 'rejects'] as const) {
  test(`two waiting, and the feed drops the one let in before the answer comes (${open}): the field stays for the other`, async ($, on) => {
    const two = [asks(1, 'gus'), asks(2, 'kit')]
    let w!: W
    w = world(on, { requests: open === 'placed' ? two : [], open, admit: () => (w.setRoom({ requests: [two[1]] }), 200) })
    await shared($, w)
    if (open === 'rejects') await w.requests(...two)
    const ui = await mount($, open === 'placed' ? 'coroh-join' : 'coroh')
    await ui.input({ key: 'admit', text: CODE })
    await ui.unmount()
    expect(w.admits()).toEqual([{ code: CODE }])
    expect(w.room().requests.map((r: any) => r.name)).toEqual(['kit'])
    expect([w.closed, w.focused]).toEqual([[], []])
  })
}

test('one waiting, and another asks before the answer comes: the dialog stays; with the list already empty it goes', async ($, on) => {
  let next: object[] = [asks(2, 'kit')]
  let w!: W
  w = world(on, { requests: [asks(1, 'gus')], admit: () => (w.setRoom({ requests: next }), 200) })
  await shared($, w)
  await enter($, CODE)
  expect(w.closed).toEqual([])
  next = []
  await enter($, CODE)
  expect(w.closed).toEqual(['coroh-join'])
})

test("the daemon's word on a wrong code, which repeats it, is not kept", async ($, on) => {
  const w = world(on, { requests: [asks(1, 'gus')] })
  await shared($, w)
  await w.feed({ t: 'notice', text: `no one waiting has code ${CODE}` })
  expect(w.room().notice).toBe(undefined)
  await w.feed({ t: 'notice', text: 'something else' })
  expect(w.room().notice).toBe('something else')
})

test('only the code field lets anyone in: no Button of either pane or the band posts /v1/admit', async ($, on) => {
  const w = world(on, { requests: [asks(1, 'gus'), asks(2, 'kit')] })
  await shared($, w)
  let pressed = 0
  for (const failed of [false, true]) {
    for (const make of [() => mount($, 'coroh-join'), () => mount($, 'coroh'), () => band($)]) {
      const first = await make()
      const keys = (await first.findAll({ type: 'Button' })).map((b: any) => b.key as string).filter(k => k !== 'stop')
      await first.unmount()
      for (const key of keys) {
        w.setRoom({ requests: [asks(1, 'gus')], joinUi: failed ? { failed: true } : undefined })
        const ui = await make()
        if (await ui.find({ type: 'Button', key })) {
          await ui.press({ key })
          pressed++
        }
        await ui.unmount()
      }
    }
  }
  expect(pressed > 8).toBe(true)
  expect(w.admits()).toEqual([])
})

// ---- A request arrives --------------------------------------------------------------------

test('a new request: the knock, one fixed notification, the dialog opened with the keys asked for, no toast', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await w.requests(asks(1, 'MARKER-NAME'))
  expect(w.played).toEqual(['sounds/knock.wav'])
  expect(w.notices.map(n => [n.text ?? n.message ?? n.body, n.title])).toEqual([[REQUEST_NOTIFICATION, 'coroh']])
  expect(w.dialogs()).toEqual([{ id: 'coroh-join', title: 'Join request', focus: true, closeOnEscape: true, holdToasts: true, rows: 7 }])
  expect(w.toasts).toEqual([])
  // The same list again, and one going, are no news.
  await w.requests(asks(1, 'MARKER-NAME'))
  expect(w.dialogs().length).toBe(1)
  await w.requests()
  expect(w.closed).toEqual(['coroh-join'])
  expect(w.played.length).toBe(1)
  expect(w.outside().includes('MARKER-NAME')).toBe(false)
})

test('at most one notification in 30 seconds; every request knocks', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await w.requests(asks(1, 'gus'))
  await w.requests(asks(1, 'gus'), asks(2, 'kit'))
  expect(w.notices.length).toBe(1)
  expect(w.played.length).toBe(2)
  // (A stream silent for four seconds would be given up.)
  for (let ms = 0; ms < NOTIFY_EVERY_MS; ms += 2000) {
    await w.clock.advance(2000)
    await w.feed()
  }
  await w.requests(asks(1, 'gus'), asks(2, 'kit'), asks(3, 'ana'))
  expect(w.notices.length).toBe(2)
  expect(w.played.length).toBe(3)
})

test('asking again and again takes the keys once in 30 seconds; letting someone in starts over', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await w.requests(asks(1, 'a'))
  await w.requests()
  await w.requests(asks(2, 'b'))
  await w.requests(asks(3, 'c'))
  // The two that came soon after: no dialog, the toast.
  expect([w.dialogs().length, w.played.length, w.toasts]).toEqual([1, 3, [REQUEST_TOAST, REQUEST_TOAST]])
  // A press opens it whenever it is made.
  const ui = await band($)
  await ui.press({ key: 'join-enter' })
  await ui.unmount()
  expect(w.dialogs().length).toBe(2)
  await enter($, CODE)
  await w.requests()
  await w.requests(asks(4, 'd'))
  expect(w.dialogs().length).toBe(3)
  for (let ms = 0; ms < NOTIFY_EVERY_MS; ms += 2000) {
    await w.clock.advance(2000)
    await w.feed()
  }
  await w.requests(asks(5, 'e'))
  expect(w.dialogs().length).toBe(4)
})

test('not placed (a narrow terminal): the toast; the band and the chip open it at any width and ask for the keys', async ($, on) => {
  const w = world(on, { open: 'unasked-not-placed' })
  await shared($, w)
  await w.requests(asks(1, 'gus'))
  expect(w.toasts).toEqual([REQUEST_TOAST])
  expect(w.room().joinUi).toBe(undefined)
  let ui = await band($)
  await ui.press({ key: 'join-enter' })
  await ui.unmount()
  expect(w.dialogs().length).toBe(2)
  expect(w.focused).toEqual([['coroh-join', 'admit']])
  ui = await mount($, 'coroh')
  const chip = await ui.find({ type: 'Button', key: 'join-open' })
  expect([chip?.text, chip?.props.variant]).toEqual(['1 asking to join', 'primary'])
  await ui.press({ key: 'join-open' })
  await ui.unmount()
  expect(w.dialogs().length).toBe(3)
  expect(w.toasts.length).toBe(1)
})

for (const open of ['rejects', 'not-placed'] as const) {
  test(`last resort (${open}): the coroh pane draws the same fields, after the chat field, and takes the code`, async ($, on) => {
    const w = world(on, { open })
    await shared($, w)
    await w.requests(asks(1, 'gus'))
    if (open === 'not-placed') {
      // Unasked and not placed is a narrow terminal, not a failure: the person's own press decides.
      expect(w.room().joinUi).toBe(undefined)
      const ui = await band($)
      await ui.press({ key: 'join-enter' })
      await ui.unmount()
    }
    expect(w.room().joinUi).toEqual({ failed: true })
    const ui = await mount($, 'coroh')
    const t = await lines(ui)
    for (const x of ['● gus wants to join', ASK_GUS, '<code>', THEY, '[Reject]']) expect(t).toContain(x)
    expect((await controls(ui)).map(c => c[0]).slice(0, 6)).toEqual(['say', 'tab', 'stop', 'join-open', 'admit', `reject:${GUS}`])
    expect((await ui.find({ type: 'Input', key: 'admit' }))?.props.autoFocus).toBe(undefined)
    await ui.input({ key: 'admit', text: CODE })
    expect(w.admits()).toEqual([{ code: CODE }])
    // Off the field before it goes, so what is typed next is no chat line.
    expect(w.focused).toEqual([['coroh', 'tab']])
    await ui.unmount()
  })
}

test('a sound and a notification that never finish hold nothing', async ($, on) => {
  const w = world(on, { hang: true })
  await shared($, w)
  await w.requests(asks(1, 'gus'))
  expect(w.dialogs().length).toBe(1)
  await w.feed({ t: 'presence', members: [HOST, IN] }, { t: 'requests', requests: [] })
  expect(w.room().members.length).toBe(2)
  expect(w.toasts).toEqual([SOMEONE_JOINED])
  expect(w.played).toEqual(['sounds/knock.wav', 'sounds/in.wav'])
})

// ---- The chimes ---------------------------------------------------------------------------

test('someone coming in sounds `in` and says so without a name; leaving, chat and rows sound nothing', async ($, on) => {
  const w = world(on)
  await shared($, w)
  await w.feed({ t: 'presence', members: [HOST, IN] })
  expect(w.played).toEqual(['sounds/in.wav'])
  expect(w.toasts).toEqual([SOMEONE_JOINED])
  await w.feed({ t: 'chat', seq: 1, ts: 1, who: 'gus', from: GUS, kind: 'human', text: 'hi', verified: true }, { t: 'presence', members: [HOST] })
  expect(w.played.length).toBe(1)
})

test('chimes off: no sound, everything else the same', { options: { chimes: false } }, async ($, on) => {
  const w = world(on)
  await shared($, w)
  await w.requests(asks(1, 'gus'))
  await w.feed({ t: 'presence', members: [HOST, IN] })
  expect(w.played).toEqual([])
  expect(w.notices.length).toBe(1)
  expect(w.dialogs().length).toBe(1)
  expect(w.toasts).toEqual([SOMEONE_JOINED])
})

// ---- The band -----------------------------------------------------------------------------

test('the band: the invite, one asking, several asking, then nothing; digits only where a digit does it', async ($, on) => {
  const w = world(on)
  await shared($, w)
  const drawn = async () => {
    const ui = await band($)
    const out = [shown(await ui.drawn()), await controls(ui)]
    for (const b of await ui.findAll({ type: 'Button' })) expect((b as any).props.plain).toBe(true)
    await ui.unmount()
    return out
  }
  let [text, keys] = await drawn()
  expect(text).toContain('coroh · Invite ready · ')
  expect(keys).toEqual([['copy', '1']])
  let ui = await band($)
  await ui.press({ key: 'copy' })
  await ui.unmount()
  expect(w.copies.at(-1)).toEqual({ text: LINE, surface: 'terminal' })

  await w.requests(asks(1, 'gus'))
  ;[text, keys] = await drawn()
  expect(text).toContain('coroh · gus is asking to join · ')
  expect(keys).toEqual([
    ['join-enter', '1'],
    [`reject:${GUS}`, '2'],
  ])
  ui = await band($)
  // The name in a Text of its own, cut there and nowhere else.
  expect((await ui.find({ type: 'Text', text: /^gus$/ }))?.props.wrap).toBe('truncate-end')
  await ui.press({ key: `reject:${GUS}` })
  await ui.unmount()
  expect(w.posts.filter(p => p.path === '/v1/reject').map(p => p.body)).toEqual([{ peer: GUS }])

  await w.requests(asks(1, 'gus'), asks(2, 'kit'))
  ;[text, keys] = await drawn()
  expect(text).toContain('coroh · 2 people are asking to join · ')
  expect(keys).toEqual([['join-enter', '1']])

  await w.feed({ t: 'presence', members: [HOST, IN] }, { t: 'requests', requests: [] })
  ;[text, keys] = await drawn()
  expect([String(text).includes('coroh'), keys]).toEqual([false, []])
})

test('the band yields to a survey; none in a session that shares nothing, or for a guest with nothing to pull', async ($, on) => {
  const w = world(on)
  const has = async (survey = false) => {
    const ui = await band($, 'terminal', survey)
    const t = shown(await ui.drawn())
    await ui.unmount()
    return t.includes('coroh')
  }
  await $.session.start(START)
  expect(await has()).toBe(false)
  await w.run($, 'share')
  expect([await has(), await has(true)]).toEqual([true, false])
  w.setRoom({ role: 'guest', state: 'joined', requests: [asks(1, 'gus')] })
  expect(await has()).toBe(false)
})

for (const surface of SURFACES) {
  test(`the band (${surface}): one row by priority: a join request, the oldest work not put away, the invite; its digits act`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const sent = (id: number, state = 'open') => ({ id, identity: GUS, tip: 'ab'.repeat(20), base: 'cd'.repeat(20), commits: 2, state, fails: 0, hasBase: true })
    const offers = (list: object[]) => ({ offers: { available: true, accept: true, list, keptBytes: 0 } })
    const drawn = async (survey = false) => {
      const ui = await band($, surface, survey)
      const out = [shown(await ui.drawn()), await controls(ui)]
      await ui.unmount()
      return out
    }
    // Work from someone who has left still stands before the invite.
    w.setRoom(offers([sent(1)]))
    expect(await drawn()).toEqual([expect.stringContaining('coroh · a guest sent 2 commits · '), [['offer-review:1', '1'], ['offer-later:1', '2']]])
    await w.feed({ t: 'presence', members: [HOST, IN] })
    w.setRoom(offers([sent(1), sent(2), sent(3, 'taking')]))
    expect(await drawn()).toEqual([expect.stringContaining('coroh · gus sent 2 commits (+1 more) · '), [['offer-review:1', '1'], ['offer-later:1', '2']]])
    expect((await drawn(true))[1]).toEqual([])
    await w.requests(asks(1, 'kit'))
    expect((await drawn())[1]).toEqual([['join-enter', '1'], [`reject:${GUS}`, '2']])
    await w.requests()
    let ui = await band($, surface)
    expect((await ui.find({ type: 'Text', text: /^gus$/ }))?.props.wrap).toBe('truncate-end')
    await ui.press({ key: 'offer-later:1' })
    await ui.unmount()
    expect(await drawn()).toEqual([expect.stringContaining('coroh · gus sent 2 commits · '), [['offer-review:2', '1'], ['offer-later:2', '2']]])
    const opens = w.opens.filter(o => o.id === 'coroh').length
    ui = await band($, surface)
    await ui.press({ key: 'offer-review:2' })
    await ui.unmount()
    expect(w.posts.filter(p => p.path === '/v1/offers/take').map(p => p.body)).toEqual([{ id: 2 }])
    // What comes of it is in the pane.
    expect(w.opens.filter(o => o.id === 'coroh').length).toBe(opens + 1)
  })

  test(`the band (${surface}): a guest's row while the host has new commits; Pull opens the pane, Later puts it away`, async ($, on) => {
    const w = world(on)
    await pending($, w)
    await w.feed({ t: 'presence', members: [HOST, IN] }, { t: 'join', state: 'joined', me: GUS })
    const head = 'ab'.repeat(20)
    const lacks = (extra: object = {}) => w.setRoom({ guestCode: { grant: { commits: true, uncommitted: false }, hostHead: head, hasHead: false, repo: 'ok', relation: 'same', ...extra } })
    const drawn = async (survey = false) => {
      const ui = await band($, surface, survey)
      const out = [shown(await ui.drawn()), await controls(ui)]
      await ui.unmount()
      return out
    }
    lacks({ hasHead: true })
    expect((await drawn())[1]).toEqual([])
    lacks()
    expect(await drawn()).toEqual([expect.stringContaining('coroh · hana has new commits · '), [['pull', '1'], ['pull-later', '2']]])
    expect((await drawn(true))[1]).toEqual([])
    const opens = w.opens.filter(o => o.id === 'coroh').length
    let ui = await band($, surface)
    await ui.press({ key: 'pull' })
    await ui.unmount()
    expect(w.posts.filter(p => p.path === '/v1/sync/fetch').map(p => p.body)).toEqual([{ uncommitted: false }])
    expect(w.opens.filter(o => o.id === 'coroh').length).toBe(opens + 1)
    lacks()
    ui = await band($, surface)
    await ui.press({ key: 'pull-later' })
    await ui.unmount()
    expect((await drawn())[1]).toEqual([])
    // The next commit of the host's asks again.
    lacks({ hostHead: 'cd'.repeat(20) })
    expect((await drawn())[1]).toEqual([['pull', '1'], ['pull-later', '2']])
  })
}

// ---- Names --------------------------------------------------------------------------------

test('a name is drawn by Text alone: in no key, label or prop of any control', async ($, on) => {
  const NAME = 'MARKER-NAME'
  const w = world(on)
  await shared($, w)
  await w.requests(asks(1, NAME))
  for (const failed of [false, true]) {
    w.setRoom({ joinUi: failed ? { failed: true } : undefined })
    for (const surface of SURFACES) {
      for (const make of [() => mount($, 'coroh-join', surface), () => mount($, 'coroh', surface), () => band($, surface)]) {
        const ui = await make()
        walk(await ui.drawn(), x => {
          if (x.type === 'Text') return
          expect(JSON.stringify([keyOf(x), x.props ?? {}]).includes(NAME)).toBe(false)
          for (const c of x.children ?? []) if (typeof c === 'string') expect(c.includes(NAME)).toBe(false)
        })
        await ui.unmount()
      }
    }
  }
  expect(w.outside().includes(NAME)).toBe(false)
})

// ---- The guest's side ---------------------------------------------------------------------

/** `/coroh join`, with the code to read out. */
async function pending($: Engine, w: W) {
  await $.session.start(START)
  await w.run($, `join ${TICKET}`)
  await w.clock.settle()
  await w.feed({ t: 'join', state: 'pending', code: CODE, host_name: 'hana' })
  w.d.state = { ...w.d.state, state: 'pending', join: { code: CODE, host_name: 'hana' } }
  expect(w.room().state).toBe('pending')
}
const ONCE = "Once you're in, everyone in the session sees your prompts and your Claude's notes and replies, and each Claude is told when both change the same file."

for (const surface of SURFACES) {
  test(`the guest waiting (${surface}): the code large in a box, whom to read it to, that it waits`, async ($, on) => {
    const w = world(on)
    await pending($, w)
    const words = surface === 'terminal' ? '⠋ Waiting for' : 'Waiting for'
    expect(await look(mount($, 'coroh', surface))).toEqual(['coroh [Leave]', 'J  D  S  9', 'Read this to hana', `${words} hana to let you in`, ONCE, 'joining as gus'])
    const ui = await mount($, 'coroh', surface)
    expect((await ui.find({ type: 'Text', text: /^J  D  S  9$/ }))?.props).toMatchObject({ bold: true, mono: true, size: 'title' })
    await ui.unmount()
  })
}

test('the guest waiting, short: whom and the code on the first row', async ($, on) => {
  const w = world(on)
  await pending($, w)
  expect(await look(mount($, 'coroh', 'terminal', 6))).toEqual(['Read this to hana:   J  D  S  9 [Leave]', '⠋ Waiting for hana to let you in', ONCE, 'joining as gus'])
  const ui = await mount($, 'coroh', 'terminal', 6)
  // What they will share is said whole: it wraps.
  expect((await ui.find({ type: 'Text', text: /^Once you're in/ }))?.props.wrap).toBe(undefined)
  await ui.unmount()
})

test("the guest's code is drawn in the coroh pane only; being let in says so and sounds `in`, once", async ($, on) => {
  const w = world(on)
  await pending($, w)
  for (const make of [() => mount($, 'coroh-join'), () => band($)]) {
    const ui = await make()
    expect(/J ?D|J  D/.test(shown(await ui.drawn()))).toBe(false)
    await ui.unmount()
  }
  expect(w.played).toEqual([])
  w.d.state = { ...w.d.state, state: 'joined', me: GUS, host: { id: HANA, name: 'hana' }, members: [HOST, IN], join: null }
  await w.feed({ t: 'presence', members: [HOST, IN] }, { t: 'join', state: 'joined', me: GUS })
  expect(w.room().state).toBe('joined')
  expect(w.toasts).toEqual([YOU_ARE_IN])
  expect(w.played).toEqual(['sounds/in.wav'])
  expect(w.dialogs()).toEqual([])
  for (const form of [CODE, 'J  D  S  9']) expect(w.outside().includes(form)).toBe(false)
})
