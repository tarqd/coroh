// What the mod's files share: the $.state atoms the pane draws from, and the
// module memory of this load (lost on a reload; `link` in $.state is what
// survives one).

import { atom, read, update } from 'claude-code'
import type { EngineInterface } from 'claude-code'

import type { CorohChatLine, CorohExposure, CorohGuestCodeView, CorohLink, CorohOpenNote, CorohPaneUi, CorohRoomView, CorohRowView, CorohWorkspace } from '../types'

export type $T = EngineInterface

// Change a tag when that value's fields change: a value an earlier version
// stored outlives a reload, and is then read as the initial.
const room = atom({ plugin: 'coroh', key: 'room' } as const, null as CorohRoomView | null, { shape: 'room-10' })
const chat = atom({ plugin: 'coroh', key: 'chat' } as const, [] as CorohChatLine[], { shape: 'chat-1' })
const rows = atom({ plugin: 'coroh', key: 'rows' } as const, [] as CorohRowView[], { shape: 'rows-3' })
const link = atom({ plugin: 'coroh', key: 'link' } as const, null as CorohLink | null, { shape: 'link-1' })
const workspace = atom({ plugin: 'coroh', key: 'workspace' } as const, null as CorohWorkspace | null, { shape: 'workspace-1' })
/** The default of the person's own view choices (`CorohPaneUi`). */
export const PANE_UI: CorohPaneUi = { tab: 'chat' }
const pane = atom({ plugin: 'coroh', key: 'pane' } as const, PANE_UI as CorohPaneUi, { shape: 'pane-3' })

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
/** The guest's repository and worktree move (workspace.ts); kept across a reload. */
export function getWorkspace($: $T) {
  return read($, workspace)
}
export function setWorkspace($: $T, fn: (v: CorohWorkspace | null) => CorohWorkspace | null) {
  return update($, workspace, fn)
}
/** The person's own view choices, whatever was stored. */
function paneUi(v: Partial<CorohPaneUi> | null | undefined): CorohPaneUi {
  const o: Partial<CorohOpenNote> | undefined = v?.open
  const open = typeof o?.seq === 'number' && typeof o.text === 'string' && ['loading', 'ok', 'none', 'failed'].includes(o.state ?? '') ? (o as CorohOpenNote) : undefined
  return { tab: v?.tab === 'room' ? 'room' : 'chat', ...(open ? { open } : {}) }
}
export async function getPaneUi($: $T): Promise<CorohPaneUi> {
  return paneUi(await read($, pane))
}
export function setPaneUi($: $T, fn: (v: CorohPaneUi) => CorohPaneUi) {
  return update($, pane, v => paneUi(fn(paneUi(v))))
}

/** The pane's id. */
export const PANE = 'coroh'
/** What the pane is opened with (`rows`: the body rows it asks for above the prompt on a narrow terminal). */
export const PANE_OPEN = { id: PANE, title: 'coroh', rows: 8 } as const

const PEER_COLORS = ['#5B8DEF', '#E0763A', '#3FB68B', '#C264D8', '#D9A62E', '#E0567A'] as const
/** The colour a person has in the pane, the same everywhere: by the first byte of their peer id. */
export function peerColor(peer: string): (typeof PEER_COLORS)[number] {
  const byte = Number.parseInt(peer.slice(0, 2), 16)
  return PEER_COLORS[Number.isNaN(byte) ? 0 : byte % PEER_COLORS.length]!
}

/**
 * Moves the pane to its first or last row: on the terminal its scroll Box,
 * elsewhere the whole tree (the one window there), so at the end the newest
 * rows and the chat Input below them show. A refusal or a failure changes
 * nothing. Never called from a render hook.
 */
export async function scrollPane($: $T, to: 'start' | 'end'): Promise<void> {
  try {
    await $.ui.scroll({ in: PANE, to })
  } catch {
    // Nothing to move, or no pane to move it in.
  }
}
/**
 * What a guest's own daemon may say about a refused join (`ended.code`): a
 * closed set; any other value is `other`.
 */
export const DENY_CODES: readonly string[] = [
  'same_identity',
  'wrong_code',
  'locked',
  'kicked',
  'proto_mismatch',
  'rate_limited',
  'request_timeout',
  'requests_full',
  'rejected',
  'no_bots',
  'identity_proof',
  'other',
]
/** A coroh identity name, as the daemon checks it (`valid_label`). */
export const IDENTITY_NAME = /^[A-Za-z0-9_][A-Za-z0-9._-]{0,31}$/
/** Whether `v` is a coroh identity name. */
export function isIdentityName(v: unknown): v is string {
  return typeof v === 'string' && IDENTITY_NAME.test(v)
}
/** The daemon's standing exposure lines (its own fixed sentences). */
export function exposureLines(v: unknown): CorohExposure[] {
  return (Array.isArray(v) ? v : []).map(exposureLine)
}
export function exposureLine(v: any): CorohExposure {
  const str = (s: unknown, max: number) => (typeof s === 'string' ? s.slice(0, max) : '')
  return { code: str(v?.code, 32), text: str(v?.text, EXPOSURE_CHARS), ts: typeof v?.ts === 'number' ? v.ts : 0 }
}
/** Over the longest exposure sentence (`shared`, with code and uncommitted changes). */
const EXPOSURE_CHARS = 600

/** Lines of chat and rows kept for drawing. */
export const KEEP = 300
/**
 * Most characters of any one text the pane draws; a row view keeps one more,
 * so the pane knows there was more (the whole row stays in the daemon's
 * store, where the session tools read it).
 */
export const ROW_DRAW_CHARS = 4000

/** One row of a daemon answer or a `row` feed event, as the pane keeps it; `undefined` for a kind it does not draw (a `reply` among them). */
export function rowView(v: any): CorohRowView | undefined {
  if (typeof v?.seq !== 'number') return undefined
  const kinds = ['prompt', 'note', 'end'] as const
  const kind = kinds.find(k => k === v.kind)
  if (!kind) return undefined
  return {
    seq: v.seq,
    ts: typeof v.ts === 'number' ? v.ts : 0,
    from: typeof v.from === 'string' ? v.from.slice(0, 64) : '',
    who: typeof v.who === 'string' ? v.who.slice(0, 64) : '',
    kind,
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
 * What `/coroh worktree` arms the `vcs.isolate` hook with (workspace.ts),
 * for one EnterWorktree call; the hook writes back what it made or why it
 * refused.
 */
export type Armed = {
  name: string
  bin: string
  dataDir: string
  /** This Claude Code process (`CLAUDE_PID`), which then holds the copy; absent when the engine gave none. */
  pid?: string
  /** The folders an ask may come from: the recorded repository and, for a linked worktree, that worktree. */
  folders: string[]
  made?: { path: string; branch: string; revision: string; from: string }
  /** The copy was already there (coroh kept it for this room): nothing was made. */
  existing?: boolean
  refused?: string
}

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
  /** Whether that binary is the person's own override (`COROH_BIN` or `bin_path`), not the installed one: the pane then names it. */
  binOverride: boolean
  /** The override path the last share or join answer named as untrusted (`/coroh trust` trusts it); only a command answer sets it. */
  pendingTrust: string | undefined
  /** The download `/coroh install` asked consent for; never outlives a reload. */
  pendingInstall: { url: string; digest: string; target: string; dest: string } | undefined
  /** The `userConfig` values. */
  options: { bin_path: string; chimes: boolean }
  /**
   * The room's ticket, read from /v1/state at share, attach and re-attach,
   * for the pane's invite block (never in $.state).
   */
  ticket: string | undefined
  /**
   * The first run of `/coroh code allow <name>` (code.ts): the room, the
   * guest it named and when (`$.clock`). Only the person's own run sets it;
   * the next one for the same guest in the same room, one second to five
   * minutes later, allows the copy. Any other `/coroh` run and every room
   * boundary drop it.
   */
  pendingCopy: { room: string; identity: string; at: number } | undefined
  /**
   * The pending first press of a guest's `Allow a full copy`, with the
   * question it put in the notice line (the same lifetime as `pendingCopy`).
   * Every room boundary (begin, attach, a feed `ended`, clearLink) drops it,
   * so a press made in one room is never the second press in the next.
   */
  pendingCopyPress: { room: string; identity: string; text: string; at: number } | undefined
  /**
   * The first step of `/coroh forward <port>` (ports.ts): the room it was
   * asked in, the port, when (`$.clock`) and what its consent showed of the
   * preview (listening, the loopback address, the guest count; `guests`
   * alone too, to say which changed). Only the person's own run
   * sets it; the next `/coroh forward` of the same port from the person in
   * the same room, one second to five minutes later, with the preview
   * unchanged, is the second step. Any other `/coroh` run, any change to the
   * port list and every room boundary drop it.
   */
  pendingPort: { room: string; port: number; at: number; seen: string; guests: number } | undefined
  /**
   * The key this load's share was made with (`grant_key` in POST
   * /v1/share): the daemon turns code sharing back on, allows a full copy
   * and shares a port only with it. Random per
   * share, held here only, never in $.state or a file, so the daemon's
   * token (in its info file, readable by any process of this user, the
   * host's own Claude included) cannot. A reload loses it:
   * none of those can then be done in that room (turning off still works).
   */
  grantKey: string | undefined
  /**
   * The key this load's join was made with (`join_key` in POST /v1/join,
   * guestports.ts): the guest daemon opens a port only with it. Random per
   * join, held here only, never in $.state or a file, so the daemon's token
   * (readable by the guest's own Claude through Bash) cannot open one. A
   * reload loses it: open ports can still be closed, and opening one needs a
   * new join. Every end path drops it.
   */
  joinKey: string | undefined
  /**
   * Set only while `/coroh worktree`'s own EnterWorktree call runs, and
   * cleared in its `finally`: the `vcs.isolate` hook answers nothing else.
   */
  pendingMove: Armed | undefined
  /**
   * The first step of `/coroh worktree discard` (workspace.ts): the
   * worktree it was asked for, when (`$.clock`) and what it showed (the
   * one-shot's status). Only the person's own run sets it; the next
   * `/coroh worktree discard` from the person, one second to five minutes
   * later, with the worktree unchanged, is the second step. Any other
   * `/coroh` run drops it.
   */
  pendingDiscard: { name: string; at: number; seen: string } | undefined
  /**
   * Set only while the second step's own ExitWorktree call runs, and
   * cleared in its `finally`: the `vcs.release` hook discards work only for
   * this name, and only then; it writes back what became of it.
   */
  discarding: { name: string; released?: boolean; code?: string } | undefined
  /**
   * The first step of `/coroh clone` (clone.ts): the room it was asked in
   * (`roomKey()`), the path its ask named, and when (`$.clock`). Only the
   * person's own run sets it; the next `/coroh clone` from the person in the
   * same room for the same path, one second to five minutes later, makes the
   * copy. Any other `/coroh` run and every room boundary drop it.
   */
  pendingClone: { room: string; path: string; at: number } | undefined
} = {
  mode: undefined,
  conn: undefined,
  bin: undefined,
  binOverride: false,
  pendingTrust: undefined,
  pendingInstall: undefined,
  options: { bin_path: '', chimes: true },
  ticket: undefined,
  pendingCopy: undefined,
  pendingCopyPress: undefined,
  pendingPort: undefined,
  grantKey: undefined,
  joinKey: undefined,
  pendingMove: undefined,
  pendingDiscard: undefined,
  discarding: undefined,
  pendingClone: undefined,
}

/** `n` random bytes as hex. */
export function randomHex(n: number): string {
  const bytes = new Uint8Array(n)
  ;(globalThis as unknown as { crypto: { getRandomValues(a: Uint8Array): Uint8Array } }).crypto.getRandomValues(bytes)
  return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
}

/** A fresh share's grant key: 32 random bytes as hex. */
export function newGrantKey(): string {
  return randomHex(32)
}

/**
 * Any pane action but `Allow a full copy` itself cancels its pending first
 * press (and takes its consent out of the notice line); with `keep`, that
 * button's own press decides what the pending one means.
 */
export async function cancelPending($: $T, keep?: 'copy'): Promise<void> {
  const pending = S.pendingCopyPress
  if (!pending || keep === 'copy') return
  S.pendingCopyPress = undefined
  await setRoom($, v => (v && v.notice === pending.text ? { ...v, notice: undefined } : v))
}

/** Every pending first step and first press goes (a room boundary). */
export function dropPending(): void {
  S.pendingCopy = undefined
  S.pendingCopyPress = undefined
  S.pendingPort = undefined
  S.pendingClone = undefined
}

/**
 * A room view with code sharing gone: no Code section (a host's or a
 * guest's), and no line about an allowed copy. Every end path writes this, so no switch outlives its room.
 */
export function codeOff(v: CorohRoomView): CorohRoomView {
  const { code: _code, guestCode: _guestCode, ...rest } = v
  return { ...rest, exposure: v.exposure.filter(x => x.code !== 'copy') }
}

/**
 * A room view with offers gone (every end path): no Offers section (a
 * host's, with the count of taken refs that stay kept as `offersKept`) and
 * no Offer section (a guest's).
 */
export function offersOff(v: CorohRoomView): CorohRoomView {
  const { offers, guestOffer: _g, ...rest } = v
  const kept = offers ? offers.list.filter(o => o.state === 'taken').length : 0
  return {
    ...rest,
    ...(kept > 0 ? { offersKept: kept } : {}),
  }
}

/** Sharing or a guest: the mod does anything at all only then. */
export function isLive(): boolean {
  return S.mode === 'host' || S.mode === 'guest'
}

// ---- The status row --------------------------------------------------------------

/** The status line shown last by this load (undefined: none). */
let shownStatus: string | undefined

/**
 * A guest's staleness line (plan §7.3): the host's HEAD against the one
 * this repository last fetched, while `commits` is on and both are known
 * and differ. Short hex ids only (checked when kept): no host text.
 */
export function staleText(gc: CorohGuestCodeView | undefined): string | undefined {
  if (!gc?.grant.commits || !gc.hostHead || !gc.fetchedHead || gc.hostHead === gc.fetchedHead) return undefined
  return `host is at ${gc.hostHead.slice(0, 7)}; you fetched ${gc.fetchedHead.slice(0, 7)}`
}

/**
 * The status line for a room view: counts and fixed words only. The engine
 * writes the plugin's name before it.
 */
export function statusText(v: CorohRoomView): string {
  const n = v.members.length
  const people = `${n} ${n === 1 ? 'person' : 'people'}`
  const parts: string[] = []
  if (v.role === 'guest') {
    const stale = staleText(v.guestCode)
    if (v.state === 'joined') parts.push('joined', people, ...(stale ? [stale] : []))
    else parts.push('asking to join')
  } else {
    const alone = !v.members.some(m => m.role === 'guest')
    const asking = v.requests.length
    parts.push('sharing')
    if (!alone) parts.push(people)
    if (asking > 0) parts.push(`${asking} asking to join`)
    else if (alone) parts.push('waiting for someone')
  }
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
