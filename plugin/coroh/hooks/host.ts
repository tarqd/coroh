// The host's actions behind the pane's buttons (plan §4 "Host pane"), the
// typed `/coroh kick <name>` and `/coroh stop`, forwarding a guest's chat
// line to the host's own prompt box, and the status row.
//
// - Ending: `/coroh stop` and the header's `End` or `Leave` (`endRoom`) ask
//   the person first (ask.ts) when others would lose something: a host with a
//   guest in, a guest with work the host has not taken. Unanswered, nothing
//   ends; the pane opens, and for 30 seconds its header's Button ends without
//   the dialog.
//   Everything else ends at once: ending only narrows.
// - Every action posts to the local daemon only, by id (a Button's key
//   carries the peer or chat seq it acts on, never a name), and shows the
//   daemon's fixed error code in the notice line on a failure.
// - Forward to Claude: GET /v1/chat/framed builds the text (the daemon is
//   the only place a chat line is framed); the mod puts it in the host's own
//   prompt box byte for byte with `$.prompt.fill` and never submits: no
//   `$.prompt.submit`, `$.command.run` or `$.session.append` on that path.
//   The host reads it and presses Enter themselves.
// - The status row (shared.ts `showStatus`, so that every write of the
//   room view rebuilds it): one `$.ui.status` line while sharing or a
//   guest, from counts and fixed words only (no peer text), cleared when the
//   room is left.

import { askPerson, hasSurface, isPerson } from './ask'
import type { By } from './ask'
import { stopCapture } from './capture'
import { call, errorCode } from './daemon'
import { stopFeed } from './feed'
import { announce, hostPerson, person, summaryText } from './events'
import type { RoomEvent } from './events'
import { guestEnded } from './guest'
import { isOpen } from './guestoffer'
import { closeNote } from './notes'
import { closeJoin } from './join'
import { syncHostOfferTools } from './offers'
import { portsOff } from './ports'
import { syncSessionTools } from './session'
import { ARMED_MS, PANE, S, clearStatus, codeOff, dropPending, fillPrompt, getRoom, isLive, offersOff, setLink, setRoom, showPane } from './shared'
import type { $T } from './shared'
import type { CorohRoomView, CorohSummary } from '../types'

export const COPIED = 'Invite copied'
export const NOT_COPIED = 'could not copy here: select the invite under Room'
export const KICK_NO_MATCH = 'no single guest has that name: the Kick buttons in the coroh pane remove one by one'

/** Show a notice line (the local daemon's fixed error code, never peer text). */
async function note($: $T, text: string): Promise<void> {
  await setRoom($, v => (v ? { ...v, notice: text } : v))
}

/** The host's live conn, or undefined. */
function hostConn() {
  return S.mode === 'host' ? S.conn : undefined
}

/** POST a host action; the notice line says what happened. */
async function act($: $T, path: string, body: unknown, done: string | undefined, failed: string): Promise<boolean> {
  const conn = hostConn()
  if (!conn) return false
  try {
    const r = await call($, conn, 'POST', path, body)
    if (!r.ok) {
      await note($, `${failed} (${errorCode(r)})`)
      return false
    }
    if (done) await note($, done)
    return true
  } catch {
    await note($, `${failed} (the daemon did not answer)`)
    return false
  }
}

/** The chat Input: POST /v1/say with the text as typed; whether the daemon took it. */
export async function say($: $T, text: string): Promise<boolean> {
  const conn = S.conn
  if (!conn || !isLive()) return false
  try {
    const r = await call($, conn, 'POST', '/v1/say', { text })
    if (!r.ok) await note($, `not sent (${errorCode(r)})`)
    return r.ok
  } catch {
    await note($, 'not sent (the daemon did not answer)')
    return false
  }
}

/** The invite as it is pasted: the whole command (what the pane shows and copies). */
export function inviteLine(ticket: string): string {
  return `/coroh join ${ticket}`
}

/**
 * The whole `/coroh join <ticket>` line onto a clipboard: `surface`'s, or
 * the session's first surface's when the share itself copies it. Whether it
 * took; the empty room says it (`invite`).
 */
export async function putInvite($: $T, surface?: Parameters<$T['ui']['copy']>[0]['surface']): Promise<boolean> {
  const ticket = S.ticket
  let copied = false
  if (ticket) {
    try {
      copied = (await $.ui.copy({ text: inviteLine(ticket), ...(surface ? { surface } : {}) })).isCopied === true
    } catch {
      copied = false
    }
  }
  await setRoom($, v => (v ? { ...v, invite: copied ? 'copied' : 'failed' } : v))
  return copied
}

/** `Copy again`, `Copy invite` and Room's `Copy`. */
export async function copyInvite($: $T, surface: Parameters<$T['ui']['copy']>[0]['surface']): Promise<void> {
  if (!S.ticket || S.mode !== 'host') return
  if (!(await putInvite($, surface))) return note($, NOT_COPIED)
  try {
    await $.ui.toast(COPIED)
  } catch {
    // The empty room says it.
  }
}

/** `Kick` on a guest: POST /v1/kick with that row's peer. */
export async function kick($: $T, peer: string): Promise<void> {
  await act($, '/v1/kick', { peer }, 'guest removed', 'not removed')
}

/** `Lock` / `Unlock`. */
export async function setLock($: $T, locked: boolean): Promise<void> {
  await act($, '/v1/lock', { locked }, undefined, locked ? 'not locked' : 'not unlocked')
}

/**
 * `→ Claude` on a guest's chat line: the daemon's framed text into the
 * host's own prompt box, byte for byte, never submitted.
 */
export async function forward($: $T, seq: number): Promise<void> {
  const conn = hostConn()
  if (!conn) return
  let r
  try {
    r = await call($, conn, 'GET', `/v1/chat/framed?seq=${seq}`)
  } catch {
    await note($, 'not put in your prompt box (the daemon did not answer)')
    return
  }
  const framed = r.status === 200 ? r.json?.framed : undefined
  if (typeof framed !== 'string') {
    await note($, `not put in your prompt box (${errorCode(r)})`)
    return
  }
  const cut = r.json?.cut === true
  const refused = await fillPrompt($, framed)
  if (refused) return note($, refused)
  await note(
    $,
    cut
      ? 'the line is in your prompt box, cut to fit: read it, then press Enter to send it to Claude'
      : 'the line is in your prompt box: read it, then press Enter to send it to Claude',
  )
}

/** `/coroh kick <name>`: one guest whose name is exactly `name`, ignoring case. */
export async function kickByName($: $T, name: string): Promise<string> {
  const conn = hostConn()
  if (!conn) return 'not sharing'
  const want = name.trim().toLowerCase()
  const view = await getRoom($)
  const hits = want ? (view?.members ?? []).filter(m => m.role === 'guest' && m.name.toLowerCase() === want) : []
  if (hits.length !== 1) return KICK_NO_MATCH
  try {
    const r = await call($, conn, 'POST', '/v1/kick', { peer: hits[0]!.peer })
    return r.ok ? 'removed one guest from the room' : `no one was removed (${errorCode(r)})`
  } catch {
    return 'the coroh daemon did not answer'
  }
}

/**
 * Clear what a room left in $.state; mode off; the status row goes. A
 * guest's tools come off and its Claude is told the room ended (guest.ts;
 * `reload`: this load never held the tools, so they are registered again
 * and disposed at once).
 */
export async function clearLink($: $T, opts: { reload?: boolean } = {}): Promise<void> {
  const wasGuest = S.mode === 'guest'
  stopFeed()
  stopCapture()
  dropPending()
  S.mode = 'off'
  S.conn = undefined
  S.ticket = undefined
  S.grantKey = undefined
  S.joinKey = undefined
  clearStatus($)
  if (wasGuest) await guestEnded($, opts).catch(() => undefined)
  // A host's tools come off (a reload's earlier load may have held them).
  const hosted = (await getRoom($).catch(() => null))?.role === 'host'
  if (!wasGuest) await syncSessionTools($, { end: true, reload: opts.reload === true && hosted })
  if (!wasGuest) await syncHostOfferTools($, { end: true, reload: opts.reload === true && hosted })
  if (!wasGuest) await closeJoin($)
  await closeNote($).catch(() => undefined)
  await setLink($, () => null)
  // No code, port or offer section outlives the room.
  await setRoom($, v => {
    if (!v) return v
    const n = v.code || v.guestCode || v.limit ? codeOff(v) : v
    const p = n.ports || n.portAsk || n.guestPorts || n.canOpenPorts !== undefined || n.exposure.some(x => x.code === 'ports') ? portsOff(n) : n
    return p.offers || p.guestOffer ? offersOff(p) : p
  }).catch(() => undefined)
}

export const NOT_SHARING = 'not sharing'
/** Left before the host let this person in: there was no session to sum up. */
export const LEFT_EARLY = 'Stopped asking to join.'

/**
 * What the session came to, from the view as it stood at its end; undefined
 * for a guest who was not in it.
 */
export function summaryOf(v: CorohRoomView, now: number): CorohSummary | undefined {
  const host = v.role === 'host'
  if (!host && v.state !== 'joined') return undefined
  const sum = (list: readonly { commits: number }[]) => list.reduce((n, o) => n + o.commits, 0)
  const mine = v.guestOffer?.list ?? []
  const gc = v.guestCode
  return {
    ...(v.since === undefined ? {} : { minutes: Math.max(1, Math.round((now - v.since) / 60_000)) }),
    others: v.members.filter(m => m.peer !== v.me).length,
    sent: sum(mine),
    taken: host ? Object.values(v.took ?? {}).reduce((n, c) => n + c, 0) : sum(mine.filter(o => o.state === 'taken')),
    ...(gc?.fetchedHead && gc.relation === 'same' ? { pulled: true as const } : {}),
  }
}

/** The room's end as an event: who it was with, by name, and what it came to. */
export function endedEvent(v: CorohRoomView, s: CorohSummary): RoomEvent {
  const guest = v.role === 'guest'
  const other = v.members.find(m => m.peer !== v.me)
  return {
    kind: 'ended',
    ...(guest ? hostPerson(v) : other ? person(v.members, other.identity, other.name) : {}),
    ...(s.others > 1 ? { others: s.others - 1 } : {}),
    ...(s.minutes === undefined ? {} : { minutes: s.minutes }),
    ...(guest ? { sent: s.sent } : {}),
    taken: s.taken,
  }
}

/** End the room, or leave it, now. The answer (and the toast) holds numbers only. */
async function stop($: $T): Promise<string> {
  const conn = S.conn
  const role = S.mode
  if (!isLive() || !conn) {
    await closePane($)
    return NOT_SHARING
  }
  // First, so that this end is not also heard as the other side's.
  stopFeed()
  const view = await getRoom($).catch(() => null)
  const summary = view ? summaryOf(view, await $.clock.now()) : undefined
  try {
    await call($, conn, 'POST', '/v1/stop', { reason: 'stop' }, 5000)
  } catch {
    // The lease ends it if the daemon is stuck.
  }
  await clearLink($)
  await setRoom($, () => null)
  await closePane($)
  if (!view || !summary) return role === 'guest' ? LEFT_EARLY : 'Session ended'
  await announce($, endedEvent(view, summary)).catch(() => undefined)
  const ended = ['Session ended', summaryText(role === 'host' ? 'host' : 'guest', summary)].filter(Boolean).join(' · ')
  try {
    await $.ui.toast(ended)
  } catch {
    // The answer says it.
  }
  return ended
}

async function closePane($: $T): Promise<void> {
  try {
    await $.ui.close({ id: PANE })
  } catch {
    // Not open.
  }
}

/** The ended pane's `Close`: the view goes, and the pane with it. */
export async function closeEnded($: $T): Promise<void> {
  if (isLive()) return
  await setRoom($, () => null)
  await closePane($)
}

export const STILL_SHARING = 'not ended: still sharing'
export const STILL_IN = 'not left: still in the session'
export const END_ARMED = 'Not ended. Press End now in the coroh pane within 30 seconds to end without the dialog.'
export const LEAVE_ARMED = 'Not left. Press Leave now in the coroh pane within 30 seconds to leave without the dialog.'

/** The dialog before a host ends or a guest leaves; undefined when no one would lose anything. Counts and fixed words only (ask.ts). */
function endAsk(v: CorohRoomView | null) {
  if (v?.role === 'host') {
    const n = v.members.filter(m => m.role === 'guest').length
    const guests = n === 1 ? '1 guest' : `${n} guests`
    return n ? { header: 'End session', question: `End the session for everyone? ${guests} will be disconnected.`, yes: 'End session', no: 'Keep sharing' } : undefined
  }
  const waits = v?.state === 'joined' && v.guestOffer?.list.some(isOpen)
  return waits ? { header: 'Leave', question: 'Leave the session? The host has not taken the work you sent, and cannot once you leave.', yes: 'Leave', no: 'Stay' } : undefined
}

/**
 * `/coroh stop`, the host's `End` and the guest's `Leave`: ends at once
 * unless the person, somewhere they can be asked, has something to be asked
 * about (`endAsk`). A press while the Button is armed is the answer itself.
 */
export async function endRoom($: $T, by: By): Promise<string> {
  const conn = S.conn
  const view = await getRoom($).catch(() => null)
  const ask = isLive() && conn && isPerson(by) ? endAsk(view) : undefined
  const armed = 'press' in by && view?.endArmed !== undefined && (await $.clock.now()) < view.endArmed
  if (!ask || armed || !(await hasSurface($))) return stop($)
  const said = await askPerson($, by, ask)
  // It ended by itself meanwhile (a re-attach keeps the daemon's token).
  if (S.conn?.token !== conn?.token) return NOT_SHARING
  if (said === 'yes') return stop($)
  const host = view?.role === 'host'
  if (said === 'no') return host ? STILL_SHARING : STILL_IN
  const until = (await $.clock.now()) + ARMED_MS
  await setRoom($, v => (v ? { ...v, endArmed: until } : v))
  $.clock.after(ARMED_MS, () => {
    setRoom($, v => (v?.endArmed === until ? { ...v, endArmed: undefined } : v)).catch(() => undefined)
  })
  // The Button it points at.
  await showPane($)
  return host ? END_ARMED : LEAVE_ARMED
}

/** The header's `End` or `Leave`: a room that goes on says why in the notice line. */
export async function endPress($: $T): Promise<void> {
  const said = await endRoom($, { press: true })
  if (isLive()) await note($, said)
}
