// A host Claude's reply, as the guest pane draws it: a small markdown reader
// of its own that yields blocks and styled spans only (timeline.tsx draws
// them with Box, Text and Code). Pure: no engine import.
//
// The reply is peer text. Nothing here ever yields a link, an image, a path
// or a URL as anything but plain text: `[label](target)` reads as
// `label (target)`, `![alt](target)` as `[image: alt] (target)`, and
// `<https://x>`, bare URLs, reference definitions and HTML stay as written.
// A fence's language is kept only when it is a short plain id
// (`LANGUAGE`); the Code element is given it and its source, nothing else.
//
// One pass over the lines, and over each block's text; no regular
// expression with a nested quantifier. The input is always text the pane
// already cut (timeline.tsx `clip`: 40 lines, 4000 characters), so a reply
// is at most 40 blocks.

export type Span = { text: string; bold?: true; italic?: true; mono?: true }
export type Block =
  | { kind: 'para' | 'heading' | 'quote'; spans: Span[] }
  | { kind: 'item'; marker: string; indent: number; spans: Span[] }
  | { kind: 'code'; source: string; language?: string }
  | { kind: 'table'; source: string }
  | { kind: 'rule' }

/** A fence's info word kept as the Code element's language. */
export const LANGUAGE = /^[A-Za-z0-9_+#.-]{1,20}$/
/** Most leading spaces an item keeps. */
export const MAX_INDENT = 8

const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/
const HEADING = /^ {0,3}(#{1,6})(?: (.*))?$/
const QUOTE = /^ {0,3}> ?(.*)$/
const BULLET = /^( *)([-*+]) (.*)$/
const NUMBERED = /^( *)(\d{1,9}[.)]) (.*)$/
const TABLE = /^ {0,3}\|/

/** `---`, `***` or `___` (spaces between allowed), alone on its line. */
function isRule(line: string): boolean {
  const s = line.replaceAll(' ', '')
  if (s.length < 3) return false
  const c = s[0]
  if (c !== '-' && c !== '*' && c !== '_') return false
  for (const ch of s) if (ch !== c) return false
  return true
}

/** The closing fence for an opening run `open`: the same character, at least as long, nothing after but spaces. */
function closes(line: string, open: string): boolean {
  const m = FENCE.exec(line)
  if (!m) return false
  const run = m[1]!
  return run[0] === open[0] && run.length >= open.length && m[2]!.trim() === ''
}

/** A heading's text without a closing run of `#`. */
function headingText(s: string): string {
  const t = s.trimEnd()
  let i = t.length
  while (i > 0 && t[i - 1] === '#') i--
  if (i === t.length) return t
  if (i === 0) return ''
  return t[i - 1] === ' ' ? t.slice(0, i).trimEnd() : t
}

/** A reply's text as blocks. */
export function parseBlocks(text: string): Block[] {
  const lines = text.split('\n')
  const out: Block[] = []
  let para: string[] = []
  const endPara = () => {
    if (para.length) out.push({ kind: 'para', spans: parseSpans(para.join('\n')) })
    para = []
  }
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!
    if (line.trim() === '') {
      endPara()
      continue
    }
    const fence = FENCE.exec(line)
    // A backtick fence's info string holds no backtick (else it is inline code).
    if (fence && !(fence[1]![0] === '`' && fence[2]!.includes('`'))) {
      endPara()
      const word = fence[2]!.trim().split(' ')[0] ?? ''
      const body: string[] = []
      let j = i + 1
      while (j < lines.length && !closes(lines[j]!, fence[1]!)) body.push(lines[j++]!)
      i = j
      out.push(LANGUAGE.test(word) ? { kind: 'code', source: body.join('\n'), language: word } : { kind: 'code', source: body.join('\n') })
      continue
    }
    const heading = HEADING.exec(line)
    if (heading) {
      endPara()
      out.push({ kind: 'heading', spans: parseSpans(headingText(heading[2] ?? '')) })
      continue
    }
    if (isRule(line)) {
      endPara()
      out.push({ kind: 'rule' })
      continue
    }
    const quote = QUOTE.exec(line)
    if (quote) {
      endPara()
      out.push({ kind: 'quote', spans: parseSpans(quote[1]!) })
      continue
    }
    const item = BULLET.exec(line) ?? NUMBERED.exec(line)
    if (item) {
      endPara()
      const marker = /^[-*+]$/.test(item[2]!) ? '•' : item[2]!
      out.push({ kind: 'item', marker, indent: Math.min(item[1]!.length, MAX_INDENT), spans: parseSpans(item[3]!) })
      continue
    }
    if (TABLE.test(line)) {
      endPara()
      const body: string[] = [line]
      while (i + 1 < lines.length && TABLE.test(lines[i + 1]!)) body.push(lines[++i]!)
      out.push({ kind: 'table', source: body.join('\n') })
      continue
    }
    para.push(line)
  }
  endPara()
  return out
}

const PUNCT = new Set('!"#$%&\'()*+,-./:;<=>?@[\\]^_`{|}~')
const WORD = /[\p{L}\p{N}]/u

type Style = { bold?: true; italic?: true }

/** Spans with no style merged into their neighbours of the same style. */
function push(out: Span[], text: string, style: Style & { mono?: true }) {
  if (!text) return
  const last = out.at(-1)
  if (last && !!last.bold === !!style.bold && !!last.italic === !!style.italic && !!last.mono === !!style.mono) {
    last.text += text
    return
  }
  out.push({ text, ...(style.bold ? { bold: true } : {}), ...(style.italic ? { italic: true } : {}), ...(style.mono ? { mono: true } : {}) })
}

/**
 * Where the backtick run of exactly `n` starting at or after `from` is, or
 * -1. `none` caches the run lengths already found missing past a point: a
 * length missing from `p` on is missing from any later point too.
 */
function tickRun(s: string, from: number, n: number, none: Map<number, number>): number {
  const known = none.get(n)
  if (known !== undefined && from >= known) return -1
  let i = from
  while (i < s.length) {
    if (s[i] !== '`') {
      i++
      continue
    }
    let j = i
    while (j < s.length && s[j] === '`') j++
    if (j - i === n) return i
    i = j
  }
  none.set(n, Math.min(known ?? Infinity, from))
  return -1
}

/**
 * The next `marker` after `from` that may close: not after a space or a
 * backslash (and, for `__`, not before a letter or digit; for `*`, not
 * before another `*`). `none` caches a miss as tickRun's does.
 */
function closer(s: string, from: number, marker: string, none: Map<string, number>): number {
  const known = none.get(marker)
  if (known !== undefined && from >= known) return -1
  let i = from
  while (true) {
    const at = s.indexOf(marker, i)
    if (at < 0) {
      none.set(marker, Math.min(known ?? Infinity, from))
      return -1
    }
    const before = s[at - 1]
    const after = s[at + marker.length]
    const okBefore = before !== undefined && before !== ' ' && before !== '\n' && before !== '\\'
    const okAfter = marker === '__' ? after === undefined || !WORD.test(after) : marker === '*' ? after !== '*' : true
    if (okBefore && okAfter && at > from) return at
    i = at + 1
  }
}

/** The index of the next `ch` at or after `from`, a miss cached as the others are. */
function nextChar(s: string, from: number, ch: string, none: Map<string, number>): number {
  const known = none.get(ch)
  if (known !== undefined && from >= known) return -1
  const at = s.indexOf(ch, from)
  if (at < 0) none.set(ch, Math.min(known ?? Infinity, from))
  return at
}

type Caches = { ticks: Map<number, number>; marks: Map<string, number> }

/** A block's text as styled spans: code, bold and italic; links and images as plain text. */
export function parseSpans(line: string): Span[] {
  const out: Span[] = []
  spans(line, 0, line.length, {}, out, { ticks: new Map(), marks: new Map() })
  return out
}

function spans(s: string, from: number, to: number, style: Style, out: Span[], c: Caches): void {
  let text = ''
  const flush = () => {
    push(out, text, style)
    text = ''
  }
  let i = from
  while (i < to) {
    const ch = s[i]!
    if (ch === '\\' && i + 1 < to && PUNCT.has(s[i + 1]!)) {
      text += s[i + 1]
      i += 2
      continue
    }
    if (ch === '`') {
      let j = i
      while (j < to && s[j] === '`') j++
      const n = j - i
      const end = tickRun(s, j, n, c.ticks)
      if (end >= 0 && end + n <= to) {
        flush()
        let code = s.slice(j, end)
        if (code.length >= 2 && code.startsWith(' ') && code.endsWith(' ') && code.trim() !== '') code = code.slice(1, -1)
        push(out, code, { ...style, mono: true })
        i = end + n
        continue
      }
      text += s.slice(i, j)
      i = j
      continue
    }
    if (ch === '!' && s[i + 1] === '[') {
      const link = linkAt(s, i + 1, to, c)
      if (link) {
        text += `[image: ${link.label}] (${link.target})`
        i = link.end
        continue
      }
    }
    if (ch === '[') {
      const link = linkAt(s, i, to, c)
      if (link) {
        text += `${link.label} (${link.target})`
        i = link.end
        continue
      }
    }
    if ((ch === '*' || ch === '_') && s[i + 1] === ch && !style.bold) {
      const marker = ch + ch
      const after = s[i + 2]
      const before = s[i - 1]
      const opens = after !== undefined && after !== ' ' && after !== '\n' && (ch === '*' || before === undefined || !WORD.test(before))
      const end = opens ? closer(s, i + 2, marker, c.marks) : -1
      if (end >= 0 && end + 2 <= to) {
        flush()
        spans(s, i + 2, end, { ...style, bold: true }, out, c)
        i = end + 2
        continue
      }
      text += marker
      i += 2
      continue
    }
    if (ch === '*' && !style.italic) {
      const after = s[i + 1]
      const opens = after !== undefined && after !== ' ' && after !== '\n' && after !== '*'
      const end = opens ? closer(s, i + 1, '*', c.marks) : -1
      if (end >= 0 && end + 1 <= to) {
        flush()
        spans(s, i + 1, end, { ...style, italic: true }, out, c)
        i = end + 1
        continue
      }
    }
    text += ch
    i++
  }
  flush()
}

/** `[label](target)` starting at `i` (the `[`): its label and target as plain text, and where it ends. */
function linkAt(s: string, i: number, to: number, c: Caches): { label: string; target: string; end: number } | undefined {
  const close = nextChar(s, i + 1, ']', c.marks)
  if (close < 0 || close >= to || s[close + 1] !== '(') return undefined
  const paren = nextChar(s, close + 2, ')', c.marks)
  if (paren < 0 || paren >= to) return undefined
  const label = s.slice(i + 1, close)
  const target = s.slice(close + 2, paren).trim()
  if (label.includes('\n') || target.includes('\n')) return undefined
  return { label, target, end: paren + 1 }
}

/** What a person reads of the blocks, one line per block: for tests. */
export function plain(blocks: readonly Block[]): string {
  const text = (spans: readonly Span[]) => spans.map(s => s.text).join('')
  return blocks
    .map(b => {
      switch (b.kind) {
        case 'para':
        case 'heading':
          return text(b.spans)
        case 'quote':
          return `│ ${text(b.spans)}`
        case 'item':
          return `${' '.repeat(b.indent)}${b.marker} ${text(b.spans)}`
        case 'code':
        case 'table':
          return b.source
        case 'rule':
          return '───'
      }
    })
    .join('\n')
}
