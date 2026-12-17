#!/usr/bin/env node
// coroh inject sidecar: delivers an `@claude` line into a Claude Code session
// through its cross-session inbox socket (NOT the mod's session.append), so the
// receiver frames it with its native untrusted-peer wrapper.
//
// The mod spawns this with `$.process.run(['node', '<root>/relay/inject.mts'],
// { stdin })`. Protocol (see ../types/index.d.ts): newline-delimited JSON on
// stdin, one `{"t":"result",...}` line per request on stdout. Requests:
//
//   {"t":"inject","id":"…","target":{"sessionId":"…"}|{"pid":123},"from":"host","text":"…"}
//   {"t":"chat",...}   acknowledged only (no daemon yet)
//
// Per inject it: finds the target in ~/.claude/sessions/<pid>.json
// (`messagingSocketPath`, `sessionId`), reads `peerToken` from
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

type Target = { sessionId: string } | { pid: number }
type Registry = { pid: number; sessionId: string; messagingSocketPath: string }
type Result =
  | { t: 'result'; id: string; ok: true; sessionId?: string; pid?: number; bytes?: number; note?: string }
  | { t: 'result'; id: string; ok: false; reason: string }

const SESSIONS = process.env.COROH_SESSIONS_DIR || path.join(os.homedir(), '.claude', 'sessions')
const CONNECT_TIMEOUT_MS = 5000
const MAX_TEXT = 32000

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
  return live[0]!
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
  const from = typeof req.from === 'string' && req.from.trim() ? req.from.trim() : 'host'
  const text = typeof req.text === 'string' ? req.text : ''
  if (!target || typeof target !== 'object' || !('sessionId' in target || 'pid' in target)) {
    return { t: 'result', id, ok: false, reason: 'inject needs target {sessionId} or {pid}' }
  }
  if (!text.trim()) return { t: 'result', id, ok: false, reason: 'empty text' }
  if (text.length > MAX_TEXT) return { t: 'result', id, ok: false, reason: `text over ${MAX_TEXT} chars` }
  try {
    const reg = discover(target)
    const token = readToken(reg)
    const bytes = await send(reg.messagingSocketPath, frame(token, `[coroh] ${from}: ${text}`))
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

main().catch(err => {
  process.stderr.write(`coroh inject: ${(err as Error).message}\n`)
  process.exitCode = 2
})
