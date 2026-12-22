// The reply behind a note. `Show reply` reads the final reply of that note's
// turn from this session's own daemon (GET /v1/rows/turn), when the person
// presses and never before; it is kept in the `pane` atom, cut to what is
// drawn, until another note is opened, `Hide reply`, or the room's boundary.

import { call } from './daemon'
import { ROW_DRAW_CHARS, S, getPaneUi, isLive, setPaneUi } from './shared'
import type { $T } from './shared'
import type { CorohOpenNote } from '../types'

/** Most lines of an open reply the pane draws. */
export const REPLY_LINES = 40

/** `text` cut to `lines` lines and `chars` characters, and whether anything was left out. */
export function clip(text: string, lines = REPLY_LINES, chars = ROW_DRAW_CHARS): { text: string; more: boolean } {
  const cps = Array.from(text)
  const all = (cps.length > chars ? cps.slice(0, chars).join('') : text).split('\n')
  return { text: all.slice(0, lines).join('\n'), more: cps.length > chars || all.length > lines }
}

/** What a /v1/rows/turn answer holds, as the pane draws it. */
function replyOf(r: { status: number; json: any }): Omit<CorohOpenNote, 'seq'> {
  const reply = r.status === 200 ? r.json?.reply : undefined
  if (reply === null || (typeof reply?.text === 'string' && !reply.text.trim())) return { state: 'none', text: '', more: false }
  if (typeof reply?.text !== 'string') return { state: 'failed', text: '', more: false }
  const cut = clip(reply.text)
  return { state: 'ok', text: cut.text, more: cut.more || reply.cut === true }
}

/** The one Button of a note: its reply opens (in the place of any open one), or closes. */
export async function toggleNote($: $T, seq: number): Promise<void> {
  if ((await getPaneUi($)).open?.seq === seq) return closeNote($)
  const conn = S.conn
  if (!conn || !isLive()) return
  await setPaneUi($, v => ({ ...v, open: { seq, state: 'loading', text: '', more: false } }))
  const got = await call($, conn, 'GET', `/v1/rows/turn?seq=${seq}`).then(replyOf, () => replyOf({ status: 0, json: undefined }))
  // Another note, or another room, may have come meanwhile.
  if (S.conn !== conn) return
  await setPaneUi($, v => (v.open?.seq === seq && v.open.state === 'loading' ? { ...v, open: { seq, ...got } } : v))
}

/** No note is open (`Hide reply`, and every way a room ends). */
export async function closeNote($: $T): Promise<void> {
  await setPaneUi($, ({ open: _open, ...rest }) => rest)
}
