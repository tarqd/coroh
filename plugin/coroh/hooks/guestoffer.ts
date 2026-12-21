// Offering work to the host, guest side (protocol v11, DESIGN.md §10
// "Offering work back"): `/coroh offer`, the pane's Offer section, the
// guest's two offer tools and the one row that tells the guest's Claude, and
// the view of the guest daemon's `offer` state and feed events.
//
// - Turning it on is the person's own gesture, widening what this machine
//   exposes. `/coroh offer` takes two runs from the person's own Enter or
//   Remote Control (register.tsx checks the origin): the first answers a
//   consent built from POST /v1/offer/preview (which sends nothing) and sets
//   `S.pendingOffer` for this room; the second, one second to five minutes
//   later, in the same room, with the same source and folder, posts the
//   switch on with the join key (`S.joinKey`, in this load's memory only). A
//   join the host let in without its person's press can't (OFFER_REJOIN); a
//   reload loses the key (OFFER_NO_KEY). The pane's switch (`offer-allow`)
//   takes two presses the same way. Off, and withdrawing, need the token only.
// - Once on, and while the host takes offers, the guest's Claude may offer a
//   commit (`code_offer`) and read how its offers stand (`code_offer_status`).
//   An offer sends ids and a count, nothing else; the host decides whether
//   to copy it. The answers are fixed sentences plus this machine's own
//   values (short ids, counts, fixed state words): no host text, so no frame
//   is needed. The daemon's messages are never passed on.
// - The tools are registered only while this load is a joined guest, the
//   switch is on and the host takes offers (`syncGuestOfferTools`), taken
//   off as either goes and on every end path; after a reload a name not
//   wanted is registered again and disposed at once. The `tool.run` hook is
//   the second guard.

import { age, count, hex40, roomKey, word } from './code'
import { call, errorCode, readState } from './daemon'
import { S, cancelPending, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import { dataFolder } from './workspace'
import type { CorohGuestOfferView, CorohMineView, CorohRoomView } from '../types'

/** The guest's offer tools as registered, and as the model calls them. */
export const GUEST_OFFER_TOOL_NAMES = ['code_offer', 'code_offer_status'] as const
export const GUEST_OFFER_TOOL_IDS = GUEST_OFFER_TOOL_NAMES.map(n => `mcp__coroh__${n}`)
type GuestOfferName = (typeof GUEST_OFFER_TOOL_NAMES)[number]

// ---- Fixed texts ---------------------------------------------------------------------

export const OFFER_USAGE =
  'usage: /coroh offer (asks first, then a second /coroh offer turns it on; then lists your offers) | offer send [<commit>] | offer withdraw <n>|all | offer off'
export const OFFER_NOT_GUEST = 'only a guest of a room can offer work'
export function offerConsent(root: string, source: 'repo' | 'copy'): string {
  const what = source === 'copy' ? `commits of coroh's copy of the host's code (${root})` : `commits of this repository (${root})`
  return (
    `Offer work to the host? While this is on, your Claude can offer ${what} to the host when you ask it to, ` +
    'and /coroh offer send offers the commit this session is on. An offer sends nothing by itself; if the host takes it, coroh sends that commit ' +
    'and the commits under it that the host does not have: at most 1000, counted for each offer and listed in the coroh pane, where you can withdraw it. ' +
    'Commits are sent as they are: .env files, CLAUDE.md, .claude/ and anything else committed goes with them, and nothing is checked for secrets.'
  )
}
export function offerConsentText(root: string, source: 'repo' | 'copy'): string {
  return `${offerConsent(root, source)} Run /coroh offer again to turn it on.`
}
export function offerPressText(root: string, source: 'repo' | 'copy'): string {
  return `${offerConsent(root, source)} Press again to turn it on.`
}
export const OFFER_ON = 'offering work is on. Ask Claude to offer your work, or run /coroh offer send. /coroh offer off, or the switch in the coroh pane, turns it off.'
export const OFFER_OFF = 'offering work is off: your open offers were withdrawn'
export const OFFER_NOT_ON = 'offering work is off: run /coroh offer first'
export const OFFER_NO_KEY =
  "Work can't be offered from here: coroh was reloaded since you joined, and the key that turns offering on is kept only in the memory of the load that joined. " +
  'Turning it off and withdrawing still work. To offer work, leave the room and join again; the host must admit you. If you are let straight back in, wait a minute, then leave and join again.'
export const OFFER_REJOIN =
  'To offer work, leave the room and join again; the host must admit you. If you are let straight back in, wait a minute, then leave and join again.'
export const OFFER_TOO_SOON =
  'offering work was not turned on: this /coroh offer came less than a second after the question it answers, too soon to have been read. ' +
  'Run /coroh offer again to turn it on.'
export const OFFER_CHANGED = 'What would be offered from changed since you were asked. '
export const OFFER_CHANGED_PRESS = 'What would be offered from changed since the first press. '
/** Each fixed sentence of a preview or an offer, by the daemon's code. */
export const OFFER_SENTENCES: Readonly<Record<string, string>> = {
  wrong_state: 'not in the room; nothing was offered',
  not_allowed: 'offering work is off in this session; nothing was offered',
  host_closed: 'the host is not taking offers right now; nothing was offered',
  no_repository: 'this session has no git repository or coroh copy to offer from; nothing was offered',
  shallow: 'this clone is shallow; nothing was offered',
  partial: 'this clone is partial; nothing was offered',
  no_base: "coroh does not know which commits the host has: fetch the host's commits first (mcp__coroh__code_fetch), then offer again",
  bad_commit: 'that is not a commit in this repository; give the full 40-character id, or leave it out for the current HEAD',
  nothing_new: 'the host already has that commit; nothing was offered',
  too_many: 'that would send more than 1000 commits the host does not have; nothing was offered',
  unrelated: "that commit does not build on the host's history; nothing was offered",
  too_big: "that offer is over coroh's bounds for one offer; nothing was offered",
  offers_full: 'four of your offers are still open; withdraw one first',
  not_on_branch:
    'that commit is not on a branch here (a stash, or a commit no branch holds); only committed work on a branch is offered, so commit it first',
  other_folder:
    "this session's folder is not in this repository or one of its worktrees; give the full 40-character id of the commit to offer",
  already_taken: 'the host already took that commit; nothing was offered',
  local: 'the offer failed on this machine (its repository or disk); nothing was offered',
}
export const OFFER_OTHER = 'the offer could not be made just now; try again'
/** The codes a preview answers about the commit, with the source still named: the switch can go on. */
const ABOUT_THE_COMMIT = ['no_base', 'nothing_new', 'too_many', 'unrelated', 'too_big', 'bad_commit', 'not_on_branch']
/** Each state of an offer, in words. */
export const OFFER_STATES: Readonly<Record<CorohMineView['state'], string>> = {
  sent: 'sent to the host',
  listed: 'offered',
  pushing: 'being copied by the host',
  taken: 'taken by the host',
  failed: 'the host could not copy it',
  dropped: 'dropped by the host',
  refused: 'refused by the host',
  withdrawn: 'withdrawn',
}
/** Why the host refused an offer, by its code. */
export const REFUSED_WHY: Readonly<Record<string, string>> = {
  closed: 'it is not taking offers',
  too_many: 'it holds too many offers',
  rate: 'too many offers at once',
  bad: 'it did not accept the offer',
}
/** Why this machine withdrew an offer itself, by its code. */
export const WITHDRAWN_WHY: Readonly<Record<string, string>> = {
  local: 'it could not be sent from this machine',
  no_answer: 'the host did not answer it',
}
export const NOTHING_OFFERED_MINE = 'nothing is offered'
export const NO_BASE_LINE = "Fetch the host's commits first, so coroh can tell which of yours are new."
export const OFFER_TITLE = 'Offer'

/** The one row, once per room, that tells the guest's Claude `code_offer` exists. */
export const GUEST_OFFER_ROW =
  '[coroh] Your user lets this session offer commits to the host of the shared session. mcp__coroh__code_offer offers one commit, ' +
  'with the commits under it that the host does not have; the host decides whether to copy it. Use it only when your user asks. ' +
  'Whatever is committed goes with it, including .env files and project settings. Only committed work is offered; commit first.'

export const OFFER_DESCRIPTION =
  "Offer a commit of this session's repository to the host of the shared session, with the commits under it that the host does not have. " +
  'Use it only when your user asks. The host decides whether to copy it. Only committed work is offered; commit first.'
export const STATUS_DESCRIPTION =
  'How the commits this session offered to the host of the shared session stand: each offer\'s number, commit, size and state. Use it only when your user asks.'

const OFFER_SCHEMA = {
  type: 'object',
  properties: {
    commit: { type: 'string', description: "The full 40-character id of the commit to offer; leave out for the commit this session's folder is on." },
  },
  additionalProperties: false,
}
const STATUS_SCHEMA = { type: 'object', properties: {}, additionalProperties: false }

/** One tool, its name and options written out at the call (so `claude plugin validate` reads them). */
function registerOne($: $T, name: GuestOfferName) {
  switch (name) {
    case 'code_offer':
      return $.tool.register({ name: 'code_offer', description: OFFER_DESCRIPTION, inputSchema: OFFER_SCHEMA, isDeferred: false })
    case 'code_offer_status':
      return $.tool.register({ name: 'code_offer_status', description: STATUS_DESCRIPTION, inputSchema: STATUS_SCHEMA, isReadOnly: true, isDeferred: false })
  }
}

// ---- The view of the daemon's values ---------------------------------------------------------

const MINE_STATES = ['sent', 'listed', 'pushing', 'taken', 'failed', 'dropped', 'refused', 'withdrawn'] as const
const offerNumber = (v: unknown): number | undefined => (typeof v === 'number' && Number.isInteger(v) && v >= 1 && v <= 0xffff_ffff ? v : undefined)

function mineOf(v: any): CorohMineView | undefined {
  const n = offerNumber(v?.n)
  const tip = hex40(v?.tip)
  const base = hex40(v?.base)
  const state = MINE_STATES.find(s => s === v?.state)
  if (n === undefined || !tip || !base || !state) return undefined
  const code = word(v.code)
  return { n, tip, base, commits: count(v.commits) ?? 0, settings: count(v.settings) ?? 0, state, ...(code ? { code } : {}) }
}

/** `offer` of a guest's /v1/state (or an `offer` event's body) as the pane keeps it; `kept`'s no-base note carries over. */
export function guestOfferFromState(o: any, kept?: CorohGuestOfferView): CorohGuestOfferView | undefined {
  if (!o || typeof o !== 'object' || Array.isArray(o)) return undefined
  const source = o.source === 'repo' || o.source === 'copy' ? (o.source as 'repo' | 'copy') : undefined
  const seen = new Set<number>()
  const list = (Array.isArray(o.list) ? (o.list as unknown[]) : [])
    .map(mineOf)
    .filter((x): x is CorohMineView => !!x && !seen.has(x.n) && (seen.add(x.n), true))
    .sort((a, b) => a.n - b.n)
    .slice(-64)
  return {
    allow: o.allow === true,
    hostOpen: o.host_open === true,
    canAllow: o.can_allow === true,
    ...(source ? { source } : {}),
    list,
    ...(kept?.noBase ? { noBase: true } : {}),
  }
}

/** A guest feed `offer` event applied to the view. */
export function applyGuestOfferEvent(e: any): (v: CorohRoomView) => CorohRoomView {
  return v => {
    if (v.role !== 'guest' || v.state === 'ended') return v
    const guestOffer = guestOfferFromState(e, v.guestOffer)
    return guestOffer ? { ...v, guestOffer } : v
  }
}

/** Open offers: still on the host's side, or about to be. */
export function isOpen(m: CorohMineView): boolean {
  return m.state === 'sent' || m.state === 'listed' || m.state === 'pushing' || m.state === 'failed'
}

const commitsText = (n: number) => (n === 1 ? '1 commit' : `${n} commits`)

/** An offer's state in words (a refusal with why). */
export function stateWords(m: CorohMineView): string {
  const words = OFFER_STATES[m.state]
  if (m.state === 'refused' && m.code && Object.hasOwn(REFUSED_WHY, m.code)) return `${words} (${REFUSED_WHY[m.code]})`
  if (m.state === 'withdrawn' && m.code && Object.hasOwn(WITHDRAWN_WHY, m.code)) return `${words} (${WITHDRAWN_WHY[m.code]})`
  return words
}

/** One offer as `code_offer_status` and `/coroh offer` say it: own values and fixed words. */
export function mineLine(m: CorohMineView): string {
  return `offer ${m.n} · ${m.tip.slice(0, 7)} · ${commitsText(m.commits)} · ${stateWords(m)}`
}

/** One offer as the pane draws it. */
export function paneMineLine(m: CorohMineView): string {
  return `#${m.n} ${m.tip.slice(0, 7)} · ${commitsText(m.commits)} on ${m.base.slice(0, 7)} · ${stateWords(m)}`
}

export function mineSettingsLine(n: number): string {
  return `! includes project settings or .env files (${n === 1 ? '1 path' : `${n} paths`})`
}

function guestConn() {
  return S.mode === 'guest' ? S.conn : undefined
}

/** The view's offer read again from /v1/state. Quiet on a failure. */
export async function refreshGuestOffer($: $T): Promise<void> {
  const conn = guestConn()
  if (!conn) return
  const st = await readState($, conn)
  if (st?.role !== 'guest' || st.state !== 'joined') return
  await setRoom($, v => {
    if (!v || v.role !== 'guest' || v.state === 'ended' || !guestConn()) return v
    const guestOffer = guestOfferFromState(st.offer, v.guestOffer)
    return guestOffer ? { ...v, guestOffer } : v
  })
}

/** The no-base note set or cleared. */
async function setNoBase($: $T, on: boolean): Promise<void> {
  await setRoom($, v => {
    if (!v || v.role !== 'guest' || !v.guestOffer || !!v.guestOffer.noBase === on) return v
    const { noBase: _n, ...rest } = v.guestOffer
    return { ...v, guestOffer: on ? { ...rest, noBase: true } : rest }
  }).catch(() => undefined)
}

// ---- Registration ----------------------------------------------------------------------

const held = new Map<GuestOfferName, { dispose: () => Promise<void> }>()
const live = new Set<string>()
let chain: Promise<void> = Promise.resolve()
/** When the tools were last registered (this load's clock), for the hold below. */
let heldSince = 0
/** A re-sync is waiting out the hold. */
let holdWaiting = false
/**
 * The least time the tools stay once registered when only the host stops
 * taking offers (the switch still on, still joined): a host that turns it
 * on and off again and again makes one registration and one dispose every
 * this long at most, not one each.
 */
export const OFFER_TOOLS_HOLD_MS = 5000

function handle(name: GuestOfferName, r: { dispose: () => Promise<void> }): { dispose: () => Promise<void> } {
  live.add(name)
  return {
    dispose: async () => {
      await r.dispose()
      live.delete(name)
    },
  }
}

/** Whether this load should hold the guest's offer tools: joined, the switch on, the host taking offers. */
export function wantGuestTools(v: CorohRoomView | null | undefined): boolean {
  return S.mode === 'guest' && !!S.conn && v?.role === 'guest' && v.state === 'joined' && v.guestOffer?.allow === true && v.guestOffer.hostOpen === true
}

/**
 * Hold the two tools exactly while `wantGuestTools`. `end`: none. `reload`:
 * a name not wanted is registered again and disposed at once.
 */
export function syncGuestOfferTools($: $T, opts: { end?: boolean; reload?: boolean } = {}): Promise<void> {
  chain = chain.then(() => syncOnce($, opts)).catch(() => undefined)
  return chain
}

async function syncOnce($: $T, opts: { end?: boolean; reload?: boolean }): Promise<void> {
  const view = opts.end ? null : await getRoom($).catch(() => null)
  let want = wantGuestTools(view)
  if (!want && !opts.end && !opts.reload && held.size > 0 && view?.guestOffer?.allow === true && wantGuestTools({ ...view, guestOffer: { ...view.guestOffer, hostOpen: true } })) {
    // Only the host's side went off: keep the tools out the hold (the
    // tool.run guard answers host_closed meanwhile), then look again.
    const left = heldSince + OFFER_TOOLS_HOLD_MS - (await $.clock.now())
    if (left > 0) {
      want = true
      if (!holdWaiting) {
        holdWaiting = true
        void $.clock
          .sleep(left)
          .then(() => {
            holdWaiting = false
            return syncGuestOfferTools($)
          })
          .catch(() => {
            holdWaiting = false
          })
      }
    }
  }
  for (const name of GUEST_OFFER_TOOL_NAMES) {
    const h = held.get(name)
    if (want) {
      if (!h) {
        try {
          held.set(name, handle(name, await registerOne($, name)))
          heldSince = await $.clock.now()
        } catch {
          // Not registrable now: the next sync tries again.
        }
      }
      continue
    }
    let off = h
    held.delete(name)
    if (!off && opts.reload) {
      try {
        off = handle(name, await registerOne($, name))
      } catch {
        off = undefined
      }
    }
    try {
      await off?.dispose()
    } catch {
      // The tool.run guard answers for it.
    }
  }
  const offerTools = [...live].sort()
  let tell = false
  await setRoom($, r => {
    tell = false
    if (!r || r.role !== 'guest') return r
    const told = r.told ?? { join: false, end: false }
    const now = { ...r, offerTools }
    if (offerTools.length === 0 || r.state !== 'joined' || S.mode !== 'guest' || told.offer) return now
    tell = true
    return { ...now, told: { ...told, offer: true } }
  }).catch(() => undefined)
  if (tell) {
    $.session.append({ message: { type: 'user', content: [{ type: 'text', text: GUEST_OFFER_ROW }] } }).catch(() => undefined)
  }
}

// ---- Offering ----------------------------------------------------------------------------

/** The folders an offer or a preview names: the session's folder and coroh's data folder (for this room's copy). */
async function folders($: $T): Promise<{ work_tree?: string; data_dir?: string }> {
  let cwd: string | undefined
  try {
    const c = await $.session.cwd()
    if (typeof c === 'string' && c.startsWith('/') && !/(^|\/)\.\.?(\/|$)/.test(c)) cwd = c
  } catch {
    cwd = undefined
  }
  const dataDir = await dataFolder($)
  return { ...(cwd ? { work_tree: cwd } : {}), ...(dataDir ? { data_dir: dataDir } : {}) }
}

function fail(code: string): string {
  return Object.hasOwn(OFFER_SENTENCES, code) ? OFFER_SENTENCES[code]! : OFFER_OTHER
}

/** POST /v1/offer: the answer the tool and `/coroh offer send` give (own values and fixed words). */
async function makeOffer($: $T, commit: string | undefined): Promise<{ answer: string } | { deny: string }> {
  const conn = guestConn()
  if (!conn) return { deny: OFFER_SENTENCES.wrong_state! }
  if (commit !== undefined && !hex40(commit)) return { deny: OFFER_SENTENCES.bad_commit! }
  let r
  try {
    r = await call($, conn, 'POST', '/v1/offer', { ...(commit ? { commit } : {}), ...(await folders($)) }, 120_000)
  } catch {
    return { deny: OFFER_OTHER }
  }
  if (!r.ok) {
    const code = errorCode(r)
    if (code === 'no_base') await setNoBase($, true)
    return { deny: fail(code) }
  }
  await setNoBase($, false)
  await refreshGuestOffer($).catch(() => undefined)
  const o = r.json?.offer
  const n = offerNumber(o?.n)
  const tip = hex40(o?.tip)
  const base = hex40(o?.base)
  const commits = count(o?.commits)
  const settings = count(o?.settings) ?? 0
  if (n === undefined || !tip || !base || commits === undefined) return { deny: OFFER_OTHER }
  if (r.json?.new === false) {
    const m = mineOf(o)
    return { answer: `that commit is already offered as offer ${n} (${m ? stateWords(m) : OFFER_STATES.listed})` }
  }
  const more = settings > 0 ? ` ${settings} of the changed paths are project settings or .env files; they go with the commits.` : ''
  return {
    answer:
      `offered commit ${tip.slice(0, 7)} to the host as offer ${n}: ${commitsText(commits)} on top of the host's ${base.slice(0, 7)}. ` +
      `The host decides whether to take it; nothing was sent yet.${more}`,
  }
}

/** The status lines, from the view after a fresh read. */
async function statusAnswer($: $T): Promise<string> {
  await refreshGuestOffer($).catch(() => undefined)
  const list = (await getRoom($).catch(() => null))?.guestOffer?.list ?? []
  return list.length ? list.slice(-32).map(mineLine).join('\n') : NOTHING_OFFERED_MINE
}

// ---- The tools -----------------------------------------------------------------------

type Answer = { result: string } | { deny: string }

/** The body of the two tools' `tool.run` hook. */
export async function runGuestOfferTool($: $T, e: { tool: string } & Record<string, unknown>): Promise<Answer> {
  const v = await getRoom($).catch(() => null)
  if (S.mode !== 'guest' || !S.conn || v?.role !== 'guest' || v.state !== 'joined') return { deny: OFFER_SENTENCES.wrong_state! }
  if (!v.guestOffer?.allow) return { deny: OFFER_SENTENCES.not_allowed! }
  if (!v.guestOffer.hostOpen) return { deny: OFFER_SENTENCES.host_closed! }
  switch (e.tool) {
    case 'mcp__coroh__code_offer': {
      const c = e.commit
      if (c !== undefined && c !== null && (typeof c !== 'string' || !hex40(c))) return { deny: OFFER_SENTENCES.bad_commit! }
      const r = await makeOffer($, typeof c === 'string' ? c : undefined)
      return 'answer' in r ? { result: r.answer } : r
    }
    case 'mcp__coroh__code_offer_status':
      return { result: await statusAnswer($) }
    default:
      return { deny: OFFER_SENTENCES.wrong_state! }
  }
}

// ---- The command -----------------------------------------------------------------------

/** What a preview said of the source: its kind and folder, or why there is none. */
type Source = { ok: { source: 'repo' | 'copy'; root: string } } | { answer: string }

async function previewSource($: $T): Promise<Source> {
  const conn = guestConn()
  if (!conn) return { answer: OFFER_SENTENCES.wrong_state! }
  let r
  try {
    r = await call($, conn, 'POST', '/v1/offer/preview', await folders($), 120_000)
  } catch {
    return { answer: OFFER_OTHER }
  }
  const at = r.ok ? r.json : ABOUT_THE_COMMIT.includes(errorCode(r)) ? r.json?.error : undefined
  await setNoBase($, !r.ok && errorCode(r) === 'no_base')
  const source = at?.source === 'repo' || at?.source === 'copy' ? (at.source as 'repo' | 'copy') : undefined
  const root = typeof at?.root === 'string' && at.root.startsWith('/') ? at.root.slice(0, 4096) : undefined
  if (source && root) return { ok: { source, root } }
  return { answer: r.ok ? OFFER_OTHER : fail(errorCode(r)) }
}

const seenOf = (s: { source: string; root: string }) => JSON.stringify([s.source, s.root])

/** Why the switch can't go on from this load, or undefined. */
function blocked(v: CorohRoomView | null | undefined): string | undefined {
  if (v?.guestOffer && !v.guestOffer.canAllow && S.joinKey) return OFFER_REJOIN
  return S.joinKey ? undefined : OFFER_NO_KEY
}

/** POST /v1/offer/allow: on with the join key, off with the token. */
async function allow($: $T, on: boolean): Promise<{ ok: boolean } | { answer: string }> {
  const conn = guestConn()
  if (!conn) return { answer: OFFER_SENTENCES.wrong_state! }
  if (on && !S.joinKey) return { answer: OFFER_NO_KEY }
  try {
    const r = await call($, conn, 'POST', '/v1/offer/allow', on ? { on: true, join_key: S.joinKey } : { on: false }, 30_000)
    if (r.ok) {
      S.pendingOffer = undefined
      S.pendingOfferPress = undefined
      const now = r.json?.allow === true
      await setRoom($, v => (v?.role === 'guest' && v.guestOffer ? { ...v, guestOffer: { ...v.guestOffer, allow: now } } : v))
      await refreshGuestOffer($).catch(() => undefined)
      await syncGuestOfferTools($)
      return { ok: now }
    }
    const code = errorCode(r)
    if (code === 'join_key') return { answer: OFFER_NO_KEY }
    if (code === 'rejoin') {
      await setRoom($, v => (v?.role === 'guest' && v.guestOffer ? { ...v, guestOffer: { ...v.guestOffer, canAllow: false } } : v))
      return { answer: OFFER_REJOIN }
    }
    return { answer: code === 'wrong_state' ? OFFER_SENTENCES.wrong_state! : `offering work did not change (${code})` }
  } catch {
    return { answer: 'offering work did not change (the daemon did not answer)' }
  }
}

/** Bare `/coroh offer` with the switch off: the gesture's first or second run. */
async function gesture($: $T, pending: typeof S.pendingOffer): Promise<string> {
  const v = await getRoom($).catch(() => null)
  const why = blocked(v)
  if (why) return why
  const at = await $.clock.now()
  const step = pending && pending.room === roomKey() ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    S.pendingOffer = { ...pending, at }
    return OFFER_TOO_SOON
  }
  const got = await previewSource($)
  if ('answer' in got) return got.answer
  let lead = ''
  if (pending && step === 'ok') {
    if (seenOf(got.ok) === pending.seen) {
      const on = await allow($, true)
      if ('answer' in on) return on.answer
      return on.ok ? OFFER_ON : OFFER_OFF
    }
    lead = OFFER_CHANGED
  }
  S.pendingOffer = { room: roomKey(), at: await $.clock.now(), seen: seenOf(got.ok) }
  return lead + offerConsentText(got.ok.root, got.ok.source)
}

/** A number as typed: digits only, 1 to 2^32 - 1. */
function typedN(w: string | undefined): number | undefined {
  return w !== undefined && /^[1-9][0-9]{0,9}$/.test(w) ? offerNumber(Number(w)) : undefined
}

/** POST /v1/offer/withdraw: one offer, or every open one. */
async function withdraw($: $T, n: number | 'all'): Promise<string> {
  const conn = guestConn()
  if (!conn) return OFFER_SENTENCES.wrong_state!
  try {
    const r = await call($, conn, 'POST', '/v1/offer/withdraw', n === 'all' ? { all: true } : { n }, 30_000)
    if (!r.ok) return `nothing was withdrawn (${errorCode(r)})`
    const gone = Array.isArray(r.json?.withdrawn) ? (r.json.withdrawn as unknown[]).filter(x => offerNumber(x) !== undefined).length : 0
    await refreshGuestOffer($).catch(() => undefined)
    if (gone === 0) return n === 'all' ? 'no offer was open; nothing was withdrawn' : `offer ${n} is not open; nothing was withdrawn`
    return n === 'all' ? `withdrew ${gone === 1 ? '1 offer' : `${gone} offers`}` : `withdrew offer ${n}`
  } catch {
    return 'nothing was withdrawn (the daemon did not answer)'
  }
}

/**
 * `/coroh offer` and its forms (register.tsx has checked the origin for all
 * but `offer off` and `offer withdraw <n>|all`). Only bare can be a step of
 * the gesture; every other form ends a pending first step.
 */
export async function offerVerb($: $T, words: readonly string[]): Promise<string> {
  const pending = S.pendingOffer
  S.pendingOffer = undefined
  if (S.mode === 'host') return OFFER_NOT_GUEST
  const v = await getRoom($).catch(() => null)
  if (!guestConn() || v?.role !== 'guest' || v.state !== 'joined') return OFFER_SENTENCES.wrong_state!
  if (words.length === 0) return v.guestOffer?.allow ? statusAnswer($) : gesture($, pending)
  if (words.length === 1 && words[0] === 'off') {
    const off = await allow($, false)
    return 'answer' in off ? off.answer : OFFER_OFF
  }
  if (words[0] === 'send' && words.length <= 2) {
    if (!v.guestOffer?.allow) return OFFER_NOT_ON
    const r = await makeOffer($, words[1])
    return 'answer' in r ? r.answer : r.deny
  }
  if (words[0] === 'withdraw' && words.length === 2) {
    if (words[1] === 'all') return withdraw($, 'all')
    const n = typedN(words[1])
    if (n !== undefined) return withdraw($, n)
  }
  return OFFER_USAGE
}

// ---- The pane's buttons ------------------------------------------------------------------------

async function note($: $T, notice: string): Promise<void> {
  await setRoom($, v => (v ? { ...v, notice } : v))
}

/**
 * The `offer-allow` switch. Off → on: the first press shows what it exposes
 * (nothing posted); the second, one second to five minutes later, with the
 * same source and folder, posts it on with the join key. On → off: one press.
 */
export async function offerAllowPress($: $T): Promise<void> {
  if (!guestConn()) return
  await cancelPending($, 'offer-allow')
  const v = await getRoom($)
  if (v?.role !== 'guest' || v.state !== 'joined' || !v.guestOffer) return
  if (v.guestOffer.allow) {
    S.pendingOfferPress = undefined
    const off = await allow($, false)
    await note($, 'answer' in off ? off.answer : OFFER_OFF)
    return
  }
  const why = blocked(v)
  if (why) {
    await note($, why)
    return
  }
  const pending = S.pendingOfferPress
  S.pendingOfferPress = undefined
  const at = await $.clock.now()
  const step = pending && pending.room === roomKey() ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    S.pendingOfferPress = { ...pending, at }
    return
  }
  const got = await previewSource($)
  if ('answer' in got) {
    await note($, got.answer)
    return
  }
  if (pending && step === 'ok' && seenOf(got.ok) === pending.seen) {
    const on = await allow($, true)
    await note($, 'answer' in on ? on.answer : on.ok ? 'offering work is on' : 'offering work is off')
    return
  }
  const lead = pending && step === 'ok' ? OFFER_CHANGED_PRESS : ''
  const text = lead + offerPressText(got.ok.root, got.ok.source)
  S.pendingOfferPress = { room: roomKey(), text, at, seen: seenOf(got.ok) }
  await note($, text)
}

/** An offer's Withdraw: one press, the token is enough. */
export async function offerWithdrawPress($: $T, n: number): Promise<void> {
  await cancelPending($)
  if (!guestConn()) return
  await note($, await withdraw($, n))
}
