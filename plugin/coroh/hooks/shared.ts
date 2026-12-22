// What the mod's files share: the $.state atoms the pane draws from, and the
// module memory of this load (lost on a reload; `link` in $.state is what
// survives one).

import { atom, read, update } from 'claude-code'
import type { EngineInterface } from 'claude-code'

import { offersWaiting } from './cards'
import { showPull } from './guestcode'
import type { CorohChatLine, CorohExposure, CorohLink, CorohMember, CorohOpenNote, CorohPaneUi, CorohPlaced, CorohRoomView, CorohRowView, CorohToolRow } from '../types'

export type $T = EngineInterface

// Change a tag when that value's fields change: a value an earlier version
// stored outlives a reload, and is then read as the initial.
const room = atom({ plugin: 'coroh', key: 'room' } as const, null as CorohRoomView | null, { shape: 'room-12' })
const chat = atom({ plugin: 'coroh', key: 'chat' } as const, [] as CorohChatLine[], { shape: 'chat-1' })
const rows = atom({ plugin: 'coroh', key: 'rows' } as const, [] as CorohRowView[], { shape: 'rows-4' })
const link = atom({ plugin: 'coroh', key: 'link' } as const, null as CorohLink | null, { shape: 'link-1' })
/** The default of the person's own view choices (`CorohPaneUi`). */
export const PANE_UI: CorohPaneUi = { tab: 'chat', hidden: [] }
const pane = atom({ plugin: 'coroh', key: 'pane' } as const, PANE_UI as CorohPaneUi, { shape: 'pane-4' })
const placed = atom({ plugin: 'coroh', key: 'placed' } as const, { next: 1, rows: {} } as CorohPlaced, { shape: 'placed-1' })
const toolrows = atom({ plugin: 'coroh', key: 'toolrows' } as const, [] as CorohToolRow[], { shape: 'toolrows-1' })

// Every read and write of them goes through these (the validator reads a
// state reference only in the file that makes it). A read while a render
// hook draws subscribes that drawing.
export function getRoom($: $T) {
  return read($, room)
}
export async function setRoom($: $T, fn: (v: CorohRoomView | null) => CorohRoomView | null) {
  const v = await update($, room, fn)
  await followStatus($)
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
/** Most offers whose card stays put away (the newest). */
const HIDDEN_KEPT = 64
/** The person's own view choices, whatever was stored. */
function paneUi(v: Partial<CorohPaneUi> | null | undefined): CorohPaneUi {
  const o: Partial<CorohOpenNote> | undefined = v?.open
  const open = typeof o?.seq === 'number' && typeof o.text === 'string' && ['loading', 'ok', 'none', 'failed'].includes(o.state ?? '') ? (o as CorohOpenNote) : undefined
  const hidden = [...new Set(Array.isArray(v?.hidden) ? v.hidden.filter(n => typeof n === 'number') : [])].slice(-HIDDEN_KEPT)
  const later = typeof v?.pullLater === 'string' ? v.pullLater : undefined
  return { tab: v?.tab === 'room' ? 'room' : 'chat', ...(open ? { open } : {}), hidden, ...(later ? { pullLater: later } : {}) }
}
export async function getPaneUi($: $T): Promise<CorohPaneUi> {
  return paneUi(await read($, pane))
}
export async function setPaneUi($: $T, fn: (v: CorohPaneUi) => CorohPaneUi) {
  const v = await update($, pane, v => paneUi(fn(paneUi(v))))
  await followStatus($)
  return v
}
export function getPlaced($: $T) {
  return read($, placed)
}
export function setPlaced($: $T, fn: (v: CorohPlaced) => CorohPlaced) {
  return update($, placed, fn)
}
export function getToolRows($: $T) {
  return read($, toolrows)
}
export function setToolRows($: $T, fn: (v: CorohToolRow[]) => CorohToolRow[]) {
  return update($, toolrows, fn)
}

/**
 * Where a command may come from to act as the person: their own Enter
 * (`composer`) or their Remote Control client (`bridge`). An allow-list, so an
 * origin it does not name is no person's.
 */
export const PERSON_ORIGINS: readonly string[] = ['composer', 'bridge']

/** The pane's id. */
export const PANE = 'coroh'
/** What the pane is opened with (`rows`: the body rows it asks for above the prompt on a narrow terminal). */
export const PANE_OPEN = { id: PANE, title: 'coroh', rows: 8 } as const

/**
 * The pane, for something it now has a control for: opened if it was closed,
 * in its Room view when `tab` says so. A refusal changes nothing.
 */
export async function showPane($: $T, tab?: CorohPaneUi['tab']): Promise<void> {
  if (tab) await setPaneUi($, v => ({ ...v, tab }))
  try {
    await $.ui.open(PANE_OPEN)
  } catch {
    // Another surface or plugin holds it.
  }
}

/** How long a Button stays armed: the header's after a dialog that was not answered, a two-press one after its first press. */
export const ARMED_MS = 30_000
/**
 * A two-press Button's second press counts only this long after the first.
 * A terminal pane keeps the keys on its nth control, so what a guest does can
 * put another Button under them: one press, or one that was meant for the
 * control before, must do nothing that cannot be taken back.
 */
export const PRESS_AGAIN_MS = 1000

const PEER_COLORS = ['#5B8DEF', '#E0763A', '#3FB68B', '#C264D8', '#D9A62E', '#E0567A'] as const
/** Where an id's own colour is in PEER_COLORS. */
function colorIndex(id: string): number {
  let h = 0
  for (let i = 0; i < id.length; i++) h = (h * 31 + id.charCodeAt(i)) >>> 0
  return h % PEER_COLORS.length
}
/**
 * Each identity's colour among `people` (`everyone`): the one they were given
 * before, else the one their identity picks, else the next that no one has.
 * One that only someone who left had is given again once no other is free.
 */
function colorsOf(people: readonly CorohMember[]): Map<string, number> {
  const given = new Map<string, number>()
  for (const { identity, color } of people) if (color !== undefined) given.set(identity, color)
  const here = new Set(people.filter(m => !m.left).map(m => m.identity))
  for (const { identity } of people) {
    if (given.has(identity)) continue
    const all = new Set(given.values())
    const present = new Set([...given].filter(([id]) => here.has(id)).map(([, at]) => at))
    const taken = [all, present].find(s => s.size < PEER_COLORS.length) ?? new Set<number>()
    let at = colorIndex(identity)
    while (taken.has(at)) at = (at + 1) % PEER_COLORS.length
    given.set(identity, at)
  }
  return given
}
/**
 * The colour of `who` (a peer id or an identity), the same everywhere it is
 * drawn. `people` are `everyone`: so while six or fewer are in the room no two
 * share one (unless someone comes back after theirs was given again), no one's
 * changes because another joins, and what someone wrote keeps its colour after
 * they left. Someone never seen here has the one `who`
 * picks.
 */
export function colorOf(people: readonly CorohMember[], who: string): (typeof PEER_COLORS)[number] {
  const id = people.find(m => m.peer === who || m.identity === who)?.identity
  return PEER_COLORS[(id === undefined ? undefined : colorsOf(people).get(id)) ?? colorIndex(who)]!
}
/** Who is in the room, in its order, then who left it. */
export function everyone(v: Pick<CorohRoomView, 'members' | 'gone'>): readonly CorohMember[] {
  return v.gone?.length ? [...v.members, ...v.gone] : v.members
}
/** Most people who left that are remembered, the newest. */
const GONE_KEPT = 64
/** `members` as the room has them now, after `was`: everyone's colour kept, who left remembered. */
export function peopleNow(members: readonly CorohMember[], was?: Pick<CorohRoomView, 'members' | 'gone'> | null): Pick<CorohRoomView, 'members' | 'gone'> {
  const before = was ? everyone(was) : []
  const gone = before.filter(m => !members.some(n => n.peer === m.peer)).map(m => ({ ...m, left: true as const }))
  // By identity: someone who comes back is the same person, whatever their new peer id.
  const colored = members.map(m => {
    const color = before.find(b => b.identity === m.identity)?.color
    return color === undefined ? m : { ...m, color }
  })
  const colors = colorsOf([...colored, ...gone])
  return {
    members: colored.map(m => ({ ...m, color: colors.get(m.identity)! })),
    ...(gone.length ? { gone: gone.slice(-GONE_KEPT) } : { gone: undefined }),
  }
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
    ...(typeof v.to === 'string' && v.to ? { to: v.to.slice(0, 64) } : {}),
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
   * What a `/coroh forward <port>` of the person's asked (ports.ts): the room,
   * the port, when (`$.clock`), the loopback address and what the question
   * showed of the preview (`guests` alone too, to say which changed). It is
   * the question's while its dialog is open; left unanswered, it is what the
   * pane's `Share port` shares, for five minutes. Any other `/coroh` run, any
   * change to the port list and every room boundary drop it. `armed`: when
   * the row's Button was first pressed.
   */
  pendingPort: { room: string; port: number; at: number; address: '127.0.0.1' | '::1'; seen: string; guests: number; armed?: number } | undefined
  /**
   * The key this load's share was made with (`grant_key` in POST
   * /v1/share): the daemon turns code sharing back on, allows full clones
   * and shares a port only with it. Random per
   * share, held here only, never in $.state or a file, so the daemon's
   * token (in its info file, readable by any process of this user, the
   * host's own Claude included) cannot. A reload loses it:
   * none of those can then be done in that room (turning off still works).
   */
  grantKey: string | undefined
  /**
   * The key this load's join was made with (`join_key` in POST /v1/join,
   * guestports.ts): the guest daemon opens a port, or clones, only with it. Random per
   * join, held here only, never in $.state or a file, so the daemon's token
   * (readable by the guest's own Claude through Bash) cannot do either. A
   * reload loses it: open ports can still be closed, and the rest needs a
   * new join. Every end path drops it.
   */
  joinKey: string | undefined
} = {
  mode: undefined,
  conn: undefined,
  bin: undefined,
  binOverride: false,
  pendingTrust: undefined,
  pendingInstall: undefined,
  options: { bin_path: '', chimes: true },
  ticket: undefined,
  pendingPort: undefined,
  grantKey: undefined,
  joinKey: undefined,
}

/** The plugin's data folder (absolute, no dots), or undefined. */
export async function dataFolder($: $T): Promise<string | undefined> {
  try {
    const env = await $.process.hookEnv()
    const d = env.CLAUDE_PLUGIN_DATA
    return typeof d === 'string' && d.startsWith('/') && !/(^|\/)\.\.?(\/|$)/.test(d) ? d.replace(/\/+$/, '') : undefined
  } catch {
    return undefined
  }
}

export const FILLED = 'It is in your prompt box: read it, then press Enter.'
export const NOT_FILLED = 'could not fill your prompt box'

/**
 * `text` into the person's own prompt box, after what they had typed, never
 * submitted. Undefined once it is there, else the notice for why not.
 */
export async function fillPrompt($: $T, text: string): Promise<string | undefined> {
  let draft = 'x'
  try {
    draft = (await $.prompt.read()).text
  } catch {
    // Unknown: append, so nothing the person typed is replaced.
  }
  try {
    const filled = await $.prompt.fill({ text, mode: draft ? 'append' : 'replace' })
    return filled.isFilled ? undefined : `${NOT_FILLED}${filled.refusal ? ` (${filled.refusal})` : ''}`
  } catch {
    return NOT_FILLED
  }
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

/** The pending question goes (a room boundary; the view's `portAsk` goes with the room's view). */
export function dropPending(): void {
  S.pendingPort = undefined
}

/**
 * A room view with code sharing gone: no Repositories section (a
 * host's or a guest's), and no line about full clones. Every end path writes this, so no switch outlives its room.
 */
export function codeOff(v: CorohRoomView): CorohRoomView {
  const { code: _code, guestCode: _guestCode, ...rest } = v
  return { ...rest, exposure: v.exposure.filter(x => x.code !== 'copy') }
}

/**
 * A room view with offers gone (every end path): no work from guests (a
 * host's, with the count of taken refs that stay kept as `offersKept`) and
 * no work sent (a guest's).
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
 * The status line for a room view: counts and fixed words only. The engine
 * writes the plugin's name before it. Work to review and commits to pull are
 * said for as long as the band asks about them.
 */
export function statusText(v: CorohRoomView, ui: CorohPaneUi = PANE_UI): string {
  const n = v.members.length
  const people = `${n} ${n === 1 ? 'person' : 'people'}`
  const parts: string[] = []
  if (v.role === 'guest') {
    if (v.state === 'joined') parts.push('joined', people)
    else parts.push('asking to join')
    if (showPull(v, ui)) parts.push('new commits to pull')
  } else {
    const alone = !v.members.some(m => m.role === 'guest')
    const asking = v.requests.length
    parts.push('sharing')
    if (!alone) parts.push(people)
    if (asking > 0) parts.push(`${asking} asking to join`)
    else if (alone) parts.push('waiting for someone')
    if (offersWaiting(v, ui).length) parts.push('work to review')
  }
  if (v.capture?.stopped) parts.push('your side is not shared')
  return parts.join(' · ')
}

/** After every write of the room view or of the person's choices: the status row says how both stand (the room read last, so the newest wins). */
async function followStatus($: $T): Promise<void> {
  if (!isLive() && shownStatus === undefined) return
  const ui = await getPaneUi($).catch(() => PANE_UI)
  showStatus($, await getRoom($).catch(() => null), ui)
}

function showStatus($: $T, v: CorohRoomView | null, ui: CorohPaneUi): void {
  if (!isLive() || !v || v.state === 'ended') {
    if (shownStatus !== undefined) clearStatus($)
    return
  }
  const text = statusText(v, ui)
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
