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
// timeline, timeline.tsx, or the Room view), the cards of commits that wait
// (cards.tsx; the chat view only, the Room view has them as rows), the last
// notice and the chat Input. The terminal pins everything but the body. Every other surface
// scrolls the whole tree and is kept at its end (`scrollPane`), so there the
// faults are drawn again right above the notice.
//
// A short terminal pane (`isShort`: an inline pane on a narrow terminal)
// gets one row for each thing: one live line (another person's), one row an
// item, no rules, and no first line once anyone has said anything.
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
// host), Repositories (code.ts, guestcode.ts; under either, this side's size
// warning, limit.ts), Watching (what every Claude
// asked to hear about, with `Remove` on one's own), Work from guests or Work
// you sent, Ports, Invite (the whole `/coroh join` line), Details (one's own identity, an override's
// path, and under `What is shared` the daemon's standing sentences). Every
// Button's key carries the id it acts on (`kick:<peer>`, `reject:<peer>`,
// `clones:<n>`, `fwd:<seq>`, `note:<seq>`, `port-stop:<port>`, `port-share:<port>`, `watch-remove:<id>`),
// never a name; `fwd:` is only ever a chat line's `→ Claude`.
//
// The Inputs are the only way chat or a code leaves this mod: text typed
// after `/coroh` reaches the model (DESIGN.md §12), text typed here does
// not. Each sends exactly what was typed to its route.

import type { RenderChildren, RenderInput } from 'claude-code'

import { drawCards, drawOfferItem, drawPullItem, drawPulling } from './cards'
import { CLONES_NEED_COMMITS, activityText, askedText, clonedText, clonesPress, codePress, nameOf, reasonText } from './code'
import { commitsText, hostIs, summaryText } from './events'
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
  hasSource,
  isOpen,
  mineSettingsLine,
  offerWithdrawPress,
  olderLine,
  stateWords,
} from './guestoffer'
import { closeEnded, copyInvite, endPress, forward, inviteLine, kick, say, setLock } from './host'
import { drawJoinFields, openJoin } from './join'
import { ALLOW_BIGGER, BACK_TO_DEFAULTS, limitLine, limitPress } from './limit'
import { toggleNote } from './notes'
import { PORTS_EMPTY, PORTS_TITLE, dropPort, portActivityText, portLine, portSharePress, portStopPress, portYes, portYesNow, theGuests } from './ports'
import { PANE_UI, S, colorOf, everyone, getChat, getPaneUi, getRoom, getRows, scrollPane, setPaneUi } from './shared'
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
  CorohMineView,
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
  left: 'You left the session.',
  failed: 'The connection to the session failed.',
  lease: 'The session closed: Claude Code stopped answering the coroh daemon.',
  claude_exited: 'The session closed: Claude Code exited.',
  signal: 'The session closed: the coroh daemon was stopped.',
  room_closed: 'The session closed.',
}
/** The reasons that are the host's own act: what follows their name. */
export const ENDED_BY_HOST: Readonly<Record<string, string>> = {
  kicked: ' removed you from the session.',
  host_closed: ' ended the session.',
}
/** The reasons whose sentence is said to a guest alone. */
const GUEST_ENDS = ['denied', 'kicked', 'host_closed', 'left', 'failed']
export const ENDED_OTHER = 'The session ended.'
/** Under it, for a guest whose pulled commits are in this session's own repository. */
export const PULLED_STAYS = 'What you pulled stays in this repository.'

/** Why the host did not let a guest in, by the guest daemon's code (`ended.code`). */
export const DENIED_SENTENCES: Readonly<Record<string, string>> = {
  same_identity: "You can't join your own session as the same identity. Try /coroh join <ticket> --as <name>.",
  wrong_code: 'Wrong code. Ask the host for the current one, then join again.',
  locked: 'The session is locked.',
  kicked: 'You were removed earlier.',
  proto_mismatch: 'Different coroh versions.',
  rate_limited: 'Too many join attempts. Wait a minute.',
  request_timeout: "The host didn't answer in time.",
  requests_full: 'Too many people are asking. Try again in a moment.',
  rejected: 'The host turned the request down.',
  no_bots: "Bots can't join a shared session.",
  identity_proof: "The host couldn't verify your identity.",
  other: "Couldn't join.",
}

/** The proto sentence with both numbers (integers the daemon parsed and range-checked). */
export function protoSentence(host: number, own: number): string {
  return `Different coroh versions (host ${host}, you ${own}).`
}

/** The pane's sentence for why the room ended, for its host or a guest; what follows the host's name for ENDED_BY_HOST. */
export function endedSentence(ended: CorohRoomView['ended'], role: CorohRoomView['role'] = 'guest'): string {
  const own = (table: Readonly<Record<string, string>>, k: string | undefined) => (k !== undefined && Object.hasOwn(table, k) ? table[k] : undefined)
  if (!ended || (role === 'host' && GUEST_ENDS.includes(ended.reason))) return ENDED_OTHER
  if (ended.reason === 'denied') {
    if (ended.code === 'proto_mismatch' && ended.hostProto !== undefined && ended.ownProto !== undefined) {
      return protoSentence(ended.hostProto, ended.ownProto)
    }
    return own(DENIED_SENTENCES, ended.code) ?? DENIED_SENTENCES.other ?? ENDED_OTHER
  }
  return own(ENDED_BY_HOST, ended.reason) ?? own(ENDED_SENTENCES, ended.reason) ?? ENDED_OTHER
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

/** The dot of `peer`, one of `members`, in their colour. */
export function dot($: $T, e: RenderInput<'Pane'>, members: readonly CorohMember[], peer: string) {
  const { Text } = $.ui.resolve(e)
  return <Text color={colorOf(members, peer)}>●</Text>
}

/**
 * Fixed words for something going on. The terminal draws a Progress with no
 * value as a spinner, its label and its value text (`Running…` when it has
 * none), so the words are given in two parts and read as one sentence. Other
 * surfaces have no spinner: there the words alone are drawn.
 */
export function working($: $T, e: RenderInput<'Pane'>, words: string) {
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
          <Text>
            <Text color={colorOf(view.members, m.peer)}>{m.name}</Text>'s Claude
          </Text>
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
    !!view.portAsk ||
    (!!(gc?.grant.commits || gc?.grant.uncommitted) && !!gc?.settings && (gc.settings.total > 0 || gc.settings.incomplete === true)) ||
    (ports.some(p => !p.opened) && portsBlocked(view.canOpenPorts) !== undefined)
  )
}

/** The timeline's first line: what one's own Claude can read and, for a guest in the host's repository, that both are told of an overlap. */
export function firstLine(view: CorohRoomView): string | undefined {
  if (view.role === 'host') return view.members.some(m => m.role === 'guest') ? 'Your Claude can read what your guests and their Claudes are doing. Just ask.' : undefined
  const gc = view.guestCode
  const code = !!gc && (gc.grant.commits || gc.grant.uncommitted) && (gc.relation === 'same' || gc.relation === 'copy')
  return code
    ? `Your Claude can read this session and ${view.hostName ?? 'the host'}'s code, and is told when both Claudes change the same file. Just ask.`
    : 'Your Claude can read this session. Just ask.'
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
export const ONCE_IN =
  "Once you're in, everyone in the session sees your prompts and your Claude's notes and replies, and each Claude is told when both change the same file."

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

/** Why the room ended, what the session came to, and `Close`. */
function drawEnded($: $T, e: RenderInput<'Pane'>, view: CorohRoomView): RenderChildren[] {
  const { Box, Text, Button } = $.ui.resolve(e)
  const host = hostIs(view)
  const named = view.role === 'guest' && !!view.ended && Object.hasOwn(ENDED_BY_HOST, view.ended.reason)
  const s = view.endSummary
  const short = isShort(e)
  const came = s ? [summaryText(view.role, s, short), s.pulled && !short ? PULLED_STAYS : ''].filter(Boolean).join(' · ') : ''
  return [
    // With no reason known, the notice says what happened (a reload).
    view.ended || !view.notice ? (
      <Text color="warning">
        {named ? <Text color={colorOf(view.members, host.id)}>{host.name}</Text> : null}
        {endedSentence(view.ended, view.role)}
      </Text>
    ) : null,
    view.ended?.reason === 'failed' && view.ended.detail ? <Text dimColor>{view.ended.detail}</Text> : null,
    <Box flexDirection="row" justifyContent="space-between" gap={1}>
      <Text dimColor>{came}</Text>
      <Box flexShrink={0}>
        <Button key="close" label="Close" onPress={() => closeEnded($)} />
      </Box>
    </Box>,
  ]
}

/** What someone who is not in the room needs to see: why it ended (a host too), or a guest's code or join-code Input. */
function drawOutside($: $T, e: RenderInput<'Pane'>, view: CorohRoomView): RenderChildren[] {
  const { Box, Text, Input } = $.ui.resolve(e)
  if (view.state === 'ended') {
    return drawEnded($, e, view)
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
    ? section($, e, REPOS_TITLE, drawRepos($, e, view.code, view))
    : !host && open && gc && (gc.grant.commits || gc.grant.uncommitted)
      ? section($, e, REPOS_TITLE, [drawGuestRepos($, e, gc, view, d.ui), drawLimit($, e, view)])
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
              {dot($, e, view.members, m.peer)} {m.name}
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
      {view.offers && hasWork(view.offers) ? section($, e, WORK_TITLE, drawWork($, e, view.offers, view)) : null}
      {view.ports ? section($, e, PORTS_TITLE, drawPorts($, e, view.ports, view)) : null}
      {open && view.guestOffer && saysOfSent(view, view.guestOffer) ? section($, e, SENT_TITLE, drawSent($, e, view.guestOffer, view)) : null}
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
  const end = view.role === 'host' ? 'End' : 'Leave'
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
          {view.members.flatMap((m, i) => [i ? '   ' : '', dot($, e, view.members, m.peer), ` ${m.name}${m.peer === view.me ? ' (you)' : ''}`])}
        </Text>
      ) : (
        (short && readAloud($, e, view)) || <Text bold>coroh</Text>
      )}
      <Box flexDirection="row-reverse" gap={1} flexShrink={0}>
        <Box flexDirection="row" gap={1}>
          {open && warns(view) ? <Text color="warning">{SEE_ROOM}</Text> : null}
          {inside ? <Button key="tab" label={room ? 'Chat' : 'Room'} onPress={() => pickTab($, room ? 'chat' : 'room')} /> : null}
          {view.state === 'ended' ? null : <Button key={host ? 'stop' : 'leave'} label={view.endArmed ? `${end} now` : end} onPress={() => endPress($)} />}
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
  // A short pane has no room for the first line but while no one has said anything; a guest is told there.
  const first = open && (!short || (!host && !rows.length && !lines.some(l => l.kind === 'human'))) ? firstLine(view) : undefined
  const timeline = () => [
    ...drawTimeline($, e, rows, lines, {
      me: view.me,
      members: view.members,
      people: everyone(view),
      short,
      first,
      ...(open ? { toggle: (seq: number) => toggleNote($, seq) } : {}),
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
    foot: [...(terminal ? [] : [...faults(), ...asks()]), ...(open && !room ? drawCards($, e, view, ui) : []), notice],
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
              {dot($, e, view.members, m.peer)} {m.name}'s Claude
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

/** One thing a guest did: their name, in their colour while they are in the room, then fixed words. */
function activityLine($: $T, e: RenderInput<'Pane'>, members: readonly CorohMember[], identity: string, words: string) {
  const { Text } = $.ui.resolve(e)
  const here = members.some(m => m.role === 'guest' && identity && m.identity === identity)
  return (
    <Text dimColor {...(isShort(e) ? { wrap: 'truncate-end' as const } : {})}>
      · <Text {...(here ? { color: colorOf(members, identity) } : {})}>{nameOf(members, identity)}</Text> {words}
    </Text>
  )
}

/** Where this side's size warning stands, and its Button (limit.ts). */
function drawLimit($: $T, e: RenderInput<'Pane'>, view: CorohRoomView) {
  const { Box, Text, Button } = $.ui.resolve(e)
  return (
    <Box flexDirection="row" gap={1}>
      <Text>{limitLine(view)}</Text>
      <Button key="limit" label={view.limit ? BACK_TO_DEFAULTS : ALLOW_BIGGER} onPress={() => limitPress($, view.limit ? 'default' : 'off')} />
    </Box>
  )
}

/**
 * The host's Repositories section: the session's one repository, the box
 * `allow full clones` for everyone in the room, who asked for a clone or
 * took one, the two switches (one press either way each), the size warning and the newest
 * things guests did. A guest's name is looked up by identity among the
 * members now.
 */
function drawRepos($: $T, e: RenderInput<'Pane'>, code: CorohCodeView, view: CorohRoomView) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const { members } = view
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
      {drawLimit($, e, view)}
      {code.activity.slice(-ACTIVITY_SHOWN).map(a => activityLine($, e, members, a.identity, activityText(a)))}
    </Box>
  )
}

export const PORT_NOT_YET = 'not shared yet'
/** What the row's yes gives, as the dialog said it. */
export function portWouldReach(guests: number): string {
  return guests === 0 ? 'Everyone you let into this session would reach it as if from here.' : `T${theGuests(guests).slice(1)} in this session would reach it as if from here.`
}

/**
 * The host's Ports section: host-owned values only (ports.ts `portLine`).
 * Ports are added by command only (`/coroh forward <port>`); each has a
 * one-press Stop. A question about one that was left unanswered is a row with
 * its own yes, of two presses. A guest's name in an activity line is looked up by
 * identity among the members now; one no longer in the room is "a guest".
 */
function drawPorts($: $T, e: RenderInput<'Pane'>, ports: CorohPortsView, view: CorohRoomView) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const { members, portAsk: asked } = view
  return (
    <Box flexDirection="column">
      {ports.list.length === 0 && !asked ? <Text dimColor>{PORTS_EMPTY}</Text> : null}
      {ports.list.map(p => (
        <Box flexDirection="row">
          <Text>{portLine(p)}</Text>
          <Text> </Text>
          <Button key={`port-stop:${p.port}`} label="Stop" onPress={() => portStopPress($, p.port)} />
        </Box>
      ))}
      {asked ? (
        <Box flexDirection="column">
          <Text>
            {asked.port} at {asked.address} · {PORT_NOT_YET}
          </Text>
          <Text dimColor>{portWouldReach(asked.guests)}</Text>
          <Box flexDirection="row" gap={1}>
            <Button key={`port-share:${asked.port}`} label={(asked.armed ? portYesNow : portYes)(asked.port)} onPress={() => portSharePress($, asked.port)} />
            <Button key="port-forget" label="Forget" onPress={() => dropPort($)} />
          </Box>
        </Box>
      ) : null}
      {ports.activity.map(a => activityLine($, e, members, a.identity, portActivityText(a)))}
    </Box>
  )
}

/** After a room ended: how many refs its taken offers left. */
export function keptLine(n: number): string {
  return n === 1 ? '1 taken offer stays as a ref under refs/coroh/' : `${n} taken offers stay as refs under refs/coroh/`
}

export const WORK_TITLE = 'Work from guests'
export const WORK_NOTE = 'Reviewing copies commits into a coroh ref. Nothing is merged until you ask your Claude. Copied work stays until you drop it.'
export const OFFERS_CLOSED = 'No new work is taken while code sharing is off.'

/** Whether the host's section says anything: work in the list, or why there can be none. */
const hasWork = (offers: CorohOffersView): boolean => !offers.available || offers.list.length > 0

/** What guests sent (offers.ts), each as its card's row (cards.tsx). */
function drawWork($: $T, e: RenderInput<'Pane'>, offers: CorohOffersView, view: CorohRoomView) {
  const { Box, Text } = $.ui.resolve(e)
  if (!offers.available) return <Text dimColor>Work from guests is not available: {reasonText(offers.reason)}.</Text>
  return (
    <Box flexDirection="column">
      {offers.list.map(o => drawOfferItem($, e, view, o, 'row'))}
      {offers.older ? <Text dimColor>{olderLine(offers.older)}</Text> : null}
      {offers.accept ? null : <Text dimColor>{OFFERS_CLOSED}</Text>}
      <Text dimColor>{WORK_NOTE}</Text>
    </Box>
  )
}

export const SENT_TITLE = 'Work you sent'
/** The host takes offers, and this session has nothing to offer from. */
export const OFFERS_NEED = "Offers need the host's repository, or a clone of it."

/** Nothing to offer from, once the host has said what this session's folder is. */
const needsSource = (v: CorohRoomView): boolean => !!v.guestCode?.relation && !hasSource(v)
const saysOfSent = (v: CorohRoomView, go: CorohGuestOfferView): boolean => go.list.length > 0 || !!go.noBase || !go.hostOpen || needsSource(v)

/** How one of this guest's offers stands: the host's name in their colour, else fixed words. */
function sentState($: $T, e: RenderInput<'Pane'>, m: CorohMineView, name: RenderChildren): RenderChildren {
  switch (m.state) {
    case 'sent':
    case 'listed':
      return ['waiting for ', name]
    case 'pushing':
      return [name, ' is copying it']
    case 'taken':
      return [name, ' took it']
    default:
      return `not taken: ${stateWords(m)}`
  }
}

/**
 * What this guest sent (guestoffer.ts), and what stands in the way of
 * sending: the host takes nothing now, or there is nothing here to send from.
 */
function drawSent($: $T, e: RenderInput<'Pane'>, go: CorohGuestOfferView, v: CorohRoomView) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const open = go.list.filter(isOpen).length
  const host = hostIs(v)
  const name = () => <Text color={colorOf(v.members, host.id)}>{host.name}</Text>
  return (
    <Box flexDirection="column">
      {!go.hostOpen ? <Text dimColor>{name()} is not taking work right now.</Text> : needsSource(v) ? <Text dimColor>{OFFERS_NEED}</Text> : null}
      {go.noBase ? <Text dimColor>{NO_BASE_LINE}</Text> : null}
      {go.list.map(m => (
        <Box flexDirection="column">
          <Box flexDirection="row" justifyContent="space-between" gap={1}>
            <Text>
              {commitsText(m.commits)} · {sentState($, e, m, name())}
            </Text>
            {isOpen(m) ? (
              <Box flexShrink={0}>
                <Button key={`offer-withdraw:${m.n}`} label="Withdraw" onPress={() => offerWithdrawPress($, m.n)} />
              </Box>
            ) : null}
          </Box>
          {m.settings > 0 ? <Text color="warning">{mineSettingsLine(m.settings)}</Text> : null}
        </Box>
      ))}
      {go.older ? <Text dimColor>{olderLine(go.older)}</Text> : null}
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
/** A clone that has the host's newest commit (one's own checkout says so with YOU_HAVE_IT). */
export const HAVE_HEAD = 'You have it.'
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
 * drawn), and the host's new commits with their `Pull`. The host's branch and the settings paths are
 * host text the daemon cleaned: drawn here only (a pane is never sent to a
 * model).
 */
function drawGuestRepos($: $T, e: RenderInput<'Pane'>, gc: CorohGuestCodeView, view: CorohRoomView, ui: CorohPaneUi) {
  const { Box, Text } = $.ui.resolve(e)
  const host = view.hostName ?? 'the host'
  const { relation } = gc
  // A shallow or partial clone of the host's repository says why nothing can be fetched into it.
  const cannot = relation === 'same' && gc.repo !== 'ok' && !gc.copy ? `Fetching needs a full git repository here: ${REPO_REASONS[gc.repo] ?? REPO_REASONS.none}.` : undefined
  const has = relation === 'same' && gc.repo === 'ok'
  const about = cannot ?? (has ? YOU_HAVE_IT : gc.copy ? CLONED : relation === 'copy' ? mayClone(host) : relation ? notHere(host) : CHECKING_REPO)
  const at = gc.hostHead ? [[gc.hostBranch, gc.hostHead.slice(0, 7)].filter(Boolean).join(' @ ')] : []
  const line = isShort(e) ? { wrap: 'truncate-end' as const } : {}
  const more = gc.settings ? gc.settings.total - gc.settings.paths.length : 0
  return (
    <Box flexDirection="column">
      {repoLine($, e, [`${host}'s repository`, ...at])}
      {gc.cloning ? working($, e, CLONING) : <Text dimColor {...line}>{about}</Text>}
      {gc.job === 'running' || gc.pull?.state === 'running' ? drawPulling($, e, view) : drawPullItem($, e, view, ui, 'row')}
      {!has && gc.copy && gc.hasHead && !gc.cloning ? <Text dimColor {...line}>{HAVE_HEAD}</Text> : null}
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
