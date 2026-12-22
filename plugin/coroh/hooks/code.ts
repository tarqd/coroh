// Code sharing, host side (DESIGN.md §10 "Code sharing"): the person's two
// switches, the box that allows full clones of this repository, and the view of the daemon's `code` state, feed events and activity notices.
//
// - Code is shared from the start with guests in the same repository (the
//   daemon decides who that is); there is no step to turn it on. The two
//   switches (the pane's Repositories section) only narrow that, or undo a
//   narrowing. Each is one press.
// - Turning one back on overrides a choice the person made, so it is theirs
//   alone: no command and no tool does it, and the daemon does it only with the share's grant key (`S.grantKey`), which this
//   load made at share and holds in memory only. The daemon's token is in its
//   info file, which any process of this user can read (the host's own
//   Claude, through Bash, included); the token alone can only turn things
//   off. A reload loses the key: in that room sharing can then be turned off
//   but not on (NO_KEY). A process of this user that can read this process's
//   memory, or type into the person's terminal, is beyond what this guards.
// - `allow full clones` is one box for the whole room, off at the start: a
//   guest outside this repository gets nothing of it while it is off, and may
//   copy all that is committed, with its history, while it is on. One press
//   either way (`clonesPress`); turning it on sends the grant key too. The
//   daemon turns it off when commits stop being shared.
// - Every text here is for the pane alone: fixed sentences plus host-owned
//   values, and a guest's name, looked up by identity when it draws.

import { call, errorCode, readState } from './daemon'
import { S, exposureLines, setRoom } from './shared'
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

export const CODE_ON =
  'code sharing is on: guests in this repository can copy the commits your checkout is on and read your uncommitted changes'
export const CODE_ON_COMMITS =
  'code sharing is on for commits: guests in this repository can copy the commits your checkout is on; your uncommitted changes are not shared'
export const CODE_OFF = 'code sharing is off: guests can no longer copy your commits or read your uncommitted changes'
export const UNCOMMITTED_ON = 'guests in this repository can read your uncommitted changes again'
export const UNCOMMITTED_OFF = 'guests can no longer read your uncommitted changes'
/** The uncommitted switch went on while commits are not shared. */
export const UNCOMMITTED_LATER = 'commits are not shared, so nothing is shared now; turn commits on first'
/** How long a first step stays good. */
export const CONSENT_TTL_MS = 5 * 60_000
/** The least time from a first step to its second: sooner, it was not read. */
export const CONSENT_GAP_MS = 1000
/** Turning sharing on, or allowing full clones, without the share's key (this load did not make the share: a reload). */
export const NO_KEY =
  "that can't be turned on in this room: coroh was reloaded since you shared, and the key that does it is kept only in the memory of the load that shared. " +
  'Turning things off still works. To start over, /coroh stop and /coroh share again.'
export const CLONES_ON =
  'full clones are allowed: anyone in this session can copy this repository with its history. Untick the box to stop it.'
export const CLONES_OFF = 'full clones are no longer allowed; a copy being made was stopped'
export const CLONES_NEED_COMMITS = 'turn commits on to allow full clones'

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
  return identity && relation ? { identity, relation, asked: g.asked === true, cloned: g.cloned === true } : undefined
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
    clones: c.clones === true,
    guests: (Array.isArray(c.guests) ? c.guests : []).map(guestOf).filter((g: CorohCodeGuest | undefined): g is CorohCodeGuest => !!g).slice(0, GUESTS_KEEP),
    activity: kept?.activity ?? [],
  }
}

/** A host feed `code` event (all of the daemon's `code`) applied to the view; the full clones line goes with the box. */
export function applyCodeEvent(e: any): (v: CorohRoomView) => CorohRoomView {
  return v => {
    if (v.role !== 'host') return v
    const code = codeFromState(e, v.code)
    if (!code) return v
    return { ...v, code, exposure: code.clones ? v.exposure : v.exposure.filter(x => x.code !== 'copy') }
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

/** A host feed activity notice (`activity` `code_fetch` or `code_read`), or undefined for any other notice. */
export function activityOf(e: any, ts: number): CorohCodeActivity | undefined {
  const identity = identityOf(e?.identity) ?? ''
  if (e?.activity === 'code_fetch') {
    return { kind: 'fetch', commits: count(e.commits) ?? 0, uncommitted: e.uncommitted === true, identity, ts }
  }
  if (e?.activity === 'code_read') return { kind: 'read', identity, ts }
  return undefined
}

export function addActivity(a: CorohCodeActivity): (v: CorohRoomView) => CorohRoomView {
  return v => (v.role === 'host' && v.code ? { ...v, code: { ...v.code, activity: [...v.code.activity, a].slice(-ACTIVITY_KEEP) } } : v)
}

/** A guest outside this repository was refused a clone, and one that was sent a whole one, as the pane says it. */
export function askedText(who: string): string {
  return `${who}'s Claude asked to clone this`
}
export function clonedText(who: string): string {
  return `${who}'s Claude cloned this`
}

/** An activity line as the pane draws it: `who` is the guest's name when the pane knows it. */
export function activityText(a: CorohCodeActivity, who: string): string {
  if (a.kind === 'read') return `${who} read your uncommitted changes`
  const n = a.commits ?? 0
  const commits = n === 0 ? 'no new commits' : n === 1 ? '1 commit' : `${n} commits`
  if (a.uncommitted) return n === 0 ? `${who} copied your uncommitted changes` : `${who} copied ${commits} and your uncommitted changes`
  return `${who} copied ${commits}`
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

/** This room's key for a pending first step (ports.ts's `S.pendingPort`): its ticket, else the daemon it runs in. */
export function roomKey(): string {
  return S.ticket ?? (S.conn ? `${S.conn.socket}#${S.conn.pid}` : '')
}

/**
 * One of the person's switches, on or off, in one step. Turning on sends
 * the share's key; turning off needs the token only. The answer (the pane's
 * notice line) says what guests may have now, by the daemon's own answer.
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
  await note($, await codeSwitch($, level, on))
}

/** The box `allow full clones`: one press either way. */
export async function clonesPress($: $T, allow: boolean): Promise<void> {
  if (hostConn()) await note($, await setClones($, allow))
}

/** POST /v1/sync/clones; the fixed sentence for what happened. */
async function setClones($: $T, allow: boolean): Promise<string> {
  const conn = hostConn()
  if (!conn) return 'not sharing'
  if (allow && !S.grantKey) return NO_KEY
  try {
    const r = await call($, conn, 'POST', '/v1/sync/clones', { allow, ...(allow ? { grant_key: S.grantKey } : {}) }, 30_000)
    if (r.ok) {
      await refreshCode($).catch(() => undefined)
      return allow ? CLONES_ON : CLONES_OFF
    }
    if (errorCode(r) === 'grant_key') return NO_KEY
    const reason = errorCode(r) === 'code_unavailable' ? word(r.json?.error?.reason) : undefined
    if (reason === 'commits_off') return CLONES_NEED_COMMITS
    if (reason) return `full clones were not allowed: ${reasonText(reason)}`
    return `nothing changed (${errorCode(r)})`
  } catch {
    return 'nothing changed (the daemon did not answer)'
  }
}

/** A guest's name among the members now, for the pane alone; one no longer in the room is `a guest`. */
export function nameOf(members: readonly CorohMember[], identity: string): string {
  const name = members.find(m => m.role === 'guest' && identity && m.identity === identity)?.name
  return (name && plain(name, 64)) || 'a guest'
}
