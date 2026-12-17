// coroh mod contract: its $.state values, and the newline-JSON protocol the
// mod speaks with its Node sidecar over stdio (today relay/inject.mts; later
// the same lines carry the mod <-> coroh-daemon channel).
//
// Self-contained on purpose (no imports): `claude plugin validate` reads it as
// the plugin's type contract.

/** Who a band line is from / what it is. */
export type ChatKind =
  /** A human side-chat line (host or guest). Never sent to the model. */
  | 'chat'
  /** An `@claude` line the host asked to inject into a Claude session. */
  | 'claude'
  /** A delivery report for an `@claude` injection (sent / failed + reason). */
  | 'result'
  /** coroh's own notices (room opened, help). */
  | 'system'

/**
 * One line of the chat band's log. `at` is epoch milliseconds. `who` and
 * `text` are stored, and drawn, without control, bidi or zero-width
 * characters, `text` on one line; a guest's line is cleaned the same way.
 */
export type ChatLine = { who: string; text: string; at: number; kind: ChatKind }

// ---------------------------------------------------------------------------
// Sidecar stdio protocol: newline-delimited JSON, one object per line, UTF-8.
// Every object carries `t` (its type). Unknown `t` values are answered with a
// `result` whose `ok` is false; unknown fields are ignored.
//
//   mod -> sidecar (stdin)            sidecar -> mod (stdout)
//   {"t":"inject",...}                {"t":"result","id":...,"ok":true,...}
//   {"t":"chat",...}                  {"t":"result","id":...,"ok":false,"reason":...}
//                                     {"t":"chat",...}   (future: guest lines from the daemon)
//
// The one-shot inject sidecar reads stdin to EOF, answers each request with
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

/**
 * Either direction: one human side-chat line. mod -> daemon publishes the
 * host's line to the room; daemon -> mod delivers a guest's line to the band.
 * Never reaches a model. (The one-shot inject sidecar only acknowledges it.)
 */
export type SidecarChat = { t: 'chat'; id?: string; who: string; text: string; at: number }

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

export type SidecarIn = SidecarInject | SidecarChat
export type SidecarOut = SidecarResult | SidecarChat

declare module 'claude-code' {
  interface PluginState {
    coroh: {
      /** The band's log, newest last, at most 200 lines. */
      chat: Shaped<ChatLine[]>
      /** The host folded the band to one line (`/coroh collapse`, `[-]`). */
      isCollapsed: boolean
      /** What the band's chat field holds, so a submit can clear it. */
      draft: string
    }
  }
}
