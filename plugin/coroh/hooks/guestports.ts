// Shared ports, guest side (protocol v10, port forwarding): the join key,
// the pane's Ports section for a guest and its Open, Close and Copy
// buttons, and the view of the guest daemon's `ports` state and feed events.
//
// - A host's `Ports` frame opens nothing. The guest daemon lists the ports
//   the host offers (state's `ports`, the feed's `ports` events); the pane
//   shows each with an Open that names the local port it will take (the
//   daemon's `local`; `null` is "another port", never the host's number).
//   Only the person's press opens one: POST /v1/forward/open with the port,
//   the join key and `local` as the button named it. A 409 `changed` redraws
//   the button from the answer's `local` and waits for a new press; nothing
//   here ever opens a port by itself or tries again.
// - The join key (`S.joinKey`): made by this load at `/coroh join` (the
//   person's own run), sent in POST /v1/join, held in memory only (never in
//   $.state, a file, an answer or any other request). The daemon's token is
//   readable by any process of this user, the guest's own Claude through
//   Bash included; the key is what makes opening a port the person's. A
//   reload loses it: open ports can still be closed, and opening one needs a
//   new join (NO_JOIN_KEY). A join the host let in without its person's
//   press (an identity it admitted before, dialing again) can't open one
//   either (`can_open_ports` false, or 403 `rejoin`): PORTS_REJOIN.
// - Closing only narrows: Close is one press and the token is enough.
// - Nothing here reaches a model: no tool, no appended row, no command
//   answer. The pane draws fixed sentences, port numbers, the local numbers
//   and counts, and `<host8>` (8 lowercase hex digits the guest daemon
//   derives from the host's proven identity), never host-written text and
//   never the daemon's messages. The links are rebuilt from those values:
//   `<host8>` is taken from the daemon's named link only when that link is
//   exactly `http://<port>.<host8>.coroh.localhost:<local>/` for the entry's
//   own numbers; otherwise no named link is drawn. A connection's failure is
//   the daemon's fixed code, drawn as this file's own sentence.
// - Every end path drops the section with the rest of the room
//   (`portsOff`, ports.ts) and the key (`S.joinKey`).

import { count } from './code'
import { call, errorCode, readState } from './daemon'
import { bytesText } from './ports'
import { S, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import type { CorohGuestPortView, CorohRoomView } from '../types'

/** The most ports a room offers (coroh_proto::forward::PORTS_MAX). */
export const GUEST_PORTS_MAX = 8

export const GUEST_PORTS_NOTE =
  "The host shares these ports. Nothing listens here until you press Open; once a port is open, your browser, your tools and any other software on this machine can reach the host's server through it."
/** The label after the named link: its own origin, in the browsers that map `*.localhost` to this machine. */
export const NAMED_LABEL = '(own origin; Chrome, Firefox, Edge)'
export const PLAIN_LABEL = '(Safari and tools)'
/**
 * A join that can't open a port: one the host let in without its person's
 * press. The last sentence is for a rejoin just after this machine's coroh
 * crashed: the host counts the dead connection as still joined until it times
 * out (about 30 s), and while it does a polite leave keeps the admission.
 */
export const PORTS_REJOIN =
  'To open a port, leave the room and join again; the host must admit you. If you are let straight back in, wait a minute, then leave and join again.'
/** After a reload: the join key is gone. */
export const NO_JOIN_KEY =
  "A port can't be opened here: coroh was reloaded since you joined, and the key that opens one is kept only in the memory of the load that joined. " +
  'Open ports can still be closed. To open one, leave the room and join again; the host must admit you. If you are let straight back in, wait a minute, then leave and join again.'
export const LINK_COPIED = 'link copied'
export const LINK_NOT_COPIED = 'the link could not be copied: select it in the pane'

/** Each fixed code of a port's last failed connection (the daemon's `last_error.code`), as this file says it. */
const LAST_ERRORS: Readonly<Record<string, string>> = {
  refused: 'the host refused the connection',
  not_shared: "the host doesn't share this port now",
  busy: 'the host had too many forwarded connections open',
  rate: 'connections were opened too fast for the host',
  revoked: 'the host stopped sharing this port, or the room ended',
  bad_request: 'the host refused the request',
  timeout: "the host's time limit for the connection ran out",
  host_connect: "the host's server on this port isn't answering",
  other: 'the host ended the connection',
  connection: 'the connection to the host is gone',
  bad_answer: 'the host answered something unexpected',
  no_answer: "the host didn't answer in time",
  paced: 'too many connections were opened at once here',
  full: 'too many forwarded connections were open here',
}
const LAST_ERROR_OTHER = 'the last connection failed'

export function openLabel(local: number | null): string {
  return local === null ? 'Open on another port' : `Open on port ${local}`
}

export function offeredLine(p: CorohGuestPortView): string {
  return `${p.port}: offered by the host, not open here`
}

export function openedLine(p: CorohGuestPortView): string {
  const conns = `${p.conns} connection${p.conns === 1 ? '' : 's'}`
  return `${p.port}: open here on port ${p.local ?? ''} · ${conns} · ${bytesText(p.sent)} sent · ${bytesText(p.received)} received`
}

export function lastErrorLine(p: CorohGuestPortView): string | undefined {
  if (!p.lastError) return undefined
  return `${p.port}, last connection: ${LAST_ERRORS[p.lastError] ?? LAST_ERROR_OTHER}`
}

/** The named link, rebuilt from the numbers and `<host8>`; undefined unless open with a checked `<host8>`. */
export function namedLink(p: CorohGuestPortView): string | undefined {
  return p.opened && p.local !== null && p.host8 ? `http://${p.port}.${p.host8}.coroh.localhost:${p.local}/` : undefined
}

/** The plain link: `localhost` when both families are bound, `127.0.0.1` when only that one is. */
export function plainLink(p: CorohGuestPortView): string | undefined {
  if (!p.opened || p.local === null) return undefined
  return p.loopback === '127.0.0.1' ? `http://127.0.0.1:${p.local}/` : `http://localhost:${p.local}/`
}

// ---- The view of the daemon's values ---------------------------------------------------------

/** A port number as the daemon gives it: 1 to 65535, else undefined. */
const portNumber = (v: unknown): number | undefined => (typeof v === 'number' && Number.isInteger(v) && v >= 1 && v <= 65535 ? v : undefined)

/** `<host8>` from the daemon's named link, only when the link is exactly the one for these numbers. */
function host8Of(links: any, port: number, local: number | null): string | null {
  const named = links?.named
  if (typeof named !== 'string' || local === null) return null
  const m = /^http:\/\/([0-9]{1,5})\.([0-9a-f]{8})\.coroh\.localhost:([0-9]{1,5})\/$/.exec(named)
  return m && Number(m[1]) === port && Number(m[3]) === local ? m[2]! : null
}

function guestPortView(v: any): CorohGuestPortView | undefined {
  const port = portNumber(v?.port)
  if (port === undefined) return undefined
  const local = portNumber(v.local) ?? null
  const opened = v.opened === true && local !== null
  const code = v.last_error?.code
  return {
    port,
    local,
    opened,
    loopback: opened ? (v.loopback === '127.0.0.1' ? '127.0.0.1' : 'both') : null,
    host8: opened ? host8Of(v.links, port, local) : null,
    conns: count(v.conns) ?? 0,
    sent: count(v.bytes_sent) ?? 0,
    received: count(v.bytes_received) ?? 0,
    lastError: typeof code === 'string' && /^[a-z_]{1,32}$/.test(code) ? code : code === undefined || code === null ? null : 'unknown',
  }
}

/** A guest daemon's `ports` (state or event), cleaned: each port once, ascending, at most GUEST_PORTS_MAX. */
export function guestPortsOf(v: unknown): CorohGuestPortView[] | undefined {
  if (!Array.isArray(v)) return undefined
  const seen = new Set<number>()
  return v
    .map(guestPortView)
    .filter((p): p is CorohGuestPortView => !!p && !seen.has(p.port) && (seen.add(p.port), true))
    .sort((a, b) => a.port - b.port)
    .slice(0, GUEST_PORTS_MAX)
}

/** A guest feed `ports` event (every offered port as the daemon shows it now) applied to the view. */
export function applyGuestPortsEvent(list: CorohGuestPortView[]): (v: CorohRoomView) => CorohRoomView {
  return v => (v.role === 'guest' && v.state !== 'ended' ? { ...v, guestPorts: list } : v)
}

function guestConn() {
  return S.mode === 'guest' ? S.conn : undefined
}

/** The view's ports and `can_open_ports` read again from /v1/state. Quiet on a failure. */
export async function refreshGuestPorts($: $T): Promise<void> {
  const conn = guestConn()
  if (!conn) return
  const st = await readState($, conn)
  if (st?.role !== 'guest' || st.state !== 'joined') return
  const list = guestPortsOf(st.ports)
  await setRoom($, v => {
    if (!v || v.role !== 'guest' || v.state === 'ended' || !guestConn()) return v
    return { ...v, ...(list ? { guestPorts: list } : {}), canOpenPorts: st.can_open_ports === true }
  })
}

/** Whether a ports event needs /v1/state for `can_open_ports` (not read yet in this room). */
export function needsCanOpen(v: CorohRoomView | null | undefined): boolean {
  return v?.role === 'guest' && v.state === 'joined' && v.canOpenPorts === undefined
}

// ---- The pane's buttons ------------------------------------------------------------------------

async function note($: $T, notice: string): Promise<void> {
  await setRoom($, v => (v ? { ...v, notice } : v))
}

/** One port of the view replaced (a guest's live view only). */
async function putPort($: $T, port: number, fn: (p: CorohGuestPortView) => CorohGuestPortView): Promise<void> {
  await setRoom($, v => {
    if (!v || v.role !== 'guest' || !v.guestPorts) return v
    return { ...v, guestPorts: v.guestPorts.map(p => (p.port === port ? fn(p) : p)) }
  })
}

/**
 * A port's Open: the person's press, with `local` as that button named it
 * (`null`: another number). Sends the join key; never retries.
 */
export async function portOpenPress($: $T, port: number, local: number | null): Promise<void> {
  const conn = guestConn()
  if (!conn) return
  const key = S.joinKey
  if (!key) {
    await note($, NO_JOIN_KEY)
    return
  }
  let r
  try {
    r = await call($, conn, 'POST', '/v1/forward/open', { port, join_key: key, local }, 15_000)
  } catch {
    await note($, `port ${port} was not opened (the daemon did not answer)`)
    return
  }
  if (r.ok) {
    const got = guestPortView(r.json?.port)
    if (got && got.port === port) await putPort($, port, () => got)
    await note($, got?.opened ? `port ${port} is open here on port ${got.local}` : `port ${port} is open here`)
    return
  }
  const code = errorCode(r)
  switch (code) {
    case 'changed': {
      // The number the press would take now: the button names it, and the
      // person presses again (or not).
      const fresh = portNumber(r.json?.error?.local) ?? null
      await putPort($, port, p => ({ ...p, local: fresh }))
      await note($, `port ${port} was not opened: the port it would take here changed. The button names the new one; press Open again.`)
      return
    }
    case 'rejoin':
      await setRoom($, v => (v && v.role === 'guest' ? { ...v, canOpenPorts: false } : v))
      await note($, `port ${port} was not opened. ${PORTS_REJOIN}`)
      return
    case 'join_key':
      await note($, NO_JOIN_KEY)
      return
    case 'not_offered':
      await note($, `port ${port} was not opened: the host no longer shares it`)
      return
    case 'wrong_state':
      await note($, `port ${port} was not opened: you are not in the room`)
      return
    case 'bind_failed':
      await note($, `port ${port} was not opened: no free port on this machine's loopback could be taken for it`)
      return
    default:
      await note($, `port ${port} was not opened (${code})`)
  }
}

/** A port's Close: one press, the token is enough. */
export async function portClosePress($: $T, port: number): Promise<void> {
  const conn = guestConn()
  if (!conn) return
  try {
    const r = await call($, conn, 'POST', '/v1/forward/close', { port }, 10_000)
    if (!r.ok) {
      await note($, `port ${port} was not closed (${errorCode(r)})`)
      return
    }
  } catch {
    await note($, `port ${port} was not closed (the daemon did not answer)`)
    return
  }
  await note($, `port ${port} is closed here`)
  await refreshGuestPorts($).catch(() => undefined)
}

/** A link's Copy: the link as the pane draws it, rebuilt from the view now. */
export async function portCopyPress(
  $: $T,
  port: number,
  which: 'named' | 'plain',
  surface: Parameters<$T['ui']['copy']>[0]['surface'],
): Promise<void> {
  const v = await getRoom($)
  const p = v?.role === 'guest' ? v.guestPorts?.find(x => x.port === port) : undefined
  const text = p ? (which === 'named' ? namedLink(p) : plainLink(p)) : undefined
  if (!text) return
  let copied = false
  try {
    copied = (await $.ui.copy({ text, surface })).isCopied === true
  } catch {
    copied = false
  }
  await note($, copied ? LINK_COPIED : LINK_NOT_COPIED)
}
