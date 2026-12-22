// The one place this mod raises the engine's own dialog (`$.ui.ask`), for the
// three things it asks its person: sharing a port (ports.ts), ending a room
// with guests in it, and leaving with work the host has not taken (host.ts).
//
// - Only a person's act raises one: a command from their own Enter or Remote
//   Control (`PERSON_ORIGINS`), or a press in the pane. No tool, prompt, turn,
//   session or feed handler comes here, and the model's own AskUserQuestion is
//   another call: its answer is never read. What stays possible is that another
//   mod or a settings hook answers the dialog (DESIGN.md §12).
// - It is a yes only when the answer is exactly the yes label. Text typed under
//   Other is a no, and is not kept, shown or logged.
// - The question holds fixed words, counts, a port number and a loopback
//   address: whether a dialog's text reaches the model is not documented, so no
//   name and no other peer text goes in.

import { PERSON_ORIGINS } from './shared'
import type { $T } from './shared'

/** The person's act behind a request: a command's origin kind, or a press of theirs. */
export type By = { origin: string } | { press: true }

export type Ask = {
  /** At most 12 characters. */
  header: string
  question: string
  yes: string
  no: string
}

/** `unanswered`: dismissed, or there was nowhere to ask. `cannot`: not a person's act, nothing was raised. */
export type Asked = 'yes' | 'no' | 'unanswered' | 'cannot'

/** Whether `by` is the person's own act. */
export const isPerson = (by: By): boolean => ('press' in by ? by.press === true : PERSON_ORIGINS.includes(by.origin))

/** Whether the session draws anywhere, so that a dialog could be seen. */
export async function hasSurface($: $T): Promise<boolean> {
  try {
    return (await $.session.surfaces()).length > 0
  } catch {
    return false
  }
}

/** One dialog of this mod's at a time. */
let asking = false

export async function askPerson($: $T, by: By, { header, question, yes, no }: Ask): Promise<Asked> {
  if (!isPerson(by)) return 'cannot'
  if (asking) return 'unanswered'
  asking = true
  try {
    if (!(await hasSurface($))) return 'unanswered'
    return (await $.ui.ask(question, { header, options: [yes, no] })) === yes ? 'yes' : 'no'
  } catch {
    return 'unanswered'
  } finally {
    asking = false
  }
}
