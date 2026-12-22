// What happened in the room, said twice in the same words: a line of the
// pane's timeline that this mod makes itself (`kind: 'event'`, drawn
// `· text`), and a row placed in the transcript (`$.ui.place`, drawn by
// placed.tsx from the `placed` atom). The names in both are peer text: they
// are drawn as Text and nothing else, and go into no toast, notice, status
// line, command's answer or model request. `$.ui.place` is given a counted id
// alone, and what it places is display only: neither the model nor the
// transcript file ever has it.
//
// A guest can make rows happen, so they are few: one per person and kind a
// minute, ROWS_PER_ROOM a room. Past that the pane alone says it.

import { plain } from './code'
import { KEEP, colorOf, setChat, setPlaced } from './shared'
import type { $T } from './shared'
import type { CorohMember, CorohPlacedRow, CorohRoomView, CorohSummary } from '../types'

/** `who`: the person it is about, by identity or peer id (the limit's key, never stored). */
export type RoomEvent = CorohPlacedRow & { who?: string }

/** The same person's row of the same kind is not placed again within this. */
export const ROW_EVERY_MS = 60_000
/** Most rows placed for one room; the last is kept for its end. */
export const ROWS_PER_ROOM = 30
/** Placed rows still known, the newest. */
export const PLACED_KEPT = 40

/** `1 commit`, `3 commits`. */
export const commitsText = (n: number) => (n === 1 ? '1 commit' : `${n} commits`)
/** `1 file`, `3 files`. */
export const filesText = (n: number) => (n === 1 ? '1 file' : `${n} files`)

/** Someone as an event names them: `id` an identity or a peer id; the colour while they are in the room. */
export function person(members: readonly CorohMember[], id: string, name: string): { who: string; name: string; color?: string } {
  const here = id !== '' && members.some(m => m.identity === id || m.peer === id)
  return { who: id, name: plain(name, 64), ...(here ? { color: colorOf(members, id) } : {}) }
}

/** Who the host is among the members, for their name and colour. */
export function hostIs(v: CorohRoomView): { id: string; name: string } {
  const host = v.members.find(m => m.role === 'host')
  return { id: host?.identity ?? '', name: host?.name || v.hostName || 'the host' }
}

/** The host, as an event names them. */
export function hostPerson(v: CorohRoomView) {
  const { id, name } = hostIs(v)
  return person(v.members, id, name)
}

/** `42 min · 3 commits taken` (a host's), `42 min · 2 commits sent, 2 taken` (a guest's): numbers only, what is none left out. */
export function summaryText(role: CorohRoomView['role'], s: Pick<CorohSummary, 'minutes' | 'sent' | 'taken'>, short = false): string {
  const sent = short ? `${s.sent} sent` : `${commitsText(s.sent)} sent`
  const work = role === 'host' ? (s.taken ? `${commitsText(s.taken)} taken` : '') : s.sent ? `${sent}, ${s.taken} taken` : ''
  return [s.minutes === undefined ? '' : `${s.minutes} min`, work].filter(Boolean).join(' · ')
}

/** The sentence, in two: what stands before the name and what after it (a row without a name has it all in the first). */
export function eventWords(e: CorohPlacedRow): [string, string] {
  const commits = commitsText(e.n ?? 0)
  switch (e.kind) {
    case 'shared':
      return [`Sharing started${e.copied ? ' · invite copied' : ''}`, '']
    case 'joined':
      return ['', ' joined']
    case 'left':
      return ['', ' left']
    case 'entered':
      return ['You joined ', "'s session"]
    case 'sent':
      return ['', ` sent ${commits}`]
    case 'copied':
      return ['You copied ', `'s ${commits}${e.files === undefined ? '' : ` · ${filesText(e.files)}`}`]
    case 'offered':
      return ['You sent ', ` ${commits}`]
    case 'took':
      return ['', ` took your ${commits}`]
    case 'pulled':
      return [`You pulled${e.n === undefined ? '' : ` ${commits}`} from `, '']
    case 'ended': {
      const came = summaryText(e.sent === undefined ? 'host' : 'guest', { minutes: e.minutes, sent: e.sent ?? 0, taken: e.taken ?? 0 })
      const after = came ? ` · ${came}` : ''
      if (!e.name) return [`Sharing ended${after}`, '']
      const more = e.others ? ` and ${e.others === 1 ? '1 other' : `${e.others} others`}` : ''
      return ['Session with ', `${more} ended${after}`]
    }
  }
}

export function eventText(e: CorohPlacedRow): string {
  const [before, after] = eventWords(e)
  return `${before}${e.name ?? ''}${after}`
}

/** This room's rows: how many were placed, and when the last of each person and kind was. */
let placed = { count: 0, at: new Map<string, number>() }

/** A fresh room: its rows are counted anew. */
export function freshRows(): void {
  placed = { count: 0, at: new Map() }
}

/** Whether a row may be placed now; counted if so. */
function rowDue(e: RoomEvent, now: number): boolean {
  if (placed.count >= (e.kind === 'ended' ? ROWS_PER_ROOM : ROWS_PER_ROOM - 1)) return false
  if (e.who !== undefined) {
    const key = `${e.kind} ${e.who}`
    const last = placed.at.get(key)
    if (last !== undefined && now >= last && now - last < ROW_EVERY_MS) return false
    placed.at.set(key, now)
  }
  placed.count++
  return true
}

/** The event as the timeline's newest line (its seq is the chat line's before it, `CorohChatLine`), and as a row at the transcript's end. */
export async function announce($: $T, e: RoomEvent): Promise<void> {
  const ts = await $.clock.now()
  // Who came and went is in the chat already, from the room itself (`gus (0a1b2c3d) joined`).
  if (e.kind !== 'joined' && e.kind !== 'left') {
    await setChat($, list =>
      [...list, { seq: list.at(-1)?.seq ?? 0, ts, who: '', from: null, kind: 'event' as const, text: eventText(e), verified: true }].slice(-KEEP),
    )
  }
  if (!rowDue(e, ts)) return
  const { who: _who, ...row } = e
  let id = ''
  try {
    await setPlaced($, v => {
      id = `coroh-${v.next}`
      return { next: v.next + 1, rows: Object.fromEntries([...Object.entries(v.rows), [id, row]].slice(-PLACED_KEPT)) }
    })
  } catch {
    return
  }
  // Nothing waits for it, and one that no surface draws changes nothing: the pane has the line.
  $.ui.place({ id }).catch(() => undefined)
}
