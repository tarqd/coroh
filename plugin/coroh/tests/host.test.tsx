import { expect, mock, test } from 'claude-code/testing'

import { COPY_TOAST, REQUEST_TOAST, finishEnded } from '../hooks/feed'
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
  session: { status: 'idle' },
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
    /** The share's grant_key, as the daemon keeps it (a turn-on needs it). */
    grantKey: undefined as string | undefined,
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
        return reply(200, { ticket: TICKET, code: d.state.code })
      case 'POST /v1/session':
        return reply(200, { ok: true, session: { status: c.body.status } })
      case 'POST /v1/sync/grant': {
        // The person's switches, and the grant they make (host_role.rs `apply`).
        const code = d.state.code
        if ((c.body?.commits === true || c.body?.uncommitted === true) && (!d.grantKey || c.body?.grant_key !== d.grantKey)) {
          return reply(403, { error: { code: 'grant_key', message: 'MARKER-DAEMON-MESSAGE' } })
        }
        if ((c.body?.commits || c.body?.uncommitted) && opts.grantRefuse) {
          return reply(409, { error: { code: 'code_unavailable', reason: opts.grantRefuse, message: 'MARKER-DAEMON-MESSAGE' } })
        }
        const want = { code: c.body?.commits ?? code.want.code, uncommitted: c.body?.uncommitted ?? code.want.uncommitted }
        const grant = { commits: want.code, uncommitted: want.code && want.uncommitted && !code.uncommitted_reason }
        d.state = withCode({ ...code, want, grant })
        return reply(200, { ok: true, grant, uncommitted_reason: code.uncommitted_reason })
      }
      case 'POST /v1/sync/copy': {
        if (c.body?.allow === true && (!d.grantKey || c.body?.grant_key !== d.grantKey)) {
          return reply(403, { error: { code: 'grant_key', message: 'MARKER-DAEMON-MESSAGE' } })
        }
        const code = d.state.code
        const guests = code.guests.map((g: any) => (g.identity === c.body?.identity ? { ...g, relation: c.body.allow ? 'copy' : 'other', asked: false } : g))
        d.state = withCode({ ...code, guests })
        return reply(200, { ok: true })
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
  expect(w.answers[0]).toContain('from this point on, including the rest of a turn that is running now')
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
}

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
  w.d.state = { role: 'guest', state: 'pending', me: ME, cursor: 0, members: [], requests: [], exposure: [], session: { status: 'idle' }, join: { code: '613 207', host_name: GUEST_MARK } }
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

// ---- Code sharing: the two switches, the full copy, the Code section ---------------------
//
// Guests in the same repository get the host's code from the start. The
// person's switches narrow that in one step, and undo it in one step of
// their own with the share's key; a full copy for a guest who is not in the
// repository takes two. Every text is display only; the folder is drawn in
// the pane alone, never in a row a model reads.

const ROOT = '/work/MARKER-FOLDER-Q4/repo'
const HEAD = 'abcdef1234567890abcdef1234567890abcdef12'
const SHARED = HOSTING.exposure[0]!.text
/** The daemon's standing `shared` text by the grant (host_role.rs SHARED, SHARED_COMMITS, SHARED_UNCOMMITTED). */
const sharedText = (g: { commits: boolean; uncommitted: boolean }) =>
  SHARED +
  (g.commits ? ', copy the commits your checkout is on, and offer you commits' : '') +
  (g.uncommitted ? ', and read your uncommitted changes, including new files that .gitignore does not exclude; they are not checked for secrets' : '')
const COPY_EXPOSED = 'a guest outside this repository may take a full copy of it'

/** A host's state with `code`, and the exposure lines that follow it. */
function withCode(code: any) {
  return {
    ...HOSTING,
    code,
    exposure: [
      { code: 'shared', text: sharedText(code.grant), ts: 1 },
      ...(code.guests.some((g: any) => g.relation === 'copy') ? [{ code: 'copy', text: COPY_EXPOSED, ts: 2 }] : []),
    ],
  }
}

/** As a share leaves it: all shared, Ana in the repository, GUEST2 not. */
const CODE_STATE = {
  available: true,
  reason: null as string | null,
  root: ROOT as string | null,
  want: { code: true, uncommitted: true },
  grant: { commits: true, uncommitted: true },
  uncommitted_reason: null as string | null,
  head: HEAD,
  branch: 'main',
  guests: [
    { identity: ANA, relation: 'same', asked: false },
    { identity: GUEST2, relation: 'other', asked: false },
  ],
}
const HOSTING_CODE = withCode(CODE_STATE)
const NARROWED = withCode({ ...CODE_STATE, want: { code: false, uncommitted: true }, grant: { commits: false, uncommitted: false } })
const guestsAs = (relation: string, asked = false) => withCode({ ...CODE_STATE, guests: [CODE_STATE.guests[0], { identity: GUEST2, relation, asked }] })

const CODE_ON =
  'code sharing is on: guests in this repository can copy the commits your checkout is on and read your uncommitted changes. /coroh code off turns it off.'
const CODE_ON_COMMITS =
  'code sharing is on for commits: guests in this repository can copy the commits your checkout is on; your uncommitted changes are not shared. /coroh code off turns it off.'
const CODE_OFF = 'code sharing is off: guests can no longer copy your commits or read your uncommitted changes'
const UNCOMMITTED_ON = 'guests in this repository can read your uncommitted changes again'
const UNCOMMITTED_OFF = 'guests can no longer read your uncommitted changes'
const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'
const CODE_USAGE =
  'usage: /coroh code on | off | uncommitted on | uncommitted off | allow <name> (a full copy for a guest who is not in this repository: asks first, then a second run allows it) | deny <name>'
const NO_KEY =
  "that can't be turned on in this room: coroh was reloaded since you shared, and the key that does it is kept only in the memory of the load that shared. " +
  'Turning things off still works. To start over, /coroh stop and /coroh share again.'
const COPY_ASK =
  'Run it again to let that guest copy every commit your checkout builds on, with its history, and read your uncommitted changes. They are not in this repository.'
const copyPressText = (name: string) =>
  `Press again to let ${name} copy every commit your checkout builds on, with its history, and read your uncommitted changes. They are not in this repository.`
const COPY_TOO_SOON = 'that was too soon after the first run to count as your answer; run it again to allow the copy. Nothing was allowed.'
const COPY_ALLOWED = 'that guest may now take a full copy of this repository. /coroh code deny <name>, or Stop in the coroh pane, takes it back.'
const COPY_DENIED = 'that guest may not take a full copy; one being made is stopped. A copy they already finished stays with them.'
const COPY_NO_MATCH = 'no single guest has that name: the Code section of the coroh pane lists them'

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
const copies = (w: W) => w.posts('/v1/sync/copy')
/** The person reads the question before the second step (it is refused sooner than a second after the first). */
const read = (w: W) => w.clock.advance(1000)
/** No row any model reads holds the folder or a guest's name. */
function nothingToModel(w: W) {
  for (const row of w.session.appended()) {
    const text = JSON.stringify(row)
    expect(text.includes('MARKER-FOLDER-Q4')).toBe(false)
    expect(text.includes(GUEST_MARK)).toBe(false)
  }
}

// ---- The share answer says what is shared ---------------------------------------------------

const SHARE_LEAD =
  `this session is shared (an approval room). Ticket: ${TICKET}\n` +
  'Whoever asks to join with it waits until you type the code they read to you into the coroh pane; ' +
  'anyone you let in can read this conversation from this point on, including the rest of a turn that is running now.'
const TURN_OFF = ' Code sharing is on from the start: /coroh code off, or the Code section of the coroh pane, turns it off.'
const SHARE_ANSWERS: [string, any, string][] = [
  [
    'commits and uncommitted changes',
    HOSTING_CODE,
    '\nThose who are in this repository can also copy the commits your checkout is on, offer you commits, and read your uncommitted changes, ' +
      `including new files that .gitignore does not exclude; they are not checked for secrets.${TURN_OFF}`,
  ],
  [
    'commits only, and why',
    withCode({ ...CODE_STATE, grant: { commits: true, uncommitted: false }, uncommitted_reason: 'sparse' }),
    '\nThose who are in this repository can also copy the commits your checkout is on, and offer you commits. ' +
      `Your uncommitted changes are not shared: uncommitted changes can't be shared here: the index is sparse.${TURN_OFF}`,
  ],
  [
    'no repository',
    withCode({ ...CODE_STATE, available: false, reason: 'no_repo', root: null, grant: { commits: false, uncommitted: false }, guests: [] }),
    "\nNo code is shared: this session's folder is not the top of a git repository.",
  ],
]
for (const [what, shareState, sentence] of SHARE_ANSWERS) {
  test(`the share answer: ${what}; sharing asks for no other step`, async ($, on) => {
    const w = world(on, { shareState })
    await $.session.start(START)
    expect(await w.run($, 'share')).toBe(SHARE_LEAD + sentence)
    await w.clock.settle()
    expect(grants(w)).toEqual([])
    expect(copies(w)).toEqual([])
    nothingToModel(w)
  })
}

for (const surface of SURFACES) {
  test(`pane (${surface}): the longest shared line, from state and from the feed, is drawn whole`, async ($, on) => {
    const long = (n: number) => `sharing this session ${n}: ${'x'.repeat(200)}${sharedText(CODE_STATE.grant)}`
    expect(long(1).length).toBeGreaterThan(400)
    const w = world(on, {
      shareState: { ...HOSTING_CODE, exposure: [{ code: 'shared', text: long(1), ts: 1 }, { code: 'ports', text: long(2), ts: 1 }] },
      events: [{ n: 1, t: 'notice', text: long(3), exposure: true, code: 'shared' }],
    })
    await codeShared($, w)
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    for (const n of [2, 3]) expect((await ui.find({ type: 'Text', text: new RegExp(`^! sharing this session ${n}`) }))?.text).toBe(`! ${long(n)}`)
    await ui.unmount()
  })
}

// ---- The switches -----------------------------------------------------------------------------

for (const origin of [{ kind: 'composer' }, { kind: 'bridge' }] as const) {
  test(`/coroh code from ${origin.kind}: off, on, uncommitted off and on are one run each; on sends the key`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked · code shared')
    expect(await w.run($, 'code off', origin)).toBe(CODE_OFF)
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    // The standing line follows, with no event of its own.
    expect(w.room().exposure.map((x: any) => x.text)).toEqual([SHARED])
    expect(w.statuses.at(-1)).toBe('coroh: sharing · 2 guests · 1 waiting · unlocked')
    expect(await w.run($, 'code on', origin)).toBe(CODE_ON)
    expect(w.room().code.grant).toEqual({ commits: true, uncommitted: true })
    expect(await w.run($, 'code uncommitted off', origin)).toBe(UNCOMMITTED_OFF)
    expect(w.room().code.grant).toEqual({ commits: true, uncommitted: false })
    // Code off and on again keeps the other choice.
    await w.run($, 'code off', origin)
    expect(await w.run($, 'code on', origin)).toBe(CODE_ON_COMMITS)
    expect(await w.run($, 'code uncommitted on', origin)).toBe(UNCOMMITTED_ON)
    expect(grants(w)).toEqual([
      { commits: false },
      { commits: true, grant_key: SHARE_KEY },
      { uncommitted: false },
      { commits: false },
      { commits: true, grant_key: SHARE_KEY },
      { uncommitted: true, grant_key: SHARE_KEY },
    ])
    nothingToModel(w)
  })
}

test('/coroh code uncommitted on: says why when it stays off', async ($, on) => {
  const w = world(on, { shareState: withCode({ ...CODE_STATE, grant: { commits: true, uncommitted: false }, uncommitted_reason: 'unmerged' }) })
  await codeShared($, w)
  expect(await w.run($, 'code uncommitted on')).toBe(
    "uncommitted changes can't be shared now: the index has unmerged files; they are shared as soon as that changes",
  )
  await w.run($, 'code off')
  expect(await w.run($, 'code uncommitted on')).toBe(
    'code sharing is off, so nothing is shared now; /coroh code on shares your commits and your uncommitted changes',
  )
})

for (const origin of NOT_PERSON) {
  test(`/coroh code from ${origin.kind}: nothing is turned on or allowed, a pending first step is not spent; off and deny work`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    for (const args of ['code', 'code on', 'code uncommitted on', `code allow ${GUEST_MARK}`, 'code  off  now', 'code deny', 'code commits']) {
      expect(await w.run($, args, origin)).toBe(FROM_PERSON_ONLY)
    }
    expect(grants(w)).toEqual([])
    expect(copies(w)).toEqual([])
    // The person asks; a run from elsewhere is not the second step.
    expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
    await read(w)
    expect(await w.run($, `code allow ${GUEST_MARK}`, origin)).toBe(FROM_PERSON_ONLY)
    expect(copies(w)).toEqual([])
    expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ALLOWED)
    // What only narrows runs from anywhere, with no key.
    expect(await w.run($, `code deny ${GUEST_MARK}`, origin)).toBe(COPY_DENIED)
    expect(await w.run($, 'code uncommitted off', origin)).toBe(UNCOMMITTED_OFF)
    expect(await w.run($, 'code off', origin)).toBe(CODE_OFF)
    expect(copies(w)).toEqual([
      { identity: GUEST2, allow: true, grant_key: SHARE_KEY },
      { identity: GUEST2, allow: false },
    ])
    expect(grants(w)).toEqual([{ uncommitted: false }, { commits: false }])
  })
}

test('/coroh code: any other words are the usage line and change nothing', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  for (const args of ['code', 'code yes', 'code commits', 'code OFF', 'code off now', 'code uncommitted', 'code uncommitted on now', 'code allow', 'code deny']) {
    expect(await w.run($, args)).toBe(CODE_USAGE)
  }
  expect(grants(w)).toEqual([])
  expect(copies(w)).toEqual([])
})

const REFUSED: [string, string][] = [
  ['open_room', 'code sharing was not turned on: code sharing needs a room where you admit every guest'],
  ['shallow', "code sharing was not turned on: the repository is a shallow clone, so its history can't be shared"],
  ['MARKER-UNKNOWN', "code sharing was not turned on: code sharing can't be turned on here"],
]
for (const [reason, sentence] of REFUSED) {
  test(`/coroh code on refused (${reason}): the fixed sentence, never the daemon's message`, async ($, on) => {
    const w = world(on, { shareState: NARROWED, grantRefuse: reason })
    await codeShared($, w)
    expect(await w.run($, 'code on')).toBe(sentence)
    expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
    for (const a of w.answers) expect(a.includes('MARKER-')).toBe(false)
  })
}

test('/coroh code while not sharing: not sharing, nothing posted', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  for (const args of ['code on', 'code off', 'code uncommitted off', 'code allow Ana', 'code deny Ana']) expect(await w.run($, args)).toBe('not sharing')
  expect(w.calls).toEqual([])
})

// ---- A full copy ------------------------------------------------------------------------------

test('/coroh code allow: once sends nothing; twice allows that guest; no answer names them; deny is one run', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, `code allow ${GUEST_MARK.toLowerCase()}`)).toBe(COPY_ASK)
  expect(copies(w)).toEqual([])
  await read(w)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ALLOWED)
  expect(copies(w)).toEqual([{ identity: GUEST2, allow: true, grant_key: SHARE_KEY }])
  expect(w.room().code.guests[1].relation).toBe('copy')
  expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'copy'])
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe('that guest may already take a full copy; /coroh code deny <name> takes it back')
  expect(await w.run($, `code deny ${GUEST_MARK}`)).toBe(COPY_DENIED)
  expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared'])
  // One already in the repository needs none; an unknown name matches none.
  expect(await w.run($, 'code allow Ana')).toBe('that guest is already in this repository: they can copy the commits you share without a full copy being allowed')
  for (const who of ['MARKER-UNKNOWN-K1', 'Hana', 'MARKER-NAME']) expect(await w.run($, `code allow ${who}`)).toBe(COPY_NO_MATCH)
  expect(copies(w).length).toBe(2)
  for (const a of w.answers) expect(a.includes('MARKER-')).toBe(false)
  nothingToModel(w)
})

test('/coroh code allow: a second run within a second, for another guest or after another command asks again', async ($, on) => {
  const bo = { peer: BO, identity: BO, kind: 'person', name: 'Bo', role: 'guest' }
  const w = world(on, {
    shareState: { ...withCode({ ...CODE_STATE, guests: [...CODE_STATE.guests, { identity: BO, relation: 'other', asked: false }] }), members: [...HOSTING.members, bo] },
  })
  await codeShared($, w)
  const ask = () => w.run($, `code allow ${GUEST_MARK}`)
  expect(await ask()).toBe(COPY_ASK)
  await w.clock.advance(999)
  expect(await ask()).toBe(COPY_TOO_SOON)
  await read(w)
  expect(await w.run($, 'code allow Bo')).toBe(COPY_ASK)
  await read(w)
  expect(await ask()).toBe(COPY_ASK)
  for (const between of ['lock', 'code uncommitted off', 'code nonsense']) {
    await w.run($, between)
    await read(w)
    expect(await ask()).toBe(COPY_ASK)
    await read(w)
  }
  expect(copies(w)).toEqual([])
})

test('/coroh code allow: a second run after five minutes asks again', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
  await w.clock.advance(5 * 60_000 + 1)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
  expect(copies(w)).toEqual([])
})

test('/coroh code allow: the first step does not carry to the next room', async ($, on) => {
  let open!: () => void
  const gate = new Promise<void>(res => (open = res))
  const w = world(on, { shareState: HOSTING_CODE, gate, events: [{ n: 1, t: 'ended', reason: 'lease' }] })
  await codeShared($, w)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
  w.d.state = { role: 'host', state: 'ended', cursor: 1 }
  open()
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  w.d.state = { role: 'none', state: 'idle', cursor: 0 }
  expect(await w.run($, 'share')).toContain(TICKET)
  await w.clock.settle()
  await read(w)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
  expect(copies(w)).toEqual([])
})

// ---- Locking ---------------------------------------------------------------------------------

test('/coroh lock while code is shared says that it goes on for guests already in', async ($, on) => {
  const w = world(on, { shareState: HOSTING_CODE })
  await codeShared($, w)
  expect(await w.run($, 'lock')).toBe('the room is locked: no one new can ask to join. Guests already in keep reading the code you share: /coroh code off stops that.')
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

/** The labels of the Buttons whose key starts with one of `keys`. */
async function buttons(ui: { findAll: (q: { type: 'Button' }) => Promise<{ key?: string; text: string }[]> }, ...keys: string[]) {
  return (await ui.findAll({ type: 'Button' })).filter(b => keys.some(k => (b.key ?? '').startsWith(k))).map(b => [b.key, b.text])
}
const texted = async (ui: { find: (q: { type: 'Text'; text: RegExp }) => Promise<{ text: string } | undefined> }, re: RegExp) =>
  (await ui.find({ type: 'Text', text: re }))?.text

for (const surface of SURFACES) {
  test(`pane (${surface}): the Code section: folder, checkout, two switches already on, and the guest outside the repository`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    expect(await texted(ui, /^Folder: /)).toBe(`Folder: ${ROOT}`)
    expect(await texted(ui, /^Checkout: /)).toBe('Checkout: main at abcdef1')
    expect(await texted(ui, /^Code sharing: /)).toBe('Code sharing: on')
    expect(await texted(ui, /^Uncommitted changes: /)).toBe('Uncommitted changes: shared')
    expect(await texted(ui, /not in this repository/)).toBe(`${GUEST_MARK}: not in this repository.`)
    expect(await buttons(ui, 'code-', 'copy-')).toEqual([
      ['code-share', 'Stop'],
      ['code-uncommitted', 'Stop'],
      [`copy-allow:${GUEST2}`, 'Allow a full copy'],
    ])
    for (const b of await ui.findAll({ type: 'Button' })) expect(/^(Share|Check again)/.test(b.text)).toBe(false)
    // The guest in the repository has no row of its own.
    expect(await ui.find({ type: 'Text', text: /^Ana: / })).toBe(undefined)
    await ui.unmount()
    expect(grants(w)).toEqual([])
    nothingToModel(w)
  })

  test(`pane (${surface}): each switch is one press either way; turning on sends the key`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    let ui = await roomTab($, surface)
    await ui.press({ key: 'code-uncommitted' })
    expect(w.room().notice).toBe(UNCOMMITTED_OFF)
    ui = await redraw($, ui, surface)
    expect(await texted(ui, /^Uncommitted changes: /)).toBe('Uncommitted changes: not shared')
    expect(await buttons(ui, 'code-uncommitted')).toEqual([['code-uncommitted', 'Turn on']])
    await ui.press({ key: 'code-uncommitted' })
    expect(w.room().notice).toBe(UNCOMMITTED_ON)
    ui = await redraw($, ui, surface)
    await ui.press({ key: 'code-share' })
    expect(w.room().notice).toBe(CODE_OFF)
    ui = await redraw($, ui, surface)
    expect(await texted(ui, /^Code sharing: /)).toBe('Code sharing: off')
    // Off, there is nothing else to switch or allow.
    expect(await buttons(ui, 'code-', 'copy-')).toEqual([['code-share', 'Turn on']])
    expect(await texted(ui, /^! sharing/)).toBe(`! ${SHARED}`)
    await ui.press({ key: 'code-share' })
    expect(w.room().notice).toBe(CODE_ON)
    ui = await redraw($, ui, surface)
    expect(await texted(ui, /^! sharing/)).toBe(`! ${sharedText(CODE_STATE.grant)}`)
    await ui.unmount()
    expect(grants(w)).toEqual([{ uncommitted: false }, { uncommitted: true, grant_key: SHARE_KEY }, { commits: false }, { commits: true, grant_key: SHARE_KEY }])
  })

  test(`pane (${surface}): why uncommitted changes are not shared, until it clears by itself`, async ($, on) => {
    const refused = { ...CODE_STATE, grant: { commits: true, uncommitted: false }, uncommitted_reason: 'unmerged' }
    let open!: () => void
    const gate = new Promise<void>(res => (open = res))
    const w = world(on, { shareState: withCode(refused), gate, events: [{ n: 1, t: 'code', ...CODE_STATE }] })
    await codeShared($, w)
    let ui = await roomTab($, surface)
    expect(await texted(ui, /^Uncommitted changes: /)).toBe('Uncommitted changes: not shared')
    const why = await ui.find({ type: 'Text', text: /unmerged/ })
    expect([why?.text, why?.props.dimColor]).toEqual(["uncommitted changes can't be shared now: the index has unmerged files", true])
    w.d.state = HOSTING_CODE
    open()
    await w.clock.settle()
    ui = await redraw($, ui, surface)
    expect(await texted(ui, /^Uncommitted changes: /)).toBe('Uncommitted changes: shared')
    expect(await ui.find({ type: 'Text', text: /unmerged/ })).toBe(undefined)
    await ui.unmount()
    expect(grants(w)).toEqual([])
  })

  test(`pane (${surface}): Allow a full copy: the first press sends nothing and says what it gives; the second allows; Stop is one press`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    let ui = await roomTab($, surface)
    const allow = { key: `copy-allow:${GUEST2}` }
    await ui.press(allow)
    expect(copies(w)).toEqual([])
    expect(w.room().notice).toBe(copyPressText(GUEST_MARK))
    // A double press is no answer; its question stays.
    await ui.press(allow)
    expect(copies(w)).toEqual([])
    expect(w.room().notice).toBe(copyPressText(GUEST_MARK))
    await read(w)
    await ui.press(allow)
    expect(copies(w)).toEqual([{ identity: GUEST2, allow: true, grant_key: SHARE_KEY }])
    ui = await redraw($, ui, surface)
    expect(await texted(ui, /may take a full copy$/)).toBe(`${GUEST_MARK}: may take a full copy`)
    expect(await texted(ui, /^! a guest outside/)).toBe(`! ${COPY_EXPOSED}`)
    await ui.press({ key: `copy-stop:${GUEST2}` })
    expect(copies(w).at(-1)).toEqual({ identity: GUEST2, allow: false })
    ui = await redraw($, ui, surface)
    expect(await buttons(ui, 'copy-')).toEqual([[`copy-allow:${GUEST2}`, 'Allow a full copy']])
    expect(await texted(ui, /^! a guest outside/)).toBe(undefined)
    await ui.unmount()
    nothingToModel(w)
  })

  test(`pane (${surface}): a press elsewhere, or five minutes, ends the first press`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    const allow = { key: `copy-allow:${GUEST2}` }
    await ui.press(allow)
    await ui.press({ key: 'lock' })
    expect(w.room().notice).toBe(undefined)
    await read(w)
    await ui.press(allow)
    await w.clock.advance(5 * 60_000 + 1)
    await ui.press(allow)
    expect(copies(w)).toEqual([])
    await ui.unmount()
  })

  test(`pane (${surface}): a guest who asked is in the attention block on both tabs, with Allow and Refuse, and not in the Code section`, async ($, on) => {
    const asked = { n: 1, t: 'notice', text: 'a guest asked for a full copy of this repository', activity: 'copy_asked', identity: GUEST2 }
    const w = world(on, { shareState: HOSTING_CODE, events: [asked, { n: 2, t: 'code', ...CODE_STATE, guests: guestsAs('other', true).code.guests }] })
    await codeShared($, w)
    await w.clock.settle()
    w.d.state = guestsAs('other', true)
    for (const tab of ['chat', 'room'] as const) {
      const ui = await onTab($, surface, tab)
      expect(await texted(ui, /asked for a full copy$/)).toBe(`${GUEST_MARK} asked for a full copy`)
      expect(await buttons(ui, 'copy-')).toEqual([
        [`copy-allow:${GUEST2}`, 'Allow a full copy'],
        [`copy-refuse:${GUEST2}`, 'Refuse'],
      ])
      expect(await ui.find({ type: 'Text', text: /not in this repository\.$/ })).toBe(undefined)
      // Off the terminal the pane sits at its end: said again there.
      expect(await texted(ui, /^1 guest asked/)).toBe(surface === 'terminal' ? undefined : '1 guest asked for a full copy: answer at the top of the pane')
      await ui.unmount()
    }
    const ui = await chatTab($, surface)
    await ui.press({ key: `copy-refuse:${GUEST2}` })
    expect(copies(w)).toEqual([{ identity: GUEST2, allow: false }])
    expect(w.room().notice).toBe(COPY_DENIED)
    await ui.unmount()
  })

  test(`pane (${surface}): an allowed copy whose guest left keeps its Stop`, async ($, on) => {
    const w = world(on, { shareState: { ...guestsAs('copy'), members: HOSTING.members.slice(0, 2) } })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    expect(await texted(ui, /may take a full copy$/)).toBe('a guest who left: may take a full copy')
    expect(await buttons(ui, 'copy-')).toEqual([[`copy-stop:${GUEST2}`, 'Stop']])
    await ui.unmount()
  })

  for (const [what, shareState, line] of [
    ['all of it', HOSTING_CODE, 'admitting lets them read this conversation and, if they are in this repository, your code and uncommitted changes'],
    [
      'commits alone',
      withCode({ ...CODE_STATE, want: { code: true, uncommitted: false }, grant: { commits: true, uncommitted: false } }),
      'admitting lets them read this conversation and, if they are in this repository, your code',
    ],
    ['none', NARROWED, undefined],
  ] as const) {
    test(`pane (${surface}): a join request says what admitting gives while code is shared: ${what}`, async ($, on) => {
      const w = world(on, { shareState })
      await codeShared($, w)
      const ui = await $.ui.mount({ ...PANE, surface })
      expect(await texted(ui, /^admitting lets/)).toBe(line)
      await ui.unmount()
    })
  }

  test(`pane (${surface}): a refused turn-on shows the fixed sentence, never the daemon's message`, async ($, on) => {
    const w = world(on, { shareState: NARROWED, grantRefuse: 'open_room' })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    await ui.press({ key: 'code-share' })
    expect(w.room().notice).toBe('code sharing was not turned on: code sharing needs a room where you admit every guest')
    await ui.unmount()
  })

  test(`pane (${surface}): code unavailable: the reason and no switches`, async ($, on) => {
    const w = world(on, { shareState: withCode({ ...CODE_STATE, available: false, reason: 'shallow', root: null, grant: { commits: false, uncommitted: false } }) })
    await codeShared($, w)
    const ui = await roomTab($, surface)
    expect(await texted(ui, /^Code sharing is not available/)).toBe(
      "Code sharing is not available: the repository is a shallow clone, so its history can't be shared.",
    )
    expect(await buttons(ui, 'code-', 'copy-')).toEqual([])
    await ui.unmount()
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

test('a host feed `code` event that narrows corrects the standing line and updates the checkout and the guests', async ($, on) => {
  const NEW = '1234567aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
  const next = { ...CODE_STATE, grant: { commits: true, uncommitted: false }, uncommitted_reason: 'unmerged', head: NEW, branch: 'topic' }
  let open!: () => void
  const gate = new Promise<void>(res => (open = res))
  const w = world(on, { shareState: guestsAs('copy'), gate, events: [{ n: 1, t: 'code', ...next }] })
  await codeShared($, w)
  expect(w.room().exposure.map((x: any) => x.code)).toEqual(['shared', 'copy'])
  w.d.state = withCode(next)
  open()
  await w.clock.settle()
  expect(w.room().code.grant).toEqual({ commits: true, uncommitted: false })
  expect([w.room().code.head, w.room().code.branch, w.room().code.uncommittedReason]).toEqual([NEW, 'topic', 'unmerged'])
  expect(w.room().code.guests.map((g: any) => g.relation)).toEqual(['same', 'other'])
  expect(w.room().exposure).toEqual([{ code: 'shared', text: sharedText(next.grant), ts: 1 }])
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
  test(`${what}: no Code section, no copy line, no pending step or press outlives the room`, async ($, on) => {
    const bo = { peer: BO, identity: BO, kind: 'person', name: 'Bo', role: 'guest' }
    const both = withCode({ ...CODE_STATE, guests: [{ identity: GUEST2, relation: 'other', asked: false }, { identity: BO, relation: 'copy', asked: false }] })
    const w = world(on, { shareState: { ...both, members: [...HOSTING.members, bo] } })
    await codeShared($, w)
    expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
    const ui = await roomTab($, 'terminal')
    await ui.press({ key: `copy-allow:${GUEST2}` })
    await ui.unmount()
    await end($, w)
    const v = w.room()
    expect(v === null || v.code === undefined).toBe(true)
    for (const x of v?.exposure ?? []) expect(x.code).not.toBe('copy')
    expect(w.statuses.at(-1)).toBe(undefined)
    expect(await w.run($, 'code on')).toBe('not sharing')
    // The next room asks again.
    w.d.state = { role: 'none', state: 'idle', cursor: 0 }
    expect(await w.run($, 'share')).toContain(TICKET)
    await w.clock.settle()
    await read(w)
    expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
    await w.run($, 'code nothing')
    // And a single press only asks.
    const next = await roomTab($, 'terminal')
    await next.press({ key: `copy-allow:${GUEST2}` })
    await next.unmount()
    expect(copies(w)).toEqual([])
  })
}

test('the room ending under the pane: the Code section goes and no switch is left on', async ($, on) => {
  const w = world(on, { shareState: guestsAs('copy'), events: [{ n: 1, t: 'ended', reason: 'room_closed' }] })
  w.d.state = { role: 'host', state: 'ended', cursor: 1 }
  await codeShared($, w)
  await w.clock.settle()
  expect(w.room().state).toBe('ended')
  expect(w.room().code).toBe(undefined)
  expect(w.room().exposure).toEqual([])
  const ui = await roomTab($, 'terminal')
  expect(await ui.find({ type: 'Text', text: /^Folder: / })).toBe(undefined)
  expect(await buttons(ui, 'code-', 'copy-')).toEqual([])
  await ui.unmount()
})

test('a reload into a live room: code sharing goes off but never on (the share key lived in the earlier load only)', async ($, on) => {
  const keptRoom = {
    shape: 'room-9',
    value: {
      role: 'host',
      state: 'hosting',
      locked: false,
      members: [],
      requests: [],
      session: { status: 'idle' },
      exposure: [{ code: 'copy', text: COPY_EXPOSED, ts: 1 }],
      bin: '/opt/coroh',
      code: { available: true, root: ROOT, want: { code: true, uncommitted: false }, grant: { commits: true, uncommitted: false }, guests: [], activity: [] },
    },
  }
  const w = world(on, { kept: { 'coroh.room': keptRoom, 'coroh.link': { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 4, transport: 'stream' } } } })
  w.d.state = withCode({ ...CODE_STATE, want: { code: true, uncommitted: false }, grant: { commits: true, uncommitted: false } })
  w.d.grantKey = 'a'.repeat(64)
  await $.session.start(START)
  await w.clock.settle()
  expect(w.room().state).toBe('hosting')
  // Nothing is turned on, and no question is asked whose answer could do nothing.
  for (const args of ['code uncommitted on', 'code on', `code allow ${GUEST_MARK}`]) expect(await w.run($, args)).toBe(NO_KEY)
  const ui = await roomTab($, 'terminal')
  for (const key of ['code-uncommitted', `copy-allow:${GUEST2}`]) {
    await ui.press({ key })
    expect(w.room().notice).toBe(NO_KEY)
  }
  await ui.unmount()
  expect(grants(w)).toEqual([])
  expect(copies(w)).toEqual([])
  // Off and deny still work, with no key.
  expect(await w.run($, `code deny ${GUEST_MARK}`)).toBe(COPY_DENIED)
  expect(await w.run($, 'code off')).toBe(CODE_OFF)
  expect(grants(w)).toEqual([{ commits: false }])
  nothingToModel(w)
})

test('a turn-on or a copy the daemon refuses for its key answers NO_KEY, never the daemon\'s message', async ($, on) => {
  const w = world(on, { shareState: NARROWED })
  await codeShared($, w)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(COPY_ASK)
  // The daemon holds another key (as if another load had shared).
  w.d.grantKey = 'b'.repeat(64)
  await read(w)
  expect(await w.run($, `code allow ${GUEST_MARK}`)).toBe(NO_KEY)
  expect(await w.run($, 'code on')).toBe(NO_KEY)
  expect(w.room().code.grant).toEqual({ commits: false, uncommitted: false })
  expect(JSON.stringify(w.room())).not.toContain('MARKER-DAEMON-MESSAGE')
})

test('a reload into an ended room: the kept Code section goes', async ($, on) => {
  const keptRoom = {
    shape: 'room-9',
    value: {
      role: 'host',
      state: 'hosting',
      locked: false,
      members: [],
      requests: [],
      session: { status: 'idle' },
      exposure: [{ code: 'copy', text: COPY_EXPOSED, ts: 1 }],
      bin: '/opt/coroh',
      code: { available: true, root: ROOT, want: { code: true, uncommitted: false }, grant: { commits: true, uncommitted: false }, guests: [], activity: [] },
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
    shape: 'room-9',
    value: {
      role: 'host',
      state: 'hosting',
      locked: false,
      members: [],
      requests: [],
      session: { status: 'idle' },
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
  'admit', 'code', 'code-share', 'code-uncommitted', 'copy-allow:', 'copy-stop:', 'copy-refuse:', 'lock', 'kick:', 'reject:', 'fwd:',
  'port-stop:', 'port-open:', 'port-close:', 'port-copy-named:', 'port-copy-plain:', 'copy', 'copy-cd', 'copy-clone-cd', 'say', 'stop', 'leave',
  'offers-accept', 'offer-take:', 'offer-take-cancel', 'offer-drop:', 'offer-copy:', 'offer-allow', 'offer-withdraw:',
]

test('the tab keys are no consent key and share no consent key\'s family', () => {
  for (const key of ['tab:chat', 'tab:room']) {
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
      { code: 'unlocked', text: 'the room is unlocked: anyone with the ticket can ask to join again', ts: 2 },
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
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    const press = await roomTab($, surface)
    await press.press({ key: `copy-allow:${GUEST2}` })
    await press.unmount()
    const question = w.room().notice as string
    expect(question).toMatch(/^Press again to let /)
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
    for (const title of ['People', 'Invite', 'Details']) expect(t).toContain(title)
    // What tools answered is not shareable: no section and no switch for it.
    expect(t).not.toContain('Sharing')
    expect((await keysOf(ui)).filter(k => /tool|result/.test(k))).toEqual([])
    expect(t.some(x => x.includes('MARKER-TAB-C1'))).toBe(false)
    expect((await ui.find({ type: 'Input', key: 'say' }))?.key).toBe('say')
    expect((await ui.find({ type: 'Button', key: 'tab:chat' }))?.text).toBe('Chat')
    // The pressed tab is still there under its key: the control that held the focus did not vanish.
    expect((await ui.find({ type: 'Button', key: 'tab:room' }))?.text).toBe('• Room')
    // The view choice is the two enums and nothing else.
    expect(w.paneStored()).toEqual({ shape: 'pane-2', value: { tab: 'room' } })
    await ui.press({ key: 'tab:chat' })
    ui = await redraw($, ui, surface)
    expect((await texts(ui)).some(x => x.includes('MARKER-TAB-C1'))).toBe(true)
    await ui.unmount()
    expect(w.calls.length).toBe(calls)
    expect(w.answers.length).toBe(answers)
    expect(w.stateText().includes('MARKER-TAB-C1')).toBe(true)
    // The view choice holds no peer text.
    expect(w.paneStored()).toEqual({ shape: 'pane-2', value: { tab: 'chat' } })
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
        { code: 'copy', text: COPY_EXPOSED, ts: 3 },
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
      expect(t.includes('2 guests')).toBe(!short)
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
    const w = world(on, { shareState: withCode({ ...CODE_STATE, grant: { commits: true, uncommitted: false } }) })
    await codeShared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    const line = (await texts(ui))[1] ?? ''
    expect(line).toBe('2 guests · Code: on')
    expect((await ui.find({ type: 'Text', text: line }))?.props.dimColor).toBe(true)
    await ui.unmount()
    for (const x of ['MARKER', TICKET, 'Ana', 'Hana', 'Bo']) expect(line.includes(x)).toBe(false)
  })

  test(`notice (${surface}): a first press's notice is drawn above the tabs, not dim; the second press still allows`, async ($, on) => {
    const w = world(on, { shareState: HOSTING_CODE })
    await codeShared($, w)
    let ui = await roomTab($, surface)
    await ui.press({ key: `copy-allow:${GUEST2}` })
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
    await ui.press({ key: `copy-allow:${GUEST2}` })
    await ui.unmount()
    expect(copies(w)).toEqual([{ identity: GUEST2, allow: true, grant_key: SHARE_KEY }])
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

test('a guest asking for a full copy raises one fixed toast, opens the pane again and is counted in the status row', async ($, on) => {
  const code = (n: number, asked: boolean) => ({ n, t: 'code', ...CODE_STATE, guests: guestsAs('other', asked).code.guests })
  const w = world(on, { shareState: guestsAs('other', false), events: [code(1, false), code(2, true), code(3, true)] })
  await codeShared($, w)
  await w.clock.settle()
  expect(w.toasts).toEqual([COPY_TOAST])
  expect(COPY_TOAST).toBe('coroh: a guest asked for a full copy of this repository. Answer in the coroh pane.')
  // The share's own open, then the one the asking made (no focus asked).
  expect(w.opens).toEqual([
    { id: 'coroh', title: 'coroh' },
    { id: 'coroh', title: 'coroh' },
  ])
  expect(w.statuses.at(-1)).toContain(' · 1 copy asked')
  for (const s of w.statuses) expect((s ?? '').includes(GUEST_MARK)).toBe(false)
})

test('no toast for a copy asked for before the room\'s state was read', async ($, on) => {
  const w = world(on, { shareState: guestsAs('other', true), events: [{ n: 1, t: 'code', ...CODE_STATE, guests: guestsAs('other', true).code.guests }] })
  await codeShared($, w)
  await w.clock.settle()
  expect(w.toasts).toEqual([])
  expect(w.opens.length).toBe(1)
})

test('no toast for the requests a room already holds when it opens', async ($, on) => {
  const w = world(on, { events: [{ n: 1, t: 'requests', requests: [requestOf(BO, 'Bo')] }] })
  await shared($, w)
  await w.clock.settle()
  expect(w.toasts).toEqual([])
  expect(w.opens.length).toBe(1)
})

const exactlyText = (text: string) => new RegExp(`^${text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`)
