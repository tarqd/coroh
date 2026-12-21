// The pane's transcript (view.tsx draws it inside its one scroll Box): the
// host's rows a guest holds and the chat, merged by time.
//
// Each row is drawn under a speaker line: the host's prompt under
// `› <host>`, a reply under `● Claude`. A tool call is one dim line (its
// name and the first line of its text, at most TOOL_LINE_CHARS); a tool's
// output is one dim `⎿` line with how many more lines it has, or in full
// once the person presses `Show tool output` (`tl-results`, their own
// choice in the `pane` atom, for every row at once). A row's text is first
// cut by `clip` (40 lines, 4000 characters) whatever is drawn.
//
// Only a reply is read as markdown (rich.ts), and only into Box, Text and
// Code: no Markdown, Link or image element is ever given peer text, so no
// link in it can be opened and nothing it names is fetched. Code gets its
// source and an allow-listed language, never a path. Prompts, chat lines,
// tool lines and tool output are drawn as written. Nothing in a reply is
// coloured (inline code is mono and dim), so the speaker lines, bold and in
// a fixed colour, are never what a reply can draw.
//
// The engine refuses a Pane of more than 20,000 elements and strings, and
// every styled span is one more Text, so the peer decides how many there
// are: each reply draws at most REPLY_NODES (the blocks past it are one
// plain Text), and the timeline at most TIMELINE_NODES, the newest items
// first. The engine also draws only a Pane's first 100,000 characters of
// text, which on the terminal (oldest first) would drop the newest rows, so
// the timeline also stops at TIMELINE_CHARS. The older items are counted on
// one dim line (`olderLine`), not drawn. Both are counted before drawing
// (`blockCost`, `drawRow`), each at least what the element makes.

import type { RenderChildren, RenderInput } from 'claude-code'

import { parseBlocks, plain } from './rich'
import type { Block, Span } from './rich'
import { ROW_DRAW_CHARS, setPaneUi } from './shared'
import type { $T } from './shared'
import type { CorohChatLine, CorohPaneUi, CorohRowView } from '../types'

/** Most lines of a row's text the pane draws. */
export const ROW_DRAW_LINES = 40
export const MORE = '… (more: ask your Claude to search the session)'
/** Most characters of a tool call's line, and of a compact tool output's line. */
export const TOOL_LINE_CHARS = 120
/** Lines of a tool's output drawn until the person asks for all of it. */
export const RESULT_PREVIEW_LINES = 1
/** After a row the host's side cut before sending it. */
export const CUT = ' (cut before it was sent)'
/** What leads a tool output's line. */
export const RESULT_MARK = '    ⎿ '
/** The toggle's key: the person's view choice only (no daemon route). */
export const RESULTS_KEY = 'tl-results'
/** Most elements and strings one reply's blocks make; the blocks past it are drawn as one plain Text. */
export const REPLY_NODES = 150
/** Most elements and strings the whole timeline makes (the engine refuses a Pane of more than 20,000). */
export const TIMELINE_NODES = 12_000
/** Most characters of text the timeline draws (the engine draws a Pane's first 100,000 only, so on the terminal the newest would be lost). */
export const TIMELINE_CHARS = 80_000
/** The line in place of the items the timeline has no room for. */
export function olderLine(n: number): string {
  return `${n} older ${n === 1 ? 'item is' : 'items are'} not drawn here`
}
/** The speaker lines' fixed colours: nothing a reply draws is coloured. */
export const HOST_COLOR = 'suggestion'
export const CLAUDE_COLOR = 'claude'
export const SHOW_RESULTS = 'Show tool output'
export const HIDE_RESULTS = 'Hide tool output'

/** A row's text as drawn: at most ROW_DRAW_LINES lines and ROW_DRAW_CHARS characters. */
export function clip(text: string): { text: string; more: boolean } {
  let out = text
  let more = false
  const cps = Array.from(out)
  if (cps.length > ROW_DRAW_CHARS) {
    out = cps.slice(0, ROW_DRAW_CHARS).join('')
    more = true
  }
  const lines = out.split('\n')
  if (lines.length > ROW_DRAW_LINES) {
    out = lines.slice(0, ROW_DRAW_LINES).join('\n')
    more = true
  }
  return { text: out, more }
}

export type TimelineOpts = {
  /** The host's name, for the prompt rows' speaker line. */
  host?: string
  results: CorohPaneUi['results']
  newestFirst: boolean
  /** A chat line's `to Claude` (the host's pane while hosting): its press. */
  forward?: (seq: number) => unknown
  /** This person's own peer id: their lines get no `to Claude`. */
  me?: string
}

export type Item = { ts: number; order: number; row?: CorohRowView; line?: CorohChatLine }

/** Rows and chat merged by time (a row before a chat line of the same ms). */
export function timelineItems(rows: readonly CorohRowView[], lines: readonly CorohChatLine[]): Item[] {
  return [...rows.map((row, i) => ({ ts: row.ts, order: i, row })), ...lines.map((line, i) => ({ ts: line.ts, order: rows.length + i, line }))].sort(
    (a, b) => a.ts - b.ts || a.order - b.order,
  )
}

/** The items newest first, a tool call and the output that directly follows it (same name) kept together and in order. */
export function newestFirst<T extends Item>(items: readonly T[]): T[] {
  const units: T[][] = []
  for (const it of items) {
    const prev = units.at(-1)
    const head = prev?.length === 1 ? prev[0]?.row : undefined
    if (it.row?.kind === 'tool_result' && head?.kind === 'tool' && head.name === it.row.name) prev!.push(it)
    else units.push([it])
  }
  return units.reverse().flat()
}

/** The first line of `text`, at most `max` code points, `…` when cut; and how many lines it has. */
export function firstLine(text: string, max = TOOL_LINE_CHARS): { line: string; lines: number } {
  // Newlines that only end the text add no line.
  let end = text.length
  while (end > 0 && text[end - 1] === '\n') end--
  const body = text.slice(0, end)
  const all = body.split('\n')
  const cps = Array.from(all[0] ?? '')
  const line = cps.length > max ? `${cps.slice(0, max).join('')}…` : cps.join('')
  return { line, lines: body === '' ? 0 : all.length }
}

/** A tool call's one line. */
export function toolLine(r: CorohRowView): string {
  const { line } = firstLine(clip(r.text).text)
  return `  ${r.name ?? 'tool'}${line ? `  ${line}` : ''}${r.truncated ? CUT : ''}`
}

/** A tool output's compact line. */
export function resultLine(r: CorohRowView): string {
  const { line, lines } = firstLine(clip(r.text).text)
  const more = lines > RESULT_PREVIEW_LINES ? ` (+${lines - RESULT_PREVIEW_LINES} more line${lines - RESULT_PREVIEW_LINES === 1 ? '' : 's'})` : ''
  return `${RESULT_MARK}${r.isError ? '(error) ' : ''}${line}${more}${r.truncated ? CUT : ''}`
}

/** `Show tool output` / `Hide tool output`: writes the person's own choice, nothing else. */
export function drawResultsToggle($: $T, e: RenderInput<'Pane'>, ui: CorohPaneUi) {
  const { Button } = $.ui.resolve(e)
  return (
    <Button
      key={RESULTS_KEY}
      label={ui.results === 'full' ? HIDE_RESULTS : SHOW_RESULTS}
      onPress={() => setPaneUi($, v => ({ ...v, results: v.results === 'full' ? 'compact' : 'full' })).then(() => undefined)}
    />
  )
}

/** One chat line: the name bold, the text as written; `to Claude` only where `opts.forward` is given and the line is another person's. */
export function drawChatLine($: $T, e: RenderInput<'Pane'>, l: CorohChatLine, opts: Pick<TimelineOpts, 'forward' | 'me'>) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (l.kind === 'system') return <Text dimColor>· {l.text}</Text>
  const line = (
    <Text>
      <Text bold>{l.who}</Text>: {l.text}
      {l.verified ? '' : ' (unverified)'}
    </Text>
  )
  const forward = opts.forward
  if (!forward || !l.from || l.from === opts.me) return line
  return (
    <Box flexDirection="row">
      {line}
      <Text> </Text>
      <Button key={`fwd:${l.seq}`} label="to Claude" onPress={() => forward(l.seq)} />
    </Box>
  )
}

/** What one span draws: a Text and its string, or a bare string. */
function spanCost(s: Span): number {
  return s.bold || s.italic || s.mono ? 2 : 1
}

/** At least the elements and strings `drawBlocks` makes for `b`. */
export function blockCost(b: Block): number {
  const spans = (ss: readonly Span[]) => ss.reduce((n, x) => n + spanCost(x), 0)
  switch (b.kind) {
    case 'para':
    case 'heading':
      return 1 + spans(b.spans)
    case 'quote':
      return 2 + spans(b.spans)
    case 'item':
      return 4 + spans(b.spans)
    case 'rule':
      return 2
    case 'table':
      return 3
    case 'code':
      return 2
  }
}

/**
 * A reply's blocks (rich.ts) as Box, Text and Code, at most REPLY_NODES of
 * them: from the first block that would pass it, the rest is one plain Text
 * (what a person reads of them, no styling). `cost` is what it all makes.
 */
export function drawBlocks($: $T, e: RenderInput<'Pane'>, blocks: readonly Block[]): { els: RenderChildren[]; cost: number } {
  // Every surface's table has Code (Elements); its source and an allow-listed language only.
  const { Box, Text, Code } = $.ui.resolve(e)
  const spans = (ss: readonly Span[]) =>
    ss.map(s =>
      s.bold || s.italic || s.mono ? (
        // Inline code is mono, and dim where one face shows it all (the terminal): never a colour.
        <Text {...(s.bold ? { bold: true } : {})} {...(s.italic ? { italic: true } : {})} {...(s.mono ? { mono: true, dimColor: true } : {})}>
          {s.text}
        </Text>
      ) : (
        s.text
      ),
    )
  const draw = (b: Block) => {
    switch (b.kind) {
      case 'para':
        return <Text>{spans(b.spans)}</Text>
      case 'heading':
        return <Text bold>{spans(b.spans)}</Text>
      case 'quote':
        return <Text dimColor>│ {spans(b.spans)}</Text>
      case 'item':
        return (
          <Text>
            {' '.repeat(b.indent)}
            {b.marker} {spans(b.spans)}
          </Text>
        )
      case 'rule':
        return <Text dimColor>───</Text>
      case 'table':
        return (
          <Box mono>
            <Text>{b.source}</Text>
          </Box>
        )
      case 'code':
        return b.language ? <Code source={b.source} language={b.language} /> : <Code source={b.source} />
    }
  }
  const els: RenderChildren[] = []
  let cost = 0
  for (const [i, b] of blocks.entries()) {
    const c = blockCost(b)
    if (cost + c > REPLY_NODES) {
      els.push(<Text>{plain(blocks.slice(i))}</Text>)
      return { els, cost: cost + 2 }
    }
    els.push(draw(b))
    cost += c
  }
  return { els, cost }
}

/** One host row under its speaker line, and at least the elements and strings (`cost`) and the characters of text (`chars`) it makes. */
function drawRow($: $T, e: RenderInput<'Pane'>, r: CorohRowView, opts: TimelineOpts): { el: RenderChildren; cost: number; chars: number } {
  const { Box, Text } = $.ui.resolve(e)
  const { text, more } = clip(r.text)
  const cut = r.truncated ? CUT : ''
  const tail = more ? `\n${MORE}` : ''
  switch (r.kind) {
    case 'prompt':
      return {
        el: (
          <Box flexDirection="column" marginTop={1}>
            <Text bold color={HOST_COLOR}>
              › {opts.host ?? 'host'}
            </Text>
            <Text>{`${text}${cut}${tail}`}</Text>
          </Box>
        ),
        cost: 6,
        chars: 2 + (opts.host ?? 'host').length + text.length + cut.length + tail.length,
      }
    case 'reply': {
      const parsed = parseBlocks(text)
      const blocks = drawBlocks($, e, parsed)
      return {
        el: (
          <Box flexDirection="column" marginTop={1}>
            <Text bold color={CLAUDE_COLOR}>
              ● Claude
            </Text>
            {blocks.els}
            {cut || tail ? <Text dimColor>{`${cut}${tail}`.trimStart()}</Text> : null}
          </Box>
        ),
        cost: 5 + blocks.cost,
        // What the blocks draw is what `plain` reads of them (and a newline between each).
        chars: 8 + plain(parsed).length + cut.length + tail.length,
      }
    }
    case 'tool':
      return {
        el: (
          <Box flexDirection="column">
            <Text dimColor wrap="truncate-end">
              {toolLine(r)}
            </Text>
          </Box>
        ),
        cost: 3,
        chars: toolLine(r).length,
      }
    default:
      return opts.results === 'full'
        ? {
            el: (
              // A hanging indent: every line of the output sits right of the `⎿`.
              <Box flexDirection="row">
                <Text dimColor>{RESULT_MARK}</Text>
                <Box flexDirection="column" mono flexShrink={1}>
                  <Text dimColor>{`${r.isError ? '(error) ' : ''}${text}${cut}${tail}`}</Text>
                </Box>
              </Box>
            ),
            cost: 6,
            chars: RESULT_MARK.length + 8 + text.length + cut.length + tail.length,
          }
        : {
            el: (
              <Box flexDirection="column">
                <Text dimColor wrap="truncate-end">
                  {resultLine(r)}
                </Text>
              </Box>
            ),
            cost: 3,
            chars: resultLine(r).length,
          }
  }
}

/** At least what one chat line makes, `to Claude` included (`drawChatLine` and its Box). */
const CHAT_COST = 12
/** What the older line makes (its Box, Text and string). */
const OLDER_COST = 3
/** At least the characters of one chat line, past its name and text (`: `, ` (unverified)`, `to Claude`, `· `). */
const CHAT_CHARS = 30

/**
 * The children of the pane's scroll Box: the newest items that fit in
 * TIMELINE_NODES and TIMELINE_CHARS, oldest first unless
 * `opts.newestFirst`, and `olderLine` at the old end for the rest.
 */
export function drawTimeline($: $T, e: RenderInput<'Pane'>, rows: readonly CorohRowView[], lines: readonly CorohChatLine[], opts: TimelineOpts) {
  const { Box, Text } = $.ui.resolve(e)
  const items = timelineItems(rows, lines)
  const kept: (Item & { el: RenderChildren })[] = []
  let cost = OLDER_COST
  let chars = 40
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i]!
    const l = it.line
    const d = it.row
      ? drawRow($, e, it.row, opts)
      : { el: <Box flexDirection="column">{drawChatLine($, e, l!, opts)}</Box>, cost: CHAT_COST, chars: CHAT_CHARS + l!.who.length + l!.text.length }
    if (cost + d.cost > TIMELINE_NODES || chars + d.chars > TIMELINE_CHARS) break
    cost += d.cost
    chars += d.chars
    kept.push({ ...it, el: d.el })
  }
  kept.reverse()
  const older = items.length - kept.length
  const line = older > 0 ? (
    <Box flexDirection="column">
      <Text dimColor>{olderLine(older)}</Text>
    </Box>
  ) : null
  const els = (opts.newestFirst ? newestFirst(kept) : kept).map(it => it.el)
  if (!line) return els
  return opts.newestFirst ? [...els, line] : [line, ...els]
}
