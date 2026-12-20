import type { Register } from 'claude-code'

// TEST FIXTURE, never shipped: the `coroh` mod's `/coroh` command registered
// `immediate`, for the busy-immediate case of the chat-leak probe
// (crates/coroh-cli/tests/chat_leak.rs loads it with --plugin-dir). The
// shipping mod (plugin/coroh) always registers the command queued: the probe
// shows an immediate run's answer goes into the next model request despite
// isTextDisplayOnly.
//
// The answers are plugin/coroh's own strings, so the probe's pinned table
// reads the same for every case. Keep them in step with
// plugin/coroh/hooks/register.tsx.

const NOT_SHARING = 'not sharing (COROH-ANSWER-7Q)'
const USE_PANE = 'use the chat box in the coroh pane'
const USAGE = 'usage: /coroh say <text>'

// plugin/coroh's TYPED_SAY_OK (both lanes false on Claude Code 2.1.353).
const SAY_OK = false

const DESCRIPTION = 'Share this session with people over iroh'
const HINT = 'say <text>'

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    await $.command.register({ name: 'coroh', description: DESCRIPTION, argumentHint: HINT, immediate: true })
    return next(e)
  })

  on('command.run', { command: 'coroh' }, async (_$, e) => {
    const verb = e.args.trim().split(/\s+/)[0] ?? ''
    if (verb === 'say') {
      return { text: SAY_OK ? NOT_SHARING : USE_PANE, isTextDisplayOnly: true as const }
    }
    return { text: USAGE, isTextDisplayOnly: true as const }
  })
}
