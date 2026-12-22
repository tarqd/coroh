// The pane's timeline (view.tsx draws it inside its one scroll Box): what
// everyone typed, what their Claudes noted, and the chat, merged by time and
// drawn oldest first, the newest at the bottom, as the engine's own
// transcript is. The same for the host and for every guest.
//
// Drawn: a prompt under `› NAME`, a note under `● NAME's Claude`, and a
// turn's end that has text (how its reply opens) as a note too; an end that
// says nothing is not drawn. A note addressed to someone ends with whom it
// is for. The last note of an ended turn, and an end with
// text, open that turn's final reply (notes.ts).
//
// Everything a person or their Claude wrote is drawn as written, in Text
// only: no Markdown, Link, Code or image element is ever given peer text, so
// no link in it can be opened and nothing it names is fetched. A reply's
// fenced blocks are mono and dim (`replySegments`), and nothing else in it
// is read. Names take their person's colour (shared.ts `colorOf`).
//
// The engine refuses a Pane of more than 20,000 elements and draws only its
// first 100,000 characters, which (oldest first) would drop the newest. So
// the newest items that fit TIMELINE_ITEMS and TIMELINE_CHARS are drawn and
// `EARLIER` stands at the top for the rest.

import type { RenderChildren, RenderInput } from 'claude-code'

import { clip } from './notes'
import { colorOf } from './shared'
import type { $T } from './shared'
import type { CorohChatLine, CorohMember, CorohOpenNote, CorohRowView } from '../types'

/** Most items the timeline draws, and most characters of their text. */
export const TIMELINE_ITEMS = 200
export const TIMELINE_CHARS = 60_000
/** Most lines and characters of a prompt. */
export const PROMPT_LINES = 12
export const PROMPT_CHARS = 1200
/** Most pieces of an open reply; past it the whole is one plain Text. */
export const REPLY_SEGMENTS = 24
/** Lines of an open reply in a short pane. */
const SHORT_REPLY_LINES = 6
/** Characters of an item in a short pane, where it has one row. */
const SHORT_CHARS = 400
/** The widest a chat line's name column gets. */
const NAME_COLUMN = 16

export const EARLIER = 'earlier messages not shown'
export const SHOW_REPLY = 'Show reply'
export const HIDE_REPLY = 'Hide reply'
export const REPLY_LOADING = 'Reading the reply…'
export const REPLY_NONE = 'That turn has no reply text.'
export const REPLY_FAILED = 'The reply could not be read just now.'
/** Under a reply that was cut: the session tools read the rest, except of one's own (it is in one's own transcript). */
export function replyGoesOn(seq: number, mine: boolean): string {
  return mine ? '… the reply goes on in this session' : `… the reply goes on: ask your Claude to read note ${seq}`
}

export type TimelineOpts = {
  /** This person's own peer id. */
  me?: string
  /** The members now: whom an addressed note is for. */
  members?: readonly CorohMember[]
  /** Everyone seen in this room (shared.ts `everyone`): their colours. */
  people?: readonly CorohMember[]
  /** One row an item (view.tsx `isShort`). */
  short?: boolean
  /** The first line, dim (what one's own Claude can read). */
  first?: string
  /** A chat line's `→ Claude` (the host's pane while hosting): its press. */
  forward?: (seq: number) => unknown
  /** A note's `Show reply`, while the room is open: its press. */
  toggle?: (seq: number) => unknown
  /** The note that is open. */
  open?: CorohOpenNote
}

type Item = { ts: number; order: number } & ({ row: CorohRowView } | { line: CorohChatLine })

/** Rows and chat merged by time (a row before a chat line of the same ms), without the turn ends that say nothing. */
export function timelineItems(rows: readonly CorohRowView[], lines: readonly CorohChatLine[]): Item[] {
  const said = rows.filter(r => r.kind !== 'end' || r.text)
  return [...said.map((row, i) => ({ ts: row.ts, order: i, row })), ...lines.map((line, i) => ({ ts: line.ts, order: said.length + i, line }))].sort(
    (a, b) => a.ts - b.ts || a.order - b.order,
  )
}

/** The rows (by seq) whose turn's final reply can be opened: each author's last note of an ended turn, and every end that has text. */
export function noteItems(rows: readonly CorohRowView[]): Set<number> {
  const out = new Set<number>()
  const last = new Map<string, number>()
  for (const r of rows) {
    if (r.kind === 'note') last.set(r.from, r.seq)
    if (r.kind !== 'end') continue
    const note = last.get(r.from)
    if (note !== undefined) out.add(note)
    last.delete(r.from)
    if (r.text) out.add(r.seq)
  }
  return out
}

/**
 * A reply as prose and fenced blocks, in order; the fence lines are left out
 * and nothing else is read. More than REPLY_SEGMENTS pieces are one piece of
 * prose, as written.
 */
export function replySegments(text: string): { code: boolean; text: string }[] {
  const out: { code: boolean; text: string }[] = []
  let held: string[] = []
  let fence: string | undefined
  const flush = () => {
    const t = held.join('\n').replace(/^\n+|\s+$/g, '')
    if (t) out.push({ code: fence !== undefined, text: t })
    held = []
  }
  for (const line of text.split('\n')) {
    const marks = /^ {0,3}(`{3,}|~{3,})/.exec(line)?.[1]
    const closes = fence !== undefined && marks?.startsWith(fence) && line.trim() === marks
    if (closes || (fence === undefined && marks)) {
      flush()
      fence = closes ? undefined : marks
    } else held.push(line)
  }
  flush()
  return out.length > REPLY_SEGMENTS ? [{ code: false, text }] : out
}

/** `text` on one line, for a short pane. */
const oneLine = (text: string) => Array.from(text.replace(/\s+/g, ' ').trim()).slice(0, SHORT_CHARS).join('')

/** The open reply under its note. */
function drawReply($: $T, e: RenderInput<'Pane'>, r: CorohRowView, open: CorohOpenNote, opts: TimelineOpts) {
  const { Box, Text } = $.ui.resolve(e)
  const says = { loading: REPLY_LOADING, none: REPLY_NONE, failed: REPLY_FAILED, ok: undefined }[open.state]
  const cut = opts.short ? clip(open.text, SHORT_REPLY_LINES) : { text: open.text, more: false }
  return (
    <Box flexDirection="column" paddingLeft={opts.short ? 2 : 4}>
      {says ? <Text dimColor>{says}</Text> : null}
      {open.state === 'ok' ? replySegments(cut.text).map(s => (s.code ? <Text mono dimColor>{s.text}</Text> : <Text>{s.text}</Text>)) : null}
      {open.state === 'ok' && (open.more || cut.more) ? <Text dimColor>{replyGoesOn(r.seq, r.from === opts.me)}</Text> : null}
    </Box>
  )
}

/** A prompt or a note. */
function drawRow($: $T, e: RenderInput<'Pane'>, r: CorohRowView, opensReply: boolean, opts: TimelineOpts): RenderChildren {
  const { Box, Text, Button } = $.ui.resolve(e)
  const color = colorOf(opts.people ?? opts.members ?? [], r.from)
  const prompt = r.kind === 'prompt'
  const cut = prompt ? clip(r.text, PROMPT_LINES, PROMPT_CHARS) : { text: r.text, more: false }
  const text = `${cut.text}${cut.more || r.truncated ? '…' : ''}`
  const who = (
    <Text bold>
      <Text color={color}>{prompt ? '›' : '●'}</Text> {r.who}
      {prompt ? '' : "'s Claude"}
    </Text>
  )
  // Nothing once whom it is for has left.
  const to = r.to ? opts.members?.find(m => m.peer === r.to)?.name : undefined
  const addressed = to ? <Text dimColor> → {to}'s Claude</Text> : null
  const open = opts.open?.seq === r.seq ? opts.open : undefined
  const toggle = opensReply ? opts.toggle : undefined
  const label = opts.short ? (open ? 'less' : 'more') : open ? HIDE_REPLY : SHOW_REPLY
  const button = toggle ? (
    <Box flexShrink={0}>
      <Button key={`note:${r.seq}`} label={label} onPress={() => toggle(r.seq)} />
    </Box>
  ) : null
  const reply = open ? drawReply($, e, r, open, opts) : null
  if (opts.short) {
    return (
      <Box flexDirection="column">
        <Box flexDirection="row" justifyContent="space-between" gap={1}>
          <Text wrap="truncate-end">
            {who}
            {'  '}
            {oneLine(text)}
            {addressed}
          </Text>
          {button}
        </Box>
        {reply}
      </Box>
    )
  }
  return (
    <Box flexDirection="column" marginTop={1}>
      <Box flexDirection="row" justifyContent="space-between" gap={1}>
        {who}
        {button}
      </Box>
      <Box paddingLeft={2}>
        <Text>
          {text}
          {addressed}
        </Text>
      </Box>
      {reply}
    </Box>
  )
}

/** A chat line: what coroh says itself, dim; else the name in its person's colour, the text as written, `→ Claude` on another person's where the host may forward it. */
function drawChatLine($: $T, e: RenderInput<'Pane'>, l: CorohChatLine, after: boolean, column: number, opts: TimelineOpts): RenderChildren {
  const { Box, Text, Button } = $.ui.resolve(e)
  const top = after && !opts.short ? { marginTop: 1 } : {}
  if (l.kind !== 'human') {
    return (
      <Box {...top}>
        <Text dimColor>· {l.text}</Text>
      </Box>
    )
  }
  const forward = l.from && l.from !== opts.me ? opts.forward : undefined
  return (
    <Box flexDirection="row" justifyContent="space-between" gap={2} {...top}>
      <Box flexDirection="row" gap={2} flexShrink={1}>
        <Box flexShrink={0} minWidth={column}>
          <Text bold color={colorOf(opts.people ?? opts.members ?? [], l.from ?? '')}>
            {l.who}
            {l.verified ? null : <Text dimColor>?</Text>}
          </Text>
        </Box>
        <Box flexShrink={1}>
          <Text {...(opts.short ? { wrap: 'truncate-end' as const } : {})}>{opts.short ? oneLine(l.text) : l.text}</Text>
        </Box>
      </Box>
      {forward ? (
        <Box flexShrink={0}>
          <Button key={`fwd:${l.seq}`} label="→ Claude" onPress={() => forward(l.seq)} />
        </Box>
      ) : null}
    </Box>
  )
}

/** The children of the pane's scroll Box: the newest items that fit, oldest first. */
export function drawTimeline($: $T, e: RenderInput<'Pane'>, rows: readonly CorohRowView[], lines: readonly CorohChatLine[], opts: TimelineOpts): RenderChildren[] {
  const { Text } = $.ui.resolve(e)
  const items = timelineItems(rows, lines)
  const opens = noteItems(rows)
  let chars = 0
  let from = items.length
  while (from > 0 && items.length - from < TIMELINE_ITEMS) {
    const it = items[from - 1]!
    // Its name, its Button and the words around them too.
    chars += 40
    if ('line' in it) chars += it.line.who.length + it.line.text.length
    else {
      chars += (it.row.to ? 64 : 0) + it.row.who.length + (it.row.kind === 'prompt' ? Math.min(it.row.text.length, PROMPT_CHARS) : it.row.text.length)
      if (opts.open?.seq === it.row.seq) chars += opts.open.text.length + 100
    }
    if (chars > TIMELINE_CHARS) break
    from--
  }
  const shown = items.slice(from)
  const names = shown.map(it => ('line' in it && it.line.kind === 'human' ? Array.from(it.line.who).length + (it.line.verified ? 0 : 1) : 0))
  const column = Math.min(NAME_COLUMN, Math.max(0, ...names))
  return [
    opts.first ? <Text dimColor>{opts.first}</Text> : null,
    from > 0 ? <Text dimColor>{EARLIER}</Text> : null,
    ...shown.map((it, i) => {
      if ('row' in it) return drawRow($, e, it.row, opens.has(it.row.seq), opts)
      const before = shown[i - 1]
      return drawChatLine($, e, it.line, before !== undefined && 'row' in before, column, opts)
    }),
  ]
}
