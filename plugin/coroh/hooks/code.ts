// Code sharing, host side (DESIGN.md §10 "Code sharing"): the person's two
// switches, the full copy they may allow a guest outside this repository,
// and the view of the daemon's `code` state, feed events and activity notices.
//
// - Code is shared from the start with guests in the same repository (the
//   daemon decides who that is); there is no step to turn it on. The two
//   switches (`/coroh code on|off`, `/coroh code uncommitted on|off`, the
//   pane's Code section) only narrow that, or undo a narrowing. Each is one
//   run or one press.
// - Turning one back on overrides a choice the person made, so it is theirs
//   alone: the command runs only from their own Enter or Remote Control
//   (register.tsx checks the origin before this file is reached), and the
//   daemon does it only with the share's grant key (`S.grantKey`), which this
//   load made at share and holds in memory only. The daemon's token is in its
//   info file, which any process of this user can read (the host's own
//   Claude, through Bash, included); the token alone can only turn things
//   off. A reload loses the key: in that room sharing can then be turned off
//   but not on (NO_KEY). A process of this user that can read this process's
//   memory, or type into the person's terminal, is beyond what this guards.
// - A full copy for a guest who is not in this repository is the one consent
//   left, per guest: `/coroh code allow <name>` takes two runs, the pane's
//   `Allow a full copy` two presses, the second from one second to five
//   minutes after the first (two queued lines, or a double press, are not a
//   person who read what the first one says). The first posts nothing.
//   `/coroh code deny <name>` and `Stop` are one step and need no key.
// - Every text here is display only (an isTextDisplayOnly command answer or
//   the pane). A command answer is fixed sentences plus host-owned values,
//   never peer text; the pane alone draws a guest's name, looked up by
//   identity when it draws, and in the notice line of a first press.

import { call, errorCode, readState } from './daemon'
import { S, cancelPending, exposureLines, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import type { CorohCodeActivity, CorohCodeGuest, CorohCodeView, CorohMember, CorohRoomView } from '../types'

/** The person's two switches: all code sharing, and the uncommitted changes within it. */
export type Level = 'code' | 'uncommitted'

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

export const CODE_USAGE =
  'usage: /coroh code on | off | uncommitted on | uncommitted off | allow <name> (a full copy for a guest who is not in this repository: asks first, then a second run allows it) | deny <name>'
export const CODE_ON =
  'code sharing is on: guests in this repository can copy the commits your checkout is on and read your uncommitted changes. /coroh code off turns it off.'
export const CODE_ON_COMMITS =
  'code sharing is on for commits: guests in this repository can copy the commits your checkout is on; your uncommitted changes are not shared. /coroh code off turns it off.'
export const CODE_OFF = 'code sharing is off: guests can no longer copy your commits or read your uncommitted changes'
export const UNCOMMITTED_ON = 'guests in this repository can read your uncommitted changes again'
export const UNCOMMITTED_OFF = 'guests can no longer read your uncommitted changes'
/** The uncommitted switch went on while code sharing is off. */
export const UNCOMMITTED_LATER = 'code sharing is off, so nothing is shared now; /coroh code on shares your commits and your uncommitted changes'
/** How long a first step (or a switch's first press) stays good. */
export const CONSENT_TTL_MS = 5 * 60_000
/** The least time from a first step to its second: sooner, it was not read. */
export const CONSENT_GAP_MS = 1000
/** Turning sharing on, or allowing a copy, without the share's key (this load did not make the share: a reload). */
export const NO_KEY =
  "that can't be turned on in this room: coroh was reloaded since you shared, and the key that does it is kept only in the memory of the load that shared. " +
  'Turning things off still works. To start over, /coroh stop and /coroh share again.'
/** The first run of `/coroh code allow <name>` (no name in it: a command answer carries no peer text). */
export const COPY_ASK =
  'Run it again to let that guest copy every commit your checkout builds on, with its history, and read your uncommitted changes. They are not in this repository.'
/** The first press of a guest's `Allow a full copy` (the pane only: it holds the guest's name). */
export function copyPressText(name: string): string {
  return `Press again to let ${name} copy every commit your checkout builds on, with its history, and read your uncommitted changes. They are not in this repository.`
}
export const COPY_TOO_SOON = 'that was too soon after the first run to count as your answer; run it again to allow the copy. Nothing was allowed.'
export const COPY_ALLOWED = 'that guest may now take a full copy of this repository. /coroh code deny <name>, or Stop in the coroh pane, takes it back.'
export const COPY_DENIED = 'that guest may not take a full copy; one being made is stopped. A copy they already finished stays with them.'
export const COPY_NOT_NEEDED = 'that guest is already in this repository: they can copy the commits you share without a full copy being allowed'
export const COPY_ALREADY = 'that guest may already take a full copy; /coroh code deny <name> takes it back'
export const COPY_NO_MATCH = 'no single guest has that name: the Code section of the coroh pane lists them'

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

/** Guests kept in the view (more than a room holds). */
const GUESTS_KEEP = 256

const identityOf = (v: unknown): string | undefined => (typeof v === 'string' && /^[0-9a-f]{64}$/.test(v) ? v : undefined)
/** What a guest is to the host's repository: a closed set. */
export const relationOf = (v: unknown): CorohCodeGuest['relation'] | undefined => (['same', 'copy', 'other'] as const).find(r => r === v)

/** One entry of the daemon's `code.guests`. */
function guestOf(g: any): CorohCodeGuest | undefined {
  const identity = identityOf(g?.identity)
  const relation = relationOf(g?.relation)
  return identity && relation ? { identity, relation, asked: g.asked === true } : undefined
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
    want: { code: c.want?.code !== false, uncommitted: c.want?.uncommitted !== false },
    grant: grantOf(c.grant),
    ...(uncommittedReason ? { uncommittedReason } : {}),
    ...(head ? { head } : {}),
    ...(branch ? { branch } : {}),
    guests: (Array.isArray(c.guests) ? c.guests : []).map(guestOf).filter((g: CorohCodeGuest | undefined): g is CorohCodeGuest => !!g).slice(0, GUESTS_KEEP),
    activity: kept?.activity ?? [],
  }
}

/** A host feed `code` event (all of the daemon's `code`) applied to the view; the copy line goes with the last allowed copy. */
export function applyCodeEvent(e: any): (v: CorohRoomView) => CorohRoomView {
  return v => {
    if (v.role !== 'host') return v
    const code = codeFromState(e, v.code)
    if (!code) return v
    const copies = code.guests.some(g => g.relation === 'copy')
    return { ...v, code, exposure: copies ? v.exposure : v.exposure.filter(x => x.code !== 'copy') }
  }
}

/**
 * The view's code and the `shared` and `copy` lines read again from
 * /v1/state: the `shared` line says what the grant covers, and one that
 * narrowed is corrected without an event of its own.
 */
export async function refreshCode($: $T): Promise<void> {
  const conn = hostConn()
  if (!conn) return
  const st = await readState($, conn)
  if (st?.role !== 'host') return
  const lines = exposureLines(st.exposure).filter(x => FOLLOWS.includes(x.code))
  await setRoom($, v => {
    if (!v || v.role !== 'host' || !hostConn()) return v
    const code = codeFromState(st.code, v.code)
    return code ? { ...v, code, exposure: [...lines, ...v.exposure.filter(x => !FOLLOWS.includes(x.code))] } : v
  })
}

/** The exposure lines whose text or standing follows the code grant. */
const FOLLOWS: readonly string[] = ['shared', 'copy']

/** Activity notices kept per room. */
export const ACTIVITY_KEEP = 5

/** A host feed activity notice (`activity` `code_fetch`, `code_read` or `copy_asked`), or undefined for any other notice. */
export function activityOf(e: any, ts: number): CorohCodeActivity | undefined {
  const identity = identityOf(e?.identity) ?? ''
  if (e?.activity === 'code_fetch') {
    return { kind: 'fetch', commits: count(e.commits) ?? 0, uncommitted: e.uncommitted === true, identity, ts }
  }
  if (e?.activity === 'code_read') return { kind: 'read', identity, ts }
  if (e?.activity === 'copy_asked') return { kind: 'asked', identity, ts }
  return undefined
}

export function addActivity(a: CorohCodeActivity): (v: CorohRoomView) => CorohRoomView {
  return v => (v.role === 'host' && v.code ? { ...v, code: { ...v.code, activity: [...v.code.activity, a].slice(-ACTIVITY_KEEP) } } : v)
}

/** A guest outside this repository asked for a copy, as the pane says it. */
export function askedText(who: string): string {
  return `${who} asked for a full copy`
}

/** An activity line as the pane draws it: `who` is the guest's name when the pane knows it. */
export function activityText(a: CorohCodeActivity, who: string): string {
  if (a.kind === 'read') return `${who} read your uncommitted changes`
  if (a.kind === 'asked') return askedText(who)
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

/** Where a first step stands at `now`: too soon for its second, good, or gone. */
export function age(at: number, now: number): 'soon' | 'ok' | 'stale' {
  const d = now - at
  if (d < 0 || d > CONSENT_TTL_MS) return 'stale'
  return d < CONSENT_GAP_MS ? 'soon' : 'ok'
}

function hostConn() {
  return S.mode === 'host' ? S.conn : undefined
}

/** This room's key for a pending first step (`S.pendingCopy`, ports.ts's `S.pendingPort`): its ticket, else the daemon it runs in. */
export function roomKey(): string {
  return S.ticket ?? (S.conn ? `${S.conn.socket}#${S.conn.pid}` : '')
}

/**
 * One of the person's switches, on or off, in one step (register.tsx has
 * checked the origin of a command that turns one on). Turning on sends the
 * share's key; turning off needs the token only. The answer says what
 * guests may have now, by the daemon's own answer.
 */
export async function codeSwitch($: $T, level: Level, on: boolean): Promise<string> {
  const conn = hostConn()
  if (!conn) return 'not sharing'
  if (on && !S.grantKey) return NO_KEY
  let r
  try {
    r = await call($, conn, 'POST', '/v1/sync/grant', { [level === 'code' ? 'commits' : level]: on, ...(on ? { grant_key: S.grantKey } : {}) }, 30_000)
  } catch {
    return 'code sharing did not change (the daemon did not answer)'
  }
  if (!r.ok) {
    if (errorCode(r) === 'grant_key') return NO_KEY
    if (errorCode(r) === 'code_unavailable') return `code sharing was not turned on: ${reasonText(word(r.json?.error?.reason))}`
    return `code sharing did not change (${errorCode(r)})`
  }
  await refreshCode($).catch(() => undefined)
  const grant = grantOf(r.json?.grant)
  if (!on) return level === 'code' ? CODE_OFF : UNCOMMITTED_OFF
  if (!grant.commits) return UNCOMMITTED_LATER
  const why = word(r.json?.uncommitted_reason)
  if (level === 'code') return grant.uncommitted ? CODE_ON : CODE_ON_COMMITS
  return grant.uncommitted ? UNCOMMITTED_ON : `${reasonText(why)}; they are shared as soon as that changes`
}

async function note($: $T, notice: string): Promise<void> {
  await setRoom($, v => (v ? { ...v, notice } : v))
}

/** A pane switch: one press either way. */
export async function codePress($: $T, level: Level, on: boolean): Promise<void> {
  if (!hostConn()) return
  await cancelPending($)
  await note($, await codeSwitch($, level, on))
}

/** POST /v1/sync/copy for one guest; the fixed sentence for what happened. */
async function setCopy($: $T, identity: string, allow: boolean): Promise<string> {
  const conn = hostConn()
  if (!conn) return 'not sharing'
  if (allow && !S.grantKey) return NO_KEY
  try {
    const r = await call($, conn, 'POST', '/v1/sync/copy', { identity, allow, ...(allow ? { grant_key: S.grantKey } : {}) }, 30_000)
    if (r.ok) {
      await refreshCode($).catch(() => undefined)
      return allow ? COPY_ALLOWED : COPY_DENIED
    }
    if (errorCode(r) === 'grant_key') return NO_KEY
    if (errorCode(r) === 'no_such_guest') return 'that guest is no longer in the room; nothing was allowed'
    if (errorCode(r) === 'code_unavailable') return `the copy was not allowed: ${reasonText(word(r.json?.error?.reason))}`
    return `nothing changed (${errorCode(r)})`
  } catch {
    return 'nothing changed (the daemon did not answer)'
  }
}

/** The one guest whose name is exactly `name`, ignoring case, as the code view has them. */
async function guestNamed($: $T, name: string): Promise<CorohCodeGuest | undefined> {
  const want = name.trim().toLowerCase()
  const view = await getRoom($)
  const hits = want ? (view?.members ?? []).filter((m: CorohMember) => m.role === 'guest' && m.name.toLowerCase() === want) : []
  return hits.length === 1 ? view?.code?.guests.find(g => g.identity === hits[0]!.identity) : undefined
}

/**
 * `/coroh code allow <name>` from the person (register.tsx has checked the
 * origin): the first run answers what it would allow and posts nothing; the
 * next, for the same guest in the same room, allows it.
 */
async function copyGesture($: $T, name: string): Promise<string> {
  const pending = S.pendingCopy
  S.pendingCopy = undefined
  if (!hostConn()) return 'not sharing'
  const guest = await guestNamed($, name)
  if (!guest) return COPY_NO_MATCH
  if (guest.relation === 'same') return COPY_NOT_NEEDED
  if (guest.relation === 'copy') return COPY_ALREADY
  // No question whose answer could do nothing.
  if (!S.grantKey) return NO_KEY
  const at = await $.clock.now()
  const { identity } = guest
  const step = pending && pending.room === roomKey() && pending.identity === identity ? age(pending.at, at) : 'stale'
  if (step === 'ok') return setCopy($, identity, true)
  S.pendingCopy = { room: roomKey(), identity, at }
  return step === 'soon' ? COPY_TOO_SOON : COPY_ASK
}

/** `/coroh code deny <name>`, from any origin: no copy for that guest, or no more. */
async function copyDeny($: $T, name: string): Promise<string> {
  if (!hostConn()) return 'not sharing'
  const guest = await guestNamed($, name)
  return guest ? setCopy($, guest.identity, false) : COPY_NO_MATCH
}

/** A guest's `Allow a full copy`: the first press says what it gives (nothing posted), the second allows it. */
export async function copyPress($: $T, identity: string): Promise<void> {
  if (!hostConn()) return
  await cancelPending($, 'copy')
  const pending = S.pendingCopyPress
  S.pendingCopyPress = undefined
  if (!S.grantKey) {
    await note($, NO_KEY)
    return
  }
  const at = await $.clock.now()
  const step = pending && pending.room === roomKey() && pending.identity === identity ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    // Not read yet: the question stays in the notice line, and the second starts over.
    S.pendingCopyPress = { ...pending, at }
    return
  }
  if (step === 'ok') {
    await note($, await setCopy($, identity, true))
    return
  }
  const text = copyPressText(nameOf((await getRoom($))?.members ?? [], identity))
  S.pendingCopyPress = { room: roomKey(), identity, text, at }
  await note($, text)
}

/** `Stop` beside an allowed copy, and `Refuse` beside a guest who asked: one press. */
export async function copyStopPress($: $T, identity: string): Promise<void> {
  if (!hostConn()) return
  await cancelPending($)
  await note($, await setCopy($, identity, false))
}

/** A guest's name among the members now, for the pane alone; one no longer in the room is `gone`. */
export function nameOf(members: readonly CorohMember[], identity: string, gone = 'a guest'): string {
  const name = members.find(m => m.role === 'guest' && identity && m.identity === identity)?.name
  return (name && plain(name, 64)) || gone
}

/**
 * `/coroh code …` (register.tsx has checked the origin of all that is not
 * `off`, `uncommitted off` or `deny <name>`). Anything but `allow` ends a
 * pending first step.
 */
export function codeCommand($: $T, words: readonly string[]): Promise<string> | string {
  const [verb, ...rest] = words
  const name = rest.join(' ')
  if (verb === 'allow' && name) return copyGesture($, name)
  S.pendingCopy = undefined
  if (verb === 'deny' && name) return copyDeny($, name)
  if (rest.length === 0 && (verb === 'on' || verb === 'off')) return codeSwitch($, 'code', verb === 'on')
  if (verb === 'uncommitted' && rest.length === 1 && (name === 'on' || name === 'off')) return codeSwitch($, 'uncommitted', name === 'on')
  return CODE_USAGE
}
