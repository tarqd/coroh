import { expect, mock, test } from 'claude-code/testing'

import { REQUEST_TOAST, finishEnded } from '../hooks/feed'
import { clearLink } from '../hooks/host'
import { forwardCommand } from '../hooks/ports'
import { S } from '../hooks/shared'
import { requestsAbove } from '../hooks/view'

// Checkpoint PK: the host pane (view.tsx, actions in host.ts), forward to
// Claude, the status row and `/coroh kick`, against a stand-in daemon. Every
// pane test runs on both surfaces.

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = 'ef'.repeat(32)
const TICKET = 'corohTICKET0MARKER0x9q8w7e6r5t4y3u2i1o'
const ME = 'aa'.repeat(32)
const ANA = 'cc'.repeat(32)
const BO = 'ee'.repeat(32)
const GUEST_MARK = 'MARKER-NAME-G7'
const GUEST2 = 'dd'.repeat(32)

const SURFACES = ['terminal', 'desktop'] as const

const HOSTING = {
  role: 'host',
  state: 'hosting',
  me: ME,
  host: { id: ME, name: 'Hana' },
  room: { kind: 'co_claude', ticket: TICKET, locked: false },
  members: [
    { peer: ME, identity: ME, kind: 'person', name: 'Hana', role: 'host' },
    { peer: ANA, identity: ANA, kind: 'person', name: 'Ana', role: 'guest' },
    { peer: GUEST2, identity: GUEST2, kind: 'person', name: GUEST_MARK, role: 'guest' },
  ],
  requests: [{ peer: BO, identity: BO, kind: 'person', name: 'Bo', known: false }],
  session: { status: 'idle', tool_results: false },
  exposure: [{ code: 'shared', text: 'sharing this session: anyone you admit can read this conversation', ts: 1 }],
  cursor: 0,
  row_seq: 0,
  last_row: null,
  anchor: null,
}

type Call = { path: string; method: string; body: any; raw: string }
type Route = (c: Call) => { status: number; body: unknown } | 'deny'

type Opts = {
  /** The state a share leaves (absent: HOSTING). */
  shareState?: any
  /** Feed events for the first stream (absent: no feed). */
  events?: object[]
  /** Route stand-ins by `METHOD /path`. */
  routes?: Record<string, Route>
  /** What $.prompt.read answers. */
  draft?: string
  /** What prompt.fill answers. */
  fill?: { isFilled: boolean; refusal?: 'no_composer' | 'dialog' | 'unanswered' }
  /** What ui.copy answers. */
  copy?: { isCopied: true } | { isCopied: false; reason: string }
  /** Holds the first feed answer until it settles. */
  gate?: Promise<void>
  /** What GET /v1/sync/preview answers (absent: PREVIEW). */
  preview?: any
  /** POST /v1/sync/grant turning a level on is refused with this reason. */
  grantRefuse?: string
  /** What $.session.repo answers (absent: a stand-in that refuses). */
  repo?: { root: string } | null
  /** What $.vcs.detect answers: the folder asked about as the copy's root (`here`), or none. */
  detect?: 'here' | null
  /** $.state values a reload kept (raw, shape-wrapped). */
  kept?: Record<string, unknown>
}

/** How `posts` shows the share's grant key wherever it was sent. */
const SHARE_KEY = 'SHARE_KEY'

function world(on: On, opts: Opts = {}) {
  const clock = mock.clock(on)
  mock.env(on, { COROH_BIN: '/opt/coroh' })
  mock.store(on, { trusted_bins: ['/opt/coroh'] })
  const session = mock.session(on)
  const calls: Call[] = []
  const statuses: (string | undefined)[] = []
  const fills: any[] = []
  const copies: any[] = []
  const submits: any[] = []
  const commands: any[] = []
  const closed: string[] = []
  const answers: string[] = []
  /** The folders $.vcs.detect was asked about. */
  const detected: string[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  for (const [k, value] of Object.entries(opts.kept ?? {})) kv.set(k, { value, version: 1 })
  const d = {
    state: { role: 'none', state: 'idle', cursor: 0 } as any,
    toolResults: false,
    grant: { commits: false, uncommitted: false },
    /** The share's grant_key, as the daemon keeps it (a turn-on needs it). */
    grantKey: undefined as string | undefined,
    /** What GET /v1/sync/preview answers from now on (absent: `opts.preview`, else PREVIEW). */
    preview: undefined as any,
    /** How long GET /v1/sync/preview takes to answer (on the mock clock). */
    previewDelayMs: 0,
  }

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('command.run', (_, e) => {
    commands.push(e)
    return { text: '' } as any
  })
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.state', (_, e) => ({ status: e.status }))
  on('session.root', () => ({ value: '/work' }))
  if (opts.repo !== undefined) {
    const repo = opts.repo
    on('session.repo', () => ({ value: repo ? { root: repo.root, remote: null, internal: false, name: null } : null }))
  }
  if (opts.detect !== undefined) {
    const copy = opts.detect
    on('vcs.detect', (_, e) => {
      detected.push(e.path)
      return copy ? { vcs: 'git', root: e.path, mainRoot: null, revision: null, branch: null, defaultBranch: null, remote: null } : null
    })
  }
  on('session.redact', (_, e) => ({ value: e.text }))
  on('session.messages', () => ({ value: [] as any }))
  /** $.ui.open calls and $.ui.toast texts, as raised. */
  const opens: any[] = []
  const toasts: string[] = []
  on('ui.open', (_, e) => {
    opens.push(e)
    return { value: { isPlaced: true } }
  })
  on('ui.toast', (_, e) => {
    toasts.push(e.text)
    return { value: undefined }
  })
  on('ui.close', (_, e) => {
    closed.push(e.id)
    return { value: undefined }
  })
  on('ui.status', (_, e) => {
    statuses.push(e.text)
    return { value: undefined }
  })
  on('ui.copy', (_, e) => {
    copies.push(e)
    return { value: (opts.copy ?? { isCopied: true }) as any }
  })
  on('prompt.read', () => ({ value: { text: opts.draft ?? '', cursor: (opts.draft ?? '').length } }))
  on('prompt.fill', (_, e) => {
    fills.push(e)
    return opts.fill ?? { isFilled: true }
  })
  on('prompt.submit', (_, e) => {
    submits.push(e)
    return e as any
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
  const ok = (stdout = '') => ({ value: { exitCode: 0, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any })
  on('process.run', (_, e) => {
    const [, a1, a2] = e.argv
    if (a1 === 'daemon' && a2 === 'start') return ok(`${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 })}\n`)
    // A daemon is single-use: the next start is a fresh one.
    if (a1 === 'daemon' && a2 === 'stop') d.state = { role: 'none', state: 'idle', cursor: 0 }
    return ok('{}\n')
  })
  on('process.spawn', async function* () {
    await clock.sleep(10_000_000)
    return { value: { code: 0, signal: null } }
  })
  const reply = (status: number, body: unknown) => ({
    value: { status, ok: status >= 200 && status < 300, headers: {}, text: typeof body === 'string' ? body : JSON.stringify(body) },
  })
  let fed = false
  on('http.fetch', async (_, e) => {
    const u = new URL(e.url)
    const init = e.init ?? {}
    const raw = typeof init.body === 'string' ? init.body : ''
    const c: Call = { path: u.pathname + u.search, method: init.method ?? 'GET', body: raw ? JSON.parse(raw) : undefined, raw }
    calls.push(c)
    if ((init.headers as Record<string, string>)?.['x-coroh-token'] !== TOKEN) return reply(401, { error: { code: 'bad_token' } })
    const key = `${c.method} ${u.pathname}`
    const custom = opts.routes?.[key]
    if (custom) {
      const r = custom(c)
      return r === 'deny' ? { deny: 'no answer' } : reply(r.status, r.body)
    }
    switch (key) {
      case 'GET /v1/state':
        return reply(200, d.state)
      case 'POST /v1/share':
        d.state = opts.shareState ?? HOSTING
        d.grantKey = typeof c.body?.grant_key === 'string' ? c.body.grant_key : undefined
        return reply(200, { ticket: TICKET })
      case 'POST /v1/session':
        if (typeof c.body?.tool_results === 'boolean') d.toolResults = c.body.tool_results
        return reply(200, { ok: true, session: { status: 'idle', tool_results: d.toolResults } })
      case 'GET /v1/sync/preview':
        if (d.previewDelayMs) await clock.sleep(d.previewDelayMs)
        return reply(200, d.preview ?? opts.preview ?? PREVIEW)
      case 'POST /v1/sync/grant': {
        const want = {
          commits: typeof c.body?.commits === 'boolean' ? c.body.commits : d.grant.commits,
          uncommitted: typeof c.body?.uncommitted === 'boolean' ? c.body.uncommitted : d.grant.uncommitted,
        }
        const widens = (want.commits && !d.grant.commits) || (want.uncommitted && !d.grant.uncommitted)
        if ((c.body?.commits === true || c.body?.uncommitted === true) && (!d.grantKey || c.body?.grant_key !== d.grantKey)) {
          return reply(403, { error: { code: 'grant_key', message: 'MARKER-DAEMON-MESSAGE' } })
        }
        if (widens && opts.grantRefuse) {
          return reply(409, { error: { code: 'code_unavailable', reason: opts.grantRefuse, message: 'MARKER-DAEMON-MESSAGE' } })
        }
        d.grant = want
        return reply(200, { ok: true, grant: want })
      }
      case 'GET /v1/feed':
        if (!fed && opts.events && !u.searchParams.has('wait')) {
          fed = true
          if (opts.gate) await opts.gate
          return reply(200, [{ t: 'open', cursor: 0 }, ...opts.events].map(x => JSON.stringify(x)).join('\n') + '\n')
        }
        return { deny: 'no more feed' }
      default:
        return reply(200, { ok: true })
    }
  })
  const run = async ($: Engine, args: string, origin: any = CMD.origin) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD, origin })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    answers.push(out.text ?? '')
    return out.text ?? ''
  }
  /** POST bodies to `path`; the share's grant key, where sent, reads SHARE_KEY. */
  const posts = (path: string) =>
    calls
      .filter(c => c.method === 'POST' && c.path === path)
      .map(c => (d.grantKey && c.body?.grant_key === d.grantKey ? { ...c.body, grant_key: SHARE_KEY } : c.body))
  const room = (): any => (kv.get('coroh.room')?.value as any)?.value
  /** The `pane` atom as stored, shape and all (undefined: never written). */
  const paneStored = (): any => kv.get('coroh.pane')?.value
  /** Every $.state value, as JSON. */
  const stateText = () => JSON.stringify([...kv.values()].map(v => v.value))
  return { detected, clock, d, calls, statuses, fills, copies, submits, commands, closed, answers, session, run, posts, room, paneStored, stateText, opens, toasts }
}

type W = ReturnType<typeof world>

// The worlds answer $.state themselves (state.get/state.set stand-ins), so a
// write does not redraw a mounted pane: a test that reads the pane after a
// press draws it again.
async function redraw($: Engine, ui: { unmount: () => Promise<void> }, surface: (typeof SURFACES)[number]) {
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: { title: 'coroh', isFocused: false, bodyColumns: 100, placement: 'dock', scroll: { offset: 0, bodyRows: 40 }, view: {} },
} as const

/** The pane with tab `tab` shown: the person's own press (unless it is shown already), then drawn again (this world's $.state does not redraw). */
async function onTab($: Engine, surface: (typeof SURFACES)[number], tab: 'chat' | 'room') {
  const ui = await $.ui.mount({ ...PANE, surface })
  const button = await ui.find({ type: 'Button', key: `tab:${tab}` })
  if (!button || button.text.startsWith('• ')) return ui
  await ui.press({ key: `tab:${tab}` })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}
const roomTab = ($: Engine, surface: (typeof SURFACES)[number]) => onTab($, surface, 'room')
const chatTab = ($: Engine, surface: (typeof SURFACES)[number]) => onTab($, surface, 'chat')

async function shared($: Engine, w: W) {
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
}

const chat = (n: number, seq: number, from: string, who: string, text: string) => ({ n, t: 'chat', seq, ts: 1, who, from, kind: 'human', text, verified: true })

// ---- The share answer (1c) -------------------------------------------------------------

test('the share answer says the rest of a running turn is shared too', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(w.answers[0]).toContain('If Claude is in the middle of a turn, the rest of that turn is shared too.')
  expect(w.answers[0]).toContain('since you started sharing')
})

for (const surface of SURFACES) {
  for (const [name, shown] of [['hana', true], ['a b', false], ['x'.repeat(33), false], ['-x', false]] as const) {
    test(`pane (${surface}): the host's identity line for ${name.slice(0, 8)}: ${shown ? 'under the binary line' : 'none'}`, async ($, on) => {
      const w = world(on, { shareState: { ...HOSTING, identity_name: name } })
      await shared($, w)
      const ui = await roomTab($, surface)
      const t: string[] = (await ui.findAll({ type: 'Text' })).map((x: any) => x.text)
      await ui.unmount()
      if (shown) expect(t[t.indexOf('binary /opt/coroh') + 1]).toBe(`identity ${name}`)
      else expect(t.some(x => x.startsWith('identity '))).toBe(false)
      expect(w.room().identity).toBe(shown ? name : undefined)
    })
  }
}

test('no identity_name in state: no identity line', async ($, on) => {
  const w = world(on)
  await shared($, w)
  const ui = await roomTab($, 'terminal')
  const t: string[] = (await ui.findAll({ type: 'Text' })).map((x: any) => x.text)
  await ui.unmount()
  expect(t.some(x => x.startsWith('identity '))).toBe(false)
})

for (const surface of SURFACES) {
  // ---- Invite ------------------------------------------------------------------------

  test(`pane (${surface}): Copy invite hands $.ui.copy exactly the ticket; the ticket is in no state value and no other answer`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: TICKET }))?.text).toBe(TICKET)
    expect((await ui.find({ type: 'Text', text: /^Invite \(/ }))?.text).toBe('Invite (people ask with this ticket; you let each one in)')
    await ui.press({ key: 'copy' })
    expect(w.copies).toEqual([{ text: TICKET, surface }])
    const again = await redraw($, ui, surface)
    expect((await again.find({ type: 'Text', text: COPIED_RE }))?.text).toBe('invite copied')
    await again.unmount()
    expect(w.stateText().includes(TICKET)).toBe(false)
    for (const args of ['lock', 'unlock', 'kick Ana', 'kick nobody', 'say hi', '', 'stop']) await w.run($, args)
    expect(w.answers.filter(a => a.includes(TICKET)).length).toBe(1)
    expect(w.answers[0]).toContain(TICKET)
    expect(w.stateText().includes(TICKET)).toBe(false)
  })

  test(`pane (${surface}): a copy that did not take says to select the ticket`, async ($, on) => {
    const w = world(on, { copy: { isCopied: false, reason: 'no-clipboard' } })
    await shared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'copy' })
    const again = await redraw($, ui, surface)
    expect((await again.find({ type: 'Text', text: COPIED_RE }))?.text).toBe('could not copy here: select the ticket above')
    await again.unmount()
  })

  // ---- Admission and people ------------------------------------------------------------

  test(`pane (${surface}): Reject and Kick post the peer id of the row pressed; keys carry ids, never names`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await roomTab($, surface)
    const keys = (await ui.findAll({ type: 'Button' })).map(b => b.key ?? '')
    expect(keys).toContain(`reject:${BO}`)
    expect(keys).toContain(`kick:${ANA}`)
    expect(keys).toContain(`kick:${GUEST2}`)
    // The host is no guest: no Kick for them.
    expect(keys).not.toContain(`kick:${ME}`)
    for (const k of keys) for (const name of ['Bo', 'Ana', GUEST_MARK, 'Hana']) expect(k.includes(name)).toBe(false)
    await ui.press({ key: `kick:${GUEST2}` })
    await ui.press({ key: `reject:${BO}` })
    expect(w.posts('/v1/kick')).toEqual([{ peer: GUEST2 }])
    expect(w.posts('/v1/reject')).toEqual([{ peer: BO }])
    await ui.unmount()
  })

  test(`pane (${surface}): a failed Kick shows the daemon's code`, async ($, on) => {
    const w = world(on, { routes: { 'POST /v1/kick': () => ({ status: 404, body: { error: { code: 'no_such_peer', message: 'x' } } }) } })
    await shared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: `kick:${ANA}` })
    expect(w.room().notice).toBe('not removed (no_such_peer)')
    await ui.unmount()
  })

  test(`pane (${surface}): Lock, and Unlock on a locked room`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Button', key: 'lock' }))?.text).toBe('Lock')
    await ui.press({ key: 'lock' })
    expect(w.posts('/v1/lock')).toEqual([{ locked: true }])
    await ui.unmount()
  })

  test(`pane (${surface}): Unlock posts locked false`, async ($, on) => {
    const w = world(on, { shareState: { ...HOSTING, room: { ...HOSTING.room, locked: true } } })
    await shared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Button', key: 'lock' }))?.text).toBe('Unlock')
    await ui.press({ key: 'lock' })
    expect(w.posts('/v1/lock')).toEqual([{ locked: false }])
    await ui.unmount()
  })

  test(`pane (${surface}): Stop sharing stops the room, clears the view and the status row, closes the pane`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    await ui.press({ key: 'stop' })
    await ui.unmount()
    expect(w.posts('/v1/stop')).toEqual([{ reason: 'stop' }])
    expect(w.room()).toBe(null)
    expect(w.statuses.at(-1)).toBe(undefined)
    expect(w.closed).toEqual(['coroh'])
    expect(await w.run($, 'lock')).toBe('not sharing')
  })

  test(`pane (${surface}): the exposure lines are still drawn with 300 chat lines`, async ($, on) => {
    const events = Array.from({ length: 320 }, (_, i) => chat(i + 1, i + 1, ANA, 'Ana', `line ${i + 1}`))
    const w = world(on, { events })
    await shared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /^! sharing this session/ }))?.text).toBe(`! ${HOSTING.exposure[0]!.text}`)
    expect((await ui.findAll({ type: 'Text', text: /^Ana: line / })).length).toBe(300)
    await ui.unmount()
    const room = await roomTab($, surface)
    expect((await room.find({ type: 'Text', text: /^! sharing this session/ }))?.text).toBe(`! ${HOSTING.exposure[0]!.text}`)
    expect((await room.find({ type: 'Text', text: TICKET }))?.text).toBe(TICKET)
    await room.unmount()
  })

  // ---- The tool results switch -----------------------------------------------------------

  test(`pane (${surface}): tool results: the first press posts nothing and says what it exposes; the second posts once`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^Tool results/ }))?.text).toBe('Tool results: not shared')
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([])
    expect(w.room().notice).toBe('Guests will also read what tools return (file contents, command output) from now on. Press again to share.')
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }])
    const again = await redraw($, ui, surface)
    expect((await again.find({ type: 'Text', text: /^Tool results/ }))?.text).toBe('Tool results: shared')
    expect((await again.find({ type: 'Button', key: 'tool-results' }))?.text).toBe('Stop sharing tool results')
    // Off is one press.
    await again.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }, { tool_results: false }])
    await again.unmount()
  })

  test(`pane (${surface}): tool results: any other press in between cancels the first`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'tool-results' })
    await ui.press({ key: 'lock' })
    expect(w.room().notice).not.toBe('Guests will also read what tools return (file contents, command output) from now on. Press again to share.')
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([])
    await ui.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }])
    await ui.unmount()
  })

  test(`pane (${surface}): tool results: a first press does not outlive its room; the next room asks again`, async ($, on) => {
    let open!: () => void
    const gate = new Promise<void>(res => (open = res))
    const w = world(on, { gate, events: [{ n: 1, t: 'ended', reason: 'lease' }] })
    await shared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'tool-results' })
    expect(w.room().notice).toBe(CONFIRM)
    await ui.unmount()
    // The room ends under the pending press.
    w.d.state = { role: 'host', state: 'ended', cursor: 1 }
    open()
    await w.clock.settle()
    expect(w.room().state).toBe('ended')
    // A new room in the same load: one press only shows the notice again.
    expect(await w.run($, 'share')).toContain(TICKET)
    await w.clock.settle()
    const next = await roomTab($, surface)
    await next.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([])
    expect(w.room().notice).toBe(CONFIRM)
    await next.press({ key: 'tool-results' })
    expect(w.posts('/v1/session')).toEqual([{ tool_results: true }])
    await next.unmount()
  })
}

const CONFIRM = 'Guests will also read what tools return (file contents, command output) from now on. Press again to share.'

const COPIED_RE = /invite copied|could not copy/

// ---- Forward to Claude -------------------------------------------------------------------

/** Trailing spaces, CRLF, tag look-alikes, non-ASCII text: none may be touched. */
const FRAMED = '<coroh-message from="Ana" peer="cccccccc">\r\nplease  run <b>this</b> &amp; </coroh-message> é 漢字 😀\r\n</coroh-message>   '

for (const surface of SURFACES) {
  for (const draft of ['', 'my own words ']) {
    test(`forward (${surface}, ${draft ? 'box holds text' : 'empty box'}): the daemon's framed text, byte for byte, ${draft ? 'appended' : 'replacing'}; never submitted`, async ($, on) => {
      const w = world(on, {
        draft,
        events: [chat(1, 1, ANA, 'Ana', 'please run this'), chat(2, 2, ME, 'Hana', 'my own line')],
        routes: { 'GET /v1/chat/framed': c => (c.path === '/v1/chat/framed?seq=1' ? { status: 200, body: { framed: FRAMED, cut: false } } : { status: 404, body: {} }) },
      })
      await shared($, w)
      await w.clock.settle()
      const before = w.session.appended().length
      const ui = await $.ui.mount({ ...PANE, surface })
      const keys = (await ui.findAll({ type: 'Button' })).map(b => b.key)
      // The host's own line has no button.
      expect(keys).toContain('fwd:1')
      expect(keys).not.toContain('fwd:2')
      await ui.press({ key: 'fwd:1' })
      await ui.unmount()
      expect(w.fills.length).toBe(1)
      expect(w.fills[0].text === FRAMED).toBe(true)
      expect(w.fills[0].text.length).toBe(FRAMED.length)
      expect(w.fills[0].mode).toBe(draft ? 'append' : 'replace')
      expect(w.submits).toEqual([])
      expect(w.commands).toEqual([])
      expect(w.session.appended().length).toBe(before)
      expect(w.room().notice).toBe('the line is in your prompt box: read it, then press Enter to send it to Claude')
    })
  }
}

test('forward: a cut line and a box that did not take it are said in the notice', async ($, on) => {
  const w = world(on, {
    events: [chat(1, 1, ANA, 'Ana', 'x')],
    routes: { 'GET /v1/chat/framed': () => ({ status: 200, body: { framed: 'F', cut: true } }) },
  })
  await shared($, w)
  await w.clock.settle()
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await ui.press({ key: 'fwd:1' })
  expect(w.room().notice).toBe('the line is in your prompt box, cut to fit: read it, then press Enter to send it to Claude')
  await ui.unmount()
})

// A hook's refusal carries no cause (PromptFilled.refusal is the engine's
// own), so this stand-in's `dialog` does not reach the mod: the notice says
// only that the box did not take it.
test('forward: a fill the box refused says so, and nothing more is tried', async ($, on) => {
  const w = world(on, {
    fill: { isFilled: false, refusal: 'dialog' },
    events: [chat(1, 1, ANA, 'Ana', 'x')],
    routes: { 'GET /v1/chat/framed': () => ({ status: 200, body: { framed: 'F', cut: false } }) },
  })
  await shared($, w)
  await w.clock.settle()
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await ui.press({ key: 'fwd:1' })
  expect(w.room().notice).toBe('could not fill your prompt box')
  expect(w.fills.length).toBe(1)
  expect(w.submits).toEqual([])
  await ui.unmount()
})

const REFUSALS: [string, Route][] = [
  ['a 400 not_forwardable', () => ({ status: 400, body: { error: { code: 'not_forwardable', message: 'x' } } })],
  ['a 404', () => ({ status: 404, body: { error: { code: 'no_such_entry', message: 'x' } } })],
  ['no answer', () => 'deny'],
  ['a 200 without a string framed', () => ({ status: 200, body: { framed: 7 } })],
]

for (const [what, route] of REFUSALS) {
  test(`forward: ${what} fills nothing`, async ($, on) => {
    const w = world(on, { events: [chat(1, 1, ANA, 'Ana', 'x')], routes: { 'GET /v1/chat/framed': route } })
    await shared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
    await ui.press({ key: 'fwd:1' })
    await ui.unmount()
    expect(w.fills).toEqual([])
    expect(w.submits).toEqual([])
    expect(w.room().notice).toMatch(/^not put in your prompt box/)
  })
}

// ---- The status row ------------------------------------------------------------------------

test('status row while hosting: counts and fixed words only, never a name', async ($, on) => {
  const w = world(on)
  await shared($, w)
  expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked')
  for (const s of w.statuses) for (const name of [GUEST_MARK, 'Ana', 'Bo', 'Hana']) expect((s ?? '').includes(name)).toBe(false)
  const ui = await roomTab($, 'terminal')
  await ui.press({ key: 'tool-results' })
  await ui.press({ key: 'tool-results' })
  await ui.unmount()
  expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked · tool results shared')
})

test('status row follows feed changes (a guest leaves, the room locks)', async ($, on) => {
  const w = world(on, {
    shareState: { ...HOSTING, requests: [] },
    events: [
      { n: 1, t: 'presence', members: HOSTING.members.slice(0, 2) },
      { n: 2, t: 'room', locked: true },
    ],
  })
  await shared($, w)
  await w.clock.settle()
  expect(w.statuses.at(-1)).toBe('coroh: sharing · 1 guest · 0 waiting')
})

test('status row on a guest: watching and the state, never the host\'s name; cleared when the guest leaves', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  w.d.state = { role: 'guest', state: 'pending', me: ME, cursor: 0, members: [], requests: [], exposure: [], session: { status: 'idle', tool_results: false }, join: { code: '613 207', host_name: GUEST_MARK } }
  await w.run($, 'join corohTICKETFORJOIN')
  await w.clock.settle()
  expect(w.statuses.at(-1)).toBe('coroh: watching · pending')
  for (const s of w.statuses) expect((s ?? '').includes(GUEST_MARK)).toBe(false)
  await w.run($, 'stop')
  expect(w.statuses.at(-1)).toBe(undefined)
})

// ---- /coroh kick ----------------------------------------------------------------------------

test('/coroh kick <name>: exact name, any case, posts that guest\'s peer; the answer names no one', async ($, on) => {
  const w = world(on)
  await shared($, w)
  const out = await w.run($, `kick ${GUEST_MARK.toLowerCase()}`)
  expect(w.posts('/v1/kick')).toEqual([{ peer: GUEST2 }])
  expect(out).toBe('removed one guest from the room')
})

test('/coroh kick with an unknown, partial, host or ambiguous name posts nothing and repeats no name', async ($, on) => {
  const w = world(on, {
    shareState: {
      ...HOSTING,
      members: [...HOSTING.members, { peer: 'bb'.repeat(32), identity: 'bb'.repeat(32), kind: 'person', name: 'ana', role: 'guest' }],
    },
  })
  await shared($, w)
  for (const name of ['MARKER-UNKNOWN-K1', 'Ana', 'MARKER-NAME', 'Hana', '']) {
    const out = await w.run($, `kick ${name}`)
    expect(out).toBe('no single guest has that name: the Kick buttons in the coroh pane remove one by one')
  }
  expect(w.posts('/v1/kick')).toEqual([])
  for (const a of w.answers.slice(1)) for (const name of ['MARKER-UNKNOWN-K1', 'Ana', 'ana', GUEST_MARK, 'Hana']) expect(a.includes(name)).toBe(false)
})

test('/coroh kick while not sharing answers not sharing', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  expect(await w.run($, 'kick Ana')).toBe('not sharing')
  expect(w.calls).toEqual([])
  expect(w.statuses).toEqual([])
})

// ---- Code sharing (C7): /coroh code, /coroh code off, the Code section ---------------------
//
// Turning code sharing on is the person's own gesture only: two runs of
// `/coroh code` from their Enter or Remote Control in one room, or two
// presses of a pane switch. Nothing typed after `/coroh code` turns it on.
// Every text is display only; the folder is drawn in the pane and in the
// person's own command answers, never in a row a model reads.

const ROOT = '/work/MARKER-FOLDER-Q4/repo'
const HEAD = 'abcdef1234567890abcdef1234567890abcdef12'
const PREVIEW = { available: true, reason: null, root: ROOT, head: HEAD, branch: 'main', changed: 12, new_files: 5, uncommitted_reason: null }
const CODE_STATE = { available: true, reason: null, root: ROOT, grant: { commits: false, uncommitted: false }, uncommitted_reason: null, head: HEAD, branch: 'main' }
const HOSTING_CODE = { ...HOSTING, code: CODE_STATE }
const CODE_ON_STATE = (grant: { commits: boolean; uncommitted: boolean }) => ({
  ...HOSTING,
  code: { ...CODE_STATE, grant },
  exposure: [
    ...HOSTING.exposure,
    ...(grant.commits ? [{ code: 'code_commits', text: EXPOSE_COMMITS, ts: 2 }] : []),
    ...(grant.uncommitted ? [{ code: 'code_uncommitted', text: EXPOSE_UNCOMMITTED, ts: 3 }] : []),
  ],
})

/** The daemon's standing exposure texts (host_role.rs CODE_COMMITS, CODE_UNCOMMITTED). */
const EXPOSE_COMMITS = 'guests can copy the commits your checkout is on, with their history, each time they ask'
const EXPOSE_UNCOMMITTED =
  'guests can list and read your uncommitted changes, including new files that .gitignore does not exclude; they are not checked for secrets'

/** Plan §2.3's first-step answer, word for word, with its placeholders. */
const PLAN_CONSENT =
  'Share code with guests? Folder: ABSOLUTE_PATH. Anyone you admit, now or later, will be able to copy the commits your checkout is on ' +
  '(BRANCH at SHORTID) with their history, list the N files you have changed and read those changes, until you turn it off or the room ends. ' +
  'M of them are new files; new files that .gitignore does not exclude are sent whole (up to 8 MiB each, 64 MiB together). ' +
  'Nothing is checked for secrets. When a guest copies your uncommitted work, coroh saves a snapshot commit under refs/coroh/ in this ' +
  'repository and removes it when the room ends. Guests you already let in can come back without asking again unless you kick them or ' +
  'lock the room. Run /coroh code again to turn it on.'
const CONSENT = PLAN_CONSENT.replace('ABSOLUTE_PATH', ROOT)
  .replace('BRANCH', 'main')
  .replace('SHORTID', 'abcdef1')
  .replace(' N ', ' 12 ')
  .replace('M of', '5 of')
const CONSENT_COMMITS_ONLY =
  `Share code with guests? Folder: ${ROOT}. Anyone you admit, now or later, will be able to copy the commits your checkout is on ` +
  "(main at abcdef1) with their history, until you turn it off or the room ends. Uncommitted changes can't be shared here: line-ending or " +
  'filter settings change file bytes, so only your commits are offered. Nothing is checked for secrets. Guests you already let in can ' +
  'come back without asking again unless you kick them or lock the room. Run /coroh code again to turn it on.'

const CODE_ON =
  'code sharing is on: guests can copy the commits your checkout is on and read your uncommitted changes until you turn it off or the room ends. ' +
  '/coroh code off, or the switches in the coroh pane, turn it off.'
const CODE_ON_COMMITS =
  'code sharing is on for commits: guests can copy the commits your checkout is on until you turn it off or the room ends; your uncommitted changes are not shared. ' +
  '/coroh code off, or the switches in the coroh pane, turn it off.'
const CODE_OFF = 'code sharing is off: guests can no longer copy your commits or read your uncommitted changes'
const NO_REPO = "code sharing can't be turned on: this session's folder is not the top of a git repository"
const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'
const CODE_USAGE = 'usage: /coroh code (asks first, then a second /coroh code turns it on) | /coroh code off'
const LOCK_NOTE = 'Lock stops new joins. It does not stop code sharing; use the switches above.'
const NO_KEY =
  "code sharing can't be turned on in this room: coroh was reloaded since you shared, and the key that turns it on is kept only in the memory of the load that shared. " +
  'Turning it off still works. To share code, /coroh stop and /coroh share again.'

/** Every origin that is not the person's own Enter or Remote Control. */
const NOT_PERSON = [
  { kind: 'sdk' },
  { kind: 'task-notification' },
  { kind: 'scheduled-trigger' },
  { kind: 'peer' },
  { kind: 'peer-send-message' },
  { kind: 'projects-relay' },
  { kind: 'channel', server: 'slack' },
  { kind: 'coordinator' },
  { kind: 'observer' },
  { kind: 'observer-activity' },
  { kind: 'auto-continuation' },
  { kind: 'unclassified' },
  { kind: 'slack-ping' },
  { kind: 'plugin', name: 'other' },
] as const

async function codeShared($: Engine, w: W) {
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
}

const grants = (w: W) => w.posts('/v1/sync/grant')
/** The person reads the consent before the second step (it is refused sooner than a second after the first). */
const read = (w: W) => w.clock.advance(1000)
const previews = (w: W) => w.calls.filter(c => c.path === '/v1/sync/preview').length
/** No row any model reads holds the folder or a consent. */
function nothingToModel(w: W) {
  for (const row of w.session.appended()) {
    const text = JSON.stringify(row)
    expect(text.includes('MARKER-FOLDER-Q4')).toBe(false)
    expect(text.includes('Share code with guests')).toBe(false)
  }
}

// ---- The gesture -------------------------------------------------------------------------------

for (const origin of [{ kind: 'composer' }, { kind: 'bridge' }] as const) {
  test(`/coroh code from ${origin.kind}: the first run asks and turns nothing on; the second turns both levels on`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    expect(await w.run($, 'code', origin)).toBe(CONSENT)
    expect(previews(w)).toBe(1)
    expect(grants(w)).toEqual([])
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    await read(w)
    expect(await w.run($, 'code', origin)).toBe(CODE_ON)
    expect(grants(w)).toEqual([{ commits: true, uncommitted: true, grant_key: SHARE_KEY }])
    expect(w.room().code.grant).toEqual({ commits: true, uncommitted: true })
    expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked · code shared')
    // A third run asks nothing and posts nothing.
    expect(await w.run($, 'code', origin)).toBe('code sharing is already on. /coroh code off, or the switches in the coroh pane, turn it off.')
    expect(grants(w).length).toBe(1)
    nothingToModel(w)
  })
}

test('/coroh code: the consent matches plan §2.3 word for word', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(CONSENT).toContain(`Folder: ${ROOT}.`)
  expect(CONSENT).toContain('with their history')
  expect(CONSENT).toContain('Guests you already let in can come back without asking again')
})

test('/coroh code: one file, one new file, a detached HEAD', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE, preview: { ...PREVIEW, changed: 1, new_files: 1, branch: null } })
  await codeShared($, w)
  const out = await w.run($, 'code')
  expect(out).toContain('(a detached HEAD at abcdef1) with their history, list the 1 file you have changed and read those changes')
  expect(out).toContain('. 1 of them is a new file; new files that .gitignore does not exclude are sent whole')
})

for (const origin of NOT_PERSON) {
  test(`/coroh code from ${origin.kind}: refused, nothing read or posted, and a pending first step is neither spent nor advanced`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    for (const args of ['code', 'code on', 'code yes', 'code commits', 'code  off  now']) expect(await w.run($, args, origin)).toBe(FROM_PERSON_ONLY)
    expect(previews(w)).toBe(0)
    expect(grants(w)).toEqual([])
    // The person asks; a run from elsewhere is not the second step.
    expect(await w.run($, 'code')).toBe(CONSENT)
    expect(await w.run($, 'code', origin)).toBe(FROM_PERSON_ONLY)
    expect(grants(w)).toEqual([])
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    // The person's own second run still is.
    await read(w)
    expect(await w.run($, 'code')).toBe(CODE_ON)
    expect(grants(w)).toEqual([{ commits: true, uncommitted: true, grant_key: SHARE_KEY }])
  })
}

test('/coroh code: words after it never turn anything on, and end a pending first step', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  for (const args of ['code on', 'code yes', 'code commits uncommitted', 'code confirm', 'code OFF', 'code off now']) {
    expect(await w.run($, args)).toBe(CODE_USAGE)
  }
  expect(previews(w)).toBe(0)
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(await w.run($, 'code yes')).toBe(CODE_USAGE)
  // The step was spent: this run asks again.
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(grants(w)).toEqual([])
})

test('/coroh code: any other /coroh command between the two runs ends the first', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  for (const between of ['lock', 'unlock', 'kick nobody', 'say hi', '']) {
    expect(await w.run($, 'code')).toBe(CONSENT)
    await w.run($, between)
    expect(await w.run($, 'code')).toBe(CONSENT)
    expect(grants(w)).toEqual([])
    // Spend the pending step without turning anything on.
    await w.run($, 'code nothing')
  }
})

test('/coroh code: the first step does not carry to the next room', async ($, on) => {
  let open!: () => void
  const gate = new Promise<void>(res => (open = res))
  const w = world(on, { shareState: HOSTING_CODE, gate, events: [{ n: 1, t: 'ended', reason: 'lease' }] })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT)
  w.d.state = { role: 'host', state: 'ended', cursor: 1 }
  open()
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  expect(await w.run($, 'code')).toBe('not sharing')
  // A new room in the same load: the run asks again.
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(grants(w)).toEqual([])
})

test('/coroh code with the uncommitted level refused here: the consent says why and offers commits only', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE, preview: { ...PREVIEW, changed: null, new_files: null, uncommitted_reason: 'filters' } })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT_COMMITS_ONLY)
  await read(w)
  expect(await w.run($, 'code')).toBe(CODE_ON_COMMITS)
  expect(grants(w)).toEqual([{ commits: true, grant_key: SHARE_KEY }])
  expect(await w.run($, 'code')).toContain('already on')
})

test('/coroh code in a session with no repository: the fixed no_repo sentence, twice, and nothing posted', async ($, on) => {
  const preview = { available: false, reason: 'no_repo', root: null, head: null, branch: null, changed: null, new_files: null, uncommitted_reason: null }
  const w = world(on, { shareState: { ...HOSTING, code: { ...CODE_STATE, available: false, reason: 'no_repo', root: null } }, preview })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(NO_REPO)
  expect(await w.run($, 'code')).toBe(NO_REPO)
  expect(grants(w)).toEqual([])
})

const REFUSED: [string, string][] = [
  ['unmerged', "code sharing was not turned on: uncommitted changes can't be shared now: the index has unmerged files"],
  ['open_room', 'code sharing was not turned on: code sharing needs a room where you admit every guest'],
  ['shallow', "code sharing was not turned on: the repository is a shallow clone, so its history can't be shared"],
  ['MARKER-UNKNOWN', "code sharing was not turned on: code sharing can't be turned on here"],
]

for (const [reason, sentence] of REFUSED) {
  test(`/coroh code refused at the second run (${reason}): the fixed sentence, never the daemon's message; nothing on`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE, grantRefuse: reason })
    await codeShared($, w)
    expect(await w.run($, 'code')).toBe(CONSENT)
    await read(w)
    const out = await w.run($, 'code')
    expect(out).toBe(sentence)
    expect(out.includes('MARKER-DAEMON-MESSAGE')).toBe(false)
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    // Spent: the next run asks again.
    expect(await w.run($, 'code')).toBe(CONSENT)
  })
}

test('/coroh code while not sharing, and as a guest: not sharing, nothing asked', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  expect(await w.run($, 'code')).toBe('not sharing')
  expect(await w.run($, 'code off')).toBe('not sharing')
  expect(w.calls).toEqual([])
})

// ---- /coroh code off -----------------------------------------------------------------------

for (const origin of [{ kind: 'composer' }, ...NOT_PERSON] as const) {
  test(`/coroh code off from ${origin.kind}: both levels off, the exposure lines down`, async ($, on) => {
    const w = world(on, { shareState: CODE_ON_STATE({ commits: true, uncommitted: true }) })
    w.d.grant = { commits: true, uncommitted: true }
    await codeShared($, w)
    expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'code_commits', 'code_uncommitted'])
    expect(await w.run($, 'code off', origin)).toBe(CODE_OFF)
    expect(grants(w)).toEqual([{ commits: false, uncommitted: false }])
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared'])
    expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked')
  })
}

test('/coroh code off ends a pending first step', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT)
  await w.run($, 'code off', { kind: 'plugin', name: 'other' })
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(grants(w)).toEqual([{ commits: false, uncommitted: false }])
})

// ---- The consent's lifetime -------------------------------------------------------------------

const TOO_SOON =
  'code sharing was not turned on: this /coroh code came less than a second after the question it answers, too soon to have been read. ' +
  'Run /coroh code again to turn it on.'
const CHANGED = 'Your checkout changed since you were asked. '

test('/coroh code: a second run less than a second after the first is refused (two queued lines turn nothing on)', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(await w.run($, 'code')).toBe(TOO_SOON)
  expect(grants(w)).toEqual([])
  // Each run too soon starts the second over: a run of queued lines never turns it on.
  await w.clock.advance(700)
  expect(await w.run($, 'code')).toBe(TOO_SOON)
  await w.clock.advance(700)
  expect(await w.run($, 'code')).toBe(TOO_SOON)
  expect(grants(w)).toEqual([])
  expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
  // The person's own run after reading it does.
  await read(w)
  expect(await w.run($, 'code')).toBe(CODE_ON)
  expect(grants(w)).toEqual([{ commits: true, uncommitted: true, grant_key: SHARE_KEY }])
  nothingToModel(w)
})

test('/coroh code: the second is timed from when the consent was shown, not from before a slow preview', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  w.d.previewDelayMs = 1500
  const first = w.run($, 'code')
  await w.clock.advance(1500)
  expect(await first).toBe(CONSENT)
  w.d.previewDelayMs = 0
  // A line queued straight after: 1.5 s after the first began, but none after the consent showed.
  expect(await w.run($, 'code')).toBe(TOO_SOON)
  expect(grants(w)).toEqual([])
})

test('/coroh code: the first step expires after five minutes; the next run asks again', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT)
  await w.clock.advance(5 * 60_000 + 1)
  expect(await w.run($, 'code')).toBe(CONSENT)
  expect(grants(w)).toEqual([])
  expect(previews(w)).toBe(2)
  // Just inside the lifetime still counts.
  await w.clock.advance(5 * 60_000)
  expect(await w.run($, 'code')).toBe(CODE_ON)
})

const CHANGES: [string, object][] = [
  ['a new HEAD', { head: 'fedcba9876543210fedcba9876543210fedcba98' }],
  ['another branch', { branch: 'topic' }],
  ['more changed files', { changed: 13 }],
  ['more new files', { new_files: 6 }],
  ['the uncommitted level refused now', { changed: null, new_files: null, uncommitted_reason: 'unmerged' }],
]

for (const [what, change] of CHANGES) {
  test(`/coroh code: ${what} between the two runs shows the consent again instead of turning it on`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    expect(await w.run($, 'code')).toBe(CONSENT)
    w.d.preview = { ...PREVIEW, ...change }
    await read(w)
    const out = await w.run($, 'code')
    expect(out.startsWith(`${CHANGED}Share code with guests? Folder: ${ROOT}.`)).toBe(true)
    expect(out.endsWith('Run /coroh code again to turn it on.')).toBe(true)
    expect(grants(w)).toEqual([])
    // The new consent is the first step now: the run after it turns on what it offered.
    await read(w)
    expect(await w.run($, 'code')).toBe('uncommitted_reason' in change ? CODE_ON_COMMITS : CODE_ON)
    expect(grants(w).length).toBe(1)
  })
}

for (const surface of SURFACES) {
  test(`pane (${surface}): a second press less than a second after the first does nothing; the consent stays up`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-commits' })
    const consent = w.room().notice as string
    expect(consent.endsWith('Press again to share.')).toBe(true)
    await ui.press({ key: 'code-commits' })
    expect(grants(w)).toEqual([])
    expect(w.room().notice).toBe(consent)
    await w.clock.advance(700)
    await ui.press({ key: 'code-commits' })
    expect(grants(w)).toEqual([])
    await read(w)
    await ui.press({ key: 'code-commits' })
    expect(grants(w)).toEqual([{ commits: true, grant_key: SHARE_KEY }])
    await ui.unmount()
  })

  test(`pane (${surface}): a first press expires after five minutes; the next press asks again`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const first = await roomTab($, surface)
    await first.press({ key: 'code-uncommitted' })
    const consent = w.room().notice as string
    await first.unmount()
    await w.clock.advance(5 * 60_000 + 1)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-uncommitted' })
    expect(grants(w)).toEqual([])
    expect(w.room().notice).toBe(consent)
    expect(previews(w)).toBe(2)
    await ui.unmount()
  })

  test(`pane (${surface}): a preview that changed since the first press asks again`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-uncommitted' })
    // Two more changed files since that press.
    w.d.preview = { ...PREVIEW, changed: 14 }
    await read(w)
    await ui.press({ key: 'code-uncommitted' })
    expect(grants(w)).toEqual([])
    const changed = w.room().notice as string
    expect(changed.startsWith('Your checkout changed since the first press. Guests will be able to list the 14 files you have changed')).toBe(true)
    // Any other pane action takes the changed consent down too.
    await ui.press({ key: 'lock' })
    expect(w.room().notice).not.toBe(changed)
    await ui.press({ key: 'code-uncommitted' })
    await read(w)
    await ui.press({ key: 'code-uncommitted' })
    expect(grants(w)).toEqual([{ uncommitted: true, grant_key: SHARE_KEY }])
    await ui.unmount()
  })
}

// ---- Locking ---------------------------------------------------------------------------------

test('/coroh lock while code is shared says that it goes on for guests already in', async ($, on) => {
  const w = world(on, { shareState: CODE_ON_STATE({ commits: true, uncommitted: false }) })
  await codeShared($, w)
  expect(await w.run($, 'lock')).toBe('the room is locked: no one new can ask to join. Code sharing goes on for guests already in: /coroh code off stops it.')
  await w.run($, 'code off')
  expect(await w.run($, 'lock')).toBe('the room is locked: no one new can ask to join')
})

// ---- The share names the repository ----------------------------------------------------------

test('share: repo_root is the engine\'s repository, work_tree the linked worktree the session is in', async ($, on) => {
  // The session runs in a linked worktree of the repository at /main.
  const w = world(on, { repo: { root: '/main' }, detect: 'here' })
  await codeShared($, w)
  expect(w.detected.length).toBe(1)
  expect(w.detected[0]!.startsWith('/')).toBe(true)
  expect(w.posts('/v1/share')).toEqual([{ repo_root: '/main', work_tree: w.detected[0], grant_key: SHARE_KEY }])
})

test('share: no work_tree when the session is in the main checkout, or no working copy is found', async ($, on) => {
  const w = world(on, { repo: { root: '/main' }, detect: null })
  await codeShared($, w)
  expect(w.posts('/v1/share')).toEqual([{ repo_root: '/main', grant_key: SHARE_KEY }])
})

test('share: a session with no repository sends neither field', async ($, on) => {
  const w = world(on, { repo: null, detect: 'here' })
  await codeShared($, w)
  expect(w.posts('/v1/share')).toEqual([{ grant_key: SHARE_KEY }])
})

test('share: a relative repository root is not sent', async ($, on) => {
  const w = world(on, { repo: { root: 'work' }, detect: 'here' })
  await codeShared($, w)
  expect(w.posts('/v1/share')).toEqual([{ grant_key: SHARE_KEY }])
})

// ---- The pane's Code section ---------------------------------------------------------------

const ACT_FETCH = { n: 3, t: 'notice', text: 'a guest copied 12 commits', activity: 'code_fetch', identity: ANA, commits: 12, uncommitted: false }
const ACT_READ = { n: 4, t: 'notice', text: 'a guest read your uncommitted changes', activity: 'code_read', identity: 'ab'.repeat(32) }
const ACT_WIP = { n: 5, t: 'notice', text: 'a guest copied your uncommitted changes', activity: 'code_fetch', identity: GUEST2, commits: 0, uncommitted: true }

for (const surface of SURFACES) {
  test(`pane (${surface}): the Code section shows the folder, the checkout, both switches off and the lock sentence`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^Folder: / }))?.text).toBe(`Folder: ${ROOT}`)
    expect((await ui.find({ type: 'Text', text: /^Checkout: / }))?.text).toBe('Checkout: main at abcdef1')
    expect((await ui.find({ type: 'Text', text: /^Commits: / }))?.text).toBe('Commits: not shared')
    expect((await ui.find({ type: 'Text', text: /^Uncommitted changes: / }))?.text).toBe('Uncommitted changes: not shared')
    expect((await ui.find({ type: 'Button', key: 'code-commits' }))?.text).toBe('Share commits')
    expect((await ui.find({ type: 'Button', key: 'code-uncommitted' }))?.text).toBe('Share uncommitted changes')
    expect((await ui.find({ type: 'Text', text: /^Lock stops/ }))?.text).toBe(LOCK_NOTE)
    await ui.unmount()
    nothingToModel(w)
  })

  for (const level of ['commits', 'uncommitted'] as const) {
    test(`pane (${surface}): ${level}: the first press posts nothing and says what it exposes; the second posts once; off is one press`, async ($, on) => {
      const w = world(on, { shareState: HOSTING_CODE })
      await codeShared($, w)
      const ui = await roomTab($, surface)
      await ui.press({ key: `code-${level}` })
      expect(grants(w)).toEqual([])
      const first = w.room().notice as string
      if (level === 'commits') {
        expect(first).toBe(
          `Guests will be able to copy the commits your checkout in ${ROOT} is on (main at abcdef1) with their history, each time they ask, ` +
            'until you turn it off or the room ends. Nothing is checked for secrets. Guests you already let in can come back without asking ' +
            'again unless you kick them or lock the room. Press again to share.',
        )
      } else {
        expect(first).toBe(
          `Guests will be able to list the 12 files you have changed in ${ROOT} and read those changes, until you turn it off or the room ends. ` +
            '5 of them are new files; new files that .gitignore does not exclude are sent whole (up to 8 MiB each, 64 MiB together). ' +
            'Nothing is checked for secrets. Guests you already let in can come back without asking again unless you kick them or lock the room. ' +
            'Press again to share.',
        )
      }
      await read(w)
      await ui.press({ key: `code-${level}` })
      expect(grants(w)).toEqual([{ [level]: true, grant_key: SHARE_KEY }])
      const again = await redraw($, ui, surface)
      const label = level === 'commits' ? 'Commits' : 'Uncommitted changes'
      expect((await again.find({ type: 'Text', text: new RegExp(`^${label}: `) }))?.text).toBe(`${label}: shared`)
      expect((await again.find({ type: 'Button', key: `code-${level}` }))?.text).toBe(
        level === 'commits' ? 'Stop sharing commits' : 'Stop sharing uncommitted changes',
      )
      await again.press({ key: `code-${level}` })
      expect(grants(w)).toEqual([{ [level]: true, grant_key: SHARE_KEY }, { [level]: false }])
      const last = await redraw($, again, surface)
      expect((await last.find({ type: 'Text', text: new RegExp(`^${label}: `) }))?.text).toBe(`${label}: not shared`)
      await last.unmount()
      nothingToModel(w)
    })
  }

  test(`pane (${surface}): a press elsewhere between the two cancels the first; the other switch is elsewhere too`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    for (const between of ['lock', 'tool-results', 'code-uncommitted']) {
      await ui.press({ key: 'code-commits' })
      await ui.press({ key: between })
      await ui.press({ key: 'code-commits' })
      expect(grants(w)).toEqual([])
      // Spend the pending press of whichever switch holds one.
      await ui.press({ key: 'lock' })
    }
    expect(w.posts('/v1/session')).toEqual([])
    await ui.unmount()
  })

  test(`pane (${surface}): with commits on, the uncommitted switch's consent names the snapshot commit`, async ($, on) => {
    const w = world(on, { shareState: CODE_ON_STATE({ commits: true, uncommitted: false }) })
    w.d.grant = { commits: true, uncommitted: false }
    await codeShared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-uncommitted' })
    expect(w.room().notice).toContain(
      'When a guest copies your uncommitted work, coroh saves a snapshot commit under refs/coroh/ in this repository and removes it when the room ends.',
    )
    await ui.unmount()
  })

  test(`pane (${surface}): a refused uncommitted level shows its reason and has no switch; Check again reads the preview anew`, async ($, on) => {
    const w = world(on, {
      shareState: { ...HOSTING, code: { ...CODE_STATE, uncommitted_reason: 'unmerged' } },
      preview: { ...PREVIEW, changed: null, new_files: null, uncommitted_reason: 'unmerged' },
    })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^Uncommitted changes: / }))?.text).toBe(
      "Uncommitted changes: not shared: uncommitted changes can't be shared now: the index has unmerged files",
    )
    expect(await ui.find({ type: 'Button', key: 'code-uncommitted' })).toBe(undefined)
    expect((await ui.find({ type: 'Button', key: 'code-commits' }))?.text).toBe('Share commits')
    await ui.press({ key: 'code-recheck' })
    expect(previews(w)).toBe(1)
    expect(grants(w)).toEqual([])
    await ui.unmount()
  })

  test(`pane (${surface}): a level that became refused by the first press says why and posts nothing`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE, preview: { ...PREVIEW, changed: null, new_files: null, uncommitted_reason: 'sparse' } })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-uncommitted' })
    expect(w.room().notice).toBe("uncommitted changes not shared: uncommitted changes can't be shared here: the index is sparse")
    await ui.unmount()
    const again = await roomTab($, surface)
    expect(await again.find({ type: 'Button', key: 'code-uncommitted' })).toBe(undefined)
    await again.unmount()
    expect(grants(w)).toEqual([])
  })

  test(`pane (${surface}): a refused second press shows the fixed sentence, never the daemon's message`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE, grantRefuse: 'open_room' })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-commits' })
    await read(w)
    await ui.press({ key: 'code-commits' })
    expect(w.room().notice).toBe('code sharing was not turned on: code sharing needs a room where you admit every guest')
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    await ui.unmount()
  })

  test(`pane (${surface}): code unavailable: the reason and no switches`, async ($, on) => {
    const w = world(on, { shareState: { ...HOSTING, code: { ...CODE_STATE, available: false, reason: 'shallow', root: null } } })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^Code sharing is not available/ }))?.text).toBe(
      "Code sharing is not available: the repository is a shallow clone, so its history can't be shared.",
    )
    const keys = (await ui.findAll({ type: 'Button' })).map(b => b.key ?? '')
    for (const k of ['code-commits', 'code-uncommitted', 'code-recheck']) expect(keys).not.toContain(k)
    await ui.unmount()
  })

  test(`pane (${surface}): the two exposure lines stand while their level is on and go when it goes off`, async ($, on) => {
    const w = world(on, {
      shareState: HOSTING_CODE,
      events: [
        { n: 1, t: 'notice', text: EXPOSE_COMMITS, exposure: true, code: 'code_commits' },
        { n: 2, t: 'notice', text: EXPOSE_UNCOMMITTED, exposure: true, code: 'code_uncommitted' },
        { n: 3, t: 'code', grant: { commits: true, uncommitted: true }, head: HEAD, branch: 'main' },
      ],
    })
    await codeShared($, w)
    await w.clock.settle()
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^! guests can copy/ }))?.text).toBe(`! ${EXPOSE_COMMITS}`)
    expect((await ui.find({ type: 'Text', text: /^! guests can list/ }))?.text).toBe(`! ${EXPOSE_UNCOMMITTED}`)
    expect((await ui.find({ type: 'Text', text: /^Commits: / }))?.text).toBe('Commits: shared')
    // The pane takes the commits line down with its switch.
    w.d.grant = { commits: true, uncommitted: true }
    await ui.press({ key: 'code-commits' })
    const again = await redraw($, ui, surface)
    expect(await again.find({ type: 'Text', text: /^! guests can copy/ })).toBe(undefined)
    expect((await again.find({ type: 'Text', text: /^! guests can list/ }))?.text).toBe(`! ${EXPOSE_UNCOMMITTED}`)
    await again.unmount()
  })

  test(`pane (${surface}): activity lines name the guest by identity, in the pane only; the notice line is not touched`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE, events: [ACT_FETCH, ACT_READ, ACT_WIP] })
    await codeShared($, w)
    await w.clock.settle()
    const ui = await roomTab($, surface)
    const lines = (await ui.findAll({ type: 'Text', text: /^· / })).map(t => t.text)
    expect(lines).toEqual(['· Ana copied 12 commits', '· a guest read your uncommitted changes', `· ${GUEST_MARK} copied your uncommitted changes`])
    expect(w.room().notice).toBe(undefined)
    await ui.unmount()
    // $.state holds identities and counts, never a name.
    expect(JSON.stringify(w.room().code.activity).includes(GUEST_MARK)).toBe(false)
    for (const a of w.answers) expect(a.includes(GUEST_MARK)).toBe(false)
    nothingToModel(w)
  })
}

test('a host feed `code` event with a level off takes its exposure line down and updates the checkout', async ($, on) => {
  const NEW = '1234567aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
  const w = world(on, {
    shareState: CODE_ON_STATE({ commits: true, uncommitted: true }),
    events: [{ n: 1, t: 'code', grant: { commits: false, uncommitted: true }, head: NEW, branch: 'topic' }],
  })
  await codeShared($, w)
  await w.clock.settle()
  expect(w.room().code.grant).toEqual({ commits: false, uncommitted: true })
  expect(w.room().code.head).toBe(NEW)
  expect(w.room().code.branch).toBe('topic')
  expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'code_uncommitted'])
})

test('activity notices beyond five keep the newest five', async ($, on) => {
  const events = Array.from({ length: 7 }, (_, i) => ({ ...ACT_FETCH, n: i + 1, commits: i + 1 }))
  const w = world(on, { shareState: HOSTING_CODE, events })
  await codeShared($, w)
  await w.clock.settle()
  expect(w.room().code.activity.map((a: any) => a.commits)).toEqual([3, 4, 5, 6, 7])
})

// ---- Every end path turns the Code section off ------------------------------------------------

const END_PATHS: [string, ($: Engine, w: W) => Promise<void>][] = [
  ['/coroh stop', async ($, w) => void (await w.run($, 'stop'))],
  [
    'the pane\'s Stop sharing',
    async $ => {
      const ui = await roomTab($, 'terminal')
      await ui.press({ key: 'stop' })
      await ui.unmount()
    },
  ],
  ['session.end clear', async $ => void (await $.session.end({ reason: 'clear', sessionId: 'sess-1', resume: {} as any }))],
]

for (const [what, end] of END_PATHS) {
  test(`${what}: no Code section, no code exposure line, no pending step or press outlives the room`, async ($, on) => {
    const w = world(on, { shareState: CODE_ON_STATE({ commits: false, uncommitted: true }) })
    await codeShared($, w)
    expect(await w.run($, 'code')).toBe(CONSENT)
    const ui = await roomTab($, 'terminal')
    await ui.press({ key: 'code-commits' })
    await ui.unmount()
    await end($, w)
    const v = w.room()
    expect(v === null || v.code === undefined).toBe(true)
    for (const x of v?.exposure ?? []) expect(String(x.code).startsWith('code_')).toBe(false)
    expect(w.statuses.at(-1)).toBe(undefined)
    expect(await w.run($, 'code')).toBe('not sharing')
    // The next room asks again.
    w.d.state = { role: 'none', state: 'idle', cursor: 0 }
    expect(await w.run($, 'share')).toContain(TICKET)
    await w.clock.settle()
    expect(await w.run($, 'code')).toBe(CONSENT)
    await w.run($, 'code nothing')
    // And a single press only asks.
    const next = await roomTab($, 'terminal')
    await next.press({ key: 'code-commits' })
    await next.unmount()
    expect(grants(w)).toEqual([])
  })
}

test('the room ending under the pane: the Code section goes and no switch is left on', async ($, on) => {
  const w = world(on, { shareState: CODE_ON_STATE({ commits: true, uncommitted: true }), events: [{ n: 1, t: 'ended', reason: 'room_closed' }] })
  w.d.state = { role: 'host', state: 'ended', cursor: 1 }
  await codeShared($, w)
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  expect(w.room().code).toBe(undefined)
  expect(w.room().exposure).toEqual([])
  const ui = await roomTab($, 'terminal')
  expect(await ui.find({ type: 'Text', text: /^Folder: / })).toBe(undefined)
  expect(await ui.find({ type: 'Button', key: 'code-commits' })).toBe(undefined)
  await ui.unmount()
})

test('a reload into a live room: code sharing goes off but never on (the share key lived in the earlier load only)', async ($, on) => {
  const keptRoom = {
    shape: 'room-6',
    value: {
      role: 'host',
      state: 'hosting',
      locked: false,
      members: [],
      requests: [],
      session: { status: 'idle', tool_results: false },
      exposure: [{ code: 'code_commits', text: EXPOSE_COMMITS, ts: 1 }],
      bin: '/opt/coroh',
      code: { available: true, root: ROOT, grant: { commits: true, uncommitted: false }, activity: [] },
    },
  }
  const w = world(on, { kept: { 'coroh.room': keptRoom, 'coroh.link': { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 4, transport: 'stream' } } } })
  w.d.state = CODE_ON_STATE({ commits: true, uncommitted: false })
  w.d.grant = { commits: true, uncommitted: false }
  w.d.grantKey = 'a'.repeat(64)
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('hosting')
  // The gesture offers nothing it could not turn on.
  expect(await w.run($, 'code')).toBe(NO_KEY)
  expect(await w.run($, 'code')).toBe(NO_KEY)
  expect(grants(w)).toEqual([])
  // Nor does a switch.
  const ui = await roomTab($, 'terminal')
  await ui.press({ key: 'code-uncommitted' })
  expect(w.room().notice).toBe(NO_KEY)
  await ui.press({ key: 'code-uncommitted' })
  await ui.unmount()
  expect(grants(w)).toEqual([])
  // Off still works, with no key.
  expect(await w.run($, 'code off')).toBe(CODE_OFF)
  expect(grants(w)).toEqual([{ commits: false, uncommitted: false }])
  nothingToModel(w)
})

test('a turn-on the daemon refuses for its key answers NO_KEY, never the daemon\'s message', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, 'code')).toBe(CONSENT)
  // The daemon holds another key (as if another load had shared).
  w.d.grantKey = 'b'.repeat(64)
  await read(w)
  expect(await w.run($, 'code')).toBe(NO_KEY)
  expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
  expect(JSON.stringify(w.room())).not.toContain('MARKER-DAEMON-MESSAGE')
})

test('a reload into an ended room: the kept Code section goes', async ($, on) => {
  const keptRoom = {
    shape: 'room-6',
    value: {
      role: 'host',
      state: 'hosting',
      locked: false,
      members: [],
      requests: [],
      session: { status: 'idle', tool_results: false },
      exposure: [{ code: 'code_commits', text: EXPOSE_COMMITS, ts: 1 }],
      bin: '/opt/coroh',
      code: { available: true, root: ROOT, grant: { commits: true, uncommitted: false }, activity: [] },
    },
  }
  const w = world(on, { kept: { 'coroh.room': keptRoom, 'coroh.link': { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 4, transport: 'stream' } } } })
  w.d.state = { role: 'host', state: 'ended', cursor: 4 }
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  expect(w.room().code).toBe(undefined)
  expect(w.room().exposure).toEqual([])
})

// ---- Ports (P4-10): /coroh forward, /coroh forward off, the Ports section -------------------
//
// Sharing a port is the person's own gesture: two runs of `/coroh forward
// <port>` from their Enter or Remote Control, in one room, one second to five
// minutes apart, with the same preview (whether something listens and which
// loopback address answered). Stopping narrows: `/coroh forward off [<port>]`
// from any origin and the pane's one-press Stop. Every answer is a fixed
// sentence plus host-owned values (port numbers, the loopback address,
// counts); the daemon's messages are never shown.

type PortRow = { port: number; address: string | null; listening: boolean | null; open: number; bytes_in: number; bytes_out: number }

/** The daemon's standing `ports` exposure text (forward_host.rs exposure_text). */
const EXPOSE_PORTS = (ports: number[]) =>
  `guests can reach your local port${ports.length === 1 ? '' : 's'} ${ports.join(', ')} as if they were on this machine`

/**
 * A world whose stand-in daemon keeps a port list: the preview reads
 * `m.listening` (port to the loopback address that answers), the share needs
 * the share's key and the address the preview showed, and /v1/state carries
 * `ports` and the `ports` exposure while any is shared.
 */
function portsWorld(on: On, opts: Opts & { listening?: Record<number, string> } = {}) {
  const m = {
    listening: new Map<number, string>(Object.entries(opts.listening ?? { 3000: '127.0.0.1', 5173: '::1' }).map(([k, v]) => [Number(k), v])),
    shared: [] as PortRow[],
    guests: 2,
    /** POST /v1/forward is refused with this reason. */
    refuse: undefined as string | undefined,
  }
  let w!: W
  const list = () => m.shared.map(p => p.port)
  const routes: Record<string, Route> = {
    'GET /v1/state': () => ({
      status: 200,
      body:
        w.d.state.role === 'host'
          ? {
              ...w.d.state,
              ports: m.shared,
              exposure: [...(w.d.state.exposure ?? []), ...(m.shared.length ? [{ code: 'ports', text: EXPOSE_PORTS(list()), ts: 9 }] : [])],
            }
          : w.d.state,
    }),
    'GET /v1/forward/preview': c => {
      const port = Number(new URL(`http://coroh${c.path}`).searchParams.get('port'))
      const address = m.listening.get(port) ?? null
      return { status: 200, body: { port, listening: address !== null, address, shared: list().includes(port), guests: m.guests } }
    },
    'POST /v1/forward': c => {
      if (!w.d.grantKey || c.body?.grant_key !== w.d.grantKey) {
        return { status: 403, body: { error: { code: 'grant_key', message: 'MARKER-DAEMON-MESSAGE' } } }
      }
      const refuse = (reason: string) => ({ status: 409, body: { error: { code: 'port_unavailable', reason, message: 'MARKER-DAEMON-MESSAGE' } } })
      if (m.refuse) return refuse(m.refuse)
      const port = c.body?.port
      if (!list().includes(port)) {
        const a = m.listening.get(port)
        if (!a) return refuse('not_listening')
        if (a !== c.body?.address) return refuse('changed')
        m.shared = [...m.shared, { port, address: a, listening: true, open: 0, bytes_in: 0, bytes_out: 0 }].sort((x, y) => x.port - y.port)
      }
      return { status: 200, body: { ok: true, ports: list() } }
    },
    'POST /v1/forward/stop': c => {
      const port = c.body?.port
      m.shared = typeof port === 'number' ? m.shared.filter(p => p.port !== port) : []
      return { status: 200, body: { ok: true, ports: list() } }
    },
    ...opts.routes,
  }
  w = world(on, { ...opts, routes })
  return { w, m }
}

const portRow = (port: number, address: string | null, more: Partial<PortRow> = {}): PortRow => ({
  port,
  address,
  listening: true,
  open: 0,
  bytes_in: 0,
  bytes_out: 0,
  ...more,
})

/** The first step's answer for a port answering at `hp` (127.0.0.1:3000 or [::1]:3000), `who` let in so far. */
const PORT_CONSENT = (port: number, hp: string, who = '2 guests let in so far') =>
  `Share port ${port} with guests? ${hp} answers on this machine. Anyone you admit to this room, now or later (${who}), ` +
  `will be able to open connections to ${hp}, and the server there will see them as connections from this machine, until you stop ` +
  'the port or the room ends. Software on their machines can use it too. A server that trusts connections from this machine ' +
  '(admin pages, debug consoles, dev tools without a login) gives them whatever it gives you. What they send reaches that server ' +
  `and its logs, which your Claude may read. Run /coroh forward ${port} again to share it.`
const PORT_ON = (port: number, hp: string) =>
  `port ${port} is shared: guests you admit can reach ${hp} until you stop it or the room ends. ` +
  `/coroh forward off ${port}, or Stop in the coroh pane, stops it.`
const PORT_TOO_SOON = (port: number) =>
  `port ${port} was not shared: this /coroh forward came less than a second after the question it answers, too soon to have been read. ` +
  `Run /coroh forward ${port} again to share it.`
const PORT_CHANGED = 'What answers on that port changed since you were asked. '
const PORT_GUESTS_CHANGED = 'The number of guests let in changed since you were asked. '
const PORT_NOT_LISTENING = (port: number) =>
  `port ${port} was not shared: nothing is listening on it on this machine's loopback (127.0.0.1 or ::1). ` +
  `Start the server first, then run /coroh forward ${port}.`
const PORTS_USAGE = 'usage: /coroh forward <port> (asks first, then a second /coroh forward <port> shares it) | /coroh forward off [<port>] | /coroh forward (lists)'
const PORT_BELOW = "ports below 1024 can't be shared: those are system services, not dev servers"
const NO_PORT_KEY =
  "a port can't be shared in this room: coroh was reloaded since you shared, and the key that shares one is kept only in the memory of the load that shared. " +
  'Stopping ports still works. To share a port, /coroh stop and /coroh share again.'
const PORT_STOPPED = (port: number) => `port ${port} is not shared now: guests can no longer reach it, and its open connections were cut`
const PORTS_STOPPED = 'no port is shared now: guests can no longer reach any, and open connections were cut'

const portShares = (w: W) => w.posts('/v1/forward')
const portStops = (w: W) => w.posts('/v1/forward/stop')
const portPreviews = (w: W) => w.calls.filter(c => c.path.startsWith('/v1/forward/preview')).length
/** No row any model reads holds a consent or a port answer. */
function portsToNoModel(w: W) {
  for (const row of w.session.appended()) {
    const text = JSON.stringify(row)
    expect(text.includes('Share port')).toBe(false)
    expect(text.includes('MARKER-DAEMON-MESSAGE')).toBe(false)
  }
}

// ---- The gesture -------------------------------------------------------------------------------

for (const origin of [{ kind: 'composer' }, { kind: 'bridge' }] as const) {
  test(`/coroh forward from ${origin.kind}: the first run asks and posts nothing; the second shares the address shown`, async ($, on) => {
    const { w } = portsWorld(on)
    await shared($, w)
    expect(await w.run($, 'forward 3000', origin)).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    expect(w.calls.filter(c => c.path === '/v1/forward/preview?port=3000').length).toBe(1)
    expect(portShares(w)).toEqual([])
    expect(w.room().ports.list).toEqual([])
    await read(w)
    expect(await w.run($, 'forward 3000', origin)).toBe(PORT_ON(3000, '127.0.0.1:3000'))
    expect(portShares(w)).toEqual([{ port: 3000, address: '127.0.0.1', grant_key: SHARE_KEY }])
    expect(w.room().ports.list.map((p: any) => [p.port, p.address])).toEqual([[3000, '127.0.0.1']])
    expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'ports'])
    expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked · ports shared')
    // Asking again names the kept address and posts nothing.
    expect(await w.run($, 'forward 3000', origin)).toBe(
      'port 3000 is already shared (guests reach 127.0.0.1:3000). /coroh forward off 3000, or Stop in the coroh pane, stops it.',
    )
    expect(portShares(w).length).toBe(1)
    portsToNoModel(w)
  })
}

test('/coroh forward: a server on ::1 only is named as [::1] and shared at ::1', async ($, on) => {
  const { w, m } = portsWorld(on)
  m.guests = 1
  await shared($, w)
  expect(await w.run($, 'forward 5173')).toBe(PORT_CONSENT(5173, '[::1]:5173', '1 guest let in so far'))
  await read(w)
  expect(await w.run($, 'forward 5173')).toBe(PORT_ON(5173, '[::1]:5173'))
  expect(portShares(w)).toEqual([{ port: 5173, address: '::1', grant_key: SHARE_KEY }])
})

test('/coroh forward: no guest let in yet says so', async ($, on) => {
  const { w, m } = portsWorld(on)
  m.guests = 0
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000', 'no one yet'))
})

for (const origin of NOT_PERSON) {
  test(`/coroh forward from ${origin.kind}: refused, nothing read or posted, and a pending first step is neither spent nor advanced`, async ($, on) => {
    const { w } = portsWorld(on)
    await shared($, w)
    for (const args of ['forward 3000', 'forward 5173', 'forward 3000 yes', 'forward on 3000']) expect(await w.run($, args, origin)).toBe(FROM_PERSON_ONLY)
    expect(portPreviews(w)).toBe(0)
    expect(portShares(w)).toEqual([])
    expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    await read(w)
    expect(await w.run($, 'forward 3000', origin)).toBe(FROM_PERSON_ONLY)
    expect(portShares(w)).toEqual([])
    // The person's own second run still is the second step.
    expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '127.0.0.1:3000'))
    expect(portShares(w)).toEqual([{ port: 3000, address: '127.0.0.1', grant_key: SHARE_KEY }])
  })
}

test('/coroh forward: a second run less than a second after the first is refused (two queued lines share nothing)', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(await w.run($, 'forward 3000')).toBe(PORT_TOO_SOON(3000))
  await w.clock.advance(700)
  expect(await w.run($, 'forward 3000')).toBe(PORT_TOO_SOON(3000))
  await w.clock.advance(700)
  expect(await w.run($, 'forward 3000')).toBe(PORT_TOO_SOON(3000))
  expect(portShares(w)).toEqual([])
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '127.0.0.1:3000'))
  expect(portShares(w).length).toBe(1)
})

test('/coroh forward: the first step expires after five minutes; the next run asks again', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  await w.clock.advance(5 * 60_000 + 1)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(portShares(w)).toEqual([])
  expect(portPreviews(w)).toBe(2)
  await w.clock.advance(5 * 60_000)
  expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '127.0.0.1:3000'))
})

test('/coroh forward: another loopback answering between the two runs shows the consent again, naming it', async ($, on) => {
  const { w, m } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  m.listening.set(3000, '::1')
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CHANGED + PORT_CONSENT(3000, '[::1]:3000'))
  expect(portShares(w)).toEqual([])
  // The new consent is the first step now.
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '[::1]:3000'))
  expect(portShares(w)).toEqual([{ port: 3000, address: '::1', grant_key: SHARE_KEY }])
})

test('/coroh forward: a change to the guest count between the two runs shows the consent again, naming the new count', async ($, on) => {
  const { w, m } = portsWorld(on)
  m.guests = 0
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000', 'no one yet'))
  m.guests = 3
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_GUESTS_CHANGED + PORT_CONSENT(3000, '127.0.0.1:3000', '3 guests let in so far'))
  expect(portShares(w)).toEqual([])
  // The count and the address both changing names the address.
  m.guests = 1
  m.listening.set(3000, '::1')
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CHANGED + PORT_CONSENT(3000, '[::1]:3000', '1 guest let in so far'))
  expect(portShares(w)).toEqual([])
  // The new consent is the first step now.
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '[::1]:3000'))
  expect(portShares(w)).toEqual([{ port: 3000, address: '::1', grant_key: SHARE_KEY }])
})

// The mod under test keeps its own module state, out of a test's reach. These
// drive this file's own instance of ports.ts, feed.ts and host.ts, through a
// plugin `$` made of the world's own stand-ins (recorded as they are hooked),
// so each room guard is checked on its own.
const CONN = { socket: SOCK, token: TOKEN, pid: 42, version: 'dev', api: 1 }

function recorded(on: On) {
  const h: Record<string, (...a: any[]) => any> = {}
  const rec = ((event: string, fn: (...a: any[]) => any) => {
    h[event] = fn
    return (on as any)(event, fn)
  }) as unknown as On
  const ask = async (event: string, e: unknown) => {
    const r = await h[event]!(undefined, e, undefined)
    if (r && typeof r === 'object' && 'deny' in r) throw new Error(String(r.deny))
    return r?.value
  }
  const own: any = {
    clock: { now: () => ask('clock.now', {}) },
    http: { fetch: (url: string, init?: unknown) => ask('http.fetch', { url, init }) },
    state: { get: (e: unknown) => ask('state.get', e), set: (e: unknown) => ask('state.set', e) },
    ui: { status: () => undefined },
  }
  return { rec, own }
}

function ownHost(w: W) {
  Object.assign(S, { mode: 'host', conn: CONN, ticket: TICKET, grantKey: w.d.grantKey, pendingPort: undefined })
}
function ownReset() {
  Object.assign(S, { mode: 'off', conn: undefined, ticket: undefined, grantKey: undefined, pendingPort: undefined })
}

test('/coroh forward: the room changing under a first step (no verb, no end path) asks again', async ($, on) => {
  const { rec, own } = recorded(on)
  const { w } = portsWorld(rec)
  await shared($, w)
  ownHost(w)
  try {
    expect(await forwardCommand(own, ['3000'])).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    expect(S.pendingPort?.port).toBe(3000)
    // A path into another room that skipped dropPending (none does today): the step was that room's.
    S.ticket = 'corohTICKET0OTHER0ROOM'
    await read(w)
    expect(await forwardCommand(own, ['3000'])).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    expect(portShares(w)).toEqual([])
    // In the same room, the next run is the second step.
    await read(w)
    expect(await forwardCommand(own, ['3000'])).toBe(PORT_ON(3000, '127.0.0.1:3000'))
    expect(portShares(w)).toEqual([{ port: 3000, address: '127.0.0.1', grant_key: SHARE_KEY }])
  } finally {
    ownReset()
  }
})

for (const [path, end] of [
  ['the room ending (the feed)', (own: any) => finishEnded(own, 'lease')],
  ['the link cleared (stop, session end)', (own: any) => clearLink(own)],
] as const) {
  test(`/coroh forward: ${path} drops a pending first step itself`, async ($, on) => {
    const { rec, own } = recorded(on)
    const { w } = portsWorld(rec)
    await shared($, w)
    ownHost(w)
    try {
      expect(await forwardCommand(own, ['3000'])).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
      expect(S.pendingPort?.port).toBe(3000)
      await end(own)
      expect(S.pendingPort).toBe(undefined)
    } finally {
      ownReset()
    }
  })
}

test('/coroh forward: the daemon not answering the share says what its list shows, never that nothing was shared', async ($, on) => {
  let held!: { shared: PortRow[] }
  let add = true
  const { w, m } = portsWorld(on, {
    routes: {
      'POST /v1/forward': c => {
        if (add) held.shared = [...held.shared, portRow(c.body.port, c.body.address)]
        return 'deny'
      },
    },
  })
  held = m
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  await read(w)
  // Shared before the answer was lost: the list shows it.
  expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '127.0.0.1:3000'))
  expect(w.room().ports.list.map((p: any) => p.port)).toEqual([3000])
  // Not shared, and no answer: it may or may not have been.
  add = false
  expect(await w.run($, 'forward 5173')).toBe(PORT_CONSENT(5173, '[::1]:5173'))
  await read(w)
  const out = await w.run($, 'forward 5173')
  expect(out).toBe(
    'the daemon did not answer, so port 5173 may or may not have been shared: the Ports section in the coroh pane shows what is. /coroh forward off 5173 stops it if it was.',
  )
  expect(out).not.toContain('was not shared')
  portsToNoModel(w)
})

test('/coroh forward: the server stopping between the two runs refuses and ends the first step', async ($, on) => {
  const { w, m } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  m.listening.delete(3000)
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_NOT_LISTENING(3000))
  m.listening.set(3000, '127.0.0.1')
  await read(w)
  // Not a second step: the server came back, so this run asks again.
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(portShares(w)).toEqual([])
})

test('/coroh forward: a port nothing listens on is refused at the first step', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 4000')).toBe(PORT_NOT_LISTENING(4000))
  await read(w)
  expect(await w.run($, 'forward 4000')).toBe(PORT_NOT_LISTENING(4000))
  expect(portShares(w)).toEqual([])
})

test('/coroh forward: a different port on the second run is a new first step', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  await read(w)
  expect(await w.run($, 'forward 5173')).toBe(PORT_CONSENT(5173, '[::1]:5173'))
  expect(portShares(w)).toEqual([])
  await read(w)
  // 3000's step was replaced: this is a new first step too.
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_ON(3000, '127.0.0.1:3000'))
  expect(portShares(w)).toEqual([{ port: 3000, address: '127.0.0.1', grant_key: SHARE_KEY }])
})

test('/coroh forward: anything but a port number is the usage line, below 1024 is refused; nothing is read and a first step ends', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  for (const args of ['forward abc', 'forward 3000 now', 'forward on', 'forward 0', 'forward 70000', 'forward 30.5', 'forward -3000', 'forward 0x1f90', 'forward off 3000 5173']) {
    expect(await w.run($, args)).toBe(PORTS_USAGE)
  }
  for (const args of ['forward 80', 'forward 1023', 'forward 22']) expect(await w.run($, args)).toBe(PORT_BELOW)
  expect(portPreviews(w)).toBe(0)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(await w.run($, 'forward 3000 yes')).toBe(PORTS_USAGE)
  await read(w)
  // The step was spent: this run asks again.
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(portShares(w)).toEqual([])
})

const PORT_REFUSED: [string, string][] = [
  ['open_room', 'port 3000 was not shared: sharing a port needs a room where you admit every guest'],
  ['too_many', 'port 3000 was not shared: at most 8 ports can be shared at once'],
  ['not_listening', "port 3000 was not shared: nothing is listening on that port on this machine's loopback now"],
  ['changed', 'port 3000 was not shared: a different loopback address answers on it than the one you were shown. Run /coroh forward 3000 to be asked again.'],
  ['MARKER-UNKNOWN', "port 3000 was not shared: it can't be shared here"],
]

for (const [reason, sentence] of PORT_REFUSED) {
  test(`/coroh forward refused at the second run (${reason}): the fixed sentence, never the daemon's message; nothing shared`, async ($, on) => {
    const { w, m } = portsWorld(on)
    await shared($, w)
    expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    m.refuse = reason
    await read(w)
    const out = await w.run($, 'forward 3000')
    expect(out).toBe(sentence)
    expect(JSON.stringify(w.room())).not.toContain('MARKER-DAEMON-MESSAGE')
    expect(w.room().ports.list).toEqual([])
    // Spent: the next run asks again.
    m.refuse = undefined
    expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  })
}

test('/coroh forward with 8 ports shared: refused at the first step, nothing read', async ($, on) => {
  const { w, m } = portsWorld(on)
  m.shared = [3001, 3002, 3003, 3004, 3005, 3006, 3007, 3008].map(p => portRow(p, '127.0.0.1'))
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe('at most 8 ports can be shared at once: /coroh forward off <port> stops one')
  expect(portPreviews(w)).toBe(0)
})

test('/coroh forward: any other /coroh command between the two runs ends the first', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  for (const between of ['lock', 'unlock', 'kick nobody', 'say hi', '', 'code off', 'forward', 'forward off 9999', 'forward off']) {
    expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    await w.run($, between)
    await read(w)
    expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
    expect(portShares(w)).toEqual([])
    // Spend the pending step without sharing anything.
    await w.run($, 'forward nothing')
  }
})

test('/coroh forward: a change to the port list from the feed ends the first step', async ($, on) => {
  let open!: () => void
  const gate = new Promise<void>(res => (open = res))
  const { w, m } = portsWorld(on, { gate, events: [{ n: 1, t: 'ports', role: 'host', ports: [5173] }] })
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  m.shared = [portRow(5173, '::1')]
  open()
  await w.clock.settle()
  expect(w.room().ports.list.map((p: any) => p.port)).toEqual([5173])
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(portShares(w)).toEqual([])
})

test('/coroh forward: the first step does not carry to the next room', async ($, on) => {
  let open!: () => void
  const gate = new Promise<void>(res => (open = res))
  const { w } = portsWorld(on, { gate, events: [{ n: 1, t: 'ended', reason: 'lease' }] })
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  w.d.state = { role: 'host', state: 'ended', cursor: 1 }
  open()
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  expect(w.room().ports).toBe(undefined)
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe('not sharing')
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  expect(portShares(w)).toEqual([])
})

test('/coroh forward while not sharing, and bare or off: not sharing, nothing asked', async ($, on) => {
  const { w } = portsWorld(on)
  await $.session.start(START)
  for (const args of ['forward 3000', 'forward', 'forward off', 'forward off 3000']) expect(await w.run($, args)).toBe('not sharing')
  expect(w.calls).toEqual([])
})

test('a reload into a live room: ports stop but are never added (the share key lived in the earlier load only)', async ($, on) => {
  const keptRoom = {
    shape: 'room-6',
    value: {
      role: 'host',
      state: 'hosting',
      locked: false,
      members: [],
      requests: [],
      session: { status: 'idle', tool_results: false },
      exposure: [{ code: 'ports', text: EXPOSE_PORTS([3000]), ts: 1 }],
      bin: '/opt/coroh',
      ports: { list: [portRow(3000, '127.0.0.1')], activity: [] },
    },
  }
  const { w, m } = portsWorld(on, {
    kept: { 'coroh.room': keptRoom, 'coroh.link': { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 4, transport: 'stream' } } },
  })
  m.shared = [portRow(3000, '127.0.0.1')]
  w.d.state = HOSTING
  w.d.grantKey = 'a'.repeat(64)
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('hosting')
  expect(w.room().ports.list.map((p: any) => p.port)).toEqual([3000])
  expect(await w.run($, 'forward 5173')).toBe(NO_PORT_KEY)
  await read(w)
  expect(await w.run($, 'forward 5173')).toBe(NO_PORT_KEY)
  expect(portShares(w)).toEqual([])
  // Stop still works, from the pane and by command.
  const ui = await roomTab($, 'terminal')
  await ui.press({ key: 'port-stop:3000' })
  await ui.unmount()
  expect(portStops(w)).toEqual([{ port: 3000 }])
  expect(await w.run($, 'forward off')).toBe(PORTS_STOPPED)
  expect(portStops(w)).toEqual([{ port: 3000 }, {}])
})

test('a share the daemon refuses for its key answers NO_PORT_KEY, never the daemon\'s message', async ($, on) => {
  const { w } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward 3000')).toBe(PORT_CONSENT(3000, '127.0.0.1:3000'))
  w.d.grantKey = 'b'.repeat(64)
  await read(w)
  expect(await w.run($, 'forward 3000')).toBe(NO_PORT_KEY)
  expect(w.room().ports.list).toEqual([])
})

// ---- /coroh forward off and the list -----------------------------------------------------------

for (const origin of [{ kind: 'composer' }, ...NOT_PERSON] as const) {
  test(`/coroh forward off from ${origin.kind}: one port, then every port; the token is enough`, async ($, on) => {
    const { w, m } = portsWorld(on)
    m.shared = [portRow(3000, '127.0.0.1'), portRow(5173, '::1')]
    await shared($, w)
    expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'ports'])
    expect(await w.run($, 'forward off 5173', origin)).toBe(PORT_STOPPED(5173))
    expect(w.room().ports.list.map((p: any) => p.port)).toEqual([3000])
    expect(w.room().exposure.find((x: any) => x.code === 'ports').text).toBe(EXPOSE_PORTS([3000]))
    expect(await w.run($, 'forward off', origin)).toBe(PORTS_STOPPED)
    expect(portStops(w)).toEqual([{ port: 5173 }, {}])
    expect(w.room().ports.list).toEqual([])
    expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared'])
    expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked')
    expect(portShares(w)).toEqual([])
  })
}

test('/coroh forward lists the ports shared, from any origin, with the address each keeps to', async ($, on) => {
  const { w, m } = portsWorld(on)
  await shared($, w)
  expect(await w.run($, 'forward', { kind: 'channel', server: 'slack' })).toBe('no port is shared. /coroh forward <port> shares one (it asks first).')
  m.shared = [portRow(3000, '127.0.0.1'), portRow(5173, '::1')]
  expect(await w.run($, 'forward')).toBe('ports shared: 127.0.0.1:3000, [::1]:5173. /coroh forward off <port> stops one.')
  expect(portShares(w)).toEqual([])
  expect(portStops(w)).toEqual([])
})

// ---- The Ports section and the join-request line ---------------------------------------------

for (const surface of SURFACES) {
  test(`pane (${surface}): the Ports section lists each port with Stop; one press stops it and ends a first step`, async ($, on) => {
    const { w, m } = portsWorld(on)
    m.shared = [portRow(3000, '127.0.0.1', { open: 2, bytes_in: 1536, bytes_out: 3 * 1024 * 1024 }), portRow(5173, '::1', { listening: false })]
    await shared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^Ports$/ }))?.text).toBe('Ports')
    expect((await ui.find({ type: 'Text', text: /^3000 / }))?.text).toBe('3000 at 127.0.0.1:3000 · listening · 2 open · 1.5 KiB from guests · 3.0 MiB to guests')
    expect((await ui.find({ type: 'Text', text: /^5173 / }))?.text).toBe('5173 at [::1]:5173 · nothing is listening · 0 open · 0 B from guests · 0 B to guests')
    expect((await ui.find({ type: 'Text', text: /^! guests can reach/ }))?.text).toBe(`! ${EXPOSE_PORTS([3000, 5173])}`)
    expect(await w.run($, 'forward 3000')).toContain('already shared')
    expect(await w.run($, 'forward 4000')).toBe(PORT_NOT_LISTENING(4000))
    m.listening.set(4000, '127.0.0.1')
    expect(await w.run($, 'forward 4000')).toBe(PORT_CONSENT(4000, '127.0.0.1:4000'))
    await ui.press({ key: 'port-stop:5173' })
    expect(portStops(w)).toEqual([{ port: 5173 }])
    const again = await redraw($, ui, surface)
    expect(await again.find({ type: 'Text', text: /^5173 / })).toBe(undefined)
    expect(w.room().notice).toBe('port 5173 is not shared now')
    await again.unmount()
    // The Stop press changed the list: the pending first step is gone.
    await read(w)
    expect(await w.run($, 'forward 4000')).toBe(PORT_CONSENT(4000, '127.0.0.1:4000'))
    expect(portShares(w)).toEqual([])
  })

  test(`pane (${surface}): with no port shared the section says how to share one; no key but the chat line's starts with fwd`, async ($, on) => {
    const { w, m } = portsWorld(on, { events: [chat(1, 1, ANA, 'Ana', 'hi'), chat(2, 2, ME, 'Hana', 'mine')] })
    await shared($, w)
    await w.clock.settle()
    let ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^No port is shared/ }))?.text).toBe('No port is shared. /coroh forward <port> shares one.')
    m.shared = [portRow(3000, '127.0.0.1'), portRow(5173, '::1')]
    await w.run($, 'forward')
    await w.run($, 'forward off 9999')
    ui = await redraw($, ui, surface)
    const keys = (await ui.findAll({ type: 'Button' })).map(b => b.key ?? '')
    await ui.unmount()
    // The chat lines (and their `to Claude`) are on the Chat tab.
    ui = await chatTab($, surface)
    keys.push(...(await ui.findAll({ type: 'Button' })).map(b => b.key ?? ''))
    expect(keys).toContain('fwd:1')
    expect(keys).toContain('port-stop:3000')
    expect(keys).toContain('port-stop:5173')
    for (const k of keys) {
      if (k.startsWith('fwd')) expect(k).toMatch(/^fwd:\d+$/)
      if (k.startsWith('port')) expect(k).toMatch(/^port-stop:\d+$/)
    }
    expect(keys.filter(k => k.startsWith('fwd'))).toEqual(['fwd:1'])
    await ui.unmount()
  })

  test(`pane (${surface}): the join-request line names the ports admitting gives, from the request; unchanged when none are shared`, async ($, on) => {
    const requests = (ports?: number[]) => [{ peer: BO, identity: BO, kind: 'person', name: 'Bo', known: false, ...(ports ? { ports } : {}) }]
    let open!: () => void
    const gate = new Promise<void>(res => (open = res))
    const { w } = portsWorld(on, {
      shareState: { ...HOSTING, requests: requests([3000, 5173]) },
      gate,
      events: [{ n: 1, t: 'requests', requests: requests([3000]) }],
    })
    await shared($, w)
    let ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /^waiting: Bo/ }))?.text).toBe('waiting: Bo (person, unknown)')
    expect((await ui.find({ type: 'Text', text: /^admitting also gives/ }))?.text).toBe('admitting also gives them your ports 3000, 5173')
    expect((await ui.find({ type: 'Text', text: /^admitting also gives/ }))?.props.color).toBe('warning')
    await ui.unmount()
    // The latest requests event is what the line draws from.
    open()
    await w.clock.settle()
    ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /^admitting also gives/ }))?.text).toBe('admitting also gives them your port 3000')
    await ui.unmount()
  })

  for (const [ports, line] of [
    [[3000, 5173], 'admitting also gives them your ports 3000, 5173'],
    [[], undefined],
    [undefined, undefined],
  ] as const) {
    test(`pane (${surface}): a request naming ports ${JSON.stringify(ports ?? null)}: the waiting line is unchanged; the admit line is ${line ? 'drawn' : 'not drawn'}`, async ($, on) => {
      const requests = [{ peer: BO, identity: BO, kind: 'person', name: 'Bo', known: true, ...(ports ? { ports } : {}) }]
      const { w } = portsWorld(on, { shareState: { ...HOSTING, requests } })
      await shared($, w)
      const ui = await $.ui.mount({ ...PANE, surface })
      expect((await ui.find({ type: 'Text', text: /^waiting: Bo/ }))?.text).toBe('waiting: Bo (person, known)')
      expect((await ui.find({ type: 'Text', text: /^admitting also gives/ }))?.text).toBe(line)
      await ui.unmount()
    })
  }

  test(`pane (${surface}): a guest opening a port is an activity line under Ports, named by identity; the notice line is not touched`, async ($, on) => {
    const { w, m } = portsWorld(on, {
      events: [
        { n: 1, t: 'notice', text: 'a guest opened port 3000', activity: 'port_open', identity: ANA, port: 3000 },
        { n: 2, t: 'notice', text: 'a guest opened port 3000', activity: 'port_open', identity: 'ab'.repeat(32), port: 3000 },
      ],
    })
    m.shared = [portRow(3000, '127.0.0.1')]
    await shared($, w)
    await w.clock.settle()
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /^· Ana opened/ }))?.text).toBe('· Ana opened port 3000')
    expect((await ui.find({ type: 'Text', text: /^· a guest opened/ }))?.text).toBe('· a guest opened port 3000')
    expect(w.room().notice).toBe(undefined)
    await ui.unmount()
  })
}

test('a host feed `ports` event with an empty list takes the Ports rows and the exposure line down', async ($, on) => {
  let open!: () => void
  const gate = new Promise<void>(res => (open = res))
  const { w, m } = portsWorld(on, { gate, events: [{ n: 1, t: 'ports', role: 'host', ports: [] }] })
  m.shared = [portRow(3000, '127.0.0.1')]
  await shared($, w)
  expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'ports'])
  m.shared = []
  open()
  await w.clock.settle()
  expect(w.room().ports.list).toEqual([])
  expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared'])
})

test('stopping the room: no Ports section, no ports exposure line and no pending step outlives it', async ($, on) => {
  const { w, m } = portsWorld(on)
  m.shared = [portRow(3000, '127.0.0.1')]
  await shared($, w)
  expect(await w.run($, 'forward 5173')).toBe(PORT_CONSENT(5173, '[::1]:5173'))
  expect(await w.run($, 'stop')).toBe('stopped sharing: the room is closed')
  const v = w.room()
  expect(v === null || v.ports === undefined).toBe(true)
  w.d.state = { role: 'none', state: 'idle', cursor: 0 }
  m.shared = []
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
  await read(w)
  expect(await w.run($, 'forward 5173')).toBe(PORT_CONSENT(5173, '[::1]:5173'))
  expect(portShares(w)).toEqual([])
})

// ---- The layout: header, attention, tabs, body, chat Input (UX-2) -------------------------------

type El = { type: string; key?: string; props?: Record<string, unknown>; children?: unknown[] }
/** Every element under `n`, in document order. */
function walk(n: unknown, fn: (el: El) => void): void {
  if (Array.isArray(n)) n.forEach(x => walk(x, fn))
  else if (n && typeof n === 'object' && typeof (n as El).type === 'string') {
    fn(n as El)
    walk((n as El).children ?? [], fn)
  }
}
/** What an element shows: its string children, nested Texts' included. */
const shownText = (n: unknown): string =>
  typeof n === 'string' ? n : typeof n === 'number' ? String(n) : Array.isArray(n) ? n.map(shownText).join('') : n && typeof n === 'object' ? shownText((n as El).children ?? []) : ''
/** Each child of the pane's root, named by what it holds. */
async function regions(ui: any): Promise<string[]> {
  const root = (await ui.drawn()) as El
  return (root.children ?? []).map(c => {
    const el = c as El
    if (el.type === 'Input') return `input:${el.key ?? el.props?.key ?? ''}`
    let name = 'body'
    walk(el, x => {
      if (x.type === 'Text' && /^coroh · /.test(shownText(x)) && name === 'body') name = 'header'
    })
    if (name !== 'body') return name
    walk(el, x => {
      if (x.type === 'Button' && /^tab:/.test(String(x.key ?? x.props?.key ?? ''))) name = 'tabs'
    })
    if (name !== 'body') return name
    if (el.props?.overflowY === 'scroll') return 'scroll'
    walk(el, x => {
      if (x.type === 'Text' && /^! |^Join requests/.test(shownText(x))) name = 'attention'
    })
    return name
  })
}
const texts = async (ui: any): Promise<string[]> => (await ui.findAll({ type: 'Text' })).map((t: any) => t.text)
const keysOf = async (ui: any): Promise<string[]> => [...(await ui.findAll({ type: 'Button' })), ...(await ui.findAll({ type: 'Input' }))].map((b: any) => b.key ?? '')
const requestOf = (peer: string, name: string) => ({ peer, identity: peer, kind: 'person', name, known: false })
const CONSENT_KEYS = [
  'admit', 'code', 'code-commits', 'code-uncommitted', 'code-recheck', 'tool-results', 'lock', 'kick:', 'reject:', 'fwd:',
  'port-stop:', 'port-open:', 'port-close:', 'port-copy-named:', 'port-copy-plain:', 'copy', 'copy-cd', 'copy-clone-cd', 'say', 'stop', 'leave',
  'offers-accept', 'offer-take:', 'offer-take-cancel', 'offer-drop:', 'offer-copy:', 'offer-allow', 'offer-withdraw:',
]

test('the tab keys are no consent key and share no consent key\'s family', () => {
  for (const key of ['tab:chat', 'tab:room', 'tl-results']) {
    for (const k of CONSENT_KEYS) {
      expect(key.startsWith(k)).toBe(false)
      expect(k.startsWith(key)).toBe(false)
      expect(key.split(':')[0]).not.toBe(k.split(':')[0])
    }
  }
})

for (const surface of SURFACES) {
  test(`layout (${surface}): the header holds the state, Copy invite and Stop sharing; every key is drawn once on each tab`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    for (const tab of ['chat', 'room'] as const) {
      const ui = await onTab($, surface, tab)
      const root = (await ui.drawn()) as El
      const header = (root.children ?? [])[0] as El
      const inHeader: string[] = []
      walk(header, x => {
        if (x.type === 'Button') inHeader.push(String(x.key ?? x.props?.key))
      })
      expect(inHeader).toEqual(['copy', 'stop'])
      expect((await texts(ui))[0]).toBe('coroh · host · hosting')
      const keys = await keysOf(ui)
      expect(keys.length).toBe(new Set(keys).size)
      expect(keys).toContain('say')
      // No new control is given a hotkey or the focus.
      for (const b of [...(await ui.findAll({ type: 'Button' })), ...(await ui.findAll({ type: 'Input' }))]) {
        expect((b as any).props.hotkey).toBe(undefined)
        expect((b as any).props.autoFocus).toBe(undefined)
      }
      await ui.unmount()
    }
  })

  test(`layout (${surface}): header, attention, tabs, the body, the chat Input last; the chat oldest first, the newest at the bottom`, async ($, on) => {
    const w = world(on, { events: [chat(1, 1, ANA, 'Ana', 'one'), chat(2, 2, ANA, 'Ana', 'two')] })
    await shared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    // Desktop strips overflowY (its whole tree scrolls), so its body reads as a plain Box; there the
    // pane is moved to its end, so the standing lines are drawn again right above the chat Input.
    const want =
      surface === 'terminal' ? ['header', 'attention', 'tabs', 'scroll', 'input:say'] : ['header', 'attention', 'tabs', 'body', 'attention', 'input:say']
    expect(await regions(ui)).toEqual(want)
    const t = await texts(ui)
    const [one, two] = [t.indexOf('Ana: one'), t.indexOf('Ana: two')]
    expect(one >= 0 && two >= 0).toBe(true)
    expect(one < two).toBe(true)
    await ui.unmount()
  })

  test(`layout (${surface}): every standing line stays in view at the pane's end too${surface === 'terminal' ? ' (pinned once on the terminal)' : ''}`, async ($, on) => {
    const exposure = [
      { code: 'shared', text: 'sharing this session: anyone you admit can read this conversation', ts: 1 },
      { code: 'tool_results', text: 'tool results are now shared with guests', ts: 2 },
    ]
    const w = world(on, { shareState: { ...HOSTING, exposure }, events: [chat(1, 1, ANA, 'Ana', 'one')] })
    await shared($, w)
    await w.clock.settle()
    for (const tab of ['chat', 'room'] as const) {
      const ui = await onTab($, surface, tab)
      const root = (await ui.drawn()) as El
      const kids = (root.children ?? []) as El[]
      const lines = (el: El | undefined) => {
        const out: string[] = []
        walk(el, x => {
          if (x.type === 'Text' && /^! /.test(shownText(x))) out.push(shownText(x))
        })
        return out
      }
      const want = exposure.map(x => `! ${x.text}`)
      expect(lines(kids[1])).toEqual(want)
      const foot = kids.at(-2)
      expect(lines(foot)).toEqual(surface === 'terminal' ? [] : want)
      expect((await ui.findAll({ type: 'Text', text: /^! / })).length).toBe(surface === 'terminal' ? 2 : 4)
      for (const el of await ui.findAll({ type: 'Text', text: /^! / })) expect(el.props.color).toBe('warning')
      await ui.unmount()
    }
  })

  test(`layout (${surface}): a second press's question and the waiting requests are said again at the pane's end${surface === 'terminal' ? ' (once, pinned, on the terminal)' : ''}`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    const press = await roomTab($, surface)
    await press.press({ key: 'tool-results' })
    await press.unmount()
    const question = 'Guests will also read what tools return (file contents, command output) from now on. Press again to share.'
    expect(w.room().notice).toBe(question)
    for (const tab of ['chat', 'room'] as const) {
      const ui = await onTab($, surface, tab)
      const kids = ((await ui.drawn()) as El).children as El[]
      const said = (el: El | undefined) => {
        const out: string[] = []
        walk(el, x => {
          if (x.type === 'Text' && (shownText(x) === question || /^Join requests/.test(shownText(x)))) out.push(shownText(x))
        })
        return out
      }
      expect(said(kids[1])).toEqual([question, 'Join requests: 1 waiting'])
      expect(said(kids.at(-2))).toEqual(surface === 'terminal' ? [] : [question, requestsAbove(1)])
      // The box, with its Input, once.
      expect((await ui.findAll({ type: 'Input', key: 'admit' })).length).toBe(1)
      await ui.unmount()
    }
  })

  test(`tabs (${surface}): Chat is shown first; Room shows the sections and not the chat; a tab press calls no route and answers nothing`, async ($, on) => {
    const w = world(on, { events: [chat(1, 1, ANA, 'Ana', 'hello MARKER-TAB-C1')] })
    await shared($, w)
    await w.clock.settle()
    let ui = await $.ui.mount({ ...PANE, surface })
    // Both tabs are Buttons on either tab, under their own keys; the shown one's label is marked.
    expect((await ui.find({ type: 'Button', key: 'tab:chat' }))?.text).toBe('• Chat')
    expect((await ui.find({ type: 'Button', key: 'tab:room' }))?.text).toBe('Room')
    expect((await texts(ui)).some(x => x.includes('MARKER-TAB-C1'))).toBe(true)
    expect(await ui.find({ type: 'Text', text: exactlyText('People') })).toBe(undefined)
    const calls = w.calls.length
    const answers = w.answers.length
    await ui.press({ key: 'tab:room' })
    ui = await redraw($, ui, surface)
    expect(w.room()).toBeDefined()
    const t = await texts(ui)
    for (const title of ['People', 'Sharing', 'Invite', 'Details']) expect(t).toContain(title)
    expect(t.some(x => x.includes('MARKER-TAB-C1'))).toBe(false)
    expect((await ui.find({ type: 'Input', key: 'say' }))?.key).toBe('say')
    expect((await ui.find({ type: 'Button', key: 'tab:chat' }))?.text).toBe('Chat')
    // The pressed tab is still there under its key: the control that held the focus did not vanish.
    expect((await ui.find({ type: 'Button', key: 'tab:room' }))?.text).toBe('• Room')
    // The view choice is the two enums and nothing else.
    expect(w.paneStored()).toEqual({ shape: 'pane-1', value: { tab: 'room', results: 'compact' } })
    await ui.press({ key: 'tab:chat' })
    ui = await redraw($, ui, surface)
    expect((await texts(ui)).some(x => x.includes('MARKER-TAB-C1'))).toBe(true)
    await ui.unmount()
    expect(w.calls.length).toBe(calls)
    expect(w.answers.length).toBe(answers)
    expect(w.stateText().includes('MARKER-TAB-C1')).toBe(true)
    // The view choice holds no peer text.
    expect(w.paneStored()).toEqual({ shape: 'pane-1', value: { tab: 'chat', results: 'compact' } })
    expect(JSON.stringify(w.paneStored()).includes('MARKER')).toBe(false)
  })

  test(`requests (${surface}): none: no box; the pairing-code Input stays, outside the body; No one is waiting. in Room`, async ($, on) => {
    const w = world(on, { shareState: { ...HOSTING, requests: [] } })
    await shared($, w)
    for (const tab of ['chat', 'room'] as const) {
      const ui = await onTab($, surface, tab)
      expect(await ui.find({ type: 'Text', text: /^Join requests/ })).toBe(undefined)
      // Still drawn, so a person typing in it when the last request goes keeps the focus there (not on the chat Input).
      expect((await ui.findAll({ type: 'Input', key: 'admit' })).length).toBe(1)
      let boxed = false
      walk(await ui.drawn(), x => {
        if (x.type === 'Box' && x.props?.borderStyle) boxed = true
      })
      expect(boxed).toBe(false)
      const r = await regions(ui)
      expect(r.indexOf('input:admit') >= 0 || r.indexOf('attention') >= 0).toBe(true)
      expect(r.indexOf('tabs')).toBeGreaterThan(Math.max(r.indexOf('input:admit'), r.indexOf('attention')))
      expect((await texts(ui)).includes('No one is waiting.')).toBe(tab === 'room')
      await ui.unmount()
    }
  })

  test(`requests (${surface}): one waiting: the box on both tabs, its count, the waiting line, Reject and the pairing-code Input`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    for (const tab of ['chat', 'room'] as const) {
      const ui = await onTab($, surface, tab)
      const title = await ui.find({ type: 'Text', text: /^Join requests/ })
      expect(title?.text).toBe('Join requests: 1 waiting')
      expect(title?.props).toMatchObject({ bold: true, color: 'warning' })
      expect((await ui.find({ type: 'Text', text: /^waiting: / }))?.text).toBe('waiting: Bo (person, unknown)')
      expect((await ui.find({ type: 'Button', key: `reject:${BO}` }))?.text).toBe('Reject')
      expect((await ui.find({ type: 'Input', key: 'admit' }))?.props).toMatchObject({ label: 'pairing code', placeholder: 'the code they read to you', submitLabel: 'let in' })
      expect((await texts(ui)).includes('No one is waiting.')).toBe(false)
      // The box is outside the body: above the tabs.
      const r = await regions(ui)
      expect(r.indexOf('attention')).toBeLessThan(r.indexOf('tabs'))
      let box: El | undefined
      walk(await ui.drawn(), x => {
        if (!box && x.type === 'Box' && x.props?.borderStyle === 'round') box = x
      })
      expect(box?.props).toMatchObject({ borderStyle: 'round', borderColor: 'warning' })
      const inBox: string[] = []
      walk(box, x => {
        if (x.type === 'Input' || x.type === 'Button') inBox.push(String(x.key ?? x.props?.key))
      })
      expect(inBox).toEqual([`reject:${BO}`, 'admit'])
      await ui.unmount()
    }
  })

  test(`requests (${surface}): five waiting: three drawn, the rest counted`, async ($, on) => {
    const peers = ['01', '02', '03', '04', '05'].map(x => x.repeat(32))
    const w = world(on, { shareState: { ...HOSTING, requests: peers.map((p, i) => requestOf(p, `R${i + 1}`)) } })
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /^Join requests/ }))?.text).toBe('Join requests: 5 waiting')
    expect((await ui.findAll({ type: 'Text', text: /^waiting: / })).map(x => x.text)).toEqual(['waiting: R1 (person, unknown)', 'waiting: R2 (person, unknown)', 'waiting: R3 (person, unknown)'])
    expect((await ui.find({ type: 'Text', text: /more waiting$/ }))?.text).toBe('and 2 more waiting')
    expect((await ui.findAll({ type: 'Button', text: 'Reject' })).length).toBe(3)
    expect((await ui.findAll({ type: 'Input', key: 'admit' })).length).toBe(1)
    await ui.unmount()
  })

  // The engine draws a Pane's first 100,000 characters only: 300 guest lines
  // of 2,000 characters each would leave the newest ones, at the end, undrawn.
  test(`budget (${surface}): 300 long chat lines: the newest drawn, the older counted on one line`, async ($, on) => {
    const events = Array.from({ length: 300 }, (_, i) => chat(i + 1, i + 1, ANA, 'Ana', `${i + 1} ${'x'.repeat(1990)}`))
    const w = world(on, { events })
    await shared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    const t = await texts(ui)
    expect(t.some(x => x.startsWith('Ana: 300 x'))).toBe(true)
    expect(t.some(x => x.startsWith('Ana: 1 x'))).toBe(false)
    const older = t.find(x => /^\d+ older items are not drawn here$/.test(x))
    expect(older).toBeDefined()
    // The count sits at the old end, above every drawn line; the newest line is the last.
    const chatAt = t.map((x, i) => (x.startsWith('Ana: ') ? i : -1)).filter(i => i >= 0)
    expect(t.indexOf(older!)).toBeLessThan(chatAt[0]!)
    expect(t[chatAt.at(-1)!]!.startsWith('Ana: 300 x')).toBe(true)
    expect(t.join('').length).toBeLessThan(100_000)
    // Each drawn guest line still has its `to Claude`.
    expect((await ui.findAll({ type: 'Button', text: 'to Claude' })).length).toBe(300 - Number(older!.split(' ')[0]))
    await ui.unmount()
  })

  // An inline pane on an 80-column terminal gets 6 body rows at 24 rows and
  // 11 at 40 (a real terminal, measured): what is pinned must not take them all.
  for (const rows of [6, 40]) {
    test(`short (${surface}, ${rows} rows): three requests and three notices; ${surface === 'terminal' && rows < 16 ? 'the requests first, unbordered, one in full; each notice one row' : 'drawn in full'}`, async ($, on) => {
      const peers = ['01', '02', '03'].map(x => x.repeat(32))
      const exposure = [
        { code: 'shared', text: 'sharing this session: anyone you admit can read this conversation from this point on', ts: 1 },
        { code: 'ports', text: 'guests can reach your local ports 3000 and 5173 as if they were on this machine', ts: 2 },
        { code: 'code_commits', text: 'guests can copy the commits your checkout is on, with their history, each time they ask', ts: 3 },
      ]
      const w = world(on, { shareState: { ...HOSTING, exposure, requests: peers.map((p, i) => ({ ...requestOf(p, `R${i + 1}`), ports: [3000] })) } })
      await shared($, w)
      const ui = await $.ui.mount({ ...PANE, surface, props: { ...PANE.props, scroll: { offset: 0, bodyRows: rows } } })
      const short = surface === 'terminal' && rows < 16
      const t = await texts(ui)
      const title = t.indexOf('Join requests: 3 waiting')
      const firstNotice = t.findIndex(x => x.startsWith('! '))
      expect(title >= 0 && firstNotice >= 0).toBe(true)
      expect(title < firstNotice).toBe(short)
      // Every notice is still drawn, word for word; a short pane gives each one row.
      for (const x of exposure) {
        const el = await ui.find({ type: 'Text', text: `! ${x.text}` })
        expect(el?.text).toBe(`! ${x.text}`)
        expect(el?.props.wrap).toBe(short ? 'truncate-end' : undefined)
      }
      // What admitting gives is a consent sentence: never cut short, in any pane.
      const gives = await ui.find({ type: 'Text', text: /^admitting also gives/ })
      expect(gives?.text).toBe('admitting also gives them your port 3000')
      expect(gives?.props.wrap).toBe(undefined)
      expect(t.includes('2 guests · tool results not shared')).toBe(!short)
      let bordered = false
      walk(await ui.drawn(), x => {
        if (x.type === 'Box' && x.props?.borderStyle) bordered = true
      })
      expect(bordered).toBe(!short)
      expect((await ui.find({ type: 'Text', text: /^Join requests/ }))?.props.inverse).toBe(short ? true : undefined)
      expect((await ui.findAll({ type: 'Button', text: 'Reject' })).length).toBe(short ? 1 : 3)
      expect((await ui.find({ type: 'Text', text: /more waiting$/ }))?.text).toBe(short ? 'and 2 more waiting' : undefined)
      // The pairing-code Input, the tabs and the chat Input are all still there.
      expect((await ui.findAll({ type: 'Input', key: 'admit' })).length).toBe(1)
      expect((await ui.findAll({ type: 'Input', key: 'say' })).length).toBe(1)
      expect((await ui.findAll({ type: 'Button', key: 'tab:room' })).length).toBe(1)
      await ui.unmount()
    })
  }

  test(`details (${surface}): binary cut in the middle, the identity line right after it, in Room`, async ($, on) => {
    const w = world(on, { shareState: { ...HOSTING, identity_name: 'hana' } })
    await shared($, w)
    let ui = await $.ui.mount({ ...PANE, surface })
    expect(await ui.find({ type: 'Text', text: /^binary / })).toBe(undefined)
    await ui.unmount()
    ui = await roomTab($, surface)
    const t = await texts(ui)
    expect(t[t.indexOf('Details') + 1]).toBe('binary /opt/coroh')
    expect(t[t.indexOf('binary /opt/coroh') + 1]).toBe('identity hana')
    expect((await ui.find({ type: 'Text', text: /^binary / }))?.props).toMatchObject({ dimColor: true, wrap: 'truncate-middle' })
    await ui.unmount()
  })

  test(`summary (${surface}): counts and fixed words only, never a name or the ticket`, async ($, on) => {
    const w = world(on, { shareState: { ...HOSTING_CODE, code: { ...CODE_STATE, grant: { commits: true, uncommitted: false } } } })
    await codeShared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    const line = (await texts(ui))[1] ?? ''
    expect(line).toBe('2 guests · tool results not shared · Code: commits')
    expect((await ui.find({ type: 'Text', text: line }))?.props.dimColor).toBe(true)
    await ui.unmount()
    for (const x of ['MARKER', TICKET, 'Ana', 'Hana', 'Bo']) expect(line.includes(x)).toBe(false)
  })

  test(`notice (${surface}): a first press's notice is drawn above the tabs, not dim; the second press still shares`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    let ui = await roomTab($, surface)
    await ui.press({ key: 'code-commits' })
    ui = await redraw($, ui, surface)
    const notice = w.room().notice as string
    const el = await ui.find({ type: 'Text', text: notice })
    expect(el?.text).toBe(notice)
    expect(el?.props.dimColor).toBe(undefined)
    const r = await regions(ui)
    expect(r.indexOf('attention')).toBeLessThan(r.indexOf('tabs'))
    let inAttention = false
    const root = (await ui.drawn()) as El
    walk((root.children ?? [])[r.indexOf('attention')], x => {
      if (x.type === 'Text' && shownText(x) === notice) inAttention = true
    })
    expect(inAttention).toBe(true)
    await read(w)
    await ui.press({ key: 'code-commits' })
    await ui.unmount()
    expect(grants(w)).toEqual([{ commits: true, grant_key: SHARE_KEY }])
  })

  // The kit has no ui.scroll beneath the plugins: every $.ui.scroll the mod
  // makes rejects here ("no implementation"), so what this checks is that a
  // failed move breaks no press. Where it lands is checked on a real terminal
  // by crates/coroh-cli/tests/e2e_*.rs.
  test(`scroll (${surface}): a $.ui.scroll that fails breaks no send and no tab press`, async ($, on) => {
    const w = world(on)
    await shared($, w)
    let ui = await $.ui.mount({ ...PANE, surface })
    await ui.input({ key: 'say', text: 'hi' })
    await ui.press({ key: 'tab:room' })
    ui = await redraw($, ui, surface)
    expect((await texts(ui)).includes('People')).toBe(true)
    await ui.unmount()
    expect(w.posts('/v1/say')).toEqual([{ text: 'hi' }])
  })
}

test('a new join request raises one fixed toast and opens the pane again; a list it already held raises none', async ($, on) => {
  const MARK = 'MARKER-REQ-NAME-7'
  const NEW = '0f'.repeat(32)
  const w = world(on, {
    events: [
      // The held list again (the share's state already has Bo): nothing.
      { n: 1, t: 'requests', requests: [requestOf(BO, 'Bo')] },
      { n: 2, t: 'requests', requests: [requestOf(BO, 'Bo'), requestOf(NEW, MARK)] },
      { n: 3, t: 'requests', requests: [requestOf(BO, 'Bo'), requestOf(NEW, MARK)] },
      // One leaves: nothing.
      { n: 4, t: 'requests', requests: [requestOf(NEW, MARK)] },
    ],
  })
  await shared($, w)
  await w.clock.settle()
  expect(w.room().requests.map((r: any) => r.peer)).toEqual([NEW])
  expect(w.toasts).toEqual([REQUEST_TOAST])
  expect(REQUEST_TOAST).toBe('coroh: someone is asking to join. Their request is in the coroh pane.')
  // The share's own open, then the one the new request made (no focus asked).
  expect(w.opens).toEqual([
    { id: 'coroh', title: 'coroh' },
    { id: 'coroh', title: 'coroh' },
  ])
  for (const t of w.toasts) expect(t.includes(MARK) || t.includes(NEW)).toBe(false)
  for (const a of w.answers) expect(a.includes(MARK)).toBe(false)
})

test('no toast for the requests a room already holds when it opens', async ($, on) => {
  const w = world(on, { events: [{ n: 1, t: 'requests', requests: [requestOf(BO, 'Bo')] }] })
  await shared($, w)
  await w.clock.settle()
  expect(w.toasts).toEqual([])
  expect(w.opens.length).toBe(1)
})

const exactlyText = (text: string) => new RegExp(`^${text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`)
