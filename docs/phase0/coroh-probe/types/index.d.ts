// coroh-probe contract: the $.state values the probe pane draws from.
// Self-contained (no imports), as `claude plugin validate` reads it.

/** One line of probe evidence, as shown in the pane and written to the log file. */
export type ProbeEvent = {
  /** Epoch milliseconds ($.clock.now). */
  t: number
  /** Which probe or event: `tick`, `http`, `prompt.submit`, `vcs.isolate`, ... */
  kind: string
  /** One short line. */
  text: string
}

/** One chat line typed into the pane's Input. */
export type ProbeChat = { t: number; text: string; surface: string }

declare module 'claude-code' {
  interface PluginState {
    'coroh-probe': {
      events: Shaped<ProbeEvent[]>
      chat: Shaped<ProbeChat[]>
    }
  }
}
