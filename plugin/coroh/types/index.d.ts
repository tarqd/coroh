// coroh contract: the $.state values the mod draws from (plugin key `coroh`).
// Self-contained (no imports), as `claude plugin validate` reads it.
//
// Never here: the daemon's token (a module variable, re-read through
// `coroh daemon start` after a reload) and the ticket (the daemon serves it
// in /v1/state into a module variable for the pane's invite block; the share
// answer prints it once). The last captured row and
// the share point (`last_row`, `anchor`) are the daemon's, not the mod's.

/** A room member, as /v1/state and the feed's `presence` give it. */
export type CorohMember = {
  peer: string
  identity: string
  kind: string
  name: string
  role: 'host' | 'guest'
}

/** Someone waiting to be let in (host only). */
export type CorohRequest = {
  peer: string
  identity: string
  kind: string
  name: string
  known: boolean
}

/** A standing exposure notice: something lets guests read more. */
export type CorohExposure = { code: string; text: string; ts: number }

/** The room as the pane draws it. */
export type CorohRoomView = {
  role: 'host' | 'guest'
  /** `hosting`, `ended` (host); `connecting`, `pending`, `need_code`, `joined`, `ended` (guest). */
  state: string
  me?: string
  hostName?: string
  locked: boolean
  members: CorohMember[]
  requests: CorohRequest[]
  session: { status: string; tool_results: boolean }
  /** The last plain notice or the reason the room ended: the local daemon's words. */
  notice?: string
  exposure: CorohExposure[]
  /** The binary the daemon runs from, as resolved (shown on the state line). */
  bin: string
  /** A guest's pairing code while `pending`, with the host's name. */
  join?: { code: string; hostName: string }
  /**
   * Host only: capture's health (capture.ts). `badIds`: transcript rows not
   * sent because their id is not a uuid; `lost`: rows not sent for any other
   * reason (refused by the daemon, a dropped batch, held when capture
   * stopped, over the queue's cap); `stopped`: capture ended by anything but
   * this mod's own stop or the room's end. Kept across a reload.
   */
  capture?: { badIds: number; lost: number; stopped: boolean }
  /**
   * Guest only: why the room ended, from the daemon's /v1/state (`reason`
   * is one of `denied`, `kicked`, `host_closed`, `left`, `failed`, `lease`,
   * `claude_exited`, `signal`; `detail` is the daemon's fixed sentence for
   * `failed`, or the host's cleaned and capped deny or kick reason: peer
   * text, drawn in the pane only).
   */
  ended?: { reason: string; detail?: string }
  /**
   * Guest only: whether the guest's Claude was told of the join and of the
   * end (one appended row each, once per room; kept across a reload).
   */
  told?: { join: boolean; end: boolean }
  /**
   * Guest only: whether this load holds the guest tools (registered while
   * joined): true while any registered tool's dispose has not resolved.
   */
  tools?: boolean
}

/** One chat line. */
export type CorohChatLine = {
  seq: number
  ts: number
  who: string
  from: string | null
  kind: 'human' | 'system'
  text: string
  verified: boolean
}

/** One host row as a guest's pane draws it. */
export type CorohRowView = {
  seq: number
  ts: number
  kind: 'prompt' | 'reply' | 'tool' | 'tool_result'
  name?: string
  /** A tool result the tool reported as an error. */
  isError?: boolean
  /** At most 4001 characters: what the pane can draw, and whether there is more. */
  text: string
  truncated: boolean
}

/** How this session reaches its daemon; non-null exactly while it shares or is a guest. */
export type CorohLink = {
  socket: string
  session: string
  /** The feed's newest `n` this mod has applied. */
  cursor: number
  transport: 'stream' | 'poll' | 'child'
}

declare module 'claude-code' {
  interface PluginState {
    coroh: {
      room: Shaped<CorohRoomView | null>
      /** The last 300. */
      chat: Shaped<CorohChatLine[]>
      /** Guest only, the last 300. */
      rows: Shaped<CorohRowView[]>
      link: Shaped<CorohLink | null>
    }
  }
}
