// The guest with no folder of its own (DESIGN.md "The guest with no
// folder"): `/coroh clone` copies the host's committed code into a new
// repository in a folder coroh owns, `<plugin data>/clone/coroh-<room8>`,
// and `/coroh clone cancel` stops a copy being made. The guest daemon does
// the copy (POST /v1/sync/clone, over the room's iroh SYNC stream); this
// file only asks it, waits for it and says what happened.
//
// - The gesture is the person's own and takes two runs (register.tsx checks
//   the origin: `clone` is in PERSON_VERBS): the first is a dry run that
//   creates nothing and answers what the copy would be (`cloneAsk`); the
//   next run from the person, between one second and five minutes later, in
//   the same room and for the same path, makes it. A second run sooner is
//   CLONE_TOO_SOON and starts the clock again (two queued lines, or a double
//   press, are not a person who read the ask). Any other `/coroh` run and
//   every room boundary (`dropPending`) end the first step. Nothing typed
//   after `/coroh clone` stands in for the second run: any other words are
//   the usage line and end it too.
// - The host has a say of its own: a guest who is not in the host's
//   repository gets a copy only once the host's person allows it. The copy
//   then waits (`asking_host`, two minutes at most) and goes on by itself,
//   or ends when they say no.
// - `/coroh clone cancel` only narrows: it runs from any origin and posts
//   the cancel alone.
// - Outside this mod: the daemon's token is readable by any process of this
//   user (the guest's own Claude through Bash included), so the daemon makes
//   a copy only with the join's key (`S.joinKey`, this load's memory only,
//   sent to /v1/sync/clone and nowhere else but the join) and only for a
//   join the host's person let in. A reload loses the key: CLONE_NO_KEY.
// - No tool is registered for a copy and no clone path calls a tool, runs a
//   process or touches `vcs`: a model can't start, confirm, wait for or read
//   one. The session never moves.
// - Every answer is a fixed sentence plus the guest's own path (checked to
//   be the one this session expects), counts and hex. The daemon's own
//   message is never shown: its code picks the sentence, and an unknown code
//   gets CLONE_FAILED.
// - The pane (view.tsx) draws the copy's lines from the guest daemon's
//   `code.clone` and the `clone` feed event, each path checked the same way.

import { age, count, hex40, roomKey, word } from './code'
import { call, errorCode, readState } from './daemon'
import { S, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import { CD_COPIED, CD_NOT_COPIED, cdCommand, dataFolder, within } from './workspace'
import type { CorohCloneView } from '../types'

// ---- Fixed texts ---------------------------------------------------------------------

export const CLONE_USAGE = 'usage: /coroh clone (asks first, then a second /coroh clone makes the copy) | /coroh clone cancel'

/** A folder quoted for a POSIX shell, as `cdCommand` quotes it. */
function quoted(path: string): string {
  return `'${path.replace(/'/g, `'\\''`)}'`
}

/** The first step's answer: what the copy is, and that nothing was made. */
export function cloneAsk(path: string): string {
  return [
    `coroh can copy the host's committed code into a new folder of its own: ${path}`,
    "It downloads the full history of the commit the host's checkout is on (at most 512 MiB) and writes its files there. " +
      'Files Claude Code loads by itself are left out: .claude folders, .mcp.json, CLAUDE.md, CLAUDE.local.md, AGENTS.md and .env files stay in git and are not written to disk. ' +
      'Symbolic links are written as plain files.',
    'This session does not move, and coroh runs nothing from that folder. ' +
      'Everything in it is written by the host: opening it in Claude Code, an editor or a shell, or running anything in it, is like doing that in any repository someone else wrote.',
    'Run /coroh clone again to make it; nothing was made.',
  ].join('\n')
}

/** Before an ask, when the last copy of this room failed. */
export function cloneLastFailed(code: string): string {
  return `The last copy was not made: ${cloneSentence(code)}`
}

export const CLONE_TOO_SOON =
  'that was too soon after the first /coroh clone to count as your answer; read the text above, then run /coroh clone again. Nothing was made.'

export function cloneStarted(path: string): string {
  return (
    `coroh is copying the host's code to ${path}; this session has not moved. ` +
    'The coroh pane shows when it is done; /coroh clone waits for it, /coroh clone cancel stops it.'
  )
}

/** A finished copy: where, on which branch at which commit, and what was left out. */
export function cloneDone(path: string, room8: string, tip7: string, objects: number, withheld: number): string {
  const lines = [
    `coroh copied the host's code to ${path} (${objects} objects), on branch coroh/${room8} at ${tip7}. The folder is yours: coroh never changes or deletes it.`,
  ]
  const disable = `git -C ${quoted(path)} sparse-checkout disable`
  const trust = 'Do that only if you trust the host with your machine.'
  if (withheld === 1) {
    lines.push(
      `1 file Claude Code loads by itself is in git but was not written to disk. ${disable} writes it, and so can a worktree or a clone made from that folder with other tools; ` +
        `Claude Code then reads it when it opens there. ${trust}`,
    )
  } else if (withheld > 1) {
    lines.push(
      `${withheld} files Claude Code loads by itself are in git but were not written to disk. ${disable} writes them, and so can a worktree or a clone made from that folder with other tools; ` +
        `Claude Code then reads them when it opens there. ${trust}`,
    )
  }
  lines.push(`This session has not moved. To work there, start a new Claude Code session in that folder: ${cdCommand(path)}`)
  return lines.join('\n')
}

export function cloneExists(path: string): string {
  return `coroh already made a copy for this room at ${path}; nothing was made. To work there, start a new Claude Code session in that folder: ${cdCommand(path)}`
}

export const CLONE_CANCELLED = 'the copy was stopped; nothing was made'
export const CLONE_NOTHING_RUNNING = 'no copy is being made'
export const CLONE_NOT_JOINED = 'not in a room: /coroh clone works once you have joined a room and been let in; nothing was made'
export const CLONE_NO_KEY =
  'this session no longer holds the key of its join (a reload loses it); leave, join again and run /coroh clone; nothing was made'
export const CLONE_NO_DATA = 'coroh could not find its data folder; nothing was made'
export const CLONE_FAILED = 'coroh could not make the copy; nothing was made'

/**
 * Each fixed sentence, by the guest daemon's code for why a copy was not
 * made (`CloneFailure` in crates/coroh-cli/src/daemon/clone_guest.rs, whose
 * test reads this table's keys: the two lists are the same, but for
 * `bad_request`, which this mod never sends).
 */
export const CLONE_SENTENCES: Readonly<Record<string, string>> = {
  join_key: CLONE_NO_KEY,
  rejoin: 'the host let this join in without asking its person; leave, join again and run /coroh clone; nothing was made',
  wrong_state: CLONE_NOT_JOINED,
  not_granted: 'the host is not sharing its commits; nothing was made',
  not_same: 'the host has not allowed a full copy; nothing was made',
  copy_denied: 'the host said no to a full copy; asking again within three minutes does not reach them; nothing was made',
  fetch_running: 'a fetch from the host is running; run /coroh clone again when it has finished; nothing was made',
  same_repo: "this session's folder already shares history with the host's, so its commits can be fetched into it; nothing was made",
  clone_place: "coroh's data folder is inside a git repository or is not a plain folder; nothing was made",
  exists:
    'something that is not a copy coroh made for this room is already where the copy would go; coroh did not touch it. Move or delete it yourself and run /coroh clone again.',
  clone_busy: 'another coroh is making this copy; nothing was made',
  room_limit: "this room's fetches have already kept as much on disk as coroh allows for one room; nothing was made",
  busy: 'the host is busy; try again shortly',
  unavailable: "the host's repository can't share its commits right now; nothing was made",
  too_big: "the host's history is over coroh's pack bounds (512 MiB); nothing was made",
  tree_too_big: "the host's files are more than coroh writes out (2 GiB, 200,000 files or 200,000 folders); nothing was made",
  odd_names: "the host's code has files whose names imitate files Claude Code loads by itself; nothing was made",
  collision: "the host's code has file names this file system cannot tell apart; nothing was made",
  revoked: 'the host stopped the copy; nothing was made',
  timeout: 'the link to the host was too slow, or the copy took too long; nothing was made',
  connection: 'the connection to the host failed during the copy; nothing was made',
  bad_answer: "the host sent an answer outside the protocol's bounds; nothing was made",
  bad_pack: "the host sent a pack that failed coroh's checks; nothing was made",
  low_disk: 'there is not enough free disk space for the copy; nothing was made',
  cancelled: 'the copy was cancelled; nothing was made',
  ended: 'the room ended during the copy; nothing was made',
  local: 'the copy failed on this machine (its folder or disk); nothing was made',
}

/** The sentence for a daemon code; any other code (or none) is CLONE_FAILED. */
export function cloneSentence(code: unknown): string {
  return typeof code === 'string' && Object.prototype.hasOwnProperty.call(CLONE_SENTENCES, code) ? CLONE_SENTENCES[code]! : CLONE_FAILED
}

/** The daemon's phase of a copy that waits for the host's person. */
export const ASKING_HOST = 'asking_host'
export const CLONE_ASKING = 'Waiting for the host to allow a copy.'
/** The command's answer while it waits. */
export const CLONE_ASKING_ANSWER =
  'waiting for the host to allow a copy: their coroh pane shows that you asked. The copy starts by itself if they allow it within two minutes; ' +
  '/coroh clone cancel stops asking. Nothing was made yet.'

/** The pane's lines (view.tsx). */
export function cloneRunningLine(path: string): string {
  return `Copying the host's code to ${path}`
}
export function cloneLine(path: string): string {
  return `coroh's copy of the host's code: ${path}`
}

// ---- Paths -----------------------------------------------------------------------------

const ROOM8 = /^[0-9a-f]{8}/

/** Where this session's copy goes: `<data>/clone/coroh-<room8>`. */
export function clonePath(dataDir: string, room8: string): string {
  return `${dataDir}/clone/coroh-${room8}`
}

/**
 * A path the daemon answered, if it is the one this session expects: a
 * string, absolute, no `.` or `..` part, no control character, and either
 * the same folder as `expected` (macOS's `/private` before `/var` and `/tmp`
 * aside) or one ending in the same last three parts,
 * `<data folder's name>/clone/coroh-<room8>`. The daemon resolves the data
 * folder's parent, which may lie behind a symbolic link (a Claude config
 * folder linked elsewhere), and keeps the data folder's own name.
 */
export function checkedPath(p: unknown, expected: string): string | undefined {
  if (typeof p !== 'string' || p.length > 4096 || /[\u0000-\u001f\u007f]/.test(p)) return undefined
  if (within(p, expected) && within(expected, p)) return p
  if (!p.startsWith('/') || /(^|\/)\.\.?(\/|$)/.test(p) || p.endsWith('/')) return undefined
  const tail = expected.split('/').slice(-3)
  const got = p.split('/')
  if (tail.length !== 3 || tail.some(t => t === '') || got.length < 5) return undefined
  return got.slice(-3).join('/') === tail.join('/') ? p : undefined
}

/** The copy's path in the pane, if this session expects it (the data folder known, the room's id kept). */
export async function paneClonePath($: $T, c: CorohCloneView): Promise<string | undefined> {
  if (!c.path || !c.room8) return undefined
  const dataDir = await dataFolder($)
  return dataDir ? checkedPath(c.path, clonePath(dataDir, c.room8)) : undefined
}

// ---- The view --------------------------------------------------------------------------

const CLONE_STATES = ['running', 'done', 'failed'] as const

/** `code.clone` of a guest's /v1/state as the pane keeps it; `hostId` is the room's (the host's endpoint). */
export function cloneFromState(c: any, hostId: unknown): CorohCloneView | undefined {
  const state = CLONE_STATES.find(s => s === c?.state)
  if (!state) return undefined
  const room8 = typeof hostId === 'string' && ROOM8.test(hostId) ? hostId.slice(0, 8) : undefined
  const path = typeof c.path === 'string' && c.path.startsWith('/') && c.path.length <= 4096 ? c.path : undefined
  const code = state === 'failed' ? word(c.error?.code) : undefined
  const asking = state === 'running' && c.phase === ASKING_HOST
  return { state, ...(path ? { path } : {}), ...(room8 ? { room8 } : {}), ...(code ? { code } : {}), ...(asking ? { asking } : {}) }
}

// ---- The command -----------------------------------------------------------------------

type Got<T> = { ok: T } | { answer: string }

/** Joined (the view and the daemon), with the room's id and the data folder; or why not. */
async function where($: $T): Promise<Got<{ room8: string; dataDir: string; path: string; key: string }>> {
  const conn = S.conn
  if (S.mode !== 'guest' || !conn) return { answer: CLONE_NOT_JOINED }
  const view = await getRoom($).catch(() => null)
  if (view?.role !== 'guest' || view.state !== 'joined') return { answer: CLONE_NOT_JOINED }
  const st = await readState($, conn)
  const hostId = typeof st?.host?.id === 'string' ? st.host.id : ''
  if (st?.state !== 'joined' || !ROOM8.test(hostId)) return { answer: CLONE_NOT_JOINED }
  const key = S.joinKey
  if (!key) return { answer: CLONE_NO_KEY }
  const dataDir = await dataFolder($)
  if (!dataDir) return { answer: CLONE_NO_DATA }
  const room8 = hostId.slice(0, 8)
  return { ok: { room8, dataDir, path: clonePath(dataDir, room8), key } }
}

/**
 * `/coroh clone` (the gesture; register.tsx has checked the origin) and
 * `/coroh clone cancel` (from any origin). Any other words are the usage
 * line and end a pending first step.
 */
export function cloneCommand($: $T, words: readonly string[]): Promise<string> | string {
  if (words.length === 0) return cloneGesture($)
  S.pendingClone = undefined
  if (words.length === 1 && words[0] === 'cancel') return cloneCancel($)
  return CLONE_USAGE
}

async function cloneGesture($: $T): Promise<string> {
  const pending = S.pendingClone
  S.pendingClone = undefined
  const got = await where($)
  if ('answer' in got) return got.answer
  const { room8, dataDir, path, key } = got.ok
  const conn = S.conn!
  const at = await $.clock.now()
  const step = pending && pending.room === roomKey() && pending.path === path ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    S.pendingClone = { ...pending, at }
    return CLONE_TOO_SOON
  }
  const body = { data_dir: dataDir, join_key: key }
  if (pending && step === 'ok') {
    let r
    try {
      r = await call($, conn, 'POST', '/v1/sync/clone', body, 30_000)
    } catch {
      return CLONE_FAILED
    }
    if (r.status === 202) {
      if (!checkedPath(r.json?.clone?.path, path)) return CLONE_FAILED
      return waitFor($, conn, path, room8)
    }
    if (r.status === 200 && r.json?.exists === true) {
      const p = checkedPath(r.json.path, path)
      return p ? cloneExists(p) : CLONE_FAILED
    }
    return r.ok ? CLONE_FAILED : cloneSentence(errorCode(r))
  }
  // The first step: a dry run, which creates nothing.
  let r
  try {
    r = await call($, conn, 'POST', '/v1/sync/clone', { ...body, dry: true }, 30_000)
  } catch {
    return CLONE_FAILED
  }
  if (!r.ok) return cloneSentence(errorCode(r))
  const p = checkedPath(r.json?.path, path)
  if (!p) return CLONE_FAILED
  if (r.json.running === true) return waitFor($, conn, path, room8)
  if (r.json.exists === true) return cloneExists(p)
  if (r.json.exists !== false) return CLONE_FAILED
  // Timed from now, when the ask is shown, not from before the dry run (a
  // slow one would let a second line queued straight after count).
  S.pendingClone = { room: roomKey(), path, at: await $.clock.now() }
  const last = r.json.last_error
  return typeof last === 'string' && last ? `${cloneLastFailed(last)}\n${cloneAsk(p)}` : cloneAsk(p)
}

/** How long one `/coroh clone` waits for its copy; the pane and a later run report the rest. */
export const CLONE_WAIT_S = 15

/** GET /v1/sync/clone?wait=15, once: done, failed, or still running. */
async function waitFor($: $T, conn: NonNullable<typeof S.conn>, path: string, room8: string): Promise<string> {
  let r
  try {
    r = await call($, conn, 'GET', `/v1/sync/clone?wait=${CLONE_WAIT_S}`, undefined, 30_000)
  } catch {
    return cloneStarted(path)
  }
  if (!r.ok) return CLONE_FAILED
  const job = r.json?.clone
  const p = checkedPath(job?.path, path)
  if (!job || !p) return CLONE_FAILED
  if (job.state === 'running') return job.phase === ASKING_HOST ? CLONE_ASKING_ANSWER : cloneStarted(p)
  if (job.state === 'failed') return cloneSentence(job.error?.code)
  if (job.state !== 'done') return CLONE_FAILED
  const tip = hex40(job.tip)
  const withheld = count(job.withheld)
  const objects = count(job.objects)
  if (!tip || withheld === undefined) return CLONE_FAILED
  // Another run made it meanwhile (its object count is not known): it was there already.
  if (objects === undefined) return cloneExists(p)
  return cloneDone(p, room8, tip.slice(0, 7), objects, withheld)
}

/** `/coroh clone cancel`: the token is enough (it only stops a copy). */
async function cloneCancel($: $T): Promise<string> {
  const conn = S.conn
  if (S.mode !== 'guest' || !conn) return CLONE_NOTHING_RUNNING
  try {
    const r = await call($, conn, 'POST', '/v1/sync/clone/cancel', {}, 10_000)
    return r.ok && r.json?.cancelled === true ? CLONE_CANCELLED : CLONE_NOTHING_RUNNING
  } catch {
    return CLONE_NOTHING_RUNNING
  }
}

/** The pane's `Copy cd command` beside a finished copy: exactly the `cd` line of its checked path. */
export async function copyCloneCd($: $T, surface: Parameters<$T['ui']['copy']>[0]['surface']): Promise<void> {
  const c = (await getRoom($).catch(() => null))?.guestCode?.clone
  const path = c?.state === 'done' ? await paneClonePath($, c) : undefined
  if (!path) return
  let copied = false
  try {
    copied = (await $.ui.copy({ text: cdCommand(path), surface })).isCopied === true
  } catch {
    copied = false
  }
  await setRoom($, v => (v ? { ...v, notice: copied ? CD_COPIED : CD_NOT_COPIED } : v))
}
