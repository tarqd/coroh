// The guest's worktree (plan §6.1 and §6.3, checkpoint C9a): `/coroh worktree`
// moves this session into a worktree of the guest's OWN repository, on a
// branch `coroh/<room8>` at the guest's own HEAD. Nothing of the host's is
// checked out; the daemon is not involved (fetched refs are visible from the
// worktree because the object store and refs are shared).
//
// - `/coroh worktree` is a person-only verb (register.tsx). It must be a
//   command: a pane Button's EnterWorktree skips the mod's own hooks (probe 5).
//   Preconditions: joined, this session has a repository, the binary is
//   trusted, the session's folder is in the repository the join named.
// - The command arms `S.pendingMove` with the name `coroh-<room8>`, the
//   binary, the data folder and the folders the ask may come from, calls
//   `$.tool.call({ tool: 'EnterWorktree', name })` and disarms in a
//   `finally`. No dialog opens in manual or auto mode (probe 5).
// - The `vcs.isolate` hook (registered in `register()`, probe 3) passes
//   every ask on with `next(e)` at once unless it is armed, `e.for` is
//   `session` and `e.name` is the armed name. Such an ask from outside the
//   armed folders is refused (not passed on: `next` would make the engine's
//   own worktree under coroh's name, in whatever repository a shell `cd`
//   reached). Otherwise it runs the one-shot `coroh workspace add` and
//   answers its copy as `vcs: 'coroh'`.
// - The repository the join named (`$.session.repo().root`) is kept in
//   $.state (`workspace`), so the guard survives a reload between the join
//   and the move. A session in a linked worktree of that repository may move
//   too: the copy then starts from that worktree's HEAD (`--from` is the
//   asking folder), and `$.vcs.detect` must say the worktree belongs to the
//   recorded repository.
// - Every answer is a fixed sentence plus this machine's own values (the
//   worktree's path, branch and revision, the guest's own folders), for the
//   person alone; nothing a peer wrote is in any of them. The path comes from
//   the one-shot's answer, never `$.session.cwd()` (stale inside the moving
//   hook, probe 1).
//
// Leaving, quitting, resuming (plan §6.4, checkpoint C9b):
//
// - The room's end moves nothing: the session stays in the worktree (it is
//   the guest's own) and the pane says how to go back.
// - `/coroh worktree leave` (any origin: it only goes back) is ExitWorktree
//   `keep`. `/coroh worktree discard` is person-only and two-step, as
//   `/coroh code` is: the first run shows what would be lost (the
//   one-shot's status), the second, one second to five minutes later with
//   the worktree unchanged, arms `S.discarding` and calls ExitWorktree
//   `remove`. Both find the worktree from the session's folder (a copy
//   under `<data>/wt/coroh-<8 hex>`), not from $.state, so they work in a
//   session reopened into a kept copy.
// - `vcs.status` and `vcs.release` (matched on `vcs: 'coroh'`, so only the
//   copies this mod answered) run the one-shots `coroh workspace status` and
//   `coroh workspace release` with derived arguments only: the data folder,
//   the name (checked: `coroh-<8 hex>`) and the engine's path, which the
//   one-shot only cross-checks. The one-shot decides "clean" from the copy's
//   real HEAD and status. `--discard` is passed only while `S.discarding`
//   names that copy: an `isDiscard` from anything else (the model's own
//   ExitWorktree remove, the exit dialog's Remove) releases a clean copy
//   and keeps one with work. So nothing with commits or changes is deleted
//   unless the person typed the discard twice. A quit inside a clean copy
//   releases it (status, then release, no dialog: probe 4) within the exit
//   budget; a binary that is not trusted runs nothing (`next(e)`: the
//   engine keeps a mod's copy).
// - At a launch-time or resumed ask (`--worktree coroh-<8 hex>`, `--resume
//   ID --worktree ...`), and any session ask of such a name that `/coroh
//   worktree` did not arm, the hook answers a copy coroh recorded under that
//   name, through `coroh workspace add --existing` (which makes nothing and
//   refuses a `from` in another repository); with no such copy it passes the
//   ask on. It stores no session id there (a provisional one, probe 1).
// - At the start of every session, each copy coroh kept (a quit chose Keep,
//   or the person left it) is named in one transcript line (`$.ui.log`,
//   never sent to a model): where it is, what it holds, how to open or
//   remove it. That look at the data folder is the one thing the mod does in
//   a session that never shares or joins; it shows nothing when coroh kept
//   no worktree.
// - Every `coroh workspace` run that succeeds sweeps what releases left in
//   `<data>/trash`; the start runs the sweep on its own when only trash is
//   left, and whenever `<data>/clone` holds a `.making-` staging folder a
//   stopped `/coroh clone` left (the sweep deletes it under its room's lock;
//   a finished copy is never listed or touched).
// - A base repository that is a coroh clone (`/coroh clone`) is refused by
//   the one-shot (`clone_base`): its worktree would write the files the copy
//   left out. The hook answers WT_CLONE_BASE.
// - One session at a time works in a copy. Each one-shot gets `--pid` (this
//   Claude Code process, `CLAUDE_PID` from `$.process.hookEnv()`): the
//   session that enters a copy holds it, and leaving lets go (`coroh
//   workspace hold --drop`). While another live session holds a copy, the
//   move and a reopen are refused (WT_IN_USE), the start says it is in use
//   instead of offering to open it, and a release keeps it, discard or not.
//   The engine leaves this check to the mod for a mod's copies.
// - `coroh workspace add` writes its record before anything else, marked as
//   being made. A run stopped part way (the hook's time ran out, Claude Code
//   was killed) is cleared by the next `/coroh worktree` for that room, or
//   at the next start (a `release`), which says so.

import { age } from './code'
import { readState, resolveBin } from './daemon'
import { S, getRoom, getWorkspace, setRoom, setWorkspace } from './shared'
import type { $T, Armed } from './shared'
import type { CorohWorkspace } from '../types'

// ---- Fixed texts ---------------------------------------------------------------------

export const WORKTREE_USAGE = 'usage: /coroh worktree [leave | discard]'
export const WT_NOT_JOINED = 'not in a room: /coroh worktree works once you have joined a room and been let in; nothing was moved'
export const WT_NO_REPO = 'this session has no repository; coroh cannot make a worktree for it yet'
export const WT_DIFFERENT_REPO = "this session's folder is not in the repository it joined the room with; coroh did not move it"
export const WT_IN_WORKTREE = 'this session is already in a worktree; coroh did not move it'
export const WT_NO_DATA = 'coroh could not find its data folder; nothing was moved'
export const WT_FAILED = 'the session could not be moved into a worktree; nothing was moved'
export const WT_NOT_COROHS = 'the session moved into a worktree that coroh did not make; coroh made nothing'
/**
 * The one-shot's `clone_base`: the session's repository is a copy coroh made
 * of a host's code (`/coroh clone`), whose withheld files a full checkout
 * would write.
 */
export const WT_CLONE_BASE =
  "this folder is a copy coroh made of a host's code, and a worktree of it would write the files the copy left out; nothing was moved"
/** Another live session holds the copy (the move, a reopen). */
export const WT_IN_USE = "another Claude Code session is working in coroh's worktree for this room; nothing was moved"
/** A refusal of the one-shot `coroh workspace add`, by its fixed code. */
export function wtMakeFailed(code: string): string {
  return `coroh could not make the worktree (${code}); nothing was moved`
}
export function wtAlreadyMoved(path: string): string {
  return `this session already works in coroh's worktree at ${path}`
}
/** The `cd` command for a folder, quoted for a POSIX shell. */
export function cdCommand(path: string): string {
  return `cd '${path.replace(/'/g, `'\\''`)}'`
}
/** The desktop notice (plan §6.3): shown on every surface, harmless in a terminal. */
export function cdNotice(path: string, branch: string): string {
  return (
    `This session now works in ${path} on branch ${branch}. ` +
    `Your own shell (! commands) and the Changes panel may still be in the old folder: run ${cdCommand(path)}`
  )
}
/** The answer after a move. `linked`: the session was in a linked worktree of `root`. */
export function wtMoved(m: NonNullable<CorohWorkspace['moved']>, root: string, linked: boolean): string {
  const from = linked
    ? ` This session's folder was the linked worktree ${m.from} of the repository at ${root}, so the new worktree starts from that worktree's HEAD.`
    : ''
  return (
    `${cdNotice(m.path, m.branch)}\n` +
    `It starts at your own HEAD (${m.revision.slice(0, 7)}) and holds committed files only: your uncommitted edits stay in ${m.from}.` +
    from
  )
}
/** The answer after a move into the worktree coroh kept for this room (`/coroh worktree` again, after a leave). */
export function wtReentered(m: NonNullable<CorohWorkspace['moved']>): string {
  return `${cdNotice(m.path, m.branch)}\nIt is the worktree coroh kept for this room, with everything you left in it.`
}
export const CD_COPIED = 'cd command copied'
export const CD_NOT_COPIED = 'could not copy here: select the cd command above'

// ---- Paths -----------------------------------------------------------------------------

/** `p` without a trailing slash, and without macOS's `/private` before `/var`, `/tmp` or `/etc`. */
function norm(p: string): string {
  const q = p.length > 1 ? p.replace(/\/+$/, '') : p
  return /^\/private\/(var|tmp|etc)(\/|$)/.test(q) ? q.slice('/private'.length) : q
}

/** Whether `child` is `parent` or inside it (both absolute, no `.` or `..` part). */
export function within(child: string, parent: string): boolean {
  if (!child.startsWith('/') || !parent.startsWith('/')) return false
  if (/(^|\/)\.\.?(\/|$)/.test(child) || /(^|\/)\.\.?(\/|$)/.test(parent)) return false
  const c = norm(child)
  const p = norm(parent)
  return c === p || c.startsWith(p === '/' ? '/' : `${p}/`)
}

// ---- The record --------------------------------------------------------------------------

/**
 * At a join: keep the repository it named (the same `$.session.repo().root`
 * `guestRepo` sends), with this session's id. A move already recorded for
 * this session is kept (the session may still be in it).
 */
export async function recordRepo($: $T, repoRoot: string | undefined): Promise<void> {
  let session: string
  try {
    session = await $.session.id()
  } catch {
    return
  }
  await setWorkspace($, held => {
    if (!repoRoot) return held?.session === session && held.moved ? { session, moved: held.moved } : null
    const moved = held?.session === session ? held.moved : undefined
    return { session, repoRoot, ...(moved ? { moved } : {}) }
  }).catch(() => undefined)
}

/** The repository to guard by: the record of this session, else `$.session.repo()` read now. */
async function recordedRepo($: $T, session: string): Promise<{ root: string | undefined; held: CorohWorkspace | null }> {
  const held = await getWorkspace($).catch(() => null)
  if (held?.session === session && held.repoRoot) return { root: held.repoRoot, held }
  try {
    const repo = await $.session.repo()
    const root = typeof repo?.root === 'string' && repo.root.startsWith('/') ? repo.root : undefined
    return { root, held: held?.session === session ? held : null }
  } catch {
    return { root: undefined, held: held?.session === session ? held : null }
  }
}

// ---- The move ----------------------------------------------------------------------------

const ROOM8 = /^[0-9a-f]{8}/

/**
 * `/coroh worktree`, `/coroh worktree leave` and `/coroh worktree discard`
 * (register.tsx lets `leave` run from any origin; the rest are the
 * person's). Any other words are the usage line and end a pending discard.
 */
export async function worktreeCommand($: $T, words: readonly string[]): Promise<string> {
  if (words.length === 1 && words[0] === 'discard') return discardCommand($)
  S.pendingDiscard = undefined
  if (words.length === 1 && words[0] === 'leave') return leaveCommand($)
  if (words.length > 0) return WORKTREE_USAGE
  return moveCommand($)
}

async function moveCommand($: $T): Promise<string> {
  // Joined, and the room's id (the host's endpoint) for the name.
  if (S.mode !== 'guest' || !S.conn) return WT_NOT_JOINED
  const view = await getRoom($).catch(() => null)
  if (view?.role !== 'guest' || view.state !== 'joined') return WT_NOT_JOINED
  const st = await readState($, S.conn)
  const hostId = typeof st?.host?.id === 'string' ? st.host.id : ''
  if (st?.state !== 'joined' || !ROOM8.test(hostId)) return WT_NOT_JOINED
  const name = `coroh-${hostId.slice(0, 8)}`

  const session = await $.session.id()
  const { root, held } = await recordedRepo($, session)
  if (!root) return WT_NO_REPO

  // The binary: an untrusted override runs nothing (the usual trust sentence).
  const resolved = await wsBin($)
  if ('answer' in resolved) {
    if (resolved.untrusted) S.pendingTrust = resolved.untrusted
    return resolved.answer
  }

  let cwd: string
  try {
    cwd = await $.session.cwd()
  } catch {
    return WT_FAILED
  }
  if (held?.moved && within(cwd, held.moved.path)) return wtAlreadyMoved(held.moved.path)

  // The session's folder: in the recorded repository's main checkout, or in
  // one of its linked worktrees (then that worktree is where the copy starts).
  const folders = [root]
  let linked = false
  if (!within(cwd, root)) {
    let copy
    try {
      copy = await $.vcs.detect({ path: cwd })
    } catch {
      copy = null
    }
    const main = copy?.mainRoot ?? copy?.root
    if (!copy || typeof copy.root !== 'string' || typeof main !== 'string' || norm(main) !== norm(root) || !within(cwd, copy.root)) {
      return WT_DIFFERENT_REPO
    }
    folders.push(copy.root)
    linked = true
  }

  let dataDir: string | undefined
  let pid: string | undefined
  try {
    const env = await $.process.hookEnv()
    dataDir = typeof env.CLAUDE_PLUGIN_DATA === 'string' && env.CLAUDE_PLUGIN_DATA.startsWith('/') ? env.CLAUDE_PLUGIN_DATA : undefined
    pid = pidOf(env)
  } catch {
    dataDir = undefined
  }
  if (!dataDir) return WT_NO_DATA

  const armed: Armed = { name, bin: resolved.bin.path, dataDir, folders, ...(pid ? { pid } : {}) }
  S.pendingMove = armed
  let ran
  try {
    ran = await $.tool.call({ tool: 'EnterWorktree', name })
  } catch {
    return armed.refused ?? WT_FAILED
  } finally {
    S.pendingMove = undefined
  }
  if ('deny' in ran && typeof ran.deny === 'string') return armed.refused ?? WT_FAILED
  if (ran.isError) {
    if (typeof ran.text === 'string' && ran.text.includes('Already in a worktree session')) return WT_IN_WORKTREE
    return armed.refused ?? WT_FAILED
  }
  const made = armed.made
  if (!made) return WT_NOT_COROHS
  await setWorkspace($, () => ({ session, repoRoot: root, moved: made })).catch(() => undefined)
  return armed.existing ? wtReentered(made) : wtMoved(made, root, linked)
}

/** Each fixed reason the hook refuses an armed ask with. */
function refuse(armed: Armed, text: string): { deny: string } {
  armed.refused = text
  return { deny: text }
}

/** The one-shot's answer, checked: a copy under `<data>/wt/<name>`, a `coroh/` branch, a 40-hex revision. */
function parseAdded(stdout: string, name: string): { path: string; branch: string; revision: string } | undefined {
  let v: any
  try {
    v = JSON.parse(stdout.trim().split('\n').pop() ?? '')
  } catch {
    return undefined
  }
  const { path, branch, revision } = v ?? {}
  if (typeof path !== 'string' || !path.startsWith('/') || !path.endsWith(`/wt/${name}`) || /(^|\/)\.\.?(\/|$)/.test(path)) return undefined
  if (typeof branch !== 'string' || !/^coroh\/[a-z0-9-]{1,60}$/.test(branch)) return undefined
  if (typeof revision !== 'string' || !/^[0-9a-f]{40}$/.test(revision)) return undefined
  return { path, branch, revision }
}

type IsolateIn = { name: string; from: string; for: 'agent' | 'session' }
type IsolateOut = { path: string; vcs: string; branch?: string; revision?: string } | { deny: string }

/**
 * The `vcs.isolate` hook (registered in `register()`). Untouched unless the
 * command armed it and the ask is the session's, under the armed name: a
 * session that is not moving, a subagent's ask and any other name go to
 * `next(e)` before anything is read.
 */
export async function isolateHook<E extends IsolateIn, R>($: $T, e: E, next: (e: E) => Promise<R>): Promise<R | IsolateOut> {
  const armed = S.pendingMove
  if (!armed) return e.for === 'session' && COPY_NAME.test(e.name) ? reopen($, e, next) : next(e)
  if (e.for !== 'session' || e.name !== armed.name) return next(e)
  try {
    if (typeof e.from !== 'string' || !armed.folders.some(f => within(e.from, f))) return refuse(armed, WT_DIFFERENT_REPO)
    let r
    try {
      // The person's own move: as long as $.process.run allows (a first
      // checkout of a large repository takes a while). A run stopped at the
      // limit leaves a record the next one clears.
      r = await $.process.run(
        [armed.bin, 'workspace', 'add', '--data-dir', armed.dataDir, '--name', armed.name, '--from', e.from, ...(armed.pid ? ['--pid', armed.pid] : [])],
        { timeoutMs: 600_000 },
      )
    } catch {
      return refuse(armed, WT_FAILED)
    }
    if (r.exitCode !== 0) {
      let code = ''
      try {
        code = String(JSON.parse(r.stdout.trim().split('\n').pop() ?? '')?.error ?? '')
      } catch {
        code = ''
      }
      if (code === 'in_use') return refuse(armed, WT_IN_USE)
      if (code === 'clone_base') return refuse(armed, WT_CLONE_BASE)
      return refuse(armed, wtMakeFailed(/^[a-z_]{1,40}$/.test(code) ? code : `exit ${r.exitCode}`))
    }
    const added = parseAdded(r.stdout, armed.name)
    if (!added) return refuse(armed, wtMakeFailed('bad_answer'))
    armed.made = { ...added, from: e.from }
    if (lastJson(r.stdout)?.existing === true) armed.existing = true
    return { path: added.path, vcs: 'coroh', branch: added.branch, revision: added.revision }
  } catch {
    // A hook that throws is skipped, and the engine would then make its own
    // worktree under coroh's name: refuse instead.
    return refuse(armed, WT_FAILED)
  }
}

/** The pane's `Copy cd command`: exactly the `cd` line onto the pressing surface's clipboard. */
export async function copyCd($: $T, surface: Parameters<$T['ui']['copy']>[0]['surface']): Promise<void> {
  const ws = await getWorkspace($).catch(() => null)
  if (!ws?.moved) return
  let copied = false
  try {
    copied = (await $.ui.copy({ text: cdCommand(ws.moved.path), surface })).isCopied === true
  } catch {
    copied = false
  }
  await setRoom($, v => (v ? { ...v, notice: copied ? CD_COPIED : CD_NOT_COPIED } : v))
}

// ---- Leaving, quitting, resuming (C9b) ------------------------------------------------

/** The name of every worktree coroh makes: `coroh-<room8>`. Anything else is not coroh's. */
export const COPY_NAME = /^coroh-[0-9a-f]{8}$/
/** A branch name shown only where it is one plain token (as the engine shows one). */
const SAFE_BRANCH = /^[A-Za-z0-9._/@#:+-]{1,100}$/
/** What the engine gives a hook it asks at exit (probe 4: the session.end budget). */
const EXIT_MS = 1200

export const WT_NOT_IN_COPY = 'this session is not in a worktree coroh made; nothing changed'
export const WT_LEAVE_FAILED = 'the session could not leave the worktree; nothing changed'
/** Leave in a session Claude Code reopened in the copy after it stopped (no worktree session to end). */
export const WT_REOPENED =
  "this session was reopened in coroh's worktree after Claude Code stopped, so it can't go back from here; nothing changed. " +
  'Quit, then start Claude Code in your repository.'
export const DISCARD_TOO_SOON =
  'nothing was removed: this /coroh worktree discard came less than a second after the question it answers, too soon to have been read. ' +
  'Type /coroh worktree discard again to remove the worktree.'
export const DISCARD_CHANGED = 'The worktree changed since you were asked. '
export const DISCARD_FAILED = 'the worktree could not be removed; coroh deleted nothing'
/** `/coroh worktree discard` could not read the worktree. */
export function discardUnread(code: string): string {
  return `coroh could not read the worktree (${code}); nothing was removed`
}
/** ExitWorktree refused: the session did not enter the copy itself (reopened after Claude Code stopped). */
export function wtNotOwner(name: string): string {
  return (
    "this session did not enter coroh's worktree itself (it was reopened after Claude Code stopped), so it can't remove it from here; nothing was removed. " +
    `Quit, then start Claude Code in your repository with --worktree ${name}: there, /coroh worktree discard removes it.`
  )
}
/** `vcs.status` could not read the copy (the engine keeps it, or asks). */
export function statusUnknown(code: string): string {
  return `coroh could not read its worktree (${code})`
}
/** `vcs.release` kept a copy with work, by the one-shot's answer. */
export function keptWork(branch: string | undefined): string {
  return branch ? `it has changes on branch ${branch}` : 'it has changes'
}
/** The same, for an `isDiscard` that was not the person's two-step discard. */
export function keptUnasked(branch: string | undefined): string {
  return `${keptWork(branch)}; coroh removes work only when you type /coroh worktree discard twice inside the worktree`
}
/** `vcs.release` could not run or check the copy. */
export function keptFailed(code: string): string {
  return `coroh could not check its worktree (${code}), so it is kept`
}
/** `vcs.release` and `vcs.status` for a copy another live session holds. */
export const KEPT_IN_USE = 'another Claude Code session is working in it, so it is kept'
export const STATUS_IN_USE = "another Claude Code session is working in coroh's worktree"
/** `/coroh worktree discard` of a copy another live session holds. */
export function discardInUse(c: Here): string {
  return `another Claude Code session is working in coroh's worktree at ${c.path}, so coroh will not remove it; nothing was removed`
}
/** The start: a copy another live session holds is named, not offered. */
export function inUseNotice(c: Here): string {
  return `coroh's worktree at ${c.path} is in use by another Claude Code session.`
}
/** The start: a copy whose `coroh workspace add` was stopped part way, now cleared. */
export function unfinishedCleared(c: Here): string {
  return `coroh removed a worktree it had not finished making at ${c.path} (its run was stopped part way); nothing of yours was in it.`
}

/** Where ExitWorktree put the session, when it says so (an absolute folder). */
function restored(result: unknown): string | undefined {
  const r = result as { restoredCwd?: unknown; originalCwd?: unknown } | undefined
  const p = typeof r?.restoredCwd === 'string' ? r.restoredCwd : r?.originalCwd
  return typeof p === 'string' && p.startsWith('/') && !/[\u0000-\u001f\u007f]/.test(p) ? p : undefined
}

/** "the shell may still be in the worktree: run cd …", after the session left it. */
function backNotice(back: string | undefined): string {
  return back ? `\nYour own shell (! commands) and the Changes panel may still be in the worktree: run ${cdCommand(back)}` : ''
}

export function wtLeft(c: Here, branch: string | undefined, back: string | undefined): string {
  const where = back ? ` and is back in ${back}` : ''
  const on = branch ? ` on branch ${branch}` : ''
  return (
    `This session left coroh's worktree${where}. The worktree stays at ${c.path}${on}, with everything in it. ` +
    `Start Claude Code in your repository with --worktree ${c.name} to open it again; there, /coroh worktree discard removes it.` +
    backNotice(back)
  )
}

/** What a worktree holds that removing it loses: "3 commits beyond where it started and 2 changed files", or undefined. */
function holds(st: WsSt): string | undefined {
  const parts: string[] = []
  const n = st.unpublished
  if (n > 0 || st.unpublishedMore) parts.push(`${n}${st.unpublishedMore ? '+' : ''} commit${n === 1 && !st.unpublishedMore ? '' : 's'} beyond where it started`)
  const k = st.changes.length
  if (st.dirty) parts.push(k === 0 ? 'uncommitted changes' : `${k}${st.changesMore ? '+' : ''} changed file${k === 1 && !st.changesMore ? '' : 's'}`)
  if (parts.length === 0 && st.head && st.base && st.head !== st.base) parts.push(`a checkout moved to ${st.head.slice(0, 7)}`)
  return parts.length ? parts.join(' and ') : undefined
}

export function discardConsent(c: Here, st: WsSt): string {
  const what = holds(st)
  const branch = st.recordedBranch ? ` and its branch ${st.recordedBranch}` : ' and its branch'
  return (
    `/coroh worktree discard removes coroh's worktree at ${c.path}${branch}` +
    (what ? `, with ${what}: they will be lost.` : '. It holds no changes and no commits of its own.') +
    ' Type /coroh worktree discard again to remove it.'
  )
}

export function discarded(c: Here, back: string | undefined): string {
  return `coroh removed the worktree at ${c.path} and its branch${back ? `; this session is back in ${back}` : ''}.` + backNotice(back)
}

export function discardKept(c: Here, code: string, back: string | undefined): string {
  return `the session left the worktree, but coroh kept it at ${c.path} (${code}); nothing was removed.` + backNotice(back)
}

/** The start's line for one copy coroh kept (plan §6.4): where it is, what it holds, how to open or remove it. */
export function keptNotice(c: Here, st: WsSt | undefined): string {
  const open = `Start Claude Code in your repository with --worktree ${c.name} to open it`
  if (!st) return `coroh kept a worktree at ${c.path}. ${open}.`
  const branch = st.branch ?? st.recordedBranch
  const on = branch ? ` on branch ${branch}` : ''
  const what = holds(st)
  if (!what) return `coroh kept a worktree at ${c.path}${on}; it holds no changes and no commits of its own. ${open}; quitting there removes it.`
  return `coroh kept a worktree with your work at ${c.path}${on}: ${what}. ${open}; there, /coroh worktree discard removes it.`
}

/** A copy coroh made, by its derived folder. */
type Here = { name: string; path: string; dataDir: string }

/** The one-shot's status, checked. */
type WsSt = {
  exists: boolean
  branch?: string
  recordedBranch?: string
  head?: string
  base?: string
  dirty: boolean
  changes: { path: string; state: 'modified' | 'added' | 'deleted' | 'untracked' | 'conflict' }[]
  changesMore: boolean
  unpublished: number
  unpublishedMore: boolean
  /** Where the recorded branch points now. */
  recordedTip?: string
  /** Another live Claude Code session holds the copy. */
  inUse: boolean
  /** `coroh workspace add` did not finish making it. */
  unfinished: boolean
  releasable: boolean
}

const HEX40 = /^[0-9a-f]{40}$/
const STATES = ['modified', 'added', 'deleted', 'untracked', 'conflict'] as const

/** The data folder (`CLAUDE_PLUGIN_DATA`), absolute, or undefined. */
export async function dataFolder($: $T): Promise<string | undefined> {
  try {
    const env = await $.process.hookEnv()
    const d = env.CLAUDE_PLUGIN_DATA
    return typeof d === 'string' && d.startsWith('/') && !/(^|\/)\.\.?(\/|$)/.test(d) ? d.replace(/\/+$/, '') : undefined
  } catch {
    return undefined
  }
}

/** `CLAUDE_PID` from a hook environment: this Claude Code process, as the one-shots' `--pid`. */
function pidOf(env: Record<string, string>): string | undefined {
  const p = env.CLAUDE_PID
  return typeof p === 'string' && /^[1-9][0-9]{0,9}$/.test(p) ? p : undefined
}

/** `['--pid', CLAUDE_PID]`, or nothing when the engine gives none. */
async function pidArgs($: $T): Promise<string[]> {
  try {
    const p = pidOf(await $.process.hookEnv())
    return p ? ['--pid', p] : []
  } catch {
    return []
  }
}

/**
 * The installed binary this load last verified for a workspace run: the
 * exit has little time to hash it again. An override (COROH_BIN, the
 * bin_path option) is not kept: its trust is read again each time, which
 * costs nothing.
 */
let memoBin: string | undefined

/** resolveBin, keeping a verified installed binary for the hooks the engine asks at exit. */
async function wsBin($: $T): Promise<{ bin: { path: string } } | { answer: string; untrusted?: string }> {
  const r = await resolveBin($)
  if ('bin' in r && !r.bin.isOverride) memoBin = r.bin.path
  return r
}

/** For the exit's hooks: a trusted binary, or undefined when none is. */
async function exitBin($: $T): Promise<string | undefined> {
  const r = await (memoBin ? resolveOverride($) : wsBin($))
  return r && 'bin' in r ? r.bin.path : undefined
}

/** With an installed binary already verified: resolveBin again only if an override is set (its trust is cheap to read). */
async function resolveOverride($: $T): Promise<{ bin: { path: string } } | { answer: string } | undefined> {
  const env = (await $.env.get('COROH_BIN').catch(() => undefined)) ?? ''
  if (env || S.options.bin_path) return resolveBin($)
  return memoBin ? { bin: { path: memoBin } } : undefined
}

/** A one-shot's fixed error code from its JSON, else `exit N`. */
function oneShotCode(r: { exitCode: number; stdout: string }): string {
  try {
    const code = JSON.parse(r.stdout.trim().split('\n').pop() ?? '')?.error
    if (typeof code === 'string' && /^[a-z_]{1,40}$/.test(code)) return code
  } catch {
    // Not JSON.
  }
  return `exit ${r.exitCode}`
}

function lastJson(stdout: string): any {
  try {
    return JSON.parse(stdout.trim().split('\n').pop() ?? '')
  } catch {
    return undefined
  }
}

/** `coroh workspace status` for `name`, checked; or the reason it gave none. */
async function wsStatus($: $T, bin: string, dataDir: string, name: string, timeoutMs: number): Promise<{ ok: WsSt } | { code: string }> {
  let r
  try {
    r = await $.process.run([bin, 'workspace', 'status', '--data-dir', dataDir, '--name', name, ...(await pidArgs($))], { cwd: dataDir, timeoutMs })
  } catch {
    return { code: 'no_run' }
  }
  if (r.exitCode !== 0) return { code: oneShotCode(r) }
  const v = lastJson(r.stdout)
  if (typeof v?.exists !== 'boolean' || typeof v.dirty !== 'boolean' || typeof v.unpublished !== 'number') return { code: 'bad_answer' }
  const changes = (Array.isArray(v.changes) ? v.changes : [])
    .filter((c: any) => typeof c?.path === 'string' && c.path.length > 0 && c.path.length <= 4096 && STATES.includes(c.state))
    .slice(0, 100)
    .map((c: any) => ({ path: c.path as string, state: c.state as WsSt['changes'][number]['state'] }))
  return {
    ok: {
      exists: v.exists,
      ...(typeof v.branch === 'string' && SAFE_BRANCH.test(v.branch) ? { branch: v.branch } : {}),
      ...(typeof v.recorded_branch === 'string' && SAFE_BRANCH.test(v.recorded_branch) ? { recordedBranch: v.recorded_branch } : {}),
      ...(typeof v.head === 'string' && HEX40.test(v.head) ? { head: v.head } : {}),
      ...(typeof v.base === 'string' && HEX40.test(v.base) ? { base: v.base } : {}),
      dirty: v.dirty,
      changes,
      changesMore: v.changes_more === true,
      unpublished: Math.max(0, Math.floor(v.unpublished)),
      unpublishedMore: v.unpublished_more === true,
      ...(typeof v.recorded_tip === 'string' && HEX40.test(v.recorded_tip) ? { recordedTip: v.recorded_tip } : {}),
      inUse: v.in_use === true,
      unfinished: v.unfinished === true,
      releasable: v.releasable === true,
    },
  }
}

/** What a discard's second step must find unchanged. */
function seenOf(st: WsSt): string {
  return JSON.stringify([
    st.exists,
    st.head ?? '',
    st.branch ?? '',
    st.recordedTip ?? '',
    st.dirty,
    st.changes.length,
    st.changesMore,
    st.unpublished,
    st.unpublishedMore,
  ])
}

/** The coroh copy this session works in, from its folder: `<data>/wt/coroh-<8 hex>` or a folder in it. */
async function here($: $T): Promise<Here | undefined> {
  const dataDir = await dataFolder($)
  if (!dataDir) return undefined
  let cwd: string
  try {
    cwd = await $.session.cwd()
  } catch {
    return undefined
  }
  const wt = `${dataDir}/wt`
  if (!within(cwd, wt)) return undefined
  const name = norm(cwd).slice(norm(wt).length + 1).split('/')[0] ?? ''
  if (!COPY_NAME.test(name)) return undefined
  return { name, path: `${wt}/${name}`, dataDir }
}

/**
 * The session left the copy at `path` (or it is gone): the record keeps no
 * move into it. The same copy by its folder, or by its `wt/coroh-…` tail
 * (one path may be spelled through a symlink, as `/var` and `/private/var`).
 */
async function forget($: $T, path: string): Promise<void> {
  const tail = (p: string) => {
    const parts = norm(p).split('/')
    const name = parts.at(-1) ?? ''
    return parts.at(-2) === 'wt' && COPY_NAME.test(name) ? `wt/${name}` : undefined
  }
  await setWorkspace($, v => {
    if (!v?.moved) return v
    const same = (within(v.moved.path, path) && within(path, v.moved.path)) || (tail(path) !== undefined && tail(path) === tail(v.moved.path))
    if (!same) return v
    return v.repoRoot ? { session: v.session, repoRoot: v.repoRoot } : null
  }).catch(() => undefined)
}

/** The session left the copy: this Claude Code process lets go of it (best effort). */
async function letGo($: $T, c: Here): Promise<void> {
  const pid = await pidArgs($)
  if (pid.length === 0) return
  const bin = await exitBin($).catch(() => undefined)
  if (!bin) return
  await $.process
    .run([bin, 'workspace', 'hold', '--data-dir', c.dataDir, '--name', c.name, ...pid, '--drop'], { cwd: c.dataDir, timeoutMs: 20_000 })
    .catch(() => undefined)
}

/** `/coroh worktree leave`, from any origin: ExitWorktree `keep`; the copy stays as it is. */
async function leaveCommand($: $T): Promise<string> {
  const c = await here($)
  if (!c) return WT_NOT_IN_COPY
  let ran
  try {
    ran = await $.tool.call({ tool: 'ExitWorktree', action: 'keep' })
  } catch {
    return WT_LEAVE_FAILED
  }
  if ('deny' in ran && typeof ran.deny === 'string') return WT_LEAVE_FAILED
  if (ran.isError) return typeof ran.text === 'string' && ran.text.includes('No-op') ? WT_REOPENED : WT_LEAVE_FAILED
  const result = (ran as { result?: { worktreeBranch?: unknown } }).result
  const branch = typeof result?.worktreeBranch === 'string' && SAFE_BRANCH.test(result.worktreeBranch) ? result.worktreeBranch : undefined
  await forget($, c.path)
  await letGo($, c)
  return wtLeft(c, branch, restored(result))
}

/**
 * `/coroh worktree discard` from the person (register.tsx has checked the
 * origin): the first run shows what would be lost and sets the pending
 * step; the next, one second to five minutes later, for the same worktree
 * and with what it holds unchanged, removes it.
 */
async function discardCommand($: $T): Promise<string> {
  const pending = S.pendingDiscard
  S.pendingDiscard = undefined
  const c = await here($)
  if (!c) return WT_NOT_IN_COPY
  const resolved = await wsBin($)
  if ('answer' in resolved) {
    if (resolved.untrusted) S.pendingTrust = resolved.untrusted
    return resolved.answer
  }
  const at = await $.clock.now()
  const step = pending && pending.name === c.name ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    S.pendingDiscard = { ...pending, at }
    return DISCARD_TOO_SOON
  }
  const got = await wsStatus($, resolved.bin.path, c.dataDir, c.name, 20_000)
  if ('code' in got) return discardUnread(got.code)
  if (got.ok.inUse) return discardInUse(c)
  let lead = ''
  if (pending && step === 'ok') {
    if (seenOf(got.ok) === pending.seen) return discardNow($, c)
    lead = DISCARD_CHANGED
  }
  S.pendingDiscard = { name: c.name, at, seen: seenOf(got.ok) }
  return lead + discardConsent(c, got.ok)
}

/** The second step: ExitWorktree `remove` while `S.discarding` names this copy. */
async function discardNow($: $T, c: Here): Promise<string> {
  const armed: NonNullable<typeof S.discarding> = { name: c.name }
  S.discarding = armed
  let ran
  try {
    ran = await $.tool.call({ tool: 'ExitWorktree', action: 'remove', discard_changes: true })
  } catch {
    ran = undefined
  } finally {
    S.discarding = undefined
  }
  if (!ran || ('deny' in ran && typeof ran.deny === 'string')) {
    if (!armed.released) return DISCARD_FAILED
    await forget($, c.path)
    return discarded(c, undefined)
  }
  if (ran.isError) {
    const text = typeof ran.text === 'string' ? ran.text : ''
    // Each way the session stands in coroh's copy (`here`) without having
    // entered it in this run of Claude Code: a resume put it there (after a
    // hard kill, `--resume ID` alone: the engine "will not remove" a mod's
    // copy it can't check).
    if (text.includes('not the owner') || text.includes('No-op') || text.includes('will not remove')) return wtNotOwner(c.name)
    return armed.released ? discarded(c, undefined) : DISCARD_FAILED
  }
  const back = restored((ran as { result?: unknown }).result)
  await forget($, c.path)
  if (armed.released) return discarded(c, back)
  return discardKept(c, armed.code ?? 'not_asked', back)
}

type CopyAsk = { name: string; path: string; agentId?: string }

/**
 * `vcs.status` for coroh's copies (registered with `{ vcs: 'coroh' }`):
 * the one-shot's status as the engine reads it. A name that is not coroh's,
 * no data folder or no trusted binary passes on (`next(e)`: unknown, so the
 * engine keeps the copy); a one-shot that fails is `{ unknown }`.
 */
export async function statusHook<E extends Partial<CopyAsk>, R>($: $T, e: E, next: (e: E) => Promise<R>): Promise<R | any> {
  if (typeof e.name !== 'string' || !COPY_NAME.test(e.name) || e.agentId !== undefined) return next(e)
  const dataDir = await dataFolder($)
  const bin = dataDir ? await exitBin($).catch(() => undefined) : undefined
  if (!dataDir || !bin) return next(e)
  const got = await wsStatus($, bin, dataDir, e.name, EXIT_MS)
  if ('code' in got) return { unknown: statusUnknown(got.code) }
  const st = got.ok
  // Gone: nothing is lost by its removal (and releasing it is released).
  if (!st.exists) return { changes: [], unpublished: 0 }
  // Another live session works there: unknown, so the engine keeps it.
  if (st.inUse) return { unknown: STATUS_IN_USE }
  const changes = st.changes.length > 0 || !st.dirty ? st.changes : [{ path: '.', state: 'modified' as const }]
  return {
    changes,
    unpublished: st.unpublished + (st.unpublishedMore ? 1 : 0),
    ...(st.head ? { revision: st.head } : {}),
  }
}

/**
 * `vcs.release` for coroh's copies (registered with `{ vcs: 'coroh' }`):
 * the one-shot release, with `--discard` only while the person's two-step
 * `/coroh worktree discard` runs for this copy. Its answer: released, or
 * kept with a fixed reason. Run from the data folder (the session may still
 * stand in the copy).
 */
export async function releaseHook<E extends CopyAsk & { isDiscard?: boolean }, R>($: $T, e: E, next: (e: E) => Promise<R>): Promise<R | any> {
  if (typeof e.name !== 'string' || !COPY_NAME.test(e.name) || e.agentId !== undefined || typeof e.path !== 'string') return next(e)
  const armed = S.discarding?.name === e.name ? S.discarding : undefined
  const dataDir = await dataFolder($)
  const bin = dataDir ? await exitBin($).catch(() => undefined) : undefined
  if (!dataDir || !bin) return next(e)
  const argv = [bin, 'workspace', 'release', '--data-dir', dataDir, '--name', e.name, '--path', e.path, ...(armed ? ['--discard'] : []), ...(await pidArgs($))]
  const kept = (code: string) => {
    if (armed) armed.code = code
    return { kept: keptFailed(code) }
  }
  let r
  try {
    r = await $.process.run(argv, { cwd: dataDir, timeoutMs: armed ? 20_000 : EXIT_MS })
  } catch {
    return kept('no_run')
  }
  if (r.exitCode !== 0) return kept(oneShotCode(r))
  const v = lastJson(r.stdout)
  if (v?.released === true) {
    if (armed) armed.released = true
    await forget($, e.path)
    return { isReleased: true as const }
  }
  if (v?.released === false && v.in_use === true) {
    if (armed) armed.code = 'in_use'
    return { kept: KEPT_IN_USE }
  }
  if (v?.released === false) {
    if (armed) armed.code = 'kept'
    const branch = typeof v.branch === 'string' && SAFE_BRANCH.test(v.branch) ? v.branch : undefined
    return { kept: e.isDiscard && !armed ? keptUnasked(branch) : keptWork(branch) }
  }
  return kept('bad_answer')
}

/**
 * An ask that `/coroh worktree` did not arm, for the session, under a name
 * of coroh's (a launch's `--worktree coroh-…`, a resume's, a re-entry by
 * name): the copy coroh recorded under that name, if there is one and the
 * asking folder is in its repository; else the ask passes on. Makes nothing.
 */
async function reopen<E extends IsolateIn, R>($: $T, e: E, next: (e: E) => Promise<R>): Promise<R | IsolateOut> {
  try {
    const dataDir = await dataFolder($)
    if (!dataDir || typeof e.from !== 'string' || !e.from.startsWith('/')) return next(e)
    const copy = `${dataDir}/wt/${e.name}`
    if (!(await $.fs.exists(`${copy}.json`)) || !(await $.fs.exists(`${copy}/.git`))) return next(e)
    const r0 = await wsBin($)
    if ('answer' in r0) return next(e)
    const r = await $.process.run(
      [r0.bin.path, 'workspace', 'add', '--existing', '--data-dir', dataDir, '--name', e.name, '--from', e.from, ...(await pidArgs($))],
      { cwd: dataDir, timeoutMs: 20_000 },
    )
    // Another live session works there: refused, not passed on (the engine
    // would make a worktree of its own under coroh's name).
    if (r.exitCode !== 0 && oneShotCode(r) === 'in_use') return { deny: WT_IN_USE }
    if (r.exitCode !== 0) return next(e)
    const added = parseAdded(r.stdout, e.name)
    if (!added || lastJson(r.stdout)?.existing !== true) return next(e)
    return { path: added.path, vcs: 'coroh', branch: added.branch, revision: added.revision }
  } catch {
    return next(e)
  }
}

/** Kept copies are named once per load of the mod. */
let toldKept = false

/**
 * At a session's start: one transcript line for each copy coroh kept
 * (`keptNotice`), and the trash sweep when only trash is left. Shown to the
 * person only (`$.ui.log` is never sent to a model); every value is this
 * machine's own. Silent when coroh kept nothing.
 */
export async function tellKept($: $T): Promise<void> {
  if (toldKept) return
  toldKept = true
  const dataDir = await dataFolder($)
  if (!dataDir) return
  const list = async (p: string) => {
    try {
      return await $.fs.list(p)
    } catch {
      return []
    }
  }
  const names = (await list(`${dataDir}/wt`))
    .map(f => /^(coroh-[0-9a-f]{8})\.json$/.exec(f.name)?.[1])
    .filter((n): n is string => typeof n === 'string')
    .sort()
    .slice(0, 10)
  const trash = names.length === 0 ? (await list(`${dataDir}/trash`)).length > 0 : false
  // A staging folder a stopped `/coroh clone` left (clone.ts): the sweep
  // deletes it under its room's lock (a finished copy is never touched).
  const making = (await list(`${dataDir}/clone`)).some(f => f.name.startsWith('.making-'))
  if (names.length === 0 && !trash && !making) return
  const r = await wsBin($)
  const bin = 'bin' in r ? r.bin.path : undefined
  // The copy this session already stands in (a resume into it) needs no word.
  const cwd = await $.session.cwd().catch(() => '')
  if (names.length === 0 || making) {
    if (bin) await $.process.run([bin, 'workspace', 'sweep', '--data-dir', dataDir], { cwd: dataDir, timeoutMs: 60_000 }).catch(() => undefined)
    if (names.length === 0) return
  }
  const pid = await pidArgs($)
  const log = (text: string) => {
    try {
      $.ui.log(text)
    } catch {
      // Nowhere to show it.
    }
  }
  for (const name of names) {
    const c: Here = { name, path: `${dataDir}/wt/${name}`, dataDir }
    if (cwd && within(cwd, c.path)) {
      // A resume into it: this session works there now, so it holds it.
      if (bin && pid.length > 0) {
        await $.process.run([bin, 'workspace', 'hold', '--data-dir', dataDir, '--name', name, ...pid], { cwd: dataDir, timeoutMs: 20_000 }).catch(() => undefined)
      }
      continue
    }
    let st: WsSt | undefined
    if (bin) {
      const got = await wsStatus($, bin, dataDir, name, 20_000)
      if ('ok' in got) st = got.ok
    }
    if (bin && st?.unfinished) {
      // A `coroh workspace add` stopped part way: its release clears it.
      const r = await $.process
        .run([bin, 'workspace', 'release', '--data-dir', dataDir, '--name', name, '--path', c.path, ...pid], { cwd: dataDir, timeoutMs: 20_000 })
        .catch(() => undefined)
      if (r?.exitCode === 0 && lastJson(r.stdout)?.released === true) {
        log(unfinishedCleared(c))
        continue
      }
      const again = await wsStatus($, bin, dataDir, name, 20_000)
      st = 'ok' in again && !again.ok.unfinished ? again.ok : undefined
    }
    // A record whose copy is gone holds nothing to tell of.
    if (st && !st.exists) continue
    if (st?.inUse) {
      log(inUseNotice(c))
      continue
    }
    if (!st && !(await $.fs.exists(`${c.path}/.git`).catch(() => false))) continue
    log(keptNotice(c, st))
  }
}

/**
 * After any ExitWorktree (the model's own too; `next(e)` runs it first and
 * its answer is handed back as it came): a move the record holds into the
 * worktree it left is forgotten, so the pane stops saying the session
 * works there. Reads the record only; a fault changes nothing.
 */
export async function afterExitWorktree<E, R>($: $T, e: E, next: (e: E) => Promise<R>): Promise<R> {
  const out = await next(e)
  try {
    const r = out as { isError?: boolean; result?: { worktreePath?: unknown } } | undefined
    const left = r && !r.isError ? r.result?.worktreePath : undefined
    if (typeof left === 'string' && left.startsWith('/')) {
      const ws = await getWorkspace($)
      if (ws?.moved) await forget($, left)
      // Out of a copy of coroh's (the model's own keep too): let go of it.
      const dataDir = await dataFolder($)
      const wt = dataDir ? `${dataDir}/wt` : undefined
      const name = wt && within(left, wt) ? norm(left).slice(norm(wt).length + 1).split('/')[0] : undefined
      if (dataDir && name && COPY_NAME.test(name)) await letGo($, { name, path: `${wt}/${name}`, dataDir })
    }
  } catch {
    // The pane may say so a while longer; nothing else depends on it.
  }
  return out
}
