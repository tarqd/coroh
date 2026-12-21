import { expect, test } from 'claude-code/testing'

import { parseBlocks, parseSpans, plain } from '../hooks/rich'
import type { Block } from '../hooks/rich'

// hooks/rich.ts: a host Claude's reply read into blocks and styled spans
// only. A link or an image is plain text; nothing it yields carries a URL,
// path or language outside its plain strings and the allow-listed language.

/** Every field name anywhere in the blocks. */
function fields(blocks: readonly Block[]): string[] {
  const out = new Set<string>()
  const walk = (v: unknown) => {
    if (Array.isArray(v)) v.forEach(walk)
    else if (v && typeof v === 'object') for (const [k, x] of Object.entries(v)) (out.add(k), walk(x))
  }
  walk(blocks)
  return [...out].sort()
}

const ALLOWED_FIELDS = ['bold', 'indent', 'italic', 'kind', 'language', 'marker', 'mono', 'source', 'spans', 'text']

// ---- Blocks -----------------------------------------------------------------------------------

test('a closed fence is one code block with its language; the text around it stays paragraphs', () => {
  const b = parseBlocks('Here:\n```rust\nfn main() {}\n  let x = 1;\n```\nafter')
  expect(b).toEqual([
    { kind: 'para', spans: [{ text: 'Here:' }] },
    { kind: 'code', source: 'fn main() {}\n  let x = 1;', language: 'rust' },
    { kind: 'para', spans: [{ text: 'after' }] },
  ])
})

test('an unclosed fence runs to the end; a tilde fence closes only on tildes at least as long', () => {
  expect(parseBlocks('a\n```\nx\ny')).toEqual([
    { kind: 'para', spans: [{ text: 'a' }] },
    { kind: 'code', source: 'x\ny' },
  ])
  expect(parseBlocks('~~~~ py\nprint(1)\n```\n~~~\n~~~~\nz')).toEqual([
    { kind: 'code', source: 'print(1)\n```\n~~~', language: 'py' },
    { kind: 'para', spans: [{ text: 'z' }] },
  ])
})

test('a fence language is kept only when it is a short plain id', () => {
  const lang = (info: string) => (parseBlocks(`\`\`\`${info}\nx\n\`\`\``)[0] as { language?: string }).language
  expect(lang('ts')).toBe('ts')
  expect(lang('c++')).toBe('c++')
  expect(lang('objective-c extra words')).toBe('objective-c')
  expect(lang('js"onload=alert(1)')).toBe(undefined)
  expect(lang('a'.repeat(30))).toBe(undefined)
  expect(lang('a'.repeat(20))).toBe('a'.repeat(20))
  expect(lang('../x')).toBe(undefined)
  expect(lang('/etc/passwd')).toBe(undefined)
  expect(lang('C:\\x')).toBe(undefined)
  expect(lang('file:///x')).toBe(undefined)
  expect(lang('')).toBe(undefined)
})

test('headings are bold spans without their marks; quotes, bullets, numbers, tables and rules', () => {
  const b = parseBlocks(
    [
      '# Title',
      '### Sub ###',
      '#nohash',
      '> quoted **b**',
      '- one',
      '  * two',
      '            + deep',
      '1. first',
      '12) twelfth',
      '| a | b |',
      '|---|---|',
      '| 1 | 2 |',
      '---',
      '***',
      '_ _ _',
      'text',
      'more text',
      '',
      'next',
    ].join('\n'),
  )
  expect(b).toEqual([
    { kind: 'heading', spans: [{ text: 'Title' }] },
    { kind: 'heading', spans: [{ text: 'Sub' }] },
    { kind: 'para', spans: [{ text: '#nohash' }] },
    { kind: 'quote', spans: [{ text: 'quoted ' }, { text: 'b', bold: true }] },
    { kind: 'item', marker: '•', indent: 0, spans: [{ text: 'one' }] },
    { kind: 'item', marker: '•', indent: 2, spans: [{ text: 'two' }] },
    { kind: 'item', marker: '•', indent: 8, spans: [{ text: 'deep' }] },
    { kind: 'item', marker: '1.', indent: 0, spans: [{ text: 'first' }] },
    { kind: 'item', marker: '12)', indent: 0, spans: [{ text: 'twelfth' }] },
    { kind: 'table', source: '| a | b |\n|---|---|\n| 1 | 2 |' },
    { kind: 'rule' },
    { kind: 'rule' },
    { kind: 'rule' },
    { kind: 'para', spans: [{ text: 'text\nmore text' }] },
    { kind: 'para', spans: [{ text: 'next' }] },
  ])
  expect(plain(b).split('\n').slice(0, 9)).toEqual(['Title', 'Sub', '#nohash', '│ quoted b', '• one', '  • two', '        • deep', '1. first', '12) twelfth'])
})

// ---- Spans ------------------------------------------------------------------------------------

test('spans: bold, italic, code, escapes; unmatched marks stay as written; snake_case is untouched', () => {
  expect(parseSpans('a **b** c')).toEqual([{ text: 'a ' }, { text: 'b', bold: true }, { text: ' c' }])
  expect(parseSpans('__b__ x')).toEqual([{ text: 'b', bold: true }, { text: ' x' }])
  expect(parseSpans('an *it* word')).toEqual([{ text: 'an ' }, { text: 'it', italic: true }, { text: ' word' }])
  expect(parseSpans('**bold *both* bold**')).toEqual([
    { text: 'bold ', bold: true },
    { text: 'both', bold: true, italic: true },
    { text: ' bold', bold: true },
  ])
  expect(parseSpans('run `cargo **test**` now')).toEqual([{ text: 'run ' }, { text: 'cargo **test**', mono: true }, { text: ' now' }])
  expect(parseSpans('``a ` b``')).toEqual([{ text: 'a ` b', mono: true }])
  expect(parseSpans('\\*not\\* \\`x\\` \\[a\\](b)')).toEqual([{ text: '*not* `x` [a](b)' }])
  expect(parseSpans('a ** b ** c')).toEqual([{ text: 'a ** b ** c' }])
  expect(parseSpans('a **b c')).toEqual([{ text: 'a **b c' }])
  expect(parseSpans('2 * 3 * 4')).toEqual([{ text: '2 * 3 * 4' }])
  expect(parseSpans('`open')).toEqual([{ text: '`open' }])
  expect(parseSpans('snake_case and my_var_name and _x_')).toEqual([{ text: 'snake_case and my_var_name and _x_' }])
  expect(parseSpans('foo__bar__baz')).toEqual([{ text: 'foo__bar__baz' }])
  expect(parseSpans('a\\b')).toEqual([{ text: 'a\\b' }])
})

// ---- Links and images: text only --------------------------------------------------------------

test('links and images become plain text with their target beside them; nothing yields a URL field', () => {
  const cases: [string, string][] = [
    ['see [a](https://x)', 'see a (https://x)'],
    ['[a](file:///etc/x)', 'a (file:///etc/x)'],
    ['[a](../x)', 'a (../x)'],
    ['[a](javascript:alert(1))', 'a (javascript:alert(1)'],
    ['![i](https://x/p.png)', '[image: i] (https://x/p.png)'],
    ['[a][b]\n[b]: https://x', '[a][b]\n[b]: https://x'],
    ['<https://x>', '<https://x>'],
    ['bare https://example.com/x?y=1', 'bare https://example.com/x?y=1'],
    ['<img src="https://x/p.png"> <a href="https://x">a</a>', '<img src="https://x/p.png"> <a href="https://x">a</a>'],
  ]
  for (const [md, shown] of cases) {
    const b = parseBlocks(md)
    expect(plain(b).startsWith(shown)).toBe(true)
    for (const f of fields(b)) expect(ALLOWED_FIELDS).toContain(f)
    for (const s of b.flatMap(x => ('spans' in x ? x.spans : []))) expect(Object.keys(s).every(k => ['text', 'bold', 'italic', 'mono'].includes(k))).toBe(true)
  }
  expect(fields(parseBlocks('[**a**](https://x) `y` ```\n')).every(f => ALLOWED_FIELDS.includes(f))).toBe(true)
})

// ---- Bounded work -----------------------------------------------------------------------------

test('a 4000-character line of one mark character finishes fast and returns', () => {
  for (const ch of ['*', '[', '`', '_', '!', '\\', '~', '#', '>', '|', '(', ']']) {
    const line = ch.repeat(4000)
    const start = Date.now()
    const b = parseBlocks(line)
    const spans = parseSpans(line)
    expect(Date.now() - start).toBeLessThan(200)
    expect(Array.isArray(b)).toBe(true)
    expect(spans.map(s => s.text).join('').length).toBeLessThanOrEqual(4000)
  }
  // Mixed openers with no closer, and closers that cannot close.
  for (const line of ['**a '.repeat(1000), '[a]('.repeat(1000), '`a``'.repeat(1000), '*a *'.repeat(1000), '__a_'.repeat(1000)]) {
    const start = Date.now()
    parseBlocks(line)
    expect(Date.now() - start).toBeLessThan(200)
  }
  // 40 lines of 100 marks (what clip leaves at most).
  const start = Date.now()
  parseBlocks(Array.from({ length: 40 }, (_, i) => (i % 2 ? '*' : '[').repeat(100)).join('\n'))
  expect(Date.now() - start).toBeLessThan(200)
})
