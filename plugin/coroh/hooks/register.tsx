import { atom, read, update } from 'claude-code'
import type { Register } from 'claude-code'

import type { ChatLine } from '../types'

// Side-chat lives entirely in plugin UI state. It is drawn in the Claude Code
// display (a band above the prompt) but is never appended to the conversation,
// so it costs no tokens and never goes to the model / Anthropic.
const chat = atom({ plugin: 'coroh-probe', key: 'chat' } as const, [] as ChatLine[], {
  shape: 'chat-1',
})

// Canned guest lines so /coroh shows the band filling up live.
const DEMO: readonly ChatLine[] = [
  { who: 'alice', text: 'joining — watching the refactor' },
  { who: 'bob', text: 'the N+1 fix looks clean' },
  { who: 'alice', text: 'ship it?' },
]

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    await $.command.register({
      name: 'coroh',
      description: 'coroh probe: add a demo side-chat line to the band',
    })
    await update($, chat, list =>
      list.length
        ? list
        : [{ who: 'coroh', text: 'room open — side-chat shows here, never sent to the model' }],
    )

    return next(e)
  })

  on('command.run', { command: 'coroh' }, async $ => {
    await update($, chat, list => {
      const line = DEMO[list.length % DEMO.length]
      return [...list, line].slice(-50)
    })
    const n = (await read($, chat)).length
    $.ui.status(`coroh · ${n} in chat`)

    return { text: `coroh probe: ${n} chat line(s) — see the band above the prompt.` }
  })

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const list = await read($, chat)
    if (list.length === 0) {
      return next(e)
    }

    const { Box, Text } = $.ui.resolve(e)

    return (
      <Box flexDirection="column">
        {list.slice(-5).map(line => (
          <Text dimColor>
            coroh · {line.who}: {line.text}
          </Text>
        ))}
      </Box>
    )
  })
}
