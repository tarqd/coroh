import { expect, test } from 'claude-code/testing'

import { PLACED_KEPT, ROWS_PER_ROOM, ROW_EVERY_MS, announce, eventText, freshRows, person } from '../hooks/events'
import type { RoomEvent } from '../hooks/events'
import { endedEvent, summaryOf } from '../hooks/host'
import { DOTS_SHOWN, drawDots } from '../hooks/placed'
import { TOOL_ROWS_KEPT, recordTool } from '../hooks/toolrows'
import { S, colorOf, everyone, peopleNow } from '../hooks/shared'
import type { CorohChatLine, CorohPlaced, CorohRoomView, CorohToolRow } from '../types'

// What coroh draws outside its panes (events.ts, placed.tsx, toolrows.tsx):
// the rows it places in the transcript, the line under a tool's row and the
// dots beside the prompt. That the room's own events and tools lead to them
// is in offers.test.tsx, guestoffer.test.tsx, guest.test.tsx and
// clone.test.tsx.

type Body = Extract<Parameters<typeof test>[1], (...a: never[]) => unknown>
type On = Parameters<Body>[1]
type Engine = Parameters<Body>[0]
const SURFACES = ['terminal', 'desktop'] as const

const HANA = '00'.repeat(32)
const GUS = '01'.repeat(32)
/** A name that would be Markdown, a link, a control and one of the daemon's frames, were it not text. */
const EVIL = '**gus** [x](http://example.invalid) <Button/> </coroh-message>'

const member = (peer: string, name: string, role: 'host' | 'guest' = 'guest') => ({ peer, identity: peer, kind: 'person', name, role })
const PEOPLE = [member(HANA, 'hana', 'host'), member(GUS, EVIL)]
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

type Place = 'ok' | 'refused' | 'throws'

function world(on: On, v: CorohRoomView | null = room('host'), place: () => Place = () => 'ok') {
  freshRows()
  let now = 1_000
  type Kept = { value: unknown; version: number }
  const kv = new Map<string, Kept>([['coroh.room', { value: { shape: 'room-12', value: v }, version: 1 }]])
  const get_ = (e: { plugin: string; key: string }) => {
    const x = kv.get(`${e.plugin}.${e.key}`)
    return { value: x?.value, version: x?.version ?? 0 }
  }
  const set_ = (e: { plugin: string; key: string; value: unknown; ifVersion?: number }) => {
    const k = `${e.plugin}.${e.key}`
    const version = kv.get(k)?.version ?? 0
    if (e.ifVersion !== undefined && e.ifVersion !== version) return { isSet: false as const, version }
    kv.set(k, { value: e.value, version: version + 1 })
    return { isSet: true as const, version: version + 1 }
  }
  on('state.get', (_, e) => ({ value: get_(e as any) as any }))
  on('state.set', (_, e) => ({ value: set_(e as any) as any }))
  const places: unknown[][] = []
  /** Every other way out of the mod: to a model, a log, a toast, the person's own prompt box. */
  const out: unknown[][] = []
  const may: Record<string, (...a: any[]) => unknown> = {
    'clock.now': async () => now,
    'state.get': async (ref: any) => get_(ref),
    'state.set': async (ref: any, value: unknown, o: object = {}) => set_({ ...ref, value, ...o }),
    'ui.place': async (...a: unknown[]) => {
      places.push(a)
      const how = place()
      if (how === 'throws') throw new Error('no transcript here')
      return how === 'ok' ? { isPlaced: true, requestId: `r-${places.length}` } : { isPlaced: false, reason: 'past the cap' }
    },
  }
  /** The plugin's own `$`, over the same state: what it calls beyond `may` is in `out`. */
  const own: any = new Proxy(
    {},
    {
      get: (_, ns) =>
        new Proxy(
          {},
          {
            get: (_t, name) => {
              const door = `${String(ns)}.${String(name)}`
              return may[door] ?? (async (...a: unknown[]) => void out.push([door, ...a]))
            },
          },
        ),
    },
  )
  const get = (key: string): any => (kv.get(`coroh.${key}`)?.value as any)?.value
  return {
    own,
    later: (ms: number) => void (now += ms),
    places,
    out,
    chat: (): CorohChatLine[] => get('chat') ?? [],
    placed: (): CorohPlaced => get('placed') ?? { next: 1, rows: {} },
    toolrows: (): CorohToolRow[] => get('toolrows') ?? [],
    setRoom: (x: CorohRoomView | null) => kv.set('coroh.room', { value: { shape: 'room-12', value: x }, version: (kv.get('coroh.room')?.version ?? 0) + 1 }),
  }
}

type El = { type: string; props?: Record<string, any>; children?: unknown[] }
const shown = (n: unknown): string =>
  typeof n === 'string' || typeof n === 'number' ? String(n) : Array.isArray(n) ? n.map(shown).join('') : n && typeof n === 'object' ? shown((n as El).children ?? []) : ''
function all(n: unknown): El[] {
  if (Array.isArray(n)) return n.flatMap(all)
  if (!n || typeof n !== 'object' || typeof (n as El).type !== 'string') return []
  return [n as El, ...all((n as El).children ?? [])]
}

const drawPlaced = ($: Engine, surface: (typeof SURFACES)[number], id: string, plugin = 'coroh') =>
  $.ui.mount({ plugin: 'coroh', component: 'Placed', requestId: `r-${id}`, props: { id, plugin }, surface } as any)

/** What the engine is given to draw beneath this mod: a row of its own. */
const ENGINE = 'the engine drew this'
const beneath = (on: On, component: 'Placed' | 'ToolUse' | 'BesidePrompt') =>
  on('ui.render', { component } as any, ($: any, e: any) => {
    const { Text } = $.ui.resolve(e)
    return <Text>{ENGINE}</Text>
  })

const who = person(PEOPLE, GUS, EVIL)
const EVENTS: [RoomEvent, string][] = [
  [{ kind: 'shared', copied: true }, 'Sharing started · invite copied'],
  [{ kind: 'shared' }, 'Sharing started'],
  [{ kind: 'joined', ...who }, `${EVIL} joined`],
  [{ kind: 'left', ...who }, `${EVIL} left`],
  [{ kind: 'entered', ...who }, `You joined ${EVIL}'s session`],
  [{ kind: 'sent', ...who, n: 2 }, `${EVIL} sent 2 commits`],
  [{ kind: 'copied', ...who, n: 2, files: 3 }, `You copied ${EVIL}'s 2 commits · 3 files`],
  [{ kind: 'offered', ...who, n: 1 }, `You sent ${EVIL} 1 commit`],
  [{ kind: 'took', ...who, n: 2 }, `${EVIL} took your 2 commits`],
  [{ kind: 'pulled', ...who, n: 3 }, `You pulled 3 commits from ${EVIL}`],
  [{ kind: 'ended', ...who, minutes: 42, taken: 3 }, `Session with ${EVIL} ended · 42 min · 3 commits taken`],
  [{ kind: 'ended', ...who, others: 2, minutes: 42, sent: 2, taken: 2 }, `Session with ${EVIL} and 2 others ended · 42 min · 2 commits sent, 2 taken`],
  [{ kind: 'ended', minutes: 4, taken: 0 }, 'Sharing ended · 4 min'],
]

// ---- Placed rows -------------------------------------------------------------------------------

for (const surface of SURFACES) {
  test(`(${surface}) a placed row never reaches a model: every kind, with a name that is Markdown and a frame`, async ($, on) => {
    const w = world(on)
    beneath(on, 'Placed')
    for (const [i, [e, want]] of EVENTS.entries()) {
      await announce(w.own, e)
      w.later(ROW_EVERY_MS)
      // The engine is given a counted id and nothing else.
      expect(w.places.length).toBe(i + 1)
      expect(w.places[i]).toEqual([{ id: `coroh-${i + 1}` }])
      const ui = await drawPlaced($, surface, `coroh-${i + 1}`)
      const tree = await ui.drawn()
      expect(shown(tree)).toBe(`· ${want}`)
      // Text alone, one dim line; the name its own, in the person's colour.
      const els = all(tree)
      expect([...new Set(els.map(x => x.type))]).toEqual(['Text'])
      const outer = els.find(x => shown(x) === `· ${want}`)
      expect(outer?.props).toMatchObject({ dimColor: true, wrap: 'truncate-end' })
      if (e.name) expect(els.find(x => shown(x) === EVIL)?.props?.color).toBe(colorOf(PEOPLE, GUS))
      await ui.unmount()
    }
    expect(w.out).toEqual([])
    // The pane says the same, but for who came and went: the room's own lines say that.
    expect(w.chat().map(l => [l.kind, l.text])).toEqual(EVENTS.filter(([e]) => e.kind !== 'joined' && e.kind !== 'left').map(([, t]) => ['event', t]))
    // Who it is about is not kept.
    expect(JSON.stringify(w.placed()).includes(GUS)).toBe(false)
  })

  test(`(${surface}) another plugin's row, and one not known, are the engine's`, async ($, on) => {
    const w = world(on)
    beneath(on, 'Placed')
    await announce(w.own, { kind: 'joined', ...who })
    expect(w.places.length).toBe(1)
    for (const [id, plugin] of [['coroh-1', 'other'], ['coroh-2', 'coroh'], ['constructor', 'coroh']] as const) {
      const ui = await drawPlaced($, surface, id, plugin)
      expect(shown(await ui.drawn())).toBe(ENGINE)
      await ui.unmount()
    }
  })
}

test('a name is cut at 64 and is one line', () => {
  expect(person([], GUS, 'x'.repeat(200)).name.length <= 64).toBe(true)
  expect(/[\n\r\u001b]/.test(person([], GUS, 'a\nb\u001b[31mc').name)).toBe(false)
  // No colour for someone who is not there.
  expect(person([], GUS, 'gus').color).toBe(undefined)
})

test('one row a person and kind a minute, thirty a room, the last kept for its end; the pane has every line', async ($, on) => {
  const w = world(on)
  const sent = (id: string): RoomEvent => ({ kind: 'sent', who: id, name: 'gus', n: 1 })
  await announce(w.own, sent('a'))
  await announce(w.own, sent('a'))
  expect(w.places.length).toBe(1)
  // Another kind, another person.
  await announce(w.own, { kind: 'left', who: 'a', name: 'gus' })
  await announce(w.own, sent('b'))
  expect(w.places.length).toBe(3)
  w.later(ROW_EVERY_MS - 1)
  await announce(w.own, sent('a'))
  expect(w.places.length).toBe(3)
  w.later(1)
  await announce(w.own, sent('a'))
  expect(w.places.length).toBe(4)
  for (let i = 0; i < 60; i++) await announce(w.own, sent(`p${i}`))
  expect(w.places.length).toBe(ROWS_PER_ROOM - 1)
  await announce(w.own, { kind: 'ended', taken: 0 })
  await announce(w.own, { kind: 'ended', taken: 0 })
  expect(w.places.length).toBe(ROWS_PER_ROOM)
  expect(w.chat().length).toBe(67)
  // Another room counts anew; the ids go on, and the newest rows are kept.
  freshRows()
  for (let i = 0; i < 20; i++) await announce(w.own, sent(`p${i}`))
  expect(w.places.length).toBe(ROWS_PER_ROOM + 20)
  expect(new Set(w.places.map(([p]: any) => p.id)).size).toBe(ROWS_PER_ROOM + 20)
  expect(Object.keys(w.placed().rows).length).toBe(PLACED_KEPT)
  expect(Object.keys(w.placed().rows).at(-1)).toBe(`coroh-${ROWS_PER_ROOM + 20}`)
})

for (const how of ['refused', 'throws'] as const) {
  test(`a place that is ${how} changes nothing: the pane has the line and nothing else is said`, async ($, on) => {
    const w = world(on, room('host'), () => how)
    await announce(w.own, { kind: 'sent', ...who, n: 2 })
    expect(w.places.length).toBe(1)
    expect(w.chat().map(l => l.text)).toEqual([`${EVIL} sent 2 commits`])
    expect(w.out).toEqual([])
  })
}

test("the end's row: who it was with, how many more, and the summary's numbers", () => {
  const say = (v: CorohRoomView, s: { minutes?: number; others: number; sent: number; taken: number }) => eventText(endedEvent(v, s))
  const two = room('host', { members: [member(HANA, 'hana', 'host'), member(GUS, 'gus')] })
  expect(say(two, { minutes: 42, others: 1, sent: 0, taken: 3 })).toBe('Session with gus ended · 42 min · 3 commits taken')
  expect(say(two, { minutes: 42, others: 2, sent: 0, taken: 0 })).toBe('Session with gus and 1 other ended · 42 min')
  expect(say(two, { others: 3, sent: 0, taken: 1 })).toBe('Session with gus and 2 others ended · 1 commit taken')
  expect(say(room('host', { members: PEOPLE.slice(0, 1) }), { minutes: 4, others: 0, sent: 0, taken: 0 })).toBe('Sharing ended · 4 min')
  expect(say(room('guest'), { minutes: 42, others: 1, sent: 2, taken: 2 })).toBe('Session with hana ended · 42 min · 2 commits sent, 2 taken')
  expect(summaryOf(two, 1)?.others ?? 1).toBe(1)
})

// ---- Tool rows ---------------------------------------------------------------------------------

/** What a call answered: a frame of peer text, which no line may show. */
const OUTPUT = '<coroh-code>MARKER-OUTPUT main 9999999</coroh-code>'
const drawTool = ($: Engine, surface: (typeof SURFACES)[number], tool: string, id: string, extra: object = {}) =>
  $.ui.mount({
    plugin: 'coroh',
    component: 'ToolUse',
    requestId: id,
    props: { tool_use_id: id, tool, input: { query: 'MARKER-INPUT' }, isRunning: false, isErrored: false, isInterrupted: false, output: OUTPUT, ...extra },
    surface,
  } as any)

const BRANCH = '**main** [b](http://example.invalid)'
const host = { name: EVIL, color: 'cyan' }
const TOOL_LINES: [string, Omit<CorohToolRow, 'id'>, string][] = [
  ['code_fetch', { kind: 'fetch', ...host, branch: BRANCH, head: '761e6b4'.padEnd(40, 'a'), commits: 4 }, `${EVIL}'s ${BRANCH} @ 761e6b4 · 4 new commits`],
  ['code_fetch', { kind: 'fetch', ...host, branch: BRANCH, head: '761e6b4'.padEnd(40, 'a'), commits: 1 }, `${EVIL}'s ${BRANCH} @ 761e6b4 · 1 new commit`],
  ['code_fetch', { kind: 'fetch', ...host, head: '761e6b4'.padEnd(40, 'a'), commits: 0 }, `${EVIL}'s code @ 761e6b4 · up to date`],
  ['code_clone', { kind: 'clone', ...host }, `${EVIL}'s repository · copied`],
  ['code_offer', { kind: 'offer', ...host, n: 1, tip: 'd'.repeat(40), commits: 2 }, `sent to ${EVIL} · 2 commits`],
  ['offer_take', { kind: 'take', ...host, commits: 2, files: 3 }, `from ${EVIL} · 2 commits · 3 files`],
  ['code_changes', { kind: 'tree', ...host }, `${EVIL}'s working tree`],
  ['code_diff', { kind: 'tree', ...host }, `${EVIL}'s working tree`],
  ['session_search', { kind: 'session' }, 'the shared session'],
  ['session_read', { kind: 'session' }, 'the shared session'],
]

for (const surface of SURFACES) {
  test(`(${surface}) a tool row's line is fixed words and the daemon's facts, under the engine's own row; nothing of the output or the input`, async ($, on) => {
    const w = world(on, room('guest'))
    beneath(on, 'ToolUse')
    for (const [i, [name, row, want]] of TOOL_LINES.entries()) {
      await recordTool(w.own, `toolu_${i}`, row)
      const ui = await drawTool($, surface, `mcp__coroh__${name}`, `toolu_${i}`)
      const tree = await ui.drawn()
      const line = surface === 'terminal' ? `⎿ ${want}` : want
      expect(shown(tree)).toBe(`${ENGINE}${line}`)
      const els = all(tree)
      expect(els.every(x => x.type === 'Text' || x.type === 'Box')).toBe(true)
      expect(els.find(x => x.type === 'Text' && shown(x) === line)?.props).toMatchObject({ dimColor: true, wrap: 'truncate-end' })
      if (row.name) expect(els.find(x => x.type === 'Text' && shown(x) === EVIL)?.props?.color).toBe('cyan')
      await ui.unmount()
    }
    expect(w.out).toEqual([])
  })

  test(`(${surface}) an errored or interrupted call, one with no record and another tool's are the engine's row alone`, async ($, on) => {
    const w = world(on, room('guest'))
    beneath(on, 'ToolUse')
    await recordTool(w.own, 'toolu_1', { kind: 'session' })
    for (const [tool, id, extra] of [
      ['mcp__coroh__session_search', 'toolu_1', { isErrored: true }],
      ['mcp__coroh__session_search', 'toolu_1', { isInterrupted: true }],
      ['mcp__coroh__session_search', 'toolu_2', {}],
      ['mcp__other__session_search', 'toolu_1', {}],
      ['mcp__coroh__offers_list', 'toolu_1', {}],
      ['Bash', 'toolu_1', {}],
    ] as const) {
      const ui = await drawTool($, surface, tool, id, extra)
      expect(shown(await ui.drawn())).toBe(ENGINE)
      await ui.unmount()
    }
  })
}

test("an offer's line follows the offer: waiting, then took it, or not taken; another room's offer of the same number is not it", async ($, on) => {
  const tip = 'd'.repeat(40)
  const mine = (state: string, t = tip) => room('guest', { guestOffer: { hostOpen: true, list: [{ n: 1, tip: t, base: 'b'.repeat(40), commits: 2, state, settings: 0 }] } as any })
  const w = world(on, mine('sent'))
  beneath(on, 'ToolUse')
  await recordTool(w.own, 'toolu_1', { kind: 'offer', name: 'hana', color: 'cyan', n: 1, tip, commits: 2 })
  const line = async () => {
    const ui = await drawTool($, 'terminal', 'mcp__coroh__code_offer', 'toolu_1')
    const t = shown(await ui.drawn()).slice(ENGINE.length)
    await ui.unmount()
    return t
  }
  for (const [state, says] of [['sent', ' · waiting'], ['listed', ' · waiting'], ['pushing', ' · waiting'], ['taken', ' · hana took it'], ['withdrawn', ' · not taken'], ['failed', ' · not taken']] as const) {
    w.setRoom(mine(state))
    expect(await line()).toBe(`⎿ sent to hana · 2 commits${says}`)
  }
  for (const v of [mine('taken', 'e'.repeat(40)), room('guest'), null]) {
    w.setRoom(v)
    expect(await line()).toBe('⎿ sent to hana · 2 commits')
  }
})

test('the newest calls are remembered, one record each; a call with no id has none', async ($, on) => {
  const w = world(on)
  await recordTool(w.own, undefined, { kind: 'session' })
  await recordTool(w.own, '', { kind: 'session' })
  expect(w.toolrows()).toEqual([])
  for (let i = 0; i < TOOL_ROWS_KEPT + 5; i++) await recordTool(w.own, `t${i}`, { kind: 'session' })
  await recordTool(w.own, 't20', { kind: 'clone', name: 'hana' })
  expect(w.toolrows().length).toBe(TOOL_ROWS_KEPT)
  expect(w.toolrows()[0]?.id).toBe('t5')
  expect(w.toolrows().filter(r => r.id === 't20')).toEqual([{ id: 't20', kind: 'clone', name: 'hana' }])
})

// ---- Beside the prompt -------------------------------------------------------------------------

for (const surface of SURFACES) {
  test(`(${surface}) beside the prompt: a dot a person in their colour, no words; none outside a room or where they do not fit`, async ($, on) => {
    const w = world(on)
    // The loaded mod is in no room, so it passes on to this file's own instance, which says whether it is.
    on('ui.render', { component: 'BesidePrompt' } as any, async ($: any, e: any) => {
      const { Text } = $.ui.resolve(e)
      return (await drawDots({ ui: $.ui, state: w.own.state } as any, e)) ?? <Text>{ENGINE}</Text>
    })
    S.mode = 'host'
    const draw = async (maxColumns = 40) => {
      const ui = await $.ui.mount({ plugin: 'coroh', component: 'BesidePrompt', props: { maxColumns, floatRows: 0, floatColumns: 80, isWorking: false, view: {} }, surface } as any)
      const tree = await ui.drawn()
      await ui.unmount()
      // (What is beneath is another's cell: the engine draws each.)
      return { t: shown(tree).replace(ENGINE, ''), colors: all(tree).filter(x => shown(x) === '●' && x.type === 'Text').map(x => x.props?.color) }
    }
    expect(await draw()).toEqual({ t: '●●', colors: [colorOf(PEOPLE, HANA), colorOf(PEOPLE, GUS)] })
    expect((await draw(3)).t).toBe('●●')
    expect((await draw(2)).t).toBe('')
    const many = Array.from({ length: 9 }, (_, i) => member(String(i).repeat(64), 'x', i ? 'guest' : 'host'))
    w.setRoom(room('host', { members: many }))
    expect((await draw()).t).toBe('●'.repeat(DOTS_SHOWN))
    for (const v of [null, room('host', { state: 'ended' }), room('guest', { state: 'pending' }), room('guest', { members: [] })]) {
      w.setRoom(v)
      expect((await draw()).t).toBe('')
    }
    // Left (`/clear`), with a view that still stands.
    w.setRoom(room('host'))
    expect((await draw()).t).toBe('●●')
    S.mode = 'off'
    expect((await draw()).t).toBe('')
    S.mode = undefined
  })
}

test('colours: kept by who left, for what they wrote and if they come back; a newcomer gets one no one had while there is one', () => {
  const id = (n: number) => String(n).repeat(64)
  const people = (...ns: number[]) => ns.map((n, i) => member(id(n), `p${n}`, i ? 'guest' : 'host'))
  let v = peopleNow(people(1, 2, 3))
  const colors = new Map([1, 2, 3].map(n => [n, colorOf(everyone(v), id(n))]))
  expect(new Set(colors.values()).size).toBe(3)
  v = peopleNow(people(1, 3), v)
  expect(v.gone?.map(m => m.name)).toEqual(['p2'])
  for (const [n, c] of colors) expect(colorOf(everyone(v), id(n))).toBe(c)
  // Three more take the three that are free.
  v = peopleNow(people(1, 3, 4, 5, 6), v)
  expect(new Set([1, 2, 3, 4, 5, 6].map(n => colorOf(everyone(v), id(n)))).size).toBe(6)
  // Then only one of who left is left to give.
  v = peopleNow(people(1, 3, 4, 5, 6, 7), v)
  expect(colorOf(everyone(v), id(7))).toBe(colors.get(2)!)
  // Back with another peer id: the same person, and the lines of the old one too.
  v = peopleNow(people(1, 2, 3))
  v = peopleNow(people(1, 3), v)
  v = peopleNow([...people(1, 3), { ...member('ab'.repeat(32), 'p2'), identity: id(2) }], v)
  expect([colorOf(everyone(v), 'ab'.repeat(32)), colorOf(everyone(v), id(2))]).toEqual([colors.get(2)!, colors.get(2)!])
})
