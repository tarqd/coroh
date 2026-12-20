// `/coroh install`: download the pinned coroh release binary into the
// plugin's data folder, after a consent line and a second `/coroh install`.
// Only an `https:` URL is ever handed to curl; a file whose SHA-256 is not
// the pinned one is deleted and nothing is installed. An installed file is
// hashed again before each daemon start (`verifyInstalled`), so a swapped
// file is caught. An override (COROH_BIN, `bin_path`) never goes through
// here: trusting a path is trusting what the same user puts there.
//
// Every answer is a fixed sentence plus the mod's own values (the URL, the
// digest, the destination, an exit code); nothing a download said.
//
// The release is read through one module variable (`release()`), which
// install.ts and daemon.ts share. It is the committed RELEASE; a test sets
// another with `useRelease` on its own instance of this module. While it is
// the placeholder (`isPlaceholder`: version 0.0.0-dev, or a URL whose host
// ends in `.invalid`), nothing is downloaded, no consent is kept and no
// process runs: `/coroh install` answers NO_RELEASE and the "not installed"
// answer names only COROH_BIN.

import { RELEASE } from './release'
import type { Target } from './release'
import { S } from './shared'
import type { $T } from './shared'

export type Release = typeof RELEASE

let current: Release = RELEASE

/** The release this load installs and checks against. */
export function release(): Release {
  return current
}

/** Test-only: install and check against `r` instead of the committed RELEASE. */
export function useRelease(r: Release): void {
  current = r
}

/** The host of an `https:` URL, lowercased; undefined when there is none. */
function httpsHost(url: string): string | undefined {
  const m = /^https:\/\/([^/?#@:\s]+)(?::\d+)?(?:[/?#]|$)/i.exec(url)
  // A trailing dot names the same host (`coroh.invalid.`).
  return m ? m[1]!.toLowerCase().replace(/\.$/, '') : undefined
}

/**
 * Whether `r` is the placeholder a build carries before its first release:
 * version 0.0.0-dev, or a base URL whose host is under `.invalid` (a reserved
 * name that never resolves). A URL with no readable https host counts too.
 */
export function isPlaceholder(r: Release): boolean {
  const host = httpsHost(r.baseUrl)
  return r.version === '0.0.0-dev' || host === undefined || host === 'invalid' || host.endsWith('.invalid')
}

/** `/coroh install`'s whole answer while the release is the placeholder. */
export const NO_RELEASE = 'this build of the coroh mod has no release to download; set COROH_BIN to a coroh binary'

/** `uname -sm` pairs coroh has a release for. */
const TARGETS: Readonly<Record<string, Target>> = {
  'Darwin arm64': 'aarch64-apple-darwin',
  'Darwin x86_64': 'x86_64-apple-darwin',
  'Linux x86_64': 'x86_64-unknown-linux-musl',
  'Linux aarch64': 'aarch64-unknown-linux-musl',
  'Linux arm64': 'aarch64-unknown-linux-musl',
}

export const UNKNOWN_TARGET = 'coroh has no release for this machine (macOS and Linux on x86_64 or arm64 only)'

/** The data folder's bin directory and the installed file's path. */
export async function installPaths($: $T): Promise<{ dir: string; dest: string }> {
  const env = await $.process.hookEnv()
  const data = env.CLAUDE_PLUGIN_DATA
  if (!data || !data.startsWith('/')) throw new Error('no plugin data folder')
  const dir = `${data}/bin`
  return { dir, dest: `${dir}/coroh-${release().version}` }
}

/** This machine's release target, from `/usr/bin/uname -sm`. */
export async function target($: $T): Promise<Target | undefined> {
  const r = await $.process.run(['/usr/bin/uname', '-sm'], { timeoutMs: 5000 })
  if (r.exitCode !== 0) return undefined
  return TARGETS[r.stdout.trim().replace(/\s+/g, ' ')]
}

/**
 * The hashing tools, by absolute path, in the order tried: a plugin's `bin/`
 * joins PATH and a project's settings can set PATH, so a bare name would let
 * either print the pinned digest for any file. GNU coreutils on Linux, the
 * native `sha256sum` macOS ships in /sbin, then macOS's Perl `shasum`.
 */
export const HASHERS: readonly (readonly string[])[] = [
  ['/usr/bin/sha256sum'],
  ['/bin/sha256sum'],
  ['/sbin/sha256sum'],
  ['/usr/bin/shasum', '-a', '256'],
]

/** Perl's own switches and library path cleared for `shasum` (a Perl script). */
const PERL_ENV: Record<string, string> = { PERL5OPT: '', PERL5LIB: '', PERLLIB: '' }

/** curl by absolute path; `-q` (first) skips any `.curlrc`. */
export const CURL = '/usr/bin/curl'

/**
 * The lowercase hex SHA-256 of `path`, from the first of HASHERS that gives
 * one. Undefined when none does.
 */
export async function sha256($: $T, path: string): Promise<string | undefined> {
  for (const tool of HASHERS) {
    try {
      const r = await $.process.run([...tool, path], { timeoutMs: 60_000, env: PERL_ENV })
      const hex = r.stdout.trim().split(/\s+/)[0]?.toLowerCase() ?? ''
      if (r.exitCode === 0 && /^[0-9a-f]{64}$/.test(hex)) return hex
    } catch {
      // Not there: try the next.
    }
  }
  return undefined
}

/** Whether the installed file at `path` still has its pinned digest. */
export async function verifyInstalled($: $T, path: string): Promise<{ ok: true } | { ok: false; answer: string }> {
  const t = await target($)
  if (!t) return { ok: false, answer: UNKNOWN_TARGET }
  const got = await sha256($, path)
  if (got !== release().sha256[t]) {
    return {
      ok: false,
      answer: `the installed coroh binary at ${path} does not match its pinned digest, so it was not run. Type /coroh install to fetch it again.`,
    }
  }
  return { ok: true }
}

/** A short random suffix for the download's temporary name. */
function suffix(): string {
  return Math.floor(Math.random() * 0xffffffff)
    .toString(16)
    .padStart(8, '0')
}

/** `/coroh install`, the first time (consent) or the second (download). */
export async function install($: $T): Promise<string> {
  const r = release()
  // Before anything runs: no uname, no data folder, no consent kept.
  if (isPlaceholder(r)) {
    S.pendingInstall = undefined
    return NO_RELEASE
  }
  let t: Target | undefined
  let paths: { dir: string; dest: string }
  try {
    t = await target($)
    paths = await installPaths($)
  } catch {
    return 'coroh could not look up this machine or its data folder; nothing was downloaded'
  }
  if (!t) return UNKNOWN_TARGET
  const url = `${r.baseUrl}/coroh-${t}`
  const digest = r.sha256[t]
  const asked = S.pendingInstall
  if (!asked || asked.url !== url || asked.digest !== digest || asked.dest !== paths.dest) {
    S.pendingInstall = { url, digest, target: t, dest: paths.dest }
    return (
      `/coroh install downloads ${url} (coroh ${r.version}, sha256 ${digest}) to ${paths.dest} ` +
      'and runs it as this session\'s coroh daemon when you share or join. Type /coroh install again to go ahead.'
    )
  }
  S.pendingInstall = undefined
  return download($, r.version, url, digest, paths)
}

async function download($: $T, version: string, url: string, digest: string, paths: { dir: string; dest: string }): Promise<string> {
  if (!url.startsWith('https://')) return 'the release URL is not https; nothing was downloaded'
  const run = (argv: string[], timeoutMs = 30_000) => $.process.run(argv, { timeoutMs })
  const mk = await run(['/bin/mkdir', '-p', paths.dir])
  const ch = mk.exitCode === 0 ? await run(['/bin/chmod', '700', paths.dir]) : mk
  if (ch.exitCode !== 0) return `coroh could not make ${paths.dir}; nothing was downloaded`
  const part = `${paths.dest}.${suffix()}.part`
  const remove = () => run(['/bin/rm', '-f', part]).catch(() => undefined)
  let got: { exitCode: number }
  try {
    got = await run(
      [CURL, '-q', '--fail', '--location', '--proto', '=https', '--proto-redir', '=https', '--tlsv1.2', '-o', part, url],
      600_000,
    )
  } catch {
    await remove()
    return 'the download did not finish; nothing was installed'
  }
  if (got.exitCode !== 0) {
    await remove()
    return `the download failed (curl exit ${got.exitCode}); nothing was installed`
  }
  const hex = await sha256($, part)
  if (hex !== digest) {
    await remove()
    return 'the download does not match the pinned digest, so it was deleted; nothing was installed'
  }
  const mode = await run(['/bin/chmod', '755', part])
  const moved = mode.exitCode === 0 ? await run(['/bin/mv', '-f', part, paths.dest]) : mode
  if (moved.exitCode !== 0) {
    await remove()
    return `coroh could not put the binary at ${paths.dest}; nothing was installed`
  }
  return `installed coroh ${version} at ${paths.dest}`
}
