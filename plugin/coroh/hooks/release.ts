// The coroh release this mod installs. A PLACEHOLDER until the first
// release: .github/workflows/release.yml then opens a pull request that
// replaces this whole file (written by .github/scripts/write-release.sh).
// `coroh.invalid` is a reserved name that never resolves and the digests are
// of nothing; while this is the placeholder (install.ts `isPlaceholder`),
// `/coroh install` refuses and runs nothing, and only COROH_BIN can name a
// binary.

/** The release targets coroh ships a binary for. */
export type Target =
  | 'aarch64-apple-darwin'
  | 'x86_64-apple-darwin'
  | 'x86_64-unknown-linux-musl'
  | 'aarch64-unknown-linux-musl'

export const RELEASE: {
  readonly version: string
  /** https only: the install refuses any other scheme. */
  readonly baseUrl: string
  /** Lowercase hex SHA-256 of `coroh-<target>` at `baseUrl`. */
  readonly sha256: Readonly<Record<Target, string>>
} = {
  version: '0.0.0-dev',
  baseUrl: 'https://coroh.invalid/releases/v0.0.0-dev',
  sha256: {
    'aarch64-apple-darwin': '0000000000000000000000000000000000000000000000000000000000000001',
    'x86_64-apple-darwin': '0000000000000000000000000000000000000000000000000000000000000002',
    'x86_64-unknown-linux-musl': '0000000000000000000000000000000000000000000000000000000000000003',
    'aarch64-unknown-linux-musl': '0000000000000000000000000000000000000000000000000000000000000004',
  },
}
