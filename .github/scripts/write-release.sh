#!/usr/bin/env bash
# write-release.sh <version> <base-url> <artifact-dir> <out-file>
#
# Writes the whole of plugin/coroh/hooks/release.ts for one coroh release:
# the `Target` type and `RELEASE` (version, base URL, the lowercase hex
# SHA-256 of `<artifact-dir>/coroh-<target>` for each of the four targets).
# Run by .github/workflows/release.yml on the binaries that run built; the
# base URL is that run's `<server>/<repository>/releases/download/<tag>`, so
# no owner name is written in the repository. Refuses a placeholder (version
# 0.0.0-dev or a `.invalid` host): the mod would refuse to install it.
#
# Locally: write to a scratch file, never over the repository's release.ts.
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: $0 <version> <base-url> <artifact-dir> <out-file>" >&2
  exit 2
fi
version="$1" base="$2" dir="$3" out="$4"

die() {
  echo "write-release.sh: $*" >&2
  exit 1
}

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "not a version: $version"
[ "$version" != "0.0.0-dev" ] || die "0.0.0-dev is the placeholder version"
# https, a host, no quote, backslash, space or trailing slash: it goes in a
# TypeScript string literal and in front of `/coroh-<target>`.
[[ "$base" =~ ^https://[A-Za-z0-9.-]+(:[0-9]+)?(/[A-Za-z0-9._~%+-]+)*$ ]] || die "not an https base URL: $base"
host="${base#https://}"
host="${host%%/*}"
host="${host%%:*}"
host="$(printf '%s' "$host" | tr '[:upper:]' '[:lower:]')"
case "$host" in
  invalid | *.invalid) die "$host is the placeholder host" ;;
esac
[ -d "$dir" ] || die "no artifact directory: $dir"

targets=(aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl)

digest() {
  local f="$1" line
  if command -v sha256sum > /dev/null 2>&1; then
    line="$(sha256sum -- "$f")"
  else
    line="$(shasum -a 256 -- "$f")"
  fi
  printf '%s' "${line%% *}" | tr '[:upper:]' '[:lower:]'
}

declare -a hexes=()
for t in "${targets[@]}"; do
  f="$dir/coroh-$t"
  [ -f "$f" ] && [ -s "$f" ] || die "missing or empty: $f"
  hex="$(digest "$f")"
  [[ "$hex" =~ ^[0-9a-f]{64}$ ]] || die "no SHA-256 for $f"
  hexes+=("$hex")
done

tmp="$(mktemp "${out}.XXXXXX")"
trap 'rm -f "$tmp"' EXIT
{
  cat << 'EOF'
// The coroh release this mod installs. Written by
// .github/scripts/write-release.sh in the release workflow, from the
// binaries that workflow run built and published; do not edit by hand.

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
EOF
  printf "  version: '%s',\n" "$version"
  printf "  baseUrl: '%s',\n" "$base"
  printf '  sha256: {\n'
  for i in "${!targets[@]}"; do
    printf "    '%s': '%s',\n" "${targets[$i]}" "${hexes[$i]}"
  done
  printf '  },\n}\n'
} > "$tmp"
mv -f "$tmp" "$out"
trap - EXIT
