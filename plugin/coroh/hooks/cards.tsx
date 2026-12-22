// Commits on their way between two people, as the pane draws them: work a
// guest sent (host) and the host's new commits (guest). Each is one item
// drawn in two places by one function: a card right above the chat Input of
// the chat view, or a row of the Room view, never both at once. A short pane
// (view.tsx `isShort`) gets one line for a card.
//
// - Nothing is known of an offer before it is copied but its number of
//   commits, and nothing of the host's commits but the branch and the id. So
//   a card has two phases: `Review` or `Pull` copies into a ref under
//   refs/coroh/ and changes nothing else; then it says what came.
// - Names, commit subjects and branch names are peer text: children of Text
//   and nothing else. The Buttons' keys carry an offer's number, never a name.
// - A terminal pane keeps the keys on its nth control, so what arrives above
//   a card moves them to the Button before. Therefore the Buttons stand least
//   harmful first, `Drop` last and of two presses (offers.ts), and no Button
//   that gives anyone anything is ever on a card.

import type { RenderChildren, RenderInput } from 'claude-code'

import { nameOf } from './code'
import { commitsText, filesText, hostIs } from './events'
import { fetchSentence, pullClaudePress, pullLaterPress, pullOkPress, pullPress, pullWaits, showPull } from './guestcode'
import { offerCancelPress, offerClaudePress, offerDropPress, offerPutAwayPress, offerReviewPress, sentence, settingsLine } from './offers'
import { colorOf, everyone } from './shared'
import type { $T } from './shared'
import { bytesText } from './sizes'
import { dot, isShort, working } from './view'
import type { CorohGuestCodeView, CorohOfferView, CorohPaneUi, CorohRoomView } from '../types'

export const OFFER_REVIEW_NOTE = 'Review copies them into a coroh ref. Nothing is merged.'
export const OFFER_COPIED_NOTE = 'Copied to a coroh ref. Nothing is merged until you ask.'
export const COPYING = 'Copying…'
export const PULL_NOTE = 'Pull copies them into a coroh ref. Your branch and files stay as they are.'
export const PULLED_NOTE = 'They are in a coroh ref. Your branch and files are untouched: ask your Claude to merge them.'
export const PULLED_SETTINGS = '! changes project settings: see Room'
/** Most offer cards at once; the rest are counted. */
export const CARDS_SHOWN = 2

/** Where an item stands: over the chat, or in the Room view. */
type Form = 'card' | 'row'
type Pane = RenderInput<'Pane'>

/** `lines` in a rounded box of the person's colour, the Buttons under them at the right. */
function card($: $T, e: Pane, color: ReturnType<typeof colorOf>, lines: RenderChildren[], buttons: RenderChildren[]) {
  const { Box } = $.ui.resolve(e)
  return (
    <Box flexDirection="column" borderStyle="round" borderColor={color} paddingX={1}>
      {lines}
      {buttons.length ? (
        <Box flexDirection="row" justifyContent="flex-end" gap={1}>
          {buttons}
        </Box>
      ) : null}
    </Box>
  )
}

/** One line whose words are cut before its Buttons are. */
function row($: $T, e: Pane, words: RenderChildren, buttons: RenderChildren[]) {
  const { Box } = $.ui.resolve(e)
  return (
    <Box flexDirection="row" justifyContent="space-between" gap={1}>
      <Box flexDirection="row" flexShrink={1}>
        {words}
      </Box>
      {buttons.length ? (
        <Box flexDirection="row" gap={1} flexShrink={0}>
          {buttons}
        </Box>
      ) : null}
    </Box>
  )
}

/** Why it did not work, on its own lines under a short card's one: beside the Buttons there is no room to say it. */
function why($: $T, e: Pane, words: string | undefined) {
  const { Text } = $.ui.resolve(e)
  return words ? (
    <Text color="warning" maxLines={2}>
      {words}
    </Text>
  ) : null
}

/** An offer's copy as the pane has it: not made, being made, or made. */
function phase(v: CorohRoomView, o: CorohOfferView): 'open' | 'copying' | 'copied' {
  if (o.summary) return 'copied'
  if (o.state === 'taking' || v.offers?.take?.offer === o.id) return 'copying'
  return o.state === 'taken' ? 'copied' : 'open'
}

/** The offers that have a card, oldest first: not put away, and a copied one only with its summary (the person's own copy). */
export function offerCards(v: CorohRoomView, ui: CorohPaneUi): CorohOfferView[] {
  return (v.offers?.list ?? []).filter(o => !ui.hidden.includes(o.id) && (phase(v, o) !== 'copied' || o.summary))
}

/** The offers that wait for the person's `Review`, oldest first: what the band asks about. */
export function offersWaiting(v: CorohRoomView, ui: CorohPaneUi): CorohOfferView[] {
  return v.offers?.accept ? offerCards(v, ui).filter(o => phase(v, o) === 'open') : []
}

/** Work a guest sent. */
export function drawOfferItem($: $T, e: Pane, v: CorohRoomView, o: CorohOfferView, form: Form): RenderChildren {
  const { Box, Text, Button } = $.ui.resolve(e)
  const at = phase(v, o)
  const people = everyone(v)
  const color = colorOf(people, o.identity)
  const who = <Text color={color}>{nameOf(v.members, o.identity)}</Text>
  const head = [dot($, e, people, o.identity), ' ', who]
  const later = (label: string, key: string) => <Button key={`${key}:${o.id}`} label={label} onPress={() => offerPutAwayPress($, o.id)} />
  const drop = <Button key={`offer-drop:${o.id}`} label={v.dropArmed?.offer === o.id ? 'Drop now' : 'Drop'} onPress={() => offerDropPress($, o.id)} />
  const review = v.offers?.accept ? <Button key={`offer-review:${o.id}`} variant="primary" label="Review" onPress={() => offerReviewPress($, o.id)} /> : null
  const toClaude = <Button key={`offer-claude:${o.id}`} label="→ Claude" onPress={() => offerClaudePress($, o.id)} />
  const cancel = <Button key="offer-take-cancel" label="Cancel" onPress={() => offerCancelPress($)} />
  const buttons =
    at === 'copying'
      ? [cancel]
      : at === 'copied'
        ? form === 'row'
          ? [toClaude, drop]
          : [toClaude, later('Keep', 'offer-keep'), drop]
        : form === 'row'
          ? [review, drop]
          : [review, later('Later', 'offer-later')]
  const received = v.offers?.take?.offer === o.id ? (v.offers.take.received ?? 0) : 0
  const copying = working($, e, `${COPYING} (${bytesText(received)})`)
  const failed = at === 'open' && o.error ? `Not copied: ${sentence(o.error)}` : undefined
  const files = o.summary ? ` · ${filesText(o.summary.files)}` : ''
  const one = { wrap: 'truncate-end' as const }

  if (form === 'row') {
    const stands = { open: ' · not copied yet', copying: '', copied: ' · copied' }[at]
    const words = [
      <Text {...(isShort(e) ? one : {})}>
        {head} · {commitsText(o.commits)}
        {stands}
      </Text>,
      at === 'copying' ? <Box paddingLeft={2} flexShrink={0}>{copying}</Box> : null,
    ]
    return (
      <Box flexDirection="column">
        {row($, e, words, buttons)}
        {failed ? <Text color="warning">{failed}</Text> : null}
        {o.settings ? <Text color="warning">{settingsLine(o.settings)}</Text> : null}
      </Box>
    )
  }

  if (isShort(e)) {
    if (at === 'copying') return row($, e, [<Text {...one}>{head}</Text>, <Box paddingLeft={2} flexShrink={0}>{copying}</Box>], buttons)
    if (at === 'open') {
      const words = (
        <Text {...one}>
          {head} sent {commitsText(o.commits)}
        </Text>
      )
      return [row($, e, words, buttons), why($, e, failed)]
    }
    const more = o.commits - 1
    return row(
      $,
      e,
      [
        <Text {...one}>
          {head}
          {o.summary?.subjects.length ? ` · ${o.summary.subjects[0]}` : ''}
        </Text>,
        <Box flexShrink={0}>
          <Text>
            {more > 0 ? ` +${more}` : ''}
            {files}
            {o.settings ? <Text color="warning"> · ! settings</Text> : null}
          </Text>
        </Box>,
      ],
      buttons,
    )
  }

  const title = (
    <Text>
      {head} sent {commitsText(o.commits)}
      {files}
    </Text>
  )
  if (at === 'copying') return card($, e, color, [title, copying], buttons)
  if (at === 'open') return card($, e, color, [title, failed ? <Text color="warning">{failed}</Text> : null, <Text dimColor>{OFFER_REVIEW_NOTE}</Text>], buttons)
  const subjects = o.summary?.subjects ?? []
  const more = o.commits - subjects.length
  return card(
    $,
    e,
    color,
    [
      title,
      ...subjects.map(s => (
        <Box paddingLeft={2}>
          <Text {...one}>{s}</Text>
        </Box>
      )),
      more > 0 ? (
        <Box paddingLeft={2}>
          <Text dimColor>and {more === 1 ? '1 more commit' : `${more} more commits`}</Text>
        </Box>
      ) : null,
      o.settings ? <Text color="warning">{settingsLine(o.settings)}</Text> : null,
      <Text dimColor>{OFFER_COPIED_NOTE}</Text>,
    ],
    buttons,
  )
}

/** `⠋ Pulling from NAME…` */
export function drawPulling($: $T, e: Pane, v: CorohRoomView): RenderChildren {
  const { Box, Text } = $.ui.resolve(e)
  const host = hostIs(v)
  return (
    <Box flexDirection="row" gap={1}>
      <Box flexShrink={0}>{working($, e, 'Pulling from')}</Box>
      <Text wrap="truncate-end">
        <Text color={colorOf(v.members, host.id)}>{host.name}</Text>…
      </Text>
    </Box>
  )
}

/**
 * The host's new commits, and what the person's own `Pull` of them came to
 * (null: neither). As a row, the offer to pull alone, put away or not.
 */
export function drawPullItem($: $T, e: Pane, v: CorohRoomView, ui: CorohPaneUi, form: Form): RenderChildren {
  const { Text, Button } = $.ui.resolve(e)
  const gc: CorohGuestCodeView | undefined = v.guestCode
  const pull = <Button key="pull" variant="primary" label="Pull" onPress={() => pullPress($)} />
  const notPulled = gc?.pull?.state === 'failed' ? `Not pulled: ${fetchSentence(gc.pull.code)}` : undefined
  const failed = notPulled ? <Text color="warning">{notPulled}</Text> : null
  if (!gc) return null
  if (form === 'row') {
    if (!pullWaits(v)) return null
    return [row($, e, <Text>New commits.</Text>, [pull]), failed]
  }
  const host = hostIs(v)
  const color = colorOf(v.members, host.id)
  const who = [dot($, e, v.members, host.id), ' ', <Text color={color}>{host.name}</Text>]
  const at = (head: string | undefined, branch = true) => (head ? ` · ${branch && gc.hostBranch ? `${gc.hostBranch} @ ` : ''}${head.slice(0, 7)}` : '')
  const short = isShort(e)
  const one = { wrap: 'truncate-end' as const }
  if (gc.pull?.state === 'running') return short ? drawPulling($, e, v) : card($, e, color, [drawPulling($, e, v)], [])
  // What came since stands before what was pulled.
  if (showPull(v, ui)) {
    const later = <Button key="pull-later" label="Later" onPress={() => pullLaterPress($)} />
    if (short) {
      const words = (
        <Text {...one}>
          {who} has new commits{at(gc.hostHead, false)}
        </Text>
      )
      return [row($, e, words, [pull, later]), why($, e, notPulled)]
    }
    const title = (
      <Text {...one}>
        {who} has new commits{at(gc.hostHead)}
      </Text>
    )
    return card($, e, color, [title, failed, <Text dimColor>{PULL_NOTE}</Text>], [pull, later])
  }
  if (gc.pull?.state !== 'done') return null
  const n = gc.pull.commits
  // None: their Claude fetched them in the meantime.
  const pulled = n === 0 ? 'Up to date with ' : `Pulled${n === undefined ? '' : ` ${commitsText(n)}`} from `
  const buttons = [
    <Button key="pull-claude" label="→ Claude" onPress={() => pullClaudePress($)} />,
    <Button key="pull-ok" label="OK" onPress={() => pullOkPress($)} />,
  ]
  if (short) {
    return row(
      $,
      e,
      <Text {...one}>
        {pulled}
        <Text color={color}>{host.name}</Text>. Ask your Claude to merge.
      </Text>,
      buttons,
    )
  }
  return card(
    $,
    e,
    color,
    [
      <Text {...one}>
        {pulled}
        {who}
        {at(gc.pull.head)}
      </Text>,
      <Text dimColor>{PULLED_NOTE}</Text>,
      gc.settings && gc.settings.total > 0 ? <Text color="warning">{PULLED_SETTINGS}</Text> : null,
    ],
    buttons,
  )
}

/** What stands over the chat Input of the chat view: at most two offers (one where the pane is short), or the pull. */
export function drawCards($: $T, e: Pane, v: CorohRoomView, ui: CorohPaneUi): RenderChildren[] {
  const { Text } = $.ui.resolve(e)
  if (v.role === 'guest') return [drawPullItem($, e, v, ui, 'card')]
  const all = offerCards(v, ui)
  const shown = all.slice(0, isShort(e) ? 1 : CARDS_SHOWN)
  const more = all.length - shown.length
  return [...shown.map(o => drawOfferItem($, e, v, o, 'card')), more > 0 ? <Text dimColor>and {more} more under Room</Text> : null]
}
