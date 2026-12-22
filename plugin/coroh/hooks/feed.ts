// The feed loop: the daemon's events into $.state, over one of three
// transports, in this order (plan §2 "Mod's choice of transport"):
//
// 1. `stream`: `$.http.stream` on GET /v1/feed?after=<n> (timeoutMs 540000).
//    No `{"t":"open"}` line within 4 s while /v1/hello answers means another
//    plugin buffers the stream: switch to long-poll for the session. A stream
//    that fails fast without `open` counts too: three such responses in a
//    row, or 4 s of them, while /v1/hello answers, also switch (a hook that
//    refuses the stream, or hands back the whole body with no `open`).
// 2. `poll`: GET /v1/feed?after=<n>&wait=25. Three failures in a row while
//    /v1/hello answers: switch to the child.
// 3. `child`: a spawned `coroh bridge watch --socket <s> --token-file <info>
//    --after <n>`, its stdout read as the stream's lines.
//
// Failures are retried with backoff 0.5 s doubling to 5 s. The first attach
// after `daemon start` uses after=0 (an absent `after` is a reset, which
// would skip the `shared` notice). A reset is recovered in the order the
// plan gives: /v1/state, then /v1/chat?after until `last`, then
// /v1/rows?after, then re-attach from the state's cursor; a chat seq or row
// seq already held is dropped, and an event `n` already applied is skipped.
// `ended` shows the reason, stops the loop, clears `link`, and turns the
// mode off.


import { stopCapture } from './capture'
import { activityOf, addActivity, applyCodeEvent, codeFromState, count, nameOf, plain, refreshCode } from './code'
import { chime } from './chime'
import { call, helloOk, readState } from './daemon'
import { announce, hostPerson, person } from './events'
import type { RoomEvent } from './events'
import { guestEnded, guestJoined, sayEntered } from './guest'
import { applyCloneEvent, applyGuestCodeEvent, applyJobEvent, applySameRepoEvent, guestCodeFromState, isPull, newCommits, refreshGuestCode, syncCodeTools } from './guestcode'
import { endedEvent, summaryOf } from './host'
import { closeJoin, requestCame } from './join'
import { closeNote } from './notes'
import { applyGuestPortsEvent, guestPortsOf, needsCanOpen, refreshGuestPorts } from './guestports'
import { addPortActivity, applyPortsEvent, dropPort, portActivityOf, portList, portsChanged, portsFromState, portsOff, refreshPorts } from './ports'
import { applyGuestOfferEvent, guestOfferFromState, setNoBase, syncGuestOfferTools } from './guestoffer'
import { applyOffersEvent, applyTakeEvent, finishedCopy, isReview, offersFromState, syncHostOfferTools, tookNow } from './offers'
import { syncSessionTools } from './session'
import { DENY_CODES, KEEP, PANE_OPEN, S, codeOff, dropPending, exposureLine, exposureLines, offersOff, getChat, getRoom, getRows, isIdentityName, isLive, mergeRows, peopleNow, rowView, setChat, setLink, setRoom, setRows } from './shared'
import type { $T, Conn } from './shared'
import { applyLimit, limitOf, overNotice } from './sizes'
import { watchesOf } from './watch'
import type { CorohChatLine, CorohLink, CorohMember, CorohRequest, CorohRoomView, CorohRowView, CorohSessionView, CorohWatch } from '../types'

export type Transport = CorohLink['transport']

/** Lines of a byte stream whose pieces may end anywhere, a line included. */
export class LineSplitter {
  private buf = ''

  /** The whole lines this piece completes (no `\n`, a trailing `\r` dropped, empty ones skipped). */
  push(text: string): string[] {
    this.buf += text
    const parts = this.buf.split('\n')
    this.buf = parts.pop() ?? ''
    return parts.map(l => (l.endsWith('\r') ? l.slice(0, -1) : l)).filter(l => l.length > 0)
  }

  /** What is held that is not a whole line yet. */
  pending(): string {
    return this.buf
  }
}

/** How long a stream may go without its `open` line. */
export const OPEN_WITHIN_MS = 4000
/** Stream responses in a row that ended without `open` before the switch to long-poll. */
export const UNOPENED_STREAMS = 3
/** A stream's timeout: under the daemon's own 8-minute reopen and the engine's 10-minute cap. */
export const STREAM_TIMEOUT_MS = 540_000
/** Long-poll wait (the daemon's cap). */
export const POLL_WAIT_S = 25
export const BACKOFF_FIRST_MS = 500
export const BACKOFF_MAX_MS = 5000

/** The loop's memory (this load's). */
const F: {
  gen: number
  transport: Transport
  /** The newest event `n` applied. */
  cursor: number
  chatSeq: number
  rowSeq: number
  abort: AbortController | undefined
  child: ReturnType<$T['process']['spawn']> | undefined
} = { gen: 0, transport: 'stream', cursor: 0, chatSeq: 0, rowSeq: 0, abort: undefined, child: undefined }

/** Stop the loop (whatever it is waiting on). */
export function stopFeed(): void {
  F.gen++
  F.abort?.abort()
  F.abort = undefined
  const child = F.child
  F.child = undefined
  // Leaving its loop kills the child; this ends a wait on its next piece.
  child?.return(undefined as never).catch(() => undefined)
}

/**
 * Start the loop at `after` on `transport`. The chat and row seqs held are
 * read from $.state, so a reload drops what it already has.
 */
export async function startFeed($: $T, after: number, transport: Transport = 'stream'): Promise<void> {
  stopFeed()
  const gen = ++F.gen
  F.cursor = after
  F.transport = transport
  F.chatSeq = (await getChat($)).at(-1)?.seq ?? 0
  F.rowSeq = (await getRows($)).at(-1)?.seq ?? 0
  // Every step catches its own failures; what is left (an op aborted as the
  // module unloads) ends the loop quietly.
  loop($, gen).catch(() => undefined)
}

type Outcome = 'ok' | 'fail' | 'ended' | 'switch'

async function loop($: $T, gen: number): Promise<void> {
  let backoff = BACKOFF_FIRST_MS
  let pollFails = 0
  // Stream responses in a row with no `open`, and when the first began.
  let unopened = 0
  let unopenedSince = 0
  const alive = () => gen === F.gen && isLive()
  while (alive()) {
    const conn = S.conn
    if (!conn) return
    let outcome: Outcome
    const began = await $.clock.now()
    const stream = { opened: false }
    try {
      if (F.transport === 'stream') outcome = await streamOnce($, conn, gen, stream)
      else if (F.transport === 'poll') outcome = await pollOnce($, conn, gen)
      else outcome = await childOnce($, conn, gen)
    } catch {
      outcome = 'fail'
    }
    if (!alive() || outcome === 'ended') return
    if (stream.opened) unopened = 0
    if (outcome === 'switch') {
      unopened = 0
      backoff = BACKOFF_FIRST_MS
      await saveLink($)
      continue
    }
    if (outcome === 'ok') {
      backoff = BACKOFF_FIRST_MS
      if (F.transport === 'poll') pollFails = 0
      continue
    }
    if (F.transport === 'poll') {
      pollFails++
      if (pollFails >= 3 && (await helloOk($, conn))) {
        pollFails = 0
        F.transport = 'child'
        await saveLink($)
        continue
      }
    }
    if (F.transport === 'stream' && !stream.opened) {
      if (unopened === 0) unopenedSince = began
      unopened++
      const long = (await $.clock.now()) - unopenedSince >= OPEN_WITHIN_MS
      if ((unopened >= UNOPENED_STREAMS || long) && (await helloOk($, conn))) {
        if (!alive()) return
        unopened = 0
        F.transport = 'poll'
        backoff = BACKOFF_FIRST_MS
        await saveLink($)
        continue
      }
    }
    await $.clock.sleep(backoff)
    backoff = Math.min(backoff * 2, BACKOFF_MAX_MS)
  }
}

/**
 * One stream response. `ok`: it ended with `reopen` or after a reset
 * (re-attach now); `switch`: no `open` came in time, go to long-poll.
 * Each pull races the watchdog, so a pull held where the abort does not
 * reach (a hook above that buffers the body) cannot hold the loop.
 */
async function streamOnce($: $T, conn: Conn, gen: number, seen: { opened: boolean }): Promise<Outcome> {
  const ac = new AbortController()
  F.abort = ac
  let opened = false
  let finished = false
  let wake: (v: 'switch') => void = () => undefined
  const switched = new Promise<'switch'>(resolve => (wake = resolve))
  void (async () => {
    await $.clock.sleep(OPEN_WITHIN_MS)
    if (opened || finished || gen !== F.gen) return
    if (await helloOk($, conn)) {
      if (opened || finished || gen !== F.gen) return
      F.transport = 'poll'
      wake('switch')
      ac.abort()
    }
  })().catch(() => undefined)
  const splitter = new LineSplitter()
  let end: Outcome | undefined
  const feed = $.http.stream(
    `http://coroh/v1/feed?after=${F.cursor}`,
    { headers: { 'x-coroh-token': conn.token }, socketPath: conn.socket, timeoutMs: STREAM_TIMEOUT_MS },
    { signal: ac.signal },
  )
  try {
    for (;;) {
      const pull = feed.next()
      // A pull the watchdog outran rejects later, when the abort lands.
      pull.catch(() => undefined)
      const step = await Promise.race([pull, switched])
      if (step === 'switch') return 'switch'
      if (step.done) break
      if (gen !== F.gen) return 'ok'
      const batch: any[] = []
      for (const line of splitter.push(step.value.text ?? '')) {
        const v = parse(line)
        if (!v) continue
        if (v.t === 'open') {
          opened = true
          seen.opened = true
        } else if (v.t === 'hb') {
          // Heartbeat.
        } else if (v.t === 'reopen') {
          end = 'ok'
        } else if (v.t === 'reset') {
          if ((await applyEvents($, batch, gen)) === 'ended') return 'ended'
          batch.length = 0
          return await recover($, conn, gen)
        } else if (typeof v.n === 'number') {
          batch.push(v)
        }
      }
      if ((await applyEvents($, batch, gen)) === 'ended') return 'ended'
      if (end) return end
    }
    // Ended with no `reopen` (a dropped subscriber, an error status, a
    // stand-in that answers at once): re-open after the backoff.
    return 'fail'
  } catch {
    return 'fail'
  } finally {
    finished = true
    if (F.abort === ac) F.abort = undefined
    ac.abort()
    feed.return(undefined as never).catch(() => undefined)
  }
}

/** One long-poll answer. */
async function pollOnce($: $T, conn: Conn, gen: number): Promise<Outcome> {
  const r = await call($, conn, 'GET', `/v1/feed?after=${F.cursor}&wait=${POLL_WAIT_S}`, undefined, (POLL_WAIT_S + 15) * 1000)
  if (gen !== F.gen) return 'ok'
  if (!r.ok || !r.json || !Array.isArray(r.json.events)) return 'fail'
  if (r.json.reset === true) return recover($, conn, gen)
  if ((await applyEvents($, r.json.events, gen)) === 'ended') return 'ended'
  return 'ok'
}

/** The spawned `coroh bridge watch`, for as long as it runs. */
async function childOnce($: $T, conn: Conn, gen: number): Promise<Outcome> {
  const bin = S.bin
  if (!bin) return 'fail'
  const tokenFile = conn.socket.replace(/\.sock$/, '.json')
  const child = $.process.spawn({
    argv: [bin, 'bridge', 'watch', '--socket', conn.socket, '--token-file', tokenFile, '--after', String(F.cursor)],
  })
  F.child = child
  const splitter = new LineSplitter()
  try {
    for await (const { stream, text } of child) {
      if (gen !== F.gen) return 'ok'
      if (stream !== 'stdout') continue
      const batch: any[] = []
      for (const line of splitter.push(text)) {
        const v = parse(line)
        if (!v) continue
        if (v.t === 'reset') {
          if ((await applyEvents($, batch, gen)) === 'ended') return 'ended'
          batch.length = 0
          // The child goes on from its own cursor; events at or below the
          // state's cursor are skipped as already applied.
          const r = await recover($, conn, gen)
          if (r === 'ended') return 'ended'
        } else if (typeof v.n === 'number') {
          batch.push(v)
        }
      }
      if ((await applyEvents($, batch, gen)) === 'ended') return 'ended'
    }
  } finally {
    if (F.child === child) F.child = undefined
  }
  // It ended without `ended`: start another (after the backoff).
  return 'fail'
}

function parse(line: string): any {
  try {
    const v = JSON.parse(line)
    return v && typeof v === 'object' && !Array.isArray(v) ? v : undefined
  } catch {
    return undefined
  }
}

const str = (v: unknown, max = 2000): string => (typeof v === 'string' ? v.slice(0, max) : '')

/** A member; the name cleaned here once more, for an engine that refuses a whole pane with a control character in it. */
function member(v: any): CorohMember {
  return {
    peer: str(v?.peer, 64),
    identity: str(v?.identity, 64),
    kind: str(v?.kind, 16),
    name: plain(str(v?.name, 64), 64),
    role: v?.role === 'host' ? 'host' : 'guest',
  }
}

function request(v: any): CorohRequest {
  // The ports shared when the daemon told of it: what admitting gives.
  const ports = portList(v?.ports)?.slice(0, 8)
  return {
    peer: str(v?.peer, 64),
    identity: str(v?.identity, 64),
    kind: str(v?.kind, 16),
    name: str(v?.name, 64),
    known: v?.known === true,
    ...(ports?.length ? { ports } : {}),
  }
}

/** What one member's Claude is doing, from a state entry or a `session` event. */
function sessionView(v: any): CorohSessionView {
  const verb = str(v?.doing?.verb, 16)
  const path = str(v?.doing?.path, 200)
  return { status: str(v?.status, 16) || 'idle', ...(verb ? { verb } : {}), ...(verb && path ? { path } : {}) }
}

/** `watches` of a state answer. */
function watchesFromState(v: any): NonNullable<CorohRoomView['watches']> {
  const others = (Array.isArray(v?.others) ? v.others : []).map((o: any): [string, CorohWatch[]] => [str(o?.peer, 64), watchesOf(o?.watches)])
  return { mine: watchesOf(v?.mine), others: Object.fromEntries(others) }
}

/** A `watches` event: one's own list, or another member's (`[]`: none left). */
function applyWatches(e: any): (v: CorohRoomView) => CorohRoomView {
  const from = str(e?.from, 64)
  return v => {
    const w = v.watches ?? { mine: [], others: {} }
    if (Array.isArray(e?.mine)) return { ...v, watches: { ...w, mine: watchesOf(e.mine) } }
    if (!from) return v
    const { [from]: _was, ...others } = w.others
    const list = watchesOf(e?.watches)
    return { ...v, watches: { ...w, others: list.length ? { ...others, [from]: list } : others } }
  }
}

function chatLine(v: any): CorohChatLine | undefined {
  if (typeof v?.seq !== 'number') return undefined
  return {
    seq: v.seq,
    ts: typeof v.ts === 'number' ? v.ts : 0,
    who: str(v.who, 64),
    from: typeof v.from === 'string' ? v.from.slice(0, 64) : null,
    kind: v.kind === 'system' ? 'system' : 'human',
    text: str(v.text, 4000),
    verified: v.verified === true,
  }
}

/** How long the same two Claudes in the same file are not drawn again. */
export const OVERLAP_QUIET_MS = 600_000

/** An `overlap` event as the pane's own line: both names as the members are now, in their order. */
function overlapLine(o: { editor: string; other: string; path: string }, members: readonly CorohMember[], ts: number): CorohChatLine {
  const here = members.filter(m => m.peer === o.editor || m.peer === o.other).map(m => m.name)
  const [a, b] = [...here, 'a guest', 'a guest']
  return { seq: F.chatSeq, ts, who: '', from: null, kind: 'event', text: `${a}'s Claude and ${b}'s Claude are both changing ${o.path}`, verified: true }
}

/** A protocol version as the daemon parsed it: an integer 1 to 65535. */
const proto = (x: unknown): x is number => typeof x === 'number' && Number.isInteger(x) && x >= 1 && x <= 65535

/**
 * `ended` from a guest's /v1/state (or a reason alone): the reason; the daemon's fixed detail
 * for `failed` only; for `denied`, the code from the closed list (else
 * `other`) and, for `proto_mismatch`, both versions when both are in range.
 * An older daemon's detail for any other reason (the host's words) is
 * dropped.
 */
export function endedOf(v: any): CorohRoomView['ended'] {
  const reason = str(v?.reason, 32)
  if (!reason) return undefined
  if (reason === 'failed') {
    const detail = str(v?.detail, 300)
    return detail ? { reason, detail } : { reason }
  }
  if (reason !== 'denied') return { reason }
  const code = DENY_CODES.includes(v?.code) ? (v.code as string) : 'other'
  if (code === 'proto_mismatch' && proto(v?.host_proto) && proto(v?.own_proto)) {
    return { reason, code, hostProto: v.host_proto, ownProto: v.own_proto }
  }
  return { reason, code }
}

/**
 * The pane's view of a /v1/state answer. What the daemon does not hold is
 * carried over from `kept`, the view it replaces, when that view is of the
 * same role: capture's health, `tools`, `told`, `since`, who left and what
 * was taken.
 */
export function roomFromState(st: any, bin: string, notice?: string, kept?: CorohRoomView | null): CorohRoomView {
  const join = st?.join && typeof st.join.code === 'string' ? { code: str(st.join.code, 16), hostName: str(st.join.host_name, 64) } : undefined
  const hostName = typeof st?.host?.name === 'string' ? st.host.name : join?.hostName
  const guest = st?.role === 'guest'
  const capture = kept?.role === (guest ? 'guest' : 'host') ? kept.capture : undefined
  // A host's code sharing (code.ts); the activity seen is carried over.
  const code = guest ? undefined : codeFromState(st?.code, kept?.role === 'host' ? kept.code : undefined)
  // A host's shared ports (ports.ts); the activity seen is carried over.
  const ports = guest || st?.state === 'ended' ? undefined : portsFromState(st?.ports, kept?.role === 'host' ? kept.ports : undefined)
  // A guest's view of the host's code sharing (guestcode.ts); the person's own pull carried over.
  const guestCode = guest && st?.state !== 'ended' ? guestCodeFromState(st?.code, kept?.role === 'guest' ? kept.guestCode : undefined) : undefined
  // A guest's offered ports (guestports.ts), and whether this join may open
  // one (read only once joined: before that the daemon's answer is false).
  const guestPorts = guest && st?.state !== 'ended' ? guestPortsOf(st?.ports) : undefined
  const canOpenPorts = guest && st?.state === 'joined' && typeof st?.can_open_ports === 'boolean' ? st.can_open_ports : undefined
  // A host's offers (offers.ts) and a guest's own (guestoffer.ts); the running take, the copies' summaries, the no-base note carried over.
  const offers = guest || st?.state === 'ended' ? undefined : offersFromState(st?.offers, kept?.role === 'host' ? kept.offers : undefined)
  const guestOffer = guest && st?.state !== 'ended' ? guestOfferFromState(st?.offer, kept?.role === 'guest' ? kept.guestOffer : undefined) : undefined
  // Where this side's size warning stands (sizes.ts).
  const limit = st?.state === 'ended' ? undefined : limitOf(st?.limit)
  const ended = guest ? endedOf(st?.ended) : undefined
  // Of this same room: when it began, who was in it and what was taken, unless what was kept is of one that ended.
  const live = kept?.role === (guest ? 'guest' : 'host') && kept.state !== 'ended' ? kept : undefined
  // This person's own identity's name (the daemon's, checked here again);
  // a state with none keeps the one the view of the same role had.
  const keptIdentity = st?.identity_name == null && kept?.role === (guest ? 'guest' : 'host') ? kept.identity : undefined
  const identity = isIdentityName(st?.identity_name) ? st.identity_name : isIdentityName(keptIdentity) ? keptIdentity : undefined
  return {
    role: guest ? 'guest' : 'host',
    state: str(st?.state, 16),
    ...(typeof st?.me === 'string' ? { me: st.me } : {}),
    ...(hostName ? { hostName: str(hostName, 64) } : {}),
    locked: st?.room?.locked === true,
    ...peopleNow(Array.isArray(st?.members) ? st.members.map(member) : [], live),
    requests: Array.isArray(st?.requests) ? st.requests.map(request) : [],
    sessions: Object.fromEntries((Array.isArray(st?.sessions) ? st.sessions : []).map((s: any) => [str(s?.peer, 64), sessionView(s)])),
    ...(st?.state === 'ended' ? {} : { watches: watchesFromState(st?.watches) }),
    exposure: exposureLines(st?.exposure),
    bin,
    ...(identity ? { identity } : {}),
    ...(live?.since !== undefined ? { since: live.since } : {}),
    ...(guest ? {} : tookNow(live?.took, offers)),
    ...(join ? { join } : {}),
    ...(notice ? { notice } : {}),
    ...(capture ? { capture } : {}),
    ...(code ? { code } : {}),
    ...(ports ? { ports } : {}),
    ...(guestCode ? { guestCode } : {}),
    ...(guestPorts ? { guestPorts } : {}),
    ...(canOpenPorts !== undefined ? { canOpenPorts } : {}),
    ...(offers ? { offers } : {}),
    ...(guestOffer ? { guestOffer } : {}),
    ...(limit ? { limit } : {}),
    ...(!guest && kept?.role === 'host' && kept.invite ? { invite: kept.invite } : {}),
    ...(!guest && kept?.role === 'host' && kept.joinUi && st?.requests?.length ? { joinUi: kept.joinUi } : {}),
    ...(!guest && kept?.role === 'host' && kept.offersTold ? { offersTold: true } : {}),
    ...(kept?.role === (guest ? 'guest' : 'host') && kept.offerTools !== undefined ? { offerTools: kept.offerTools } : {}),
    ...(ended ? { ended } : {}),
    ...(kept?.role === (guest ? 'guest' : 'host') && kept.told ? { told: kept.told } : {}),
    ...(kept?.role === (guest ? 'guest' : 'host') && kept.tools !== undefined ? { tools: kept.tools } : {}),
    ...(guest && kept?.role === 'guest' && kept.codeTools !== undefined ? { codeTools: kept.codeTools } : {}),
  }
}

/** Write the cursor and transport into `link` (what a reload resumes from). */
async function saveLink($: $T): Promise<void> {
  if (!isLive()) return
  await setLink($, l => (l ? { ...l, cursor: F.cursor, transport: F.transport } : l))
}

/**
 * Apply feed events (any order of kinds; each `n` once), writing each
 * $.state value at most once. `ended` finishes the room.
 */
export async function applyEvents($: $T, events: readonly any[], gen: number): Promise<'ok' | 'ended'> {
  const fresh = events.filter(e => typeof e?.n === 'number' && e.n > F.cursor)
  if (fresh.length === 0 || gen !== F.gen) return 'ok'
  // The view's changes are kept as edits and applied to the value as it is
  // when written (setRoom's own read): a pane action or capture's health
  // written while this batch was read is not lost.
  const edits: ((v: CorohRoomView) => CorohRoomView)[] = []
  const lines: CorohChatLine[] = []
  const got: CorohRowView[] = []
  // Two Claudes changing one file, as the daemon said it.
  const overlaps: { editor: string; other: string; path: string }[] = []
  let endedWith: string | undefined
  let joinSeen = false
  let codeSeen = false
  // A host's own `code` event came.
  let hostCode = false
  let relationSeen = false
  let jobDone = false
  // This guest's clone started, finished or failed (clone.ts).
  let cloneSeen = false
  // A host's port list as the latest `ports` event gave it.
  let portsNow: number[] | undefined
  // A guest's `ports` event came (guestports.ts).
  let guestPortsSeen = false
  // A host's join requests now hold a peer they did not (set as the batch is written).
  let asked = false
  // A host's room holds a guest it did not (set the same way).
  let came = false
  // A host's requests were told, and whether anyone waits now.
  let waiting: boolean | undefined
  // A guest of a host's was refused a clone, the first time (set the same way).
  let copyAsked = false
  // A host's `offers` or a guest's `offer` event came: the offer tools follow.
  let offersSeen = false
  // Who came and went, and commits sent, copied, taken or pulled, for the timeline and the transcript (set the same way).
  let happened: RoomEvent[] = []
  // A fetch finished: a guest's no-base note is out of date.
  let fetched = false
  for (const e of fresh) {
    F.cursor = e.n
    // A fetch, clone or take that stopped at this side's size warning.
    // How to go on is by what started it: the person's own press, or their Claude.
    if (e.state === 'failed' && overNotice(e)) {
      const review = e.t === 'take' && isReview(e)
      edits.push(v => ({ ...v, notice: overNotice(e, review ? 'Review' : e.t === 'job' && isPull(v, e) ? 'Pull' : undefined) }))
    }
    switch (e.t) {
      case 'chat': {
        const line = chatLine(e)
        if (line && line.seq > F.chatSeq) {
          lines.push(line)
          F.chatSeq = line.seq
        }
        break
      }
      case 'overlap': {
        const o = { editor: str(e.editor, 64), other: str(e.other, 64), path: str(e.path, 200) }
        if (o.editor && o.other && o.path) overlaps.push(o)
        break
      }
      case 'row': {
        const row = rowView(e.row)
        if (row && row.seq > F.rowSeq) {
          got.push(row)
          F.rowSeq = row.seq
        }
        break
      }
      case 'presence':
        if (Array.isArray(e.members)) {
          const members: CorohMember[] = e.members.map(member)
          edits.push(v => {
            if (S.mode === 'host' && members.some(m => m.role === 'guest' && !v.members.some(h => h.peer === m.peer))) came = true
            // The first list a guest gets is who was there already.
            const guests = (list: readonly CorohMember[], not: readonly CorohMember[]) =>
              v.members.length ? list.filter(m => m.role === 'guest' && m.peer !== v.me && !not.some(h => h.peer === m.peer)) : []
            for (const m of guests(members, v.members)) happened.push({ kind: 'joined', ...person(members, m.identity, m.name) })
            for (const m of guests(v.members, members)) happened.push({ kind: 'left', ...person(v.members, m.identity, m.name) })
            // Someone who left does nothing here any more.
            const here = <T>(of: Record<string, T>) => Object.fromEntries(Object.entries(of).filter(([peer]) => members.some(m => m.peer === peer)))
            return { ...v, ...peopleNow(members, v), sessions: here(v.sessions), ...(v.watches ? { watches: { ...v.watches, others: here(v.watches.others) } } : {}) }
          })
        }
        break
      case 'requests':
        if (Array.isArray(e.requests)) {
          const requests: CorohRequest[] = e.requests.map(request)
          if (S.mode === 'host') waiting = requests.length > 0
          edits.push(v => {
            // A peer the held list did not have: someone new is asking (join.tsx, after the write).
            if (S.mode === 'host' && requests.some(r => !v.requests.some(h => h.peer === r.peer))) asked = true
            return { ...v, requests, joinUi: requests.length && v.joinUi?.failed ? { failed: true } : undefined }
          })
        }
        break
      case 'room': {
        const locked = e.locked === true
        edits.push(v => ({ ...v, locked, exposure: locked ? v.exposure.filter(x => x.code !== 'unlocked') : v.exposure }))
        break
      }
      case 'notice': {
        // A guest's use of the shared code: an activity line of the Repositories
        // section (counts and an identity), never the notice line.
        const activity = activityOf(e, Date.now())
        if (activity) {
          edits.push(addActivity(activity))
          break
        }
        // A guest was refused a clone: the `code` event says who (`asked`).
        if (e.activity === 'copy_asked') break
        // A guest opening a shared port: an activity line of the Ports
        // section (a port and an identity), never the notice line.
        const portActivity = S.mode === 'host' ? portActivityOf(e, Date.now()) : undefined
        if (portActivity) {
          edits.push(addPortActivity(portActivity))
          break
        }
        // A guest offered commits: the `offers` event raises the card.
        if (S.mode === 'host' && e.activity === 'offer') break
        if (e.exposure === true && typeof e.code === 'string') {
          const x = { ...exposureLine(e), ts: Date.now() }
          edits.push(v => ({ ...v, exposure: [...v.exposure.filter(y => y.code !== x.code), x] }))
        } else {
          const notice = str(e.text, 300)
          // A code that matched no one: the join dialog says it, and what was typed is not kept.
          if (notice.startsWith('no one waiting has code ')) break
          edits.push(v => ({ ...v, notice }))
        }
        break
      }
      case 'code':
        // A host's own code sharing, whole (code.ts), or the host's grant,
        // HEAD and branch as a guest hears them (guestcode.ts; the code
        // tools follow).
        if (S.mode === 'guest') {
          codeSeen = true
          edits.push(applyGuestCodeEvent(e))
        } else {
          hostCode = true
          const apply = applyCodeEvent(e)
          edits.push(v => {
            const next = apply(v)
            const was = v.code?.guests ?? []
            if (next.code?.guests.some(g => g.asked && !was.some(h => h.identity === g.identity && h.asked))) copyAsked = true
            return next
          })
        }
        break
      case 'ports': {
        // The host's own list now (ports.ts); the addresses and counts are
        // read from /v1/state after the batch.
        const list = S.mode === 'host' && e.role === 'host' ? portList(e.ports) : undefined
        if (list) {
          portsNow = list
          edits.push(applyPortsEvent(list))
        }
        // The host's offered ports as this guest's daemon shows them: an
        // Open each, which only the person presses.
        const offered = S.mode === 'guest' && e.role === 'guest' ? guestPortsOf(e.ports) : undefined
        if (offered) {
          guestPortsSeen = true
          edits.push(applyGuestPortsEvent(offered))
        }
        break
      }
      case 'offers':
        // A host's offers, and whether it takes them (offers.ts; the tools follow).
        if (S.mode === 'host') {
          offersSeen = true
          const apply = applyOffersEvent(e)
          edits.push(v => {
            const next = apply(v)
            for (const o of next.offers?.list ?? []) {
              if (o.state === 'open' && !v.offers?.list.some(h => h.id === o.id)) happened.push({ kind: 'sent', ...person(v.members, o.identity, nameOf(v.members, o.identity)), n: o.commits })
            }
            return next
          })
        }
        break
      case 'take':
        // A host's copy of an offer: running, or how it ended (offers.ts).
        if (S.mode === 'host') {
          const copy = await finishedCopy($, e)
          const apply = applyTakeEvent(e, copy?.card)
          edits.push(v => {
            const o = e.state === 'done' ? v.offers?.list.find(x => x.id === e.offer) : undefined
            if (o) happened.push({ kind: 'copied', ...person(v.members, o.identity, nameOf(v.members, o.identity)), n: o.commits, ...(copy?.summary ? { files: copy.summary.files } : {}) })
            return apply(v)
          })
        }
        break
      case 'offer':
        // A guest's own offers, and whether the host takes them (guestoffer.ts; the tools follow).
        if (S.mode === 'guest') {
          offersSeen = true
          const apply = applyGuestOfferEvent(e)
          edits.push(v => {
            const next = apply(v)
            for (const m of next.guestOffer?.list ?? []) {
              if (m.state === 'taken' && v.guestOffer?.list.some(h => h.n === m.n && h.state !== 'taken')) happened.push({ kind: 'took', ...hostPerson(v), n: m.commits })
            }
            return next
          })
        }
        break
      case 'job':
        // A guest's fetch job: its state, and a finished one's HEAD.
        if (S.mode === 'guest') {
          if (e.state === 'done' || e.state === 'failed') jobDone = true
          if (e.state === 'done') fetched = true
          const apply = applyJobEvent(e)
          edits.push(v => {
            const next = apply(v)
            // Whoever asked for it, the person or their Claude; one that brought nothing is not said.
            const n = newCommits(e)
            if (e.state === 'done' && n !== 0) happened.push({ kind: 'pulled', ...hostPerson(v), ...(n === undefined ? {} : { n }) })
            return next
          })
        }
        break
      case 'clone':
        // A guest's clone of the host's repository (clone.ts): its own job,
        // never the fetch's (no `fetched` head, no settings warning).
        if (S.mode === 'guest') {
          cloneSeen = true
          edits.push(applyCloneEvent(e))
        }
        break
      case 'same_repo':
        // What this guest is to the host's repository now: the pane says it,
        // and the code tools follow.
        if (S.mode === 'guest') {
          relationSeen = true
          edits.push(applySameRepoEvent(e))
        }
        break
      case 'session': {
        const from = str(e.from, 64)
        const session = sessionView(e)
        edits.push(v => {
          // Last in the record: the newest change (a short pane draws only that one).
          const { [from]: _was, ...rest } = v.sessions
          return { ...v, sessions: { ...rest, [from]: session } }
        })
        break
      }
      case 'watches':
        edits.push(applyWatches(e))
        break
      case 'limit':
        edits.push(applyLimit(e))
        break
      case 'join': {
        joinSeen = true
        const join = typeof e.code === 'string' ? { code: str(e.code, 16), hostName: str(e.host_name, 64) } : undefined
        const state = str(e.state, 16)
        // A guest has no peer id before the host's welcome.
        const me = typeof e.me === 'string' ? str(e.me, 64) : undefined
        edits.push(v => {
          const { join: _old, ...rest } = v
          return { ...rest, state, ...(me ? { me } : {}), ...(join ? { join } : {}), ...(join?.hostName ? { hostName: join.hostName } : {}) }
        })
        break
      }
      case 'kicked':
        edits.push(v => ({ ...v, notice: 'you were removed from the room' }))
        break
      case 'ended':
        endedWith = str(e.reason, 64) || 'ended'
        break
    }
    if (endedWith) break
  }
  if (gen !== F.gen) return 'ok'
  // A guest's first `code` event with no code view yet (a state read before
  // the daemon had one): the rest of it (`repo`, `fetched`) is read from /v1/state.
  const before = codeSeen || hostCode || portsNow ? await getRoom($) : undefined
  const firstCode = codeSeen && !before?.guestCode
  // A change to the port list drops a pending question of `/coroh forward`.
  if (portsNow && portsChanged(before, portsNow)) await dropPort($)
  if (edits.length) {
    await setRoom($, v => {
      asked = false
      came = false
      copyAsked = false
      happened = []
      return v ? edits.reduce((acc, f) => f(acc), v) : v
    })
  }
  if (!endedWith) {
    if (waiting === false) await closeJoin($)
    else if (asked) await requestCame($)
    if (came) await tell($, SOMEONE_JOINED)
    if (happened.some(h => h.kind === 'sent') && (await arrivalDue($))) await tell($, WORK_ARRIVED)
    if (happened.some(h => h.kind === 'took')) await tell($, WORK_TAKEN)
    if (copyAsked) await copyAskedFor($)
  }
  // A grant that changed changed the standing `shared` line too (one that narrowed has no notice).
  if (hostCode && !endedWith) {
    const now = (await getRoom($))?.code?.grant
    const was = before?.code?.grant
    if (now?.commits !== was?.commits || now?.uncommitted !== was?.uncommitted) await refreshCode($).catch(() => undefined)
  }
  if (firstCode && !endedWith) await refreshGuestCode($).catch(() => undefined)
  if (portsNow && !endedWith) await refreshPorts($).catch(() => undefined)
  // Whether this join may open a port: read once per room, with the first ports.
  if (guestPortsSeen && !endedWith && needsCanOpen(await getRoom($))) await refreshGuestPorts($).catch(() => undefined)
  if (lines.length) await setChat($, list => [...list, ...lines].slice(-KEEP))
  if (overlaps.length) {
    const [members, ts] = [(await getRoom($))?.members ?? [], await $.clock.now()]
    await setChat($, list =>
      overlaps
        .map(o => overlapLine(o, members, ts))
        .reduce((held, l) => (held.some(h => h.kind === 'event' && h.text === l.text && ts - h.ts < OVERLAP_QUIET_MS) ? held : [...held, l]), list)
        .slice(-KEEP),
    )
  }
  for (const h of happened) await announce($, h)
  if (got.length) await setRows($, list => mergeRows(list, got))
  if (endedWith) {
    await finishEnded($, endedWith)
    return 'ended'
  }
  if (joinSeen) await guestJoined($).catch(() => undefined)
  else if (codeSeen || relationSeen || cloneSeen) await syncCodeTools($)
  if (S.mode === 'host') {
    if (offersSeen) await syncHostOfferTools($)
  } else {
    if (offersSeen || codeSeen || relationSeen || cloneSeen) await syncGuestOfferTools($)
    await sayEntered($)
  }
  // A finished fetch or clone: `fetched`, and a fetch's settings warning, are read from /v1/state.
  if (jobDone || cloneSeen) await refreshGuestCode($).catch(() => undefined)
  if (fetched) await setNoBase($, false)
  await saveLink($)
  return 'ok'
}

/** The toast a guest's coming in raises on the host: fixed words only (no name). */
export const SOMEONE_JOINED = 'Someone joined'
/** The toasts when a guest's commits arrive, and when the host copied one's own: fixed words only, too. */
export const WORK_ARRIVED = 'Work arrived from a guest'
export const WORK_TAKEN = 'The host took your work'
/** At most one sound and toast for arriving work in this long, however much of it comes. */
export const ARRIVED_EVERY_MS = 30_000
let arrivedAt: number | undefined

/** Whether arriving work may be told of now; then not again for a while. */
async function arrivalDue($: $T): Promise<boolean> {
  const now = await $.clock.now()
  if (arrivedAt !== undefined && now >= arrivedAt && now - arrivedAt < ARRIVED_EVERY_MS) return false
  arrivedAt = now
  return true
}

/** The `in` sound and a toast. */
async function tell($: $T, words: string): Promise<void> {
  chime($, 'in')
  try {
    await $.ui.toast(words)
  } catch {
    // The pane says it.
  }
}

/** The toast a guest's first refused clone raises: fixed words only, too. */
export const COPY_TOAST = "A guest's Claude asked to clone this repository. The box is under Room in the coroh pane."

/**
 * A guest asks for a clone: a fixed-text toast, and the pane opened
 * again (it may have been closed) without taking the focus. Who asks is
 * drawn in the pane only.
 */
async function copyAskedFor($: $T): Promise<void> {
  try {
    await $.ui.toast(COPY_TOAST)
  } catch {
    // No toast here: the pane still holds the request.
  }
  try {
    await $.ui.open(PANE_OPEN)
  } catch {
    // Another surface or plugin holds it.
  }
}

/** The toast when the room ended, but not by this person's own act: fixed words only. */
export const THEY_ENDED = 'The session ended'

/**
 * The room is over: show why, stop the loop, clear `link`, mode off. A
 * guest's tools come off and its Claude is told (guest.ts). The view gets
 * `ended`, a guest's from the daemon's /v1/state (it lingers, still
 * answering), else the event's reason; the pane makes a sentence of it, with
 * what the session came to (`endSummary`).
 */
export async function finishEnded($: $T, reason: string): Promise<void> {
  const wasGuest = S.mode === 'guest'
  const conn = S.conn
  const was = await getRoom($)
  const endSummary = was ? summaryOf(was, await $.clock.now()) : undefined
  stopFeed()
  stopCapture()
  S.mode = 'off'
  S.conn = undefined
  S.ticket = undefined
  S.grantKey = undefined
  S.joinKey = undefined
  dropPending()
  if (!wasGuest) await closeJoin($)
  await closeNote($)
  await setLink($, () => null)
  // No tool outlives its room.
  if (!wasGuest) await syncSessionTools($, { end: true })
  await syncHostOfferTools($, { end: true })
  await syncGuestOfferTools($, { end: true })
  const clean = reason.replace(/[^a-z0-9_ -]/gi, '')
  let ended = endedOf({ reason: clean })
  if (wasGuest) {
    await guestEnded($).catch(() => undefined)
    const st = conn ? await readState($, conn) : undefined
    ended = (st?.role === 'guest' ? endedOf(st.ended) : undefined) ?? ended
  }
  await setRoom($, v =>
    v
      ? {
          ...offersOff(portsOff(codeOff(v))),
          state: 'ended',
          requests: [],
          joinUi: undefined,
          exposure: [],
          notice: undefined,
          endArmed: undefined,
          ...(ended ? { ended } : {}),
          ...(endSummary ? { endSummary } : {}),
        }
      : v,
  )
  if (!was || !endSummary) return
  await announce($, endedEvent(was, endSummary)).catch(() => undefined)
  try {
    await $.ui.toast(THEY_ENDED)
  } catch {
    // The pane says it.
  }
}

/**
 * Recover after a reset: /v1/state, then chat after the last seq held until
 * `last`, then rows the same way; re-attach from the state's cursor.
 */
export async function recover($: $T, conn: Conn, gen: number): Promise<Outcome> {
  const st = await readState($, conn)
  if (!st || gen !== F.gen) return 'fail'
  // Ended: from the view as it stood, which still has what the session came to.
  if (st.state === 'ended') {
    await finishEnded($, typeof st.ended?.reason === 'string' ? st.ended.reason : 'ended')
    return 'ended'
  }
  const before = await getRoom($)
  // A question that stands, and a Button that is armed, are this load's: only the events were lost.
  const read = roomFromState(st, S.bin ?? before?.bin ?? '', before?.notice, before)
  // What changed the port list meanwhile drops the question, as its event would have.
  if (portsChanged(before, read.ports?.list.map(p => p.port) ?? [])) dropPending()
  const view = { ...read, ...(S.pendingPort && before?.portAsk ? { portAsk: before.portAsk } : {}), ...(before?.endArmed !== undefined ? { endArmed: before.endArmed } : {}) }
  await setRoom($, () => view)
  if (S.mode === 'host') {
    // What the lost events would have said of the requests.
    if (!view.requests.length) await closeJoin($)
    else if (before && view.requests.some(r => !before.requests.some(h => h.peer === r.peer))) await requestCame($)
  }
  for (let page = 0; page < 100; page++) {
    const r = await call($, conn, 'GET', `/v1/chat?after=${F.chatSeq}`)
    if (!r.ok || !Array.isArray(r.json?.entries)) return 'fail'
    const lines = (r.json.entries as unknown[]).map(chatLine).filter((l): l is CorohChatLine => !!l && l.seq > F.chatSeq)
    if (lines.length) {
      F.chatSeq = lines.at(-1)!.seq
      await setChat($, list => [...list, ...lines].slice(-KEEP))
    }
    if (lines.length === 0 || F.chatSeq >= (r.json.last ?? 0)) break
  }
  for (let page = 0; page < 100; page++) {
    const r = await call($, conn, 'GET', `/v1/rows?after=${F.rowSeq}&view=pane`)
    if (!r.ok || !Array.isArray(r.json?.rows)) return 'fail'
    const got = (r.json.rows as unknown[]).map(rowView).filter((x): x is CorohRowView => !!x && x.seq > F.rowSeq)
    if (got.length) {
      F.rowSeq = got.at(-1)!.seq
      await setRows($, list => mergeRows(list, got))
    }
    if (got.length === 0 || F.rowSeq >= (r.json.last ?? 0)) break
  }
  if (st.role === 'guest') await guestJoined($).catch(() => undefined)
  if (gen !== F.gen) return 'ok'
  if (typeof st.cursor === 'number') F.cursor = st.cursor
  await saveLink($)
  return 'ok'
}
