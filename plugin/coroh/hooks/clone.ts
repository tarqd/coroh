// `code_clone` (DESIGN.md §10 "The guest with no folder"): the guest's own
// Claude copies the host's repository into a new folder it chooses, when
// this session has no checkout of it. The guest daemon does the work (POST
// /v1/sync/clone, over the room's iroh SYNC stream); this file only asks it,
// waits for it and says what happened. guestcode.ts registers the tool,
// beside the other code tools.
//
// - The host has the say: its person's one box, `allow full clones`. A
//   guest without it is refused at once (`not_allowed`) and the host's pane
//   says that it asked. No step here is a person's; the engine asks about the
//   tool call itself, with its folder, as it does for any tool.
// - The daemon's token is readable by any process of this user, so the
//   daemon clones only with the join's key (`S.joinKey`, this load's memory
//   only, sent to /v1/sync/clone and nowhere else but the join) and only for
//   a join the host's person let in. A reload loses the key: `join_key`.
// - No clone path runs a process or touches `vcs`, and the session never
//   moves.
// - Every answer is a fixed sentence plus this machine's own values: the
//   folder, counts, sizes and hex. The daemon's own message is never passed
//   on: its code picks the sentence (sizes.ts words the numbers of a stop at
//   the size warning), and an unknown code gets CLONE_FAILED. No host text, so
//   no frame.

import { count, hex40 } from './code'
import { call, readState } from './daemon'
import { hostPerson } from './events'
import { S, dataFolder, getRoom } from './shared'
import type { $T } from './shared'
import { OVER_LIMIT, SIZE_NOTE, TOO_MANY_OBJECTS, bytesText, counted, failureText, noteRefused } from './sizes'
import { recordTool } from './toolrows'

// ---- Fixed texts ---------------------------------------------------------------------

export const CLONE_DESCRIPTION =
  "Copy the host's repository into a new folder you choose, when this session has no checkout of it: everything the host has committed on its current branch, with its history. " +
  'Give folder as an absolute path that does not exist yet, or is an empty folder, outside any git repository; its parent must exist. ' +
  "Use it when your user asks to work on the host's code. The host must have allowed full clones in their coroh pane; if the tool says they have not, tell your user to ask the host. " +
  'It writes every tracked file, including .claude/ settings, CLAUDE.md and any .env file the host committed; nothing ignored or untracked travels. ' +
  'Afterwards mcp__coroh__code_fetch and mcp__coroh__code_offer work in that folder, and you can make worktrees of it with git. ' +
  SIZE_NOTE

export const CLONE_SCHEMA = {
  type: 'object',
  properties: { folder: { type: 'string', description: 'Absolute path of the new or empty folder to make the copy in.' } },
  required: ['folder'],
  additionalProperties: false,
}

/** A call while this session is not a joined guest. */
export const CLONE_ENDED = 'the shared session has ended'
export const CLONE_NO_DATA = 'coroh could not find its data folder. Nothing was made.'
export const CLONE_FAILED = 'the copy could not be made just now; try again'
const CALL_AGAIN = 'call mcp__coroh__code_clone again with the same folder to see how it stands'
/** The wait ran out while the clone is still being made: an answer, not an error; its numbers once the host has counted. */
export function cloneStill(job: any): string {
  const [received, objects] = [count(job?.received), count(job?.objects)]
  return `still copying${received === undefined || !objects ? '' : `: ${bytesText(received)} received so far, ${counted(objects, 'object')} in all`}; ${CALL_AGAIN}`
}

/**
 * Each fixed sentence, by the guest daemon's code for why a clone was not
 * made (`CloneFailure` in crates/coroh-cli/src/daemon/clone_guest.rs, whose
 * test reads this table's keys: the two lists are the same, but for
 * `bad_request`, which this mod never causes).
 */
export const CLONE_SENTENCES: Readonly<Record<string, string>> = {
  join_key: 'this session was reloaded since it joined, so it can no longer ask for a copy; leave and join again. Nothing was made.',
  rejoin: 'the host let this join in without asking its person, so it can not ask for a copy; leave and join again. Nothing was made.',
  wrong_state: 'not in the room. Nothing was made.',
  not_granted: 'the host is not sharing its commits. Nothing was made.',
  clone_running: 'a copy into another folder is still being made; wait for it. Nothing was made.',
  fetch_running: 'a fetch from the host is running; call this again when it has finished. Nothing was made.',
  same_repo: "this session's folder already is the host's repository; use mcp__coroh__code_fetch. Nothing was made.",
  not_allowed:
    'the host has not allowed full clones of this repository. Tell your user to ask the host to tick "allow full clones" in their coroh pane, then call this again. Nothing was made.',
  bad_folder: 'give folder as an absolute path with no . or .. part. Nothing was made.',
  no_parent: "that folder's parent does not exist or is not a real folder; choose a place whose parent exists. Nothing was made.",
  in_repo: 'that folder is inside a git repository; choose a folder outside any repository. Nothing was made.',
  other_disk:
    "that folder is on a different disk from coroh's own data, so a copy cannot be moved into it; choose a folder under your home folder. Nothing was made.",
  not_empty: 'that folder exists and is not empty; choose a new or empty folder. Nothing was made.',
  clone_place: "coroh's data folder is inside a git repository or is not a plain folder. Nothing was made.",
  clone_busy: 'another coroh is making a copy for this room. Nothing was made.',
  over_limit: OVER_LIMIT,
  too_many_objects: TOO_MANY_OBJECTS,
  busy: 'the host is busy; try again shortly. Nothing was made.',
  unavailable: "the host's repository can't share its commits right now. Nothing was made.",
  collision: "the host's code has file names this file system cannot tell apart. Nothing was made.",
  revoked: 'the host stopped allowing full clones while the copy was being made. Nothing was made.',
  timeout: 'the link to the host was too slow, or the copy took too long. Nothing was made.',
  connection: 'the connection to the host failed during the copy. Nothing was made.',
  bad_answer: "the host sent an answer outside the protocol's bounds. Nothing was made.",
  bad_pack: "the host sent a pack that failed coroh's checks. Nothing was made.",
  low_disk: 'there is not enough free disk space for the copy. Nothing was made.',
  cancelled: 'the copy was cancelled. Nothing was made.',
  ended: 'the room ended during the copy. Nothing was made.',
  local: 'the copy failed on this machine (its folder or disk). Nothing was made.',
}

/** A clone just made: `job` as the daemon's JSON has it. */
export function cloneDone(path: string, room8: string, tip: string, files: number, job: any): string {
  const [bytes, disk] = [count(job?.bytes), count(job?.disk_bytes)]
  const sizes = bytes === undefined || disk === undefined ? '' : ` (${bytesText(bytes)} fetched, ${counted(files, 'file')}, ${bytesText(disk)} on disk)`
  return (
    `copied the host's repository to ${path}: ${files} ${files === 1 ? 'file' : 'files'} at ${tip.slice(0, 7)}, on branch coroh/${room8}. ` +
    `Make worktrees of it with git as you need; mcp__coroh__code_fetch brings the host's later commits.${sizes}`
  )
}

/** One this room made there before. */
export function cloneExists(path: string, tip: string): string {
  return `a copy of this session's repository is already at ${path} (${tip.slice(0, 7)}); mcp__coroh__code_fetch brings the host's later commits.`
}

// ---- The tool --------------------------------------------------------------------------

type Answer = { result: string } | { deny: string }

/** How long one call waits for its clone. */
export const CLONE_WAIT_MS = 600_000
/** Each wait asked of the daemon (its cap is 25 s). */
export const CLONE_WAIT_S = 15
/** The pause after an answer that says it is still running. */
const POLL_GAP_MS = 500

/** An absolute path of this machine's, as the daemon answers it. */
const pathOf = (v: unknown): string | undefined => (typeof v === 'string' && v.startsWith('/') ? v : undefined)

/** A folder worth asking the daemon about: absolute, no `.` or `..` part, no control character. */
function folderOf(v: unknown): string | undefined {
  if (typeof v !== 'string' || v.length > 4096 || !v.startsWith('/') || /[\u0000-\u001f\u007f]/.test(v)) return undefined
  return /(^|\/)\.\.?(\/|$)/.test(v) ? undefined : v
}

/** The body of `code_clone`'s `tool.run` hook. */
export async function runCloneTool($: $T, e: Record<string, unknown>): Promise<Answer> {
  const got = await clone($, e)
  if ('still' in got) return { result: got.still }
  const v = 'result' in got ? await getRoom($).catch(() => null) : null
  if (v) {
    const { name, color } = hostPerson(v)
    await recordTool($, e.tool_use_id, { kind: 'clone', name, color })
  }
  return got
}

async function clone($: $T, e: Record<string, unknown>): Promise<Answer | { still: string }> {
  const conn = S.conn
  const v = S.mode === 'guest' && conn ? await getRoom($).catch(() => null) : null
  if (!conn || v?.role !== 'guest' || v.state !== 'joined') return { deny: CLONE_ENDED }
  if (!v.guestCode?.grant.commits) return { deny: CLONE_SENTENCES.not_granted! }
  const folder = folderOf(e.folder)
  if (!folder) return { deny: CLONE_SENTENCES.bad_folder! }
  if (!S.joinKey) return { deny: CLONE_SENTENCES.join_key! }
  const dataDir = await dataFolder($)
  if (!dataDir) return { deny: CLONE_NO_DATA }
  const hostId = (await readState($, conn))?.host?.id
  if (typeof hostId !== 'string' || !/^[0-9a-f]{8}/.test(hostId)) return { deny: CLONE_FAILED }
  let r
  try {
    r = await call($, conn, 'POST', '/v1/sync/clone', { folder, data_dir: dataDir, join_key: S.joinKey }, 30_000)
  } catch {
    return { deny: CLONE_FAILED }
  }
  if (!r.ok) {
    await noteRefused($, r.json?.error)
    return { deny: failureText(r.json?.error, CLONE_SENTENCES, CLONE_FAILED) }
  }
  if (r.json?.exists === true) {
    const path = pathOf(r.json.path)
    const tip = hex40(r.json.tip)
    return path && tip ? { result: cloneExists(path, tip) } : { deny: CLONE_FAILED }
  }
  const id = count(r.json?.clone?.id)
  return id === undefined ? { deny: CLONE_FAILED } : waitFor($, conn, id, hostId.slice(0, 8))
}

/** GET /v1/sync/clone?wait=15 until the job `id` has finished, up to CLONE_WAIT_MS. */
async function waitFor($: $T, conn: NonNullable<typeof S.conn>, id: number, room8: string): Promise<Answer | { still: string }> {
  const began = await $.clock.now()
  let last: any
  let misses = 0
  for (;;) {
    if (S.mode !== 'guest' || S.conn !== conn) return { deny: CLONE_ENDED }
    if ((await $.clock.now()) - began >= CLONE_WAIT_MS) return { still: cloneStill(last) }
    let r
    try {
      r = await call($, conn, 'GET', `/v1/sync/clone?wait=${CLONE_WAIT_S}`, undefined, (CLONE_WAIT_S + 15) * 1000)
    } catch {
      // The daemon did not answer this wait: twice more, then give up.
      if (++misses >= 3) return { deny: CLONE_FAILED }
      await $.clock.sleep(1000)
      continue
    }
    misses = 0
    const job = r.ok ? r.json?.clone : undefined
    if (job?.id !== id) return { deny: CLONE_FAILED }
    if (job.state === 'running') {
      last = job
      await $.clock.sleep(POLL_GAP_MS)
      continue
    }
    if (job.state !== 'done') return { deny: failureText(job.error, CLONE_SENTENCES, CLONE_FAILED) }
    const path = pathOf(job.path)
    const tip = hex40(job.tip)
    if (!path || !tip) return { deny: CLONE_FAILED }
    // Another session of this room made it meanwhile: its count is not known.
    const files = count(job.files)
    return { result: files === undefined ? cloneExists(path, tip) : cloneDone(path, room8, tip, files, job) }
  }
}
