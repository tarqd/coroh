// The coroh pane (DESIGN.md §12). Drawn from $.state and this load's module
// memory only (the ticket is `S.ticket`, never in $.state); a pane is never
// sent to a model, so names and chat text may be shown here (never in a
// command answer). Peer text is only ever given to Text. The actions behind
// the buttons are in host.ts, notes.ts and the sections' own files.
//
// One tree for everyone in the room (`drawRoom`): the host's and a guest's
// differ only in the header's last Button (`End`, `Leave`), the chat lines'
// `→ Claude` and the header's request chip. Regions, top to bottom
// (`layout`): the header (the people, the Buttons), the live lines (what
// each Claude is doing now), attention (only faults, and what cannot wait
// for the person), the body (the pane's one `overflowY="scroll"` Box: the
// timeline, timeline.tsx, or the Room view), the last notice and the chat
// Input. The terminal pins everything but the body. Every other surface
// scrolls the whole tree and is kept at its end (`scrollPane`), so there the
// faults are drawn again right above the notice.
//
// A short terminal pane (`isShort`: an inline pane on a narrow terminal)
// gets one row for each thing: one live line (another person's), one row an
// item, no first line and no rules.
//
// The view (`tab`) is the person's own choice: the `pane` atom, written by
// their press only, no daemon route, no answer. It is one Button whose label
// is the other view's name, so a press never takes away the control that
// holds the focus. A new room starts on the timeline. `scrollPane` moves the
// pane to its end (on open, the first rows, the person's own sent line, the
// `Chat` press) or to its start (the `Room` press), never from a render
// hook; a scroll that fails changes nothing.
//
// Attention, host: capture stopped, rows not shared. Join requests have a
// dialog of their own (join.tsx); here is the header's chip that opens it, and its fields only where it
// cannot be opened. Guest: the same faults; before being let in, the pairing
// code to read to the host, large, or the join-code Input; the sentence for why the room
// ended (a denial's chosen by the daemon's code; the daemon's fixed detail
// for `failed` only).
//
// The Room view, each a titled section: People (`Kick`, `Lock` for the
// host), Repositories (code.ts, guestcode.ts), Watching (what every Claude
// asked to hear about, with `Remove` on one's own), Offers, Ports, Invite (the
// whole `/coroh join` line), Details (one's own identity, an override's
// path, and under `What is shared` the daemon's standing sentences). Every
// Button's key carries the id it acts on (`kick:<peer>`, `reject:<peer>`,
// `clones:<n>`, `fwd:<seq>`, `note:<seq>`, `port-stop:<port>`, `watch-remove:<id>`),
// never a name; `fwd:` is only ever a chat line's `→ Claude`.
//
// The Inputs are the only way chat or a code leaves this mod: text typed
// after `/coroh` reaches the model (DESIGN.md §12), text typed here does
// not. Each sends exactly what was typed to its route.

import type { RenderChildren, RenderInput } from 'claude-code'

import { CLONES_NEED_COMMITS, activityText, askedText, clonedText, clonesPress, codePress, nameOf, reasonText } from './code'
import { sendCode } from './guest'
import {
  GUEST_PORTS_NOTE,
  NAMED_LABEL,
  NO_JOIN_KEY,
  PLAIN_LABEL,
  PORTS_REJOIN,
  lastErrorLine,
  namedLink,
  offeredLine,
  openLabel,
  openedLine,
  plainLink,
  portClosePress,
  portCopyPress,
  portOpenPress,
} from './guestports'
import {
  NO_BASE_LINE,
  OFFER_TITLE,
  hasSource,
  isOpen,
  mineSettingsLine,
  offerWithdrawPress,
  paneMineLine,
} from './guestoffer'
import { copyInvite, forward, inviteLine, kick, say, setLock, stop } from './host'
import { drawJoinFields, openJoin } from './join'
import { toggleNote } from './notes'
import {
  OFFERS_CLOSED,
  OFFERS_EMPTY,
  OFFERS_STAY,
  OFFERS_TITLE,
  offerCancelPress,
  offerCopyPress,
  offerDropPress,
  offerTakePress,
  paneOfferLine,
  settingsLine,
} from './offers'
import { PORTS_EMPTY, PORTS_TITLE, portActivityText, portLine, portStopPress } from './ports'
import { PANE_UI, S, getChat, getPaneUi, getRoom, getRows, peerColor, scrollPane, setPaneUi, staleText } from './shared'
import type { $T } from './shared'
import { drawTimeline } from './timeline'
import { removeWatch, watchLine } from './watch'
import type {
  CorohChatLine,
  CorohCodeView,
  CorohGuestCodeView,
  CorohGuestOfferView,
  CorohGuestPortView,
  CorohMember,
  CorohOffersView,
  CorohPaneUi,
  CorohPortsView,
  CorohRoomView,
  CorohRowView,
  CorohSessionView,
} from '../types'

/** The standing line while capture has stopped and the room is still open. */
export const CAPTURE_STOPPED =
  'Your side stopped being shared: the others no longer see this conversation. /coroh stop, then /coroh share, opens a new room.'
/** The same for a guest. */
export const GUEST_CAPTURE_STOPPED =
  'Your side stopped being shared: the others no longer see your prompts and notes. Leave and join again to share it.'

/** "N rows were not shared", or undefined when every row went. */
export function lostLine(c: { badIds: number; lost: number } | undefined): string | undefined {
  if (!c) return undefined
  const n = c.badIds + c.lost
  if (n <= 0) return undefined
  return `${n} row${n === 1 ? ' was' : 's were'} not shared`
}

/** Why the room ended, as the pane says it (a fixed sentence per reason). */
export const ENDED_SENTENCES: Readonly<Record<string, string>> = {
  denied: 'The host did not let you in.',
  kicked: 'The host removed you from the room.',
  host_closed: 'The host closed the room.',
  left: 'You left the room.',
  failed: 'The connection to the room failed.',
  lease: 'The room closed: this session stopped answering the coroh daemon.',
  claude_exited: 'The room closed: Claude Code exited.',
  signal: 'The room closed: the coroh daemon was stopped.',
  room_closed: 'The room closed.',
}
/** The reasons whose sentence is said to a guest alone. */
const GUEST_ENDS = ['denied', 'kicked', 'host_closed', 'left', 'failed']
export const ENDED_OTHER = 'The room ended.'

/** Why the host did not let a guest in, by the guest daemon's code (`ended.code`). */
export const DENIED_SENTENCES: Readonly<Record<string, string>> = {
  same_identity:
    'The host did not let you in: this room is hosted by the same coroh identity you joined with. ' +
    'Join as another identity: /coroh join <ticket> --as <name> (in a terminal, coroh id new <name> makes one).',
  wrong_code: 'The host did not let you in: the join code was not accepted. Ask the host for the current code, then join again.',
  locked: 'The host did not let you in: the room is locked. Ask the host to unlock it, then join again.',
  kicked: 'The host did not let you in: you were removed from this room earlier and cannot come back to it.',
  proto_mismatch: 'The host did not let you in: it runs another version of the coroh protocol. Both sides need the same coroh version.',
  rate_limited: 'The host did not let you in: too many join attempts right now. Wait a minute, then join again.',
  request_timeout: 'The host did not let you in in time. Ask them to be ready, then join again.',
  requests_full: 'The host has too many join requests waiting. Join again in a moment.',
  rejected: 'The host turned down your request to join.',
  no_bots: 'The host did not let you in: this identity is a bot, and bots cannot join a shared Claude session.',
  identity_proof: 'The host did not let you in: it could not verify your coroh identity.',
  other: 'The host did not let you in.',
}

/** The proto sentence with both numbers (integers the daemon parsed and range-checked). */
export function protoSentence(host: number, own: number): string {
  return `The host did not let you in: it runs another version of the coroh protocol (host ${host}, this side ${own}). Both sides need the same coroh version.`
}

/** The pane's sentence for why the room ended, for its host or a guest. */
export function endedSentence(ended: CorohRoomView['ended'], role: CorohRoomView['role'] = 'guest'): string {
  const own = (table: Readonly<Record<string, string>>, k: string | undefined) => (k !== undefined && Object.hasOwn(table, k) ? table[k] : undefined)
  if (!ended || (role === 'host' && GUEST_ENDS.includes(ended.reason))) return ENDED_OTHER
  if (ended.reason === 'denied') {
    if (ended.code === 'proto_mismatch' && ended.hostProto !== undefined && ended.ownProto !== undefined) {
      return protoSentence(ended.hostProto, ended.ownProto)
    }
    return own(DENIED_SENTENCES, ended.code) ?? DENIED_SENTENCES.other ?? ENDED_OTHER
  }
  return own(ENDED_SENTENCES, ended.reason) ?? ENDED_OTHER
}

/**
 * Below this many body rows the terminal's pane is short (an inline pane on
 * an 80-column terminal gets 6 at 24 rows, 11 at 40), and what is pinned
 * would take every row: `isShort`.
 */
export const SHORT_ROWS = 16

/** A short terminal pane (the comment at the top). Other surfaces scroll the whole tree and are never short. */
export function isShort(e: RenderInput<'Pane'>): boolean {
  return e.surface === 'terminal' && typeof e.props.scroll?.bodyRows === 'number' && e.props.scroll.bodyRows < SHORT_ROWS
}
/** Beside the header's Buttons while the Room view holds something to look at (`warns`). */
export const SEE_ROOM = '! see Room'

/** A press of the view Button: the person's choice, then the edge the pane opens at. */
async function pickTab($: $T, tab: CorohPaneUi['tab']): Promise<void> {
  await setPaneUi($, v => ({ ...v, tab }))
  await scrollPane($, tab === 'chat' ? 'end' : 'start')
}

/** The chat Input (unchanged props); after the person's own line is taken, the pane follows the end. */
function drawComposer($: $T, e: RenderInput<'Pane'>) {
  const { Input } = $.ui.resolve(e)
  return (
    <Input
      key="say"
      label="chat"
      placeholder="to people, not to Claude"
      submitLabel="send"
      onSubmit={value =>
        say($, value).then(async sent => {
          if (sent) await scrollPane($, 'end')
        })
      }
    />
  )
}

/** One Room section: its title, then its lines indented. */
function section($: $T, e: RenderInput<'Pane'>, title: string, children: RenderChildren) {
  const { Box, Text } = $.ui.resolve(e)
  return (
    <Box flexDirection="column">
      <Text bold>{title}</Text>
      <Box flexDirection="column" paddingLeft={2}>
        {children}
      </Box>
    </Box>
  )
}

/** One's own identity, an override's path, and what is shared (the Room view's last section); undefined when there is none of it. */
function drawDetails($: $T, e: RenderInput<'Pane'>, view: CorohRoomView): RenderChildren {
  const { Box, Text } = $.ui.resolve(e)
  if (!view.identity && !S.binOverride && !view.exposure.length) return null
  return section($, e, 'Details', [
    view.identity ? (
      <Text dimColor>
        {view.role === 'host' ? 'sharing' : 'joined'} as {view.identity}
      </Text>
    ) : null,
    S.binOverride ? (
      <Text dimColor wrap="truncate-middle">
        binary {view.bin}
      </Text>
    ) : null,
    view.exposure.length ? (
      <Box flexDirection="column">
        <Text>{WHAT_IS_SHARED}</Text>
        {view.exposure.map(x => (
          <Text dimColor>{x.text}</Text>
        ))}
      </Box>
    ) : null,
  ])
}

export const WHAT_IS_SHARED = 'What is shared'

/**
 * The pane's regions, the same order on every surface. The terminal pins
 * what is stacked around its one scroll Box, with a rule at the body's either
 * end while the pane is not short; elsewhere the whole tree scrolls, with a
 * row between regions.
 *
 * On the terminal the chat Input is the first element of a reversed column,
 * so it is drawn last. A terminal pane keeps the keys on its nth control, not
 * on the one it was: a `Show reply` or `Reject` that arrived above a field in
 * use took the keys from it, and one that went handed them to the chat
 * (e2e_share.rs). So nothing that comes and goes stands before the chat: it
 * is the first control, the header's two Buttons are next, then the request
 * chip (drawn before them, by a reversed row).
 */
function layout($: $T, e: RenderInput<'Pane'>, parts: { header: RenderChildren; live?: RenderChildren[]; attention: RenderChildren[]; body?: RenderChildren; foot?: RenderChildren[]; composer?: RenderChildren }) {
  const { Box, Text } = $.ui.resolve(e)
  const region = (xs: RenderChildren[] | undefined) => {
    const shown = (xs ?? []).filter(x => x !== null && x !== undefined && x !== false)
    return shown.length ? <Box flexDirection="column">{shown}</Box> : null
  }
  const terminal = e.surface === 'terminal'
  const rule = () => (terminal && !isShort(e) && parts.body !== undefined ? <Text dimColor wrap="clip">{'─'.repeat(Math.max(1, e.props.bodyColumns))}</Text> : null)
  const above = [
    parts.header,
    region(parts.live),
    region(parts.attention),
    rule(),
    parts.body !== undefined ? (
      <Box flexDirection="column" overflowY="scroll">
        {parts.body}
      </Box>
    ) : null,
    rule(),
    region(parts.foot),
  ]
  if (!terminal) {
    return (
      <Box flexDirection="column" gap={1}>
        {above}
        {parts.composer ?? null}
      </Box>
    )
  }
  return (
    <Box flexDirection="column-reverse">
      {parts.composer ?? null}
      <Box flexDirection="column" flexGrow={1}>
        {above}
      </Box>
    </Box>
  )
}

export async function drawPane($: $T, e: RenderInput<'Pane'>) {
  const { Box, Text } = $.ui.resolve(e)
  const view = await getRoom($)
  if (!view) {
    return (
      <Box flexDirection="column">
        <Text dimColor>Not sharing. /coroh share opens a room; /coroh join {'<ticket>'} joins one.</Text>
      </Box>
    )
  }
  return drawRoom($, e, {
    view,
    lines: await getChat($),
    rows: await getRows($),
    ui: await getPaneUi($).catch(() => PANE_UI),
  })
}

/** What the pane is drawn from. */
type Drawn = {
  view: CorohRoomView
  lines: readonly CorohChatLine[]
  rows: readonly CorohRowView[]
  ui: CorohPaneUi
}

/** A person's dot, in their colour. */
export function dot($: $T, e: RenderInput<'Pane'>, peer: string) {
  const { Text } = $.ui.resolve(e)
  return <Text color={peerColor(peer)}>●</Text>
}

/**
 * Fixed words for something going on. The terminal draws a Progress with no
 * value as a spinner, its label and its value text (`Running…` when it has
 * none), so the words are given in two parts and read as one sentence. Other
 * surfaces have no spinner: there the words alone are drawn.
 */
function working($: $T, e: RenderInput<'Pane'>, words: string) {
  const { Text, Progress } = $.ui.resolve(e)
  const at = words.indexOf(' ')
  return e.surface === 'terminal' ? <Progress label={words.slice(0, at)} valueText={words.slice(at + 1)} /> : <Text>{words}</Text>
}

/** What a Claude is doing, by the feed's verb: the words, and whether a path follows them. */
const VERBS: Readonly<Record<string, string>> = {
  search: 'is searching the code',
  run: 'is running a command',
  web: 'is looking something up',
  agent: 'is running a subagent',
  tool: 'is using a tool',
  session: 'is reading the shared session',
  code: 'is reading shared code',
}
const FILE_VERBS: Readonly<Record<string, string>> = { edit: 'is editing', write: 'is writing', read: 'is reading' }

/** A live line's words after `NAME's Claude`: fixed words, then a path or a name (peer text). */
export function doingWords(s: CorohSessionView, name: string): { words: string; rest?: string } {
  if (s.status === 'waiting') return { words: 'is waiting for', rest: name }
  const verb = s.verb ?? ''
  if (Object.hasOwn(FILE_VERBS, verb)) return s.path ? { words: FILE_VERBS[verb]!, rest: s.path } : { words: `${FILE_VERBS[verb]} a file` }
  return { words: Object.hasOwn(VERBS, verb) ? VERBS[verb]! : 'is working' }
}

/**
 * One line for each Claude that is not idle, one's own last. The spinner
 * stands before the sentence's fixed words (`working`), so the name and the
 * path stand around them: `gus's
 * Claude ⠋ is editing src/retry.rs`. A short pane has room for one, another
 * person's, the newest to change.
 */
function drawLive($: $T, e: RenderInput<'Pane'>, view: CorohRoomView): RenderChildren[] {
  const { Box, Text } = $.ui.resolve(e)
  const busy = Object.entries(view.sessions).flatMap(([peer, session]) => {
    const m = view.members.find(x => x.peer === peer)
    return m && session.status !== 'idle' ? [{ m, session }] : []
  })
  const others = busy.filter(x => x.m.peer !== view.me)
  // In the room's own order, so a line stays where it is while others change.
  const at = (x: { m: CorohMember }) => view.members.indexOf(x.m)
  const shown = isShort(e) ? others.slice(-1) : [...others.sort((a, b) => at(a) - at(b)), ...busy.filter(x => x.m.peer === view.me)]
  return shown.map(({ m, session }) => {
    const { words, rest } = doingWords(session, m.name)
    return (
      <Box flexDirection="row" gap={1}>
        <Box flexShrink={0}>
          <Text>{m.name}'s Claude</Text>
        </Box>
        <Box flexShrink={0}>
          {working($, e, words)}
        </Box>
        {rest ? (
          <Box flexShrink={1}>
            <Text wrap="truncate-middle">{rest}</Text>
          </Box>
        ) : null}
      </Box>
    )
  })
}

/** Whether someone's Claude asked to clone this repository and the box is off. */
const cloneAsked = (code: CorohCodeView | undefined): boolean => !!code?.grant.commits && !code.clones && code.guests.some(g => g.asked)

/** Whether the Room view holds a warning, or an answer the host may want to give. */
export function warns(view: CorohRoomView): boolean {
  const gc = view.guestCode
  const ports = view.guestPorts ?? []
  return (
    cloneAsked(view.code) ||
    (!!(gc?.grant.commits || gc?.grant.uncommitted) && !!gc?.settings && (gc.settings.total > 0 || gc.settings.incomplete === true)) ||
    (ports.some(p => !p.opened) && portsBlocked(view.canOpenPorts) !== undefined)
  )
}

/** The timeline's first line: what one's own Claude can read. */
export function firstLine(view: CorohRoomView): string | undefined {
  if (view.role === 'host') return view.members.some(m => m.role === 'guest') ? 'Your Claude can read what your guests and their Claudes are doing. Just ask.' : undefined
  const gc = view.guestCode
  const code = !!gc && (gc.grant.commits || gc.grant.uncommitted) && (gc.relation === 'same' || gc.relation === 'copy')
  return code ? `Your Claude can read this session and ${view.hostName ?? 'the host'}'s code. Just ask.` : 'Your Claude can read this session. Just ask.'
}

/** A ticket cut in its middle (the whole of it is in the Room view). */
export function cutTicket(ticket: string): string {
  return ticket.length > 24 ? `${ticket.slice(0, 11)}…${ticket.slice(-10)}` : ticket
}

export const INVITE_LEAD = "Send this invite to whoever you're pairing with."
export const INVITE_COPIED = "Invite copied. Paste it to whoever you're pairing with."
export const WAITING_FOR_SOMEONE = 'Waiting for someone to join'
/** What letting someone in gives them (also read long after the share). */
export function admitGives(code: CorohCodeView | undefined): string {
  const from = 'Whoever you let in sees this conversation since you started sharing'
  if (!code?.grant.commits) return `${from}.`
  return `${from}, and can read this repository${code.grant.uncommitted ? ', uncommitted changes included' : ''}.`
}
export const WAITING_FOR = 'Waiting for'
export const ASKING_TO_JOIN = 'Asking to join'
export const INVITE_IN_ROOM = 'If paste gives nothing, the whole invite is under Room.'
export const ONCE_IN = "Once you're in, everyone in the session sees your prompts and your Claude's notes and replies."

/** The host's room with no one in it: the invite, and what it gives. */
function drawEmptyRoom($: $T, e: RenderInput<'Pane'>, view: CorohRoomView, ticket: string | undefined) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const short = isShort(e)
  const copied = view.invite === 'copied'
  const invite = ticket ? (
    <Box flexDirection="row" justifyContent="space-between" gap={1}>
      <Text {...(short ? { wrap: 'truncate-end' as const } : {})}>
        {short ? (copied ? 'Invite copied. ' : 'Invite: ') : ''}
        {inviteLine(cutTicket(ticket))}
      </Text>
      <Box flexShrink={0}>
        <Button key="copy" hotkey="c" label={copied ? 'Copy again' : 'Copy invite'} onPress={press => copyInvite($, press.surface)} />
      </Box>
    </Box>
  ) : null
  // Once someone asks, the chip and the dialog say so instead.
  const waiting = view.requests.length ? null : working($, e, WAITING_FOR_SOMEONE)
  if (short) return [invite, waiting]
  return [
    <Box flexDirection="column" gap={1} marginTop={1}>
      <Box flexDirection="column">
        {ticket ? <Text>{copied ? INVITE_COPIED : INVITE_LEAD}</Text> : null}
        {invite}
      </Box>
      {waiting}
      <Box flexDirection="column">
        <Text dimColor>{admitGives(view.code)}</Text>
        {ticket ? <Text dimColor>{INVITE_IN_ROOM}</Text> : null}
      </Box>
    </Box>,
  ]
}

/** Who the host is, once the room answered. */
const hostOf = (view: CorohRoomView): string => view.join?.hostName || view.hostName || 'the host'

/** The code the guest reads to the host, its characters apart; drawn in this pane only. */
const spaced = (code: string): string => Array.from(code).join('  ')

/** The short pane's one row for it, in the header's place (undefined: no code to read). */
function readAloud($: $T, e: RenderInput<'Pane'>, view: CorohRoomView) {
  const { Text } = $.ui.resolve(e)
  if (view.role !== 'guest' || view.state !== 'pending' || !view.join) return undefined
  return (
    <Text>
      Read this to {hostOf(view)}:{'   '}
      <Text bold mono>
        {spaced(view.join.code)}
      </Text>
    </Text>
  )
}

/** What someone who is not in the room needs to see: why it ended (a host too), or a guest's code or join-code Input. */
function drawOutside($: $T, e: RenderInput<'Pane'>, view: CorohRoomView): RenderChildren[] {
  const { Box, Text, Input } = $.ui.resolve(e)
  if (view.state === 'ended') {
    // With no reason known, the notice says what happened (a reload).
    return [view.ended || !view.notice ? <Text color="warning">{endedSentence(view.ended, view.role)}</Text> : null, view.ended?.reason === 'failed' && view.ended.detail ? <Text dimColor>{view.ended.detail}</Text> : null]
  }
  const short = isShort(e)
  const pending = view.state === 'pending' && view.join
  const waiting = pending ? (
    <Box flexDirection="row" gap={1}>
      <Box flexShrink={0}>{working($, e, WAITING_FOR)}</Box>
      <Text>{hostOf(view)} to let you in</Text>
    </Box>
  ) : view.state === 'need_code' ? (
    <Input key="code" label="join code" placeholder="the code the host gave you" submitLabel="send" onSubmit={value => sendCode($, value)} />
  ) : (
    working($, e, ASKING_TO_JOIN)
  )
  const after = [<Text dimColor>{ONCE_IN}</Text>, view.identity ? <Text dimColor>joining as {view.identity}</Text> : null]
  if (short) return [waiting, ...after]
  return [
    <Box flexDirection="column" gap={1} marginTop={1}>
      {pending ? (
        <Box flexDirection="column" alignItems="center">
          <Box borderStyle="round" paddingX={4}>
            <Text bold mono size="title">
              {spaced(pending.code)}
            </Text>
          </Box>
          <Text>Read this to {hostOf(view)}</Text>
        </Box>
      ) : null}
      <Box flexDirection="column" {...(view.state === 'need_code' ? {} : { alignItems: 'center' as const })}>
        {waiting}
      </Box>
      <Box flexDirection="column">{after}</Box>
    </Box>,
  ]
}

/** The Room view. */
function drawRoomView($: $T, e: RenderInput<'Pane'>, d: Drawn, open: boolean) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const { view } = d
  const host = view.role === 'host'
  const ticket = host && open ? S.ticket : undefined
  const gc = view.guestCode
  const repos = view.code
    ? section($, e, REPOS_TITLE, drawRepos($, e, view.code, view.members))
    : !host && open && gc && (gc.grant.commits || gc.grant.uncommitted)
      ? section($, e, REPOS_TITLE, drawGuestRepos($, e, gc, view.hostName ?? 'the host'))
      : null
  // A short pane leads with what someone asked for.
  const first = isShort(e) && cloneAsked(view.code)
  return (
    <Box flexDirection="column" gap={1}>
      {first ? repos : null}
      {section($, e, 'People', [
        ...view.members.map(m => (
          <Box flexDirection="row" gap={1}>
            <Text>
              {dot($, e, m.peer)} {m.name}
              {m.peer === view.me ? ' (you)' : ''}
              {m.kind === 'bot' ? ' (a bot)' : ''}
            </Text>
            {host && open && m.role === 'guest' ? <Button key={`kick:${m.peer}`} label="Kick" onPress={() => kick($, m.peer)} /> : null}
          </Box>
        )),
        host && open ? (
          <Box flexDirection="row" gap={1}>
            <Text>{view.locked ? 'Locked: no one new can ask to join.' : 'Unlocked: anyone with the ticket can ask.'}</Text>
            <Button key="lock" label={view.locked ? 'Unlock' : 'Lock'} onPress={() => setLock($, !view.locked)} />
          </Box>
        ) : null,
      ])}
      {first ? null : repos}
      {open && view.watches ? section($, e, WATCHING_TITLE, drawWatching($, e, view, view.watches)) : null}
      {view.offers ? section($, e, OFFERS_TITLE, drawOffers($, e, view.offers, view.members)) : null}
      {view.ports ? section($, e, PORTS_TITLE, drawPorts($, e, view.ports, view.members)) : null}
      {open && view.guestOffer ? section($, e, OFFER_TITLE, drawGuestOffer($, e, view.guestOffer, view)) : null}
      {open && view.guestPorts?.length ? section($, e, PORTS_TITLE, drawGuestPorts($, e, view.guestPorts, view.canOpenPorts)) : null}
      {ticket
        ? section($, e, 'Invite', [
            <Text>{inviteLine(ticket)}</Text>,
            <Box flexDirection="row">
              <Button key="copy" label="Copy" onPress={press => copyInvite($, press.surface)} />
            </Box>,
          ])
        : null}
      {drawDetails($, e, view)}
    </Box>
  )
}

/** The pane of anyone who shares or joined. */
function drawRoom($: $T, e: RenderInput<'Pane'>, d: Drawn) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const { view, lines, rows, ui } = d
  const host = view.role === 'host'
  const short = isShort(e)
  /** In the room now. */
  const open = view.state === (host ? 'hosting' : 'joined')
  // A room that ended before the guest was let in has nothing to look back at.
  const inside = open || (view.state === 'ended' && (host || view.told?.join === true || rows.length > 0))
  const room = inside && ui.tab === 'room'
  const header = (
    <Box flexDirection="row" justifyContent="space-between" gap={1}>
      {open && view.members.length ? (
        <Text {...(short ? { wrap: 'truncate-end' as const } : {})}>
          {view.members.flatMap((m, i) => [i ? '   ' : '', dot($, e, m.peer), ` ${m.name}${m.peer === view.me ? ' (you)' : ''}`])}
        </Text>
      ) : (
        (short && readAloud($, e, view)) || <Text bold>coroh</Text>
      )}
      <Box flexDirection="row-reverse" gap={1} flexShrink={0}>
        <Box flexDirection="row" gap={1}>
          {open && warns(view) ? <Text color="warning">{SEE_ROOM}</Text> : null}
          {inside ? <Button key="tab" label={room ? 'Chat' : 'Room'} onPress={() => pickTab($, room ? 'chat' : 'room')} /> : null}
          {view.state === 'ended' ? null : <Button key={host ? 'stop' : 'leave'} label={host ? 'End' : 'Leave'} onPress={() => stop($).then(() => undefined)} />}
        </Box>
        {host && open && view.requests.length ? <Button key="join-open" variant="primary" label={`${view.requests.length} asking to join`} onPress={() => openJoin($, true)} /> : null}
      </Box>
    </Box>
  )
  const lost = lostLine(view.capture)
  // Made anew for each place (`layout` draws them twice off the terminal).
  const faults = () => [
    open && view.capture?.stopped ? <Text color="error">{host ? CAPTURE_STOPPED : GUEST_CAPTURE_STOPPED}</Text> : null,
    lost ? <Text color="warning">{lost}</Text> : null,
  ]
  const asks = () => (host && open && view.joinUi?.failed && view.requests.length ? [drawJoinFields($, e, view, false)] : [])
  // Not dim: it says what a press did.
  const notice = view.notice ? <Text {...(short ? { maxLines: 2 } : {})}>{view.notice}</Text> : null
  const terminal = e.surface === 'terminal'
  const attention = [
    // A short pane leads with what waits for the person, so it is not the part cut off.
    ...(terminal && short ? asks() : []),
    ...faults(),
    ...(terminal && !short ? asks() : []),
    !open && (!host || view.state === 'ended') ? drawOutside($, e, view) : null,
    // After the room ended: the refs its taken offers left (offers.ts).
    host && !open && view.offersKept ? <Text color="warning">{keptLine(view.offersKept)}</Text> : null,
  ].flat()
  if (!inside) return layout($, e, { header, attention, foot: [notice] })
  const empty = host && open && !view.members.some(m => m.role === 'guest')
  const timeline = () => [
    ...drawTimeline($, e, rows, lines, {
      me: view.me,
      members: view.members,
      short,
      ...(open ? { first: firstLine(view), toggle: (seq: number) => toggleNote($, seq) } : {}),
      ...(host && open ? { forward: (seq: number) => forward($, seq) } : {}),
      open: ui.open,
    }),
    ...(empty ? drawEmptyRoom($, e, view, S.ticket) : []),
  ]
  return layout($, e, {
    header,
    live: open ? drawLive($, e, view) : [],
    attention,
    body: room ? drawRoomView($, e, d, open) : timeline(),
    foot: [...(terminal ? [] : [...faults(), ...asks()]), notice],
    composer: open ? drawComposer($, e) : undefined,
  })
}

export const WATCHING_TITLE = 'Watching'
export const NO_WATCHES = "No one's Claude is watching anything."
export const OVERLAP_NOTE = 'Both Claudes are told when they change the same file.'

/**
 * What each Claude asked to hear about, one's own first, each of those with
 * a one-press `Remove` (it is their Claude's list, not theirs to add to).
 */
function drawWatching($: $T, e: RenderInput<'Pane'>, view: CorohRoomView, watches: NonNullable<CorohRoomView['watches']>) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const short = isShort(e)
  const line = short ? { wrap: 'truncate-end' as const } : {}
  const mine = (m: CorohMember) => m.peer === view.me
  const people = [...view.members.filter(mine), ...view.members.filter(m => !mine(m))]
    .map(m => ({ m, list: mine(m) ? watches.mine : (watches.others[m.peer] ?? []) }))
    .filter(p => p.list.length)
  return (
    <Box flexDirection="column">
      {people.length ? null : <Text dimColor>{NO_WATCHES}</Text>}
      {people.map(({ m, list }) => (
        <Box flexDirection="column">
          {short ? null : (
            <Text>
              {dot($, e, m.peer)} {m.name}'s Claude
            </Text>
          )}
          {list.map(w => (
            <Box flexDirection="row" gap={1} justifyContent="space-between" paddingLeft={short ? 0 : 2}>
              <Text {...line}>
                {short ? `${m.name}'s Claude: ` : ''}
                {watchLine(w)}
              </Text>
              {mine(m) && w.id !== undefined ? (
                <Box flexShrink={0}>
                  <Button key={`watch-remove:${w.id}`} label="Remove" onPress={() => removeWatch($, w.id!)} />
                </Box>
              ) : null}
            </Box>
          ))}
        </Box>
      ))}
      <Text dimColor {...line}>
        {OVERLAP_NOTE}
      </Text>
    </Box>
  )
}

// Lines of the Repositories section, for tests and the pane alike.
export const REPOS_TITLE = 'Repositories'
export const SHARED_WITH_ALL = 'shared with everyone here'
export const NOT_SHARED = 'not shared'
export const ALLOW_CLONES = 'allow full clones'
export const COMMITS_ON = 'Commits are shared.'
export const COMMITS_OFF = 'Commits are not shared.'
export const UNCOMMITTED_ON = 'Uncommitted changes are shared.'
export const UNCOMMITTED_OFF = 'Uncommitted changes are not shared.'
/** Activity lines drawn, the newest. */
const ACTIVITY_SHOWN = 3

/** A repository's one line: its parts in columns on a wide terminal, joined where columns do not align. */
function repoLine($: $T, e: RenderInput<'Pane'>, parts: readonly string[]) {
  const { Box, Text } = $.ui.resolve(e)
  const short = isShort(e)
  if (e.surface !== 'terminal' || short) return <Text {...(short ? { wrap: 'truncate-end' as const } : {})}>{parts.join(' · ')}</Text>
  return (
    <Box flexDirection="row" gap={4}>
      {parts.map(p => (
        <Text>{p}</Text>
      ))}
    </Box>
  )
}

/**
 * The host's Repositories section: the session's one repository, the box
 * `allow full clones` for everyone in the room, who asked for a clone or
 * took one, the two switches (one press either way each) and the newest
 * things guests did. A guest's name is looked up by identity among the
 * members now.
 */
function drawRepos($: $T, e: RenderInput<'Pane'>, code: CorohCodeView, members: readonly CorohMember[]) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (!code.available) return <Text dimColor>Code sharing is not available: {reasonText(code.reason)}.</Text>
  const { commits, uncommitted } = code.grant
  const line = isShort(e) ? { wrap: 'truncate-end' as const } : {}
  // Wanted, but the repository can't share it now: it goes on by itself once it can.
  const refused = commits && !uncommitted && code.want.uncommitted ? code.uncommittedReason : undefined
  const name = code.root?.split('/').filter(Boolean).at(-1) ?? 'this repository'
  const about = repoLine($, e, [name, code.branch ?? (code.head ? code.head.slice(0, 7) : 'no commits yet'), commits ? SHARED_WITH_ALL : NOT_SHARED])
  const box = commits ? (
    <Button key="clones:0" plain label={`[${code.clones ? 'x' : ' '}] ${ALLOW_CLONES}`} onPress={() => clonesPress($, !code.clones)} />
  ) : (
    <Text dimColor>{CLONES_NEED_COMMITS}</Text>
  )
  const told = code.guests.filter(g => (code.clones ? g.cloned : g.asked))
  return (
    <Box flexDirection="column">
      <Box flexDirection={isShort(e) ? 'row' : 'column'} {...(isShort(e) ? { gap: 2 } : {})}>
        {about}
        <Box flexDirection="row" flexShrink={0}>
          {box}
        </Box>
      </Box>
      {commits
        ? told.map(g => (
            <Text dimColor {...line}>
              {(code.clones ? clonedText : askedText)(nameOf(members, g.identity))}
            </Text>
          ))
        : null}
      <Box flexDirection="row" gap={1}>
        <Text>{commits ? COMMITS_ON : COMMITS_OFF}</Text>
        <Button key="code-share" label={code.want.code ? 'Stop' : 'Turn on'} onPress={() => codePress($, 'code', !code.want.code)} />
      </Box>
      {commits ? (
        <Box flexDirection="row" gap={1}>
          <Text>{uncommitted ? UNCOMMITTED_ON : UNCOMMITTED_OFF}</Text>
          <Button
            key="code-uncommitted"
            label={code.want.uncommitted ? 'Stop' : 'Turn on'}
            onPress={() => codePress($, 'uncommitted', !code.want.uncommitted)}
          />
        </Box>
      ) : null}
      {refused ? <Text dimColor>{reasonText(refused)}</Text> : null}
      {code.activity.slice(-ACTIVITY_SHOWN).map(a => (
        <Text dimColor {...line}>
          · {activityText(a, nameOf(members, a.identity))}
        </Text>
      ))}
    </Box>
  )
}

/**
 * The host's Ports section: host-owned values only (ports.ts `portLine`).
 * Ports are added by command only (`/coroh forward <port>`); each has a
 * one-press Stop. A guest's name in an activity line is looked up by
 * identity among the members now; one no longer in the room is "a guest".
 */
function drawPorts($: $T, e: RenderInput<'Pane'>, ports: CorohPortsView, members: readonly CorohMember[]) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const who = (identity: string) => members.find(m => m.role === 'guest' && identity && m.identity === identity)?.name || 'a guest'
  return (
    <Box flexDirection="column">
      {ports.list.length === 0 ? <Text dimColor>{PORTS_EMPTY}</Text> : null}
      {ports.list.map(p => (
        <Box flexDirection="row">
          <Text>{portLine(p)}</Text>
          <Text> </Text>
          <Button key={`port-stop:${p.port}`} label="Stop" onPress={() => portStopPress($, p.port)} />
        </Box>
      ))}
      {ports.activity.map(a => (
        <Text dimColor>· {portActivityText(a, who(a.identity))}</Text>
      ))}
    </Box>
  )
}

/** After a room ended: how many refs its taken offers left. */
export function keptLine(n: number): string {
  return n === 1 ? '1 taken offer stays as a ref under refs/coroh/' : `${n} taken offers stay as refs under refs/coroh/`
}

/**
 * The host's Offers section (offers.ts): each offer with ids, counts, short hex ids and the ref coroh
 * built; a guest's name is looked up by identity among the members now, else
 * "a guest". Button keys carry ids only.
 */
function drawOffers($: $T, e: RenderInput<'Pane'>, offers: CorohOffersView, members: readonly CorohMember[]) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (!offers.available) {
    return (
      <Box flexDirection="column">
        <Text dimColor>Offers are not available: {reasonText(offers.reason)}.</Text>
      </Box>
    )
  }
  const who = (identity: string) => members.find(m => m.role === 'guest' && identity && m.identity === identity)?.name || 'a guest'
  return (
    <Box flexDirection="column">
      {offers.list.map(o => (
        <Box flexDirection="column">
          <Box flexDirection="row">
            <Text>{paneOfferLine(o, who(o.identity), offers.take)}</Text>
            <Text> </Text>
            {o.state === 'taking' ? (
              <Button key="offer-take-cancel" label="Cancel" onPress={() => offerCancelPress($)} />
            ) : o.state === 'taken' ? (
              <Box flexDirection="row" gap={1}>
                <Button key={`offer-copy:${o.id}`} label="Copy ref" onPress={press => offerCopyPress($, o.id, press.surface)} />
                <Button key={`offer-drop:${o.id}`} label="Drop" onPress={() => offerDropPress($, o.id)} />
              </Box>
            ) : (
              <Box flexDirection="row" gap={1}>
                {offers.accept ? <Button key={`offer-take:${o.id}`} label="Take" onPress={() => offerTakePress($, o.id)} /> : null}
                <Button key={`offer-drop:${o.id}`} label="Drop" onPress={() => offerDropPress($, o.id)} />
              </Box>
            )}
          </Box>
          {o.settings ? <Text color="warning">    {settingsLine(o.settings)}</Text> : null}
        </Box>
      ))}
      {!offers.accept ? <Text dimColor>{OFFERS_CLOSED}</Text> : offers.list.length === 0 ? <Text dimColor>{OFFERS_EMPTY}</Text> : null}
      <Text dimColor>{OFFERS_STAY}</Text>
    </Box>
  )
}

export const HOST_TAKING = 'The host is taking offers.'
export const HOST_NOT_TAKING = 'The host is not taking offers.'
/** The host takes offers, and this session has nothing to offer from. */
export const OFFERS_NEED = "Offers need the host's repository, or a clone of it."

/**
 * A guest's Offer section (guestoffer.ts): whether the host takes
 * offers, or what an offer needs when this session has nothing to offer
 * from (once the host has said what its folder is), and this guest's own
 * offers (own values and fixed words only).
 */
function drawGuestOffer($: $T, e: RenderInput<'Pane'>, go: CorohGuestOfferView, v: CorohRoomView) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const open = go.list.filter(isOpen).length
  return (
    <Box flexDirection="column">
      <Text dimColor>{!go.hostOpen ? HOST_NOT_TAKING : v.guestCode?.relation && !hasSource(v) ? OFFERS_NEED : HOST_TAKING}</Text>
      {go.noBase ? <Text dimColor>{NO_BASE_LINE}</Text> : null}
      {go.list.map(m => (
        <Box flexDirection="column">
          <Box flexDirection="row">
            <Text>{paneMineLine(m)}</Text>
            {isOpen(m) ? <Text> </Text> : null}
            {isOpen(m) ? <Button key={`offer-withdraw:${m.n}`} label="Withdraw" onPress={() => offerWithdrawPress($, m.n)} /> : null}
          </Box>
          {m.settings > 0 ? <Text color="warning">    {mineSettingsLine(m.settings)}</Text> : null}
        </Box>
      ))}
      {open > 1 ? (
        <Box flexDirection="row">
          <Button key="offer-withdraw-all" label="Withdraw all" onPress={() => offerWithdrawPress($, 'all')} />
        </Box>
      ) : null}
    </Box>
  )
}

// The guest's Repositories section lines, for tests and the pane alike.

/** Until the host has answered (the daemon asks at join). */
export const CHECKING_REPO = "Checking whether this is the host's repository."
export const YOU_HAVE_IT = 'You have it. Your Claude can fetch from it and offer work back.'
export function notHere(host: string): string {
  return `Not in this session's folder. Your Claude can clone it once ${host} allows full clones.`
}
/** Once the host has ticked the box, until there is a clone. */
export function mayClone(host: string): string {
  return `Not in this session's folder. ${host} allows full clones: ask your Claude to clone it.`
}
export const CLONING = 'Your Claude is cloning it…'
export const CLONED = 'Your Claude cloned it.'
export const NOT_FETCHED = 'Not fetched yet.'
export const FETCHED_CURRENT = "You fetched the host's current HEAD."
export const FETCH_RUNNING = 'A fetch from the host is running.'
/** The fixed project-settings warning (the daemon's frame says the same). */
export const SETTINGS_WARNING =
  'These commits change project settings or instructions. They take effect in your session only if you merge or check them out:'
/** The warning that stays when the last fetch's summary did not check every new commit. */
export const SETTINGS_UNCHECKED =
  'Not every new commit was checked for project settings. Look at .claude/, .mcp.json, CLAUDE.md, CLAUDE.local.md, AGENTS.md, .gitmodules, ' +
  '.gitattributes and .env files with git before you merge or check them out.'
/** Why this session's repository can't take a fetch, by the daemon's `repo` code. */
export const REPO_REASONS: Readonly<Record<string, string>> = {
  none: "this session's folder is not in a git repository",
  no_repo: "this session's folder is not in a git repository",
  bare: 'the repository has no working tree',
  sha256: 'the repository uses SHA-256 object ids',
  shallow: 'this clone is shallow',
  partial: 'this clone is a partial clone',
}

/**
 * A guest's Repositories section: the host's repository, whether this
 * session has it (its own folder, or its Claude's clone, whose folder is not
 * drawn), and what it fetched. The host's branch and the settings paths are
 * host text the daemon cleaned: drawn here only (a pane is never sent to a
 * model).
 */
function drawGuestRepos($: $T, e: RenderInput<'Pane'>, gc: CorohGuestCodeView, host: string) {
  const { Box, Text } = $.ui.resolve(e)
  const { relation } = gc
  // A shallow or partial clone of the host's repository says why nothing can be fetched into it.
  const cannot = relation === 'same' && gc.repo !== 'ok' && !gc.copy ? `Fetching needs a full git repository here: ${REPO_REASONS[gc.repo] ?? REPO_REASONS.none}.` : undefined
  const has = relation === 'same' && gc.repo === 'ok'
  const about = cannot ?? (has ? YOU_HAVE_IT : gc.copy ? CLONED : relation === 'copy' ? mayClone(host) : relation ? notHere(host) : CHECKING_REPO)
  const fetched = gc.job === 'running' ? FETCH_RUNNING : staleText(gc) ?? (gc.fetchedHead ? FETCHED_CURRENT : NOT_FETCHED)
  const at = gc.hostHead ? [[gc.hostBranch, gc.hostHead.slice(0, 7)].filter(Boolean).join(' @ ')] : []
  const line = isShort(e) ? { wrap: 'truncate-end' as const } : {}
  const more = gc.settings ? gc.settings.total - gc.settings.paths.length : 0
  return (
    <Box flexDirection="column">
      {repoLine($, e, [`${host}'s repository`, ...at])}
      {gc.cloning ? working($, e, CLONING) : <Text dimColor {...line}>{about}</Text>}
      {gc.grant.commits && (has || gc.copy) && !gc.cloning ? <Text dimColor {...line}>{fetched}</Text> : null}
      {relation === 'same' || relation === 'copy' ? <Text dimColor {...line}>{gc.grant.uncommitted ? UNCOMMITTED_ON : UNCOMMITTED_OFF}</Text> : null}
      {gc.settings && gc.settings.total > 0 ? (
        <Box flexDirection="column">
          <Text color="warning">{SETTINGS_WARNING}</Text>
          {gc.settings.paths.map(p => (
            <Text color="warning">  {p}</Text>
          ))}
          {more > 0 ? <Text color="warning">  and {more} more</Text> : null}
        </Box>
      ) : null}
      {gc.settings?.incomplete ? <Text color="warning">{SETTINGS_UNCHECKED}</Text> : null}
    </Box>
  )
}

/** Why no Open is offered here, or undefined: the daemon said this join can't, or this load lost the join key. */
function portsBlocked(canOpen: boolean | undefined): string | undefined {
  return canOpen === false ? PORTS_REJOIN : !S.joinKey ? NO_JOIN_KEY : undefined
}

/**
 * A guest's Ports section: fixed sentences, port numbers, local numbers,
 * counts and `<host8>` only (guestports.ts); the links are rebuilt from them.
 * Open is offered only while this load holds the join key and the daemon has
 * not said this join can't open one; otherwise one fixed line says why.
 */
function drawGuestPorts($: $T, e: RenderInput<'Pane'>, ports: readonly CorohGuestPortView[], canOpen: boolean | undefined) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const blocked = portsBlocked(canOpen)
  const offered = ports.some(p => !p.opened)
  return (
    <Box flexDirection="column">
      <Text dimColor>{GUEST_PORTS_NOTE}</Text>
      {blocked && offered ? <Text color="warning">{blocked}</Text> : null}
      {ports.map(p => {
        const named = namedLink(p)
        const plain = plainLink(p)
        const failed = lastErrorLine(p)
        return p.opened ? (
          <Box flexDirection="column">
            <Box flexDirection="row">
              <Text>{openedLine(p)}</Text>
              <Text> </Text>
              <Button key={`port-close:${p.port}`} label="Close" onPress={() => portClosePress($, p.port)} />
            </Box>
            {named ? (
              <Box flexDirection="row">
                <Text>
                  {named} {NAMED_LABEL}
                </Text>
                <Text> </Text>
                <Button key={`port-copy-named:${p.port}`} label="Copy" onPress={press => portCopyPress($, p.port, 'named', press.surface)} />
              </Box>
            ) : null}
            {plain ? (
              <Box flexDirection="row">
                <Text>
                  {plain} {PLAIN_LABEL}
                </Text>
                <Text> </Text>
                <Button key={`port-copy-plain:${p.port}`} label="Copy" onPress={press => portCopyPress($, p.port, 'plain', press.surface)} />
              </Box>
            ) : null}
            {failed ? <Text dimColor>{failed}</Text> : null}
          </Box>
        ) : (
          <Box flexDirection="column">
            <Box flexDirection="row">
              <Text>{offeredLine(p)}</Text>
              {blocked ? null : <Text> </Text>}
              {blocked ? null : (
                <Button key={`port-open:${p.port}`} label={openLabel(p.local)} onPress={() => portOpenPress($, p.port, p.local)} />
              )}
            </Box>
            {failed ? <Text dimColor>{failed}</Text> : null}
          </Box>
        )
      })}
    </Box>
  )
}
