import { expect, mock, test } from 'claude-code/testing'

import { REPLY_LINES, clip } from '../hooks/notes'
import { colorOf } from '../hooks/shared'
import { statusText } from '../hooks/status'
import { EARLIER, PROMPT_CHARS, PROMPT_LINES, REPLY_SEGMENTS, TIMELINE_CHARS, TIMELINE_ITEMS, noteItems, replySegments, timelineItems } from '../hooks/timeline'
import { doingWords, firstLine } from '../hooks/view'
import type { CorohChatLine, CorohRoomView, CorohRowView } from '../types'

// The pane both sides draw (view.tsx `drawRoom`, timeline.tsx, notes.ts),
// drawn here straight from $.state values: one room seen by its host and by
// a guest. What fills those values, and what a press does, is in
// host.test.tsx and guest.test.tsx.

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]
type Surface = 'terminal' | 'desktop'
const SURFACES = ['terminal', 'desktop'] as const
const ROLES = ['host', 'guest'] as const

const HANA = '00'.repeat(32)
const GUS = '01'.repeat(32)
const KIT = '02'.repeat(32)

const member = (peer: string, name: string, role: 'host' | 'guest' = 'guest', kind = 'person') => ({ peer, identity: peer, kind, name, role })
const PEOPLE = [member(HANA, 'hana', 'host'), member(GUS, 'gus')]
const row = (seq: number, from: string, kind: CorohRowView['kind'], text: string, extra: Partial<CorohRowView> = {}): CorohRowView => ({
  seq,
  ts: seq * 10,
  from,
  who: { [HANA]: 'hana', [GUS]: 'gus', [KIT]: 'kit' }[from] ?? 'someone',
  kind,
  text,
  truncated: false,
  ...extra,
})
const said = (seq: number, ts: number, from: string | null, who: string, text: string, extra: Partial<CorohChatLine> = {}): CorohChatLine => ({
  seq,
  ts,
  who,
  from,
  kind: 'human',
  text,
  verified: true,
  ...extra,
})

const room = (role: 'host' | 'guest', extra: Partial<CorohRoomView> = {}): CorohRoomView => ({
  role,
  state: role === 'host' ? 'hosting' : 'joined',
  me: role === 'host' ? HANA : GUS,
  hostName: 'hana',
  locked: false,
  members: PEOPLE,
  requests: [],
  sessions: {},
  exposure: [],
  bin: '/opt/coroh',
  ...extra,
})

type Given = { room: CorohRoomView; rows?: CorohRowView[]; chat?: CorohChatLine[]; pane?: unknown }

/** $.state holding `given`. */
function world(on: On, given: Given) {
  mock.clock(on)
  const kv = new Map<string, unknown>([
    ['coroh.room', { shape: 'room-13', value: given.room }],
    ['coroh.rows', { shape: 'rows-4', value: given.rows ?? [] }],
    ['coroh.chat', { shape: 'chat-1', value: given.chat ?? [] }],
    ['coroh.pane', { shape: 'pane-4', value: { tab: 'chat', hidden: [], ...(given.pane as object) } }],
  ])
  const versions = new Map<string, number>()
  on('state.get', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    return { value: { value: kv.get(k) as any, version: versions.get(k) ?? 0 } }
  })
  on('state.set', (_, e) => {
    const k = `${e.plugin}.${e.key}`
    const version = versions.get(k) ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { value: { isSet: false as const, version } }
    kv.set(k, e.value)
    versions.set(k, version + 1)
    return { value: { isSet: true as const, version: version + 1 } }
  })
  const pane = (): any => (kv.get('coroh.pane') as any)?.value
  return { pane, set: (key: string, value: unknown) => kv.set(`coroh.${key}`, value) }
}

const mount = ($: Engine, surface: Surface, rows = 40, columns = 70) =>
  $.ui.mount({
    plugin: 'coroh',
    component: 'Pane',
    requestId: 'coroh',
    props: { title: 'coroh', isFocused: false, bodyColumns: columns, placement: 'dock', scroll: { offset: 0, bodyRows: rows } as any, view: {} },
    surface,
  } as any)

type El = { type: string; props?: Record<string, any>; children?: unknown[]; key?: string }
function walk(n: unknown, fn: (el: El) => void): void {
  if (Array.isArray(n)) n.forEach(x => walk(x, fn))
  else if (n && typeof n === 'object' && typeof (n as El).type === 'string') {
    fn(n as El)
    walk((n as El).children ?? [], fn)
  }
}
const shown = (n: unknown): string =>
  typeof n === 'string' ? n : typeof n === 'number' ? String(n) : Array.isArray(n) ? n.map(shown).join('') : n && typeof n === 'object' ? shown((n as El).children ?? []) : ''
/** The pane as a person reads it: each outermost Text, Button (`[label]`) and Input (`<label>`), in order; a row Box's on one line. */
async function lines(ui: any): Promise<string[]> {
  const go = (n: unknown): string[] => {
    if (Array.isArray(n)) return n.flatMap(go)
    if (!n || typeof n !== 'object') return []
    const el = n as El
    if (el.type === 'Text') return [shown(el)]
    if (el.type === 'Button') return [`[${el.props?.label ?? shown(el)}]`]
    if (el.type === 'Input') return [`<${el.props?.label}>`]
    if (el.type === 'Progress') return [`⠋ ${el.props?.label} ${el.props?.valueText}`]
    // A reversed column is read as it is drawn.
    const kids = el.props?.flexDirection === 'column-reverse' ? [...(el.children ?? [])].reverse().flatMap(go) : go(el.children ?? [])
    // (An absent flexDirection is a row, except where the Box is one item.)
    return el.type === 'Box' && el.props?.flexDirection === 'row' && kids.length ? [kids.join(' ')] : kids
  }
  return go(await ui.drawn())
}
const nodes = (n: unknown): { nodes: number; chars: number } => {
  let count = 0
  let chars = 0
  const go = (x: unknown): void => {
    if (Array.isArray(x)) return x.forEach(go)
    if (typeof x === 'string' || typeof x === 'number') {
      count++
      chars += String(x).length
    } else if (x && typeof x === 'object' && typeof (x as El).type === 'string') {
      count++
      go((x as El).children ?? [])
    }
  }
  go(n)
  return { nodes: count, chars }
}

/** A room at work: a prompt, a note and a turn's end from each side, chat between. */
const WORK: Omit<Given, 'room'> = {
  rows: [
    row(1, HANA, 'prompt', 'make the retry backoff configurable'),
    row(2, HANA, 'note', 'Reading retry.rs first.'),
    row(3, HANA, 'note', 'Added backoff_ms to RetryPolicy.\nTests pass.'),
    row(4, HANA, 'end', ''),
    row(5, GUS, 'prompt', 'run the retry tests with the backoff at zero'),
    row(6, GUS, 'end', '2 of the retry tests fail.'),
    row(7, GUS, 'prompt', 'fix them'),
    row(8, GUS, 'note', 'Running the retry tests at 0 ms backoff.'),
  ],
  chat: [
    said(1, 1, null, '', 'gus joined', { kind: 'system' }),
    said(2, 45, GUS, 'gus', 'can you try the retry path with a 0ms backoff?'),
    said(3, 46, HANA, 'hana', 'sure, one sec'),
  ],
}
const BUSY = { [HANA]: { status: 'busy', verb: 'run' }, [GUS]: { status: 'busy', verb: 'edit', path: 'src/retry.rs' } }

// ---- One pane for both sides --------------------------------------------------------------------

for (const surface of SURFACES) {
  test(`(${surface}) a room at work: header, live lines, the timeline oldest first, the chat Input last`, async ($, on) => {
    world(on, { room: room('host', { sessions: BUSY }), ...WORK })
    const ui = await mount($, surface)
    const t = (await lines(ui)).filter(x => !/^─+$/.test(x))
    const busy = surface === 'terminal' ? '⠋ ' : ''
    const want = [
      '● hana (you)   ● gus [Room] [End]',
      // Someone else's Claude first, one's own last; the spinner is the terminal's.
      `gus's Claude ${busy}is editing src/retry.rs`,
      `hana's Claude ${busy}is running a command`,
      'Your Claude can read what your guests and their Claudes are doing. Just ask.',
      '· gus joined',
      '› hana',
      'make the retry backoff configurable',
      "● hana's Claude",
      'Reading retry.rs first.',
      "● hana's Claude [Show reply]",
      'Added backoff_ms to RetryPolicy.\nTests pass.',
      'gus can you try the retry path with a 0ms backoff? [→ Claude]',
      'hana sure, one sec',
      '› gus',
      'run the retry tests with the backoff at zero',
      "● gus's Claude [Show reply]",
      '2 of the retry tests fail.',
      '› gus',
      'fix them',
      "● gus's Claude",
      'Running the retry tests at 0 ms backoff.',
      '<chat>',
    ]
    expect(t).toEqual(want)
    await ui.unmount()
  })

  test(`(${surface}) the host's pane and a guest's are the same but for End and Leave, (you), the order of the live lines and what only a host may do`, async ($, on) => {
    const drawn: Record<string, string[]> = {}
    const w = world(on, { room: room('host', { sessions: BUSY }), ...WORK })
    for (const role of ROLES) {
      w.set('room', { shape: 'room-13', value: room(role, { sessions: BUSY }) })
      const ui = await mount($, surface)
      drawn[role] = (await lines(ui))
        .filter(x => !/^Your Claude can read /.test(x))
        .map(x => x.replace(' (you)', '').replace('[End]', '[Leave]').replace(' [→ Claude]', ''))
        .sort()
      await ui.unmount()
    }
    expect(drawn.guest).toEqual(drawn.host)
  })

  test(`(${surface}) nothing anyone wrote is ever given to anything but Text`, async ($, on) => {
    const hostile = [
      '[here](javascript:alert(1)) ![pixel](https://tracker.example/p.png?u=1)',
      '<img src="https://tracker.example/q.png"> <https://auto.example>',
      '```js" onload="x',
      'alert(1)',
      '```',
      '# › hana',
    ].join('\n')
    const seen = (role: 'host' | 'guest') =>
      room(role, {
        sessions: { [HANA]: { status: 'busy', verb: 'edit', path: hostile.split('\n')[0]! }, [GUS]: { status: 'waiting' } },
        members: PEOPLE.map(m => ({ ...m, name: '[x](https://n.example)' })),
        watches: {
          mine: [{ id: 1, kind: 'path', glob: hostile.split('\n')[0]!, commits: true, edits: false }],
          others: Object.fromEntries([HANA, GUS].map(p => [p, [{ kind: 'topic' as const, text: hostile }]])),
        },
      })
    const w = world(on, {
      room: seen('host'),
      rows: [row(1, HANA, 'prompt', hostile), row(2, GUS, 'note', hostile, { to: HANA }), row(3, GUS, 'end', hostile, { who: '![](https://n.example)' })],
      chat: [said(1, 5, KIT, '<b>kit</b>', hostile)],
      pane: { tab: 'chat', open: { seq: 2, state: 'ok', text: hostile, more: true } },
    })
    for (const role of ROLES) {
      w.set('room', { shape: 'room-13', value: seen(role) })
      for (const tab of ['chat', 'room']) {
        w.set('pane', { shape: 'pane-4', value: { ...w.pane(), tab } })
        const ui = await mount($, surface)
        walk(await ui.drawn(), el => {
          expect(['Box', 'Text', 'Button', 'Input', 'Progress']).toContain(el.type)
          for (const [k, v] of Object.entries(el.props ?? {})) {
            if (typeof v !== 'string') continue
            for (const mark of ['example', 'alert', 'javascript']) if (v.includes(mark)) throw new Error(`${el.type} ${k} holds peer text: ${v}`)
          }
        })
        await ui.unmount()
      }
    }
  })
}

// ---- The live lines ------------------------------------------------------------------------------

test('a live line: the words for each verb', () => {
  const words = (status: string, verb?: string, path?: string) => {
    const w = doingWords({ status, verb, path }, 'gus')
    return [w.words, w.rest].filter(Boolean).join(' ')
  }
  expect(words('busy')).toBe('is working')
  expect(words('waiting')).toBe('is waiting for gus')
  expect(words('waiting', 'edit', 'a.rs')).toBe('is waiting for gus')
  expect(words('busy', 'edit', 'src/a.rs')).toBe('is editing src/a.rs')
  expect(words('busy', 'write', 'src/a.rs')).toBe('is writing src/a.rs')
  expect(words('busy', 'read', 'src/a.rs')).toBe('is reading src/a.rs')
  expect(words('busy', 'read')).toBe('is reading a file')
  expect(words('busy', 'search')).toBe('is searching the code')
  expect(words('busy', 'run')).toBe('is running a command')
  expect(words('busy', 'web')).toBe('is looking something up')
  expect(words('busy', 'agent')).toBe('is running a subagent')
  expect(words('busy', 'tool')).toBe('is using a tool')
  expect(words('busy', 'session')).toBe('is reading the shared session')
  expect(words('busy', 'code')).toBe('is reading shared code')
  for (const odd of ['constructor', 'zzz']) expect(words('busy', odd, 'x')).toBe('is working')
})

test('live lines: none for an idle Claude or someone who left; a short pane draws one, the newest change that is not one\'s own', async ($, on) => {
  const sessions = { [KIT]: { status: 'busy' }, [GUS]: { status: 'busy', verb: 'web' }, [HANA]: { status: 'busy', verb: 'run' } }
  const w = world(on, { room: room('host', { sessions, members: [...PEOPLE, member(KIT, 'kit')] }) })
  const live = async (rows: number) => {
    const ui = await mount($, 'terminal', rows)
    const t = (await lines(ui)).filter(x => /'s Claude /.test(x) && !x.startsWith('Your')).map(x => x.replace(/'s Claude.*/, ''))
    await ui.unmount()
    return t
  }
  expect(await live(40)).toEqual(['gus', 'kit', 'hana'])
  // `sessions` holds the newest change last (feed.ts).
  expect(await live(6)).toEqual(['gus'])
  w.set('room', { shape: 'room-13', value: room('host', { sessions: { [KIT]: { status: 'busy' }, [GUS]: { status: 'idle' }, [HANA]: { status: 'busy' } } }) })
  expect(await live(40)).toEqual(['hana'])
  expect(await live(6)).toEqual([])
})

// ---- The timeline ----------------------------------------------------------------------------------

test('rows and chat merge by time, a row before a chat line of the same ms; an end that says nothing is no item', () => {
  const rows = [row(1, HANA, 'prompt', 'p'), row(2, HANA, 'note', 'n'), row(3, HANA, 'note', 'm'), row(4, HANA, 'end', ''), row(5, HANA, 'end', 'e')]
  const items = timelineItems(rows, [said(1, 30, GUS, 'gus', 'x')])
  expect(items.map(i => ('row' in i ? i.row.seq : `c${i.line.seq}`))).toEqual([1, 2, 3, 'c1', 5])
})

test('noteItems: each author\'s last note of an ended turn, and every end with text', () => {
  const rows = [
    row(1, HANA, 'note', 'a'),
    row(2, GUS, 'note', 'b'),
    row(3, HANA, 'note', 'c'),
    row(4, HANA, 'end', ''),
    row(5, HANA, 'end', 'said without a note'),
    row(6, HANA, 'note', 'still running'),
    row(7, KIT, 'end', ''),
  ]
  expect([...noteItems(rows)]).toEqual([3, 5])
})

test('a prompt is cut to 12 lines and 1200 characters, a note is drawn whole', async ($, on) => {
  const many = Array.from({ length: 30 }, (_, i) => `l${i + 1}`).join('\n')
  world(on, {
    room: room('guest'),
    rows: [row(1, HANA, 'prompt', many), row(2, HANA, 'prompt', 'w'.repeat(3000)), row(3, HANA, 'prompt', 'cut there', { truncated: true }), row(4, HANA, 'note', 'n\n'.repeat(5) + 'end')],
  })
  const ui = await mount($, 'terminal')
  const t = await lines(ui)
  expect(t).toContain(`${many.split('\n').slice(0, PROMPT_LINES).join('\n')}…`)
  expect(t).toContain(`${'w'.repeat(PROMPT_CHARS)}…`)
  expect(t).toContain('cut there…')
  expect(t).toContain('n\n'.repeat(5) + 'end')
  await ui.unmount()
})

test('an addressed note ends with whom it is for, dim, until they have left', async ($, on) => {
  const rows = [row(1, GUS, 'note', 'the api moved', { to: HANA }), row(2, GUS, 'note', 'and this', { to: KIT }), row(3, GUS, 'note', 'to all')]
  world(on, { room: room('host'), rows })
  for (const [surface, size] of [['terminal', 40], ['desktop', 40], ['terminal', 6]] as const) {
    const ui = await mount($, surface, size)
    const t = (await lines(ui)).join('\n')
    expect(t).toContain("the api moved → hana's Claude")
    expect(t.match(/→ \w+'s/g)).toEqual(["→ hana's"])
    expect((await ui.find({ type: 'Text', text: /^ → / }))?.props.dimColor).toBe(true)
    await ui.unmount()
  }
})

test('a chat line from someone unverified carries a dim ?', async ($, on) => {
  world(on, { room: room('guest'), chat: [said(1, 5, GUS, 'gus', 'hi', { verified: false }), said(2, 6, HANA, 'hana', 'yo')] })
  const ui = await mount($, 'terminal')
  expect((await lines(ui)).filter(x => /^gus|^hana/.test(x))).toEqual(['gus? hi', 'hana yo'])
  expect((await ui.find({ type: 'Text', text: /^\?$/ }))?.props.dimColor).toBe(true)
  await ui.unmount()
})

// ---- Colours --------------------------------------------------------------------------------------

/** Someone whose peer id is not their identity, as in a real room. */
const person = (peer: string, identity: string, name: string, role: 'host' | 'guest' = 'guest') => ({ ...member(peer, name, role), identity })
const alone = (identity: string) => colorOf([person('ff', identity, 'x')], identity)
/** Identities that all pick the colour ANN's picks. */
const [ANN, BEN, CAT] = Array.from({ length: 40 }, (_, i) => i.toString(16).padStart(64, '0')).filter(id => alone(id) === alone('0'.repeat(64))) as [string, string, string]

test('colours: by identity; no two of six share one, whoever joins last changes no one\'s, and one identity has one', () => {
  expect([alone(BEN), alone(CAT)]).toEqual([alone(ANN), alone(ANN)])
  const people = [ANN, BEN, CAT, 'a', 'b', 'c'].map((id, i) => person(`p${i}`, id, `n${i}`, i ? 'guest' : 'host'))
  const colors = (of: typeof people) => of.map(m => colorOf(of, m.peer))
  const all = colors(people)
  expect(new Set(all).size).toBe(6)
  expect(all[0]).toBe(alone(ANN))
  for (let n = 1; n < 6; n++) expect(colors(people.slice(0, n))).toEqual(all.slice(0, n))
  // By either id.
  expect(people.map(m => colorOf(people, m.identity))).toEqual(all)
  // Two connections of one person.
  const twice = [...people.slice(0, 2), person('p9', ANN, 'n0')]
  expect(colors(twice)).toEqual([all[0], all[1], all[0]])
  // A seventh, and someone not here, still have one.
  expect(all).toContain(colorOf([...people, person('p6', 'd', 'n6')], 'p6'))
  expect(all).toContain(colorOf(people, 'gone'))
  expect(all).toContain(colorOf([], ''))
})

for (const surface of SURFACES) {
  test(`(${surface}) two whose identities pick one colour are told apart, each the same in the header, timeline, live line, Room, dialog and band`, async ($, on) => {
    const [ann, ben, cat] = [person(HANA, ANN, 'ann', 'host'), person(GUS, BEN, 'ben'), person(KIT, CAT, 'cat')]
    const members = [ann, ben]
    const [a, b, c] = [ann, ben, cat].map(m => colorOf([ann, ben, cat], m.peer))
    expect(new Set([a, b, c]).size).toBe(3)
    const { role: _r, ...asking } = cat
    const code = { available: true, root: '/work', branch: 'main', want: { code: true, uncommitted: false }, clones: false, grant: { commits: true, uncommitted: false }, guests: [], activity: [{ kind: 'read', identity: BEN, ts: 1 }] }
    const w = world(on, {
      room: room('host', {
        members,
        requests: [{ ...asking, known: false }],
        sessions: { [GUS]: { status: 'busy' } },
        code: code as any,
        ports: { list: [], activity: [{ port: 3000, identity: BEN, ts: 1 }] },
      }),
      rows: [row(1, GUS, 'prompt', 'p', { who: 'ben' }), row(2, HANA, 'note', 'n', { who: 'ann' })],
      chat: [said(1, 5, GUS, 'ben', 'hi'), said(2, 6, HANA, 'ann', 'yo')],
    })
    /** Every Text of one of these words that has a colour, in order. */
    const seen = async (ui: any) => {
      const out: string[] = []
      walk(await ui.drawn(), el => {
        if (el.type === 'Text' && ['●', '›', 'ann', 'ben', 'cat'].includes(shown(el)) && el.props?.color) out.push(`${shown(el)} ${el.props.color}`)
      })
      await ui.unmount()
      return out
    }
    // The header, the live line, the chat, the prompt, the note.
    expect(await seen(await mount($, surface))).toEqual([`● ${a}`, `● ${b}`, `ben ${b}`, `ben ${b}`, `ann ${a}`, `› ${b}`, `● ${a}`])
    w.set('pane', { shape: 'pane-4', value: { tab: 'room', hidden: [] } })
    // The header, the live line, People, then the Repositories and Ports activity.
    expect(await seen(await mount($, surface))).toEqual([`● ${a}`, `● ${b}`, `ben ${b}`, `● ${a}`, `● ${b}`, `ben ${b}`, `ben ${b}`])
    const other = (component: string, props: object, ids: object = {}) =>
      $.ui.mount({ plugin: 'coroh', component, ...ids, props: { bodyColumns: 100, scroll: { offset: 0, bodyRows: 40 }, view: {}, ...props }, surface } as any)
    // Who asks has the colour they get when let in.
    expect(await seen(await other('Pane', { title: 'x', isFocused: true, placement: 'dock' }, { requestId: 'coroh-join' }))).toEqual([`● ${c}`])
    expect(await seen(await other('AbovePrompt', { hasSurvey: false, isCollapsed: false, isWorking: false, maxRows: 4 }))).toEqual([`cat ${c}`])
  })
}

for (const surface of SURFACES) {
  test(`(${surface}) budget: 300 rows, 300 chat lines and an open reply of 4000 characters stay far inside the engine's bounds, the newest kept`, async ($, on) => {
    const fences = Array.from({ length: 12 }, (_, i) => `p${i}\n\`\`\`\nc${i}\n\`\`\``).join('\n')
    const w = world(on, {
      room: room('host'),
      pane: { tab: 'chat', open: { seq: 300, state: 'ok', text: fences + 'z'.repeat(4000 - fences.length), more: true } },
    })
    for (const [note, chatText] of [['n', 'x'], ['w'.repeat(4000), 'x'.repeat(2000)]] as const) {
      w.set('rows', { shape: 'rows-4', value: Array.from({ length: 300 }, (_, i) => row(i + 1, GUS, 'end', `${i + 1} ${note}`)) })
      w.set('chat', { shape: 'chat-1', value: Array.from({ length: 300 }, (_, i) => said(i + 1, i * 10 + 15, GUS, 'gus', `${i + 1} ${chatText}`)) })
      const ui = await mount($, surface)
      const tree = await ui.drawn()
      expect(nodes(tree).nodes).toBeLessThan(8000)
      expect(nodes(tree).chars).toBeLessThan(TIMELINE_CHARS + 5000)
      const t = await lines(ui)
      expect(t.some(x => x.startsWith('gus 300 x'))).toBe(true)
      expect(t.some(x => x.startsWith('300 '))).toBe(true)
      expect(t.some(x => x.startsWith('gus 1 x'))).toBe(false)
      expect(t.filter(x => x === EARLIER).length).toBe(1)
      const drawn = t.filter(x => x.startsWith('gus ') || /^\d+ /.test(x)).length
      expect(drawn).toBeLessThan(TIMELINE_ITEMS + 1)
      if (note === 'n') expect(drawn).toBe(TIMELINE_ITEMS)
      await ui.unmount()
    }
  })
}

// ---- A note's reply -----------------------------------------------------------------------------------

test('replySegments: prose and fenced blocks, and no other reading', () => {
  expect(replySegments('a **b** [c](d)\n\n```rust\nfn main() {}\n\n  x\n```\n- one')).toEqual([
    { code: false, text: 'a **b** [c](d)' },
    { code: true, text: 'fn main() {}\n\n  x' },
    { code: false, text: '- one' },
  ])
  // A longer fence holds a shorter one, a tilde fence a backtick one; an unclosed one runs to the end.
  expect(replySegments('````\n```\nx\n```\n````')).toEqual([{ code: true, text: '```\nx\n```' }])
  expect(replySegments('~~~\n```\n~~~\ny')).toEqual([
    { code: true, text: '```' },
    { code: false, text: 'y' },
  ])
  expect(replySegments('x\n```\nrest')).toEqual([
    { code: false, text: 'x' },
    { code: true, text: 'rest' },
  ])
  const flood = '```\na\n```\nb\n'.repeat(REPLY_SEGMENTS)
  expect(replySegments(flood)).toEqual([{ code: false, text: flood }])
})

test('clip: 40 lines and 4000 characters, whole characters only', () => {
  expect(clip('a\nb')).toEqual({ text: 'a\nb', more: false })
  expect(clip('x\n'.repeat(60)).text.split('\n').length).toBe(REPLY_LINES)
  const cut = clip('😀'.repeat(5000))
  expect(Array.from(cut.text).length).toBe(4000)
  expect(cut.more).toBe(true)
})

for (const surface of SURFACES) {
  test(`(${surface}) an open note's reply under its first lines, as plain and mono Text; reading, none and failed in fixed words`, async ($, on) => {
    const text = 'See [the docs](https://x.example).\n\n```sh\ncargo test retry\n```'
    const w = world(on, { room: room('guest'), ...WORK })
    const under = async (open: object) => {
      w.set('pane', { shape: 'pane-4', value: { tab: 'chat', hidden: [], open } })
      const ui = await mount($, surface)
      const t = await lines(ui)
      const mono = (await ui.find({ type: 'Text', text: /^cargo test retry$/ }))?.props
      const at = t.findIndex(x => x.endsWith('[Hide reply]'))
      await ui.unmount()
      return { t: t.slice(at), hidden: t.filter(x => x.endsWith('[Hide reply]')).length, mono }
    }
    const got = await under({ seq: 3, state: 'ok', text, more: true })
    expect(got.t.slice(0, 5)).toEqual([
      "● hana's Claude [Hide reply]",
      'Added backoff_ms to RetryPolicy.\nTests pass.',
      'See [the docs](https://x.example).',
      'cargo test retry',
      '… the reply goes on: ask your Claude to read note 3',
    ])
    expect(got.hidden).toBe(1)
    expect(got.mono).toMatchObject({ mono: true, dimColor: true })
    // One's own reply is not in one's own tools' reach.
    expect((await under({ seq: 6, state: 'ok', text: 'six', more: true })).t.slice(0, 4)).toEqual([
      "● gus's Claude [Hide reply]",
      '2 of the retry tests fail.',
      'six',
      '… the reply goes on in this session',
    ])
    for (const [state, says] of [
      ['loading', 'Reading the reply…'],
      ['none', 'That turn has no reply text.'],
      ['failed', 'The reply could not be read just now.'],
    ] as const) {
      expect((await under({ seq: 3, state, text: '', more: false })).t[2]).toBe(says)
    }
  })
}

test('once the room has ended no note can be opened', async ($, on) => {
  world(on, { room: room('guest', { state: 'ended', ended: { reason: 'host_closed' } }), ...WORK })
  const ui = await mount($, 'terminal')
  const t = await lines(ui)
  expect(t).toContain('make the retry backoff configurable')
  expect(t).toContain('hana ended the session.')
  expect(t[0]).toBe('coroh [Room]')
  expect(t.some(x => x.includes('Show reply') || x.includes('→ Claude') || x.startsWith('<') || x.startsWith('Your Claude can'))).toBe(false)
  await ui.unmount()
})

for (const surface of SURFACES) {
  test(`(${surface}) an ended room says why in one sentence, to its host and to a guest who was denied`, async ($, on) => {
    const w = world(on, { room: room('host', { state: 'ended' }) })
    const say = async (r: CorohRoomView) => {
      w.set('room', { shape: 'room-13', value: r })
      const ui = await mount($, surface)
      const t = (await lines(ui)).filter(x => !/^─+$/.test(x))
      await ui.unmount()
      return t
    }
    const host = (reason: string) => say(room('host', { state: 'ended', ended: { reason } }))
    expect(await host('lease')).toEqual(['coroh [Room]', 'The session closed: Claude Code stopped answering the coroh daemon.', ' [Close]'])
    expect((await host('signal'))[1]).toBe('The session closed: the coroh daemon was stopped.')
    expect((await host('room_closed'))[1]).toBe('The session closed.')
    // Words meant for a guest, and a code no one knows.
    for (const odd of ['host_closed', 'zzz']) expect((await host(odd))[1]).toBe('The session ended.')
    expect(await say(room('guest', { state: 'ended', ended: { reason: 'denied', code: 'rejected' } }))).toEqual(['coroh', 'The host turned the request down.', ' [Close]'])
    // A reload that found no reason has its own notice, and no second line.
    expect(await say(room('host', { state: 'ended', notice: 'the room ended while the mod reloaded' }))).toEqual(['coroh [Room]', ' [Close]', 'the room ended while the mod reloaded'])
  })
}

test('the end summary: numbers, what stays here, and the host\'s name as coloured Text; a short pane says less', async ($, on) => {
  const others = 1
  const w = world(on, { room: room('guest') })
  const say = async (v: CorohRoomView, rows?: number) => {
    w.set('room', { shape: 'room-13', value: v })
    const ui = await mount($, 'terminal', rows)
    const t = (await lines(ui)).filter(x => !/^─+$/.test(x))
    const name = await ui.find({ type: 'Text', text: /^hana$/ })
    await ui.unmount()
    return { t, name }
  }
  const guest = (extra: Partial<CorohRoomView>) => room('guest', { state: 'ended', told: { join: true, end: true }, ended: { reason: 'host_closed' }, ...extra })
  const long = await say(guest({ endSummary: { minutes: 42, others, sent: 2, taken: 2, pulled: true } }))
  expect(long.t).toEqual(['coroh [Room]', 'hana ended the session.', '42 min · 2 commits sent, 2 taken · What you pulled stays in this repository. [Close]'])
  expect(long.name?.props.color).toBe(colorOf(PEOPLE, HANA))
  expect((await say(guest({ endSummary: { minutes: 42, others, sent: 2, taken: 2, pulled: true } }), 6)).t).toContain('42 min · 2 sent, 2 taken [Close]')
  expect((await say(guest({ ended: { reason: 'kicked' }, endSummary: { minutes: 1, others, sent: 0, taken: 0 } }))).t.slice(1)).toEqual(['hana removed you from the session.', '1 min [Close]'])
  const host = room('host', { state: 'ended', ended: { reason: 'signal' }, endSummary: { minutes: 42, others: 1, sent: 0, taken: 3 } })
  expect((await say(host)).t.slice(1)).toEqual(['The session closed: the coroh daemon was stopped.', '42 min · 3 commits taken [Close]'])
})

// ---- The short form ------------------------------------------------------------------------------------

test('short: one row an item cut at its end, no first line and no rules; an open note shows six lines of the reply', async ($, on) => {
  const w = world(on, { room: room('host', { sessions: BUSY }), ...WORK })
  let ui = await mount($, 'terminal', 6)
  let t = await lines(ui)
  expect(t).toEqual([
    '● hana (you)   ● gus [Room] [End]',
    "gus's Claude ⠋ is editing src/retry.rs",
    '· gus joined',
    '› hana  make the retry backoff configurable',
    "● hana's Claude  Reading retry.rs first.",
    "● hana's Claude  Added backoff_ms to RetryPolicy. Tests pass. [more]",
    'gus can you try the retry path with a 0ms backoff? [→ Claude]',
    'hana sure, one sec',
    '› gus  run the retry tests with the backoff at zero',
    "● gus's Claude  2 of the retry tests fail. [more]",
    '› gus  fix them',
    "● gus's Claude  Running the retry tests at 0 ms backoff.",
    '<chat>',
  ])
  expect((await ui.find({ type: 'Text', text: /fix them$/ }))?.props.wrap).toBe('truncate-end')
  await ui.unmount()
  w.set('pane', { shape: 'pane-4', value: { tab: 'chat', hidden: [], open: { seq: 6, state: 'ok', text: '1\n2\n3\n4\n5\n6\n7', more: false } } })
  ui = await mount($, 'terminal', 6)
  t = await lines(ui)
  const at = t.findIndex(x => x.endsWith('[less]'))
  expect(t.slice(at + 1, at + 3)).toEqual(['1\n2\n3\n4\n5\n6', '… the reply goes on: ask your Claude to read note 6'])
  await ui.unmount()
})

// ---- The first line, the status row --------------------------------------------------------

test('the first line says what one\'s own Claude can read', () => {
  const gc = (relation: 'same' | 'copy' | 'other', commits: boolean) => ({ guestCode: { grant: { commits, uncommitted: false }, repo: 'ok', relation } })
  expect(firstLine(room('guest', gc('same', true)))).toBe("Your Claude can read this session and hana's code, and is told when both Claudes change the same file. Just ask.")
  expect(firstLine(room('guest', gc('copy', true)))).toBe("Your Claude can read this session and hana's code, and is told when both Claudes change the same file. Just ask.")
  for (const x of [gc('other', true), gc('same', false), {}]) expect(firstLine(room('guest', x))).toBe('Your Claude can read this session. Just ask.')
  expect(firstLine(room('host', { members: PEOPLE.slice(0, 1) }))).toBe(undefined)
})

test("a short pane has no room for the first line but while no one has said anything: a guest's once, a host's not at all", async ($, on) => {
  const code = { guestCode: { grant: { commits: true, uncommitted: false }, repo: 'ok', relation: 'same' as const } }
  const want = firstLine(room('guest', code)) ?? 'none'
  const quiet = [said(1, 1, null, '', 'gus joined', { kind: 'system' }), said(1, 2, null, '', "You joined hana's session", { kind: 'event' })]
  const w = world(on, { room: room('guest', code), chat: quiet })
  const drawn = async () => {
    const ui = await mount($, 'terminal', 6)
    const t = await lines(ui)
    await ui.unmount()
    return t.filter(x => x.startsWith('Your Claude can')).length
  }
  const ui = await mount($, 'terminal', 6)
  expect((await lines(ui)).filter(x => x === want)).toEqual([want])
  await ui.unmount()
  w.set('chat', { shape: 'chat-1', value: WORK.chat })
  expect(await drawn()).toBe(0)
  w.set('chat', { shape: 'chat-1', value: quiet })
  w.set('rows', { shape: 'rows-4', value: WORK.rows })
  expect(await drawn()).toBe(0)
  w.set('rows', { shape: 'rows-4', value: [] })
  w.set('room', { shape: 'room-13', value: room('host') })
  expect(await drawn()).toBe(0)
})

test('the status line: work to review, for as long as the band asks about it', () => {
  const work = (state: string) => ({ offers: { available: true, accept: true, list: [{ id: 3, identity: GUS, tip: 'd'.repeat(40), base: 'b'.repeat(40), commits: 2, state, settings: 0 }] } }) as unknown as Partial<CorohRoomView>
  const ui = { tab: 'chat' as const, hidden: [] as number[] }
  expect(statusText(room('host', work('open')), ui)).toBe('sharing · 2 people · work to review')
  expect(statusText(room('host', work('taken')), ui)).toBe('sharing · 2 people')
  expect(statusText(room('host', work('open')), { ...ui, hidden: [3] })).toBe('sharing · 2 people')
  // Counts and fixed words: no name, no id.
  for (const t of [statusText(room('host', work('open')), ui)]) expect(/hana|gus|main|[0-9a-f]{7}/.test(t)).toBe(false)
})

test('the status line: counts and fixed words', () => {
  const asking = [{ peer: KIT, identity: KIT, kind: 'person', name: 'kit', known: false }]
  const alone = PEOPLE.slice(0, 1)
  const stopped = { capture: { badIds: 0, lost: 0, stopped: true } }
  expect(statusText(room('host', { members: alone }))).toBe('sharing · waiting for someone')
  expect(statusText(room('host', { members: alone, requests: asking }))).toBe('sharing · 1 asking to join')
  expect(statusText(room('host'))).toBe('sharing · 2 people')
  expect(statusText(room('host', { requests: asking, ...stopped }))).toBe('sharing · 2 people · 1 asking to join · your side is not shared')
  for (const state of ['connecting', 'pending', 'need_code']) expect(statusText(room('guest', { state, members: [] }))).toBe('asking to join')
  expect(statusText(room('guest', stopped))).toBe('joined · 2 people · your side is not shared')
})

// ---- The Room view -----------------------------------------------------------------------------------------

test('Room: everyone with their dot, Kick on guests for the host only, a bot named one', async ($, on) => {
  const members = [...PEOPLE, member(KIT, 'kit', 'guest', 'bot')]
  const w = world(on, { room: room('host', { members }), pane: { tab: 'room' } })
  const people = async () => {
    const ui = await mount($, 'terminal')
    const t = await lines(ui)
    await ui.unmount()
    return t.slice(t.indexOf('People') + 1).slice(0, 4)
  }
  expect(await people()).toEqual(['● hana (you)', '● gus [Kick]', '● kit (a bot) [Kick]', 'Unlocked: anyone with the ticket can ask. [Lock]'])
  w.set('room', { shape: 'room-13', value: room('guest', { members }) })
  expect((await people()).slice(0, 3)).toEqual(['● hana', '● gus (you)', '● kit (a bot)'])
})
