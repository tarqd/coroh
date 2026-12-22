// Shared ports, host side (protocol v10, port forwarding): `/coroh forward
// <port>`, `/coroh forward off [<port>]`, the bare list, the pane's Ports
// section and its Stop buttons, and the view of the daemon's `ports` state,
// feed events and activity notices.
//
// - Sharing a port is the person's own gesture. The command takes two runs
//   of `/coroh forward <port>` from the person's own Enter or Remote Control
//   (register.tsx checks the origin before this file is reached): the first
//   answers a consent built from GET /v1/forward/preview (whether something
//   listens on the port on this machine's loopback, the address that
//   answered, how many guests were let in so far) and sets `S.pendingPort`
//   for this room and this port only; the second, in the same room, for the
//   same port, posts the share with the address the consent named. The
//   second counts only from one second after the first to five minutes after
//   it, and only if the preview it reads again is the one the consent showed
//   (same listening state, same address, same guest count); otherwise it
//   shows the new consent, which becomes the first step. A different port is
//   a new first step. Any other `/coroh` run, any change to the port list and
//   every room boundary drop the pending step. Nothing typed after the port number
//   counts: the only forms are `<port>`, bare (the list) and `off [<port>]`.
// - Outside this mod: the daemon's token is readable by any process of this
//   user (the host's own Claude, through Bash, included), so the daemon
//   shares a port only with the share's key (`S.grantKey`, held by the load
//   that shared, in memory only); the token alone can only stop ports. A
//   reload loses the key: ports can then be stopped but not added
//   (NO_PORT_KEY).
// - Stopping only narrows: `/coroh forward off [<port>]` runs from any
//   origin, the bare list too (it only reads), and a pane Stop is one press.
// - Every text here is display only (an isTextDisplayOnly command answer or
//   the pane): fixed sentences plus host-owned values (port numbers, the
//   loopback address, counts, fixed reason codes). Never peer text, never
//   the daemon's messages. A guest's name in an activity line is drawn by the
//   pane alone, looked up by identity when it draws. The port number typed
//   after `/coroh forward` reaches the host's own model as the command's
//   arguments: the host's own number, not peer text and not a secret.
// - The pane's key for a port is `port-stop:<port>`; the chat line's `to
//   Claude` button (`fwd:<seq>`, host.ts `forward()`) is a different thing.

import { age, count, roomKey } from './code'
import { call, errorCode, readState } from './daemon'
import { S, cancelPending, getRoom, setRoom } from './shared'
import type { $T } from './shared'
import type { CorohPortActivity, CorohPortView, CorohPortsView, CorohRoomView } from '../types'

/** The lowest port that can be shared (the daemon's PORT_MIN). */
export const PORT_MIN = 1024
/** The most ports a room shares at once (coroh_proto::forward::PORTS_MAX). */
export const PORTS_MAX = 8
/** Activity notices kept per room. */
export const PORT_ACTIVITY_KEEP = 5

export const PORTS_USAGE =
  'usage: /coroh forward <port> (asks first, then a second /coroh forward <port> shares it) | /coroh forward off [<port>] | /coroh forward (lists)'
export const PORT_BELOW = "ports below 1024 can't be shared: those are system services, not dev servers"
export const PORTS_TOO_MANY = 'at most 8 ports can be shared at once: /coroh forward off <port> stops one'
export const NO_PORT_KEY =
  "a port can't be shared in this room: coroh was reloaded since you shared, and the key that shares one is kept only in the memory of the load that shared. " +
  'Stopping ports still works. To share a port, /coroh stop and /coroh share again.'
/** Before a consent shown again because the preview changed since the first step. */
export const PORT_CHANGED = 'What answers on that port changed since you were asked. '
/** Before a consent shown again because only the number of guests let in changed since the first step. */
export const PORT_GUESTS_CHANGED = 'The number of guests let in changed since you were asked. '
export const PORTS_STOPPED = 'no port is shared now: guests can no longer reach any, and open connections were cut'
export const PORTS_NONE = 'no port is shared. /coroh forward <port> shares one (it asks first).'
/** The Ports section with nothing shared. */
export const PORTS_EMPTY = 'No port is shared. /coroh forward <port> shares one.'
export const PORTS_TITLE = 'Ports'

/** Each reason a share is refused at the second step (the daemon's `reason`), as a fixed sentence. */
const REFUSED: Readonly<Record<string, (port: number) => string>> = {
  open_room: () => 'sharing a port needs a room where you admit every guest',
  too_many: () => 'at most 8 ports can be shared at once',
  not_listening: () => "nothing is listening on that port on this machine's loopback now",
  changed: port => `a different loopback address answers on it than the one you were shown. Run /coroh forward ${port} to be asked again.`,
}

/** `127.0.0.1:3000` or `[::1]:3000`. */
export function hostPort(address: CorohPortView['address'], port: number): string {
  return address === '::1' ? `[::1]:${port}` : `${address ?? '127.0.0.1'}:${port}`
}

/** `port 3000` or `ports 3000, 5173`. */
export function listText(ports: readonly number[]): string {
  return `port${ports.length === 1 ? '' : 's'} ${ports.join(', ')}`
}

/** The join dialog's line while ports are shared: what admitting gives (`undefined` for none). */
export function admitLine(ports: readonly number[] | undefined): string | undefined {
  return ports && ports.length ? `admitting also gives them your ${listText(ports)}` : undefined
}

export function consentText(port: number, address: '127.0.0.1' | '::1', guests: number): string {
  const hp = hostPort(address, port)
  const who = guests === 0 ? 'no one yet' : guests === 1 ? '1 guest let in so far' : `${guests} guests let in so far`
  return (
    `Share port ${port} with guests? ${hp} answers on this machine. Anyone you admit to this room, now or later (${who}), ` +
    `will be able to open connections to ${hp}, and the server there will see them as connections from this machine, until you stop ` +
    'the port or the room ends. Software on their machines can use it too. A server that trusts connections from this machine ' +
    '(admin pages, debug consoles, dev tools without a login) gives them whatever it gives you. What they send reaches that server ' +
    `and its logs, which your Claude may read. Run /coroh forward ${port} again to share it.`
  )
}

export function portOn(port: number, address: CorohPortView['address']): string {
  return (
    `port ${port} is shared: guests you admit can reach ${hostPort(address, port)} until you stop it or the room ends. ` +
    `/coroh forward off ${port}, or Stop in the coroh pane, stops it.`
  )
}

export function tooSoon(port: number): string {
  return (
    `port ${port} was not shared: this /coroh forward came less than a second after the question it answers, too soon to have been read. ` +
    `Run /coroh forward ${port} again to share it.`
  )
}

export function notListening(port: number): string {
  return (
    `port ${port} was not shared: nothing is listening on it on this machine's loopback (127.0.0.1 or ::1). ` +
    `Start the server first, then run /coroh forward ${port}.`
  )
}

/** A share the daemon did not answer, and its list (read again) does not show. */
export function shareUnknown(port: number): string {
  return (
    `the daemon did not answer, so port ${port} may or may not have been shared: the Ports section in the coroh pane shows what is. ` +
    `/coroh forward off ${port} stops it if it was.`
  )
}

export function alreadyShared(port: number, address: CorohPortView['address'] | undefined): string {
  const where = address ? ` (guests reach ${hostPort(address, port)})` : ''
  return `port ${port} is already shared${where}. /coroh forward off ${port}, or Stop in the coroh pane, stops it.`
}

export function portStopped(port: number): string {
  return `port ${port} is not shared now: guests can no longer reach it, and its open connections were cut`
}

/** A byte count as the pane draws it. */
export function bytesText(n: number): string {
  if (n < 1024) return `${n} B`
  const units = ['KiB', 'MiB', 'GiB', 'TiB']
  let v = n / 1024
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v.toFixed(1)} ${units[i]}`
}

/** A port's line in the Ports section: host-owned values only. */
export function portLine(p: CorohPortView): string {
  const parts = [p.address ? `${p.port} at ${hostPort(p.address, p.port)}` : `${p.port}`]
  if (p.listening === true) parts.push('listening')
  else if (p.listening === false) parts.push('nothing is listening')
  parts.push(`${p.open} open`, `${bytesText(p.bytesIn)} from guests`, `${bytesText(p.bytesOut)} to guests`)
  return parts.join(' · ')
}

/** An activity line: `who` is the guest's name when the pane knows it. */
export function portActivityText(a: CorohPortActivity, who: string): string {
  return `${who} opened port ${a.port}`
}

// ---- The view of the daemon's values ---------------------------------------------------------

/** A port number as the daemon gives it: 1 to 65535, else undefined. */
const portNumber = (v: unknown): number | undefined => (typeof v === 'number' && Number.isInteger(v) && v >= 1 && v <= 65535 ? v : undefined)
const address = (v: unknown): CorohPortView['address'] => (v === '127.0.0.1' || v === '::1' ? v : null)

/** A list of port numbers, cleaned: whole numbers 1 to 65535, each once, ascending, at most 16. */
export function portList(v: unknown): number[] | undefined {
  if (!Array.isArray(v)) return undefined
  const got = new Set<number>()
  for (const x of v) {
    const p = portNumber(x)
    if (p !== undefined) got.add(p)
  }
  return [...got].sort((a, b) => a - b).slice(0, 16)
}

function portView(v: any): CorohPortView | undefined {
  const port = portNumber(v?.port)
  if (port === undefined) return undefined
  return {
    port,
    address: address(v.address),
    listening: v.listening === true ? true : v.listening === false ? false : null,
    open: count(v.open) ?? 0,
    bytesIn: count(v.bytes_in) ?? 0,
    bytesOut: count(v.bytes_out) ?? 0,
  }
}

/** `ports` of a host's /v1/state as the pane keeps it; `kept`'s activity is carried over. */
export function portsFromState(v: unknown, kept?: CorohPortsView): CorohPortsView | undefined {
  if (!Array.isArray(v)) return undefined
  const seen = new Set<number>()
  const list = v
    .map(portView)
    .filter((p): p is CorohPortView => !!p && !seen.has(p.port) && (seen.add(p.port), true))
    .sort((a, b) => a.port - b.port)
    .slice(0, 16)
  return { list, activity: kept?.activity ?? [] }
}

/**
 * The view with no Ports section (a host's, or a guest's with its
 * `canOpenPorts`) and no ports exposure line (every end path).
 */
export function portsOff(v: CorohRoomView): CorohRoomView {
  const { ports: _ports, guestPorts: _guestPorts, canOpenPorts: _canOpenPorts, ...rest } = v
  return { ...rest, exposure: v.exposure.filter(x => x.code !== 'ports') }
}

/**
 * A host feed `ports` event (the list now) applied to the view: ports no
 * longer listed go, new ones come in with no counts yet (the state read that
 * follows fills them), and the exposure line goes with the last port.
 */
export function applyPortsEvent(list: readonly number[]): (v: CorohRoomView) => CorohRoomView {
  return v => {
    if (v.role !== 'host') return v
    const held = v.ports?.list ?? []
    const next = list.map(port => held.find(p => p.port === port) ?? { port, address: null, listening: null, open: 0, bytesIn: 0, bytesOut: 0 })
    return {
      ...v,
      ports: { list: next, activity: v.ports?.activity ?? [] },
      exposure: list.length ? v.exposure : v.exposure.filter(x => x.code !== 'ports'),
    }
  }
}

/** A host feed activity notice `port_open`, or undefined for any other notice. */
export function portActivityOf(e: any, ts: number): CorohPortActivity | undefined {
  if (e?.activity !== 'port_open') return undefined
  const port = portNumber(e.port)
  if (port === undefined) return undefined
  const identity = typeof e.identity === 'string' && /^[0-9a-f]{64}$/.test(e.identity) ? e.identity : ''
  return { port, identity, ts }
}

export function addPortActivity(a: CorohPortActivity): (v: CorohRoomView) => CorohRoomView {
  return v =>
    v.role === 'host'
      ? { ...v, ports: { list: v.ports?.list ?? [], activity: [...(v.ports?.activity ?? []), a].slice(-PORT_ACTIVITY_KEEP) } }
      : v
}

/** The ports in the view now. */
function listed(v: CorohRoomView | null | undefined): number[] {
  return v?.ports?.list.map(p => p.port) ?? []
}

/** Whether `list` differs from the ports in the view: a change to the list ends a pending first step. */
export function portsChanged(v: CorohRoomView | null | undefined, list: readonly number[]): boolean {
  const now = listed(v)
  return now.length !== list.length || now.some((p, i) => p !== list[i])
}

function hostConn() {
  return S.mode === 'host' ? S.conn : undefined
}

/**
 * The view's ports and the `ports` exposure line read again from /v1/state
 * (the address each port keeps to, its counts). Quiet on a failure.
 */
export async function refreshPorts($: $T): Promise<void> {
  const conn = hostConn()
  if (!conn) return
  const st = await readState($, conn)
  if (st?.role !== 'host') return
  const x = Array.isArray(st.exposure) ? st.exposure.find((e: any) => e?.code === 'ports') : undefined
  const line = x && typeof x.text === 'string' ? { code: 'ports', text: x.text.slice(0, 300), ts: typeof x.ts === 'number' ? x.ts : 0 } : undefined
  await setRoom($, v => {
    if (!v || v.role !== 'host' || !hostConn()) return v
    const ports = portsFromState(st.ports, v.ports)
    if (!ports) return v
    const exposure = v.exposure.filter(e => e.code !== 'ports')
    return { ...v, ports, exposure: line ? [...exposure, line] : exposure }
  })
}

// ---- The command ------------------------------------------------------------------------------

/** A port number as typed: digits only, 1 to 65535; else undefined. */
function typedPort(word: string): number | undefined {
  if (!/^[0-9]{1,5}$/.test(word)) return undefined
  return portNumber(Number(word))
}

/** What GET /v1/forward/preview answered, checked. */
type Preview = { port: number; listening: boolean; address?: '127.0.0.1' | '::1'; shared: boolean; guests: number }

/**
 * What a consent showed of the preview: a second step whose preview differs
 * asks again. The guest count is part of it, since the consent names it.
 */
function seen(p: Preview): string {
  return JSON.stringify([p.port, p.listening, p.address ?? null, p.guests])
}

type Got<T> = { ok: T } | { answer: string }

async function preview($: $T, port: number): Promise<Got<Preview>> {
  const conn = hostConn()
  if (!conn) return { answer: 'not sharing' }
  try {
    const r = await call($, conn, 'GET', `/v1/forward/preview?port=${port}`, undefined, 10_000)
    if (!r.ok) return { answer: errorCode(r) === 'bad_port' ? PORT_BELOW : `port ${port} was not shared (${errorCode(r)})` }
    const a = address(r.json?.address)
    const listening = r.json?.listening === true && a !== null
    return {
      ok: { port, listening, ...(listening && a ? { address: a } : {}), shared: r.json?.shared === true, guests: count(r.json?.guests) ?? 0 },
    }
  } catch {
    return { answer: `port ${port} was not shared (the daemon did not answer)` }
  }
}

/** POST /v1/forward: the second step. */
async function share($: $T, port: number, at: '127.0.0.1' | '::1'): Promise<string> {
  const conn = hostConn()
  if (!conn) return 'not sharing'
  if (!S.grantKey) return NO_PORT_KEY
  let r
  try {
    r = await call($, conn, 'POST', '/v1/forward', { port, address: at, grant_key: S.grantKey }, 10_000)
  } catch {
    // The daemon may have shared it before the answer was lost: say what its list shows.
    await refreshPorts($).catch(() => undefined)
    const kept = (await getRoom($).catch(() => null))?.ports?.list.find(x => x.port === port)
    return kept ? portOn(port, kept.address ?? at) : shareUnknown(port)
  }
  if (r.ok) {
    await refreshPorts($).catch(() => undefined)
    return portOn(port, at)
  }
  const code = errorCode(r)
  if (code === 'grant_key') return NO_PORT_KEY
  if (code === 'bad_port') return PORT_BELOW
  if (code === 'port_unavailable') {
    const reason = typeof r.json?.error?.reason === 'string' ? REFUSED[r.json.error.reason] : undefined
    return `port ${port} was not shared: ${reason ? reason(port) : "it can't be shared here"}`
  }
  return `port ${port} was not shared (${code})`
}

/**
 * `/coroh forward <port>` from the person (register.tsx has checked the
 * origin): the first run answers the consent and sets the pending step for
 * this room and port; the next, in the same room, for the same port, shares
 * it at the address that consent named.
 */
async function gesture($: $T, port: number): Promise<string> {
  const pending = S.pendingPort
  S.pendingPort = undefined
  if (!hostConn()) return 'not sharing'
  if (port < PORT_MIN) return PORT_BELOW
  // No consent for what the second step could not do.
  if (!S.grantKey) return NO_PORT_KEY
  const now = listed(await getRoom($))
  if (!now.includes(port) && now.length >= PORTS_MAX) return PORTS_TOO_MANY
  const at = await $.clock.now()
  const step = pending && pending.room === roomKey() && pending.port === port ? age(pending.at, at) : 'stale'
  if (pending && step === 'soon') {
    S.pendingPort = { ...pending, at }
    return tooSoon(port)
  }
  const got = await preview($, port)
  if ('answer' in got) return got.answer
  const p = got.ok
  if (p.shared) {
    await refreshPorts($).catch(() => undefined)
    return alreadyShared(port, (await getRoom($))?.ports?.list.find(x => x.port === port)?.address)
  }
  if (!p.listening || !p.address) return notListening(port)
  let lead = ''
  if (pending && step === 'ok') {
    if (seen(p) === pending.seen) return share($, port, p.address)
    lead = seen({ ...p, guests: pending.guests }) === pending.seen ? PORT_GUESTS_CHANGED : PORT_CHANGED
  }
  S.pendingPort = { room: roomKey(), port, at, seen: seen(p), guests: p.guests }
  return lead + consentText(port, p.address, p.guests)
}

/** `/coroh forward off [<port>]`, from any origin: one port, or every port. */
async function stopCommand($: $T, word: string | undefined): Promise<string> {
  const port = word === undefined ? undefined : typedPort(word)
  if (word !== undefined && port === undefined) return PORTS_USAGE
  const conn = hostConn()
  if (!conn) return 'not sharing'
  try {
    const r = await call($, conn, 'POST', '/v1/forward/stop', port === undefined ? {} : { port }, 10_000)
    if (!r.ok) return `no port was stopped (${errorCode(r)})`
  } catch {
    return 'no port was stopped (the daemon did not answer)'
  }
  await refreshPorts($).catch(() => undefined)
  return port === undefined ? PORTS_STOPPED : portStopped(port)
}

/** Bare `/coroh forward`: the ports shared now, with the address each keeps to. */
async function listCommand($: $T): Promise<string> {
  if (!hostConn()) return 'not sharing'
  await refreshPorts($).catch(() => undefined)
  const list = (await getRoom($))?.ports?.list ?? []
  if (list.length === 0) return PORTS_NONE
  return `ports shared: ${list.map(p => hostPort(p.address, p.port)).join(', ')}. /coroh forward off <port> stops one.`
}

/**
 * `/coroh forward` and its forms. Only `<port>` (one word, digits) can be a
 * step of the gesture; every other form, any extra word included, ends a
 * pending first step.
 */
export function forwardCommand($: $T, words: readonly string[]): Promise<string> | string {
  if (words.length === 1) {
    const port = typedPort(words[0]!)
    if (port !== undefined) return gesture($, port)
  }
  S.pendingPort = undefined
  if (words.length === 0) return listCommand($)
  if (words[0] === 'off' && words.length <= 2) return stopCommand($, words[1])
  return PORTS_USAGE
}

/** A port's Stop in the pane: one press, the token is enough. */
export async function portStopPress($: $T, port: number): Promise<void> {
  await cancelPending($)
  // A change to the list ends a pending first step.
  S.pendingPort = undefined
  const conn = hostConn()
  if (!conn) return
  const note = (notice: string) => setRoom($, v => (v ? { ...v, notice } : v))
  try {
    const r = await call($, conn, 'POST', '/v1/forward/stop', { port }, 10_000)
    if (!r.ok) {
      await note(`port ${port} was not stopped (${errorCode(r)})`)
      return
    }
  } catch {
    await note(`port ${port} was not stopped (the daemon did not answer)`)
    return
  }
  await note(`port ${port} is not shared now`)
  await refreshPorts($).catch(() => undefined)
}
