// Code sharing, host side (DESIGN.md §10 "Code sharing"): `/coroh code`,
// `/coroh code off`, the pane's Code section switches, and the view of the
// daemon's `code` state, feed events and activity notices.
//
// - Turning a level on is the person's own gesture. The command takes two
//   runs from the person's own Enter or Remote Control (register.tsx checks
//   the origin before this file is reached): the first answers a consent
//   built from GET /v1/sync/preview and sets `S.pendingCode` for this room
//   only; the second, in the same room, posts the grant. The second counts
//   only from one second after the first (two queued lines, or a double
//   press, are not a person who read the consent; each one too soon starts
//   the second over) to five minutes after it (then it asks again), and only
//   if the preview it reads again is the one the consent showed (else it
//   shows the new consent, which becomes the first step). Nothing typed after
//   `/coroh code` turns anything on: the only forms are bare (the gesture)
//   and `off`. A pane switch takes two presses (the first shows its own
//   consent, from the same preview). Through this mod, the model, a guest, a
//   channel or another plugin cannot do either: a pane is never sent to a
//   model, and a command from any other origin is refused.
// - Outside this mod: the daemon's token is in its info file, which any
//   process of this user can read (the host's own Claude, through Bash,
//   included). So the daemon turns a level on only with the share's grant
//   key (`S.grantKey`), which this load made at share and holds in memory
//   only; the token alone can only turn levels off. A reload loses the key:
//   in that room code sharing can then be turned off but not on (NO_KEY). A
//   process of this user that can read this process's memory, or type into
//   the person's terminal, is beyond what this guards.
// - Turning off only narrows: `/coroh code off` runs from any origin, and a
//   switch goes off with one press.
// - Every text here is display only (an isTextDisplayOnly command answer or
//   the pane): fixed sentences plus host-owned values (the folder, branch,
//   short id, counts, fixed reason codes). Never peer text; a guest's name
//   is drawn by the pane alone, looked up by identity when it draws.

import { call, errorCode } from './daemon'
import { S, cancelPending, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import type { CorohCodeActivity, CorohCodeView, CorohRoomView } from '../types'

export type Level = 'commits' | 'uncommitted'

/** Each reason code sharing is refused, as the daemon's own sentence for it. */
export const REASONS: Readonly<Record<string, string>> = {
  open_room: 'code sharing needs a room where you admit every guest',
  no_repo: "this session's folder is not the top of a git repository",
  bare: 'the repository has no working tree',
  sha256: "the repository uses SHA-256 object ids, which coroh can't share yet",
  shallow: "the repository is a shallow clone, so its history can't be shared",
  partial: "the repository is a partial clone, so its history can't be shared",
  filters: "uncommitted changes can't be shared here: line-ending or filter settings change file bytes",
  sparse: "uncommitted changes can't be shared here: the index is sparse",
  unmerged: "uncommitted changes can't be shared now: the index has unmerged files",
}
export const REASON_OTHER = "code sharing can't be turned on here"

/** The reason's sentence (an unknown code gets REASON_OTHER, never the code's text). */
export function reasonText(reason: string | undefined): string {
  return (reason && REASONS[reason]) || REASON_OTHER
}

/** The command's answer for a session whose folder is no repository. */
export const NO_REPO = `code sharing can't be turned on: ${REASONS.no_repo}`
export const CODE_USAGE = 'usage: /coroh code (asks first, then a second /coroh code turns it on) | /coroh code off'
export const RETURNING = 'Guests you already let in can come back without asking again unless you kick them or lock the room.'
/** The pane's sentence under the switches (plan §2.4 rule 3). */
export const LOCK_NOTE = 'Lock stops new joins. It does not stop code sharing; use the switches above.'
export const CODE_ON =
  'code sharing is on: guests can copy the commits your checkout is on and read your uncommitted changes until you turn it off or the room ends. ' +
  '/coroh code off, or the switches in the coroh pane, turn it off.'
export const CODE_ON_COMMITS =
  'code sharing is on for commits: guests can copy the commits your checkout is on until you turn it off or the room ends; your uncommitted changes are not shared. ' +
  '/coroh code off, or the switches in the coroh pane, turn it off.'
export const CODE_OFF = 'code sharing is off: guests can no longer copy your commits or read your uncommitted changes'
export const ALREADY_ON = 'code sharing is already on. /coroh code off, or the switches in the coroh pane, turn it off.'
/** How long a first step (or a switch's first press) stays good. */
export const CONSENT_TTL_MS = 5 * 60_000
/** The least time from a first step to its second: sooner, it was not read. */
export const CONSENT_GAP_MS = 1000
/** A second `/coroh code` too soon after the first. */
export const TOO_SOON =
  'code sharing was not turned on: this /coroh code came less than a second after the question it answers, too soon to have been read. ' +
  'Run /coroh code again to turn it on.'
/** Before a consent shown again because the preview changed since the first step. */
export const CHANGED = 'Your checkout changed since you were asked. '
export const CHANGED_PRESS = 'Your checkout changed since the first press. '
/** Turning a level on without the share's key (this load did not make the share: a reload). */
export const NO_KEY =
  "code sharing can't be turned on in this room: coroh was reloaded since you shared, and the key that turns it on is kept only in the memory of the load that shared. " +
  'Turning it off still works. To share code, /coroh stop and /coroh share again.'

/** Control characters and bidi or invisible format marks out, for drawing host-owned text. */
export function plain(text: string, max: number): string {
  return Array.from(text.replace(/[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/g, ''))
    .slice(0, max)
    .join('')
}

export const word = (v: unknown): string | undefined => (typeof v === 'string' && /^[a-z0-9_]{1,32}$/.test(v) ? v : undefined)
export const hex40 = (v: unknown): string | undefined => (typeof v === 'string' && /^[0-9a-f]{40}$/.test(v) ? v : undefined)
export const count = (v: unknown): number | undefined => (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0 ? v : undefined)
const folder = (v: unknown): string | undefined => (typeof v === 'string' && v.startsWith('/') ? plain(v, 4096) : undefined)
export const branchOf = (v: unknown): string | undefined => (typeof v === 'string' && v ? plain(v, 256) || undefined : undefined)

export function grantOf(v: any): CorohCodeView['grant'] {
  return { commits: v?.commits === true, uncommitted: v?.uncommitted === true }
}

/** `code` of a host's /v1/state as the pane keeps it; `kept`'s activity is carried over. */
export function codeFromState(c: any, kept?: CorohCodeView): CorohCodeView | undefined {
  if (!c || typeof c !== 'object' || Array.isArray(c)) return undefined
  const reason = word(c.reason)
  const root = folder(c.root)
  const uncommittedReason = word(c.uncommitted_reason)
  const head = hex40(c.head)
  const branch = branchOf(c.branch)
  return {
    available: c.available === true,
    ...(reason ? { reason } : {}),
    ...(root ? { root } : {}),
    grant: grantOf(c.grant),
    ...(uncommittedReason ? { uncommittedReason } : {}),
    ...(head ? { head } : {}),
    ...(branch ? { branch } : {}),
    activity: kept?.activity ?? [],
  }
}

/** Exposure lines of levels that are off come down (the daemon's list drops them too). */
function exposureFor(v: CorohRoomView, grant: CorohCodeView['grant']): CorohRoomView['exposure'] {
  return v.exposure.filter(x => !(x.code === 'code_commits' && !grant.commits) && !(x.code === 'code_uncommitted' && !grant.uncommitted))
}

/** A host feed `code` event (the grant, HEAD and branch) applied to the view. */
export function applyCodeEvent(e: any): (v: CorohRoomView) => CorohRoomView {
  const grant = grantOf(e?.grant)
  const head = hex40(e?.head)
  const branch = branchOf(e?.branch)
  return v => {
    if (v.role !== 'host' || !v.code) return v
    const { head: _h, branch: _b, ...rest } = v.code
    const code: CorohCodeView = { ...rest, grant, ...(head ? { head } : {}), ...(branch ? { branch } : {}) }
    return { ...v, code, exposure: exposureFor(v, grant) }
  }
}

/** Activity notices kept per room. */
export const ACTIVITY_KEEP = 5

/** A host feed activity notice (`activity` `code_fetch` or `code_read`), or undefined for any other notice. */
export function activityOf(e: any, ts: number): CorohCodeActivity | undefined {
  const identity = typeof e?.identity === 'string' && /^[0-9a-f]{64}$/.test(e.identity) ? e.identity : ''
  if (e?.activity === 'code_fetch') {
    return { kind: 'fetch', commits: count(e.commits) ?? 0, uncommitted: e.uncommitted === true, identity, ts }
  }
  if (e?.activity === 'code_read') return { kind: 'read', identity, ts }
  return undefined
}

export function addActivity(a: CorohCodeActivity): (v: CorohRoomView) => CorohRoomView {
  return v => (v.role === 'host' && v.code ? { ...v, code: { ...v.code, activity: [...v.code.activity, a].slice(-ACTIVITY_KEEP) } } : v)
}

/** An activity line as the pane draws it: `who` is the guest's name when the pane knows it. */
export function activityText(a: CorohCodeActivity, who: string): string {
  if (a.kind === 'read') return `${who} read your uncommitted changes`
  const n = a.commits ?? 0
  const commits = n === 0 ? 'no new commits' : n === 1 ? '1 commit' : `${n} commits`
  if (a.uncommitted) return n === 0 ? `${who} copied your uncommitted changes` : `${who} copied ${commits} and your uncommitted changes`
  return `${who} copied ${commits}`
}

/** "BRANCH at SHORTID", from host-owned values. */
export function headPhrase(head: string | undefined, branch: string | undefined): string {
  if (!head) return 'no commits yet'
  const short = head.slice(0, 7)
  return branch ? `${branch} at ${short}` : `a detached HEAD at ${short}`
}

/** What GET /v1/sync/preview answered, checked. */
export type Preview = {
  available: boolean
  reason?: string
  root?: string
  head?: string
  branch?: string
  changed?: number
  newFiles?: number
  uncommittedReason?: string
}

function previewOf(j: any): Preview {
  const p: Preview = { available: j?.available === true && typeof j?.root === 'string' }
  const reason = word(j?.reason)
  const root = folder(j?.root)
  const head = hex40(j?.head)
  const branch = branchOf(j?.branch)
  const changed = count(j?.changed)
  const newFiles = count(j?.new_files)
  const uncommittedReason = word(j?.uncommitted_reason)
  if (reason) p.reason = reason
  if (root) p.root = root
  else p.available = false
  if (head) p.head = head
  if (branch) p.branch = branch
  if (changed !== undefined) p.changed = changed
  if (newFiles !== undefined) p.newFiles = newFiles
  if (uncommittedReason) p.uncommittedReason = uncommittedReason
  return p
}

/** What a consent showed of the preview: a second step whose preview differs asks again. */
function seen(p: Preview): string {
  return JSON.stringify([p.available, p.reason, p.root, p.head, p.branch, p.changed, p.newFiles, p.uncommittedReason])
}

/** Where a pending first step stands at `now`: too soon for a second step, good, or gone stale. */
/** Where a first step stands at `now`: too soon for its second, good, or gone. */
export function age(at: number, now: number): 'soon' | 'ok' | 'stale' {
  const d = now - at
  if (d < 0 || d > CONSENT_TTL_MS) return 'stale'
  return d < CONSENT_GAP_MS ? 'soon' : 'ok'
}

/** Whether the uncommitted level can go on, by the preview. */
function uncommittedOk(p: Preview): boolean {
  return !p.uncommittedReason && p.changed !== undefined && p.newFiles !== undefined
}

const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1)
const files = (n: number) => (n === 1 ? 'the 1 file' : `the ${n} files`)
const newFiles = (m: number) => (m === 1 ? '1 of them is a new file' : `${m} of them are new files`)
const SENT_WHOLE = 'new files that .gitignore does not exclude are sent whole (up to 8 MiB each, 64 MiB together)'
const NO_SECRETS = 'Nothing is checked for secrets.'
const SNAPSHOT =
  'When a guest copies your uncommitted work, coroh saves a snapshot commit under refs/coroh/ in this repository and removes it when the room ends.'

/** The first step's answer (plan §2.3), from the preview. */
export function consentText(p: Preview): string {
  const lead =
    `Share code with guests? Folder: ${p.root}. Anyone you admit, now or later, will be able to copy the commits your checkout is on ` +
    `(${headPhrase(p.head, p.branch)}) with their history`
  if (uncommittedOk(p)) {
    return (
      `${lead}, list ${files(p.changed!)} you have changed and read those changes, until you turn it off or the room ends. ` +
      `${capital(newFiles(p.newFiles!))}; ${SENT_WHOLE}. ${NO_SECRETS} ${SNAPSHOT} ${RETURNING} Run /coroh code again to turn it on.`
    )
  }
  return (
    `${lead}, until you turn it off or the room ends. ${capital(reasonText(p.uncommittedReason))}, so only your commits are offered. ` +
    `${NO_SECRETS} ${RETURNING} Run /coroh code again to turn it on.`
  )
}

/** A Code switch's first press: what turning that level on exposes, from the preview. */
export function pressText(level: Level, p: Preview, otherOn: boolean): string {
  if (level === 'commits') {
    return (
      `Guests will be able to copy the commits your checkout in ${p.root} is on (${headPhrase(p.head, p.branch)}) with their history, ` +
      `each time they ask, until you turn it off or the room ends. ${NO_SECRETS} ${otherOn ? `${SNAPSHOT} ` : ''}${RETURNING} Press again to share.`
    )
  }
  return (
    `Guests will be able to list ${files(p.changed ?? 0)} you have changed in ${p.root} and read those changes, until you turn it off or the room ends. ` +
    `${capital(newFiles(p.newFiles ?? 0))}; ${SENT_WHOLE}. ${NO_SECRETS} ${otherOn ? `${SNAPSHOT} ` : ''}${RETURNING} Press again to share.`
  )
}

/** The view's code values refreshed from a preview (its grant and activity kept). */
function withPreview(p: Preview): (v: CorohRoomView | null) => CorohRoomView | null {
  return v => {
    if (!v || v.role !== 'host' || !v.code) return v
    const { reason: _r, root: _o, head: _h, branch: _b, uncommittedReason: _u, ...rest } = v.code
    return {
      ...v,
      code: {
        ...rest,
        available: p.available,
        ...(p.reason ? { reason: p.reason } : {}),
        ...(p.root ? { root: p.root } : {}),
        ...(p.uncommittedReason ? { uncommittedReason: p.uncommittedReason } : {}),
        ...(p.head ? { head: p.head } : {}),
        ...(p.branch ? { branch: p.branch } : {}),
      },
    }
  }
}

/** The view after a grant answer: the grant, and exposure lines of levels now off taken down. */
function withGrant(grant: CorohCodeView['grant'], notice?: string): (v: CorohRoomView | null) => CorohRoomView | null {
  return v =>
    v && v.role === 'host'
      ? { ...v, ...(v.code ? { code: { ...v.code, grant } } : {}), exposure: exposureFor(v, grant), ...(notice ? { notice } : {}) }
      : v
}

function hostConn() {
  return S.mode === 'host' ? S.conn : undefined
}

/** This room's key for `S.pendingCode` (and ports.ts's `S.pendingPort`): its ticket, else the daemon it runs in. */
export function roomKey(): string {
  return S.ticket ?? (S.conn ? `${S.conn.socket}#${S.conn.pid}` : '')
}

type Got<T> = { ok: T } | { answer: string }

async function preview($: $T): Promise<Got<Preview>> {
  const conn = hostConn()
  if (!conn) return { answer: 'not sharing' }
  try {
    const r = await call($, conn, 'GET', '/v1/sync/preview', undefined, 30_000)
    if (!r.ok) return { answer: `code sharing did not change (${errorCode(r)})` }
    const p = previewOf(r.json)
    await setRoom($, withPreview(p))
    return { ok: p }
  } catch {
    return { answer: 'code sharing did not change (the daemon did not answer)' }
  }
}

/** POST /v1/sync/grant: the grant now, or the sentence for why not. Turning a level on sends the share's key. */
async function grant($: $T, body: { commits?: boolean; uncommitted?: boolean }): Promise<Got<CorohCodeView['grant']>> {
  const conn = hostConn()
  if (!conn) return { answer: 'not sharing' }
  const widens = body.commits === true || body.uncommitted === true
  if (widens && !S.grantKey) return { answer: NO_KEY }
  try {
    const r = await call($, conn, 'POST', '/v1/sync/grant', widens ? { ...body, grant_key: S.grantKey } : body, 30_000)
    if (r.ok) {
      // Any change to the grant ends a pending first step.
      S.pendingCode = undefined
      return { ok: grantOf(r.json?.grant) }
    }
    if (errorCode(r) === 'grant_key') return { answer: NO_KEY }
    if (errorCode(r) === 'code_unavailable') {
      const reason = word(r.json?.error?.reason)
      if (reason === 'filters' || reason === 'sparse' || reason === 'unmerged') {
        await setRoom($, v => (v?.role === 'host' && v.code ? { ...v, code: { ...v.code, uncommittedReason: reason } } : v))
      }
      return { answer: `code sharing was not turned on: ${reasonText(reason)}` }
    }
    return { answer: `code sharing did not change (${errorCode(r)})` }
  } catch {
    return { answer: 'code sharing did not change (the daemon did not answer)' }
  }
}

/**
 * `/coroh code` from the person (register.tsx has checked the origin): the
 * first run answers the consent and sets the pending step for this room;
 * the next, in the same room, turns on what that consent offered.
 */
export async function codeGesture($: $T): Promise<string> {
  const pending = S.pendingCode
  S.pendingCode = undefined
  if (!hostConn()) return 'not sharing'
  const at = await $.clock.now()
  const step = pending && pending.room === roomKey() ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    S.pendingCode = { ...pending, at }
    return TOO_SOON
  }
  const got = await preview($)
  if ('answer' in got) return got.answer
  const p = got.ok
  let lead = ''
  if (pending && step === 'ok') {
    if (seen(p) === pending.seen) {
      const on = await grant($, pending.uncommitted ? { commits: true, uncommitted: true } : { commits: true })
      if ('answer' in on) return on.answer
      S.pendingCodePress = undefined
      await setRoom($, withGrant(on.ok, 'code sharing is on'))
      return on.ok.uncommitted ? CODE_ON : CODE_ON_COMMITS
    }
    lead = CHANGED
  }
  // `no_repo` is NO_REPO.
  if (!p.available) return `code sharing can't be turned on: ${reasonText(p.reason)}`
  const now = (await getRoom($))?.code?.grant
  if (now?.commits && (now.uncommitted || !uncommittedOk(p))) return ALREADY_ON
  // No consent for what the second step could not turn on.
  if (!S.grantKey) return NO_KEY
  // Timed from now, when the consent text is shown, not from before the
  // preview (a slow one would let a second line queued straight after count).
  S.pendingCode = { room: roomKey(), uncommitted: uncommittedOk(p), at: await $.clock.now(), seen: seen(p) }
  return lead + consentText(p)
}

/** `/coroh code off`, from any origin: both levels off. */
export async function codeOffCommand($: $T): Promise<string> {
  S.pendingCode = undefined
  if (!hostConn()) return 'not sharing'
  const got = await grant($, { commits: false, uncommitted: false })
  if ('answer' in got) return got.answer
  S.pendingCodePress = undefined
  await setRoom($, withGrant(got.ok, 'code sharing is off'))
  return CODE_OFF
}

const LABEL: Readonly<Record<Level, string>> = { commits: 'commits', uncommitted: 'uncommitted changes' }

/**
 * A Code switch. Off → on: the first press reads the preview and shows what
 * the level exposes (nothing posted); the second posts the level on. On →
 * off: one press. A level the repository refuses only says why.
 */
export async function codePress($: $T, level: Level): Promise<void> {
  if (!hostConn()) return
  await cancelPending($, level)
  const code = (await getRoom($))?.code
  if (!code) return
  const note = (notice: string) => setRoom($, v => (v ? { ...v, notice } : v))
  if (code.grant[level]) {
    S.pendingCodePress = undefined
    const got = await grant($, { [level]: false })
    if ('answer' in got) await note(got.answer)
    else await setRoom($, withGrant(got.ok, level === 'commits' ? 'guests can no longer copy your commits' : 'guests can no longer read your uncommitted changes'))
    return
  }
  const pending = S.pendingCodePress
  S.pendingCodePress = undefined
  const at = await $.clock.now()
  const step = pending && pending.level === level ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    // Not read yet: its consent stays in the notice line, and the second starts over.
    S.pendingCodePress = { ...pending, at }
    return
  }
  const got = await preview($)
  if ('answer' in got) {
    await note(got.answer)
    return
  }
  const p = got.ok
  if (!pending || step !== 'ok' || seen(p) !== pending.seen) {
    if (!p.available) {
      await note(`${LABEL[level]} not shared: ${reasonText(p.reason)}`)
      return
    }
    if (level === 'uncommitted' && !uncommittedOk(p)) {
      await note(`${LABEL[level]} not shared: ${reasonText(p.uncommittedReason)}`)
      return
    }
    if (!S.grantKey) {
      await note(NO_KEY)
      return
    }
    const other = level === 'commits' ? 'uncommitted' : 'commits'
    const lead = pending && step === 'ok' ? CHANGED_PRESS : ''
    const text = lead + pressText(level, p, code.grant[other])
    S.pendingCodePress = { level, text, at, seen: seen(p) }
    await note(text)
    return
  }
  const on = await grant($, { [level]: true })
  if ('answer' in on) await note(on.answer)
  else await setRoom($, withGrant(on.ok, level === 'commits' ? 'guests can now copy your commits' : 'guests can now read your uncommitted changes'))
}

/** `Check again` beside a refused uncommitted level: the preview read anew, nothing posted. */
export async function codeRecheck($: $T): Promise<void> {
  if (!hostConn()) return
  await cancelPending($)
  const got = await preview($)
  if ('answer' in got) await setRoom($, v => (v ? { ...v, notice: got.answer } : v))
  else if (got.ok.available && uncommittedOk(got.ok)) {
    // The view's reason goes (withPreview set none); say so.
    await setRoom($, v => (v ? { ...v, notice: 'uncommitted changes can be shared now' } : v))
  }
}
