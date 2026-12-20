// What the mod's files share: the $.state atoms the pane draws from, and the
// module memory of this load (lost on a reload; `link` in $.state is what
// survives one).

import { atom, read, update } from 'claude-code'
import type { EngineInterface } from 'claude-code'

import type { CorohChatLine, CorohLink, CorohRoomView, CorohRowView } from '../types'

export type $T = EngineInterface

// Change a tag when that value's fields change: a value an earlier version
// stored outlives a reload, and is then read as the initial.
const room = atom({ plugin: 'coroh', key: 'room' } as const, null as CorohRoomView | null, { shape: 'room-3' })
const chat = atom({ plugin: 'coroh', key: 'chat' } as const, [] as CorohChatLine[], { shape: 'chat-1' })
const rows = atom({ plugin: 'coroh', key: 'rows' } as const, [] as CorohRowView[], { shape: 'rows-1' })
const link = atom({ plugin: 'coroh', key: 'link' } as const, null as CorohLink | null, { shape: 'link-1' })

// Every read and write of them goes through these (the validator reads a
// state reference only in the file that makes it). A read while a render
// hook draws subscribes that drawing.
export function getRoom($: $T) {
  return read($, room)
}
export async function setRoom($: $T, fn: (v: CorohRoomView | null) => CorohRoomView | null) {
  const v = await update($, room, fn)
  // The status row follows the room view.
  showStatus($, v)
  return v
}
export function getChat($: $T) {
  return read($, chat)
}
export function setChat($: $T, fn: (v: CorohChatLine[]) => CorohChatLine[]) {
  return update($, chat, fn)
}
export function getRows($: $T) {
  return read($, rows)
}
export function setRows($: $T, fn: (v: CorohRowView[]) => CorohRowView[]) {
  return update($, rows, fn)
}
export function getLink($: $T) {
  return read($, link)
}
export function setLink($: $T, fn: (v: CorohLink | null) => CorohLink | null) {
  return update($, link, fn)
}

/** The pane's id. */
export const PANE = 'coroh'
/** Lines of chat and rows kept for drawing. */
export const KEEP = 300
/**
 * Most characters of a row's text the pane draws; a row view keeps one more,
 * so the pane knows there was more (the whole row stays in the daemon's
 * store, where the guest's Claude reads it).
 */
export const ROW_DRAW_CHARS = 4000

/** One row of a daemon answer or a `row` feed event, as the pane keeps it. */
export function rowView(v: any): CorohRowView | undefined {
  if (typeof v?.seq !== 'number') return undefined
  const kinds = ['prompt', 'reply', 'tool', 'tool_result'] as const
  const kind = kinds.find(k => k === v.kind)
  if (!kind) return undefined
  return {
    seq: v.seq,
    ts: typeof v.ts === 'number' ? v.ts : 0,
    kind,
    ...(typeof v.name === 'string' ? { name: v.name.slice(0, 128) } : {}),
    ...(v.is_error === true ? { isError: true } : {}),
    text: typeof v.text === 'string' ? v.text.slice(0, ROW_DRAW_CHARS + 1) : '',
    truncated: v.truncated === true,
  }
}

/** `held` and `got` as one list: each seq once (the one held wins), ascending, the newest KEEP. */
export function mergeRows(held: readonly CorohRowView[], got: readonly CorohRowView[]): CorohRowView[] {
  const seen = new Set(held.map(r => r.seq))
  const fresh = got.filter(r => !seen.has(r.seq) && (seen.add(r.seq), true))
  if (fresh.length === 0) return [...held]
  return [...held, ...fresh].sort((a, b) => a.seq - b.seq).slice(-KEEP)
}

/** How to reach this session's daemon: what `coroh daemon start` printed. */
export type Conn = {
  socket: string
  token: string
  pid: number
  version: string
  api: number
}

export type Mode = undefined | 'off' | 'host' | 'guest'

/**
 * This load's memory. `mode` undefined means not looked at yet: every hook
 * runs `init` first, which reads only `link` from $.state.
 */
export const S: {
  mode: Mode
  /** The daemon's address and token (never in $.state). */
  conn: Conn | undefined
  /** The binary the daemon was started from. */
  bin: string | undefined
  /** The override path the last share or join answer named as untrusted (`/coroh trust` trusts it); only a command answer sets it. */
  pendingTrust: string | undefined
  /** The download `/coroh install` asked consent for; never outlives a reload. */
  pendingInstall: { url: string; digest: string; target: string; dest: string } | undefined
  /** The `userConfig` values. */
  /** (`tool_results`, the default of a fresh share, is read by capture.ts: `setCaptureOptions`.) */
  options: { bin_path: string }
  /**
   * The room's ticket, read from /v1/state at share, attach and re-attach,
   * for the pane's invite block (never in $.state).
   */
  ticket: string | undefined
  /**
   * The pending first press of the host pane's tool results switch (host.ts).
   * It belongs to one room: every room boundary (begin, attach, a feed
   * `ended`, clearLink) drops it, so a press made in one room is never the
   * second press in the next.
   */
  pendingToolResults: boolean
} = {
  mode: undefined,
  conn: undefined,
  bin: undefined,
  pendingTrust: undefined,
  pendingInstall: undefined,
  options: { bin_path: '' },
  ticket: undefined,
  pendingToolResults: false,
}

/** Sharing or a guest: the mod does anything at all only then. */
export function isLive(): boolean {
  return S.mode === 'host' || S.mode === 'guest'
}

// ---- The status row --------------------------------------------------------------

/** The status line shown last by this load (undefined: none). */
let shownStatus: string | undefined

const GUEST_STATES = ['connecting', 'pending', 'need_code', 'joined', 'ended']

/** The status line for a room view: counts and fixed words only. */
export function statusText(v: CorohRoomView): string {
  if (v.role === 'guest') {
    const state = GUEST_STATES.includes(v.state) ? v.state : 'unknown'
    return `coroh: watching · ${state}`
  }
  const n = v.members.filter(m => m.role === 'guest').length
  const m = v.requests.length
  const parts = [`coroh: sharing`, `${n} guest${n === 1 ? '' : 's'}`, `${m} waiting`]
  if (!v.locked) parts.push('unlocked')
  if (v.session.tool_results) parts.push('tool results shared')
  if (v.capture?.stopped) parts.push('capture stopped')
  return parts.join(' · ')
}

/** After every write of the room view: the status row while sharing or a guest. */
export function showStatus($: $T, v: CorohRoomView | null): void {
  if (!isLive() || !v || v.state === 'ended') {
    if (shownStatus !== undefined) clearStatus($)
    return
  }
  const text = statusText(v)
  if (text === shownStatus) return
  shownStatus = text
  try {
    $.ui.status(text)
  } catch {
    // The pane is the record.
  }
}

/** The status row goes (the room was left, stopped or ended). */
export function clearStatus($: $T): void {
  shownStatus = undefined
  try {
    $.ui.status(undefined)
  } catch {
    // Nothing shown.
  }
}
