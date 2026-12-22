// Sizes as the mod writes them, and what it says of a transfer that stopped
// at this side's size warning (DESIGN.md "Limits"). The daemon enforces the
// warning and answers `over_limit` with numbers; every sentence here is fixed
// words around those numbers, as the daemon's own (limit.rs), whose text is
// never passed on. Changing the warning is limit.ts.

import { count } from './code'
import { setRoom } from './shared'
import type { $T } from './shared'
import type { CorohRoomView } from '../types'

/** A size as a person reads it: `812 B`, `612.4 MiB` (the daemon's `size_text`). */
export function bytesText(n: number): string {
  if (n < 1024) return `${n} B`
  const units = ['KiB', 'MiB', 'GiB']
  let v = n / 1024
  let i = 0
  // What would round to 1024.0 is one of the next.
  while (v >= 1023.95 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v.toFixed(1)} ${units[i]}`
}

/** A count as a person reads it: `2,400,000`. */
export function countText(n: number): string {
  return String(n).replace(/\B(?=(\d{3})+$)/g, ',')
}

/** `1 object`, `2,400 objects`. */
export function counted(n: number, what: string): string {
  return `${countText(n)} ${what}${n === 1 ? '' : 's'}`
}

const PROCEED =
  'To go ahead, the person at this end runs /coroh limit <size> (for example /coroh limit 4g) or /coroh limit off, ' +
  'or presses Allow bigger in the coroh pane; then ask again. A tool cannot change it.'
/** The Buttons that start a transfer: pressed again, it goes on. */
export type Press = 'Review' | 'Pull'
/** `PROCEED` for one that the person's own press started. */
const proceed = (press?: Press): string =>
  press ? `To go ahead, type /coroh limit <size> (for example /coroh limit 4g) or /coroh limit off, or press Allow bigger under Room; then press ${press} again.` : PROCEED
const WALL_CLOCK = 'Transfers have ten minutes while the size warning is at its defaults.'
/** `over_limit` where its numbers are not known: a card, which keeps the code alone. */
export const OVER_LIMIT = 'it is over your size warning. Allow bigger under Room in the coroh pane, then try again. Nothing was kept.'
/** `too_many_objects`, the bound on one pack that no setting moves, where its numbers are not known. */
export const TOO_MANY_OBJECTS = 'it has more objects than the 8,000,000 coroh takes in at once, which /coroh limit cannot change. Nothing was kept.'
/** What the descriptions of the tools that bring something in say of sizes. */
export const SIZE_NOTE =
  "Its answer says how big it was. One that passes the size warning at this end stops, keeps nothing and says its size; only your user can allow more (/coroh limit, or the coroh pane), so tell them, and don't retry until they have."

/** The numbers of an `over_limit` error or event, with the warning's threshold in words. */
function overOf(err: any): { what: string; size: number; threshold: string; n: (k: string) => number } | undefined {
  const size = count(err?.size)
  const at = count(err?.threshold)
  if (err?.code !== 'over_limit' || size === undefined || at === undefined) return undefined
  const units: Readonly<Record<string, string>> = { pack_objects: 'object', tree_files: 'file', tree_folders: 'folder', offer_commits: 'commit', offer_objects: 'object' }
  const what = typeof err.what === 'string' ? err.what : ''
  const threshold = Object.hasOwn(units, what) ? counted(at, units[what]!) : bytesText(at)
  return { what, size, threshold, n: k => count(err[k]) ?? 0 }
}

/** A pack of more objects than any may have, with its numbers; undefined for any other error. */
function hardText(err: any): string | undefined {
  const size = count(err?.size)
  const most = count(err?.threshold)
  if (err?.code !== 'too_many_objects' || size === undefined || most === undefined) return undefined
  const offer = count(err.offer)
  const what = offer === undefined ? 'not fetched: the pack' : `not taken: offer ${offer}`
  return `${what} has ${counted(size, 'object')}, and coroh takes in at most ${countText(most)} at once. Nothing was kept. No size warning stopped it: /coroh limit cannot change that.`
}

/** What stopped, how big it was and where the warning stands; undefined for any other error. */
function overText(err: any, press?: Press): string | undefined {
  const o = overOf(err)
  if (!o) return undefined
  const { size, threshold, n } = o
  const said = (): string | undefined => {
    switch (o.what) {
      case 'pack_objects':
        return `not fetched: the pack has ${counted(size, 'object')} and your size warning is at ${threshold}.`
      case 'pack_bytes':
        return `stopped at ${bytesText(size)}: the pack is larger than your size warning (${threshold}); it has ${counted(n('objects'), 'object')} and its whole size is known only when it has arrived.`
      case 'room_bytes':
        return `stopped: with this pack (${bytesText(size)} so far) the code fetched in this room would pass your size warning (${threshold}; ${bytesText(n('kept'))} kept so far).`
      case 'tree_bytes':
      case 'tree_files':
      case 'tree_folders':
        return `not copied: the files would take ${bytesText(n('bytes'))} (${counted(n('files'), 'file')}, ${counted(n('folders'), 'folder')}) and your size warning is at ${threshold}.`
      case 'offer_commits':
        return `not taken: offer ${n('offer')} has ${counted(size, 'commit')} and your size warning is at ${threshold}.`
      case 'offer_objects':
        return `not taken: offer ${n('offer')} has ${counted(size, 'object')} and your size warning is at ${threshold}.`
      case 'offer_bytes':
        return `stopped at ${bytesText(size)}: offer ${n('offer')} is larger than your size warning (${threshold}).`
      case 'offers_kept_bytes':
        return `stopped: with offer ${n('offer')} (${bytesText(size)} so far) the work kept in this room would pass your size warning (${threshold}; ${bytesText(n('kept'))} kept so far).`
      default:
        return undefined
    }
  }
  const words = said()
  return words && `${words} Nothing was kept. ${proceed(press)}`
}

/**
 * A daemon error as a tool answers it: a stop at the warning by its numbers,
 * any other by its code's sentence in `table` (`other` for a code it does not
 * have), and how to go on after one that ran out of the default's ten minutes.
 */
export function failureText(err: any, table: Readonly<Record<string, string>>, other: string, press?: Press): string {
  const over = hardText(err) ?? overText(err, press)
  if (over) return over
  const code = err?.code
  const said = typeof code === 'string' && Object.hasOwn(table, code) ? table[code]! : other
  return err?.wall_clock === true ? `${said}${said.endsWith('.') ? '' : '.'} ${WALL_CLOCK} ${proceed(press)}` : said
}

/** The pane's notice for a transfer that stopped at the warning, by its error or its feed event; `press`: the Button that started it, if one did. */
export function overNotice(err: any, press?: Press): string | undefined {
  const o = overOf(err)
  return o && `A transfer stopped at your size warning (${o.threshold}). Allow bigger, then ${press ? `press ${press}` : 'ask Claude'} again.`
}

/** The notice for a start the daemon refused at the warning: no feed event tells of it. */
export async function noteRefused($: $T, err: any, press?: Press): Promise<void> {
  const notice = overNotice(err, press)
  if (notice) await setRoom($, v => (v ? { ...v, notice } : v)).catch(() => undefined)
}

/** `limit` of a state, an event or the route's answer as the view keeps it: absent at the defaults. */
export function limitOf(v: any): CorohRoomView['limit'] {
  if (v?.mode === 'off') return { mode: 'off' }
  const bytes = count(v?.bytes)
  return v?.mode === 'raised' && bytes ? { mode: 'raised', bytes } : undefined
}

/** The view with the warning where the daemon says it stands. */
export function applyLimit(said: any): (v: CorohRoomView) => CorohRoomView {
  const limit = limitOf(said)
  return v => {
    const { limit: _was, ...rest } = v
    return limit ? { ...rest, limit } : rest
  }
}
