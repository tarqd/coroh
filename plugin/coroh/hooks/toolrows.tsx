// One dim line under a coroh tool's row in the transcript, for the person:
// whose code it read, what came, how an offer stands. The tool's function
// records facts of the daemon's answer once it has answered well
// (`recordTool`); the line is made of that record and fixed words, never of
// the call's output (`e.props.output` is not read). The host's name and
// branch are peer text: Text and nothing else. The engine's own row is kept
// as it is, and a call with no record (an error, another load's) gets no
// line. Reads that the engine folds into one group have no row, so none.
//
// The record names the person and the branch as they were at the call: a
// later room's host never gets an earlier one's line. Only how an offer
// stands is read as it is drawn.

import type { RenderChildren, RenderInput } from 'claude-code'

import { commitsText, filesText } from './events'
import { getRoom, getToolRows, setToolRows } from './shared'
import type { $T } from './shared'
import type { CorohToolRow } from '../types'

/** Calls remembered, the newest. */
export const TOOL_ROWS_KEPT = 50

/** What a call that answered well was about. `id` is its `tool_use_id`; a call without one has no row. */
export async function recordTool($: $T, id: unknown, row: Omit<CorohToolRow, 'id'>): Promise<void> {
  if (typeof id !== 'string' || !id) return
  // What the daemon did not say is left out.
  const known = Object.fromEntries(Object.entries(row).filter(([, v]) => v !== undefined)) as typeof row
  await setToolRows($, list => [...list.filter(r => r.id !== id), { id, ...known }].slice(-TOOL_ROWS_KEPT)).catch(() => undefined)
}

/** How the offer stands now, while the room it was made in is this one's. */
async function offerStands($: $T, row: CorohToolRow): Promise<'waiting' | 'taken' | 'not' | undefined> {
  const m = (await getRoom($))?.guestOffer?.list.find(o => o.n === row.n && o.tip === row.tip)
  if (!m) return undefined
  if (m.state === 'taken') return 'taken'
  return m.state === 'sent' || m.state === 'listed' || m.state === 'pushing' ? 'waiting' : 'not'
}

/** The line's parts; `name` is drawn anew for each place it stands. */
async function words($: $T, row: CorohToolRow, name: () => RenderChildren): Promise<RenderChildren[]> {
  const commits = row.commits === undefined ? '' : ` · ${commitsText(row.commits)}`
  switch (row.kind) {
    case 'fetch': {
      const at = row.head ? ` @ ${row.head.slice(0, 7)}` : ''
      const came = row.commits === undefined ? '' : row.commits === 0 ? ' · up to date' : ` · ${row.commits === 1 ? '1 new commit' : `${row.commits} new commits`}`
      return [name(), `'s ${row.branch ?? 'code'}${at}${came}`]
    }
    case 'clone':
      return [name(), "'s repository · copied"]
    case 'offer': {
      const stands = await offerStands($, row)
      return ['sent to ', name(), commits, ...(stands === 'taken' ? [' · ', name(), ' took it'] : stands ? [stands === 'waiting' ? ' · waiting' : ' · not taken'] : [])]
    }
    case 'take':
      return ['from ', name(), commits, row.files === undefined ? '' : ` · ${filesText(row.files)}`]
    case 'tree':
      return [name(), "'s working tree"]
    case 'session':
      return ['the shared session']
  }
}

/** The engine's own row (`own`) with the line under it. Undefined for a call with nothing to say. */
export async function drawToolRow($: $T, e: RenderInput<'ToolUse'>, own: () => Promise<RenderChildren>) {
  if (e.props.isErrored || e.props.isInterrupted) return undefined
  const row = (await getToolRows($)).find(r => r.id === e.props.tool_use_id)
  if (!row) return undefined
  const { Box, Text } = $.ui.resolve(e)
  const line = await words($, row, () => <Text {...(row.color ? { color: row.color } : {})}>{row.name}</Text>)
  return (
    <Box flexDirection="column">
      {await own()}
      <Box paddingLeft={2}>
        <Text dimColor wrap="truncate-end">
          {e.surface === 'terminal' ? '⎿ ' : ''}
          {line}
        </Text>
      </Box>
    </Box>
  )
}
