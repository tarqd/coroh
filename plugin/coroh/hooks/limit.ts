// The person's control of this side's size warning, for this room (DESIGN.md
// "Limits"): `/coroh limit` and one row of the pane's Room view.
//
// Raising it, or turning it off, is a person's act: POST /v1/limit wants the
// key this load shared or joined with, which is sent only `by` a person (a
// typed command, a pane press). Back to the defaults needs the token alone.
// So this file is imported by register.tsx and view.tsx and by no file that
// answers a tool (crates/coroh-cli/tests/mod_asks.rs), and no tool's answer
// can lift what stopped it.

import { call, errorCode } from './daemon'
import { S, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import { applyLimit, bytesText } from './sizes'
import type { CorohRoomView } from '../types'

/** Where the warning can go: a size in bytes, no warning, or the defaults. */
type LimitTo = 'default' | 'off' | number

export const LIMIT_USAGE = 'usage: /coroh limit [<size like 800m or 4g> | off | default]'
export const NO_ROOM = 'not sharing, and in no room: there is no size warning to change'
/** After a reload: the key went with the load that shared or joined. */
export const LIMIT_NO_KEY =
  "size warnings did not change: this session no longer holds the room's key; share or join again to change them"
export const LIMIT_OFF = 'size warnings are off for this room; a transfer still stops when the disk runs short'
export const LIMIT_DEFAULT = 'size warnings are back to the defaults'

/** Largest size the daemon takes (`RAISED_MAX`). */
const SIZE_MAX = 2 ** 50

/** The defaults in bytes a raise can fall short of: the daemon keeps the larger, so they stay (DESIGN.md "Limits"). */
const DEFAULTS: readonly (readonly [number, string])[] = [
  [256 * 1024 ** 2, 'an offer 256 MiB'],
  [512 * 1024 ** 2, 'a fetch 512 MiB'],
  [1024 ** 3, 'a room 1 GiB'],
  [2 * 1024 ** 3, "a clone's files 2 GiB"],
]
/** What a raise to `bytes` leaves where it was, in words; empty from 2 GiB. */
const staying = (bytes: number): string =>
  DEFAULTS.filter(([n]) => n > bytes)
    .map(([, words]) => words)
    .join(', ')
/** What any raise takes away, whatever its size. */
const UNCOUNTED = 'counts (objects, commits, files) and the ten minutes no longer stop a transfer'

/** The words after `/coroh limit`: `show` with none, undefined when they are no size, `off` or `default`. */
export function parseLimit(words: string): LimitTo | 'show' | undefined {
  if (words === '') return 'show'
  if (words === 'off' || words === 'default') return words
  const m = /^(\d+(?:\.\d+)?)\s*([kmgt])(?:i?b)?$/i.exec(words)
  if (!m) return undefined
  const bytes = Math.round(Number(m[1]) * 1024 ** ('kmgt'.indexOf(m[2]!.toLowerCase()) + 1))
  return bytes >= 1 && bytes <= SIZE_MAX ? bytes : undefined
}

/** The bare command's answer: where the warning stands. */
export async function limitAnswer($: $T): Promise<string> {
  const v = await getRoom($).catch(() => null)
  if (!S.conn || !v) return NO_ROOM
  if (!v.limit) return 'size warnings: at the defaults (a fetch 512 MiB, a room 1 GiB; /coroh limit <size> or off changes it for this room)'
  if (v.limit.mode === 'off') return 'size warnings: off for this room'
  const stay = staying(v.limit.bytes)
  return `size warnings: raised to ${bytesText(v.limit.bytes)} for this room${stay && `, where the default is not larger (${stay})`}; ${UNCOUNTED}`
}

/** POST /v1/limit; the fixed sentence for what happened. */
export async function setLimit($: $T, to: LimitTo, by?: { person: true }): Promise<string> {
  const conn = S.conn
  if (!conn) return NO_ROOM
  const host = S.mode === 'host'
  let key = {}
  if (to !== 'default') {
    const held = by?.person ? (host ? S.grantKey : S.joinKey) : undefined
    if (!held) return LIMIT_NO_KEY
    key = host ? { grant_key: held } : { join_key: held }
  }
  let r
  try {
    r = await call($, conn, 'POST', '/v1/limit', { transfer: to, ...key })
  } catch {
    return 'size warnings did not change (the daemon did not answer)'
  }
  if (!r.ok) return r.status === 403 ? LIMIT_NO_KEY : r.status === 409 ? NO_ROOM : `size warnings did not change (${errorCode(r)})`
  // A notice of a stop, or of the setting before, no longer holds.
  await setRoom($, v => (v && v.state !== 'ended' ? { ...applyLimit(r.json?.limit)(v), notice: undefined } : v))
  if (to === 'default') return LIMIT_DEFAULT
  if (to === 'off') return LIMIT_OFF
  const stay = staying(to)
  return stay
    ? `size warnings below ${bytesText(to)} are raised to it for this room, and none is lowered: the larger defaults stay (${stay}); ${UNCOUNTED}`
    : `transfers up to ${bytesText(to)} now go ahead without a warning in this room; ${UNCOUNTED}`
}

/** The row's words. */
export function limitLine(v: CorohRoomView): string {
  if (!v.limit) return 'Size warnings: defaults'
  if (v.limit.mode === 'off') return 'Size warnings: off'
  const size = bytesText(v.limit.bytes)
  return `Size warnings: ${staying(v.limit.bytes) ? `${size}, or the default if larger` : `up to ${size}`}; no counts, no time limit`
}
export const ALLOW_BIGGER = 'Allow bigger'
export const BACK_TO_DEFAULTS = 'Back to defaults'

/** The row's Button: one press either way, as it can be taken back and gives nobody anything. */
export async function limitPress($: $T, to: 'default' | 'off'): Promise<void> {
  const notice = await setLimit($, to, { person: true })
  await setRoom($, v => (v ? { ...v, notice } : v))
}
