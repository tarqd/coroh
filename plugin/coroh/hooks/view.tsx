// The coroh pane (plan §4 "Pane"). Drawn from $.state and this load's
// module memory only (the ticket is `S.ticket`, never in $.state); a pane is
// never sent to a model, so names and chat text may be shown here (never in
// a command answer). The actions behind its buttons are in host.ts.
//
// Host, top to bottom: the state and binary lines; the identity line (the
// name of this person's own identity the room runs as); the standing exposure
// notices; capture health (rows not sent, and the standing line while
// capture has stopped); the invite (the ticket in full and `Copy invite`);
// waiting requests, each with `Reject`, above the pairing-code Input;
// people, each guest with `Kick`, and `Lock`/`Unlock`; the tool results
// switch; the Code section (`drawCode`: the folder shared, branch and head,
// a two-press switch per level, a refused level's reason with `Check
// again`, the lock sentence, the newest activity lines); the Ports section
// (`drawPorts`: each shared port with the loopback address it keeps to,
// whether something listens, connections and bytes, and a one-press Stop;
// the newest activity lines); the chat lines, each guest's line with `to
// Claude`; the chat Input and `Stop sharing`. While ports are shared, each
// waiting request says what admitting also gives, from that request's own
// list (the daemon's latest). Every Button's key carries the id it acts on
// (`kick:<peer>`, `reject:<peer>`, `fwd:<seq>`, `port-stop:<port>`), never
// a name; `fwd:` is only ever a chat line's `to Claude`.
//
// Guest (`drawGuest`), top to bottom: the state, binary and identity lines; the fixed
// notice of whose session this is, once the host's name is known; by state:
// `asking to join`, the pairing code to read to the host, the join-code
// Input, the host session's status and whether tool results are shared
// (then, while the host shares code, the Code section, `drawGuestCode`: the
// host's checkout, what is shared, the staleness line or how the last fetch
// stands, and the project-settings warning of the last fetch; then the copy
// `/coroh clone` asked for, `drawClone`, at the path this session expects
// only: running, done with its `cd` line and `Copy cd command`
// (`copy-clone-cd`), or failed with its fixed sentence; then, while
// the host offers ports, the Ports section, `drawGuestPorts`: each port with
// an Open naming the local port it will take, `port-open:<port>`, or once
// open its counts, both links (named first, plain second) each with Copy,
// and Close, `port-close:<port>`), or
// the sentence for why the room ended (a denial's chosen by the daemon's
// code; the daemon's fixed detail beside it for `failed` only);
// once `/coroh worktree` moved the session, where it works now (after the
// room ended too: the session stays there), that the person's own shell and
// the Changes panel may not have followed, the `cd` command with `Copy cd
// command`, and how to go back (`/coroh worktree leave`) or remove it;
// people; the timeline (the daemon's rows and the chat, merged by time, a
// row's text drawn up to 40 lines or 4000 characters); the chat Input while
// joined and `Leave`.
//
// The Inputs are the only way chat or a code leaves this mod: text typed
// after `/coroh` reaches the model (DESIGN.md §12), text typed here does
// not. Each sends exactly what was typed to its route.

import type { RenderInput } from 'claude-code'

import { cloneLine, cloneRunningLine, cloneSentence, copyCloneCd, paneClonePath } from './clone'
import { LOCK_NOTE, activityText, codePress, codeRecheck, headPhrase, reasonText } from './code'
import { sendCode } from './guest'
import {
  GUEST_PORTS_NOTE,
  NAMED_LABEL,
  NO_JOIN_KEY,
  PLAIN_LABEL,
  PORTS_REJOIN,
  lastErrorLine,
  namedLink,
  offeredLine,
  openLabel,
  openedLine,
  plainLink,
  portClosePress,
  portCopyPress,
  portOpenPress,
} from './guestports'
import { admit, copyInvite, forward, kick, reject, say, setLock, stop, toolResultsPress } from './host'
import { PORTS_EMPTY, PORTS_TITLE, admitLine, portActivityText, portLine, portStopPress } from './ports'
import { ROW_DRAW_CHARS, S, getChat, getRoom, getRows, getWorkspace, staleText } from './shared'
import type { $T } from './shared'
import { cdCommand, copyCd } from './workspace'
import type {
  CorohChatLine,
  CorohCloneView,
  CorohCodeView,
  CorohGuestCodeView,
  CorohGuestPortView,
  CorohMember,
  CorohPortsView,
  CorohRoomView,
  CorohRowView,
  CorohWorkspace,
} from '../types'

export { admit, say }

/** The standing line while capture has stopped and the room is still open. */
export const CAPTURE_STOPPED =
  'capture has stopped: guests are no longer receiving this conversation. /coroh stop, then /coroh share, opens a new room.'

/** "N rows were not sent to guests", or undefined when every row went. */
export function lostLine(c: { badIds: number; lost: number } | undefined): string | undefined {
  if (!c) return undefined
  const n = c.badIds + c.lost
  if (n <= 0) return undefined
  const bad = c.badIds > 0 ? ` (${c.badIds} with an id that is not a uuid)` : ''
  return `${n} row${n === 1 ? ' was' : 's were'} not sent to guests${bad}`
}

/** Most lines of a row's text the pane draws. */
export const ROW_DRAW_LINES = 40
export const MORE = '… (more: ask your Claude to search the session)'

/** Why a guest's room ended, as the pane says it (a fixed sentence per reason). */
export const ENDED_SENTENCES: Readonly<Record<string, string>> = {
  denied: 'The host did not let you in.',
  kicked: 'The host removed you from the room.',
  host_closed: 'The host closed the room.',
  left: 'You left the room.',
  failed: 'The connection to the room failed.',
  lease: 'The room closed: this session stopped answering the coroh daemon.',
  claude_exited: 'The room closed: Claude Code exited.',
  signal: 'The room closed: the coroh daemon was stopped.',
}
export const ENDED_OTHER = 'The room ended.'

/** Why the host did not let a guest in, by the guest daemon's code (`ended.code`). */
export const DENIED_SENTENCES: Readonly<Record<string, string>> = {
  same_identity:
    'The host did not let you in: this room is hosted by the same coroh identity you joined with. ' +
    'Join as another identity: /coroh join <ticket> --as <name> (in a terminal, coroh id new <name> makes one).',
  wrong_code: 'The host did not let you in: the join code was not accepted. Ask the host for the current code, then join again.',
  locked: 'The host did not let you in: the room is locked. Ask the host to unlock it, then join again.',
  kicked: 'The host did not let you in: you were removed from this room earlier and cannot come back to it.',
  proto_mismatch: 'The host did not let you in: it runs another version of the coroh protocol. Both sides need the same coroh version.',
  rate_limited: 'The host did not let you in: too many join attempts right now. Wait a minute, then join again.',
  request_timeout: 'The host did not let you in in time. Ask them to be ready, then join again.',
  requests_full: 'The host has too many join requests waiting. Join again in a moment.',
  rejected: 'The host turned down your request to join.',
  no_bots: 'The host did not let you in: this identity is a bot, and bots cannot join a shared Claude session.',
  identity_proof: 'The host did not let you in: it could not verify your coroh identity.',
  other: 'The host did not let you in.',
}

/** The proto sentence with both numbers (integers the daemon parsed and range-checked). */
export function protoSentence(host: number, own: number): string {
  return `The host did not let you in: it runs another version of the coroh protocol (host ${host}, this side ${own}). Both sides need the same coroh version.`
}

/** The pane's sentence for why a guest's room ended. */
export function endedSentence(ended: CorohRoomView['ended']): string {
  const own = (table: Readonly<Record<string, string>>, k: string | undefined) => (k !== undefined && Object.hasOwn(table, k) ? table[k] : undefined)
  if (!ended) return ENDED_OTHER
  if (ended.reason === 'denied') {
    if (ended.code === 'proto_mismatch' && ended.hostProto !== undefined && ended.ownProto !== undefined) {
      return protoSentence(ended.hostProto, ended.ownProto)
    }
    return own(DENIED_SENTENCES, ended.code) ?? DENIED_SENTENCES.other ?? ENDED_OTHER
  }
  return own(ENDED_SENTENCES, ended.reason) ?? ENDED_OTHER
}

/** The fixed notice of whose session a guest watches. */
export function watching(host: string): string {
  return `You are watching ${host}'s Claude Code session. Chat goes to people, not to Claude. Only ${host} can send to their Claude.`
}

/** A row's text as drawn: at most ROW_DRAW_LINES lines and ROW_DRAW_CHARS characters. */
export function clip(text: string): { text: string; more: boolean } {
  let out = text
  let more = false
  const cps = Array.from(out)
  if (cps.length > ROW_DRAW_CHARS) {
    out = cps.slice(0, ROW_DRAW_CHARS).join('')
    more = true
  }
  const lines = out.split('\n')
  if (lines.length > ROW_DRAW_LINES) {
    out = lines.slice(0, ROW_DRAW_LINES).join('\n')
    more = true
  }
  return { text: out, more }
}

export async function drawPane($: $T, e: RenderInput<'Pane'>) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const view = await getRoom($)
  const lines = await getChat($)
  if (!view) {
    return (
      <Box flexDirection="column">
        <Text dimColor>Not sharing. /coroh share opens a room; /coroh join {'<ticket>'} joins one.</Text>
      </Box>
    )
  }
  if (view.role === 'guest') {
    // The copy's path, only if it is the one this session expects (clone.ts).
    const clone = view.state === 'joined' ? view.guestCode?.clone : undefined
    const clonePath = clone ? await paneClonePath($, clone).catch(() => undefined) : undefined
    return drawGuest($, e, view, lines, await getRows($), await getWorkspace($).catch(() => null), clone && clonePath ? { clone, path: clonePath } : undefined)
  }
  const live = view.state !== 'ended'
  const host = view.role === 'host'
  const hosting = host && view.state === 'hosting'
  const status = [view.role, view.state, view.locked ? 'locked' : undefined].filter(Boolean).join(' · ')
  const lost = host ? lostLine(view.capture) : undefined
  const ticket = hosting ? S.ticket : undefined
  const guests = view.members.filter(m => m.role === 'guest')
  return (
    <Box flexDirection="column">
      <Text bold>coroh · {status}</Text>
      <Text dimColor>binary {view.bin}</Text>
      {view.identity ? <Text dimColor>identity {view.identity}</Text> : null}
      {view.exposure.map(x => (
        <Text color="warning">! {x.text}</Text>
      ))}
      {lost ? <Text color="warning">{lost}</Text> : null}
      {hosting && view.capture?.stopped ? <Text color="error">{CAPTURE_STOPPED}</Text> : null}
      {view.notice ? <Text dimColor>{view.notice}</Text> : null}
      {ticket ? (
        <Box flexDirection="column">
          <Text>Invite (people ask with this ticket; you let each one in)</Text>
          <Text>{ticket}</Text>
          <Button key="copy" label="Copy invite" onPress={press => copyInvite($, press.surface)} />
        </Box>
      ) : null}
      {hosting ? (
        <Box flexDirection="column">
          {view.requests.length === 0 ? (
            <Text dimColor>No one is waiting.</Text>
          ) : (
            view.requests.map(r => {
              const gives = admitLine(r.ports)
              return (
                <Box flexDirection="column">
                  <Box flexDirection="row">
                    <Text>
                      waiting: {r.name} ({r.kind}, {r.known ? 'known' : 'unknown'})
                    </Text>
                    <Text> </Text>
                    <Button key={`reject:${r.peer}`} label="Reject" onPress={() => reject($, r.peer)} />
                  </Box>
                  {gives ? <Text color="warning">{gives}</Text> : null}
                </Box>
              )
            })
          )}
          <Input
            key="admit"
            label="pairing code"
            placeholder="the code they read to you"
            submitLabel="let in"
            onSubmit={value => admit($, value)}
          />
          {guests.length === 0 ? <Text dimColor>No guests yet.</Text> : null}
          {guests.map(m => (
            <Box flexDirection="row">
              <Text>
                guest: {m.name} ({m.kind})
              </Text>
              <Text> </Text>
              <Button key={`kick:${m.peer}`} label="Kick" onPress={() => kick($, m.peer)} />
            </Box>
          ))}
          <Box flexDirection="row">
            <Text>{view.locked ? 'Locked: no one new can ask to join.' : 'Unlocked: anyone with the ticket can ask.'}</Text>
            <Text> </Text>
            <Button key="lock" label={view.locked ? 'Unlock' : 'Lock'} onPress={() => setLock($, !view.locked)} />
          </Box>
          <Box flexDirection="row">
            <Text>{view.session.tool_results ? 'Tool results: shared' : 'Tool results: not shared'}</Text>
            <Text> </Text>
            <Button
              key="tool-results"
              label={view.session.tool_results ? 'Stop sharing tool results' : 'Share tool results'}
              onPress={() => toolResultsPress($)}
            />
          </Box>
          {view.code ? drawCode($, e, view.code, view.members) : null}
          {view.ports ? drawPorts($, e, view.ports, view.members) : null}
        </Box>
      ) : null}
      <Box flexDirection="column" overflowY="scroll">
        {lines.map(l =>
          l.kind === 'system' ? (
            <Text dimColor>· {l.text}</Text>
          ) : hosting && l.from && l.from !== view.me ? (
            <Box flexDirection="row">
              <Text>
                {l.who}: {l.text}
                {l.verified ? '' : ' (unverified)'}
              </Text>
              <Text> </Text>
              <Button key={`fwd:${l.seq}`} label="to Claude" onPress={() => forward($, l.seq)} />
            </Box>
          ) : (
            <Text>
              {l.who}: {l.text}
              {l.verified ? '' : ' (unverified)'}
            </Text>
          ),
        )}
      </Box>
      {live ? <Input key="say" label="chat" placeholder="to people, not to Claude" submitLabel="send" onSubmit={value => say($, value)} /> : null}
      {hosting ? <Button key="stop" label="Stop sharing" onPress={() => stop($).then(() => undefined)} /> : null}
    </Box>
  )
}

/** Lines of the Code section, for tests and the pane alike. */
export const CODE_TITLE = 'Code'
export const COMMITS_ON = 'Commits: shared'
export const COMMITS_OFF = 'Commits: not shared'
export const UNCOMMITTED_ON = 'Uncommitted changes: shared'
export const UNCOMMITTED_OFF = 'Uncommitted changes: not shared'

/**
 * The host's Code section. The folder is drawn here only (never in a model
 * request). A guest's name in an activity line is looked up by identity
 * among the members now; one no longer in the room is "a guest".
 */
function drawCode($: $T, e: RenderInput<'Pane'>, code: CorohCodeView, members: readonly CorohMember[]) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (!code.available) {
    return (
      <Box flexDirection="column">
        <Text bold>{CODE_TITLE}</Text>
        <Text dimColor>Code sharing is not available: {reasonText(code.reason)}.</Text>
      </Box>
    )
  }
  const { commits, uncommitted } = code.grant
  const refused = !uncommitted && code.uncommittedReason ? code.uncommittedReason : undefined
  const who = (identity: string) => members.find(m => m.role === 'guest' && identity && m.identity === identity)?.name || 'a guest'
  return (
    <Box flexDirection="column">
      <Text bold>{CODE_TITLE}</Text>
      <Text>Folder: {code.root ?? ''}</Text>
      <Text dimColor>Checkout: {headPhrase(code.head, code.branch)}</Text>
      <Box flexDirection="row">
        <Text>{commits ? COMMITS_ON : COMMITS_OFF}</Text>
        <Text> </Text>
        <Button key="code-commits" label={commits ? 'Stop sharing commits' : 'Share commits'} onPress={() => codePress($, 'commits')} />
      </Box>
      {refused ? (
        <Box flexDirection="row">
          <Text>
            {UNCOMMITTED_OFF}: {reasonText(refused)}
          </Text>
          <Text> </Text>
          <Button key="code-recheck" label="Check again" onPress={() => codeRecheck($)} />
        </Box>
      ) : (
        <Box flexDirection="row">
          <Text>{uncommitted ? UNCOMMITTED_ON : UNCOMMITTED_OFF}</Text>
          <Text> </Text>
          <Button
            key="code-uncommitted"
            label={uncommitted ? 'Stop sharing uncommitted changes' : 'Share uncommitted changes'}
            onPress={() => codePress($, 'uncommitted')}
          />
        </Box>
      )}
      <Text dimColor>{LOCK_NOTE}</Text>
      {code.activity.map(a => (
        <Text dimColor>· {activityText(a, who(a.identity))}</Text>
      ))}
    </Box>
  )
}

/**
 * The host's Ports section: host-owned values only (ports.ts `portLine`).
 * Ports are added by command only (`/coroh forward <port>`); each has a
 * one-press Stop. A guest's name in an activity line is looked up by
 * identity among the members now; one no longer in the room is "a guest".
 */
function drawPorts($: $T, e: RenderInput<'Pane'>, ports: CorohPortsView, members: readonly CorohMember[]) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const who = (identity: string) => members.find(m => m.role === 'guest' && identity && m.identity === identity)?.name || 'a guest'
  return (
    <Box flexDirection="column">
      <Text bold>{PORTS_TITLE}</Text>
      {ports.list.length === 0 ? <Text dimColor>{PORTS_EMPTY}</Text> : null}
      {ports.list.map(p => (
        <Box flexDirection="row">
          <Text>{portLine(p)}</Text>
          <Text> </Text>
          <Button key={`port-stop:${p.port}`} label="Stop" onPress={() => portStopPress($, p.port)} />
        </Box>
      ))}
      {ports.activity.map(a => (
        <Text dimColor>· {portActivityText(a, who(a.identity))}</Text>
      ))}
    </Box>
  )
}

/** The guest's Code section lines, for tests and the pane alike. */
export const GUEST_COMMITS_ON = 'Commits: shared by the host'
export const GUEST_UNCOMMITTED_ON = 'Uncommitted changes: shared by the host'
export const NOT_FETCHED = 'Not fetched yet.'
export const FETCHED_CURRENT = "You fetched the host's current HEAD."
export const FETCH_RUNNING = 'A fetch from the host is running.'
export const DIFFERENT_REPO = "This folder is a different repository from the host's, so its commits can't be fetched here."
/** The fixed project-settings warning (the daemon's frame says the same). */
export const SETTINGS_WARNING =
  'These commits change project settings or instructions. They take effect in your session only if you merge or check them out:'
/** The warning that stays when the last fetch's summary did not check every new commit. */
export const SETTINGS_UNCHECKED =
  'Not every new commit was checked for project settings. Look at .claude/, .mcp.json, CLAUDE.md, CLAUDE.local.md, AGENTS.md, .gitmodules, ' +
  '.gitattributes and .env files with git before you merge or check them out.'
/** Why this session's repository can't take a fetch, by the daemon's `repo` code. */
export const REPO_REASONS: Readonly<Record<string, string>> = {
  none: "this session's folder is not in a git repository",
  no_repo: "this session's folder is not in a git repository",
  bare: 'the repository has no working tree',
  sha256: 'the repository uses SHA-256 object ids',
  shallow: 'this clone is shallow',
  partial: 'this clone is a partial clone',
}

/** "BRANCH at SHORTID" with no "no commits yet" while the HEAD is unknown. */
function guestHead(gc: CorohGuestCodeView): string {
  return gc.hostHead ? headPhrase(gc.hostHead, gc.hostBranch) : 'not known yet'
}

/**
 * A guest's Code section. The host's branch and the settings paths are host
 * text the daemon cleaned: drawn here only (a pane is never sent to a model).
 */
function drawGuestCode($: $T, e: RenderInput<'Pane'>, gc: CorohGuestCodeView) {
  const { Box, Text } = $.ui.resolve(e)
  const { commits, uncommitted } = gc.grant
  let fetchLine: string | undefined
  if (commits) {
    const stale = staleText(gc)
    if (gc.repo !== 'ok') fetchLine = `Fetching needs a full git repository here: ${REPO_REASONS[gc.repo] ?? REPO_REASONS.none}.`
    else if (gc.job === 'running') fetchLine = FETCH_RUNNING
    else if (gc.sameRepo === false) fetchLine = DIFFERENT_REPO
    else if (stale) fetchLine = stale
    else if (gc.fetchedHead) fetchLine = FETCHED_CURRENT
    else fetchLine = NOT_FETCHED
  }
  const more = gc.settings ? gc.settings.total - gc.settings.paths.length : 0
  return (
    <Box flexDirection="column">
      <Text bold>{CODE_TITLE}</Text>
      {commits ? <Text dimColor>Host's checkout: {guestHead(gc)}</Text> : null}
      <Text>{commits ? GUEST_COMMITS_ON : COMMITS_OFF}</Text>
      <Text>{uncommitted ? GUEST_UNCOMMITTED_ON : UNCOMMITTED_OFF}</Text>
      {fetchLine ? <Text dimColor>{fetchLine}</Text> : null}
      {gc.settings && gc.settings.total > 0 ? (
        <Box flexDirection="column">
          <Text color="warning">{SETTINGS_WARNING}</Text>
          {gc.settings.paths.map(p => (
            <Text color="warning">  {p}</Text>
          ))}
          {more > 0 ? <Text color="warning">  and {more} more</Text> : null}
        </Box>
      ) : null}
      {gc.settings?.incomplete ? <Text color="warning">{SETTINGS_UNCHECKED}</Text> : null}
    </Box>
  )
}

/**
 * A guest's Ports section: fixed sentences, port numbers, local numbers,
 * counts and `<host8>` only (guestports.ts); the links are rebuilt from them.
 * Open is offered only while this load holds the join key and the daemon has
 * not said this join can't open one; otherwise one fixed line says why.
 */
function drawGuestPorts($: $T, e: RenderInput<'Pane'>, ports: readonly CorohGuestPortView[], canOpen: boolean | undefined) {
  const { Box, Text, Button } = $.ui.resolve(e)
  const blocked = canOpen === false ? PORTS_REJOIN : !S.joinKey ? NO_JOIN_KEY : undefined
  const offered = ports.some(p => !p.opened)
  return (
    <Box flexDirection="column">
      <Text bold>{PORTS_TITLE}</Text>
      <Text dimColor>{GUEST_PORTS_NOTE}</Text>
      {blocked && offered ? <Text color="warning">{blocked}</Text> : null}
      {ports.map(p => {
        const named = namedLink(p)
        const plain = plainLink(p)
        const failed = lastErrorLine(p)
        return p.opened ? (
          <Box flexDirection="column">
            <Box flexDirection="row">
              <Text>{openedLine(p)}</Text>
              <Text> </Text>
              <Button key={`port-close:${p.port}`} label="Close" onPress={() => portClosePress($, p.port)} />
            </Box>
            {named ? (
              <Box flexDirection="row">
                <Text>
                  {named} {NAMED_LABEL}
                </Text>
                <Text> </Text>
                <Button key={`port-copy-named:${p.port}`} label="Copy" onPress={press => portCopyPress($, p.port, 'named', press.surface)} />
              </Box>
            ) : null}
            {plain ? (
              <Box flexDirection="row">
                <Text>
                  {plain} {PLAIN_LABEL}
                </Text>
                <Text> </Text>
                <Button key={`port-copy-plain:${p.port}`} label="Copy" onPress={press => portCopyPress($, p.port, 'plain', press.surface)} />
              </Box>
            ) : null}
            {failed ? <Text dimColor>{failed}</Text> : null}
          </Box>
        ) : (
          <Box flexDirection="column">
            <Box flexDirection="row">
              <Text>{offeredLine(p)}</Text>
              {blocked ? null : <Text> </Text>}
              {blocked ? null : (
                <Button key={`port-open:${p.port}`} label={openLabel(p.local)} onPress={() => portOpenPress($, p.port, p.local)} />
              )}
            </Box>
            {failed ? <Text dimColor>{failed}</Text> : null}
          </Box>
        )
      })}
    </Box>
  )
}

/** The guest's worktree lines (plan §6.3), for tests and the pane alike. */
export function worktreeLine(m: NonNullable<CorohWorkspace['moved']>): string {
  return `This session works in ${m.path} on branch ${m.branch}.`
}
export const SHELL_NOTE = 'Your own shell (! commands) and the Changes panel may still be in the old folder:'
/** After the room ended: the move stands (plan §6.4). */
export const STAYS_AFTER_END = "The room ended; this session stays in coroh's worktree, which is yours."
/** How to go back, and how to remove it. */
export function leaveHint(m: NonNullable<CorohWorkspace['moved']>): string {
  return `/coroh worktree leave goes back to ${m.from} and keeps the worktree; /coroh worktree discard removes it and its branch.`
}

/** Where `/coroh worktree` moved the session: the guest's own folder and branch, the `cd` line, and how to go back. */
function drawWorktree($: $T, e: RenderInput<'Pane'>, moved: NonNullable<CorohWorkspace['moved']>, ended: boolean) {
  const { Box, Text, Button } = $.ui.resolve(e)
  return (
    <Box flexDirection="column">
      {ended ? <Text color="warning">{STAYS_AFTER_END}</Text> : null}
      <Text>{worktreeLine(moved)}</Text>
      <Text dimColor>{SHELL_NOTE}</Text>
      <Box flexDirection="row">
        <Text>{cdCommand(moved.path)}</Text>
        <Text> </Text>
        <Button key="copy-cd" label="Copy cd command" onPress={press => copyCd($, press.surface)} />
      </Box>
      <Text dimColor>{leaveHint(moved)}</Text>
    </Box>
  )
}

/**
 * The copy `/coroh clone` asked for (clone.ts), at the path this session
 * expects (checked by the caller): running, done with its `cd` line and
 * `Copy cd command`, or failed with its code's sentence (until the next copy
 * starts or the room ends). The guest's own path and fixed sentences only.
 */
function drawClone($: $T, e: RenderInput<'Pane'>, c: { clone: CorohCloneView; path: string }) {
  const { Box, Text, Button } = $.ui.resolve(e)
  if (c.clone.state === 'running') return <Text dimColor>{cloneRunningLine(c.path)}</Text>
  if (c.clone.state === 'failed') return <Text color="warning">{cloneSentence(c.clone.code)}</Text>
  return (
    <Box flexDirection="column">
      <Text>{cloneLine(c.path)}</Text>
      <Box flexDirection="row">
        <Text>{cdCommand(c.path)}</Text>
        <Text> </Text>
        <Button key="copy-clone-cd" label="Copy cd command" onPress={press => copyCloneCd($, press.surface)} />
      </Box>
    </Box>
  )
}

/** A guest's pane (plan §4 "Guest pane"). */
function drawGuest(
  $: $T,
  e: RenderInput<'Pane'>,
  view: CorohRoomView,
  lines: readonly CorohChatLine[],
  rows: readonly CorohRowView[],
  ws: CorohWorkspace | null,
  clone: { clone: CorohCloneView; path: string } | undefined,
) {
  const { Box, Text, Input, Button } = $.ui.resolve(e)
  const status = ['guest', view.state].join(' · ')
  const host = view.hostName
  const joined = view.state === 'joined'
  const live = view.state !== 'ended'
  const ended = view.state === 'ended' ? view.ended : undefined
  // Rows and chat merged by time (a row before a chat line of the same ms).
  const items: { ts: number; order: number; row?: CorohRowView; line?: CorohChatLine }[] = [
    ...rows.map((row, i) => ({ ts: row.ts, order: i, row })),
    ...lines.map((line, i) => ({ ts: line.ts, order: rows.length + i, line })),
  ].sort((a, b) => a.ts - b.ts || a.order - b.order)
  const drawRow = (r: CorohRowView) => {
    const { text, more } = clip(r.text)
    const cut = r.truncated ? ' (cut before it was sent)' : ''
    const tail = more ? `\n${MORE}` : ''
    switch (r.kind) {
      case 'prompt':
        return (
          <Text>
            {host ?? 'host'}: {text}
            {cut}
            {tail}
          </Text>
        )
      case 'reply':
        return (
          <Text>
            Claude: {text}
            {cut}
            {tail}
          </Text>
        )
      case 'tool':
        return (
          <Text>
            tool {r.name ?? ''}: {text}
            {cut}
            {tail}
          </Text>
        )
      default:
        return (
          <Text dimColor>
            {'  '}result of {r.name ?? 'a tool'}
            {r.isError ? ' (error)' : ''}: {text}
            {cut}
            {tail}
          </Text>
        )
    }
  }
  return (
    <Box flexDirection="column">
      <Text bold>coroh · {status}</Text>
      <Text dimColor>binary {view.bin}</Text>
      {view.identity ? <Text dimColor>identity {view.identity}</Text> : null}
      {host ? <Text>{watching(host)}</Text> : null}
      {view.notice ? <Text dimColor>{view.notice}</Text> : null}
      {view.state === 'connecting' ? <Text>asking to join</Text> : null}
      {view.state === 'pending' && view.join ? (
        <Text bold>
          pairing code {view.join.code}: read this code to the host
        </Text>
      ) : null}
      {view.state === 'need_code' ? (
        <Input key="code" label="join code" placeholder="the code the host gave you" submitLabel="send" onSubmit={value => sendCode($, value)} />
      ) : null}
      {joined ? (
        <Text>
          {host ?? 'The host'}'s session: {view.session.status} · tool results {view.session.tool_results ? 'shared' : 'not shared'}
        </Text>
      ) : null}
      {joined && view.guestCode && (view.guestCode.grant.commits || view.guestCode.grant.uncommitted)
        ? drawGuestCode($, e, view.guestCode)
        : null}
      {joined && clone ? drawClone($, e, clone) : null}
      {joined && view.guestPorts?.length ? drawGuestPorts($, e, view.guestPorts, view.canOpenPorts) : null}
      {ws?.moved ? drawWorktree($, e, ws.moved, view.state === 'ended') : null}
      {view.state === 'ended' ? (
        <Box flexDirection="column">
          <Text color="warning">{endedSentence(ended)}</Text>
          {ended?.reason === 'failed' && ended.detail ? <Text dimColor>{ended.detail}</Text> : null}
        </Box>
      ) : null}
      {view.members.length ? (
        view.members.map(m => (
          <Text dimColor>
            {m.role}: {m.name}
            {m.peer === view.me ? ' (you)' : ''}
          </Text>
        ))
      ) : host ? (
        <Text dimColor>host: {host}</Text>
      ) : null}
      <Box flexDirection="column" overflowY="scroll">
        {items.map(it =>
          it.row ? (
            drawRow(it.row)
          ) : it.line!.kind === 'system' ? (
            <Text dimColor>· {it.line!.text}</Text>
          ) : (
            <Text>
              {it.line!.who}: {it.line!.text}
              {it.line!.verified ? '' : ' (unverified)'}
            </Text>
          ),
        )}
      </Box>
      {joined ? <Input key="say" label="chat" placeholder="to people, not to Claude" submitLabel="send" onSubmit={value => say($, value)} /> : null}
      {live ? <Button key="leave" label="Leave" onPress={() => stop($).then(() => undefined)} /> : null}
    </Box>
  )
}
