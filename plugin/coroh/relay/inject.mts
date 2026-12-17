#!/usr/bin/env node
// coroh inject sidecar: delivers an `@claude` line into a Claude Code session
// through its cross-session inbox socket (NOT the mod's session.append), so the
// receiver frames it with its native untrusted-peer wrapper.
//
// The mod spawns this with `$.process.run(['node', '<root>/relay/inject.mts'],
// { stdin })`. Protocol (see ../types/index.d.ts): newline-delimited JSON on
// stdin, one `{"t":"result",...}` line per request on stdout. Requests:
//
//   {"t":"inject","id":"…","target":{"sessionId":"…"}|{"pid":123},"from":"host","role"?:"host"|"guest","text":"…"}
//   {"t":"chat",...}   acknowledged only (no daemon yet)
//
// Per inject it: finds the target in ~/.claude/sessions/<pid>.json
// (`messagingSocketPath`, `sessionId`; when one sessionId is live in several
// processes, the one that is this sidecar's parent or ancestor, else an error),
// sanitizes the name and text into one line labeled
// `[coroh] host "<name>": <text>` (the Rust room's format), reads `peerToken` from
// ~/.claude/sessions/<pid>.<sha256(lowercase(socketPath))>.key, connects to the
// unix socket, writes the auth line and the nested user message in one write,
// ends the connection and reports. Nothing is read back. No `from-mode` field
// is ever written. The token never leaves this process (not on stdout/stderr).
//
// Env: COROH_SESSIONS_DIR overrides ~/.claude/sessions (tests).
// Node 22.18+ (types stripped on load). Linux and macOS.

import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { createHash } from 'node:crypto'
import { fileURLToPath } from 'node:url'

type Target = { sessionId: string } | { pid: number }
type Registry = { pid: number; sessionId: string; messagingSocketPath: string }
type Result =
  | { t: 'result'; id: string; ok: true; sessionId?: string; pid?: number; bytes?: number; note?: string }
  | { t: 'result'; id: string; ok: false; reason: string }

const SESSIONS = process.env.COROH_SESSIONS_DIR || path.join(os.homedir(), '.claude', 'sessions')
const CONNECT_TIMEOUT_MS = 5000
const MAX_TEXT = 32000
/** Max characters in a sender name, as the Rust room's MAX_NAME_CHARS. */
const MAX_NAME = 32
/** How far up the process tree to look for the session that spawned us. */
const MAX_ANCESTORS = 64

// Characters that could forge or hide a line: C0 controls, DEL, C1 controls,
// zero-width and directional marks (U+200B-200F), bidi embeddings/overrides
// (U+202A-202E), bidi isolates (U+2066-2069), BOM (U+FEFF). Line breaks,
// tabs and U+2028/2029 become spaces first, so the injected content is one
// line and a name or text can never start a forged `[coroh] ...:` line.
// Keep in step with hooks/register.tsx.
const BREAKS = /[\r\n\t\v\f\u0085\u2028\u2029]+/g
const UNSAFE = /[\u0000-\u001F\u007F-\u009F\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF\u2028\u2029]/g
/** Name-only: characters that could close or fake the `host "<name>":` label. */
const NAME_PUNCT = /["'`\[\](){}<>:]/g

/** One safe line: no controls, bidi or zero-width characters. */
export function cleanText(raw: string): string {
  return raw.replace(BREAKS, ' ').replace(UNSAFE, '').trim()
}

/** A label-safe sender name, at most MAX_NAME characters. */
export function cleanName(raw: string, fallback = 'host'): string {
  const name = Array.from(cleanText(raw).replace(NAME_PUNCT, ''))
    .slice(0, MAX_NAME)
    .join('')
    .trim()
  return name || fallback
}

/** The labeled content, in the Rust room's format: `[coroh] host "<name>": <text>`. */
export function label(role: 'host' | 'guest', from: string, text: string): string {
  return `[coroh] ${role} "${cleanName(from)}": ${cleanText(text)}`
}

/** The exact bytes written to the socket. */
function frame(token: string, content: string): string {
  const auth = JSON.stringify({ type: 'auth', token })
  const user = JSON.stringify({
    type: 'user',
    message: { role: 'user', content },
    priority: 'next',
  })
  return `${auth}\n${user}\n`
}

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (err) {
    return (err as NodeJS.ErrnoException).code === 'EPERM'
  }
}

function readRegistry(file: string): Registry | undefined {
  try {
    const raw = JSON.parse(fs.readFileSync(file, 'utf8'))
    if (
      typeof raw?.pid === 'number' &&
      typeof raw?.sessionId === 'string' &&
      typeof raw?.messagingSocketPath === 'string'
    ) {
      return { pid: raw.pid, sessionId: raw.sessionId, messagingSocketPath: raw.messagingSocketPath }
    }
  } catch {}
  return undefined
}

function discover(target: Target): Registry {
  if ('pid' in target) {
    if (!Number.isInteger(target.pid) || target.pid <= 0) throw new Error(`bad pid ${target.pid}`)
    const reg = readRegistry(path.join(SESSIONS, `${target.pid}.json`))
    if (!reg) throw new Error(`no session registry for pid ${target.pid} (or it has no messagingSocketPath)`)
    if (!isAlive(reg.pid)) throw new Error(`session pid ${reg.pid} is not running`)
    return reg
  }
  let files: string[]
  try {
    files = fs.readdirSync(SESSIONS).filter(f => /^\d+\.json$/.test(f))
  } catch (err) {
    throw new Error(`cannot read ${SESSIONS}: ${(err as Error).message}`)
  }
  const matches = files
    .map(f => readRegistry(path.join(SESSIONS, f)))
    .filter((r): r is Registry => !!r && r.sessionId === target.sessionId)
  const live = matches.filter(r => isAlive(r.pid))
  if (live.length === 0) {
    throw new Error(
      matches.length
        ? `session ${target.sessionId} is registered but its process is gone`
        : `no running session with id ${target.sessionId} in ${SESSIONS}`,
    )
  }
  if (live.length === 1) return live[0]!
  return pickAncestor(live, target.sessionId)
}

/**
 * Several live processes hold the same session (it was resumed in two
 * terminals). The one that spawned this sidecar is ours: prefer our parent,
 * then the nearest ancestor. If none of them is an ancestor (or this platform
 * has no /proc to walk), refuse rather than guess which terminal gets the
 * message.
 */
function pickAncestor(live: Registry[], sessionId: string): Registry {
  const byPid = new Map(live.map(r => [r.pid, r]))
  for (const pid of ancestors()) {
    const hit = byPid.get(pid)
    if (hit) return hit
  }
  const pids = live.map(r => r.pid).join(', ')
  throw new Error(
    `session ${sessionId} is live in ${live.length} processes (pids ${pids}) and none is this sidecar's ancestor; ` +
      'pass {pid} to pick one',
  )
}

/** process.ppid, then its parents up the tree (Linux /proc only). */
export function ancestors(): number[] {
  const out: number[] = []
  let pid = process.ppid
  while (pid > 1 && out.length < MAX_ANCESTORS && !out.includes(pid)) {
    out.push(pid)
    if (process.platform !== 'linux') break
    const next = parentOf(pid)
    if (next === undefined) break
    pid = next
  }
  return out
}

/** The ppid field of /proc/<pid>/stat (the 2nd field after the `(comm)`). */
function parentOf(pid: number): number | undefined {
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8')
    // comm may hold spaces or parens: split after the last ')'.
    const fields = stat.slice(stat.lastIndexOf(')') + 2).split(' ')
    const ppid = Number(fields[1])
    return Number.isInteger(ppid) && ppid > 0 ? ppid : undefined
  } catch {
    return undefined
  }
}

function readToken(reg: Registry): string {
  const hash = createHash('sha256').update(reg.messagingSocketPath.toLowerCase()).digest('hex')
  const file = path.join(SESSIONS, `${reg.pid}.${hash}.key`)
  let raw: unknown
  try {
    raw = JSON.parse(fs.readFileSync(file, 'utf8'))
  } catch (err) {
    throw new Error(`cannot read key file for pid ${reg.pid}: ${(err as NodeJS.ErrnoException).code ?? 'parse error'}`)
  }
  const token = (raw as { peerToken?: unknown })?.peerToken
  if (typeof token !== 'string' || !token) throw new Error(`key file for pid ${reg.pid} has no peerToken`)
  return token
}

function send(socketPath: string, bytes: string): Promise<number> {
  return new Promise((resolve, reject) => {
    const sock = net.createConnection({ path: socketPath })
    const timer = setTimeout(() => {
      sock.destroy()
      reject(new Error(`timed out connecting to ${socketPath}`))
    }, CONNECT_TIMEOUT_MS)
    sock.once('error', err => {
      clearTimeout(timer)
      reject(new Error(`socket ${socketPath}: ${(err as NodeJS.ErrnoException).code ?? err.message}`))
    })
    sock.once('connect', () => {
      // One write, then a half-close; the receiver reads to its newline.
      sock.end(bytes, () => {
        clearTimeout(timer)
        resolve(Buffer.byteLength(bytes))
      })
    })
    // Nothing is read back; drain anything the peer writes so it can't stall us.
    sock.on('data', () => {})
  })
}

async function inject(req: Record<string, unknown>, id: string): Promise<Result> {
  const target = req.target as Target | undefined
  const from = typeof req.from === 'string' ? req.from : 'host'
  const role = req.role === 'guest' ? 'guest' : 'host'
  const text = typeof req.text === 'string' ? cleanText(req.text) : ''
  if (!target || typeof target !== 'object' || !('sessionId' in target || 'pid' in target)) {
    return { t: 'result', id, ok: false, reason: 'inject needs target {sessionId} or {pid}' }
  }
  if (!text.trim()) return { t: 'result', id, ok: false, reason: 'empty text' }
  if (text.length > MAX_TEXT) return { t: 'result', id, ok: false, reason: `text over ${MAX_TEXT} chars` }
  try {
    const reg = discover(target)
    const token = readToken(reg)
    const bytes = await send(reg.messagingSocketPath, frame(token, label(role, from, text)))
    return { t: 'result', id, ok: true, sessionId: reg.sessionId, pid: reg.pid, bytes }
  } catch (err) {
    return { t: 'result', id, ok: false, reason: (err as Error).message }
  }
}

async function handle(line: string): Promise<Result | undefined> {
  if (!line.trim()) return undefined
  let req: Record<string, unknown>
  try {
    req = JSON.parse(line)
  } catch {
    return { t: 'result', id: '', ok: false, reason: 'not JSON' }
  }
  const id = typeof req.id === 'string' ? req.id : ''
  switch (req.t) {
    case 'inject':
      return inject(req, id)
    case 'chat':
      return { t: 'result', id, ok: true, note: 'chat acknowledged; no daemon attached' }
    default:
      return { t: 'result', id, ok: false, reason: `unknown t ${JSON.stringify(req.t)}` }
  }
}

async function main(): Promise<void> {
  let input = ''
  process.stdin.setEncoding('utf8')
  for await (const chunk of process.stdin) input += chunk
  let failed = false
  for (const line of input.split('\n')) {
    const res = await handle(line)
    if (!res) continue
    if (!res.ok) failed = true
    process.stdout.write(`${JSON.stringify(res)}\n`)
  }
  process.exitCode = failed ? 1 : 0
}

// Run only as a script, so relay/inject.spec.mts can import the helpers.
function isMain(): boolean {
  try {
    return !!process.argv[1] && fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url))
  } catch {
    return false
  }
}
if (isMain()) {
  main().catch(err => {
    process.stderr.write(`coroh inject: ${(err as Error).message}\n`)
    process.exitCode = 2
  })
}
