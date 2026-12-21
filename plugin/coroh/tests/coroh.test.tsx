import { expect, mock, test } from 'claude-code/testing'

import { NOT_INSTALLED, NOT_INSTALLED_NO_RELEASE, ensureDaemon, resolveBin } from '../hooks/daemon'
import { LineSplitter } from '../hooks/feed'
import { NO_RELEASE, install, isPlaceholder, release, useRelease } from '../hooks/install'
import type { Release } from '../hooks/install'
import { RELEASE } from '../hooks/release'
import { AS_NOT_APPLIED, AS_TOO_OLD, BAD_IDENTITY_NAME, IDENTITY_FAILED, NO_DEFAULT_IDENTITY, UNKNOWN_IDENTITY } from '../hooks/register'
import { S } from '../hooks/shared'

// Checkpoint G: the mod as a client of a stand-in daemon. Every hook here
// stands for the engine; `world` answers $.process, $.http, $.state, $.store,
// $.clock and the rest from memory and records what the mod asked for.

const CMD = {
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 100 },
} as const

const START = { cwd: '/work', surface: 'terminal', isInteractive: true } as const

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]

const DATA = '/data/coroh'

/**
 * A made-up release that looks real. The download tests run against it on
 * this file's own copy of install.ts (`useRelease`; a test imports its own
 * instance of a module, so the mod under test keeps the committed RELEASE).
 */
const FAKE: Release = {
  version: '9.8.7',
  baseUrl: 'https://releases.example.test/coroh/v9.8.7',
  sha256: {
    'aarch64-apple-darwin': 'a1'.repeat(32),
    'x86_64-apple-darwin': 'b2'.repeat(32),
    'x86_64-unknown-linux-musl': 'c3'.repeat(32),
    'aarch64-unknown-linux-musl': 'd4'.repeat(32),
  },
}
const FAKE_URL = `${FAKE.baseUrl}/coroh-aarch64-apple-darwin`
/** The placeholder as a build carries it before its first release. */
const PLACEHOLDER: Release = {
  version: '0.0.0-dev',
  baseUrl: 'https://coroh.invalid/releases/v0.0.0-dev',
  sha256: {
    'aarch64-apple-darwin': '00'.repeat(31) + '01',
    'x86_64-apple-darwin': '00'.repeat(31) + '02',
    'x86_64-unknown-linux-musl': '00'.repeat(31) + '03',
    'aarch64-unknown-linux-musl': '00'.repeat(31) + '04',
  },
}
const INSTALLED = `${DATA}/bin/coroh-${FAKE.version}`
const DIGEST = FAKE.sha256['aarch64-apple-darwin']
const SOCK = '/run/coroh/sess-1.sock'
const TOKEN = 'ab'.repeat(32)
const ANCHOR = '7f3e9c1a-0000-4000-8000-000000000001'

type Call = {
  path: string
  method: string
  headers: Record<string, string>
  socketPath: string | undefined
  timeoutMs: number | undefined
  body: any
}

type Reply = { status: number; body: unknown } | 'deny' | (() => Promise<{ status: number; body: unknown } | 'deny'>)

type WorldOpts = {
  env?: Record<string, string>
  store?: Record<string, unknown>
  installed?: boolean
  /** sha256 answer per path (absent: shasum fails). */
  digests?: Record<string, string>
  /** What `daemon start` prints (absent: a good line). */
  startLine?: string
  /** The daemon's /v1/state before anything. */
  state?: any
  /** $.state values a reload kept (raw, shape-wrapped). */
  kept?: Record<string, unknown>
  curlExit?: number
  /** What the downloaded file hashes to (absent: shasum fails on it). */
  partDigest?: string
  hello?: boolean
  /** What $.session.messages answers (absent: one row with ANCHOR). */
  messages?: unknown[]
  /** The hashing tools present, by absolute path (absent: macOS 14's /sbin/sha256sum and /usr/bin/shasum). */
  hashers?: string[]
}

const HOSTING = {
  role: 'host',
  state: 'hosting',
  me: 'aa11bb22',
  host: { name: 'Hana' },
  room: { ticket: 'TICKET-ABC', locked: false },
  members: [],
  requests: [],
  session: { status: 'idle', tool_results: false },
  exposure: [],
  cursor: 3,
  anchor: null,
}

function world(engineOn: On, opts: WorldOpts = {}) {
  const clock = mock.clock(engineOn)
  mock.env(engineOn, opts.env ?? {})
  mock.store(engineOn, opts.store ?? {})
  // Every stand-in below is kept by event name too, so `plain` can answer a
  // direct call into this file's own copy of a hooks module with the same ones.
  const handlers: Record<string, (...a: any[]) => any> = {}
  const on = ((event: string, ...rest: any[]) => {
    handlers[event] = rest.at(-1)
    return (engineOn as any)(event, ...rest)
  }) as unknown as On
  const calls: Call[] = []
  const runs: string[][] = []
  const runEnvs: (Record<string, string> | undefined)[] = []
  const spawns: string[][] = []
  const writes: { key: string; value: unknown }[] = []
  const opened: string[] = []
  const answers: string[] = []
  const kv = new Map<string, { value: unknown; version: number }>()
  for (const [k, v] of Object.entries(opts.kept ?? {})) kv.set(k, { value: v, version: 1 })
  const d = {
    state: opts.state ?? ({ role: null, state: 'idle', cursor: 0 } as any),
    hello: opts.hello ?? true,
    /** Bodies for GET /v1/feed?after (no wait), in order. */
    feed: [] as Reply[],
    /** Bodies for GET /v1/feed?…&wait, in order. */
    polls: [] as Reply[],
    /** Lines the spawned `bridge watch` prints, then it waits forever. */
    child: [] as string[],
    routes: {} as Record<string, (c: Call) => { status: number; body: unknown }>,
  }
  const installed = new Set<string>(opts.installed ? [INSTALLED] : [])
  const digests: Record<string, string> = { ...(opts.installed ? { [INSTALLED]: DIGEST } : {}), ...(opts.digests ?? {}) }

  on('command.register', (_, e) => ({ value: { command: e.name } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('session.end', (_, e) => ({ sessionId: e.sessionId }))
  on('session.id', () => ({ value: 'sess-1' }))
  on('session.messages', () => ({
    value: (opts.messages ?? [{ role: 'user', text: 'hi', toolUses: [], uuid: ANCHOR }]) as any,
  }))
  on('ui.open', (_, e) => {
    opened.push(e.id)
    return { value: { isPlaced: true } }
  })
  on('ui.close', () => ({ value: undefined }))
  const statuses: (string | undefined)[] = []
  on('ui.status', (_, e) => {
    statuses.push(e.text)
    return { value: undefined }
  })
  on('process.hookEnv', () => ({ value: { CLAUDE_PLUGIN_DATA: DATA } }))
  on('fs.exists', (_, e) => ({ value: installed.has(e.path) }))
  on('state.get', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const v = kv.get(k)
    return { value: { value: v?.value, version: v?.version ?? 0 } }
  })
  on('state.set', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const v = kv.get(k)
    const version = v?.version ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false as const, version } }
    kv.set(k, { value: e.value, version: version + 1 })
    writes.push({ key: k, value: e.value })
    return { value: { isSet: true as const, version: version + 1 } }
  })
  const ok = (stdout = '', exitCode = 0) => ({
    value: { exitCode, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } as any,
  })
  on('process.run', (_, e) => {
    const argv = [...e.argv]
    runs.push(argv)
    runEnvs.push(e.init?.env)
    const [cmd = '', a1, a2] = argv
    if (cmd === '/usr/bin/uname') return ok('Darwin arm64\n')
    if (/(^|\/)(shasum|sha256sum)$/.test(cmd)) {
      if (!(opts.hashers ?? ['/sbin/sha256sum', '/usr/bin/shasum']).includes(cmd)) return { deny: 'no such file' }
      const path = argv.at(-1) ?? ''
      const hex = digests[path]
      return hex ? ok(`${hex}  ${path}\n`) : ok('', 1)
    }
    if (a1 === 'daemon' && a2 === 'start') {
      return ok(opts.startLine ?? `${JSON.stringify({ socket: SOCK, token: TOKEN, pid: 42, version: release().version, api: 1 })}\n`)
    }
    if (a1 === 'daemon' && a2 === 'stop') {
      d.state = { role: null, state: 'idle', cursor: 0 }
      return ok('{"stopped":true}\n')
    }
    if (cmd === '/usr/bin/curl') {
      const exit = opts.curlExit ?? 0
      if (exit === 0) {
        const part = argv[argv.indexOf('-o') + 1] ?? ''
        installed.add(part)
        if (opts.partDigest) digests[part] = opts.partDigest
      }
      return ok('', exit)
    }
    if (cmd === '/bin/mv') {
      const [, , from = '', to = ''] = argv
      installed.delete(from)
      installed.add(to)
      digests[to] = digests[from] ?? ''
      return ok()
    }
    if (cmd === '/bin/rm') {
      installed.delete(argv.at(-1) ?? '')
      return ok()
    }
    return ok()
  })
  on('process.spawn', async function* (_, e) {
    spawns.push([...e.argv])
    for (const line of d.child) yield { stream: 'stdout' as const, text: `${line}\n` }
    await clock.sleep(10_000_000)
    return { value: { code: 0, signal: null } }
  })
  const reply = (status: number, body: unknown) => ({
    value: { status, ok: status >= 200 && status < 300, headers: {}, text: typeof body === 'string' ? body : JSON.stringify(body) },
  })
  on('http.fetch', async (_, e) => {
    const u = new URL(e.url)
    const init = e.init ?? {}
    const c: Call = {
      path: u.pathname + u.search,
      method: init.method ?? 'GET',
      headers: { ...(init.headers as Record<string, string>) },
      socketPath: init.socketPath,
      timeoutMs: init.timeoutMs,
      body: typeof init.body === 'string' ? JSON.parse(init.body) : undefined,
    }
    calls.push(c)
    if (c.headers['x-coroh-token'] !== TOKEN || c.socketPath !== SOCK) return reply(401, { error: { code: 'bad_token' } })
    const key = `${c.method} ${u.pathname}`
    const custom = d.routes[key]
    if (custom) {
      const r = custom(c)
      return reply(r.status, r.body)
    }
    const take = async (q: Reply[]) => {
      const next = q.shift()
      if (next === undefined || next === 'deny') return { deny: 'nothing more in this test' }
      const r = typeof next === 'function' ? await next() : next
      return r === 'deny' ? { deny: 'refused' } : reply(r.status, r.body)
    }
    switch (key) {
      case 'GET /v1/hello':
        return d.hello ? reply(200, { api: 1, role: d.state.role }) : { deny: 'gone' }
      case 'GET /v1/state':
        return reply(200, d.state)
      case 'POST /v1/share':
        d.state = { ...HOSTING }
        return reply(200, { ticket: 'TICKET-ABC' })
      case 'POST /v1/join':
        d.state = { role: 'guest', state: 'connecting', cursor: 1, members: [], requests: [], exposure: [], session: {} }
        return reply(200, {})
      case 'GET /v1/feed':
        return u.searchParams.has('wait') ? take(d.polls) : take(d.feed)
      case 'GET /v1/chat':
        return reply(200, { entries: [], last: 0 })
      case 'GET /v1/rows':
        return reply(200, { rows: [], last: 0 })
      default:
        return reply(200, {})
    }
  })
  const run = async ($: Engine, args: string) => {
    const out = await $.command.run({ command: 'coroh', args, ...CMD })
    expect(out.isTextDisplayOnly).toBe(true)
    expect(out.context).toBe(undefined)
    answers.push(out.text ?? '')
    return out.text ?? ''
  }
  const value = (key: string): any => (kv.get(`coroh.${key}`)?.value as any)?.value
  return { clock, d, calls, runs, runEnvs, spawns, writes, opened, answers, run, value, installed, statuses, handlers }
}

type W = ReturnType<typeof world>

const feedLines = (...events: object[]) => ({ status: 200, body: events.map(e => JSON.stringify(e)).join('\n') + '\n' })
const daemonRuns = (w: W) => w.runs.filter(r => r[1] === 'daemon').map(r => r[2])
const paths = (w: W, prefix: string) => w.calls.filter(c => c.path.startsWith(prefix)).map(c => c.path)
/** The stream opens (GET /v1/feed with no `wait`). */
const streams = (w: W) => paths(w, '/v1/feed').filter(p => !p.includes('wait'))

/** Share with COROH_BIN trusted. */
async function shared($: Engine, w: W) {
  await $.session.start(START)
  const text = await w.run($, 'share')
  expect(text).toContain('TICKET-ABC')
  await w.clock.settle()
}

const TRUSTED = { env: { COROH_BIN: '/opt/coroh' }, store: { trusted_bins: ['/opt/coroh'] } }

// ---- No-op while not sharing ------------------------------------------------

test('not sharing: no fetch, no process, no state write, from any hook', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  await $.session.state({ isBusy: false } as any).catch(() => undefined)
  await $.session.end({ reason: 'clear', sessionId: 'sess-1', resume: {} as any })
  for (const args of ['say hi', 'lock', 'unlock', 'stop', 'trust', '']) await w.run($, args)
  await w.clock.advance(60_000)
  expect(w.calls).toEqual([])
  expect(w.runs).toEqual([])
  expect(w.spawns).toEqual([])
  expect(w.writes).toEqual([])
  // No status row either.
  expect(w.statuses).toEqual([])
})

// ---- Binary resolution and trust ---------------------------------------------

test('resolution order: COROH_BIN over bin_path over the installed file', { options: { bin_path: '/opt/from-option' } }, async ($, on) => {
  const w = world(on, {
    env: { COROH_BIN: '/opt/from-env' },
    store: { trusted_bins: ['/opt/from-env', '/opt/from-option'] },
    installed: true,
  })
  await shared($, w)
  expect(w.runs.find(r => r[1] === 'daemon')?.[0]).toBe('/opt/from-env')
})

test('resolution order: bin_path when COROH_BIN is unset', { options: { bin_path: '/opt/from-option' } }, async ($, on) => {
  const w = world(on, { store: { trusted_bins: ['/opt/from-option'] }, installed: true })
  await shared($, w)
  expect(w.runs.find(r => r[1] === 'daemon')?.[0]).toBe('/opt/from-option')
})

/**
 * A `$` for a direct call into this file's own copy of a hooks module. The
 * test's own `$` has no `process`, `fs`, `http`, `env` or `store` (those are
 * a plugin's), so this one hands each call to the world's stand-in for that
 * event, as the engine would: `{ value }` is the answer, `{ deny }` a throw.
 * `env` and `store` answer from `vars` and `store` (empty: no override, nothing trusted).
 */
function plain(w: W, vars: Record<string, string> = {}, store: Record<string, unknown> = {}): any {
  const ask = async (event: string, e: unknown) => {
    const h = w.handlers[event]
    if (!h) throw new Error(`no stand-in for ${event}`)
    const r = await h(undefined, e)
    if (r && typeof r === 'object' && 'deny' in r) throw new Error(String(r.deny))
    return r?.value
  }
  return {
    env: { get: async (name: string) => vars[name] },
    store: {
      get: async (key: string) => store[key],
      set: async (key: string, v: unknown) => {
        store[key] = v
      },
    },
    process: {
      run: (argv: string[], init?: unknown) => ask('process.run', { argv, init }),
      hookEnv: () => ask('process.hookEnv', {}),
    },
    fs: { exists: (path: string) => ask('fs.exists', { path }) },
    http: { fetch: (url: string, init?: unknown) => ask('http.fetch', { url, init }) },
    session: { id: () => ask('session.id', {}) },
  }
}

/**
 * Run `body` with this file's own install.ts (and daemon.ts, which reads the
 * release through it) on `r`; the committed RELEASE and no pending consent
 * afterwards.
 */
async function withRelease<T>(r: Release, body: () => Promise<T>): Promise<T> {
  useRelease(r)
  S.pendingInstall = undefined
  try {
    return await body()
  } finally {
    useRelease(RELEASE)
    S.pendingInstall = undefined
  }
}

test('resolution order: the installed file, re-hashed before the daemon starts', async ($, on) => {
  const w = world(on, { installed: true })
  await withRelease(FAKE, async () => {
    const got = await resolveBin(plain(w))
    expect(got).toEqual({ bin: { path: INSTALLED, isOverride: false } })
    const hash = w.runs.findIndex(r => r[0] === '/sbin/sha256sum' && r.at(-1) === INSTALLED)
    expect(hash).toBeGreaterThan(-1)
    expect(daemonRuns(w)).toEqual([])
    if (!('bin' in got)) throw new Error('no bin')
    expect('ready' in (await ensureDaemon(plain(w), got.bin, 'share'))).toBe(true)
    const start = w.runs.findIndex(r => r[1] === 'daemon' && r[2] === 'start')
    expect(start).toBeGreaterThan(hash)
    expect(w.runs[start]).toEqual([INSTALLED, 'daemon', 'start', '--session', 'sess-1'])
  })
})

test('an installed file whose digest changed is not run', async ($, on) => {
  const w = world(on, { installed: true, digests: { [INSTALLED]: 'ff'.repeat(32) } })
  await withRelease(FAKE, async () => {
    const got = await resolveBin(plain(w))
    expect('answer' in got ? got.answer : '').toContain('does not match')
    expect(daemonRuns(w)).toEqual([])
  })
})

test('nothing installed and no override, with a release: the answer says how to install', async ($, on) => {
  const w = world(on)
  await withRelease(FAKE, async () => {
    expect(await resolveBin(plain(w))).toEqual({ answer: NOT_INSTALLED })
    expect(NOT_INSTALLED).toContain('/coroh install')
    expect(w.runs).toEqual([])
  })
})

test('nothing installed and no override, in this build: share answers as the committed release allows', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  expect(await w.run($, 'share')).toBe(isPlaceholder(RELEASE) ? NOT_INSTALLED_NO_RELEASE : NOT_INSTALLED)
  expect(w.runs).toEqual([])
})

test('an untrusted override runs nothing and names the path; trust then allows it', async ($, on) => {
  const w = world(on, { env: { COROH_BIN: '/home/me/bin/coroh' } })
  await $.session.start(START)
  const first = await w.run($, 'share')
  expect(first).toContain('/home/me/bin/coroh')
  expect(first).toContain('/coroh trust')
  expect(w.runs).toEqual([])
  expect(w.calls).toEqual([])
  expect(await w.run($, 'trust')).toContain('/home/me/bin/coroh')
  expect(w.runs).toEqual([])
  await w.run($, 'share')
  expect(w.runs[0]?.[0]).toBe('/home/me/bin/coroh')
})

test('a relative override is refused and runs nothing', async ($, on) => {
  const w = world(on, { env: { COROH_BIN: 'bin/coroh' }, store: { trusted_bins: ['bin/coroh'] } })
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain('absolute')
  expect(w.runs).toEqual([])
})

test('trust with nothing named trusts nothing', async ($, on) => {
  const w = world(on)
  await $.session.start(START)
  expect(await w.run($, 'trust')).toContain('nothing to trust')
  expect(w.writes).toEqual([])
})

// ---- Where a command came from -------------------------------------------------

const NOT_PERSON = [
  { kind: 'channel', server: 'slack' },
  { kind: 'peer' },
  { kind: 'peer-send-message' },
  { kind: 'scheduled-trigger' },
  { kind: 'task-notification' },
  { kind: 'projects-relay' },
  { kind: 'sdk' },
  { kind: 'unclassified' },
  { kind: 'plugin', name: 'other' },
] as const

for (const origin of NOT_PERSON) {
  test(`origin ${origin.kind}: trust, install, share, join and unlock do nothing`, async ($, on) => {
    const w = world(on, { env: { COROH_BIN: '/home/me/bin/coroh' }, partDigest: DIGEST })
    await $.session.start(START)
    // The person typed share: the override is named, waiting for /coroh trust.
    expect(await w.run($, 'share')).toContain('/coroh trust')
    const before = w.runs.length
    for (const args of ['trust', 'install', 'share', 'join TICKET-XYZ', 'unlock']) {
      const out = await $.command.run({ command: 'coroh', args, ...CMD, origin: origin as any })
      expect(out.isTextDisplayOnly).toBe(true)
      expect(out.context).toBe(undefined)
      expect(out.text).toBe('only you, typing it, can run that /coroh command; nothing was done')
    }
    expect(w.runs.slice(before)).toEqual([])
    expect(w.calls).toEqual([])
    expect(w.writes).toEqual([])
    expect(w.installed.has(INSTALLED)).toBe(false)
    // The trust was not spent: the person can still go ahead.
    expect(await w.run($, 'trust')).toContain('/home/me/bin/coroh')
  })
}

test('origin bridge (Remote Control): trust and share run as typed', async ($, on) => {
  const w = world(on, { env: { COROH_BIN: '/home/me/bin/coroh' } })
  await $.session.start(START)
  const bridge = (args: string) => $.command.run({ command: 'coroh', args, ...CMD, origin: { kind: 'bridge' } })
  expect((await bridge('share')).text).toContain('/coroh trust')
  expect((await bridge('trust')).text).toContain('trusted /home/me/bin/coroh')
  expect((await bridge('share')).text).toContain('TICKET-ABC')
})

test('lock and stop still run from any origin (they only narrow or end a room)', async ($, on) => {
  const w = world(on, TRUSTED)
  await shared($, w)
  const peer = (args: string) => $.command.run({ command: 'coroh', args, ...CMD, origin: { kind: 'peer' } })
  expect((await peer('lock')).text).toContain('locked')
  expect((await peer('stop')).text).toContain('stopped sharing')
})

// ---- Install ------------------------------------------------------------------
//
// The committed release.ts is the placeholder until the first release, so
// the mod under test refuses every download. The download path itself runs
// on this file's own copy of install.ts (`withRelease(FAKE, …)`, direct
// calls with the test's `$`), against the same stand-ins for uname, curl
// and the hashers.

const installArgv = (w: W) => w.runs.filter(r => r[0] !== '/usr/bin/uname')
/** The hashing tools tried before the one this machine has. */
const MISSING_HASHERS = ['/usr/bin/sha256sum', '/bin/sha256sum']
const HEX64 = /^[0-9a-f]{64}$/
const TARGET_NAMES = ['aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-musl', 'aarch64-unknown-linux-musl']

test('the committed RELEASE is well formed: a version, an https base URL, four 64-hex digests', async () => {
  expect(RELEASE.version).toMatch(/^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/)
  expect(RELEASE.baseUrl).toMatch(/^https:\/\/[A-Za-z0-9.-]+(:[0-9]+)?(\/[A-Za-z0-9._~%+-]+)*$/)
  expect(Object.keys(RELEASE.sha256).sort()).toEqual([...TARGET_NAMES].sort())
  for (const t of TARGET_NAMES) expect(RELEASE.sha256[t as keyof typeof RELEASE.sha256]).toMatch(HEX64)
  // This file's own copy starts on it, as the mod's does.
  expect(release()).toBe(RELEASE)
})

test('isPlaceholder: version 0.0.0-dev or a host under .invalid, and nothing else', async () => {
  expect(isPlaceholder(PLACEHOLDER)).toBe(true)
  expect(isPlaceholder(FAKE)).toBe(false)
  expect(isPlaceholder({ ...FAKE, version: '0.0.0-dev' })).toBe(true)
  for (const baseUrl of [
    'https://coroh.invalid/releases/v9.8.7',
    'https://Mirror.Coroh.INVALID/x',
    'https://coroh.invalid./x',
    'https://coroh.invalid:8443/x',
    'https://invalid/x',
    'http://releases.example.test/x',
    'not a url',
  ]) {
    expect(isPlaceholder({ ...FAKE, baseUrl })).toBe(true)
  }
  for (const baseUrl of ['https://notinvalid.example/x', 'https://example.invalidx/x', 'https://invalid.example.test/x']) {
    expect(isPlaceholder({ ...FAKE, baseUrl })).toBe(false)
  }
})

for (const [label, r] of [
  ['the placeholder', PLACEHOLDER],
  ['a release whose version is 0.0.0-dev', { ...FAKE, version: '0.0.0-dev' }],
  ['a release on a .invalid host', { ...FAKE, baseUrl: 'https://mirror.coroh.invalid/v9.8.7' }],
] as const) {
  test(`placeholder: ${label} refuses /coroh install, keeps no consent and runs nothing`, async ($, on) => {
    const w = world(on, { partDigest: DIGEST })
    await withRelease(r, async () => {
      expect(await install(plain(w))).toBe(NO_RELEASE)
      expect(S.pendingInstall).toBe(undefined)
      // A second still refuses: there was nothing to consent to.
      expect(await install(plain(w))).toBe(NO_RELEASE)
      expect(S.pendingInstall).toBe(undefined)
    })
    expect(w.runs).toEqual([])
    expect(w.calls).toEqual([])
    expect(w.installed.size).toBe(0)
  })
}

test('placeholder: a consent asked for a real release is dropped, so the next real ask starts over', async ($, on) => {
  const w = world(on, { partDigest: DIGEST })
  await withRelease(FAKE, async () => {
    expect(await install(plain(w))).toContain('/coroh install again')
    useRelease(PLACEHOLDER)
    expect(await install(plain(w))).toBe(NO_RELEASE)
    expect(S.pendingInstall).toBe(undefined)
    useRelease(FAKE)
    // Asks again: the consent did not survive the placeholder's answer.
    expect(await install(plain(w))).toContain('/coroh install again')
  })
  expect(w.runs.some(r => r[0] === '/usr/bin/curl')).toBe(false)
})

test('placeholder: resolution never looks for an installed file and names only COROH_BIN', async ($, on) => {
  // A file at the placeholder's path with the placeholder's own digest.
  const placeholderPath = `${DATA}/bin/coroh-${PLACEHOLDER.version}`
  const w = world(on, { digests: { [placeholderPath]: PLACEHOLDER.sha256['aarch64-apple-darwin'] } })
  w.installed.add(placeholderPath)
  await withRelease(PLACEHOLDER, async () => {
    expect(await resolveBin(plain(w))).toEqual({ answer: NOT_INSTALLED_NO_RELEASE })
  })
  expect(NOT_INSTALLED_NO_RELEASE).toContain('COROH_BIN')
  expect(NOT_INSTALLED_NO_RELEASE).not.toContain('/coroh install')
  expect(NOT_INSTALLED_NO_RELEASE).not.toContain('bin_path')
  expect(w.runs).toEqual([])
})

test('in this build: /coroh install answers as the committed release allows, typed twice', async ($, on) => {
  const w = world(on, { partDigest: DIGEST })
  await $.session.start(START)
  const first = await w.run($, 'install')
  const second = await w.run($, 'install')
  if (isPlaceholder(RELEASE)) {
    expect([first, second]).toEqual([NO_RELEASE, NO_RELEASE])
    expect(w.runs).toEqual([])
  } else {
    // After the first release: consent, then the download.
    expect(first).toContain('/coroh install again')
    expect(w.runs.some(r => r[0] === '/usr/bin/curl')).toBe(true)
  }
  expect(w.calls).toEqual([])
})

test('install: consent first, then the exact https-only download, hash, chmod, rename', async ($, on) => {
  const part = /^\/data\/coroh\/bin\/coroh-9\.8\.7\.[0-9a-f]{8}\.part$/
  const w = world(on, { partDigest: DIGEST })
  await withRelease(FAKE, async () => {
    const consent = await install(plain(w))
    expect(consent).toContain(FAKE_URL)
    expect(consent).toContain(DIGEST)
    expect(consent).toContain(INSTALLED)
    expect(consent).toContain('/coroh install again')
    expect(installArgv(w)).toEqual([])
    const out = await install(plain(w))
    expect(out).toBe(`installed coroh ${FAKE.version} at ${INSTALLED}`)
    const argv = installArgv(w)
    const [mk, ch, curl, miss1, miss2, sha, chmod, mv] = argv
    expect(mk).toEqual(['/bin/mkdir', '-p', `${DATA}/bin`])
    expect(ch).toEqual(['/bin/chmod', '700', `${DATA}/bin`])
    expect(curl?.slice(0, 10)).toEqual(['/usr/bin/curl', '-q', '--fail', '--location', '--proto', '=https', '--proto-redir', '=https', '--tlsv1.2', '-o'])
    expect(part.test(curl?.[10] ?? '')).toBe(true)
    expect(curl?.[11]).toBe(FAKE_URL)
    expect(curl?.length).toBe(12)
    expect([miss1, miss2]).toEqual(MISSING_HASHERS.map(t => [t, curl?.[10]]))
    expect(sha).toEqual(['/sbin/sha256sum', curl?.[10]])
    expect(chmod).toEqual(['/bin/chmod', '755', curl?.[10]])
    expect(mv).toEqual(['/bin/mv', '-f', curl?.[10], INSTALLED])
    expect(argv.length).toBe(8)
    expect(w.installed.has(INSTALLED)).toBe(true)
    // The installed file is hashed again before the daemon starts.
    const n = w.runs.length
    const got = await resolveBin(plain(w))
    if (!('bin' in got)) throw new Error(`no bin: ${JSON.stringify(got)}`)
    await ensureDaemon(plain(w), got.bin, 'share')
    const later = w.runs.slice(n)
    const hash = later.findIndex(r => r[0] === '/sbin/sha256sum' && r.at(-1) === INSTALLED)
    const start = later.findIndex(r => r[1] === 'daemon')
    expect(hash).toBeGreaterThan(-1)
    expect(start).toBeGreaterThan(hash)
  })
})

test('install: a download that does not match the pin is deleted and nothing is installed', async ($, on) => {
  const w = world(on)
  await withRelease(FAKE, async () => {
    await install(plain(w))
    const out = await install(plain(w))
    expect(out).toContain('does not match the pinned digest')
  })
  const curl = w.runs.find(r => r[0] === '/usr/bin/curl')
  const part = curl?.[10] ?? ''
  expect(part).toMatch(/\.part$/)
  expect(w.runs.at(-1)).toEqual(['/bin/rm', '-f', part])
  expect(w.runs.some(r => r[0] === '/bin/mv')).toBe(false)
  expect(w.runs.some(r => r[0] === '/bin/chmod' && r[1] === '755')).toBe(false)
  expect(w.installed.has(INSTALLED)).toBe(false)
  expect(w.installed.has(part)).toBe(false)
})

test('install: a failed curl removes the partial file', async ($, on) => {
  const w = world(on, { curlExit: 22 })
  await withRelease(FAKE, async () => {
    await install(plain(w))
    expect(await install(plain(w))).toContain('curl exit 22')
  })
  expect(w.runs.some(r => r[0] === '/usr/bin/curl')).toBe(true)
  expect(w.runs.at(-1)?.slice(0, 2)).toEqual(['/bin/rm', '-f'])
  expect(w.runs.some(r => /sha/.test(r[0] ?? ''))).toBe(false)
  expect(w.installed.has(INSTALLED)).toBe(false)
})

test('install: one /coroh install alone downloads nothing, and the consent is spent by a download', async ($, on) => {
  const w = world(on)
  await withRelease(FAKE, async () => {
    await install(plain(w))
    expect(w.runs.some(r => r[0] === '/usr/bin/curl')).toBe(false)
    await install(plain(w))
    expect(w.runs.filter(r => r[0] === '/usr/bin/curl').length).toBe(1)
    // A third asks again.
    expect(await install(plain(w))).toContain('/coroh install again')
    expect(w.runs.filter(r => r[0] === '/usr/bin/curl').length).toBe(1)
  })
})

test('install and the re-hash run every tool by absolute path, never a PATH lookup', async ($, on) => {
  const w = world(on, { partDigest: DIGEST })
  await withRelease(FAKE, async () => {
    await install(plain(w))
    await install(plain(w))
    const got = await resolveBin(plain(w))
    if (!('bin' in got)) throw new Error('no bin')
    await ensureDaemon(plain(w), got.bin, 'share')
  })
  expect(w.runs.some(r => /sha/.test(r[0] ?? ''))).toBe(true)
  expect(w.runs.some(r => r[0] === '/usr/bin/curl')).toBe(true)
  for (const r of w.runs) expect(r[0]?.startsWith('/')).toBe(true)
})

test('install: with no sha256sum, /usr/bin/shasum hashes with Perl\'s switches cleared', async ($, on) => {
  const w = world(on, { partDigest: DIGEST, hashers: ['/usr/bin/shasum'] })
  await withRelease(FAKE, async () => {
    await install(plain(w))
    expect(await install(plain(w))).toBe(`installed coroh ${FAKE.version} at ${INSTALLED}`)
  })
  const i = w.runs.findIndex(r => r[0] === '/usr/bin/shasum')
  const part = w.runs.find(r => r[0] === '/usr/bin/curl')?.[10]
  expect(w.runs[i]).toEqual(['/usr/bin/shasum', '-a', '256', part])
  expect(w.runEnvs[i]).toEqual({ PERL5OPT: '', PERL5LIB: '', PERLLIB: '' })
  expect(w.runs.slice(i - 3, i).map(r => r[0])).toEqual([...MISSING_HASHERS, '/sbin/sha256sum'])
})

test('install: a sha256sum found only on PATH is never asked', async ($, on) => {
  // Only bare names "exist": every absolute tool is missing, so nothing hashes and nothing installs.
  const w = world(on, { partDigest: DIGEST, hashers: ['sha256sum', 'shasum'] })
  await withRelease(FAKE, async () => {
    await install(plain(w))
    expect(await install(plain(w))).toContain('does not match the pinned digest')
  })
  expect(w.installed.has(INSTALLED)).toBe(false)
})

// ---- HTTP: token and socket ---------------------------------------------------

test('every request goes over the socket with the token', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, { t: 'reopen' }))
  await shared($, w)
  await w.run($, 'lock')
  await w.run($, 'unlock')
  await w.run($, 'stop')
  expect(w.calls.length).toBeGreaterThan(5)
  for (const c of w.calls) {
    expect(c.socketPath).toBe(SOCK)
    expect(c.headers['x-coroh-token']).toBe(TOKEN)
  }
  expect(w.calls.some(c => c.path === '/v1/lock' && c.body?.locked === true)).toBe(true)
  expect(w.calls.some(c => c.path === '/v1/lock' && c.body?.locked === false)).toBe(true)
})

test('a daemon of another api is refused', async ($, on) => {
  const w = world(on, {
    ...TRUSTED,
    startLine: JSON.stringify({ socket: SOCK, token: TOKEN, pid: 1, version: 'x', api: 2 }),
  })
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain('api 2')
  expect(w.calls).toEqual([])
})

// ---- ensureDaemon -------------------------------------------------------------

test('ensureDaemon idle: share posts the anchor and opens the pane', async ($, on) => {
  const w = world(on, TRUSTED)
  await shared($, w)
  const share = w.calls.find(c => c.path === '/v1/share')
  expect(share?.method).toBe('POST')
  const { grant_key: key, ...shareBody } = share?.body ?? {}
  expect(shareBody).toEqual({ anchor: ANCHOR })
  // The share's grant key: fresh, random, never in $.state.
  expect(key).toMatch(/^[0-9a-f]{64}$/)
  expect(JSON.stringify(w.value('link')) + JSON.stringify(w.value('room'))).not.toContain(key)
  expect(daemonRuns(w)).toEqual(['start'])
  expect(w.opened).toEqual(['coroh'])
  expect(w.value('link')).toEqual({ socket: SOCK, session: 'sess-1', cursor: 0, transport: 'stream' })
  expect(w.value('room')?.role).toBe('host')
})

test('share with no transcript row yet omits the anchor', async ($, on) => {
  const w = world(on, { ...TRUSTED, messages: [] })
  await shared($, w)
  expect(Object.keys(w.calls.find(c => c.path === '/v1/share')?.body ?? {})).toEqual(['grant_key'])
})

test('ensureDaemon ended: daemon stop, then start, then share', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { role: 'host', state: 'ended', cursor: 9 } })
  await shared($, w)
  expect(daemonRuns(w)).toEqual(['start', 'stop', 'start'])
  expect(w.calls.filter(c => c.path === '/v1/share').length).toBe(1)
})

test('ensureDaemon starting: refused, nothing posted', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { role: 'host', state: 'starting' } })
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain('already starting')
  expect(w.calls.some(c => c.method === 'POST')).toBe(false)
})

test('ensureDaemon hosting: share re-attaches (no second share); join is refused', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { ...HOSTING } })
  await $.session.start(START)
  expect(await w.run($, 'join TICKET-XYZ')).toContain('/coroh stop first')
  expect(w.calls.some(c => c.method === 'POST')).toBe(false)
  expect(await w.run($, 'share')).toContain('TICKET-ABC')
  expect(w.calls.some(c => c.path === '/v1/share')).toBe(false)
  expect(w.value('room')?.state).toBe('hosting')
})

test('ensureDaemon guest live: join re-attaches; share is refused', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { role: 'guest', state: 'joined', cursor: 4, members: [], requests: [], exposure: [] } })
  await $.session.start(START)
  expect(await w.run($, 'share')).toContain('guest')
  expect(w.calls.some(c => c.method === 'POST')).toBe(false)
  await w.run($, 'join TICKET-XYZ')
  expect(w.calls.some(c => c.path === '/v1/join')).toBe(false)
  expect(w.value('room')?.role).toBe('guest')
})

/** A POST /v1/join body without its join key, which must be this load's fresh 64-hex key (P4-11). */
function keyless(b: any): any {
  const { join_key, ...rest } = b ?? {}
  expect(/^[0-9a-f]{64}$/.test(join_key)).toBe(true)
  return rest
}

test('join posts the ticket and never echoes it', async ($, on) => {
  const w = world(on, TRUSTED)
  await $.session.start(START)
  const text = await w.run($, 'join TICKET-MARKER-J1')
  expect(keyless(w.calls.find(c => c.path === '/v1/join')?.body)).toEqual({ ticket: 'TICKET-MARKER-J1' })
  expect(text.includes('MARKER-J1')).toBe(false)
  expect(w.value('room')?.role).toBe('guest')
})

// ---- Which identity: --as ------------------------------------------------------

const IDENTITY_REFUSALS: [string, string][] = [
  ['unknown_identity', UNKNOWN_IDENTITY],
  ['no_identity', NO_DEFAULT_IDENTITY],
  ['identity_failed', IDENTITY_FAILED],
  ['bad_identity', BAD_IDENTITY_NAME],
]

const promptRow = (uuid: string, text: string) => ({
  door: 'prompt',
  origin: { kind: 'composer' },
  uuid,
  message: { type: 'user', role: 'user', content: [{ type: 'text', text }] },
})

for (const verb of ['share', 'join'] as const) {
  for (const [code, sentence] of IDENTITY_REFUSALS) {
    test(`${verb} --as refused by the daemon (${code}): the fixed sentence, no room, no pane, no capture`, async ($, on) => {
      const w = world(on, TRUSTED)
      w.d.routes[`POST /v1/${verb}`] = () => ({ status: 400, body: { error: { code, message: 'MARKER-DAEMON-MSG nobody-x1' } } })
      await $.session.start(START)
      const args = verb === 'share' ? 'share --as nobody-x1' : 'join TICKET-XYZ --as nobody-x1'
      const text = await w.run($, args)
      expect(text).toBe(sentence)
      expect(text.includes('nobody-x1')).toBe(false)
      expect(w.opened).toEqual([])
      expect(w.value('link') ?? null).toBe(null)
      expect(w.value('room') ?? null).toBe(null)
      // Capture is not running: a prompt row posts nothing.
      await $.session.append(promptRow('00000001-0000-4000-8000-000000000001', 'MARKER-AFTER-REFUSAL') as any)
      await w.clock.settle()
      expect(w.calls.some(c => c.path === '/v1/rows')).toBe(false)
      // Mode off.
      expect(await w.run($, 'lock')).toBe('not sharing')
    })
  }

  test(`${verb} --as against a daemon that does not know it: the room is closed and nothing is shared or joined`, async ($, on) => {
    const w = world(on, TRUSTED)
    await $.session.start(START)
    for (const [answerName, n] of [[undefined, 1], ['other', 2]] as const) {
      w.d.routes[`POST /v1/${verb}`] = () => {
        w.d.state = verb === 'share' ? { ...HOSTING } : { role: 'guest', state: 'connecting', cursor: 1, members: [], requests: [], exposure: [] }
        return { status: verb === 'share' ? 200 : 202, body: { ticket: 'TICKET-ABC', ...(answerName ? { identity_name: answerName } : {}) } }
      }
      const text = await w.run($, verb === 'share' ? 'share --as work' : 'join TICKET-XYZ --as work')
      expect(text).toBe(AS_TOO_OLD)
      expect(w.calls.filter(c => c.path === '/v1/stop').length).toBe(n)
      expect(w.opened).toEqual([])
      expect(w.value('link') ?? null).toBe(null)
      expect(await w.run($, 'lock')).toBe('not sharing')
      w.d.state = { role: null, state: 'idle', cursor: 0 }
    }
  })
}

test('share --as work: the body names it; the answer and the pane name the daemon\'s identity', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.routes['POST /v1/share'] = () => {
    w.d.state = { ...HOSTING, identity_name: 'work' }
    return { status: 200, body: { ticket: 'TICKET-ABC', identity_name: 'work' } }
  }
  await $.session.start(START)
  const text = await w.run($, 'share --as work')
  await w.clock.settle()
  const { grant_key: _k, ...body } = w.calls.find(c => c.path === '/v1/share')?.body ?? {}
  expect(body).toEqual({ anchor: ANCHOR, as: 'work' })
  expect(text).toContain('TICKET-ABC')
  expect(text.endsWith('\nYou are sharing as the coroh identity work.')).toBe(true)
  expect(w.value('room')?.identity).toBe('work')
  for (const surface of SURFACES) {
    const ui = await roomTab($, surface)
    const t: string[] = (await ui.findAll({ type: 'Text' })).map((x: any) => x.text)
    expect(t[t.indexOf('binary /opt/coroh') + 1]).toBe('identity work')
    await ui.unmount()
  }
})

test('plain share: the body has no as key', async ($, on) => {
  const w = world(on, TRUSTED)
  await shared($, w)
  expect('as' in (w.calls.find(c => c.path === '/v1/share')?.body ?? {})).toBe(false)
})

for (const args of ['join TICKET-J2 --as work', 'join --as work TICKET-J2', 'join TICKET-J2 --as=work']) {
  test(`${args}: the body carries the ticket intact and the identity; the answer names the daemon's identity`, async ($, on) => {
    const w = world(on, TRUSTED)
    w.d.routes['POST /v1/join'] = () => {
      w.d.state = { role: 'guest', state: 'connecting', identity_name: 'work', cursor: 1, members: [], requests: [], exposure: [] }
      return { status: 202, body: { state: 'connecting', identity_name: 'work' } }
    }
    await $.session.start(START)
    const text = await w.run($, args)
    const body = keyless(w.calls.find(c => c.path === '/v1/join')?.body)
    expect(body).toEqual({ ticket: 'TICKET-J2', as: 'work' })
    expect(text).toBe('asking to join as the coroh identity work: the coroh pane shows a pairing code to read to the host')
    expect(text.includes('TICKET-J2')).toBe(false)
    expect(w.value('room')?.identity).toBe('work')
  })
}

for (const bad of ['a b', 'x'.repeat(40), 'work\nmore', '.dot', 5]) {
  test(`a daemon identity name ${JSON.stringify(bad).slice(0, 20)} that is not a valid name is shown nowhere`, async ($, on) => {
    const w = world(on, TRUSTED)
    w.d.routes['POST /v1/share'] = () => {
      w.d.state = { ...HOSTING, identity_name: bad }
      return { status: 200, body: { ticket: 'TICKET-ABC', identity_name: bad } }
    }
    w.d.routes['POST /v1/join'] = () => {
      w.d.state = { role: 'guest', state: 'connecting', identity_name: bad, cursor: 1, members: [], requests: [], exposure: [] }
      return { status: 202, body: { state: 'connecting', identity_name: bad } }
    }
    await $.session.start(START)
    const shareText = await w.run($, 'share')
    await w.clock.settle()
    expect(shareText.includes('coroh identity')).toBe(false)
    expect(w.value('room')?.identity).toBe(undefined)
    const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
    const t: string[] = (await ui.findAll({ type: 'Text' })).map((x: any) => x.text)
    expect(t.some(x => x.startsWith('identity'))).toBe(false)
    await ui.unmount()
    await w.run($, 'stop')
    w.d.state = { role: null, state: 'idle', cursor: 0 }
    const joinText = await w.run($, 'join TICKET-XYZ')
    expect(joinText).toBe('asking to join: the coroh pane shows a pairing code to read to the host')
    expect(w.value('room')?.identity).toBe(undefined)
  })
}

test('attach with another --as: the answer says --as was not applied, then names the room\'s identity', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { ...HOSTING, identity_name: 'hana' } })
  await $.session.start(START)
  const text = await w.run($, 'share --as work')
  expect(text.startsWith(`${AS_NOT_APPLIED} `)).toBe(true)
  expect(text).toContain('TICKET-ABC')
  expect(text.endsWith('\nYou are sharing as the coroh identity hana.')).toBe(true)
  expect(w.calls.some(c => c.path === '/v1/share')).toBe(false)
  // The same name: no such sentence.
  expect((await w.run($, 'share --as hana')).startsWith(AS_NOT_APPLIED)).toBe(false)
})

test('attach as a guest with another --as: the answer says --as was not applied', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { role: 'guest', state: 'joined', identity_name: 'hana', cursor: 4, members: [], requests: [], exposure: [] } })
  await $.session.start(START)
  const text = await w.run($, 'join TICKET-XYZ --as work')
  expect(text.startsWith(`${AS_NOT_APPLIED} `)).toBe(true)
  expect(w.calls.some(c => c.path === '/v1/join')).toBe(false)
})

// ---- Feed -----------------------------------------------------------------------

test('line splitter: a line split across pieces, CRLF, blanks', () => {
  const s = new LineSplitter()
  expect(s.push('{"t":"op')).toEqual([])
  expect(s.pending()).toBe('{"t":"op')
  expect(s.push('en"}\n{"t":"hb"}\r\n\n{"n":1')).toEqual(['{"t":"open"}', '{"t":"hb"}'])
  expect(s.push(',"t":"chat"}\n')).toEqual(['{"n":1,"t":"chat"}'])
  expect(s.pending()).toBe('')
})

const chat = (n: number, seq: number, text: string) => ({
  n,
  t: 'chat',
  seq,
  ts: 1,
  who: 'Ana',
  from: 'cc33dd44',
  kind: 'human',
  text,
  verified: true,
})

test('feed: first attach is after=0; events land in state; reopen re-attaches from the cursor', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, chat(1, 1, 'one'), chat(2, 2, 'two'), { t: 'reopen' }))
  w.d.feed.push(feedLines({ t: 'open', cursor: 2 }, chat(3, 3, 'three')))
  await shared($, w)
  await w.clock.settle()
  expect(paths(w, '/v1/feed').slice(0, 2)).toEqual(['/v1/feed?after=0', '/v1/feed?after=2'])
  expect(w.value('chat').map((l: any) => l.text)).toEqual(['one', 'two', 'three'])
  expect(w.value('link')?.cursor).toBe(3)
  const stream = w.calls.find(c => c.path === '/v1/feed?after=0')
  expect(stream?.timeoutMs).toBe(540_000)
})

test('feed: an event at or below the cursor, or a chat seq already held, is applied once', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, chat(1, 1, 'one'), { t: 'reopen' }))
  // n=1 again (below the cursor), then a new n carrying a chat seq already held.
  w.d.feed.push(feedLines({ t: 'open', cursor: 1 }, chat(1, 1, 'one'), chat(2, 1, 'one again'), chat(3, 2, 'two')))
  await shared($, w)
  await w.clock.settle()
  expect(w.value('chat').map((l: any) => l.seq)).toEqual([1, 2])
})

test('feed: a dropped stream backs off 0.5 s, doubling to 5 s (hello silent: no switch)', async ($, on) => {
  const w = world(on, { ...TRUSTED, hello: false })
  await shared($, w)
  const count = () => paths(w, '/v1/feed').length
  expect(count()).toBe(1)
  await w.clock.advance(499)
  expect(count()).toBe(1)
  await w.clock.advance(1)
  expect(count()).toBe(2)
  await w.clock.advance(1000)
  expect(count()).toBe(3)
  await w.clock.advance(2000)
  expect(count()).toBe(4)
  await w.clock.advance(3999)
  expect(count()).toBe(4)
  await w.clock.advance(1)
  expect(count()).toBe(5)
  await w.clock.advance(4999)
  expect(count()).toBe(5)
  await w.clock.advance(1)
  expect(count()).toBe(6)
  await w.clock.advance(4999)
  expect(count()).toBe(6)
  await w.clock.advance(1)
  expect(count()).toBe(7)
  // Every failure asked /v1/hello, which never answered: still the stream.
  expect(paths(w, '/v1/hello').length).toBeGreaterThan(0)
  expect(paths(w, '/v1/feed?after=0&wait')).toEqual([])
  expect(w.spawns).toEqual([])
  expect(w.value('link')?.transport).toBe('stream')
})

test('feed: a stream refused at once three times while hello answers switches to long-poll', async ($, on) => {
  const w = world(on, TRUSTED)
  // No stream bodies: every stream is refused before it sends anything.
  w.d.polls.push({ status: 200, body: { events: [chat(1, 1, 'polled')], reset: false } })
  await shared($, w)
  expect(streams(w)).toEqual(['/v1/feed?after=0'])
  await w.clock.advance(500)
  expect(streams(w)).toEqual(['/v1/feed?after=0', '/v1/feed?after=0'])
  expect(paths(w, '/v1/feed?after=0&wait')).toEqual([])
  await w.clock.advance(1000)
  await w.clock.settle()
  // The third refusal, at 1.5 s: hello answers, so long-poll, at once.
  expect(streams(w).length).toBe(3)
  expect(paths(w, '/v1/feed?after=0&wait=25').length).toBe(1)
  expect(w.value('chat').map((l: any) => l.text)).toEqual(['polled'])
  expect(w.value('link')?.transport).toBe('poll')
})

test('feed: a stream answered at once with no open line switches to long-poll the same way', async ($, on) => {
  const w = world(on, TRUSTED)
  // A hook that hands back the whole body, events but no `open`.
  for (let i = 0; i < 3; i++) w.d.feed.push(feedLines({ t: 'hb' }))
  await shared($, w)
  await w.clock.advance(1500)
  await w.clock.settle()
  expect(streams(w).length).toBe(3)
  expect(paths(w, '/v1/feed?after=0&wait=25').length).toBe(1)
  expect(w.value('link')?.transport).toBe('poll')
})

test('feed: streams that opened and then dropped never count toward the switch', async ($, on) => {
  const w = world(on, TRUSTED)
  for (let i = 0; i < 5; i++) w.d.feed.push(feedLines({ t: 'open', cursor: 0 }))
  await shared($, w)
  // Opened-and-dropped streams at 0, 0.5, 1.5, 3.5 and 7.5 s.
  await w.clock.advance(7500)
  await w.clock.settle()
  expect(streams(w).length).toBe(5)
  expect(paths(w, '/v1/feed?after=0&wait')).toEqual([])
  expect(w.value('link')?.transport).toBe('stream')
})

test('feed: a stream that opens starts the count of unopened ones again', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push('deny', 'deny', feedLines({ t: 'open', cursor: 0 }))
  await shared($, w)
  // Refused at 0 and 0.5 s, opened (then dropped) at 1.5 s, refused at 3.5 s:
  // one unopened in a row, not three.
  await w.clock.advance(3500)
  await w.clock.settle()
  expect(streams(w).length).toBe(4)
  expect(paths(w, '/v1/feed?after=0&wait')).toEqual([])
  // Refused again at 7.5 s: 4 s of unopened streams, so long-poll.
  await w.clock.advance(4000)
  await w.clock.settle()
  expect(streams(w).length).toBe(5)
  expect(paths(w, '/v1/feed?after=0&wait').length).toBeGreaterThan(0)
})

test('feed: a stream held past 4 s while hello is silent stays on the stream', async ($, on) => {
  const w = world(on, { ...TRUSTED, hello: false })
  w.d.feed.push(async () => {
    await w.clock.sleep(60_000)
    return feedLines({ t: 'open', cursor: 0 })
  })
  await shared($, w)
  await w.clock.advance(10_000)
  await w.clock.settle()
  expect(paths(w, '/v1/hello').length).toBeGreaterThan(0)
  expect(paths(w, '/v1/feed?after=0&wait')).toEqual([])
  expect(streams(w)).toEqual(['/v1/feed?after=0'])
  expect(w.value('link')?.transport).toBe('stream')
})

test('feed: three long-poll failures while hello is silent keep polling with backoff, no child', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(async () => {
    await w.clock.sleep(60_000)
    return feedLines({ t: 'open', cursor: 0 })
  })
  await shared($, w)
  await w.clock.advance(4000)
  await w.clock.settle()
  // On long-poll now (hello answered); the first poll was refused.
  expect(w.value('link')?.transport).toBe('poll')
  const polls = () => paths(w, '/v1/feed?after=0&wait').length
  expect(polls()).toBe(1)
  w.d.hello = false
  await w.clock.advance(500)
  expect(polls()).toBe(2)
  await w.clock.advance(1000)
  await w.clock.settle()
  expect(polls()).toBe(3)
  expect(w.spawns).toEqual([])
  await w.clock.advance(1999)
  expect(polls()).toBe(3)
  await w.clock.advance(1)
  expect(polls()).toBe(4)
  await w.clock.advance(4000)
  await w.clock.settle()
  expect(polls()).toBe(5)
  expect(w.spawns).toEqual([])
  expect(w.value('link')?.transport).toBe('poll')
})

test('feed: reset recovers in order: state, chat until last, then re-attach at state.cursor', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, chat(1, 1, 'one'), { t: 'reset', cursor: 50 }))
  let page = 0
  w.d.routes['GET /v1/chat'] = () => {
    page++
    return page === 1
      ? { status: 200, body: { entries: [chat(0, 1, 'one'), chat(0, 2, 'two')], last: 3 } }
      : { status: 200, body: { entries: [chat(0, 3, 'three')], last: 3 } }
  }
  w.d.routes['GET /v1/state'] = () => ({ status: 200, body: { ...HOSTING, cursor: 50 } })
  w.d.feed.push(feedLines({ t: 'open', cursor: 50 }))
  await shared($, w)
  await w.clock.settle()
  const after = w.calls.map(c => c.path).slice(w.calls.findIndex(c => c.path === '/v1/feed?after=0') + 1)
  expect(after.slice(0, 4)).toEqual(['/v1/state', '/v1/chat?after=1', '/v1/chat?after=2', '/v1/feed?after=50'])
  expect(w.value('chat').map((l: any) => l.seq)).toEqual([1, 2, 3])
  expect(paths(w, '/v1/rows')).toEqual([])
})

test('feed: a guest reset also pages rows before re-attaching', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.routes['GET /v1/state'] = () => ({ status: 200, body: { role: 'guest', state: 'joined', cursor: 20, members: [], requests: [], exposure: [] } })
  w.d.routes['GET /v1/rows'] = () => ({ status: 200, body: { rows: [{ seq: 1, ts: 1, kind: 'prompt', text: 'p', truncated: false }], last: 1 } })
  w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, { t: 'reset', cursor: 20 }))
  w.d.feed.push(feedLines({ t: 'open', cursor: 20 }))
  await $.session.start(START)
  await w.run($, 'join TICKET-XYZ')
  await w.clock.settle()
  const after = w.calls.map(c => c.path).slice(w.calls.findIndex(c => c.path === '/v1/feed?after=0') + 1)
  expect(after.slice(0, 4)).toEqual(['/v1/state', '/v1/chat?after=0', '/v1/rows?after=0', '/v1/feed?after=20'])
  expect(w.value('rows').map((r: any) => r.seq)).toEqual([1])
})

test('feed: no open within 4 s while hello answers switches to long-poll', async ($, on) => {
  const w = world(on, TRUSTED)
  // The stream's body is held (a plugin that buffers it), never opening.
  w.d.feed.push(async () => {
    await w.clock.sleep(60_000)
    return feedLines({ t: 'open', cursor: 0 })
  })
  w.d.polls.push({ status: 200, body: { events: [chat(1, 1, 'polled')], reset: false } })
  await shared($, w)
  await w.clock.advance(3999)
  expect(paths(w, '/v1/feed?after=0&wait')).toEqual([])
  await w.clock.advance(1)
  await w.clock.settle()
  expect(paths(w, '/v1/hello').length).toBeGreaterThan(0)
  expect(paths(w, '/v1/feed?after=0&wait=25').length).toBe(1)
  expect(w.value('chat').map((l: any) => l.text)).toEqual(['polled'])
  expect(w.value('link')?.transport).toBe('poll')
})

test('feed: three long-poll failures while hello answers switch to bridge watch', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(async () => {
    await w.clock.sleep(60_000)
    return feedLines({ t: 'open', cursor: 0 })
  })
  w.d.child = [JSON.stringify(chat(1, 1, 'from child'))]
  await shared($, w)
  await w.clock.advance(4000)
  await w.clock.settle()
  expect(paths(w, '/v1/feed?after=0&wait').length).toBe(1)
  expect(w.spawns).toEqual([])
  await w.clock.advance(500)
  expect(paths(w, '/v1/feed?after=0&wait').length).toBe(2)
  expect(w.spawns).toEqual([])
  await w.clock.advance(1000)
  await w.clock.settle()
  expect(paths(w, '/v1/feed?after=0&wait').length).toBe(3)
  expect(w.spawns).toEqual([
    ['/opt/coroh', 'bridge', 'watch', '--socket', SOCK, '--token-file', '/run/coroh/sess-1.json', '--after', '0'],
  ])
  expect(w.value('chat').map((l: any) => l.text)).toEqual(['from child'])
  expect(w.value('link')?.transport).toBe('child')
})

test('feed: ended shows the reason, stops the loop, clears link, mode off', async ($, on) => {
  const w = world(on, TRUSTED)
  w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, chat(1, 1, 'bye'), { n: 2, t: 'ended', reason: 'host_stopped' }))
  await shared($, w)
  await w.clock.settle()
  expect(w.value('link')).toBe(null)
  expect(w.value('room')?.state).toBe('ended')
  expect(w.value('room')?.notice).toContain('host_stopped')
  const before = w.calls.length
  await w.clock.advance(60_000)
  expect(w.calls.length).toBe(before)
  // Mode off: lock answers as not sharing and posts nothing.
  expect(await w.run($, 'lock')).toBe('not sharing')
  expect(w.calls.length).toBe(before)
})

// ---- Pane ---------------------------------------------------------------------

const PANE = {
  plugin: 'coroh',
  component: 'Pane',
  requestId: 'coroh',
  props: {
    title: 'coroh',
    isFocused: false,
    bodyColumns: 60,
    placement: 'dock',
    scroll: { offset: 0, bodyRows: 30 },
    view: {},
  },
} as const

const SURFACES = ['terminal', 'desktop'] as const

/** The pane with its Room tab shown: the person's own press (unless it is shown already), then drawn again (this world's $.state does not redraw). */
async function roomTab($: Engine, surface: (typeof SURFACES)[number]) {
  const ui = await $.ui.mount({ ...PANE, surface })
  const button = await ui.find({ type: 'Button', key: 'tab:room' })
  if (!button || button.text.startsWith('• ')) return ui
  await ui.press({ key: 'tab:room' })
  await ui.unmount()
  return $.ui.mount({ ...PANE, surface })
}

for (const surface of SURFACES) {
  test(`pane (${surface}): the pairing code goes to /v1/admit exactly as typed, never into an answer`, async ($, on) => {
    const w = world(on, TRUSTED)
    w.d.routes['GET /v1/state'] = () => ({
      status: 200,
      body: { ...HOSTING, requests: [{ peer: 'ee55ff66', identity: 'ee55ff66', kind: 'person', name: 'Bo', known: false }] },
    })
    await shared($, w)
    const ui = await roomTab($, surface)
    expect((await ui.find({ type: 'Text', text: /waiting: Bo/ }))?.text).toContain('Bo')
    expect((await ui.find({ type: 'Text', text: /binary/ }))?.text).toBe('binary /opt/coroh')
    await ui.input({ key: 'admit', text: ' 48 39 21 MARKER-A1 ' })
    const admit = w.calls.filter(c => c.path === '/v1/admit')
    expect(admit.length).toBe(1)
    expect(admit[0]?.method).toBe('POST')
    expect(admit[0]?.body).toEqual({ code: ' 48 39 21 MARKER-A1 ' })
    await ui.unmount()
    for (const args of ['lock', 'unlock', 'say MARKER-A1', 'trust', 'nonsense']) await w.run($, args)
    expect(w.answers.some(a => a.includes('MARKER-A1'))).toBe(false)
  })

  test(`pane (${surface}): chat goes to /v1/say exactly as typed, never into an answer`, async ($, on) => {
    const w = world(on, TRUSTED)
    w.d.feed.push(feedLines({ t: 'open', cursor: 0 }, chat(1, 1, 'hello from Ana')))
    await shared($, w)
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /hello from Ana/ }))?.text).toBe('Ana: hello from Ana')
    await ui.input({ key: 'say', text: '  hi <b>all</b> MARKER-S1 ' })
    const say = w.calls.filter(c => c.path === '/v1/say')
    expect(say.length).toBe(1)
    expect(say[0]?.body).toEqual({ text: '  hi <b>all</b> MARKER-S1 ' })
    await ui.unmount()
    for (const args of ['lock', 'say MARKER-S1', 'stop']) await w.run($, args)
    expect(w.answers.some(a => a.includes('MARKER-S1'))).toBe(false)
  })

  test(`pane (${surface}): exposure is restored from /v1/state`, async ($, on) => {
    const w = world(on, {
      ...TRUSTED,
      state: { ...HOSTING, exposure: [{ code: 'tool_results_on', text: 'Tool results are shared', ts: 5 }] },
    })
    await $.session.start(START)
    await w.run($, 'share')
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /Tool results are shared/ }))?.text).toBe('! Tool results are shared')
    await ui.unmount()
  })

  test(`pane (${surface}): a guest sees the pairing code while pending`, async ($, on) => {
    const w = world(on, TRUSTED)
    w.d.routes['GET /v1/state'] = () => ({
      status: 200,
      body: { role: 'guest', state: 'pending', cursor: 1, members: [], requests: [], exposure: [], join: { code: '613 207', host_name: 'Hana' } },
    })
    await $.session.start(START)
    await w.run($, 'join TICKET-XYZ')
    await w.clock.settle()
    const ui = await $.ui.mount({ ...PANE, surface })
    expect((await ui.find({ type: 'Text', text: /pairing code 613 207/ }))?.text).toContain('read this code to the host')
    expect(await ui.find({ type: 'Input', key: 'admit' })).toBe(undefined)
    await ui.unmount()
  })
}

// ---- Reload recovery ----------------------------------------------------------

const KEPT_LINK = { shape: 'link-1', value: { socket: SOCK, session: 'sess-1', cursor: 7, transport: 'stream' } }
const KEPT_ROOM = (role: string) => ({
  shape: 'room-5',
  value: { role, state: 'hosting', locked: false, members: [], requests: [], session: { status: 'idle', tool_results: false }, exposure: [], bin: '/opt/coroh' },
})

test('reload while hosting: daemon start again, state read, feed resumes at the kept cursor', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { ...HOSTING, cursor: 9 }, kept: { 'coroh.link': KEPT_LINK, 'coroh.room': KEPT_ROOM('host') } })
  await $.session.start(START)
  await w.clock.settle()
  expect(daemonRuns(w)).toEqual(['start'])
  expect(paths(w, '/v1/feed')[0]).toBe('/v1/feed?after=7')
  expect(w.value('link')?.session).toBe('sess-1')
  // Host mode is back: lock posts.
  await w.run($, 'lock')
  expect(w.calls.some(c => c.path === '/v1/lock')).toBe(true)
})

test('reload after the room ended: daemon stop, link cleared, mode off', async ($, on) => {
  const w = world(on, { ...TRUSTED, state: { role: 'host', state: 'ended' }, kept: { 'coroh.link': KEPT_LINK, 'coroh.room': KEPT_ROOM('host') } })
  await $.session.start(START)
  await w.clock.settle()
  expect(daemonRuns(w)).toEqual(['start', 'stop'])
  expect(w.value('link')).toBe(null)
  expect(paths(w, '/v1/feed')).toEqual([])
  expect(await w.run($, 'lock')).toBe('not sharing')
})

// A reload re-resolves the binary with no one watching: an override that is
// not trusted (say a project's `env` changed while the room was live) drops
// the room, and no answer names its path, so `/coroh trust` must not trust it.
test('reload with an untrusted override: nothing runs, and /coroh trust trusts nothing (no answer named the path)', async ($, on) => {
  const w = world(on, { env: { COROH_BIN: '/home/me/bin/other' }, kept: { 'coroh.link': KEPT_LINK, 'coroh.room': KEPT_ROOM('host') } })
  await $.session.start(START)
  await w.clock.settle()
  expect(w.runs).toEqual([])
  expect(w.value('link')).toBe(null)
  const answer = await w.run($, 'trust')
  expect(answer).toContain('nothing to trust')
  expect(answer).not.toContain('/home/me/bin/other')
  // Still untrusted: typed by the person, share names the path and runs
  // nothing; only then does trust take it.
  const named = await w.run($, 'share')
  expect(named).toContain('/home/me/bin/other')
  expect(named).toContain('/coroh trust')
  expect(w.runs).toEqual([])
  expect(await w.run($, 'trust')).toContain('trusted /home/me/bin/other')
})

test('reload with an idle daemon: same as ended', async ($, on) => {
  const w = world(on, { ...TRUSTED, kept: { 'coroh.link': KEPT_LINK, 'coroh.room': KEPT_ROOM('guest') } })
  await $.session.start(START)
  await w.clock.settle()
  expect(daemonRuns(w)).toEqual(['start', 'stop'])
  expect(w.value('link')).toBe(null)
})

// ---- session.end ----------------------------------------------------------------

for (const reason of ['clear', 'resume', 'logout', 'prompt_input_exit'] as const) {
  test(`session.end ${reason}: one POST /v1/stop with an 800 ms timeout`, async ($, on) => {
    const w = world(on, TRUSTED)
    await shared($, w)
    await $.session.end({ reason, sessionId: 'sess-1', resume: {} as any })
    const stops = w.calls.filter(c => c.path === '/v1/stop')
    expect(stops.length).toBe(1)
    expect(stops[0]?.method).toBe('POST')
    expect(stops[0]?.timeoutMs).toBe(800)
    expect(w.value('link')).toBe(null)
  })
}

for (const reason of ['unload', 'other'] as const) {
  test(`session.end ${reason}: nothing sent, link kept`, async ($, on) => {
    const w = world(on, TRUSTED)
    await shared($, w)
    const before = w.calls.filter(c => c.method === 'POST').length
    await $.session.end({ reason, sessionId: 'sess-1', resume: {} as any })
    expect(w.calls.filter(c => c.method === 'POST').length).toBe(before)
    expect(w.calls.some(c => c.path === '/v1/stop')).toBe(false)
    expect(w.value('link')?.socket).toBe(SOCK)
  })
}
