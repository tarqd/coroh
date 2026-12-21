// The host's actions behind the pane's buttons (plan §4 "Host pane"), the
// typed `/coroh kick <name>` and `/coroh stop`, forwarding a guest's chat
// line to the host's own prompt box, and the status row.
//
// - Every action posts to the local daemon only, by id (a Button's key
//   carries the peer or chat seq it acts on, never a name), and shows the
//   daemon's fixed error code in the notice line on a failure.
// - Forward to Claude: GET /v1/chat/framed builds the text (the daemon is
//   the only place a chat line is framed); the mod puts it in the host's own
//   prompt box byte for byte with `$.prompt.fill` and never submits: no
//   `$.prompt.submit`, `$.command.run` or `$.session.append` on that path.
//   The host reads it and presses Enter themselves.
// - Tool results switch: on takes two presses (the first shows what it
//   exposes); the pending first press is `S.pendingToolResults`, cancelled
//   by any other action and dropped at every room boundary (begin, attach, a
//   feed `ended`, clearLink); off is one press.
// - The status row (shared.ts `showStatus`, so that every write of the
//   room view rebuilds it): one `$.ui.status` line while sharing or a
//   guest, from counts and fixed words only (no peer text), cleared when the
//   room is left.

import { setToolResults, stopCapture } from './capture'
import { call, errorCode } from './daemon'
import { stopFeed } from './feed'
import { guestEnded } from './guest'
import { syncHostOfferTools } from './offers'
import { portsOff } from './ports'
import { CONFIRM_TOOL_RESULTS, PANE, S, cancelPending, clearStatus, codeOff, dropPending, getRoom, isLive, offersOff, setLink, setRoom } from './shared'
import type { $T } from './shared'

export { CONFIRM_TOOL_RESULTS }
export const COPIED = 'invite copied'
export const NOT_COPIED = 'could not copy here: select the ticket above'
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

/** The pairing-code Input: POST /v1/admit with the code as typed. */
export async function admit($: $T, code: string): Promise<void> {
  await cancelPending($)
  const conn = hostConn()
  if (!conn) return
  try {
    const r = await call($, conn, 'POST', '/v1/admit', { code })
    await note($, r.ok ? 'let in' : `not let in (${errorCode(r)})`)
  } catch {
    await note($, 'not let in (the daemon did not answer)')
  }
}

/** The chat Input: POST /v1/say with the text as typed; whether the daemon took it. */
export async function say($: $T, text: string): Promise<boolean> {
  await cancelPending($)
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

/** `Copy invite`: exactly the ticket onto the pressing surface's clipboard. */
export async function copyInvite($: $T, surface: Parameters<$T['ui']['copy']>[0]['surface']): Promise<void> {
  await cancelPending($)
  const ticket = S.ticket
  if (!ticket || S.mode !== 'host') return
  let copied = false
  try {
    copied = (await $.ui.copy({ text: ticket, surface })).isCopied === true
  } catch {
    copied = false
  }
  await note($, copied ? COPIED : NOT_COPIED)
}

/** `Reject` on a waiting request: POST /v1/reject with that row's peer. */
export async function reject($: $T, peer: string): Promise<void> {
  await cancelPending($)
  await act($, '/v1/reject', { peer }, 'request rejected', 'not rejected')
}

/** `Kick` on a guest: POST /v1/kick with that row's peer. */
export async function kick($: $T, peer: string): Promise<void> {
  await cancelPending($)
  await act($, '/v1/kick', { peer }, 'guest removed', 'not removed')
}

/** `Lock` / `Unlock`. */
export async function setLock($: $T, locked: boolean): Promise<void> {
  await cancelPending($)
  await act($, '/v1/lock', { locked }, undefined, locked ? 'not locked' : 'not unlocked')
}

/**
 * The tool results switch. Off → on: the first press only shows what it
 * exposes; the second posts `{ tool_results: true }`. On → off: one press.
 */
export async function toolResultsPress($: $T): Promise<void> {
  const conn = hostConn()
  if (!conn) return
  await cancelPending($, 'tool_results')
  const view = await getRoom($)
  const on = view?.session.tool_results === true
  if (!on && !S.pendingToolResults) {
    S.pendingToolResults = true
    await note($, CONFIRM_TOOL_RESULTS)
    return
  }
  S.pendingToolResults = false
  const want = !on
  try {
    const r = await call($, conn, 'POST', '/v1/session', { tool_results: want })
    if (!r.ok) {
      await note($, `tool results did not change (${errorCode(r)})`)
      return
    }
    const now = r.json?.session?.tool_results === true
    setToolResults(now)
    await setRoom($, v =>
      v
        ? {
            ...v,
            session: { ...v.session, tool_results: now },
            // Turning off takes the standing notice down (the daemon's list does the same).
            exposure: now ? v.exposure : v.exposure.filter(x => x.code !== 'tool_results'),
            notice: now ? 'tool results are shared from now on' : 'tool results are no longer shared',
          }
        : v,
    )
  } catch {
    await note($, 'tool results did not change (the daemon did not answer)')
  }
}

/**
 * `to Claude` on a guest's chat line: the daemon's framed text into the
 * host's own prompt box, byte for byte, never submitted.
 */
export async function forward($: $T, seq: number): Promise<void> {
  await cancelPending($)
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
  let draft = 'x'
  try {
    draft = (await $.prompt.read()).text
  } catch {
    // Unknown: append, so nothing the person typed is replaced.
  }
  let filled
  try {
    filled = await $.prompt.fill({ text: framed, mode: draft ? 'append' : 'replace' })
  } catch {
    await note($, 'could not fill your prompt box')
    return
  }
  if (!filled.isFilled) {
    await note($, `could not fill your prompt box${filled.refusal ? ` (${filled.refusal})` : ''}`)
    return
  }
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
  // A host's offer tools come off (a reload's earlier load may have held them).
  const hosted = (await getRoom($).catch(() => null))?.role === 'host'
  if (!wasGuest) await syncHostOfferTools($, { end: true, reload: opts.reload === true && hosted })
  await setLink($, () => null)
  // No Code section, no Ports section and no Offers section outlives the room.
  await setRoom($, v => {
    if (!v) return v
    const n = v.code || v.guestCode ? codeOff(v) : v
    const p = n.ports || n.guestPorts || n.canOpenPorts !== undefined || n.exposure.some(x => x.code === 'ports') ? portsOff(n) : n
    return p.offers || p.guestOffer || p.exposure.some(x => x.code === 'offers') ? offersOff(p) : p
  }).catch(() => undefined)
}

/** `/coroh stop`, the host's `Stop sharing` and the guest's `Leave` button. */
export async function stop($: $T): Promise<string> {
  const conn = S.conn
  const was = S.mode
  if (!isLive() || !conn) {
    try {
      await $.ui.close({ id: PANE })
    } catch {
      // Not open.
    }
    return 'not sharing'
  }
  try {
    await call($, conn, 'POST', '/v1/stop', { reason: 'stop' }, 5000)
  } catch {
    // The lease ends it if the daemon is stuck.
  }
  await clearLink($)
  await setRoom($, () => null)
  try {
    await $.ui.close({ id: PANE })
  } catch {
    // Not open.
  }
  return was === 'host' ? 'stopped sharing: the room is closed' : 'left the room'
}
