// Capture on the host (Phase 2 checkpoints I and PK; plan §4 "Capturing rows
// on the host"). This file is the data-exfiltration boundary: it alone
// decides which transcript rows leave the machine, and in what form. Review
// it alone.
//
// - The `session.append` hook (register.tsx) calls `next(e)` first and hands
//   this file the row as stored (`captureAppend`), so a mod further down the
//   chain that masks a row masks it for guests too, and a row refused or
//   failed is never captured. It only pushes onto a queue; one drain loop
//   classifies, redacts, cuts and posts.
// - An allow-list on door and origin (`classify`): the person's own prompt
//   and the main loop's response (text and tool-use summaries). Nothing
//   else, no subagent row, no isMeta row. The door `tool-result` is never
//   hooked (a hook there marks every tool result of every session
//   `screened_by_plugin`).
// - Tool results, only while the room has them on (the host's press in the
//   pane; the `tool_results` option is only the default of a fresh share):
//   the ids of the tool_use blocks of each captured main-loop response are
//   remembered (`wanted`, at most 256), and before the next captured row is
//   processed, and at each `session.state` change, the drain reads
//   `$.session.messages({ after })` from the oldest such response row and
//   sends the results of those ids only, from user-role messages only. A
//   denied or failed read sends nothing and forgets the ids. Never
//   retroactive: nothing is read for a call made before the switch.
// - Every text goes through `$.session.redact` (pieces of at most 100,000
//   characters); a piece that rejects withholds the whole row's text.
// - Cut before posting (the daemon's cut is a backstop), posted in order, one
//   POST /v1/rows at a time, at most 64 rows and 900 KiB of JSON a call.
// - Where capture starts: at share, armed right after the anchor is read
//   and before POST /v1/share, never reading existing rows; after a reload,
//   a backfill of assistant rows after `last_row` (else the anchor), failing
//   closed to "the newest row on" when there is no candidate or the read is
//   denied. A backfill sends no tool results.
// - Health: rows that do not reach guests are counted in the room view
//   (`capture: { badIds, lost, stopped }`, drawn by the pane and the status
//   row): ids that are not uuids, rows the daemon refused, a batch dropped
//   on a 4xx, rows held when a 401 or a failed start or resume stopped
//   capture (which also sets `stopped`), rows over the queue's cap. The
//   counts are kept in $.state, so they survive a reload.
//
// Nothing here runs while this session is not sharing: the hook pushes only
// while a share is starting or capture is live on a host.

import { call } from './daemon'
import { S, getRoom, setRoom } from './shared'
import type { $T } from './shared'

// ---- Bounds (proto consts mirrored; plan §1 "Bounds") -------------------------

/** Prompt and Reply text: 128 KiB of UTF-8. */
export const ROW_TEXT_MAX = 128 * 1024
/** Tool result text: 8 KiB of UTF-8. */
export const TOOL_RESULT_MAX = 8 * 1024
/** A tool summary: one line of at most 200 characters. */
export const TOOL_SUMMARY_MAX = 200
/** A tool name: at most 128 characters. */
export const TOOL_NAME_MAX = 128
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
/** Unanswered tool_use ids remembered at most while tool results are on; the oldest are dropped. */
export const WANTED_MAX = 256

// ---- Types --------------------------------------------------------------------

/** What the hook hands capture: the event's door, origin and agentId, the stored row's uuid and message. */
export type CaptureEntry = {
  door: string
  origin: { kind?: unknown; tool?: unknown } | undefined
  uuid: string
  agentId?: string
  message: { type?: unknown; isMeta?: unknown; content?: unknown }
}

export type RowKind = 'prompt' | 'reply' | 'tool' | 'tool_result'

/** A row before redaction and cutting. */
export type RowDraft = {
  id: string
  idx: number
  kind: RowKind
  name?: string
  is_error?: boolean
  text: string
}

/** A row as POST /v1/rows takes it. */
export type WireRow = RowDraft & { truncated: boolean }

// ---- The allow-list -------------------------------------------------------------

/** Origins at door `prompt` that are the person's own gesture. */
const PERSON = ['composer', 'bridge']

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

/** The one-line summary of a tool_use block (before redaction and cutting). */
function summary(name: string, input: unknown, root: string | undefined): string {
  const i = input && typeof input === 'object' ? (input as Record<string, unknown>) : {}
  if (name === 'Bash' && typeof i.command === 'string') return firstLine(i.command)
  if ((name === 'Read' || name === 'Edit' || name === 'Write') && typeof i.file_path === 'string') {
    return firstLine(showPath(i.file_path, root))
  }
  return ''
}

function firstLine(s: string): string {
  return s.split(/\r\n|\r|\n/, 1)[0] ?? ''
}

/**
 * The allow-list: which wire rows one transcript row makes. Everything not
 * named here makes none (tool results are read from the transcript instead:
 * `readResults`). `id` is the row's uuid lowercased (checked later); `idx`
 * is 0 for the text row, 1 + k for the k-th tool_use.
 */
export function classify(entry: CaptureEntry, opts: { root: string | undefined }): RowDraft[] {
  if (entry.agentId !== undefined) return []
  const kind = typeof entry.origin?.kind === 'string' ? entry.origin.kind : ''
  const id = String(entry.uuid ?? '').toLowerCase()
  const bs = blocks(entry.message?.content)
  if (entry.message?.isMeta) return []
  switch (entry.door) {
    case 'prompt': {
      if (!PERSON.includes(kind) || entry.message?.type !== 'user') return []
      const text = textOf(bs)
      return text ? [{ id, idx: 0, kind: 'prompt', text }] : []
    }
    case 'response': {
      if (kind !== 'model' || entry.message?.type !== 'assistant') return []
      const out: RowDraft[] = []
      const text = textOf(bs)
      if (text) out.push({ id, idx: 0, kind: 'reply', text })
      let k = 0
      for (const b of bs) {
        if (b.type !== 'tool_use') continue
        const name = typeof b.name === 'string' && b.name ? b.name : 'tool'
        out.push({ id, idx: 1 + k, kind: 'tool', name, text: summary(name, b.input, opts.root) })
        k++
      }
      return out
    }
    default:
      return []
  }
}

/**
 * Backfill: a row read through `$.session.messages` carries no door and no
 * origin, so only assistant rows are sent (Reply from `text`, Tool from
 * `toolUses`); every user-role row is dropped.
 */
export function classifyRead(m: { role?: unknown; text?: unknown; toolUses?: unknown; uuid?: unknown }, root: string | undefined): RowDraft[] {
  if (m.role !== 'assistant' || typeof m.uuid !== 'string') return []
  const id = m.uuid.toLowerCase()
  const out: RowDraft[] = []
  if (typeof m.text === 'string' && m.text) out.push({ id, idx: 0, kind: 'reply', text: m.text })
  const uses = Array.isArray(m.toolUses) ? m.toolUses : []
  uses.forEach((u: any, k: number) => {
    const name = typeof u?.tool === 'string' && u.tool ? u.tool : 'tool'
    out.push({ id, idx: 1 + k, kind: 'tool', name, text: summary(name, u?.input, root) })
  })
  return out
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
async function redact($: $T, text: string): Promise<{ text: string; cut: boolean } | undefined> {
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
  if (d.name !== undefined) row.name = cutChars(wellFormed(firstLine(d.name)), TOOL_NAME_MAX).text || 'tool'
  const src = d.kind === 'tool' ? firstLine(d.text) : d.text
  const r = await redact($, src)
  if (!r) {
    row.text = WITHHELD
    return row
  }
  const text = wellFormed(r.text)
  if (d.kind === 'tool') {
    const c = cutChars(firstLine(text), TOOL_SUMMARY_MAX)
    row.text = c.text
  } else {
    const c = cutBytes(text, d.kind === 'tool_result' ? TOOL_RESULT_MAX : ROW_TEXT_MAX)
    row.text = c.text
    row.truncated = c.cut || r.cut
  }
  return row
}

// ---- State of this load ------------------------------------------------------------

type Wanted = { name: string; after: string }

const C: {
  /** `starting`: queueing, not sending (a share or a backfill in progress); `live`: sending. */
  phase: 'off' | 'starting' | 'live'
  gen: number
  queue: CaptureEntry[]
  draining: boolean
  /** Ids the backfill sent; the queue skips them. */
  sent: Set<string>
  /** The health counts (mirrored into the room view: `noteHealth`). */
  badIds: number
  lost: number
  stopped: boolean
  /** The `tool_results` option: the default of a fresh share only. */
  defaultToolResults: boolean
  /** Whether the room has tool results on (its own `session.tool_results`). */
  toolResults: boolean
  /** Unanswered tool_use ids of captured responses, oldest first: name and the response row's uuid. */
  wanted: Map<string, Wanted>
  /** A `session.state` change asked the drain to look for results. */
  poke: boolean
  root: string | undefined
  /** The session.state posts, one at a time. */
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
  defaultToolResults: false,
  toolResults: false,
  wanted: new Map(),
  poke: false,
  root: undefined,
  status: Promise.resolve(),
}

/** The `tool_results` option (register): whether a fresh share turns tool results on. */
export function setCaptureOptions(o: { toolResults: boolean }): void {
  C.defaultToolResults = o.toolResults
}

/**
 * The room's tool results flag as the daemon now holds it (a fresh share's
 * default, the pane's switch, the state read at a reload or an attach).
 * Off forgets every remembered id.
 */
export function setToolResults(on: boolean): void {
  C.toolResults = on
  if (!on) C.wanted.clear()
}

/** For tests and the pane: where capture stands. */
export function captureStats(): { badIds: number; lost: number; stopped: boolean; phase: string; toolResults: boolean; wanted: number } {
  return { badIds: C.badIds, lost: C.lost, stopped: C.stopped, phase: C.phase, toolResults: C.toolResults, wanted: C.wanted.size }
}

function alive(gen: number): boolean {
  return gen === C.gen && C.phase !== 'off' && S.mode === 'host'
}

/** Stop capturing and forget the queue (the counts stay: the room view holds them). */
export function stopCapture(): void {
  C.gen++
  C.phase = 'off'
  C.queue = []
  C.sent = new Set()
  C.wanted = new Map()
  C.poke = false
}

/**
 * At share, after the anchor was read and before POST /v1/share: rows from
 * now on are queued (not sent until `goLive`). Nothing already in the
 * transcript is ever read for sending. A fresh room starts its counts at 0
 * and its tool results off.
 */
export function armCapture(): void {
  stopCapture()
  C.badIds = 0
  C.lost = 0
  C.stopped = false
  C.toolResults = false
  C.phase = 'starting'
}

/** Write the counts into the room view (host only), for the pane and the status row. */
function noteHealth($: $T): void {
  const capture = { badIds: C.badIds, lost: C.lost, stopped: C.stopped }
  setRoom($, v => (v && v.role === 'host' ? { ...v, capture } : v)).catch(() => undefined)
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
 * The hook's half: keep the stored row if capture is starting or live on a
 * host, and wake the drain. Synchronous apart from the wake.
 */
export function captureAppend($: $T, e: CaptureEntry): void {
  const take = C.phase === 'starting' || (C.phase === 'live' && S.mode === 'host')
  if (!take) return
  if (C.queue.length >= QUEUE_MAX) {
    noteLost($, 1)
    return
  }
  C.queue.push({ door: e.door, origin: e.origin, uuid: e.uuid, agentId: e.agentId, message: e.message })
  if (C.phase === 'live') kick($)
}

/**
 * `session.state`: post the status while capture is live, and let the drain
 * look for the results of the tool calls it remembers.
 */
export function captureStatus($: $T, status: unknown): void {
  if (C.phase !== 'live' || S.mode !== 'host') return
  if (C.toolResults && C.wanted.size) {
    C.poke = true
    kick($)
  }
  if (typeof status !== 'string') return
  const conn = S.conn
  if (!conn) return
  C.status = C.status
    .then(() => call($, conn, 'POST', '/v1/session', { status }, 5000))
    .then(
      () => undefined,
      () => undefined,
    )
}

/**
 * A fresh share with the `tool_results` option on: turn the room's flag on
 * (the daemon raises the exposure notice). Never consulted after a reload
 * or an attach: the room's own flag is the truth there.
 */
async function defaultToolResults($: $T, st: any): Promise<void> {
  const conn = S.conn
  if (!conn) return
  if (st?.session?.tool_results === true) {
    setToolResults(true)
    return
  }
  if (!C.defaultToolResults) return
  let r
  try {
    r = await call($, conn, 'POST', '/v1/session', { tool_results: true })
  } catch {
    return
  }
  if (!r.ok) return
  const on = r.json?.session?.tool_results === true
  setToolResults(on)
  await setRoom($, v => (v && v.role === 'host' ? { ...v, session: { ...v.session, tool_results: on } } : v)).catch(() => undefined)
}

async function readRoot($: $T): Promise<string | undefined> {
  try {
    const r = await $.session.root()
    return typeof r === 'string' && r.startsWith('/') ? r : undefined
  } catch {
    return undefined
  }
}

/** After a successful share (mode host): the default tool results, then live. */
export async function startCapture($: $T, st: any): Promise<void> {
  if (C.phase !== 'starting') return
  const gen = C.gen
  // Rows lost while the share was answered (over the queue's cap) were
  // counted before the room view existed.
  if (C.lost || C.badIds) noteHealth($)
  try {
    await defaultToolResults($, st)
    C.root = await readRoot($)
    if (gen !== C.gen || C.phase !== 'starting') return
    C.phase = 'live'
    kick($)
  } finally {
    // Anything but going live while still hosting is a failed start.
    if (gen === C.gen && C.phase === 'starting') {
      if (S.mode === 'host') stopFailed($, C.queue.length)
      else stopCapture()
    }
  }
}

/**
 * After a reload (or an attach to a live room this load did not start):
 * the counts the room view kept, the room's own tool results flag, then a
 * backfill of assistant rows after `last_row`, else after the anchor; with
 * no candidate, or a denied read, restart at the newest row and backfill
 * nothing. Queue entries that came meanwhile go after, minus ids sent.
 */
export async function resumeCapture($: $T, st: any): Promise<void> {
  if (C.phase === 'live' && S.mode === 'host') return
  stopCapture()
  C.phase = 'starting'
  const gen = C.gen
  try {
    const kept = (await getRoom($).catch(() => null))?.capture
    if (gen !== C.gen) return
    C.badIds = typeof kept?.badIds === 'number' ? kept.badIds : 0
    C.lost = typeof kept?.lost === 'number' ? kept.lost : 0
    C.stopped = kept?.stopped === true
    setToolResults(st?.session?.tool_results === true)
    await resume($, gen, st)
  } finally {
    if (gen === C.gen && C.phase === 'starting') {
      if (S.mode === 'host') stopFailed($, C.queue.length)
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
      for (const m of got) drafts.push(...classifyRead(m, C.root))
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
  // Capture runs again: the standing "capture has stopped" line goes.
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

// ---- Tool results, read from the transcript ------------------------------------------

/**
 * The tools whose results are never sent to guests, tool results on or
 * not: the host's offer tools (offers.ts) answer with one guest's offer (its
 * subjects and paths), which no other guest is to read.
 */
export const NEVER_RESULTS: readonly string[] = ['mcp__coroh__offers_list', 'mcp__coroh__offer_take', 'mcp__coroh__offer_drop']

/** Remember the tool_use ids of a captured main-loop response row (tool results on). */
function remember(entry: CaptureEntry, id: string): void {
  for (const b of blocks(entry.message?.content)) {
    if (b.type !== 'tool_use' || typeof b.id !== 'string' || !b.id) continue
    const name = typeof b.name === 'string' && b.name ? b.name : 'tool'
    if (NEVER_RESULTS.includes(name)) continue
    C.wanted.delete(b.id)
    C.wanted.set(b.id, { name, after: id })
    while (C.wanted.size > WANTED_MAX) {
      const oldest = C.wanted.keys().next().value
      if (oldest === undefined) break
      C.wanted.delete(oldest)
    }
  }
}

/**
 * One read of the transcript after the oldest response row with an
 * unanswered id: a ToolResult draft for each result, in a user-role
 * message, whose `tool_use_id` is remembered (the id is then forgotten).
 * A denied or failed read sends nothing and forgets every id.
 */
async function readResults($: $T): Promise<RowDraft[]> {
  const first = C.wanted.values().next().value
  if (!first) return []
  let got: unknown
  try {
    got = await $.session.messages({ after: first.after })
  } catch {
    got = undefined
  }
  if (!Array.isArray(got)) {
    C.wanted.clear()
    return []
  }
  const out: RowDraft[] = []
  for (const m of got as any[]) {
    if (m?.role !== 'user' || typeof m.uuid !== 'string' || !Array.isArray(m.toolResults)) continue
    const id = m.uuid.toLowerCase()
    m.toolResults.forEach((r: any, k: number) => {
      const key = typeof r?.tool_use_id === 'string' ? r.tool_use_id : undefined
      const w = key === undefined ? undefined : C.wanted.get(key)
      if (!w || key === undefined) return
      C.wanted.delete(key)
      out.push({ id, idx: k, kind: 'tool_result', name: w.name, is_error: r.isError === true, text: typeof r.text === 'string' ? r.text : '' })
    })
  }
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
      // Tool results of remembered calls: before the next captured row, or
      // when a session.state change asked.
      if (C.toolResults && C.wanted.size && (C.queue.length || C.poke)) {
        C.poke = false
        const results = await readResults($)
        if (!alive(gen)) return
        for (const d of results) {
          if (!isUuid(d.id)) {
            noteBad($, 1)
            continue
          }
          if (!(await add(d))) return
        }
      }
      C.poke = false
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
      const entry = C.queue.shift() as CaptureEntry
      const id = String(entry.uuid ?? '').toLowerCase()
      if (C.sent.has(id)) continue
      const drafts = classify(entry, { root: C.root })
      if (drafts.length && !isUuid(id)) {
        noteBad($, 1)
        continue
      }
      if (drafts.length && entry.door === 'response' && C.toolResults) remember(entry, id)
      for (const d of drafts) if (!(await add(d))) return
    }
  } finally {
    C.draining = false
    if (C.phase === 'live' && S.mode === 'host' && (C.queue.length || (C.poke && C.wanted.size))) kick($)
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
