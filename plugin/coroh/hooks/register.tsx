import type { Register } from 'claude-code'

// First, for its side effect: it gives the status row its words.
import './status'
import { appendStored, armCapture, captureAppend, captureStatus, captureTurnEnd, resumeCapture, startCapture, stopCapture } from './capture'
import { runCloneTool } from './clone'
import { call, daemonStart, daemonStop, ensureDaemon, errorCode, guestRepo, readState, repoFolders, resolveBin, trust } from './daemon'
import type { Bin } from './daemon'
import { announce, freshRows } from './events'
import { roomFromState, startFeed } from './feed'
import type { Transport } from './feed'
import { guestJoined, loadTail } from './guest'
import { runCodeTool } from './guestcode'
import { runGuestOfferTool } from './guestoffer'
import { clearLink, closeEnded, endRoom, kickByName, putInvite } from './host'
import { install } from './install'
import { LIMIT_USAGE, limitAnswer, parseLimit, setLimit } from './limit'
import { drawBand, drawJoin } from './join'
import { runHostOfferTool, syncHostOfferTools } from './offers'
import { drawDots, drawPlaced } from './placed'
import { dropPort, forwardCommand } from './ports'
import { READ_FAILED, allowTool, inRoom, runSessionTool, syncSessionTools } from './session'
import {
  IDENTITY_NAME,
  PANE_OPEN,
  PANE_UI,
  PERSON_ORIGINS,
  S,
  dropPending,
  getLink,
  getRoom,
  isIdentityName,
  isLive,
  newGrantKey,
  scrollPane,
  setChat,
  setLink,
  setPaneUi,
  setRoom,
  setRows,
} from './shared'
import type { $T, Conn } from './shared'
import { drawToolRow } from './toolrows'
import { drawPane } from './view'
import { submitWithUpdates } from './watch'

// coroh: share a Claude Code session over iroh (docs/co-clauding-plan.md,
// Phase 2). The mod is a client of the local `coroh daemon` (HTTP over its
// Unix socket); the daemon holds the room.
//
//   /coroh share [--as <identity>]          open a room for this session (copies the invite)
//   /coroh join <ticket> [--as <identity>]  ask to join someone's room (the pane shows the code)
//   /coroh lock | unlock    host: refuse or allow new requests
//   /coroh kick <name>      host: remove the one guest of that name
//   /coroh forward <port>   host: share a port on this machine's loopback (asks first)
//   /coroh forward off [<port>]  host: stop sharing one port, or every port
//   /coroh forward          host: list the ports shared
//   /coroh limit [<size> | off | default]  this side's size warning for the room: say it, raise it, take it away, or put it back
//   /coroh stop             end this session's room, or leave one (asks the person first when others would lose something)
//   /coroh trust            trust the binary override the last share or join answer named
//   /coroh install          download the pinned coroh binary (asks twice)
//   /coroh say <text>       refused: chat goes through the pane
//
// `--as <identity>` (or `--as=<identity>`) names one of the person's own saved
// coroh identities to share or join as (default: the default identity); the
// mod never creates one, and the identity shown is the daemon's, never the
// typed word.
//
// Nothing happens while this session neither shares nor is a guest: every
// hook first runs `init` (which reads only `link` from $.state), then passes
// straight through. Every command answer is for the person alone
// (isTextDisplayOnly, no context), a fixed sentence plus host-owned values,
// never peer text and never the typed arguments: whatever is typed after
// `/coroh` reaches the model anyway (DESIGN.md §12). share, join, trust,
// install, unlock, forward (except `forward` and `forward off [<port>]`) and
// limit (except `limit` and `limit default`) run only from the person's own Enter or Remote Control (`e.origin`), never
// from a channel, a peer, a schedule or a plugin. Sharing code, allowing
// clones, offers and an agent's worktrees have no verb: each is a pane Button
// or a tool of the Claude that needs it.
//
// Code sharing (code.ts): guests in the same repository get the host's
// commits and uncommitted changes from the start, with no step on either
// side. The host's two switches only narrow that; turning one back on is one
// step of the person's own, with the share's key. A guest who is not in the
// repository gets nothing of it until the person ticks the pane's one box,
// `allow full clones`, for the whole room.
//
// Shared ports (ports.ts): `/coroh forward <port>` of the person's asks in a
// dialog (ask.ts) and shares on their yes, with the share's key; the pane's
// Ports section lists them, each with a one-press Stop (`port-stop:<port>`),
// and `/coroh forward off [<port>]` stops them from any origin. Unrelated to
// the pane's `→ Claude` button for a chat line (`fwd:<seq>`, host.ts).
//
// Capture (capture.ts) hears doors `prompt` and `response` only, after the
// rest of the hook chain has stored the row; the door `tool-result` is never
// hooked. The panes (view.tsx, actions in host.ts; the join dialog, join.tsx)
// are the only route for chat, pairing codes and moderation. No answer holds
// the ticket: `/coroh share` puts the invite on the person's clipboard.
//
// Everyone's own Claude, the host's and each guest's, has the same six
// tools while in the room (session.ts): `note` posts a line to the others,
// `session_search` and `session_read` read what the others' sessions shared,
// framed by this session's own daemon; `watch`, `unwatch` and `updates`
// (watch.ts) say what it wants to hear about and read what came. That also
// goes in beside the person's next prompt (`prompt.submit`), and nothing the
// others do ever starts a turn. They are taken off on every end path.
// One fixed appended row per room says when to use them, and a guest's Claude
// is told of the end by another (guest.ts); never a prompt section. While
// the host shares its code up to four more (guestcode.ts) read its
// uncommitted changes, fetch its commits, and clone its repository into a
// folder the guest's Claude chooses (clone.ts), with one fixed row once per
// room; the join names the session's own repository
// (`$.session.repo()`) for the fetch.
//
// The host's shared ports, guest side (guestports.ts): the guest pane lists
// the ports the host offers, each with an Open that names the local port it
// will take; only the person's press opens one, with the key this load made
// at `/coroh join` (`join_key`, held in memory only). Close is one press.
// No tool, no row and no command answer tells the guest's Claude of them.
//
// Offering work back (offers.ts, guestoffer.ts; DESIGN.md §10): a guest's
// Claude may offer the host commits, and the host's Claude may copy one in as
// a ref under refs/coroh/, nothing merged or checked out, each when its user
// asks. Nothing turns it on: the host takes offers while it shares its code,
// and a guest offers from the same repository (or its clone of it). The tools exist
// only while they can work, each set with one fixed row once per room; the
// host's model reads a guest's offer only inside the daemon's `<coroh-offer>`
// blocks.

/**
 * Whether text typed as `/coroh say <text>` stays out of every model request,
 * per lane: `idle` typed with no turn running, `busy` typed while a turn runs
 * (queued, or run at once with `immediate`).
 *
 * Observed by crates/coroh-cli/tests/chat_leak.rs on Claude Code 2.1.353,
 * 2026-12-19 (DESIGN.md §12): on every lane the next model request carries
 * the typed line (`<command-args>say …</command-args>`), so both are false
 * and the pane's chat box is the only chat route. Revisit both values
 * whenever that test fails.
 *
 * The mod cannot cheaply tell which lane a command arrived on, so if either
 * lane is false, `say` refuses on both.
 */
const TYPED_SAY_OK = { idle: false, busy: false } as const

const SAY_OK = TYPED_SAY_OK.idle && TYPED_SAY_OK.busy

// The engine draws an answer under the plugin's name ("coroh: …"), so the
// texts carry no prefix of their own. NOT_SHARING's token lets the probe
// find that answer in a request, should one ever carry it.
export const NOT_SHARING = 'not sharing (COROH-ANSWER-7Q)'
export const USE_PANE = 'use the chat box in the coroh pane'
export const USAGE =
  'usage: /coroh share [--as <identity>] | join <ticket> [--as <identity>] | lock | unlock | kick <name> | forward [<port> | off [<port>]] | limit [<size> | off | default] | stop | trust | install'
export const SHARE_USAGE = 'usage: /coroh share [--as <identity>]'
export const JOIN_USAGE = 'usage: /coroh join <ticket> [--as <identity>]'
export const BAD_IDENTITY_NAME =
  'that is not a coroh identity name (1 to 32 letters, digits, ".", "_" or "-", not starting with "." or "-"); nothing was done'
export const UNKNOWN_IDENTITY =
  'you have no coroh identity of that name; nothing was done. In a terminal, `coroh id new <name>` makes one and `coroh id ls` lists yours.'
export const NO_DEFAULT_IDENTITY =
  'coroh found no default identity; nothing was done. In a terminal, `coroh id new <name>` makes one and `coroh id default <name>` picks one; or name one with --as <name>.'
export const IDENTITY_FAILED = 'coroh could not load that identity; nothing was done'
export const AS_TOO_OLD = 'this coroh binary does not know --as; the room was closed and nothing is shared or joined'
export const AS_NOT_APPLIED = 'this session already has a room, so --as was not applied: /coroh stop first to change identity.'

/** The fixed sentence for a daemon's identity refusal, if `code` is one. */
function identityRefusal(code: string): string | undefined {
  switch (code) {
    case 'unknown_identity':
      return UNKNOWN_IDENTITY
    case 'no_identity':
      return NO_DEFAULT_IDENTITY
    case 'identity_failed':
      return IDENTITY_FAILED
    case 'bad_identity':
      return BAD_IDENTITY_NAME
    default:
      return undefined
  }
}

/**
 * The words after `share` or `join`: at most one `--as <name>` (or
 * `--as=<name>`) anywhere, the rest in `rest`. A missing or second `--as`,
 * or any other `--` word, is `usage`; a name that is not an identity name
 * is `bad_name`.
 */
export function parseAs(words: readonly string[]): { as?: string; rest: string[] } | 'usage' | 'bad_name' {
  let as: string | undefined
  let bad = false
  const rest: string[] = []
  for (let i = 0; i < words.length; i++) {
    const w = words[i]!
    let name: string | undefined
    if (w === '--as') {
      name = words[++i]
      if (name === undefined) return 'usage'
    } else if (w.startsWith('--as=')) {
      name = w.slice('--as='.length)
      if (!name) return 'usage'
    } else if (w.startsWith('--')) {
      return 'usage'
    } else {
      rest.push(w)
      continue
    }
    if (as !== undefined || bad) return 'usage'
    if (IDENTITY_NAME.test(name)) as = name
    else bad = true
  }
  if (bad) return 'bad_name'
  return as === undefined ? { rest } : { as, rest }
}

/** The identity a daemon answer or state names, when it is an identity name. */
const identityOf = (v: any): string | undefined => (isIdentityName(v?.identity_name) ? v.identity_name : undefined)

/** Attach to a live room: `AS_NOT_APPLIED` first when a typed `--as` is not the room's identity. */
function attachPrefix(as: string | undefined, st: any): string {
  return as !== undefined && identityOf(st) !== as ? `${AS_NOT_APPLIED} ` : ''
}

/**
 * The verbs that need PERSON_ORIGINS (they trust a binary, approve a
 * download, open, join or unlock a room, share a port or raise the size warning): from a channel
 * message, a peer session, a schedule, another plugin's `$.command.run`, the
 * SDK or an unstamped line each gets FROM_PERSON_ONLY and changes nothing.
 * The rest only read, narrow or end a room. `forward` shares a port, save its forms bare (the list, which only
 * reads) and `off` with at most one word after it (which only narrows). `limit` lets
 * bigger transfers in, save bare (it says where it stands) and `default`.
 */
const PERSON_VERBS: readonly string[] = ['share', 'join', 'trust', 'install', 'unlock', 'forward', 'limit']
export const FROM_PERSON_ONLY = 'only you, typing it, can run that /coroh command; nothing was done'

const DESCRIPTION = 'Share this session with people over iroh'
const HINT = 'share | join <ticket> | forward <port> | limit <size> | stop'

/** `session.end` reasons that end the room (sharing is consent for one conversation). */
const STOP_REASONS = ['clear', 'resume', 'logout', 'prompt_input_exit']

type Answer = { text: string; isTextDisplayOnly: true }
const answer = (text: string): Answer => ({ text, isTextDisplayOnly: true as const })

let initOnce: Promise<void> | undefined

/** The ticket of a /v1/state answer, into module memory for the pane (never $.state). */
function keepTicket(st: any): void {
  if (typeof st?.room?.ticket === 'string') S.ticket = st.room.ticket
}

/**
 * Decide the mode from $.state alone: no `link` is `off`. A `link` (a reload
 * while sharing) restores the role at once and re-attaches in the
 * background (`reattach`).
 */
function init($: $T): Promise<void> {
  initOnce ??= (async () => {
    let held
    try {
      held = await getLink($)
    } catch {
      held = null
    }
    if (!held) {
      S.mode = 'off'
      return
    }
    const view = await getRoom($).catch(() => null)
    S.mode = view?.role === 'guest' ? 'guest' : 'host'
    reattach($, held.cursor, held.transport, held.session).catch(() => undefined)
  })()
  return initOnce
}

/**
 * After a reload: `daemon start` again (idempotent; it hands back the
 * token), read the state, and resume the view and the feed from the cursor
 * `link` kept; an `idle` or `ended` daemon means the room is gone. Every
 * way out that drops the room is `clearLink` with `reload`: a guest's tools,
 * which this load never held, are registered again and disposed at once.
 */
async function reattach($: $T, cursor: number, transport: Transport, session: string): Promise<void> {
  const drop = () => clearLink($, { reload: true })
  try {
    // An untrusted override is dropped here, unnamed: nothing arms `/coroh trust`.
    const resolved = await resolveBin($)
    if ('answer' in resolved || (await $.session.id()) !== session) {
      await drop()
      await setRoom($, v => (v ? { ...v, state: 'ended', notice: 'the room could not be found again after a reload' } : v))
      return
    }
    const bin = resolved.bin
    const started = await daemonStart($, bin)
    if ('answer' in started) {
      await drop()
      return
    }
    const st = await readState($, started.conn)
    const live = st && (st.state === 'hosting' || ['connecting', 'pending', 'need_code', 'joined'].includes(st.state))
    if (!live) {
      await daemonStop($, bin)
      await drop()
      await setRoom($, v => (v ? { ...v, state: 'ended', requests: [], exposure: [], notice: 'the room ended while the mod reloaded' } : v))
      return
    }
    S.conn = started.conn
    S.bin = bin.path
    S.binOverride = bin.isOverride
    S.mode = st.role === 'guest' ? 'guest' : 'host'
    keepTicket(st)
    // What the daemon does not hold (capture's health, `told`) is carried over from the kept view.
    const kept = await getRoom($).catch(() => null)
    const view = roomFromState(st, bin.path, undefined, kept)
    await setRoom($, () => view)
    await startFeed($, cursor, transport)
    if (S.mode === 'host') {
      await resumeCapture($, st)
      await loadTail($)
      await syncSessionTools($)
      // An earlier load may have held the offer tools; offers may be closed now.
      await syncHostOfferTools($, { reload: true })
    } else await guestJoined($, { reload: true, resume: st })
  } catch {
    await drop().catch(() => undefined)
  }
}

/** A fresh room: the conn, the mode, the view, `link`, the pane, the feed from after=0. */
async function begin($: $T, role: 'host' | 'guest', conn: Conn, bin: Bin, st: any): Promise<void> {
  S.conn = conn
  S.bin = bin.path
  S.binOverride = bin.isOverride
  S.mode = role
  dropPending()
  keepTicket(st)
  const view = { ...roomFromState(st, bin.path), since: await $.clock.now() }
  await setRoom($, () => view)
  await setChat($, () => [])
  await setRows($, () => [])
  await setPaneUi($, () => PANE_UI)
  freshRows()
  const sid = await $.session.id()
  await setLink($, () => ({ socket: conn.socket, session: sid, cursor: 0, transport: 'stream' as const }))
  try {
    await $.ui.open(PANE_OPEN)
  } catch {
    // Another surface or plugin holds it; /coroh share can be typed again.
  }
  // The pane opens at its oldest row; once at the end it follows the end (the newest rows).
  await scrollPane($, 'end')
  await startFeed($, 0)
  if (role === 'guest') await guestJoined($).catch(() => undefined)
  else {
    await syncSessionTools($)
    await syncHostOfferTools($)
  }
}

/** Reattach to this session's live room after `ensureDaemon` found it. */
async function attach($: $T, role: 'host' | 'guest', conn: Conn, bin: Bin, st: any): Promise<void> {
  S.conn = conn
  S.bin = bin.path
  S.binOverride = bin.isOverride
  S.mode = role
  dropPending()
  keepTicket(st)
  const kept = await getRoom($).catch(() => null)
  // A guest's `told` is carried over only from a view of this live room.
  const same = kept?.role === role && (role === 'host' || kept.state !== 'ended')
  const view = roomFromState(st, bin.path, undefined, same ? kept : undefined)
  await setRoom($, () => view)
  const sid = await $.session.id()
  const held = await getLink($)
  const cursor = held?.cursor ?? 0
  await setLink($, () => ({ socket: conn.socket, session: sid, cursor, transport: held?.transport ?? ('stream' as const) }))
  try {
    await $.ui.open(PANE_OPEN)
  } catch {
    // As above.
  }
  await scrollPane($, 'end')
  await startFeed($, cursor, held?.transport ?? 'stream')
  if (role === 'guest') await guestJoined($, { resume: st }).catch(() => undefined)
  else {
    await loadTail($)
    await syncSessionTools($)
    await syncHostOfferTools($)
  }
}

export const SHARING_COPIED = "Sharing. Invite copied: paste it to whoever you're pairing with."
export const SHARING_NOT_COPIED = 'Sharing. The invite could not be copied from here: press Copy in the coroh pane.'
export const COPIED_AGAIN = 'Already sharing. Invite copied again.'
export const ALREADY_SHARING = 'Already sharing. Press Copy in the coroh pane for the invite.'

/**
 * A resolveBin answer as a command answer to the person: an untrusted
 * override it names is what a following `/coroh trust` trusts. Only the
 * person's own `/coroh share` and `/coroh join` call this; a re-attach after
 * a reload shows no answer, so it arms nothing.
 */
function named(r: { answer: string; untrusted?: string }): string {
  if (r.untrusted) S.pendingTrust = r.untrusted
  return r.answer
}

async function share($: $T, as?: string): Promise<string> {
  const resolved = await resolveBin($)
  if ('answer' in resolved) return named(resolved)
  const bin = resolved.bin
  const got = await ensureDaemon($, bin, 'share')
  if ('answer' in got) return got.answer
  if ('attach' in got) {
    await attach($, 'host', got.conn, bin, got.state)
    await resumeCapture($, got.state).catch(() => undefined)
    return attachPrefix(as, got.state) + ((await putInvite($)) ? COPIED_AGAIN : ALREADY_SHARING)
  }
  const conn = got.ready
  // The share point: the newest transcript row now. Nothing before it is
  // ever read for sending.
  let anchor: string | undefined
  try {
    const last = await $.session.messages({ last: 1 })
    const id = Array.isArray(last) ? last.at(-1)?.uuid : undefined
    if (typeof id === 'string' && /^[\x21-\x7e]{1,128}$/.test(id)) anchor = id
  } catch {
    anchor = undefined
  }
  // Capture is armed from here on (capture.ts): every row after the anchor
  // is queued, none before it is ever read for sending.
  // The repository whose code guests in it get (the daemon opens it).
  const folders = await repoFolders($)
  // Only this load holds it (S.grantKey): turning code sharing back on needs it.
  const grantKey = newGrantKey()
  armCapture()
  let r
  try {
    r = await call(
      $,
      conn,
      'POST',
      '/v1/share',
      { ...(anchor === undefined ? {} : { anchor }), ...folders, grant_key: grantKey, ...(as ? { as } : {}) },
      30_000,
    )
  } catch {
    stopCapture()
    return 'the coroh daemon did not answer the share'
  }
  if (!r.ok) {
    stopCapture()
    const refused = identityRefusal(errorCode(r))
    if (refused) return refused
    const msg = typeof r.json?.error?.message === 'string' ? `: ${r.json.error.message.slice(0, 300)}` : ''
    return `the share failed (${errorCode(r)})${msg}`
  }
  // An older binary ignores `as` and would share as the default identity.
  if (as !== undefined && r.json?.identity_name !== as) {
    stopCapture()
    await call($, conn, 'POST', '/v1/stop', { reason: 'stop' }, 5000).catch(() => undefined)
    return AS_TOO_OLD
  }
  const read = await readState($, conn)
  const st = read ?? { role: 'host', state: 'hosting', room: { ticket: r.json?.ticket } }
  if (typeof st?.room?.ticket !== 'string' && typeof r.json?.ticket === 'string') st.room = { ...st.room, ticket: r.json.ticket }
  S.grantKey = grantKey
  try {
    await begin($, 'host', conn, bin, st)
  } catch (err) {
    stopCapture()
    throw err
  }
  await startCapture($).catch(() => undefined)
  const copied = await putInvite($)
  await announce($, { kind: 'shared', ...(copied ? { copied: true } : {}) }).catch(() => undefined)
  return copied ? SHARING_COPIED : SHARING_NOT_COPIED
}

async function join($: $T, ticket: string, as?: string): Promise<string> {
  if (!ticket) return JOIN_USAGE
  const resolved = await resolveBin($)
  if ('answer' in resolved) return named(resolved)
  const bin = resolved.bin
  const got = await ensureDaemon($, bin, 'join')
  if ('answer' in got) return got.answer
  if ('attach' in got) {
    await attach($, 'guest', got.conn, bin, got.state)
    const name = identityOf(got.state)
    return (
      attachPrefix(as, got.state) +
      'this session is already a guest in a room: the coroh pane shows it' +
      (name ? `\nYou are in the room as the coroh identity ${name}.` : '')
    )
  }
  const conn = got.ready
  // The guest's own repository, for code_fetch (read now; the daemon opens it).
  const repo = await guestRepo($)
  // Only this load holds it (S.joinKey): opening a shared port needs it.
  const joinKey = newGrantKey()
  let r
  try {
    r = await call($, conn, 'POST', '/v1/join', { ticket, ...repo, join_key: joinKey, ...(as ? { as } : {}) })
  } catch {
    return 'the coroh daemon did not answer the join'
  }
  if (!r.ok) {
    const code = errorCode(r)
    return identityRefusal(code) ?? (code === 'bad_ticket' ? 'that is not a coroh ticket' : `the join failed (${code})`)
  }
  // An older binary ignores `as` and would join as the default identity.
  if (as !== undefined && r.json?.identity_name !== as) {
    await call($, conn, 'POST', '/v1/stop', { reason: 'stop' }, 5000).catch(() => undefined)
    return AS_TOO_OLD
  }
  S.joinKey = joinKey
  const read = await readState($, conn)
  const st = read ?? { role: 'guest', state: 'connecting' }
  await begin($, 'guest', conn, bin, st)
  const name = identityOf(r.json) ?? identityOf(read)
  return JOINING + (name ? `\nYou are joining as the coroh identity ${name}.` : '')
}

export const JOINING =
  'Asking to join. Read the code in the coroh pane to the host. Once you are in, ' +
  "everyone there sees your prompts and your Claude's notes and replies, your Claude can read the session and the host's code, " +
  'and each Claude is told when both change the same file.'

export const LOCKED = 'the room is locked: no one new can ask to join'
/** Locking stops new joins only (plan §2.4 rule 3). */
export const LOCKED_CODE = `${LOCKED}. Guests already in keep reading the code you share: the coroh pane's Room view stops that.`

async function lock($: $T, locked: boolean): Promise<string> {
  if (S.mode !== 'host' || !S.conn) return 'not sharing'
  try {
    const r = await call($, S.conn, 'POST', '/v1/lock', { locked })
    if (!r.ok) return `the room did not change (${errorCode(r)})`
  } catch {
    return 'the coroh daemon did not answer'
  }
  if (!locked) return 'the room is unlocked: anyone with the ticket can ask to join again'
  const grant = (await getRoom($).catch(() => null))?.code?.grant
  return grant?.commits || grant?.uncommitted ? LOCKED_CODE : LOCKED
}

async function run($: $T, args: string, origin: string): Promise<string> {
  const [verb = '', ...rest] = args.trim().split(/\s+/).filter(Boolean)
  // `kick` takes the rest of the line as the name (a name may hold spaces).
  const tail = args.trim().slice(verb.length).trim()
  const narrowing =
    (verb === 'forward' && (rest.length === 0 || (rest[0] === 'off' && rest.length <= 2))) || (verb === 'limit' && ['', 'default'].includes(tail))
  if (PERSON_VERBS.includes(verb) && !narrowing && !PERSON_ORIGINS.includes(origin)) return FROM_PERSON_ONLY
  // A question about a port is for the next thing the person does.
  if (verb !== 'forward') await dropPort($)
  switch (verb) {
    case 'say':
      return SAY_OK ? NOT_SHARING : USE_PANE
    case 'share': {
      const p = parseAs(rest)
      if (p === 'usage' || (p !== 'bad_name' && p.rest.length > 0)) return SHARE_USAGE
      if (p === 'bad_name') return BAD_IDENTITY_NAME
      return share($, p.as)
    }
    case 'join': {
      const p = parseAs(rest)
      if (p === 'usage' || (p !== 'bad_name' && p.rest.length !== 1)) return JOIN_USAGE
      if (p === 'bad_name') return BAD_IDENTITY_NAME
      return join($, p.rest[0]!, p.as)
    }
    case 'lock':
      return lock($, true)
    case 'unlock':
      return lock($, false)
    case 'kick':
      return kickByName($, tail)
    case 'forward':
      return forwardCommand($, rest, { origin })
    case 'limit': {
      const to = parseLimit(tail)
      if (to === undefined) return LIMIT_USAGE
      return to === 'show' ? limitAnswer($) : setLimit($, to, PERSON_ORIGINS.includes(origin) ? { person: true } : undefined)
    }
    case 'stop':
      return endRoom($, { origin })
    case 'trust':
      return trust($)
    case 'install':
      return install($)
    default:
      return USAGE
  }
}

export const register: Register = (on, options) => {
  S.options = {
    bin_path: typeof options.bin_path === 'string' ? options.bin_path : '',
    chimes: options.chimes !== false,
  }

  on('session.start', async ($, e, next) => {
    // Always queued, never `immediate`, and no switch for it: the chat-leak
    // probe shows an immediate run's answer goes into the next model request
    // despite isTextDisplayOnly, while a queued or idle run's does not. The
    // probe's immediate case loads a test-only fixture plugin instead
    // (crates/coroh-cli/tests/fixtures/coroh-immediate).
    await $.command.register({ name: 'coroh', description: DESCRIPTION, argumentHint: HINT })
    if (S.mode === undefined) await init($)
    return next(e)
  })

  on('session.end', async ($, e, next) => {
    if (S.mode === undefined) await init($)
    if (!isLive()) return next(e)
    // `unload` and `other` (a self-restart) leave the room to the lease.
    if (STOP_REASONS.includes(e.reason) && S.conn) {
      const conn = S.conn
      try {
        await call($, conn, 'POST', '/v1/stop', { reason: e.reason }, 800)
      } catch {
        // Best effort: the lease closes it.
      }
      await clearLink($).catch(() => undefined)
      // The next thread is in no room: no pane that looks live.
      await closeEnded($).catch(() => undefined)
    }
    return next(e)
  })

  // Capture (capture.ts) of the row as stored: `next(e)` first, so a mod
  // further down that masks a row masks it for guests too, and a row that
  // was refused (`{ deny }`) or failed (a throw, passed on as it is) is
  // never captured. The hook hands back exactly what `next` resolved to;
  // nothing is kept unless this session shares. It is matched to the doors
  // capture uses, so no other door's row reaches this module. The door
  // `tool-result` is never hooked: a hook that may run there marks every
  // tool result of every session `screened_by_plugin` (reference.md,
  // 2.1.353), and nothing a tool answered is ever sent. The `.catch` relays the row untouched (replaying `next`'s outcome), so a
  // fault in capture can neither block nor alter an append.
  on('session.append', { door: ['prompt', 'response'] }, async ($, e, next) => {
    if (S.mode === undefined) await init($)
    return appendStored(
      e,
      () => next(e),
      entry => captureAppend($, entry),
    )
  }).catch(($, e, next) => next(e))
  on('session.state', async ($, e, next) => {
    if (S.mode === undefined) await init($)
    captureStatus($, e.status)
    return next(e)
  })
  // A turn's end (capture.ts): the answer passes on exactly as `next` gave it.
  on('turn.complete', async ($, e, next) => {
    const r = await next(e)
    if (S.mode === undefined) await init($)
    captureTurnEnd($, e)
    return r
  }).catch(($, e, next) => next(e))

  // What coroh collected for this session's Claude goes in beside the
  // person's own prompt (watch.ts), and never starts one. The text, the origin
  // and the answer are left as they are; a fault lets the prompt through.
  on('prompt.submit', async ($, e, next) => {
    if (S.mode === undefined) await init($)
    return (await inRoom($)) ? submitWithUpdates($, e, next) : next(e)
  }).catch(($, e, next) => next(e))

  // Answers its own command: never calls `next`, never sets `context`, and
  // every answer is for the person alone.
  on('command.run', { command: 'coroh' }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return answer(await run($, e.args, typeof e.origin?.kind === 'string' ? e.origin.kind : ''))
  })

  // The session tools (session.ts), host's and guest's alike. They are
  // registered only while in a room; this hook is the second guard: outside
  // one a call answers the fixed `ENDED` and reads nothing. It never calls
  // `next` (the tool is this mod's own), and a fault answers a fixed error too.
  on('tool.run', {
      tool: [
        'mcp__coroh__note',
        'mcp__coroh__session_search',
        'mcp__coroh__session_read',
        'mcp__coroh__watch',
        'mcp__coroh__unwatch',
        'mcp__coroh__updates',
      ],
    }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return runSessionTool($, e as { tool: string; agentId?: string } & Record<string, unknown>)
  }).catch(() => ({ deny: READ_FAILED }))
  // Those six alone run without asking the person each time, and only in a
  // room; the code and offer tools keep the engine's own asks.
  on('tool.check', {
      tool: [
        'mcp__coroh__note',
        'mcp__coroh__session_search',
        'mcp__coroh__session_read',
        'mcp__coroh__watch',
        'mcp__coroh__unwatch',
        'mcp__coroh__updates',
      ],
    }, async ($, e, next) => {
    if (S.mode === undefined) await init($)
    return allowTool($, () => next(e))
  }).catch(($, e, next) => next(e))

  // The guest's three code tools (guestcode.ts), registered while joined by
  // what the host shares with this guest. The second guard: unless this
  // session is a joined guest whose view lets the tool, a call answers a fixed
  // sentence and reads nothing. A fault answers a fixed error too.
  on('tool.run', { tool: ['mcp__coroh__code_changes', 'mcp__coroh__code_diff', 'mcp__coroh__code_fetch'] }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return runCodeTool($, e as { tool: string } & Record<string, unknown>)
  }).catch(() => ({ deny: "the host's code could not be read just now; try again" }))

  // `code_clone` (clone.ts), registered with them while this session has no
  // checkout of the host's repository. The same second guard; the engine's
  // own ask about the call is left as it is.
  on('tool.run', { tool: 'mcp__coroh__code_clone' }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return runCloneTool($, e as unknown as Record<string, unknown>)
  }).catch(() => ({ deny: 'the copy could not be made just now; try again' }))

  // The host's three offer tools (offers.ts), registered while this session
  // hosts and shares its code. The second guard: otherwise a call
  // answers a fixed sentence and reads nothing. A fault answers a fixed error.
  on('tool.run', { tool: ['mcp__coroh__offers_list', 'mcp__coroh__offer_take', 'mcp__coroh__offer_drop'] }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return runHostOfferTool($, e as { tool: string } & Record<string, unknown>)
  }).catch(() => ({ deny: 'the offers could not be read just now; try again' }))

  // The guest's two offer tools (guestoffer.ts), registered while joined,
  // the host takes offers and there is something to offer from. The same second guard.
  on('tool.run', { tool: ['mcp__coroh__code_offer', 'mcp__coroh__code_offer_status'] }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return runGuestOfferTool($, e as { tool: string } & Record<string, unknown>)
  }).catch(() => ({ deny: 'the offer could not be made just now; try again' }))

  // Only this mod's own panes; each reads $.state and nothing else.
  on('ui.render', { component: 'Pane', requestId: 'coroh' }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return drawPane($, e)
  })
  // The join dialog, and this mod's row of the band above the prompt (join.tsx).
  on('ui.render', { component: 'Pane', requestId: 'coroh-join' }, async ($, e) => {
    if (S.mode === undefined) await init($)
    return drawJoin($, e)
  })
  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    if (S.mode === undefined) await init($)
    return (await drawBand($, e)) ?? next(e)
  })

  // Outside the panes, for the person alone: the rows placed in the
  // transcript and the dots beside the prompt (placed.tsx), and one line
  // under the row of a coroh tool that has something to say (toolrows.tsx).
  // Each reads $.state and nothing else, and none is in a model request.
  on('ui.render', { component: 'Placed' }, async ($, e, next) => (await drawPlaced($, e)) ?? next(e)).catch(($, e, next) => next(e))
  on('ui.render', { component: 'BesidePrompt' }, async ($, e, next) => {
    if (S.mode === undefined) await init($)
    return (await drawDots($, e)) ?? next(e)
  }).catch(($, e, next) => next(e))
  on('ui.render', {
      component: 'ToolUse',
      props: {
        tool: [
          'mcp__coroh__session_search',
          'mcp__coroh__session_read',
          'mcp__coroh__code_changes',
          'mcp__coroh__code_diff',
          'mcp__coroh__code_fetch',
          'mcp__coroh__code_clone',
          'mcp__coroh__code_offer',
          'mcp__coroh__offer_take',
        ],
      },
    }, async ($, e, next) => (await drawToolRow($, e, () => next(e))) ?? next(e)).catch(($, e, next) => next(e))
}
