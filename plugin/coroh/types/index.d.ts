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
  /** The ports shared when the daemon last told of this request: what admitting gives (absent: none). */
  ports?: number[]
}

/**
 * Host only: one shared port, as /v1/state's `ports` gives it. Host-owned
 * values: the number, the loopback address it keeps to (`null` before it has
 * one), whether the last connect found a server (`null`: not known), the
 * forwarded connections open, and the bytes from guests (`bytesIn`) and to
 * them (`bytesOut`).
 */
export type CorohPortView = {
  port: number
  address: '127.0.0.1' | '::1' | null
  listening: boolean | null
  open: number
  bytesIn: number
  bytesOut: number
}

/** Host only: a guest opened a forwarded connection to a shared port (the feed's `port_open` notice). */
export type CorohPortActivity = {
  port: number
  /** The guest's identity (hex), or empty; the pane looks the name up among the members when it draws. */
  identity: string
  ts: number
}

/** Host only: the ports shared (`/coroh forward`) and the newest activity, at most 5, oldest first. */
export type CorohPortsView = {
  list: CorohPortView[]
  activity: CorohPortActivity[]
}

/**
 * Guest only: one port the host offers, as the guest daemon's /v1/state
 * `ports` and the feed's `ports` events give it. Numbers, counts, a fixed
 * code and `host8` only: the links are rebuilt from them when drawn.
 */
export type CorohGuestPortView = {
  /** The host's port number. */
  port: number
  /** The number it takes on this machine: the bound one once open, before that the one it would take now (`null`: another number). */
  local: number | null
  opened: boolean
  /** Once open: `both` families bound, or `127.0.0.1` alone. */
  loopback: 'both' | '127.0.0.1' | null
  /** Once open: 8 lowercase hex digits naming the host in the named link, when the daemon's link checked out. */
  host8: string | null
  /** Local connections open now. */
  conns: number
  /** Bytes sent to the host and received from it. */
  sent: number
  received: number
  /** How the last connection failed: the daemon's fixed code (`unknown` for any other value), or null. */
  lastError: string | null
}

/** A standing exposure notice: something lets guests read more. */
export type CorohExposure = { code: string; text: string; ts: number }

/**
 * One thing a guest did with the code the host shares, from the feed's
 * activity notices: `fetch` (copied commits, maybe the uncommitted work),
 * `read` (listed or read the uncommitted changes) or `asked` (not in the
 * host's repository, it asked for a full copy). Counts and the guest's
 * identity only; the pane looks the name up among the members when it draws.
 */
export type CorohCodeActivity = {
  kind: 'fetch' | 'read' | 'asked'
  /** `fetch`: how many commits were new to the guest. */
  commits?: number
  /** `fetch`: whether the uncommitted work went too. */
  uncommitted?: boolean
  /** The guest's identity (hex), or empty. */
  identity: string
  ts: number
}

/**
 * What one guest is to the host's repository, as the host's daemon decides
 * it: `same` (it named a commit this repository has), `copy` (the person
 * allowed it a full copy; it may have left the room), `other` (neither:
 * nothing is answered). `asked`: it waits for the person to allow a copy.
 */
export type CorohCodeGuest = { identity: string; relation: 'same' | 'copy' | 'other'; asked: boolean }

/**
 * Host only: code sharing as the daemon's /v1/state `code` and the feed's
 * `code` events give it. Host-owned values:
 * reason codes are fixed words; `root` is the absolute folder shared, drawn
 * in the pane only.
 */
export type CorohCodeView = {
  /** Whether the session's folder is a repository code can be shared from. */
  available: boolean
  /** Why not (`no_repo`, `bare`, `sha256`, `shallow`, `partial`). */
  reason?: string
  /** The folder being shared, absolute. */
  root?: string
  /** The person's two switches: both on unless they turned one off. */
  want: { code: boolean; uncommitted: boolean }
  /** What guests in this repository may have now. */
  grant: { commits: boolean; uncommitted: boolean }
  /** Why the uncommitted level is refused here now (`filters`, `sparse`, `unmerged`). */
  uncommittedReason?: string
  /** HEAD as 40 hex digits, while known. */
  head?: string
  /** The branch HEAD is on; absent when detached or unknown. */
  branch?: string
  /** The guests, as the host's repository knows them. */
  guests: CorohCodeGuest[]
  /** The newest activity notices, oldest first, at most 5. */
  activity: CorohCodeActivity[]
}

/**
 * Guest only: the code the host shares, as the guest daemon's /v1/state
 * `code`, the feed's `code`, `job` and `same_repo` events give it. `hostBranch` and the
 * settings paths are host text the daemon cleaned: drawn in the pane only,
 * never in a model request or the status row.
 */
export type CorohGuestCodeView = {
  /** What the host lets guests have now. */
  grant: { commits: boolean; uncommitted: boolean }
  /** The host's HEAD as 40 hex digits, while `commits` is on and it is known. */
  hostHead?: string
  /** The host's branch, cleaned by the daemon, while `commits` is on. */
  hostBranch?: string
  /** The host HEAD the room's refs in this repository name (the last fetch). */
  fetchedHead?: string
  /** This session's own repository for a fetch: `ok`, `none`, or why not (`no_repo`, `bare`, `sha256`, `shallow`, `partial`). */
  repo: string
  /**
   * What this session is to the host's repository (absent until asked):
   * `same` (its own repository has the host's history), `copy` (it does not,
   * and the host allowed a full copy), `other` (the host answers nothing).
   */
  relation?: 'same' | 'copy' | 'other'
  /** The last fetch job's state. */
  job?: 'running' | 'done' | 'failed'
  /**
   * The last finished fetch's project-settings paths (the daemon's cleaned
   * list, at most 50) and how many there were; `incomplete` when not every
   * new commit was checked (no summary, or its paths were cut).
   */
  settings?: { paths: string[]; total: number; incomplete?: boolean }
  /** The last copy `/coroh clone` asked for (clone.ts), as the daemon's `code.clone` and `clone` events give it. */
  clone?: CorohCloneView
}

/**
 * Guest only: the last copy of the host's code (`/coroh clone`). `path` is
 * the daemon's, kept only if absolute; the pane draws it only when it is the
 * one this session expects (`<data>/clone/coroh-<room8>`, `room8` read from
 * the room's id with it). `code` is a failed copy's fixed reason code.
 */
export type CorohCloneView = {
  state: 'running' | 'done' | 'failed'
  path?: string
  room8?: string
  code?: string
  /** Waiting for the host's person to allow it. */
  asking?: boolean
}

/**
 * Host only: one offer a guest made (protocol v11), as the daemon's
 * /v1/state `offers.list` and the feed's `offers` events give it. Ids,
 * counts, hex ids, a ref coroh built and fixed codes only: no name, no
 * subject, no path (the pane looks a name up by identity when it draws).
 */
export type CorohOfferView = {
  /** The room's number for it, from 1. */
  id: number
  /** The offering guest's identity, 64 hex. */
  identity: string
  /** The offered commit and the host commit it builds on, 40 hex each. */
  tip: string
  base: string
  commits: number
  state: 'open' | 'taking' | 'taken'
  /** Failed takes so far. */
  fails: number
  /** Whether this repository has `base`. */
  hasBase: boolean
  /** Once taken: `refs/coroh/<room16>/from/<guest16>/<id>`. */
  ref?: string
  /** Once taken: how many changed paths are project settings. */
  settings?: number
  /** The last failed take's fixed code. */
  error?: string
}

/** Host only: offers from guests (`/coroh take`, the pane's Offers section). Gone on every end path. */
export type CorohOffersView = {
  /** Whether this repository can take commits. */
  available: boolean
  /** Why not (`no_repo`, `bare`, `sha256`, `shallow`, `partial`). */
  reason?: string
  /** Whether offers are taken now: exactly while code is shared. */
  accept: boolean
  list: CorohOfferView[]
  /** Pack bytes this room's taken offers kept. */
  keptBytes: number
  /** The take running now: its offer and the bytes received when last read. */
  take?: { offer: number; received?: number }
}

/** Guest only: one of this guest's offers, as the guest daemon's `offer.list` gives it. */
export type CorohMineView = {
  n: number
  tip: string
  base: string
  commits: number
  /** How many changed paths are project settings or `.env` files. */
  settings: number
  state: 'sent' | 'listed' | 'pushing' | 'taken' | 'failed' | 'dropped' | 'refused' | 'withdrawn'
  /** A refusal's or failure's fixed code. */
  code?: string
}

/** Guest only: offering work to the host (`/coroh offer`, the pane's Offer section). Gone on every end path. */
export type CorohGuestOfferView = {
  /** Whether the host takes offers now. */
  hostOpen: boolean
  /** Oldest first. */
  list: CorohMineView[]
  /** The last offer was not made: the fetch of the host's commits it needed failed. */
  noBase?: boolean
}

/** What one member's Claude is doing (/v1/state's `sessions`, the feed's `session` events). */
export type CorohSessionView = { status: string; verb?: string; path?: string }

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
  /** What each member's Claude is doing, by peer id: its status and, while a tool runs, a verb and maybe a file. */
  sessions: Record<string, CorohSessionView>
  /** The last plain notice: the local daemon's words or this mod's. Cleared when the room ends. */
  notice?: string
  exposure: CorohExposure[]
  /** The binary the daemon runs from, as resolved. */
  bin: string
  /** A guest's pairing code while `pending`, with the host's name. */
  join?: { code: string; hostName: string }
  /**
   * Capture's health, once it began (capture.ts). `badIds`: transcript rows not
   * sent because their id is not a uuid; `lost`: rows not sent for any other
   * reason (refused by the daemon, a dropped batch, held when capture
   * stopped, over the queue's cap); `stopped`: capture ended by anything but
   * this mod's own stop or the room's end. Kept across a reload.
   */
  capture?: { badIds: number; lost: number; stopped: boolean }
  /**
   * Host only: code sharing (the pane's Code section, `/coroh code`). Gone
   * on every end path, so no switch outlives its room.
   */
  code?: CorohCodeView
  /**
   * Host only: the ports shared (`/coroh forward`, the pane's Ports
   * section). Gone on every end path, so no Stop outlives its room.
   */
  ports?: CorohPortsView
  /**
   * Why the room ended. A host's: the feed's reason (`lease`,
   * `claude_exited`, `signal`, `room_closed`). A guest's, from the daemon's
   * /v1/state (`reason` is one of `denied`, `kicked`, `host_closed`, `left`,
   * `failed`, `lease`, `claude_exited`, `signal`). `detail` is the daemon's fixed sentence, for
   * `failed` only; `code`, for `denied` only, is one of the closed deny
   * codes (`DENY_CODES`, `other` for anything else); `hostProto` and
   * `ownProto`, for `proto_mismatch` only, are the protocol versions the
   * daemon parsed (integers 1 to 65535). No peer text.
   */
  ended?: { reason: string; detail?: string; code?: string; hostProto?: number; ownProto?: number }
  /**
   * The name of this person's own coroh identity the room runs as: an
   * own-machine value (checked against the identity-name pattern).
   */
  identity?: string
  /**
   * What this session's Claude was told (one appended row each, once per
   * room; kept across a reload). `join`: that it is in a room, and what the
   * session tools are for (host and guest); the rest a guest's: the end, and
   * that the code and offer tools exist.
   */
  told?: { join: boolean; end: boolean; code?: boolean; offer?: boolean }
  /**
   * Whether this load holds the session tools (session.ts, registered while
   * in the room): true while any registered tool's dispose has not resolved.
   */
  tools?: boolean
  /** Guest only: the host's code sharing as this guest sees it. Gone on every end path. */
  guestCode?: CorohGuestCodeView
  /**
   * Guest only: the code tools this load holds (registered by the host's
   * grant while joined), sorted: a name stays until its dispose resolved.
   */
  codeTools?: string[]
  /**
   * Guest only: the ports the host offers (the pane's Ports section, each
   * with an Open the person presses). Gone on every end path.
   */
  guestPorts?: CorohGuestPortView[]
  /**
   * Guest only: whether this join may open a port (the daemon's
   * `can_open_ports`: let in by the host person's press); absent until read
   * in this room. Gone on every end path.
   */
  canOpenPorts?: boolean
  /** Host only: whether the last copy of the invite took, at the share or by a press. */
  invite?: 'copied' | 'failed'
  /**
   * Host only, while someone waits: `failed`, the join dialog could not be
   * opened, so the coroh pane draws its fields; `note`, what became of the
   * last code (`wrong`) or Reject, a fixed sentence.
   */
  joinUi?: { failed?: boolean; note?: string }
  /** Host only: offers from guests. Gone on every end path. */
  offers?: CorohOffersView
  /** Host only: whether the host's Claude was told of the offer tools (one appended row, once per room; kept across a reload). */
  offersTold?: boolean
  /** Host only, once the room ended: how many taken offers stay as refs under refs/coroh/. */
  offersKept?: number
  /** Guest only: offering work to the host. Gone on every end path. */
  guestOffer?: CorohGuestOfferView
  /** The offer tools this load holds (host's or guest's), sorted: a name stays until its dispose resolved. */
  offerTools?: string[]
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

/** One row of someone's session as the pane draws it: their prompt, a note, or a turn's end (how its reply opens). */
export type CorohRowView = {
  seq: number
  ts: number
  /** Its author: a peer id, and their name when the row was made. */
  from: string
  who: string
  kind: 'prompt' | 'note' | 'end'
  /** At most 4001 characters: what the pane can draw, and whether there is more. */
  text: string
  truncated: boolean
}

/**
 * Guest only: the repository the join named (`$.session.repo().root`, the
 * same folder the daemon was given) and, once `/coroh worktree` moved this
 * session, where to. The guest's own folders, drawn in the pane only; kept
 * across a reload (the `vcs.isolate` guard reads `repoRoot`).
 */
export type CorohWorkspace = {
  /** The session the record is for. */
  session: string
  /** Absent when a move is all that is recorded (a later join named no repository). */
  repoRoot?: string
  /** The worktree `coroh workspace add` made and the session moved into. */
  moved?: {
    path: string
    branch: string
    /** 40 hex: the HEAD it started from. */
    revision: string
    /** The folder the session moved from (its uncommitted edits stay there). */
    from: string
  }
}

/**
 * The note whose reply is open: the final reply of its turn, read from the
 * session's own daemon at the press and cut to what the pane draws (peer
 * text, for the pane only). `more`: it goes on.
 */
export type CorohOpenNote = { seq: number; state: 'loading' | 'ok' | 'none' | 'failed'; text: string; more: boolean }

/**
 * The person's own choices of how the pane draws: which view is shown and
 * which note is open. Changed only by their own press on the pane, or by
 * the room's end; a fresh room starts from the default.
 */
export type CorohPaneUi = {
  tab: 'chat' | 'room'
  open?: CorohOpenNote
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
      /** Everyone's prompts, notes and turn ends, the last 300. */
      rows: Shaped<CorohRowView[]>
      link: Shaped<CorohLink | null>
      workspace: Shaped<CorohWorkspace | null>
      pane: Shaped<CorohPaneUi>
    }
  }
}
