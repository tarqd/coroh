// Someone asks to join (the host's side; DESIGN.md §6, §12). A new request
// opens the `coroh-join` pane, a dialog that asks for the keys, plays the
// knock and raises a notification; while anyone waits, the band above the
// prompt says so with a digit to answer, and the coroh pane's header has a
// chip. So there are three ways in: the dialog as it opens, the band's `1`,
// the chip.
//
// - Letting someone in takes the pairing code typed into the `admit` Input:
//   its submit is the only caller of POST /v1/admit. No Button admits, and
//   the host's mod never holds the code.
// - `admit` is the dialog's only Input, its first control, and stays drawn as
//   long as the pane is open: a terminal pane keeps the keys on its nth
//   control, so nothing that comes and goes may stand before it, and keys
//   that lose it could not land in the chat.
// - Where the dialog cannot be opened (`joinUi.failed`: another plugin holds
//   its id, or an open the person asked for was not placed), the coroh pane
//   draws the same fields, so no request is unanswerable.
// - Names are peer text: given to Text only, in the dialog, the band and the
//   pane. The toast, the notification and the status row are fixed words.

import type { RenderInput } from 'claude-code'

import { offersWaiting } from './cards'
import { chime } from './chime'
import { nameOf } from './code'
import { call, errorCode } from './daemon'
import { commitsText, hostIs } from './events'
import { pullLaterPress, pullPress, showPull } from './guestcode'
import { copyInvite } from './host'
import { offerPutAwayPress, offerReviewPress } from './offers'
import { admitLine } from './ports'
import { PANE, PANE_OPEN, PANE_UI, S, colorOf, everyone, getPaneUi, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import { dot, isShort } from './view'
import type { CorohMember, CorohRequest, CorohRoomView } from '../types'

/** The dialog's pane id. */
export const JOIN_PANE = 'coroh-join'
const JOIN_OPEN = { id: JOIN_PANE, title: 'Join request', focus: true, closeOnEscape: true, holdToasts: true, rows: 7 } as const

export const REQUEST_TOAST = 'Someone is asking to join. Press 1 to answer.'
export const REQUEST_NOTIFICATION = 'Someone is asking to join your session'
/** At most one notification, and one opening of the dialog that takes the keys, in this long, however many ask. */
export const NOTIFY_EVERY_MS = 30_000
/** Requests drawn; the rest are counted. */
export const REQUESTS_SHOWN = 3
export const ASK_SEVERAL = 'Ask whoever you want to let in for the 4-character code on their screen.'
export const CLICK_TO_TYPE = 'Click the code field to type.'
export const ESC_CLOSES = 'esc closes; the request keeps waiting'
export const NO_ONE = 'No one is waiting.'

let notifiedAt: number | undefined
/** When the dialog last opened unasked and took the keys; forgotten once someone is let in. */
let tookKeysAt: number | undefined

const within = (since: number | undefined, now: number) => since !== undefined && now >= since && now - since < NOTIFY_EVERY_MS

/**
 * A request the room did not hold before: the knock, the notification, the
 * dialog; a toast where the dialog is not on screen. One soon after a dialog
 * that took the keys leaves them where they are, or someone asking again and
 * again would keep taking them: the toast, the band and the chip say it.
 */
export async function requestCame($: $T): Promise<void> {
  chime($, 'knock')
  const now = await $.clock.now()
  if (!within(notifiedAt, now)) {
    notifiedAt = now
    $.ui.notify(REQUEST_NOTIFICATION, { title: 'coroh' }).catch(() => undefined)
  }
  // Soon after a dialog that took the keys: the toast only, which takes none.
  if (!within(tookKeysAt, now) && (await openJoin($, false))) {
    tookKeysAt = now
    return
  }
  try {
    await $.ui.toast(REQUEST_TOAST)
  } catch {
    // The band says it too.
  }
}

/** Opens the dialog; `asked`: by the person's own press, so at any width. Whether it is on screen. */
export async function openJoin($: $T, asked: boolean): Promise<boolean> {
  let placed = false
  let failed = false
  try {
    placed = (await $.ui.open(JOIN_OPEN)).isPlaced
    failed = asked && !placed
  } catch {
    failed = true
  }
  const v = await setRoom($, r => (r ? { ...r, joinUi: failed ? { failed: true } : undefined } : r))
  if (!v?.requests.length) {
    // The last request went while the pane was opening.
    await closeJoin($)
    return false
  }
  if (failed) {
    try {
      await $.ui.open(PANE_OPEN)
    } catch {
      // Neither pane: the request waits, then times out.
    }
  } else if (asked) await $.ui.focus({ requestId: JOIN_PANE, key: 'admit' }).catch(() => undefined)
  return placed
}

/** The dialog goes (no one waits, or the room is over). */
export async function closeJoin($: $T): Promise<void> {
  try {
    await $.ui.close({ id: JOIN_PANE })
  } catch {
    // Not ours to close.
  }
}

/** Under the code field: what became of the last code or Reject (undefined: nothing to say). */
async function joinNote($: $T, note: string | undefined): Promise<void> {
  await setRoom($, v => (v ? { ...v, joinUi: { ...(v.joinUi?.failed ? { failed: true } : {}), ...(note ? { note } : {}) } } : v))
}

/** The code Input's submit: POST /v1/admit with the code as typed. */
async function admit($: $T, code: string): Promise<void> {
  // Enter in the empty field.
  if (!code.trim()) return
  const conn = S.mode === 'host' ? S.conn : undefined
  if (!conn) return
  // Before the POST: the feed may take the one let in off the list before the answer is here.
  const before = ((await getRoom($))?.requests ?? []).map(r => r.peer)
  let note: string | undefined
  try {
    const r = await call($, conn, 'POST', '/v1/admit', { code })
    if (!r.ok) note = r.status === 404 ? 'wrong' : `Not let in (${errorCode(r)}).`
  } catch {
    note = 'Not let in: the coroh daemon did not answer.'
  }
  const view = await getRoom($)
  const now = (view?.requests ?? []).map(r => r.peer)
  // Someone else still waits: the field stays, for the next code.
  const others = now.length > 0 && (before.length > 1 || now.some(p => !before.includes(p)))
  if (!note) tookKeysAt = undefined
  // In the coroh pane: off the code field before it goes, onto a Button, so
  // what the host types next goes to their Claude.
  if (!note && !others && view?.joinUi?.failed) await $.ui.focus({ requestId: PANE, key: 'tab' }).catch(() => undefined)
  await joinNote($, note)
  if (!note && !others) await closeJoin($)
}

/** `Reject`, in the dialog and the band: POST /v1/reject with that request's peer. */
async function reject($: $T, peer: string): Promise<void> {
  const conn = S.mode === 'host' ? S.conn : undefined
  if (!conn) return
  let note: string | undefined
  try {
    const r = await call($, conn, 'POST', '/v1/reject', { peer })
    if (!r.ok) note = `Not rejected (${errorCode(r)}).`
  } catch {
    note = 'Not rejected: the coroh daemon did not answer.'
  }
  await joinNote($, note)
}

/** What letting someone in gives them: the rows since the share too (DESIGN.md §10). */
export function theyGet(view: CorohRoomView): string {
  const grant = view.code?.grant
  const code = grant?.commits ? ` and can read this repository${grant.uncommitted ? ', uncommitted changes included' : ''}` : ''
  return `They'll see this conversation since you started sharing${code}.`
}

/** Someone who waits, as the member they would be: their colour is the one they get when let in. */
const asMember = (r: CorohRequest): CorohMember => ({ peer: r.peer, identity: r.identity, kind: r.kind, name: r.name, role: 'guest' })

/**
 * The code field and who waits, in the dialog (`dialog`) or, where that
 * cannot be opened, in the coroh pane. The Input is the first control in
 * either form and with any number waiting.
 */
export function drawJoinFields($: $T, e: RenderInput<'Pane'>, view: CorohRoomView, dialog: boolean) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const short = isShort(e)
  const n = view.requests.length
  const one = n === 1 ? view.requests[0]! : undefined
  const wants = (r: CorohRequest, more?: string) => (
    <Text bold={!!one && !short} size={one && !short ? 'heading' : 'body'}>
      {dot($, e, [...everyone(view), asMember(r)], r.peer)} {r.name}
      {r.kind === 'bot' ? ' (a bot)' : ''} wants to join{r.known ? " (you've paired before)" : ''}
      {more ?? ''}
    </Text>
  )
  const ports = (r: CorohRequest) => (r.ports?.length ? <Text dimColor>{admitLine(r.ports)}</Text> : null)
  const rejectButton = (r: CorohRequest) => (
    <Button key={`reject:${r.peer}`} label="Reject" {...(one && dialog ? { hotkey: 'r' } : {})} onPress={() => reject($, r.peer)} />
  )
  const asks = one ? `Ask ${one.name} for the 4-character code on their screen.` : ASK_SEVERAL
  const note = view.joinUi?.note
  const said = note === 'wrong' ? (one ? `That's not it. Ask ${one.name} to read it again.` : 'That code matches no one waiting.') : note
  return (
    <Box flexDirection="column" gap={short ? 0 : 1}>
      {one ? (
        <Box flexDirection="column">
          {short ? wants(one, `. ${asks}`) : wants(one)}
          {short ? null : <Text>{asks}</Text>}
        </Box>
      ) : (
        <Box flexDirection="column">
          <Text>{n ? asks : NO_ONE}</Text>
        </Box>
      )}
      <Box flexDirection="column">
        <Box flexDirection="row" gap={2} justifyContent="space-between">
          <Input key="admit" label="code" placeholder="4 characters" submitLabel="Let in" {...(dialog ? { autoFocus: true as const } : {})} onSubmit={value => admit($, value)} />
          {short && one ? <Box flexShrink={0}>{rejectButton(one)}</Box> : null}
        </Box>
        {said ? <Text color="warning">{said}</Text> : null}
      </Box>
      {n > 1 ? (
        <Box flexDirection="column">
          {view.requests.slice(0, REQUESTS_SHOWN).map(r => (
            <Box flexDirection="column">
              <Box flexDirection="row" gap={2}>
                {wants(r)}
                <Box flexShrink={0}>{rejectButton(r)}</Box>
              </Box>
              {ports(r)}
            </Box>
          ))}
          {n > REQUESTS_SHOWN ? <Text dimColor>and {n - REQUESTS_SHOWN} more waiting</Text> : null}
        </Box>
      ) : null}
      <Box flexDirection="column">
        {n ? <Text dimColor>{theyGet(view)}</Text> : null}
        {one ? ports(one) : null}
        {dialog && !e.props.isFocused ? <Text dimColor>{CLICK_TO_TYPE}</Text> : null}
        <Box flexDirection="row" gap={2}>
          {!short && one ? rejectButton(one) : null}
          {dialog && n ? <Text dimColor>{ESC_CLOSES}</Text> : null}
        </Box>
      </Box>
    </Box>
  )
}

/** The `coroh-join` pane. */
export async function drawJoin($: $T, e: RenderInput<'Pane'>) {
  const { Text } = $.ui.resolve(e)
  const view = await getRoom($)
  return view?.role === 'host' && view.state === 'hosting' ? drawJoinFields($, e, view, true) : <Text dimColor>{NO_ONE}</Text>
}

/** A band Button's act, and the coroh pane opened for what comes of it. */
async function andOpen($: $T, act: Promise<void>): Promise<void> {
  try {
    await $.ui.open(PANE_OPEN)
  } catch {
    // Another surface or plugin holds it.
  }
  await act
}

/**
 * The band's one row, for what waits longest for an answer first: who asks
 * to join, the oldest work a guest sent, the invite while the room is empty;
 * for a guest, the host's new commits. So a digit never means two things. A
 * bare digit in an empty composer presses its Buttons.
 * Undefined (nothing to say, or a survey holds the band): not this mod's row.
 */
export async function drawBand($: $T, e: RenderInput<'AbovePrompt'>) {
  // Read first, so a band drawn before the share is drawn again by it.
  const view = await getRoom($)
  const ui = await getPaneUi($).catch(() => PANE_UI)
  if (e.props.hasSurvey || !view || view.state !== (view.role === 'host' ? 'hosting' : 'joined')) return undefined
  const { Box, Text, Button } = $.ui.resolve(e)
  const row = (who: { id: string; name: string; members?: readonly CorohMember[] } | undefined, words: string, ...buttons: ReturnType<typeof Button>[]) => (
    <Box flexDirection="row">
      <Box flexShrink={0}>
        <Text dimColor>coroh · </Text>
      </Box>
      {who === undefined ? null : (
        <Box flexShrink={1}>
          <Text wrap="truncate-end" color={colorOf(who.members ?? everyone(view), who.id)}>
            {who.name}
          </Text>
        </Box>
      )}
      <Box flexShrink={0}>
        <Text>{words}</Text>
      </Box>
      {buttons.map(b => (
        <Box flexDirection="row" flexShrink={0}>
          <Text dimColor> · </Text>
          {b}
        </Box>
      ))}
    </Box>
  )
  if (view.role === 'guest') {
    if (!showPull(view, ui)) return undefined
    return row(
      hostIs(view),
      ' has new commits',
      <Button key="pull" plain hotkey="1" label="Pull" onPress={() => andOpen($, pullPress($))} />,
      <Button key="pull-later" plain hotkey="2" label="Later" onPress={() => pullLaterPress($)} />,
    )
  }
  const n = view.requests.length
  if (n > 0) {
    const enter = <Button key="join-enter" plain hotkey="1" label="Enter code" onPress={() => openJoin($, true)} />
    if (n > 1) return row(undefined, `${n} people are asking to join`, enter)
    const r = view.requests[0]!
    return row({ id: r.peer, name: r.name, members: [...everyone(view), asMember(r)] }, ' is asking to join', enter, <Button key={`reject:${r.peer}`} plain hotkey="2" label="Reject" onPress={() => reject($, r.peer)} />)
  }
  const work = offersWaiting(view, ui)
  if (work.length) {
    const o = work[0]!
    return row(
      { id: o.identity, name: nameOf(view.members, o.identity) },
      ` sent ${commitsText(o.commits)}${work.length > 1 ? ` (+${work.length - 1} more)` : ''}`,
      <Button key={`offer-review:${o.id}`} plain hotkey="1" label="Review" onPress={() => andOpen($, offerReviewPress($, o.id))} />,
      <Button key={`offer-later:${o.id}`} plain hotkey="2" label="Later" onPress={() => offerPutAwayPress($, o.id)} />,
    )
  }
  if (!S.ticket || view.members.some(m => m.role === 'guest')) return undefined
  return row(undefined, 'Invite ready', <Button key="copy" plain hotkey="1" label="Copy invite" onPress={press => copyInvite($, press.surface)} />)
}
