import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { ProbeChat, ProbeEvent } from '../types'

// coroh-probe: throwaway Phase 0 probes for docs/co-clauding-plan.md.
//
//   /probe                 open the pane (probe 1: Input + scrolling list)
//   /probe spawn           start a child that prints a line a second (probe 2a)
//   /probe spawn-stop      end it
//   /probe http            start a Unix-socket server and hold $.http.stream on it (probe 2b)
//   /probe http-stop       end the stream
//   /probe enter [name]    the mod's own EnterWorktree { name }: answered by our vcs.isolate (probe 3)
//   /probe enter-path      make the copy ourselves, then EnterWorktree { path }: answered by vcs.list
//   /probe exit [remove]   ExitWorktree keep|remove (raises vcs.status / vcs.release)
//   /probe where           cwd, root, vcs.detect, session id (probe 4)
//   /probe env             hookEnv, CLAUDE_PLUGIN_DATA, PATH, running a helper (probe 5)
//   /probe log             print where the evidence file is
//
// Every hook and result is logged to the pane, to the debug log, and as JSON
// lines to <CLAUDE_PLUGIN_DATA>/probe-log.jsonl (and $COROH_PROBE_LOG if set).

const PLUGIN = 'coroh-probe'
const PANE = 'coroh-probe'
const COPY_PREFIX = 'coroh-probe'

const events = atom({ plugin: 'coroh-probe', key: 'events' } as const, [], { shape: 'events-1' })
const chat = atom({ plugin: 'coroh-probe', key: 'chat' } as const, [], { shape: 'chat-1' })

// Module memory: lost on reload, which is fine for a probe.
const lines: string[] = []
let dataDir: string | undefined
let logFiles: string[] | undefined
let spawnRunning = false
let stopSpawn = false
let httpAbort: AbortController | undefined

type $T = EngineInterface

async function data($: $T): Promise<string> {
  if (dataDir === undefined) {
    const env = await $.process.hookEnv()
    dataDir = env.CLAUDE_PLUGIN_DATA
  }
  return dataDir ?? '/tmp'
}

async function note($: $T, kind: string, text: string): Promise<void> {
  const t = await $.clock.now()
  const ev: ProbeEvent = { t, kind, text: text.slice(0, 400) }
  lines.push(JSON.stringify(ev))
  try {
    await update($, events, list => [...list, ev].slice(-300))
  } catch {
    // A render or a denied write: the file still has it.
  }
  $.ui.log(`${PLUGIN} ${kind}: ${ev.text}`, { to: 'debug' })
  try {
    if (logFiles === undefined) {
      const extra = await $.env.get('COROH_PROBE_LOG')
      logFiles = [`${await data($)}/probe-log.jsonl`, ...(extra ? [extra] : [])]
    }
    for (const f of logFiles) await $.fs.write(f, `${lines.join('\n')}\n`)
  } catch (err) {
    $.ui.log(`${PLUGIN} log write failed: ${String(err)}`, { to: 'debug' })
  }
}

const j = (v: unknown) => {
  try {
    return JSON.stringify(v)
  } catch {
    return String(v)
  }
}

// ---------------------------------------------------------------------------
// Probe 2a: a child that prints a line a second.
// ---------------------------------------------------------------------------

function startSpawn($: $T): string {
  if (spawnRunning) return 'spawn already running'
  spawnRunning = true
  stopSpawn = false
  void (async () => {
    await note($, 'spawn', 'start')
    try {
      const child = $.process.spawn({ argv: ['/bin/sh', `${$.plugin.root}/scripts/ticker.sh`] })
      for await (const { stream, text } of child) {
        await note($, 'tick', `${stream} ${text.trim()}`)
        if (stopSpawn) break
      }
      await note($, 'spawn', 'loop ended')
    } catch (err) {
      await note($, 'spawn', `error ${String(err)}`)
    } finally {
      spawnRunning = false
    }
  })()
  return 'spawned ticker'
}

// ---------------------------------------------------------------------------
// Probe 2b: $.http.stream over a Unix socket.
// ---------------------------------------------------------------------------

async function socketPath($: $T): Promise<string> {
  const user = (await $.env.get('USER')) ?? 'u'
  return `/tmp/coroh-probe-${user}.sock`
}

async function startHttp($: $T, timeoutMs = 600_000): Promise<string> {
  if (httpAbort) return 'http stream already open'
  const sock = await socketPath($)
  const server = `${$.plugin.root}/scripts/sockserver.mjs`
  // The server is started detached, so it is not a stream of ours.
  const started = await $.process.run(
    ['/bin/sh', '-c', 'nohup node "$0" "$1" >/dev/null 2>&1 & echo $!', server, sock],
    { timeoutMs: 5000 },
  )
  await note($, 'http', `server start exit=${started.exitCode} pid=${started.stdout.trim()} err=${started.stderr.trim()}`)
  let ready = false
  for (let i = 0; i < 20 && !ready; i++) {
    try {
      const r = await $.http.fetch('http://probe/ping', { socketPath: sock, timeoutMs: 1000 })
      ready = r.ok
    } catch {
      await $.clock.sleep(150)
    }
  }
  await note($, 'http', `ping ready=${ready}`)
  if (!ready) return 'socket server never answered'
  const abort = new AbortController()
  httpAbort = abort
  void (async () => {
    const t0 = await $.clock.now()
    try {
      const feed = $.http.stream('http://probe/stream', { socketPath: sock, timeoutMs }, { signal: abort.signal })
      for await (const piece of feed) {
        const text = ('text' in piece ? piece.text : undefined) ?? '(bytes)'
        await note($, 'http', `chunk ${text.trim()}`)
      }
      const res = await feed.result
      await note($, 'http', `stream ended status=${res.status} after ${(await $.clock.now()) - t0}ms`)
    } catch (err) {
      await note($, 'http', `stream error after ${(await $.clock.now()) - t0}ms: ${String(err)}`)
    } finally {
      httpAbort = undefined
    }
  })()
  return `http stream opened on ${sock} (timeoutMs ${timeoutMs})`
}

// ---------------------------------------------------------------------------
// Probe 3: a copy the mod makes, for the session.
// ---------------------------------------------------------------------------

type Copy = { name: string; path: string; from: string; isGit: boolean }

async function copies($: $T): Promise<Copy[]> {
  return ((await $.store.get('copies')) as Copy[] | undefined) ?? []
}

async function makeCopy($: $T, name: string, from: string): Promise<{ path: string; revision?: string } | { deny: string }> {
  const path = `${await data($)}/copies/${name}`
  const known = (await copies($)).find(c => c.name === name)
  if (known && (await $.fs.exists(known.path))) {
    await note($, 'copy', `reuse ${known.path}`)
    return { path: known.path }
  }
  const top = await $.process.run(['git', '-C', from, 'rev-parse', '--show-toplevel'])
  const isGit = top.exitCode === 0
  if (isGit) {
    const made = await $.process.run(['git', '-C', from, 'worktree', 'add', '--detach', path, 'HEAD'], { timeoutMs: 60_000 })
    await note($, 'copy', `git worktree add exit=${made.exitCode} ${made.stderr.trim().slice(0, 200)}`)
    if (made.exitCode !== 0) return { deny: `git worktree add failed: ${made.stderr.trim()}` }
  } else {
    await $.fs.write(`${path}/COROH-PROBE-COPY.txt`, `made by coroh-probe for ${from}\n`)
    await note($, 'copy', `plain folder ${path}`)
  }
  const head = isGit ? await $.process.run(['git', '-C', path, 'rev-parse', 'HEAD']) : undefined
  const list = (await copies($)).filter(c => c.name !== name)
  await $.store.set('copies', [...list, { name, path, from, isGit }])
  return { path, revision: head?.stdout.trim() || undefined }
}

// ---------------------------------------------------------------------------

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    await $.command.register({
      name: 'probe',
      description: 'coroh Phase 0 probes (pane, spawn, http, enter, enter-path, exit, where, env, log)',
      argumentHint: '[pane|spawn|spawn-stop|http|http-stop|enter|enter-path|exit|where|env|log]',
      immediate: true,
    })
    const started = await next(e)
    const id = await $.session.id().catch(() => '?')
    await note(
      $,
      'session.start',
      `cwd=${e.cwd} surface=${e.surface} interactive=${e.isInteractive} id=${id} root=${await $.session.root()}`,
    )
    return started
  })

  on('session.end', async ($, e, next) => {
    await note($, 'session.end', j(e))
    return next(e)
  })

  on('session.load', async ($, e, next) => {
    await note($, 'session.load', j(e).slice(0, 300))
    return next(e)
  })

  // Probe 2: when does a prompt get through while a stream is open?
  on('prompt.submit', async ($, e, next) => {
    await note($, 'prompt.submit', j(e).slice(0, 200))
    return next(e)
  })
  on('turn.start', async ($, e, next) => {
    if (e.agentId === undefined) await note($, 'turn.start', '')
    return next(e)
  })
  on('turn.complete', async ($, e, next) => {
    await note($, 'turn.complete', '')
    return next(e)
  })

  on('command.run', { command: 'probe' }, async ($, e) => {
    const [verb = 'pane', ...rest] = e.args.trim().split(/\s+/).filter(Boolean)
    await note($, 'command', `${verb} ${rest.join(' ')} origin=${j(e.origin)}`)
    switch (verb) {
      case 'pane': {
        const opened = await $.ui.open({ id: PANE, title: 'coroh probe', ...(rest[0] === 'focus' ? { focus: true } : {}) })
        await note($, 'pane', `open ${j(opened)}`)
        return { text: `pane: ${j(opened)}` }
      }
      case 'spawn':
        return { text: startSpawn($) }
      case 'spawn-stop':
        stopSpawn = true
        return { text: 'asked the ticker loop to end' }
      case 'http':
        return { text: await startHttp($, rest[0] ? Number(rest[0]) : undefined) }
      case 'http-stop':
        httpAbort?.abort()
        return { text: 'aborted the http stream' }
      case 'enter': {
        const name = rest[0] ?? `${COPY_PREFIX}-1`
        const t0 = await $.clock.now()
        const ran = await $.tool.call({ tool: 'EnterWorktree', name })
        await note($, 'enter', `EnterWorktree{name:${name}} -> ${j(ran).slice(0, 300)} in ${(await $.clock.now()) - t0}ms`)
        await note($, 'enter', `now cwd=${await $.session.cwd()} root=${await $.session.root()}`)
        return { text: `EnterWorktree: ${j(ran).slice(0, 300)}` }
      }
      case 'enter-path': {
        const name = rest[0] ?? `${COPY_PREFIX}-p`
        const made = await makeCopy($, name, await $.session.cwd())
        if ('deny' in made) return { text: made.deny }
        const ran = await $.tool.call({ tool: 'EnterWorktree', path: made.path })
        await note($, 'enter-path', `EnterWorktree{path:${made.path}} -> ${j(ran).slice(0, 300)}`)
        await note($, 'enter-path', `now cwd=${await $.session.cwd()} root=${await $.session.root()}`)
        return { text: `EnterWorktree(path): ${j(ran).slice(0, 300)}` }
      }
      case 'exit': {
        const action = rest[0] === 'remove' ? 'remove' : 'keep'
        const ran = await $.tool.call({ tool: 'ExitWorktree', action, discard_changes: action === 'remove' ? true : undefined })
        await note($, 'exit', `ExitWorktree{${action}} -> ${j(ran).slice(0, 300)}`)
        return { text: `ExitWorktree: ${j(ran).slice(0, 300)}` }
      }
      case 'where': {
        const detect = await $.vcs.detect({ path: '.' }).catch(err => `err ${String(err)}`)
        const listed = await $.vcs.list({ path: '.' }).catch(err => `err ${String(err)}`)
        const text = `cwd=${await $.session.cwd()} root=${await $.session.root()} id=${await $.session.id()} detect=${j(detect)} list=${j(listed)}`
        await note($, 'where', text)
        return { text }
      }
      case 'env':
        return { text: await probeEnv($) }
      case 'log':
        return { text: `evidence: ${(logFiles ?? [`${await data($)}/probe-log.jsonl`]).join(', ')}` }
      default:
        return { text: `unknown: ${verb}` }
    }
  })

  // -------------------------------------------------------------------------
  // Probe 3: version-control hooks for the mod's own copy.
  // -------------------------------------------------------------------------

  on('vcs.isolate', { for: 'session' }, async ($, e, next) => {
    await note($, 'vcs.isolate', j(e))
    if (!e.name.startsWith(COPY_PREFIX)) return next(e)
    const made = await makeCopy($, e.name, e.from)
    if ('deny' in made) return { deny: made.deny }
    const answer = { path: made.path, vcs: 'coroh', branch: 'coroh/probe', revision: made.revision }
    await note($, 'vcs.isolate', `answered ${j(answer)}`)
    return answer
  })

  on('vcs.list', async ($, e, next) => {
    const beneath = await next(e)
    const ours: { path: string; vcs: string; branch: string }[] = []
    for (const c of await copies($)) {
      // List the real path (the engine spells /var as /private/var on macOS).
      const real = await $.fs.stat(c.path, { resolve: true }).then(st => st.realPath ?? c.path, () => c.path)
      ours.push({ path: real, vcs: 'coroh', branch: 'coroh/probe' })
    }
    await note($, 'vcs.list', `path=${e.path} beneath=${j(beneath)} ours=${ours.length}`)
    return [...beneath, ...ours.filter(o => !beneath.some(b => b.path === o.path))]
  })

  on('vcs.status', { vcs: 'coroh' }, async ($, e) => {
    await note($, 'vcs.status', j(e))
    const copy = (await copies($)).find(c => c.name === e.name || c.path === e.path)
    if (!copy?.isGit) return { changes: [], unpublished: 0 }
    const st = await $.process.run(['git', '-C', copy.path, 'status', '--porcelain'])
    if (st.exitCode !== 0) return { unknown: st.stderr.trim() || 'git status failed' }
    const changes = st.stdout
      .split('\n')
      .filter(Boolean)
      .map(l => ({ path: l.slice(3), state: l.startsWith('??') ? ('untracked' as const) : ('modified' as const) }))
    const head = await $.process.run(['git', '-C', copy.path, 'rev-parse', 'HEAD'])
    return { changes, unpublished: 0, revision: head.stdout.trim() }
  })

  on('vcs.release', { vcs: 'coroh' }, async ($, e) => {
    await note($, 'vcs.release', j(e))
    if ((await $.env.get('COROH_PROBE_KEEP')) === '1') {
      await note($, 'vcs.release', 'kept (COROH_PROBE_KEEP=1)')
      return { kept: 'coroh-probe keeps its copy (COROH_PROBE_KEEP=1)' }
    }
    const all = await copies($)
    const copy = all.find(c => c.name === e.name)
    if (!copy) return { isReleased: true }
    if (copy.isGit) {
      const argv = ['git', '-C', copy.from, 'worktree', 'remove', ...(e.isDiscard ? ['--force'] : []), copy.path]
      const ran = await $.process.run(argv, { cwd: copy.from })
      await note($, 'vcs.release', `worktree remove exit=${ran.exitCode} ${ran.stderr.trim()}`)
      if (ran.exitCode !== 0) return { kept: ran.stderr.trim() || 'git worktree remove failed' }
    } else {
      await $.process.run(['/bin/rm', '-rf', copy.path], { cwd: copy.from })
    }
    await $.store.set(
      'copies',
      all.filter(c => c.name !== e.name),
    )
    return { isReleased: true, note: 'coroh-probe removed its copy' }
  })

  // -------------------------------------------------------------------------
  // Probe 1: the pane. One tree for every surface: Box, Text and Input are in
  // the terminal's and the desktop's tables alike.
  // -------------------------------------------------------------------------

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const { Box, Text, Input } = $.ui.resolve(e)
    const evs = await read($, events)
    const said = await read($, chat)
    const width = e.props.bodyColumns ?? 60
    return (
      <Box flexDirection="column">
        <Text bold>
          coroh probe · {e.surface} · {e.props.placement}
        </Text>
        <Box flexDirection="column" overflowY="scroll">
          {said.length === 0 && evs.length === 0 && <Text dimColor>Nothing yet.</Text>}
          {said.map(c => (
            <Text>
              chat: {c.text}
            </Text>
          ))}
          {evs.slice(-100).map(ev => (
            <Text dimColor>
              {ev.kind} {ev.text.slice(0, Math.max(10, width - ev.kind.length - 2))}
            </Text>
          ))}
        </Box>
        <Input
          key="chat"
          label="chat"
          placeholder="say something"
          submitLabel="send"
          onSubmit={value => {
            const line: ProbeChat = { t: Date.now(), text: value, surface: e.surface }
            void update($, chat, list => [...list, line].slice(-100))
            void note($, 'chat', `${e.surface}: ${value}`)
          }}
        />
      </Box>
    )
  })
}

// ---------------------------------------------------------------------------
// Probe 5: where a helper binary can live and run.
// ---------------------------------------------------------------------------

async function probeEnv($: $T): Promise<string> {
  const out: string[] = []
  const env = await $.process.hookEnv()
  out.push(`hookEnv keys=${Object.keys(env).sort().join(',')}`)
  out.push(`CLAUDE_PLUGIN_DATA=${env.CLAUDE_PLUGIN_DATA}`)
  out.push(`CLAUDE_PLUGIN_ROOT=${env.CLAUDE_PLUGIN_ROOT} plugin.root=${$.plugin.root}`)
  out.push(`PATH(env.get)=${await $.env.get('PATH')}`)
  out.push(`ENTRYPOINT=${await $.env.get('CLAUDE_CODE_ENTRYPOINT')}`)
  const machine = await $.session.machine().catch(err => `err ${String(err)}`)
  out.push(`machine=${j(machine)}`)

  // a) The plugin's own bin/ by bare name: does it join PATH for $.process?
  try {
    const bare = await $.process.run(['coroh-probe-helper'])
    out.push(`bare bin/ name: exit=${bare.exitCode} ${bare.stdout.split('\n')[0]}`)
  } catch (err) {
    out.push(`bare bin/ name: rejected ${String(err)}`)
  }
  const which = await $.process.run(['/bin/sh', '-c', 'command -v coroh-probe-helper || echo none; echo "$PATH"'])
  out.push(`sh sees: ${which.stdout.trim().replace(/\n/g, ' | ')}`)

  // b) Copied into the data folder with $.fs.copy: is the exec bit kept?
  const dest = `${env.CLAUDE_PLUGIN_DATA}/bin/coroh-probe-helper`
  try {
    await $.fs.copy(`${$.plugin.root}/bin/coroh-probe-helper`, dest)
    try {
      const ran = await $.process.run([dest], { env })
      out.push(`copied helper: exit=${ran.exitCode} ${ran.stdout.split('\n')[0]}`)
    } catch (err) {
      out.push(`copied helper: rejected ${String(err)}`)
      const ch = await $.process.run(['/bin/chmod', '755', dest])
      const ran = await $.process.run([dest], { env })
      out.push(`after chmod(${ch.exitCode}): exit=${ran.exitCode} ${ran.stdout.trim().replace(/\n/g, ' | ')}`)
    }
  } catch (err) {
    out.push(`fs.copy to data: ${String(err)}`)
  }
  const mode = await $.process.run(['/bin/ls', '-l', dest])
  out.push(`ls: ${mode.stdout.trim()}`)

  // c) A detached child: does it outlive the call (and later the session)?
  const det = await $.process.run(['/bin/sh', '-c', 'nohup /bin/sleep 900 >/dev/null 2>&1 & echo $!'], { timeoutMs: 5000 })
  out.push(`detached sleep pid=${det.stdout.trim()} exit=${det.exitCode}`)

  for (const line of out) await note($, 'env', line)
  return out.join('\n')
}
