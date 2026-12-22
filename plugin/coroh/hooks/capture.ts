// Capture, on both sides of a room: the host's from the share on, a guest's
// from the moment they are let in. This file is the data-exfiltration
// boundary on every machine in the room: it alone decides which transcript
// rows leave it, and in what form. Review it alone.
//
// - The `session.append` hook (register.tsx) calls `next(e)` first and hands
//   this file the row as stored (`captureAppend`), so a mod further down the
//   chain that masks a row masks it for the others too, and a row refused or
//   failed is never captured. It only pushes onto a queue; one drain loop
//   classifies, redacts, cuts and posts.
// - An allow-list on door and origin (`classify`): the person's own prompt
//   and the text of the main loop's response; at the end of a main-loop turn
//   (`turn.complete`), one `end` row with how its answer opens (`lead`), or
//   with no text when a note was posted in that turn; and what this Claude
//   itself hands the `note` tool (`captureNote`). Nothing else, no subagent
//   row, no isMeta row. The door `tool-result` is never hooked (a hook there
//   marks every tool result of every session `screened_by_plugin`).
// - No tool call and nothing a tool returned makes a row. What leaves of a
//   call is state, not a row: `doingOf`'s verb and, for a tool that names one
//   file, its path (inside the project; the name alone outside it), replaced
//   by the next response's. Beside it, for this machine's own daemon alone,
//   goes that file's absolute path (`toolFile`, left out when any of it is
//   masked): the daemon turns it into the path in the shared repository.
// - A prompt row never holds a coroh block (`classify`): what this mod hands
//   the model beside a prompt is the others' text, not the person's.
// - Every text goes through `$.session.redact` (pieces of at most 100,000
//   characters); a piece that rejects withholds the whole row's text.
// - Cut before posting (the daemon's cut is a backstop), posted in order, one
//   POST /v1/rows at a time, at most 64 rows and 900 KiB of JSON a call.
// - Where capture starts: at share, armed right after the anchor is read
//   and before POST /v1/share; for a guest, armed and live when the room
//   view turns `joined` (guest.ts `guestJoined`). Neither reads an existing
//   row. After a reload, a backfill of assistant rows after `last_row` (else
//   a host's anchor), failing closed to "the newest row on" when there is no
//   candidate or the read is denied.
// - Health: rows that do not reach the others are counted in the room view
//   (`capture: { badIds, lost, stopped }`, drawn by the pane and the status
//   row): ids that are not uuids, rows the daemon refused, a batch dropped
//   on a 4xx, rows held when a 401 or a failed start or resume stopped
//   capture (which also sets `stopped`), rows over the queue's cap. The
//   counts are kept in $.state, so they survive a reload. (Rows a guest's
//   room drops for their rate are told by the room's own notice.)
//
// Nothing here runs while this session is in no room: the hook pushes only
// while a share is starting or capture is live, and every end path stops it.

import { call } from './daemon'
import { S, getRoom, isLive, randomHex, setRoom } from './shared'
import type { $T } from './shared'

// ---- Bounds (proto consts mirrored; plan §1 "Bounds") -------------------------

/** Prompt and Reply text: 128 KiB of UTF-8. */
export const ROW_TEXT_MAX = 128 * 1024
/** A note's or turn end's text. */
export const NOTE_MAX_CHARS = 400
export const NOTE_MAX_LINES = 6
/** How much of its answer a turn's end says (`lead`). */
export const LEAD_CHARS = 280
export const LEAD_LINES = 3
/** Rows per POST /v1/rows. */
export const BATCH_ROWS = 64
/** JSON bytes per POST /v1/rows (the daemon takes 1 MiB). */
export const BATCH_JSON = 900 * 1024
/** `$.session.redact` takes at most this many characters (`text.length`). */
export const REDACT_PIECE = 100_000
/**
 * Text longer than this is cut before it is redacted (no row keeps more
 * than 128 KiB); the redacted text then loses its last REDACT_TAIL
 * characters, so a credential cut in half at the end never goes out.
 */
export const REDACT_INPUT_MAX = 300_000
export const REDACT_TAIL = 2000
/** What a row says when its text could not be checked. */
export const WITHHELD = '[withheld: could not be checked for secrets]'
/** Post retry backoff (the feed's). */
const BACKOFF_FIRST_MS = 500
const BACKOFF_MAX_MS = 5000
/** Backfill pages of `$.session.messages({ after })` (4096 rows each). */
const BACKFILL_PAGES = 8
/** Transcript rows held unsent at most (a daemon that stays away); later ones are lost, never kept. */
export const QUEUE_MAX = 10_000

// ---- Types --------------------------------------------------------------------

/** What the hook hands capture: the event's door, origin and agentId, the stored row's uuid and message. */
export type CaptureEntry = {
  door: string
  origin: { kind?: unknown; tool?: unknown } | undefined
  uuid: string
  agentId?: string
  message: { type?: unknown; isMeta?: unknown; content?: unknown }
}

export type RowKind = 'prompt' | 'reply' | 'note' | 'end'

/** What guests are told of a running tool (the daemon's own verbs). */
export type Verb = 'edit' | 'write' | 'read' | 'search' | 'run' | 'web' | 'agent' | 'session' | 'code' | 'tool'
export type Doing = { verb: Verb; path?: string }

/** A row before redaction and cutting. */
export type RowDraft = {
  id: string
  idx: number
  kind: RowKind
  text: string
  /** A note's addressee, a peer id. */
  to?: string
}

/** A row as POST /v1/rows takes it. */
export type WireRow = RowDraft & { truncated: boolean }

// ---- The allow-list -------------------------------------------------------------

/** Origins at door `prompt` that are the person's own gesture. */
export const PERSON: readonly string[] = ['composer', 'bridge']

type Block = { type?: unknown; [k: string]: unknown }

function blocks(content: unknown): Block[] {
  if (typeof content === 'string') return [{ type: 'text', text: content }]
  return Array.isArray(content) ? content.filter((b): b is Block => !!b && typeof b === 'object') : []
}

function textOf(bs: Block[]): string {
  return bs
    .filter(b => b.type === 'text' && typeof b.text === 'string')
    .map(b => b.text as string)
    .join('\n')
}

/** `path` resolved against `root` with `.` and `..` folded. */
function normalize(path: string, root: string | undefined): string | undefined {
  const abs = path.startsWith('/') ? path : root ? `${root}/${path}` : undefined
  if (!abs) return undefined
  const out: string[] = []
  for (const seg of abs.split('/')) {
    if (seg === '' || seg === '.') continue
    if (seg === '..') out.pop()
    else out.push(seg)
  }
  return `/${out.join('/')}`
}

/** Relative to the root when inside it; the basename alone otherwise. */
export function showPath(path: string, root: string | undefined): string {
  const base = path.split('/').filter(Boolean).pop() ?? ''
  const abs = normalize(path, root)
  const r = root ? normalize(root, undefined) : undefined
  if (!abs || !r) return base
  if (abs === r) return '.'
  const prefix = r === '/' ? '/' : `${r}/`
  return abs.startsWith(prefix) ? abs.slice(prefix.length) : base
}

/** The tools that name one file, by their input's field for it. */
const FILE_TOOLS: Record<string, { verb: Verb; field: string }> = {
  Edit: { verb: 'edit', field: 'file_path' },
  MultiEdit: { verb: 'edit', field: 'file_path' },
  NotebookEdit: { verb: 'edit', field: 'notebook_path' },
  Write: { verb: 'write', field: 'file_path' },
  Read: { verb: 'read', field: 'file_path' },
}
const OTHER_TOOLS: Record<string, Verb> = {
  Grep: 'search',
  Glob: 'search',
  LS: 'search',
  Bash: 'run',
  BashOutput: 'run',
  KillShell: 'run',
  Monitor: 'run',
  WebFetch: 'web',
  WebSearch: 'web',
  Task: 'agent',
  Agent: 'agent',
}

/** Talking to coroh itself: no work of this Claude's to show. */
const QUIET_TOOLS: readonly string[] = ['note', 'watch', 'unwatch', 'updates'].map(n => `mcp__coroh__${n}`)

/**
 * What guests are told of a tool that runs: a verb of a closed list and, for
 * the tools that read or change one file, its path as `showPath` gives it.
 * Never a command, a pattern, an address or a tool's name. `undefined`: the
 * tool changes nothing about what is shown.
 */
export function doingOf(name: string, input: unknown, root: string | undefined): Doing | undefined {
  const file = Object.hasOwn(FILE_TOOLS, name) ? FILE_TOOLS[name] : undefined
  if (file) {
    const path = input && typeof input === 'object' ? (input as Record<string, unknown>)[file.field] : undefined
    return typeof path === 'string' && path ? { verb: file.verb, path: showPath(path, root) } : { verb: file.verb }
  }
  const verb = Object.hasOwn(OTHER_TOOLS, name) ? OTHER_TOOLS[name] : undefined
  if (verb) return { verb }
  if (QUIET_TOOLS.includes(name)) return undefined
  if (name.startsWith('mcp__coroh__session_')) return { verb: 'session' }
  if (name.startsWith('mcp__coroh__code_')) return { verb: 'code' }
  return { verb: 'tool' }
}

/** The one file a tool names, as an absolute path; `undefined` for a tool that names none. */
function toolFile(name: string, input: unknown, root: string | undefined): string | undefined {
  const file = Object.hasOwn(FILE_TOOLS, name) ? FILE_TOOLS[name] : undefined
  const path = file && input && typeof input === 'object' ? (input as Record<string, unknown>)[file.field] : undefined
  return typeof path === 'string' && path ? normalize(path, root) : undefined
}

/**
 * The lines of an answer worth quoting: not blank, no fence and no code
 * inside one, a heading's `#`s and the `**` around a whole line off. With
 * nothing left, the lines as they are.
 */
function leadLines(answer: string): string[] {
  const raw = answer.split(/\r\n|\r|\n/).filter(l => l.trim())
  const out: string[] = []
  let fence = ''
  for (const line of raw) {
    const mark = /^\s*(`{3,}(?!.*`)|~{3,})/.exec(line)?.[1]
    if (fence) {
      if (mark?.startsWith(fence) && line.trim() === mark) fence = ''
    } else if (mark) fence = mark
    else out.push(line.replace(/^\s*#{1,6}\s+/, '').replace(/^\s*\*\*([^*]+)\*\*\s*$/, '$1'))
  }
  return out.length ? out : raw
}

/** What a turn's end says: the first LEAD_LINES of `leadLines`, at most LEAD_CHARS characters, `…` when cut. */
export function lead(answer: string): string {
  const lines = leadLines(answer)
  const c = cutChars(lines.slice(0, LEAD_LINES).join('\n').trim(), LEAD_CHARS)
  return c.cut || lines.length > LEAD_LINES ? `${cutChars(c.text, LEAD_CHARS - 1).text.trimEnd()}…` : c.text
}

/**
 * The allow-list: which wire rows one transcript row makes. Everything not
 * named here makes none; a tool call makes none either (`doingOf` is all
 * that is said of one). `id` is the row's uuid lowercased (checked later).
 */
export function classify(entry: CaptureEntry): RowDraft[] {
  if (entry.agentId !== undefined || entry.message?.isMeta) return []
  const kind = typeof entry.origin?.kind === 'string' ? entry.origin.kind : ''
  const row = (kind: RowKind): RowDraft[] => {
    const bs = blocks(entry.message?.content)
    const text = textOf(kind === 'prompt' ? bs.filter(b => typeof b.text !== 'string' || !b.text.startsWith('<coroh-')) : bs)
    return text ? [{ id: String(entry.uuid ?? '').toLowerCase(), idx: 0, kind, text }] : []
  }
  if (entry.door === 'prompt') return PERSON.includes(kind) && entry.message?.type === 'user' ? row('prompt') : []
  return isModelRow(entry) ? row('reply') : []
}

/** A main-loop response of the model's. */
function isModelRow(entry: CaptureEntry): boolean {
  return entry.door === 'response' && entry.agentId === undefined && entry.origin?.kind === 'model' && entry.message?.type === 'assistant' && !entry.message.isMeta
}

/**
 * Backfill: a row read through `$.session.messages` carries no door and no
 * origin, so only assistant rows' text is sent; every user-role row is
 * dropped.
 */
export function classifyRead(m: { role?: unknown; text?: unknown; uuid?: unknown }): RowDraft[] {
  if (m.role !== 'assistant' || typeof m.uuid !== 'string' || typeof m.text !== 'string' || !m.text) return []
  return [{ id: m.uuid.toLowerCase(), idx: 0, kind: 'reply', text: m.text }]
}

// ---- Row identity -----------------------------------------------------------------

const UUID = /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{32})$/

export function isUuid(id: string): boolean {
  return UUID.test(id)
}

// ---- Text: well-formed, measured, cut -------------------------------------------

/** Lone surrogates become U+FFFD (the daemon's JSON parser refuses them). */
export function wellFormed(s: string): string {
  let out = ''
  let from = 0
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i)
    if (c < 0xd800 || c > 0xdfff) continue
    const next = s.charCodeAt(i + 1)
    if (c <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
      i++
      continue
    }
    out += s.slice(from, i) + '\ufffd'
    from = i + 1
  }
  return from === 0 ? s : out + s.slice(from)
}

/** UTF-8 length of well-formed text. */
export function utf8Len(s: string): number {
  let n = 0
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i)
    if (c < 0x80) n += 1
    else if (c < 0x800) n += 2
    else if (c >= 0xd800 && c <= 0xdbff) {
      n += 4
      i++
    } else n += 3
  }
  return n
}

/** The longest prefix of at most `max` UTF-8 bytes, on a character boundary. */
export function cutBytes(s: string, max: number): { text: string; cut: boolean } {
  let n = 0
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i)
    const pair = c >= 0xd800 && c <= 0xdbff
    const w = c < 0x80 ? 1 : c < 0x800 ? 2 : pair ? 4 : 3
    if (n + w > max) return { text: s.slice(0, i), cut: true }
    n += w
    if (pair) i++
  }
  return { text: s, cut: false }
}

/** At most `max` characters (code points). */
export function cutChars(s: string, max: number): { text: string; cut: boolean } {
  let count = 0
  for (let i = 0; i < s.length; i++) {
    if (count === max) return { text: s.slice(0, i), cut: true }
    const c = s.charCodeAt(i)
    if (c >= 0xd800 && c <= 0xdbff) i++
    count++
  }
  return { text: s, cut: false }
}

/** A cut at `at` UTF-16 units, moved back off the middle of a surrogate pair. */
function safeAt(s: string, at: number): number {
  if (at <= 0 || at >= s.length) return Math.max(0, Math.min(at, s.length))
  const c = s.charCodeAt(at - 1)
  return c >= 0xd800 && c <= 0xdbff ? at - 1 : at
}

/**
 * Pieces of at most `max` characters (`text.length`), each ending at the last
 * newline (else whitespace) of its second half when there is one, so a
 * credential is rarely split between two calls.
 */
export function pieces(s: string, max: number): string[] {
  const out: string[] = []
  let rest = s
  while (rest.length > max) {
    let at = safeAt(rest, max)
    const window = rest.slice(Math.floor(max / 2), at)
    const nl = window.lastIndexOf('\n')
    const ws = nl >= 0 ? nl : window.search(/\s(?=\S*$)/)
    if (ws >= 0) at = Math.floor(max / 2) + ws + 1
    out.push(rest.slice(0, at))
    rest = rest.slice(at)
  }
  out.push(rest)
  return out
}

/**
 * The text through `$.session.redact`, or undefined when any piece rejects
 * (or answers something that is not text).
 */
export async function redact($: $T, text: string): Promise<{ text: string; cut: boolean } | undefined> {
  if (!text) return { text, cut: false }
  let src = text
  let cut = false
  if (src.length > REDACT_INPUT_MAX) {
    src = src.slice(0, safeAt(src, REDACT_INPUT_MAX))
    cut = true
  }
  const out: string[] = []
  for (const p of pieces(src, REDACT_PIECE)) {
    let r: unknown
    try {
      r = await $.session.redact(p)
    } catch {
      return undefined
    }
    if (typeof r !== 'string') return undefined
    out.push(r)
  }
  let joined = out.join('')
  if (cut) joined = joined.slice(0, safeAt(joined, Math.max(0, joined.length - REDACT_TAIL)))
  return { text: joined, cut }
}

/** One draft redacted and cut to its bounds, as the daemon takes it. */
async function finish($: $T, d: RowDraft): Promise<WireRow> {
  const row: WireRow = { ...d, truncated: false }
  const r = await redact($, d.text)
  if (!r) {
    row.text = WITHHELD
    return row
  }
  const text = wellFormed(r.text)
  if (d.kind === 'end') {
    // Cut after it was redacted, so no credential is cut in half unmasked.
    row.text = lead(text)
  } else if (d.kind === 'note') {
    const lines = text.trim().split('\n')
    const c = cutChars(lines.slice(0, NOTE_MAX_LINES).join('\n'), NOTE_MAX_CHARS)
    row.text = c.text
    row.truncated = c.cut || lines.length > NOTE_MAX_LINES || r.cut
  } else {
    const c = cutBytes(text, ROW_TEXT_MAX)
    row.text = c.text
    row.truncated = c.cut || r.cut
  }
  return row
}

// ---- State of this load ------------------------------------------------------------

const C: {
  /** `starting`: queueing, not sending (a share or a backfill in progress); `live`: sending. */
  phase: 'off' | 'starting' | 'live'
  gen: number
  /** Transcript rows, and rows made here (a turn's end). */
  queue: (CaptureEntry | { made: RowDraft })[]
  draining: boolean
  /** Ids the backfill sent; the queue skips them. */
  sent: Set<string>
  /** The health counts (mirrored into the room view: `noteHealth`). */
  badIds: number
  lost: number
  stopped: boolean
  root: string | undefined
  /** A note was posted in the turn that runs: its end says nothing more. */
  noted: boolean
  /** The status `session.state` said last, also while nothing is shared; undefined until this load heard one. */
  seen: string | undefined
  /** The POST /v1/session calls, one at a time. */
  status: Promise<void>
} = {
  phase: 'off',
  gen: 0,
  queue: [],
  draining: false,
  sent: new Set(),
  badIds: 0,
  lost: 0,
  stopped: false,
  root: undefined,
  noted: false,
  seen: undefined,
  status: Promise.resolve(),
}

/** For tests and the pane: where capture stands. */
export function captureStats(): { badIds: number; lost: number; stopped: boolean; phase: string } {
  return { badIds: C.badIds, lost: C.lost, stopped: C.stopped, phase: C.phase }
}

function alive(gen: number): boolean {
  return gen === C.gen && C.phase !== 'off' && isLive()
}

/** Stop capturing and forget the queue (the counts stay: the room view holds them). */
export function stopCapture(): void {
  C.gen++
  C.phase = 'off'
  C.queue = []
  C.sent = new Set()
  C.noted = false
}

/**
 * At share, after the anchor was read and before POST /v1/share, and when a
 * guest is let in: rows from now on are queued (not sent until `goLive`). Nothing already in the
 * transcript is ever read for sending. A fresh room starts its counts at 0.
 */
export function armCapture(): void {
  stopCapture()
  C.badIds = 0
  C.lost = 0
  C.stopped = false
  C.phase = 'starting'
}

/** Write the counts into the room view, for the pane and the status row. */
function noteHealth($: $T): void {
  const capture = { badIds: C.badIds, lost: C.lost, stopped: C.stopped }
  setRoom($, v => (v ? { ...v, capture } : v)).catch(() => undefined)
}

function noteLost($: $T, n: number): void {
  if (n <= 0) return
  C.lost += n
  noteHealth($)
}

function noteBad($: $T, n: number): void {
  if (n <= 0) return
  C.badIds += n
  noteHealth($)
}

/** Capture ended by itself (a 401, a start or resume that did not reach live): count what it held. */
function stopFailed($: $T, held: number): void {
  stopCapture()
  C.lost += held
  C.stopped = true
  noteHealth($)
}

/**
 * The `session.append` hook's body (register.tsx): `next(e)` first, then
 * the row as stored goes to `keep`, unless `next` threw (the error passes
 * on, nothing kept) or answered `{ deny }` or no uuid (nothing kept).
 * Answers exactly what `next` resolved to.
 */
export async function appendStored<R>(
  e: { door: string; origin: CaptureEntry['origin']; agentId?: string },
  next: () => Promise<R>,
  keep: (entry: CaptureEntry) => void,
): Promise<R> {
  const kept = await next()
  const row = kept as { deny?: unknown; uuid?: unknown; message?: unknown } | null | undefined
  if (row && typeof row === 'object' && row.deny === undefined && typeof row.uuid === 'string' && row.message && typeof row.message === 'object') {
    keep({ door: e.door, origin: e.origin, agentId: e.agentId, uuid: row.uuid, message: row.message as CaptureEntry['message'] })
  }
  return kept
}

/**
 * The hook's half: keep the stored row if capture is starting or live, and
 * wake the drain. Synchronous apart from the wake.
 */
export function captureAppend($: $T, e: CaptureEntry): void {
  const take = C.phase === 'starting' || isCapturing()
  if (!take) return
  enqueue($, { door: e.door, origin: e.origin, uuid: e.uuid, agentId: e.agentId, message: e.message })
  if (isModelRow(e)) captureDoing($, blocks(e.message.content))
}

function isCapturing(): boolean {
  return C.phase === 'live' && isLive()
}

function enqueue($: $T, item: (typeof C.queue)[number]): void {
  if (C.queue.length >= QUEUE_MAX) {
    noteLost($, 1)
    return
  }
  C.queue.push(item)
  if (C.phase === 'live') kick($)
}

/** A row made here, not taken from the transcript: a random id, then as any other. */
function captureMade($: $T, kind: 'note' | 'end', text: string, to?: string): void {
  if (isCapturing()) enqueue($, { made: { id: randomHex(16), idx: 0, kind, text, ...(to ? { to } : {}) } })
}

/** The `turn.complete` hook's half: a main-loop turn's end, while capture is live; how its answer opens, unless a note said it. */
export function captureTurnEnd($: $T, e: { agentId?: string; answer: string }): void {
  if (e.agentId !== undefined) return
  captureMade($, 'end', C.noted ? '' : e.answer)
  C.noted = false
}

/** The `note` tool's text as a row, addressed to the member `to` if given; false while capture is not live. A subagent's note does not stand for the turn's end. */
export function captureNote($: $T, text: string, agentId?: string, to?: string): boolean {
  if (!isCapturing()) return false
  captureMade($, 'note', text, to)
  if (agentId === undefined) C.noted = true
  return true
}

/** A response row came: what its first tool call does, or nothing running for a row with none. */
function captureDoing($: $T, bs: Block[]): void {
  const use = bs.find(b => b.type === 'tool_use')
  const name = typeof use?.name === 'string' ? use.name : ''
  const doing = use ? doingOf(name, use.input, C.root) : null
  if (doing === undefined) return
  postSession($, async () => {
    if (!doing?.path) return { doing }
    // A path is text like any other: masked, or left out when it can't be.
    const r = await redact($, doing.path)
    if (!r) return { doing: { verb: doing.verb } }
    const path = wellFormed(r.text)
    const file = path === doing.path ? toolFile(name, use?.input, C.root) : undefined
    const whole = file !== undefined && (await redact($, file))?.text === file && wellFormed(file) === file
    return { doing: { verb: doing.verb, path, ...(whole ? { file } : {}) } }
  })
}

/** `session.state`: post the status while capture is live. */
export function captureStatus($: $T, status: unknown): void {
  if (typeof status !== 'string') return
  C.seen = status
  postSession($, async () => ({ status }))
}

/** One POST /v1/session after the ones before it; a failure is let go (the next one says it anew). */
function postSession($: $T, body: () => Promise<object>): void {
  const conn = S.conn
  if (!isCapturing() || !conn) return
  C.status = C.status
    .then(async () => call($, conn, 'POST', '/v1/session', await body(), 5000))
    .then(
      () => undefined,
      () => undefined,
    )
}

async function readRoot($: $T): Promise<string | undefined> {
  try {
    const r = await $.session.root()
    return typeof r === 'string' && r.startsWith('/') ? r : undefined
  } catch {
    return undefined
  }
}

/** After a successful share, or once a guest was let in: live. */
export async function startCapture($: $T): Promise<void> {
  if (C.phase !== 'starting') return
  const gen = C.gen
  // Rows lost while the share was answered (over the queue's cap) were
  // counted before the room view existed.
  if (C.lost || C.badIds) noteHealth($)
  try {
    C.root = await readRoot($)
    if (gen !== C.gen || C.phase !== 'starting') return
    C.phase = 'live'
    kick($)
    // Let in, or shared, while a turn runs: the room thinks it idle.
    if (C.seen !== undefined && C.seen !== 'idle') captureStatus($, C.seen)
  } finally {
    // Anything but going live while still in the room is a failed start.
    if (gen === C.gen && C.phase === 'starting') {
      if (isLive()) stopFailed($, C.queue.length)
      else stopCapture()
    }
  }
}

/**
 * After a reload (or an attach to a live room this load did not start):
 * the counts the room view kept, then a
 * backfill of assistant rows after `last_row`, else after the anchor; with
 * no candidate, or a denied read, restart at the newest row and backfill
 * nothing. Queue entries that came meanwhile go after, minus ids sent.
 */
export async function resumeCapture($: $T, st: any): Promise<void> {
  if (isCapturing()) return
  stopCapture()
  C.phase = 'starting'
  const gen = C.gen
  try {
    const kept = (await getRoom($).catch(() => null))?.capture
    if (gen !== C.gen) return
    C.badIds = typeof kept?.badIds === 'number' ? kept.badIds : 0
    C.lost = typeof kept?.lost === 'number' ? kept.lost : 0
    C.stopped = kept?.stopped === true
    await resume($, gen, st)
  } finally {
    if (gen === C.gen && C.phase === 'starting') {
      if (isLive()) stopFailed($, C.queue.length)
      else stopCapture()
    }
  }
}

async function resume($: $T, gen: number, st: any): Promise<void> {
  C.root = await readRoot($)
  const last = st?.last_row
  const candidate =
    last && typeof last === 'object' && typeof last.id === 'string'
      ? last.id
      : typeof st?.anchor === 'string' && st.anchor
        ? st.anchor
        : undefined
  if (candidate) {
    const drafts: RowDraft[] = []
    let after: string = candidate
    for (let page = 0; page < BACKFILL_PAGES; page++) {
      let got: unknown
      try {
        got = await $.session.messages({ after })
      } catch {
        got = undefined
      }
      if (!alive(gen)) return
      // A deny (or a failed read): fail closed, nothing old is sent.
      if (!Array.isArray(got)) break
      for (const m of got) drafts.push(...classifyRead(m))
      const tail = got.at(-1)?.uuid
      if (got.length < 4096 || typeof tail !== 'string') break
      after = tail
    }
    const rows = await finishAll($, drafts)
    if (!alive(gen)) return
    if (!(await sendAll($, gen, rows))) return
    for (const r of rows) C.sent.add(r.id)
  }
  if (!alive(gen)) return
  C.phase = 'live'
  // One said during the backfill was not posted: a turn that ended meanwhile
  // would look busy to the others until the next one.
  if (C.seen !== undefined) captureStatus($, C.seen)
  // Capture runs again: the standing "stopped being shared" line goes.
  if (C.stopped) {
    C.stopped = false
    noteHealth($)
  }
  kick($)
}

/** Drafts with a bad id dropped (and counted), the rest redacted and cut. */
async function finishAll($: $T, drafts: RowDraft[]): Promise<WireRow[]> {
  const out: WireRow[] = []
  const bad = new Set<string>()
  for (const d of drafts) {
    if (!isUuid(d.id)) {
      bad.add(d.id)
      continue
    }
    out.push(await finish($, d))
  }
  noteBad($, bad.size)
  return out
}

// ---- Sending ------------------------------------------------------------------------

function kick($: $T): void {
  drain($).catch(() => undefined)
}

/** The one drain loop: queue → rows → batches, in order. */
async function drain($: $T): Promise<void> {
  if (C.draining) return
  C.draining = true
  const gen = C.gen
  try {
    let batch: WireRow[] = []
    let bytes = 0
    /** Add one draft to the batch, posting the batch first when it is full; false once capture stopped. */
    const add = async (d: RowDraft): Promise<boolean> => {
      const row = await finish($, d)
      if (!alive(gen)) return false
      const size = utf8Len(JSON.stringify(row)) + 1
      if (batch.length && (batch.length >= BATCH_ROWS || bytes + size > BATCH_JSON)) {
        if (!(await post($, gen, batch))) return false
        batch = []
        bytes = 0
      }
      batch.push(row)
      bytes += size
      return true
    }
    while (alive(gen) && C.phase === 'live') {
      // The queue is empty: post what is pending, whatever the last entry
      // was (a skipped or bad id must not strand the rows before it), then
      // look again, since rows may have come during the post.
      if (C.queue.length === 0) {
        if (!batch.length) break
        if (!(await post($, gen, batch))) return
        batch = []
        bytes = 0
        continue
      }
      const entry = C.queue.shift() as (typeof C.queue)[number]
      if ('made' in entry) {
        if (!(await add(entry.made))) return
        continue
      }
      const id = String(entry.uuid ?? '').toLowerCase()
      if (C.sent.has(id)) continue
      const drafts = classify(entry)
      if (drafts.length && !isUuid(id)) {
        noteBad($, 1)
        continue
      }
      for (const d of drafts) if (!(await add(d))) return
    }
  } finally {
    C.draining = false
    if (isCapturing() && C.queue.length) kick($)
  }
}

/** Rows in batches, in order; false once capture stopped. */
async function sendAll($: $T, gen: number, rows: WireRow[]): Promise<boolean> {
  let batch: WireRow[] = []
  let bytes = 0
  for (const [i, row] of rows.entries()) {
    const size = utf8Len(JSON.stringify(row)) + 1
    if (batch.length && (batch.length >= BATCH_ROWS || bytes + size > BATCH_JSON)) {
      if (!(await post($, gen, batch, rows.length - i))) return false
      batch = []
      bytes = 0
    }
    batch.push(row)
    bytes += size
  }
  return batch.length ? post($, gen, batch) : alive(gen)
}

/**
 * One batch: POST /v1/rows until it is answered. A refused row is dropped,
 * counted and never sent again; no answer or a 5xx retries the same batch
 * with backoff; 409 (the room is over) stops capture; 401 stops it as a
 * failure (counting the batch, `more` rows still to send and the queue);
 * any other 4xx drops the batch (it can never be taken) and counts it.
 * False once capture stopped.
 */
async function post($: $T, gen: number, rows: WireRow[], more = 0): Promise<boolean> {
  let backoff = BACKOFF_FIRST_MS
  while (alive(gen)) {
    const conn = S.conn
    if (!conn) return false
    let status = 0
    let json: any = null
    try {
      const r = await call($, conn, 'POST', '/v1/rows', { rows }, 15_000)
      status = r.status
      json = r.json
    } catch {
      status = 0
    }
    if (!alive(gen)) return false
    if (status >= 200 && status < 300) {
      const refused = Array.isArray(json?.refused) ? json.refused.length : 0
      noteLost($, Math.min(refused, rows.length))
      return true
    }
    if (status === 409) {
      stopCapture()
      return false
    }
    if (status === 401) {
      stopFailed($, rows.length + more + C.queue.length)
      return false
    }
    if (status >= 400 && status < 500) {
      noteLost($, rows.length)
      return true
    }
    await $.clock.sleep(backoff)
    backoff = Math.min(backoff * 2, BACKOFF_MAX_MS)
  }
  return false
}
