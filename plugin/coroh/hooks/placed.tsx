// What coroh shows outside its panes and the band: the rows it placed in the
// transcript (events.ts), and a dot for each person beside the prompt. Both
// read $.state and nothing else, and neither is ever in a model request.

import type { RenderInput } from 'claude-code'

import { eventWords } from './events'
import { colorOf, getPlaced, getRoom, isLive } from './shared'
import type { $T } from './shared'

/** This mod's own placed row: one dim line, the name a Text of its own. Undefined for another plugin's, or one no longer known. */
export async function drawPlaced($: $T, e: RenderInput<'Placed'>) {
  if (e.props.plugin !== 'coroh') return undefined
  const { rows } = await getPlaced($)
  const row = Object.hasOwn(rows, e.props.id) ? rows[e.props.id] : undefined
  if (!row) return undefined
  const { Text } = $.ui.resolve(e)
  const [before, after] = eventWords(row)
  return (
    <Text dimColor wrap="truncate-end">
      · {before}
      {row.name ? <Text {...(row.color ? { color: row.color } : {})}>{row.name}</Text> : null}
      {after}
    </Text>
  )
}

/** Most people drawn beside the prompt. */
export const DOTS_SHOWN = 6

/** One dot a person in the room, in their colour. Undefined outside a room (also one this session left, whose view may still stand), or where they do not fit. */
export async function drawDots($: $T, e: RenderInput<'BesidePrompt'>) {
  const v = await getRoom($)
  if (!isLive() || !v || v.state !== (v.role === 'host' ? 'hosting' : 'joined')) return undefined
  const people = v.members.slice(0, DOTS_SHOWN)
  if (!people.length || e.props.maxColumns < people.length * 2 - 1) return undefined
  const { Box, Text } = $.ui.resolve(e)
  return (
    <Box flexDirection="row" gap={1}>
      {people.map(m => (
        <Text color={colorOf(v.members, m.peer)}>●</Text>
      ))}
    </Box>
  )
}
