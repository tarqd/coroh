// The coroh pane (plan §4 "Pane"). Drawn from $.state and this load's
// module memory only (the ticket is `S.ticket`, never in $.state); a pane is
// never sent to a model, so names and chat text may be shown here (never in
// a command answer). The actions behind its buttons are in host.ts.
//
// Regions, top to bottom on every surface (`layout`): the header (state,
// the primary buttons, a summary of fixed words and numbers: `hostSummary`,
// `guestSummary`), the attention block (only when it holds something), the
// tabs, the body (the pane's one `overflowY="scroll"` Box: the transcript
// oldest first, the newest at the bottom, as the engine's own) and the chat
// Input right below it. On the terminal everything but the body stays put;
// every other surface scrolls the whole tree. A short
// terminal pane (`isShort`: under SHORT_ROWS body rows, as an inline pane
// on an 80-column terminal is) cuts the pinned regions down and leads with
// the join requests, so what waits for the person is not what is cut off.
//
// The tab (`tab:chat`, `tab:room`) is the person's own choice: the `pane`
// atom, written by their press only, no daemon route, no answer. Both tabs
// are always Buttons, the shown one's label marked, so a press never takes
// away the control that holds the focus. A new
// room starts on Chat. `scrollPane` moves the pane to its end (on open, the
// guest's first rows, the person's own sent line, the Chat press: the
// terminal's body Box, elsewhere the whole tree, so the newest rows and the
// chat Input show) or to its start (the Room press), never from a render
// hook; a scroll that fails changes nothing.
//
// Host attention: capture stopped, rows not sent, the standing exposure
// notices, the last notice (not dim: it says what a press did, and a
// second press's confirmation lands here), then while hosting the
// pairing-code Input, inside a bordered `Join requests: N waiting` box
// while anyone waits (the first REQUESTS_SHOWN with `Reject` and what
// admitting also gives, the rest counted), and a box for each guest who
// asked for a full copy, with `Allow a full copy` (two presses, code.ts) and
// `Refuse`. The pairing-code Input stays drawn while
// hosting so the focus never falls through to the chat Input. Off the
// terminal the standing lines (capture stopped, rows not sent, exposure),
// the last notice and, while anyone waits, `requestsAbove` are drawn again
// (and `copiesAbove`) right above the chat Input, since there the whole tree scrolls and the
// pane is moved to its end (a guest's pane repeats its last notice there
// the same way). Host Chat:
// the chat lines, each guest's with `to Claude` (timeline.tsx
// `drawChatLine`). Host Room, each a titled section: People (each guest
// with `Kick`, `Lock`/`Unlock`), Code (`drawCode`), Ports
// (`drawPorts`), Invite (the ticket and its sentence),
// Details (binary, identity). Every Button's key carries the id it acts on
// (`kick:<peer>`, `reject:<peer>`, `copy-allow:<identity>`, `fwd:<seq>`, `port-stop:<port>`), never
// a name; `fwd:` is only ever a chat line's `to Claude`.
//
// Guest (`drawGuest`): the header holds `Leave` while live and, joined, the
// host session's status. Attention: the last notice; `asking to join`; the
// fixed notice of whose session this is; the pairing code to read to the
// host, in a bordered box; the join-code Input; the sentence for why the
// room ended (a denial's chosen by the daemon's code; the daemon's fixed
// detail for `failed` only); the worktree's stays-after-end line; before
// the person is let in, the identity this join runs as. Before joining, and
// in a room that ended before they were let in, only the header and
// attention are drawn. Guest Chat: the
// timeline (timeline.tsx: the daemon's rows and the chat, merged by time,
// a row's text cut to 40 lines or 4000 characters first; the host's prompt
// under `› <host>`, a reply under `● Claude`, read as markdown into Box,
// Text and Code only, rich.ts: a link or image is text, never an element;
// a tool call one dim line). Guest Room: People, Code (`drawGuestCode`),
// Copy (`drawClone`, `copy-clone-cd`), Ports (`drawGuestPorts`:
// `port-open:<port>`, both links with Copy, `port-close:<port>`), Worktree (where the session works now, the `cd`
// line with `Copy cd command`, how to go back), Details.
//
// The Inputs are the only way chat or a code leaves this mod: text typed
// after `/coroh` reaches the model (DESIGN.md §12), text typed here does
// not. Each sends exactly what was typed to its route.

import type { RenderChildren, RenderInput } from 'claude-code'

import { CLONE_ASKING, cloneLine, cloneRunningLine, cloneSentence, copyCloneCd, paneClonePath } from './clone'
import { activityText, askedText, codePress, copyPress, copyStopPress, headPhrase, nameOf, reasonText } from './code'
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
import { admit, copyInvite, forward, kick, reject, say, setLock, stop } from './host'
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
import { PORTS_EMPTY, PORTS_TITLE, admitLine, portActivityText, portLine, portStopPress } from './ports'
import { PANE_UI, S, getChat, getPaneUi, getRoom, getRows, getWorkspace, openOffers, scrollPane, setPaneUi, staleText } from './shared'
import type { $T } from './shared'
import { drawTimeline } from './timeline'
import { cdCommand, copyCd } from './workspace'
import type {
  CorohChatLine,
  CorohCloneView,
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
  CorohWorkspace,
} from '../types'

export { admit, say }
export { MORE, ROW_DRAW_LINES, clip } from './timeline'

/** The standing line while capture has stopped and the room is still open. */
export const CAPTURE_STOPPED =
  'capture has stopped: guests are no longer receiving this conversation. /coroh stop, then /coroh share, opens a new room.'

/** "N rows were not sent to guests", or undefined when every row went. */
export function lostLine(c: { badIds: number; lost: number } | undefined): string | undefined {
  if (!c) return undefined
  const n = c.badIds + c.lost
  if (n <= 0) return undefined
  const bad = c.badIds > 0 ? ` (${c.badIds} with an id that is not a uuid)` : ''
  return `${n} row${n === 1 ? ' was' : 's were'} not sent to guests${bad}`
}

/** Why a guest's room ended, as the pane says it (a fixed sentence per reason). */
export const ENDED_SENTENCES: Readonly<Record<string, string>> = {
  denied: 'The host did not let you in.',
  kicked: 'The host removed you from the room.',
  host_closed: 'The host closed the room.',
  left: 'You left the room.',
  failed: 'The connection to the room failed.',
  lease: 'The room closed: this session stopped answering the coroh daemon.',
  claude_exited: 'The room closed: Claude Code exited.',
  signal: 'The room closed: the coroh daemon was stopped.',
}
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

/** The pane's sentence for why a guest's room ended. */
export function endedSentence(ended: CorohRoomView['ended']): string {
  const own = (table: Readonly<Record<string, string>>, k: string | undefined) => (k !== undefined && Object.hasOwn(table, k) ? table[k] : undefined)
  if (!ended) return ENDED_OTHER
  if (ended.reason === 'denied') {
    if (ended.code === 'proto_mismatch' && ended.hostProto !== undefined && ended.ownProto !== undefined) {
      return protoSentence(ended.hostProto, ended.ownProto)
    }
    return own(DENIED_SENTENCES, ended.code) ?? DENIED_SENTENCES.other ?? ENDED_OTHER
  }
  return own(ENDED_SENTENCES, ended.reason) ?? ENDED_OTHER
}

/** The fixed notice of whose session a guest watches. */
export function watching(host: string): string {
  return `You are watching ${host}'s Claude Code session. Chat goes to people, not to Claude. Only ${host} can send to their Claude.`
}

/** The tabs' keys: the person's own view choice only (no daemon route, no consent). */
export const TAB_CHAT = 'tab:chat'
export const TAB_ROOM = 'tab:room'
/** What leads the shown tab's label. */
export const TAB_SHOWN = '• '
/** The foot's pointer to the requests box (off the terminal, where the tree scrolls). */
export function requestsAbove(n: number): string {
  return `Join requests: ${n} waiting, at the top of the pane`
}

/** The same for guests who asked for a full copy. */
export function copiesAbove(n: number): string {
  return `${n} guest${n === 1 ? '' : 's'} asked for a full copy: answer at the top of the pane`
}

/** Join requests drawn in full in the requests box; the rest are counted. */
export const REQUESTS_SHOWN = 3
/**
 * Below this many body rows the terminal's pane is short (an inline pane on
 * an 80-column terminal gets 6 at 24 rows, 11 at 40), and what is pinned
 * would take every row: `isShort`.
 */
export const SHORT_ROWS = 16
/** Join requests drawn in full in a short pane. */
export const REQUESTS_SHOWN_SHORT = 1

/**
 * A short terminal pane: the pinned regions are cut down so the body keeps
 * rows. Each exposure notice one row (cut at its end), the notice at most
 * two, the header's summary and the guest's session line left to the Room
 * tab (the summary stays while it warns), and the requests box first in the
 * attention block, unbordered, with one request in full. Other surfaces
 * scroll the whole tree and are never short.
 */
export function isShort(e: RenderInput<'Pane'>): boolean {
  return e.surface === 'terminal' && typeof e.props.scroll?.bodyRows === 'number' && e.props.scroll.bodyRows < SHORT_ROWS
}
/** The Chat tab with nothing in it yet. */
export const GUEST_EMPTY = "Nothing here yet. What the host's Claude says and does shows here."
export const HOST_EMPTY = 'No chat yet.'
/** What a guest's summary line ends with while the Room tab holds a warning. */
export const SEE_ROOM = '! see Room'

/** A tab press: the person's choice, then the edge the pane opens at. */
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

/**
 * The tabs row: both tabs are always Buttons under their own keys, the shown
 * one's label marked (`TAB_SHOWN`), so the control the person just pressed is
 * still there after the press and keeps the focus (a control that vanished
 * would hand it to the next one, in the body). `extra` (Chat only) pushed right.
 */
function drawTabs($: $T, e: RenderInput<'Pane'>, ui: CorohPaneUi) {
  const { Box, Button } = $.ui.resolve(e)
  const tab = (which: CorohPaneUi['tab'], label: string) => (
    <Button
      key={which === 'chat' ? TAB_CHAT : TAB_ROOM}
      label={ui.tab === which ? `${TAB_SHOWN}${label}` : label}
      onPress={() => pickTab($, which)}
    />
  )
  return (
    <Box flexDirection="row" gap={2}>
      {tab('chat', 'Chat')}
      {tab('room', 'Room')}
    </Box>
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

/** The binary and identity lines, adjacent, binary first (the Room tab's Details). */
function drawDetails($: $T, e: RenderInput<'Pane'>, view: CorohRoomView, lead?: string) {
  const { Text } = $.ui.resolve(e)
  return section($, e, 'Details', [
    lead ? <Text dimColor>{lead}</Text> : null,
    <Text dimColor wrap="truncate-middle">
      binary {view.bin}
    </Text>,
    view.identity ? <Text dimColor>identity {view.identity}</Text> : null,
  ])
}

/**
 * The pane's regions, the same order on every surface: header, attention,
 * tabs, the body, the chat Input. The terminal pins what is stacked around
 * its one scroll Box; elsewhere the whole tree scrolls, with a row between
 * regions, and the pane is moved to its end (`scrollPane`), so `standing`
 * (the host's standing lines, also in the attention block) is drawn again
 * right above the chat Input there: it stays in view at either end
 * (DESIGN.md §10, exposure changes stay in view).
 */
function layout(
  $: $T,
  e: RenderInput<'Pane'>,
  parts: {
    header: RenderChildren
    attention: RenderChildren[]
    standing?: RenderChildren[]
    tabs?: RenderChildren
    body?: RenderChildren
    composer?: RenderChildren
  },
) {
  const { Box } = $.ui.resolve(e)
  const shown = (xs: RenderChildren[] | undefined) => (xs ?? []).filter(x => x !== null && x !== undefined && x !== false)
  const attention = shown(parts.attention)
  const att = attention.length ? <Box flexDirection="column">{attention}</Box> : null
  const standing = e.surface === 'terminal' || parts.body === undefined ? [] : shown(parts.standing)
  const foot = standing.length ? <Box flexDirection="column">{standing}</Box> : null
  const body =
    parts.body !== undefined ? (
      <Box flexDirection="column" overflowY="scroll">
        {parts.body}
      </Box>
    ) : null
  return (
    <Box flexDirection="column" {...(e.surface === 'terminal' ? {} : { gap: 1 })}>
      {parts.header}
      {att}
      {parts.tabs ?? null}
      {body}
      {foot}
      {parts.composer ?? null}
    </Box>
  )
}

export async function drawPane($: $T, e: RenderInput<'Pane'>) {
  const { Box, Text } = $.ui.resolve(e)
  const view = await getRoom($)
  const lines = await getChat($)
  if (!view) {
    return (
      <Box flexDirection="column">
        <Text dimColor>Not sharing. /coroh share opens a room; /coroh join {'<ticket>'} joins one.</Text>
      </Box>
    )
  }
  const ui = await getPaneUi($).catch(() => PANE_UI)
  if (view.role === 'guest') {
    // The copy's path, only if it is the one this session expects (clone.ts).
    const clone = view.state === 'joined' ? view.guestCode?.clone : undefined
    const clonePath = clone ? await paneClonePath($, clone).catch(() => undefined) : undefined
    return drawGuest($, e, view, lines, await getRows($), await getWorkspace($).catch(() => null), clone && clonePath ? { clone, path: clonePath } : undefined, ui)
  }
  return drawHost($, e, view, lines, ui)
}

/** What of the host's code is shared, in a summary line's words. */
function codeWord(grant: { commits: boolean; uncommitted: boolean }): string {
  return grant.commits ? `Code: on${grant.uncommitted ? ' (uncommitted included)' : ''}` : 'Code: off'
}

/** The host's summary line: fixed words and numbers only. */
export function hostSummary(view: CorohRoomView): string {
  const guests = view.members.filter(m => m.role === 'guest').length
  const parts = [guests === 0 ? 'No guests yet' : `${guests} guest${guests === 1 ? '' : 's'}`]
  if (view.code) parts.push(codeWord(view.code.grant))
  if (view.ports?.list.length) parts.push(`Ports: ${view.ports.list.length}`)
  const offers = openOffers(view)
  if (offers > 0) parts.push(`Offers: ${offers} open`)
  return parts.join(' · ')
}

/** A host's pane (plan §4 "Host pane"). */
function drawHost($: $T, e: RenderInput<'Pane'>, view: CorohRoomView, lines: readonly CorohChatLine[], ui: CorohPaneUi) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const live = view.state !== 'ended'
  const host = view.role === 'host'
  const hosting = host && view.state === 'hosting'
  const status = [view.role, view.state, view.locked ? 'locked' : undefined].filter(Boolean).join(' · ')
  const lost = host ? lostLine(view.capture) : undefined
  const ticket = hosting ? S.ticket : undefined
  const guests = view.members.filter(m => m.role === 'guest')
  const short = isShort(e)
  const shown = short ? REQUESTS_SHOWN_SHORT : REQUESTS_SHOWN
  const n = view.requests.length
  // One instance, keyed as always. It stays drawn while hosting, in the box
  // while a request waits and alone otherwise: an Input that vanished under
  // the person's typing would hand the focus to the next one in the pane,
  // the chat Input, so their next keys would go to the guests.
  const admitInput = (
    <Input key="admit" label="pairing code" placeholder="the code they read to you" submitLabel="let in" onSubmit={value => admit($, value)} />
  )
  const header = (
    <Box flexDirection="column">
      <Box flexDirection="row" justifyContent="space-between">
        <Text bold>coroh · {status}</Text>
        {hosting ? (
          <Box flexDirection="row" gap={1}>
            {ticket ? <Button key="copy" label="Copy invite" onPress={press => copyInvite($, press.surface)} /> : null}
            <Button key="stop" label="Stop sharing" onPress={() => stop($).then(() => undefined)} />
          </Box>
        ) : null}
      </Box>
      {hosting && !short ? <Text dimColor>{hostSummary(view)}</Text> : null}
    </Box>
  )
  const requests =
    hosting && n > 0 ? (
      <Box flexDirection="column" {...(short ? {} : { borderStyle: 'round' as const, borderColor: 'warning', paddingX: 1 })}>
        <Text bold color="warning" {...(short ? { inverse: true } : {})}>
          Join requests: {n} waiting
        </Text>
        {view.requests.slice(0, shown).map(r => {
          const gives = admitLine(r.ports)
          return (
            <Box flexDirection="column">
              <Box flexDirection="row">
                <Text>
                  waiting: {r.name} ({r.kind}, {r.known ? 'known' : 'unknown'})
                </Text>
                <Text> </Text>
                <Button key={`reject:${r.peer}`} label="Reject" onPress={() => reject($, r.peer)} />
              </Box>
              {gives ? (
                <Text color="warning">{gives}</Text>
              ) : null}
              {view.code?.grant.commits ? <Text color="warning">{admitCode(view.code.grant.uncommitted)}</Text> : null}
            </Box>
          )
        })}
        {n > shown ? <Text dimColor>and {n - shown} more waiting</Text> : null}
        {admitInput}
      </Box>
    ) : hosting ? (
      admitInput
    ) : null
  // Guests outside this repository who asked for a full copy: each waits a
  // short while for the answer, so they are drawn here and not in the Code section.
  const askers = hosting ? (view.code?.guests ?? []).filter(g => g.asked) : []
  const copies = askers.length ? (
    <Box flexDirection="column" {...(short ? {} : { borderStyle: 'round' as const, borderColor: 'warning', paddingX: 1 })}>
      {askers.map(g => (
        <Box flexDirection="row" gap={1}>
          <Text bold color="warning">
            {askedText(nameOf(view.members, g.identity))}
          </Text>
          <Button key={`copy-allow:${g.identity}`} label={ALLOW_COPY} onPress={() => copyPress($, g.identity)} />
          <Button key={`copy-refuse:${g.identity}`} label="Refuse" onPress={() => copyStopPress($, g.identity)} />
        </Box>
      ))}
    </Box>
  ) : null
  const cut = short ? { wrap: 'truncate-end' as const } : {}
  const notice = view.notice ? <Text {...(short ? { maxLines: 2 } : {})}>{view.notice}</Text> : null
  // Made twice (`layout` draws its `standing` again off the terminal), each time new elements.
  const standingLines = () => [
    hosting && view.capture?.stopped ? <Text color="error">{CAPTURE_STOPPED}</Text> : null,
    lost ? <Text color="warning">{lost}</Text> : null,
    ...view.exposure.map(x => (
      <Text color="warning" {...cut}>
        ! {x.text}
      </Text>
    )),
  ]
  const standing = standingLines()
  // Off the terminal the whole tree scrolls and the pane sits at its end, so
  // the foot repeats the last notice (a second press's question) and says
  // that join requests wait at the top (the box itself, with its Input, is
  // drawn once).
  const footLines = () => [
    ...standingLines(),
    view.notice ? <Text>{view.notice}</Text> : null,
    hosting && n > 0 ? (
      <Text bold color="warning">
        {requestsAbove(n)}
      </Text>
    ) : null,
    askers.length ? (
      <Text bold color="warning">
        {copiesAbove(askers.length)}
      </Text>
    ) : null,
  ]
  // After the room ended: the refs its taken offers left stay (offers.ts).
  const kept = !live && host && view.offersKept ? <Text color="warning">{keptLine(view.offersKept)}</Text> : null
  // A short pane leads with what waits for the person, so it is not the part cut off.
  const attention = short ? [requests, copies, notice, kept, ...standing] : [...standing, notice, kept, copies, requests]
  // The chat through the timeline, for its bounds: the newest lines that fit, the older ones counted.
  const chatBody = lines.length ? (
    drawTimeline($, e, [], lines, hosting ? { forward: (seq: number) => forward($, seq), me: view.me } : {})
  ) : (
    <Text dimColor>{HOST_EMPTY}</Text>
  )
  if (!hosting) {
    return layout($, e, { header, attention, standing: footLines(), body: chatBody, composer: live ? drawComposer($, e) : undefined })
  }
  const room = (
    <Box flexDirection="column" gap={1}>
      {section($, e, 'People', [
        guests.length === 0 ? <Text dimColor>No guests yet.</Text> : null,
        ...guests.map(m => (
          <Box flexDirection="row">
            <Text>
              guest: {m.name} ({m.kind})
            </Text>
            <Text> </Text>
            <Button key={`kick:${m.peer}`} label="Kick" onPress={() => kick($, m.peer)} />
          </Box>
        )),
        <Box flexDirection="row">
          <Text>{view.locked ? 'Locked: no one new can ask to join.' : 'Unlocked: anyone with the ticket can ask.'}</Text>
          <Text> </Text>
          <Button key="lock" label={view.locked ? 'Unlock' : 'Lock'} onPress={() => setLock($, !view.locked)} />
        </Box>,
        n === 0 ? <Text dimColor>No one is waiting.</Text> : null,
      ])}
      {view.code ? section($, e, CODE_TITLE, drawCode($, e, view.code, view.members)) : null}
      {view.offers ? section($, e, OFFERS_TITLE, drawOffers($, e, view.offers, view.members)) : null}
      {view.ports ? section($, e, PORTS_TITLE, drawPorts($, e, view.ports, view.members)) : null}
      {ticket
        ? section($, e, 'Invite', [<Text>Invite (people ask with this ticket; you let each one in)</Text>, <Text>{ticket}</Text>])
        : null}
      {drawDetails($, e, view)}
    </Box>
  )
  return layout($, e, {
    header,
    attention,
    standing: footLines(),
    tabs: drawTabs($, e, ui),
    body: ui.tab === 'room' ? room : chatBody,
    composer: drawComposer($, e),
  })
}

/** Lines of the Code section, for tests and the pane alike. */
export const CODE_TITLE = 'Code'
export const CODE_IS_ON = 'Code sharing: on'
export const CODE_IS_OFF = 'Code sharing: off'
export const UNCOMMITTED_ON = 'Uncommitted changes: shared'
export const UNCOMMITTED_OFF = 'Uncommitted changes: not shared'
export const ALLOW_COPY = 'Allow a full copy'
/** An allowed copy whose guest is no longer in the room. */
export const LEFT_GUEST = 'a guest who left'

/** The join-request line while code is shared: what admitting gives (`uncommitted` too, unless that is off). */
export function admitCode(uncommitted: boolean): string {
  return `admitting lets them read this conversation and, if they are in this repository, your code${uncommitted ? ' and uncommitted changes' : ''}`
}

/**
 * The host's Code section: the two switches (one press either way), then
 * the guests outside this repository, each with the full copy they may be
 * allowed (two presses) or may take now (`Stop`). A guest who asked is in
 * the attention block instead. The folder is drawn here only (never in a
 * model request). A guest's name is looked up by identity among the members
 * now.
 */
function drawCode($: $T, e: RenderInput<'Pane'>, code: CorohCodeView, members: readonly CorohMember[]) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (!code.available) {
    return (
      <Box flexDirection="column">
        <Text dimColor>Code sharing is not available: {reasonText(code.reason)}.</Text>
      </Box>
    )
  }
  const { commits, uncommitted } = code.grant
  // Wanted, but the repository can't share it now: it goes on by itself once it can.
  const refused = commits && !uncommitted && code.want.uncommitted ? code.uncommittedReason : undefined
  const outside = code.guests.filter(g => !g.asked && (g.relation === 'copy' || (g.relation === 'other' && commits)))
  return (
    <Box flexDirection="column">
      <Text>Folder: {code.root ?? ''}</Text>
      <Text dimColor>Checkout: {headPhrase(code.head, code.branch)}</Text>
      <Box flexDirection="row">
        <Text>{commits ? CODE_IS_ON : CODE_IS_OFF}</Text>
        <Text> </Text>
        <Button key="code-share" label={code.want.code ? 'Stop' : 'Turn on'} onPress={() => codePress($, 'code', !code.want.code)} />
      </Box>
      {commits ? (
        <Box flexDirection="row">
          <Text>{uncommitted ? UNCOMMITTED_ON : UNCOMMITTED_OFF}</Text>
          <Text> </Text>
          <Button
            key="code-uncommitted"
            label={code.want.uncommitted ? 'Stop' : 'Turn on'}
            onPress={() => codePress($, 'uncommitted', !code.want.uncommitted)}
          />
        </Box>
      ) : null}
      {refused ? <Text dimColor>{reasonText(refused)}</Text> : null}
      {outside.map(g => (
        <Box flexDirection="row">
          <Text>
            {g.relation === 'copy'
              ? `${nameOf(members, g.identity, LEFT_GUEST)}: may take a full copy`
              : `${nameOf(members, g.identity)}: not in this repository.`}
          </Text>
          <Text> </Text>
          {g.relation === 'copy' ? (
            <Button key={`copy-stop:${g.identity}`} label="Stop" onPress={() => copyStopPress($, g.identity)} />
          ) : (
            <Button key={`copy-allow:${g.identity}`} label={ALLOW_COPY} onPress={() => copyPress($, g.identity)} />
          )}
        </Box>
      ))}
      {code.activity.map(a => (
        <Text dimColor>· {activityText(a, nameOf(members, a.identity))}</Text>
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
export const OFFERS_NEED = "Offers need the host's repository, or a copy made with /coroh clone."

/**
 * A guest's Offer section (guestoffer.ts): whether the host takes
 * offers, or what an offer needs when this session has nothing to offer
 * from (once the host has said what its folder is), and this guest's own
 * offers (own values and fixed words only).
 */
function drawGuestOffer($: $T, e: RenderInput<'Pane'>, go: CorohGuestOfferView, v: CorohRoomView) {
  const { Box, Text, Button } = $.ui.resolve(e)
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
    </Box>
  )
}

// The guest's Code section lines, for tests and the pane alike.

/** Until the host has answered (the daemon asks at join). */
export const CHECKING_REPO = "Checking whether this is the host's repository."
export const SAME_REPO = 'Same repository as the host'
export const OTHER_REPO = "Not the host's repository: /coroh clone asks the host for a copy"
export const COPY_ALLOWED_LINE = "Not the host's repository. The host allows you a full copy: /coroh clone makes one."
export const GUEST_UNCOMMITTED_ON = 'Uncommitted changes: shared by the host'
export const NOT_FETCHED = 'Not fetched yet.'
export const FETCHED_CURRENT = "You fetched the host's current HEAD."
export const FETCH_RUNNING = 'A fetch from the host is running.'
export const DIFFERENT_REPO = "This folder is a different repository from the host's, so its commits can't be fetched here."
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
 * A guest's Code section: what this session is to the host's repository,
 * and what it can read or fetch. The host's branch and the settings paths are host
 * text the daemon cleaned: drawn here only (a pane is never sent to a model).
 */
function drawGuestCode($: $T, e: RenderInput<'Pane'>, gc: CorohGuestCodeView) {
  const { Box, Text } = $.ui.resolve(e)
  const { relation } = gc
  // A folder that is no full repository of its own says why nothing can be fetched into it.
  const repo = gc.repo !== 'ok' && gc.repo !== 'none' ? `Fetching needs a full git repository here: ${REPO_REASONS[gc.repo] ?? REPO_REASONS.none}.` : undefined
  const lines: (string | undefined)[] = []
  if (gc.clone?.asking) lines.push(CLONE_ASKING)
  else if (relation === 'other') lines.push(OTHER_REPO, repo)
  else if (relation === 'copy') lines.push(gc.repo === 'ok' ? DIFFERENT_REPO : repo, gc.clone?.state === 'done' ? undefined : COPY_ALLOWED_LINE)
  else if (relation === 'same') {
    lines.push(SAME_REPO, repo)
    if (gc.grant.commits && !repo) lines.push(gc.job === 'running' ? FETCH_RUNNING : staleText(gc) ?? (gc.fetchedHead ? FETCHED_CURRENT : NOT_FETCHED))
  } else lines.push(CHECKING_REPO)
  const answered = relation === 'same' || relation === 'copy'
  const more = gc.settings ? gc.settings.total - gc.settings.paths.length : 0
  return (
    <Box flexDirection="column">
      {gc.hostHead ? <Text dimColor>Host's checkout: {headPhrase(gc.hostHead, gc.hostBranch)}</Text> : null}
      {lines.filter(l => l !== undefined).map((l, i) => (i === 0 ? <Text>{l}</Text> : <Text dimColor>{l}</Text>))}
      {answered ? <Text>{gc.grant.uncommitted ? GUEST_UNCOMMITTED_ON : UNCOMMITTED_OFF}</Text> : null}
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

/** The guest's worktree lines (plan §6.3), for tests and the pane alike. */
export function worktreeLine(m: NonNullable<CorohWorkspace['moved']>): string {
  return `This session works in ${m.path} on branch ${m.branch}.`
}
export const SHELL_NOTE = 'Your own shell (! commands) and the Changes panel may still be in the old folder:'
/** After the room ended: the move stands (plan §6.4). */
export const STAYS_AFTER_END = "The room ended; this session stays in coroh's worktree, which is yours."
/** How to go back, and how to remove it. */
export function leaveHint(m: NonNullable<CorohWorkspace['moved']>): string {
  return `/coroh worktree leave goes back to ${m.from} and keeps the worktree; /coroh worktree discard removes it and its branch.`
}

/** Where `/coroh worktree` moved the session: the guest's own folder and branch, the `cd` line, and how to go back. */
function drawWorktree($: $T, e: RenderInput<'Pane'>, moved: NonNullable<CorohWorkspace['moved']>) {
  const { Box, Text, Button } = $.ui.resolve(e)
  return (
    <Box flexDirection="column">
      <Text>{worktreeLine(moved)}</Text>
      <Text dimColor>{SHELL_NOTE}</Text>
      <Box flexDirection="row">
        <Text>{cdCommand(moved.path)}</Text>
        <Text> </Text>
        <Button key="copy-cd" label="Copy cd command" onPress={press => copyCd($, press.surface)} />
      </Box>
      <Text dimColor>{leaveHint(moved)}</Text>
    </Box>
  )
}

/**
 * The copy `/coroh clone` asked for (clone.ts), at the path this session
 * expects (checked by the caller): waiting for the host, running, done with its `cd` line and
 * `Copy cd command`, or failed with its code's sentence (until the next copy
 * starts or the room ends). The guest's own path and fixed sentences only.
 */
function drawClone($: $T, e: RenderInput<'Pane'>, c: { clone: CorohCloneView; path: string }) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (c.clone.state === 'running') return <Text dimColor>{c.clone.asking ? CLONE_ASKING : cloneRunningLine(c.path)}</Text>
  if (c.clone.state === 'failed') return <Text color="warning">{cloneSentence(c.clone.code)}</Text>
  return (
    <Box flexDirection="column">
      <Text>{cloneLine(c.path)}</Text>
      <Box flexDirection="row">
        <Text>{cdCommand(c.path)}</Text>
        <Text> </Text>
        <Button key="copy-clone-cd" label="Copy cd command" onPress={press => copyCloneCd($, press.surface)} />
      </Box>
    </Box>
  )
}

/** A guest's summary line: fixed words and numbers only, and whether the Room tab holds a warning. */
export function guestSummary(view: CorohRoomView, clone: { clone: CorohCloneView } | undefined): { text: string; warn: boolean } {
  const parts: string[] = []
  const gc = view.guestCode
  const grant = gc?.grant
  if (gc && grant?.commits && gc.relation !== 'other') parts.push(codeWord(grant))
  const ports = view.guestPorts ?? []
  const open = ports.filter(p => p.opened).length
  if (ports.length) parts.push(`Ports: ${ports.length} offered${open ? `, ${open} open` : ''}`)
  const mine = view.guestOffer?.list.filter(isOpen).length ?? 0
  if (mine > 0) parts.push(`Offers: ${mine}`)
  const shown = !!(grant?.commits || grant?.uncommitted)
  const warn =
    (shown && !!gc?.settings && (gc.settings.total > 0 || gc.settings.incomplete === true)) ||
    (ports.length > 0 && ports.some(p => !p.opened) && portsBlocked(view.canOpenPorts) !== undefined) ||
    clone?.clone.state === 'failed'
  if (warn) parts.push(SEE_ROOM)
  return { text: parts.join(' · '), warn }
}

/** A guest's pane (plan §4 "Guest pane"). */
function drawGuest(
  $: $T,
  e: RenderInput<'Pane'>,
  view: CorohRoomView,
  lines: readonly CorohChatLine[],
  rows: readonly CorohRowView[],
  ws: CorohWorkspace | null,
  clone: { clone: CorohCloneView; path: string } | undefined,
  ui: CorohPaneUi,
) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const status = ['guest', view.state].join(' · ')
  const host = view.hostName
  const joined = view.state === 'joined'
  const live = view.state !== 'ended'
  const ended = view.state === 'ended' ? view.ended : undefined
  const short = isShort(e)
  const summary = joined ? guestSummary(view, clone) : undefined
  // Tabs and a body only once the person was let in (told of the join, or
  // rows held): a room that ended before that has no transcript to promise.
  const inRoom = joined || (!live && (view.told?.join === true || rows.length > 0))
  const header = (
    <Box flexDirection="column">
      <Box flexDirection="row" justifyContent="space-between">
        <Text bold>coroh · {status}</Text>
        {live ? <Button key="leave" label="Leave" onPress={() => stop($).then(() => undefined)} /> : null}
      </Box>
      {joined && !short ? (
        <Text dimColor>
          {host ?? 'The host'}'s session: {view.session.status}
        </Text>
      ) : null}
      {summary?.text && (summary.warn || !short) ? summary.warn ? <Text color="warning">{summary.text}</Text> : <Text dimColor>{summary.text}</Text> : null}
    </Box>
  )
  const attention = [
    view.notice ? <Text {...(short ? { maxLines: 2 } : {})}>{view.notice}</Text> : null,
    view.state === 'connecting' ? <Text>asking to join</Text> : null,
    host && !joined && live ? <Text>{watching(host)}</Text> : null,
    view.state === 'pending' && view.join ? (
      <Box borderStyle="round" borderColor="warning" paddingX={1}>
        <Text bold>
          pairing code {view.join.code}: read this code to the host
        </Text>
      </Box>
    ) : null,
    view.state === 'need_code' ? (
      <Input key="code" label="join code" placeholder="the code the host gave you" submitLabel="send" onSubmit={value => sendCode($, value)} />
    ) : null,
    view.state === 'ended' ? <Text color="warning">{endedSentence(ended)}</Text> : null,
    view.state === 'ended' && ended?.reason === 'failed' && ended.detail ? <Text dimColor>{ended.detail}</Text> : null,
    view.state === 'ended' && ws?.moved ? <Text color="warning">{STAYS_AFTER_END}</Text> : null,
    // Which of the person's own identities this join runs as, while there is no Room tab to show it in.
    !inRoom && view.identity ? <Text dimColor>identity {view.identity}</Text> : null,
  ]
  if (!inRoom) return layout($, e, { header, attention })
  const items = rows.length + lines.length
  const chat = items ? drawTimeline($, e, rows, lines, { host }) : <Text dimColor>{GUEST_EMPTY}</Text>
  const people = view.members.length
    ? view.members.map(m => (
        <Text dimColor>
          {m.role}: {m.name}
          {m.peer === view.me ? ' (you)' : ''}
        </Text>
      ))
    : host
      ? [<Text dimColor>host: {host}</Text>]
      : []
  const room = (
    <Box flexDirection="column" gap={1}>
      {people.length ? section($, e, 'People', people) : null}
      {joined && view.guestCode && (view.guestCode.grant.commits || view.guestCode.grant.uncommitted)
        ? section($, e, CODE_TITLE, drawGuestCode($, e, view.guestCode))
        : null}
      {joined && clone ? section($, e, 'Copy', drawClone($, e, clone)) : null}
      {joined && view.guestOffer ? section($, e, OFFER_TITLE, drawGuestOffer($, e, view.guestOffer, view)) : null}
      {joined && view.guestPorts?.length ? section($, e, PORTS_TITLE, drawGuestPorts($, e, view.guestPorts, view.canOpenPorts)) : null}
      {ws?.moved ? section($, e, 'Worktree', drawWorktree($, e, ws.moved)) : null}
      {drawDetails($, e, view, host ? watching(host) : undefined)}
    </Box>
  )
  return layout($, e, {
    header,
    attention,
    // Off the terminal: the last notice again above the chat Input.
    standing: [view.notice ? <Text>{view.notice}</Text> : null],
    tabs: drawTabs($, e, ui),
    body: ui.tab === 'room' ? room : chat,
    composer: joined ? drawComposer($, e) : undefined,
  })
}
