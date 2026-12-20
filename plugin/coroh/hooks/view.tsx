// The coroh pane (plan §4 "Pane"). Drawn from $.state and this load's
// module memory only (the ticket is `S.ticket`, never in $.state); a pane is
// never sent to a model, so names and chat text may be shown here (never in
// a command answer). The actions behind its buttons are in host.ts.
//
// Host, top to bottom: the state and binary lines; the standing exposure
// notices; capture health (rows not sent, and the standing line while
// capture has stopped); the invite (the ticket in full and `Copy invite`);
// waiting requests, each with `Reject`, above the pairing-code Input;
// people, each guest with `Kick`, and `Lock`/`Unlock`; the tool results
// switch; the chat lines, each guest's line with `to Claude`; the chat
// Input and `Stop sharing`. Every Button's key carries the id it acts on
// (`kick:<peer>`, `reject:<peer>`, `fwd:<seq>`), never a name.
//
// Guest (`drawGuest`), top to bottom: the state and binary lines; the fixed
// notice of whose session this is, once the host's name is known; by state:
// `asking to join`, the pairing code to read to the host, the join-code
// Input, the host session's status and whether tool results are shared, or
// the sentence for why the room ended (the daemon's detail beside it);
// people; the timeline (the daemon's rows and the chat, merged by time, a
// row's text drawn up to 40 lines or 4000 characters); the chat Input while
// joined and `Leave`.
//
// The Inputs are the only way chat or a code leaves this mod: text typed
// after `/coroh` reaches the model (DESIGN.md §12), text typed here does
// not. Each sends exactly what was typed to its route.

import type { RenderInput } from 'claude-code'

import { sendCode } from './guest'
import { admit, copyInvite, forward, kick, reject, say, setLock, stop, toolResultsPress } from './host'
import { ROW_DRAW_CHARS, S, getChat, getRoom, getRows } from './shared'
import type { $T } from './shared'
import type { CorohChatLine, CorohRoomView, CorohRowView } from '../types'

export { admit, say }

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

/** Most lines of a row's text the pane draws. */
export const ROW_DRAW_LINES = 40
export const MORE = '… (more: ask your Claude to search the session)'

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

/** The fixed notice of whose session a guest watches. */
export function watching(host: string): string {
  return `You are watching ${host}'s Claude Code session. Chat goes to people, not to Claude. Only ${host} can send to their Claude.`
}

/** A row's text as drawn: at most ROW_DRAW_LINES lines and ROW_DRAW_CHARS characters. */
export function clip(text: string): { text: string; more: boolean } {
  let out = text
  let more = false
  const cps = Array.from(out)
  if (cps.length > ROW_DRAW_CHARS) {
    out = cps.slice(0, ROW_DRAW_CHARS).join('')
    more = true
  }
  const lines = out.split('\n')
  if (lines.length > ROW_DRAW_LINES) {
    out = lines.slice(0, ROW_DRAW_LINES).join('\n')
    more = true
  }
  return { text: out, more }
}

export async function drawPane($: $T, e: RenderInput<'Pane'>) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const view = await getRoom($)
  const lines = await getChat($)
  if (!view) {
    return (
      <Box flexDirection="column">
        <Text dimColor>Not sharing. /coroh share opens a room; /coroh join {'<ticket>'} joins one.</Text>
      </Box>
    )
  }
  if (view.role === 'guest') return drawGuest($, e, view, lines, await getRows($))
  const live = view.state !== 'ended'
  const host = view.role === 'host'
  const hosting = host && view.state === 'hosting'
  const status = [view.role, view.state, view.locked ? 'locked' : undefined].filter(Boolean).join(' · ')
  const lost = host ? lostLine(view.capture) : undefined
  const ticket = hosting ? S.ticket : undefined
  const guests = view.members.filter(m => m.role === 'guest')
  return (
    <Box flexDirection="column">
      <Text bold>coroh · {status}</Text>
      <Text dimColor>binary {view.bin}</Text>
      {view.exposure.map(x => (
        <Text color="warning">! {x.text}</Text>
      ))}
      {lost ? <Text color="warning">{lost}</Text> : null}
      {hosting && view.capture?.stopped ? <Text color="error">{CAPTURE_STOPPED}</Text> : null}
      {view.notice ? <Text dimColor>{view.notice}</Text> : null}
      {ticket ? (
        <Box flexDirection="column">
          <Text>Invite (people ask with this ticket; you let each one in)</Text>
          <Text>{ticket}</Text>
          <Button key="copy" label="Copy invite" onPress={press => copyInvite($, press.surface)} />
        </Box>
      ) : null}
      {hosting ? (
        <Box flexDirection="column">
          {view.requests.length === 0 ? (
            <Text dimColor>No one is waiting.</Text>
          ) : (
            view.requests.map(r => (
              <Box flexDirection="row">
                <Text>
                  waiting: {r.name} ({r.kind}, {r.known ? 'known' : 'unknown'})
                </Text>
                <Text> </Text>
                <Button key={`reject:${r.peer}`} label="Reject" onPress={() => reject($, r.peer)} />
              </Box>
            ))
          )}
          <Input
            key="admit"
            label="pairing code"
            placeholder="the code they read to you"
            submitLabel="let in"
            onSubmit={value => admit($, value)}
          />
          {guests.length === 0 ? <Text dimColor>No guests yet.</Text> : null}
          {guests.map(m => (
            <Box flexDirection="row">
              <Text>
                guest: {m.name} ({m.kind})
              </Text>
              <Text> </Text>
              <Button key={`kick:${m.peer}`} label="Kick" onPress={() => kick($, m.peer)} />
            </Box>
          ))}
          <Box flexDirection="row">
            <Text>{view.locked ? 'Locked: no one new can ask to join.' : 'Unlocked: anyone with the ticket can ask.'}</Text>
            <Text> </Text>
            <Button key="lock" label={view.locked ? 'Unlock' : 'Lock'} onPress={() => setLock($, !view.locked)} />
          </Box>
          <Box flexDirection="row">
            <Text>{view.session.tool_results ? 'Tool results: shared' : 'Tool results: not shared'}</Text>
            <Text> </Text>
            <Button
              key="tool-results"
              label={view.session.tool_results ? 'Stop sharing tool results' : 'Share tool results'}
              onPress={() => toolResultsPress($)}
            />
          </Box>
        </Box>
      ) : null}
      <Box flexDirection="column" overflowY="scroll">
        {lines.map(l =>
          l.kind === 'system' ? (
            <Text dimColor>· {l.text}</Text>
          ) : hosting && l.from && l.from !== view.me ? (
            <Box flexDirection="row">
              <Text>
                {l.who}: {l.text}
                {l.verified ? '' : ' (unverified)'}
              </Text>
              <Text> </Text>
              <Button key={`fwd:${l.seq}`} label="to Claude" onPress={() => forward($, l.seq)} />
            </Box>
          ) : (
            <Text>
              {l.who}: {l.text}
              {l.verified ? '' : ' (unverified)'}
            </Text>
          ),
        )}
      </Box>
      {live ? <Input key="say" label="chat" placeholder="to people, not to Claude" submitLabel="send" onSubmit={value => say($, value)} /> : null}
      {hosting ? <Button key="stop" label="Stop sharing" onPress={() => stop($).then(() => undefined)} /> : null}
    </Box>
  )
}

/** A guest's pane (plan §4 "Guest pane"). */
function drawGuest($: $T, e: RenderInput<'Pane'>, view: CorohRoomView, lines: readonly CorohChatLine[], rows: readonly CorohRowView[]) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const status = ['guest', view.state].join(' · ')
  const host = view.hostName
  const joined = view.state === 'joined'
  const live = view.state !== 'ended'
  const ended = view.state === 'ended' ? view.ended : undefined
  // Rows and chat merged by time (a row before a chat line of the same ms).
  const items: { ts: number; order: number; row?: CorohRowView; line?: CorohChatLine }[] = [
    ...rows.map((row, i) => ({ ts: row.ts, order: i, row })),
    ...lines.map((line, i) => ({ ts: line.ts, order: rows.length + i, line })),
  ].sort((a, b) => a.ts - b.ts || a.order - b.order)
  const drawRow = (r: CorohRowView) => {
    const { text, more } = clip(r.text)
    const cut = r.truncated ? ' (cut before it was sent)' : ''
    const tail = more ? `\n${MORE}` : ''
    switch (r.kind) {
      case 'prompt':
        return (
          <Text>
            {host ?? 'host'}: {text}
            {cut}
            {tail}
          </Text>
        )
      case 'reply':
        return (
          <Text>
            Claude: {text}
            {cut}
            {tail}
          </Text>
        )
      case 'tool':
        return (
          <Text>
            tool {r.name ?? ''}: {text}
            {cut}
            {tail}
          </Text>
        )
      default:
        return (
          <Text dimColor>
            {'  '}result of {r.name ?? 'a tool'}
            {r.isError ? ' (error)' : ''}: {text}
            {cut}
            {tail}
          </Text>
        )
    }
  }
  return (
    <Box flexDirection="column">
      <Text bold>coroh · {status}</Text>
      <Text dimColor>binary {view.bin}</Text>
      {host ? <Text>{watching(host)}</Text> : null}
      {view.notice ? <Text dimColor>{view.notice}</Text> : null}
      {view.state === 'connecting' ? <Text>asking to join</Text> : null}
      {view.state === 'pending' && view.join ? (
        <Text bold>
          pairing code {view.join.code}: read this code to the host
        </Text>
      ) : null}
      {view.state === 'need_code' ? (
        <Input key="code" label="join code" placeholder="the code the host gave you" submitLabel="send" onSubmit={value => sendCode($, value)} />
      ) : null}
      {joined ? (
        <Text>
          {host ?? 'The host'}'s session: {view.session.status} · tool results {view.session.tool_results ? 'shared' : 'not shared'}
        </Text>
      ) : null}
      {view.state === 'ended' ? (
        <Box flexDirection="column">
          <Text color="warning">{(ended && ENDED_SENTENCES[ended.reason]) || ENDED_OTHER}</Text>
          {ended?.detail ? <Text dimColor>{ended.detail}</Text> : null}
        </Box>
      ) : null}
      {view.members.length ? (
        view.members.map(m => (
          <Text dimColor>
            {m.role}: {m.name}
            {m.peer === view.me ? ' (you)' : ''}
          </Text>
        ))
      ) : host ? (
        <Text dimColor>host: {host}</Text>
      ) : null}
      <Box flexDirection="column" overflowY="scroll">
        {items.map(it =>
          it.row ? (
            drawRow(it.row)
          ) : it.line!.kind === 'system' ? (
            <Text dimColor>· {it.line!.text}</Text>
          ) : (
            <Text>
              {it.line!.who}: {it.line!.text}
              {it.line!.verified ? '' : ' (unverified)'}
            </Text>
          ),
        )}
      </Box>
      {joined ? <Input key="say" label="chat" placeholder="to people, not to Claude" submitLabel="send" onSubmit={value => say($, value)} /> : null}
      {live ? <Button key="leave" label="Leave" onPress={() => stop($).then(() => undefined)} /> : null}
    </Box>
  )
}
