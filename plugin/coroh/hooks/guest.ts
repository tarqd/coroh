// The guest's side of a room: what happens once the host lets this person in
// (`guestJoined`, called wherever the room view may have become `joined`),
// and when the room ends for them (`guestEnded`, on every end path: the
// feed's `ended`, `/coroh stop` and `Leave`, a `session.end` that stops the
// room, and a re-attach that finds it gone).
//
// - Let in: this session's own prompts, replies, notes and turn ends are
//   shared from then on (capture.ts), nothing older; the session tools
//   (session.ts), the code tools (guestcode.ts) and the offer tools
//   (guestoffer.ts) are registered. Ended: capture was stopped by the end
//   path itself, and the tools come off here.
// - The guest's Claude is told of both by one `user` row each, fixed strings
//   with no peer text, each once per room (`told` in the room view survives a
//   reload): session.ts's row with the tools, and LEAVE_ROW here.

import { armCapture, resumeCapture, startCapture } from './capture'
import { chime } from './chime'
import { call, errorCode } from './daemon'
import { announce, hostPerson } from './events'
import { syncCodeTools } from './guestcode'
import { syncGuestOfferTools } from './guestoffer'
import { syncSessionTools } from './session'
import { KEEP, S, getRoom, mergeRows, rowView, scrollPane, setRoom, setRows } from './shared'
import type { $T, Conn } from './shared'

// ---- Fixed texts ---------------------------------------------------------------------

export const LEAVE_ROW = '[coroh] The shared session ended. The coroh tools are gone.'

export const YOU_ARE_IN = "You're in"

// ---- Module memory -------------------------------------------------------------------

/** The connection whose room this load has joined already (so the steps that are once per load are). */
let joinedOn: Conn | undefined
/** Just let in, and the transcript does not say so yet (`sayEntered`). */
let entering = false

function tell($: $T, text: string): void {
  // A `user` row waits for the next request; nothing here waits for it.
  $.session.append({ message: { type: 'user', content: [{ type: 'text', text }] } }).catch(() => undefined)
}

/**
 * The room view may have become `joined`: share this session from here on
 * and read the newest rows for the pane (each once per load), register the
 * tools, which tells the guest's Claude (once per room). `resume`: the state of
 * a room this load found joined already, whose capture an earlier load
 * began. `reload`: that earlier load may have held code or offer tools the
 * host no longer gives.
 */
export async function guestJoined($: $T, opts: { reload?: boolean; resume?: unknown } = {}): Promise<void> {
  const conn = S.conn
  if (S.mode !== 'guest' || !conn) return
  const v = await getRoom($)
  if (v?.role !== 'guest' || v.state !== 'joined' || S.conn !== conn) return
  const first = joinedOn !== conn
  joinedOn = conn
  if (first) {
    if (opts.resume) await resumeCapture($, opts.resume)
    else {
      chime($, 'in')
      try {
        await $.ui.toast(YOU_ARE_IN)
      } catch {
        // The pane shows the room.
      }
      entering = true
      armCapture()
      await startCapture($)
    }
  }
  await syncSessionTools($)
  // After the join row: the code row (once per room) follows it.
  await syncCodeTools($, { reload: opts.reload === true })
  // The offer tools: while the host takes offers and there is something to offer from (guestoffer.ts).
  await syncGuestOfferTools($, { reload: opts.reload === true })
  if (first) await loadTail($)
  // Last: the tools are there by the time it says so.
  await sayEntered($)
}

/** `You joined NAME's session`, once: when the first list of who is there has come (it follows the join), whose host has the colour. */
export async function sayEntered($: $T): Promise<void> {
  if (!entering) return
  const v = await getRoom($).catch(() => null)
  if (v?.role !== 'guest' || v.state !== 'joined' || !v.members.length || !entering) return
  entering = false
  await announce($, { kind: 'entered', ...hostPerson(v) }).catch(() => undefined)
}

/** GET /v1/rows?tail=KEEP&view=pane into the pane's rows, host's or guest's (merged by seq). */
export async function loadTail($: $T): Promise<void> {
  const conn = S.conn
  if (!conn) return
  try {
    const r = await call($, conn, 'GET', `/v1/rows?tail=${KEEP}&view=pane`)
    if (!r.ok || !Array.isArray(r.json?.rows)) return
    const got = (r.json.rows as unknown[]).map(rowView).filter(x => x !== undefined)
    if (got.length && S.conn === conn) {
      await setRows($, list => mergeRows(list, got))
      await scrollPane($, 'end')
    }
  } catch {
    // The feed's row events still fill the pane.
  }
}

/**
 * The room ended for this guest (any end path): the tools come off, and
 * the guest's Claude is told once, if it was told of the join.
 */
export async function guestEnded($: $T, opts: { reload?: boolean } = {}): Promise<void> {
  await syncSessionTools($, { end: true, reload: opts.reload === true })
  await syncCodeTools($, { end: true, reload: opts.reload === true })
  await syncGuestOfferTools($, { end: true, reload: opts.reload === true })
  let flipped = false
  await setRoom($, r => {
    flipped = false
    if (!r || r.role !== 'guest') return r
    const told = r.told ?? { join: false, end: false }
    flipped = told.join && !told.end
    return { ...r, told: { ...told, end: told.end || told.join } }
  }).catch(() => undefined)
  if (flipped) tell($, LEAVE_ROW)
}

// ---- The pane's guest action ------------------------------------------------------------

/** The join-code Input (a join-code room): POST /v1/code with the code as typed. */
export async function sendCode($: $T, code: string): Promise<void> {
  const conn = S.conn
  if (!conn || S.mode !== 'guest') return
  let notice: string
  try {
    const r = await call($, conn, 'POST', '/v1/code', { code })
    notice = r.ok ? 'code sent: asking to join' : `code not sent (${errorCode(r)})`
  } catch {
    notice = 'code not sent (the daemon did not answer)'
  }
  await setRoom($, v => (v ? { ...v, notice } : v))
}
