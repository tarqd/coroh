// The two sounds: `knock` when someone asks to join the host's room, `in`
// when someone joined it or a guest's work arrived (host), and when this
// person was let in or the host took their work (guest). Nothing else makes a
// sound. Off with the `chimes` option.

import { S } from './shared'
import type { $T } from './shared'

const SOUNDS = { knock: 'sounds/knock.wav', in: 'sounds/in.wav' } as const

/** Never awaited: a clip resolves only once it was played, and a surface that plays none changes nothing. */
export function chime($: $T, which: keyof typeof SOUNDS): void {
  if (!S.options.chimes) return
  $.audio.play({ asset: SOUNDS[which] }).catch(() => undefined)
}
