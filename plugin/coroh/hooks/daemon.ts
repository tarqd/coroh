// The binary, the daemon's start and stop, and the HTTP client.
//
// Binary resolution: $.env.get('COROH_BIN'), then the `bin_path` option, then
// the installed file `${CLAUDE_PLUGIN_DATA}/bin/coroh-<release().version>`
// (none while the release is the placeholder: then only COROH_BIN is named).
// An override must be absolute and runs only once trusted (`/coroh trust`,
// remembered in $.store under `trusted_bins`): a project's settings can set
// both, so a path is never run on sight. An installed file is hashed again
// before each start.
//
// `$.process.run` sets `env` over the host process's own environment (the
// type's doc), so COROH_RUNTIME_DIR, COROH_CONFIG_DIR and COROH_LOG set on
// Claude Code reach the daemon with no `env` here.
//
// Every request goes over the daemon's socket (`socketPath`) with its token
// (`x-coroh-token`). The daemon is single-use: decide on /v1/state's
// `state`, never /v1/hello's `role`, and on `ended` run `daemon stop` then
// `daemon start` before a new share or join.

import { installPaths, isPlaceholder, release, verifyInstalled } from './install'
import { S } from './shared'
import type { $T, Conn } from './shared'

export type Bin = { path: string; isOverride: boolean }

export const NOT_INSTALLED = 'coroh is not installed: type /coroh install (or set COROH_BIN to a coroh binary)'
/** The same while the release is the placeholder: there is nothing to install. */
export const NOT_INSTALLED_NO_RELEASE = 'coroh is not installed: set COROH_BIN to a coroh binary'

async function trustedBins($: $T): Promise<string[]> {
  const v = await $.store.get('trusted_bins')
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []
}

/**
 * `/coroh trust`: trust the override path the last answer named. Only a
 * command answer arms it (`named` in register.tsx): resolveBin itself never
 * does, so a resolution no one saw (a reload's re-attach) arms nothing.
 */
export async function trust($: $T): Promise<string> {
  const path = S.pendingTrust
  if (!path) return 'nothing to trust: /coroh share or /coroh join names the binary first'
  const list = await trustedBins($)
  if (!list.includes(path)) await $.store.set('trusted_bins', [...list, path])
  S.pendingTrust = undefined
  return `trusted ${path}: /coroh share and /coroh join will run it`
}

/**
 * Which binary to run, or the answer that says why none runs. An override
 * that is not trusted yet comes back as `untrusted`, the path the answer
 * names; whoever shows that answer to the person arms `/coroh trust` with it.
 */
export async function resolveBin($: $T): Promise<{ bin: Bin } | { answer: string; untrusted?: string }> {
  const fromEnv = (await $.env.get('COROH_BIN')) ?? ''
  const fromOption = S.options.bin_path
  const [path, source] = fromEnv ? [fromEnv, 'COROH_BIN'] : fromOption ? [fromOption, 'the bin_path option'] : ['', '']
  if (path) {
    if (!path.startsWith('/')) return { answer: `${source} must be an absolute path; nothing was run` }
    if (!(await trustedBins($)).includes(path)) {
      return {
        answer:
          `coroh would run ${path} (set by ${source}), which is not trusted yet, so nothing was run. ` +
          'If you put that binary there, type /coroh trust to allow it.',
        untrusted: path,
      }
    }
    return { bin: { path, isOverride: true } }
  }
  // The placeholder has no binary that could have been installed.
  if (isPlaceholder(release())) return { answer: NOT_INSTALLED_NO_RELEASE }
  let dest: string
  try {
    dest = (await installPaths($)).dest
  } catch {
    return { answer: 'coroh could not find its data folder; nothing was run' }
  }
  if (!(await $.fs.exists(dest))) return { answer: NOT_INSTALLED }
  const v = await verifyInstalled($, dest)
  if (!v.ok) return { answer: v.answer }
  return { bin: { path: dest, isOverride: false } }
}

/** The last line of a child's stderr, short: the local binary's own words. */
function tail(text: string): string {
  const last = text.trim().split('\n').pop()?.trim() ?? ''
  return last ? `: ${last.slice(0, 300)}` : ''
}

/** `coroh daemon start --session <id>`: how to reach it, or why not. */
export async function daemonStart($: $T, bin: Bin): Promise<{ conn: Conn } | { answer: string }> {
  const sid = await $.session.id()
  let r
  try {
    r = await $.process.run([bin.path, 'daemon', 'start', '--session', sid], { timeoutMs: 20_000 })
  } catch {
    return { answer: `coroh daemon start could not run ${bin.path}` }
  }
  if (r.exitCode !== 0) return { answer: `coroh daemon start failed (exit ${r.exitCode})${tail(r.stderr)}` }
  let v: Record<string, unknown>
  try {
    v = JSON.parse(r.stdout.trim().split('\n').pop() ?? '') as Record<string, unknown>
  } catch {
    return { answer: 'coroh daemon start printed no daemon address' }
  }
  const { socket, token, pid, version, api } = v
  if (typeof socket !== 'string' || !socket.startsWith('/') || typeof token !== 'string' || !/^[0-9a-f]{64}$/.test(token)) {
    return { answer: 'coroh daemon start printed no daemon address' }
  }
  if (api !== 1) return { answer: `this coroh daemon speaks HTTP api ${String(api)}; the mod needs api 1` }
  return {
    conn: { socket, token, pid: typeof pid === 'number' ? pid : 0, version: String(version ?? ''), api: 1 },
  }
}

/** `coroh daemon stop --session <id>` (waits for the daemon to exit). */
export async function daemonStop($: $T, bin: Bin): Promise<void> {
  const sid = await $.session.id()
  try {
    await $.process.run([bin.path, 'daemon', 'stop', '--session', sid], { timeoutMs: 20_000 })
  } catch {
    // Best effort: a stuck daemon ends on its lease.
  }
}

export type Reply = { status: number; ok: boolean; json: any }

/** One request to the daemon: always its socket, always its token. */
export async function call(
  $: $T,
  conn: Conn,
  method: 'GET' | 'POST',
  path: string,
  body?: unknown,
  timeoutMs = 10_000,
): Promise<Reply> {
  const headers: Record<string, string> = { 'x-coroh-token': conn.token }
  if (body !== undefined) headers['content-type'] = 'application/json'
  const r = await $.http.fetch(`http://coroh${path}`, {
    method,
    headers,
    ...(body !== undefined ? { body: JSON.stringify(body) } : {}),
    socketPath: conn.socket,
    timeoutMs,
  })
  let json: any = null
  try {
    json = JSON.parse(r.text)
  } catch {
    // Not JSON: status alone.
  }
  return { status: r.status, ok: r.ok, json }
}

/** The daemon's error code (a fixed word), or the status. */
export function errorCode(r: Reply): string {
  const code = r.json?.error?.code
  return typeof code === 'string' && /^[a-z_]{1,40}$/.test(code) ? code : `http ${r.status}`
}

/**
 * The repository a share or join names to its daemon (DESIGN.md §10 "Code
 * sharing"): `repo_root` is the engine's own repository for the session
 * (`$.session.repo()`, the main checkout's root), `work_tree` the working
 * copy the session is in (`$.vcs.detect`), sent only when it differs (a
 * linked worktree). Both absolute, else left out. The daemon opens exactly
 * `repo_root` and takes `work_tree` only when it is one of that
 * repository's own worktrees, so these select and never widen.
 */
export async function repoFolders($: $T): Promise<{ repo_root?: string; work_tree?: string }> {
  let root: string | undefined
  try {
    const repo = await $.session.repo()
    if (typeof repo?.root === 'string' && repo.root.startsWith('/')) root = repo.root
  } catch {
    root = undefined
  }
  if (!root) return {}
  let tree: string | undefined
  try {
    const copy = await $.vcs.detect({ path: '.' })
    if (typeof copy?.root === 'string' && copy.root.startsWith('/')) tree = copy.root
  } catch {
    tree = undefined
  }
  return tree && tree !== root ? { repo_root: root, work_tree: tree } : { repo_root: root }
}

/**
 * The repository a join names to its daemon, for `code_fetch` (DESIGN.md
 * §10 "Code sharing, guest side"): `repo_root` is the engine's own
 * repository for the session (`$.session.repo()`, the main checkout's root),
 * absolute, else left out. Nothing else names it: never a path from the
 * room, the ticket or the host.
 */
export async function guestRepo($: $T): Promise<{ repo_root?: string }> {
  try {
    const repo = await $.session.repo()
    return typeof repo?.root === 'string' && repo.root.startsWith('/') ? { repo_root: repo.root } : {}
  } catch {
    return {}
  }
}

/** `GET /v1/state`, or undefined when the daemon does not answer. */
export async function readState($: $T, conn: Conn): Promise<any> {
  try {
    const r = await call($, conn, 'GET', '/v1/state')
    return r.ok ? r.json : undefined
  } catch {
    return undefined
  }
}

/** Whether `GET /v1/hello` answers (the daemon is there and the token good). */
export async function helloOk($: $T, conn: Conn): Promise<boolean> {
  try {
    return (await call($, conn, 'GET', '/v1/hello', undefined, 3000)).ok
  } catch {
    return false
  }
}

const GUEST_LIVE = ['connecting', 'pending', 'need_code', 'joined']

export type Ensured =
  | { ready: Conn }
  | { attach: 'host' | 'guest'; conn: Conn; state: any }
  | { answer: string }

/**
 * Before a share or a join: a daemon that holds no room, or the live room
 * this session already has. Decided on /v1/state's `state` (plan §4,
 * "Daemon handling (single-use)").
 */
export async function ensureDaemon($: $T, bin: Bin, verb: 'share' | 'join'): Promise<Ensured> {
  let started = await daemonStart($, bin)
  if ('answer' in started) return started
  let st = await readState($, started.conn)
  if (!st) return { answer: 'the coroh daemon did not answer' }
  // A downloaded daemon of another version is replaced while it holds no room.
  const stale = !bin.isOverride && started.conn.version !== release().version
  if (st.state === 'ended' || (stale && st.state === 'idle')) {
    await daemonStop($, bin)
    started = await daemonStart($, bin)
    if ('answer' in started) return started
    st = await readState($, started.conn)
    if (st?.state !== 'idle') return { answer: 'the last room is still closing; try again in a moment' }
  }
  const conn = started.conn
  if (stale && st.state !== 'idle') {
    return { answer: 'an older coroh daemon runs a room in this session: /coroh stop first' }
  }
  switch (st.state) {
    case 'idle':
      return { ready: conn }
    case 'starting':
      return { answer: 'a share is already starting' }
    case 'hosting':
      return verb === 'share' ? { attach: 'host', conn, state: st } : { answer: 'this session is sharing: /coroh stop first' }
    default:
      if (GUEST_LIVE.includes(st.state)) {
        return verb === 'join'
          ? { attach: 'guest', conn, state: st }
          : { answer: 'this session is a guest in a room: /coroh stop first' }
      }
      return { answer: 'the coroh daemon is in a state this mod does not know' }
  }
}
