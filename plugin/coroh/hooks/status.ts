// What the status row says. It needs what the cards and the band ask about,
// and those files import shared.ts, so it is handed to shared.ts (which holds
// the row itself) instead of imported there: importing this file is what
// gives the row its words.

import { offersWaiting } from './cards'
import { showPull } from './guestcode'
import { PANE_UI, onStatusText } from './shared'
import type { CorohPaneUi, CorohRoomView } from '../types'

/**
 * The status line for a room view: counts and fixed words only. The engine
 * writes the plugin's name before it. Work to review and commits to pull are
 * said for as long as the band asks about them.
 */
export function statusText(v: CorohRoomView, ui: CorohPaneUi = PANE_UI): string {
  const n = v.members.length
  const people = `${n} ${n === 1 ? 'person' : 'people'}`
  const parts: string[] = []
  if (v.role === 'guest') {
    if (v.state === 'joined') parts.push('joined', people)
    else parts.push('asking to join')
    if (showPull(v, ui)) parts.push('new commits to pull')
  } else {
    const alone = !v.members.some(m => m.role === 'guest')
    const asking = v.requests.length
    parts.push('sharing')
    if (!alone) parts.push(people)
    if (asking > 0) parts.push(`${asking} asking to join`)
    else if (alone) parts.push('waiting for someone')
    if (offersWaiting(v, ui).length) parts.push('work to review')
  }
  if (v.capture?.stopped) parts.push('your side is not shared')
  return parts.join(' · ')
}

onStatusText(statusText)
