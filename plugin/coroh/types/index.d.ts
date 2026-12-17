// coroh mod contract: its $.state values, its transcript row component, the
// coroh host bridge's line shapes, and the newline-JSON protocol of the
// one-shot inject sidecar (relay/inject.mts).
//
// Self-contained on purpose (no imports): `claude plugin validate` reads it as
// the plugin's type contract.

// ---------------------------------------------------------------------------
// Bridge: `coroh bridge watch` (spawned by the mod) prints one JSON object per
// line; `coroh bridge say` takes a line on stdin. Shapes are defined by
// crates/coroh-cli/src/bridge.rs.
// ---------------------------------------------------------------------------

export type EntryKind = 'human' | 'agent' | 'system'
export type DeliveryState = 'awaiting' | 'sent' | 'delivered' | 'seen' | 'rejected' | 'failed'

/** One room chat entry (host-sequenced; `seq` strictly increases). */
export type BridgeEntry = {
  t: 'entry'
  seq: number
  /** Epoch milliseconds. */
  ts: number
  who: string
  kind: EntryKind
  text: string
  /** `agent` entries: the message id and its status when the entry was sent. */
  id?: number
  status?: DeliveryState
  reason?: string
}

/** A delivery status change for an `agent` entry. */
export type BridgeDelivery = { t: 'delivery'; id: number; status: DeliveryState; reason?: string }

export type BridgeLine = BridgeEntry | BridgeDelivery

/** What a `coroh.chat` transcript row stores as its `data`. */
export type ChatRowData = {
  seq: number
  ts: number
  who: string
  kind: EntryKind
  text: string
  id?: number
  status?: DeliveryState
  reason?: string
}

export type Delivery = { status: DeliveryState; reason?: string }

// ---------------------------------------------------------------------------
// Inject sidecar stdio protocol (`/coroh ask`): newline-delimited JSON, one
// object per line. The sidecar reads stdin to EOF, answers each request with
// exactly one `result` line (same `id`), and exits 0 (1 if any request
// failed). stderr is free-form diagnostics, never a token.
// ---------------------------------------------------------------------------

/** Which Claude session to inject into. */
export type InjectTarget =
  /** Find `~/.claude/sessions/*.json` whose `sessionId` matches. */
  | { sessionId: string }
  /** Read `~/.claude/sessions/<pid>.json` directly. */
  | { pid: number }

/**
 * mod -> sidecar: inject `text` into the target session's cross-session inbox
 * socket as a user message. The sidecar writes exactly
 *   {"type":"auth","token":"<peerToken>"}\n
 *   {"type":"user","message":{"role":"user","content":"[coroh] <role> \"<from>\": <text>"},"priority":"next"}\n
 * and never sets any `from-mode` field. `from` and `text` are sanitized first
 * (controls, bidi and zero-width characters stripped; line breaks become
 * spaces, so the content is one line), and `from` also loses quotes,
 * brackets, parentheses and colons and is cut to 32 characters, so neither
 * can forge another `[coroh]` label. This is the Rust room's label format.
 *
 * With `{sessionId}` live in several processes, the sidecar picks the one
 * that is its parent or ancestor, and otherwise fails rather than guess.
 */
export type SidecarInject = {
  t: 'inject'
  /** Correlates the `result`. */
  id: string
  target: InjectTarget
  /** Sender name, e.g. `host` or a guest's handle (sanitized by the sidecar). */
  from: string
  /** The sender's role in the label; `host` when left out. */
  role?: 'host' | 'guest'
  /** The message body, without the label. */
  text: string
}

/** sidecar -> mod: the outcome of one request. */
export type SidecarResult =
  | {
      t: 'result'
      id: string
      ok: true
      /** The session written to, for an inject. */
      sessionId?: string
      pid?: number
      /** Bytes written to the socket (auth line + message line). */
      bytes?: number
      note?: string
    }
  | { t: 'result'; id: string; ok: false; reason: string }

export type SidecarIn = SidecarInject

declare module 'claude-code' {
  interface PluginState {
    coroh: {
      /** Highest room `seq` already appended to this transcript (-1: none). */
      lastSeq: number
      /** Latest delivery status of each `@claude` entry, by message id. */
      deliveries: Shaped<Record<string, Delivery>>
    }
  }
  interface PluginComponents {
    coroh: {
      /** A room chat line in the transcript (`coroh.chat` rows). */
      chat: { text: string; data?: ChatRowData }
    }
  }
}
