#!/usr/bin/env bash
# publish-release.sh <tag> <version> <dist-dir>
#
# Publishes `<dist-dir>/coroh-<target>` (the four targets) and
# `<dist-dir>/SHA256SUMS` as the GitHub release `<tag>` of $GH_REPO, with the
# runner's own `gh`. Run by the `release` job of .github/workflows/release.yml.
#
# Safe to run again after a partial failure (re-running the failed jobs of
# the same workflow run, whose artifacts are the same files):
# - no release yet: it is created (`gh release create`, which makes a draft,
#   uploads, then publishes);
# - a release (or the draft a failed create left): every asset it already
#   has must be byte for byte this run's file, else it refuses (the release
#   is what the mod pins; a rebuilt binary never replaces a published one);
#   the missing assets are uploaded and a draft is published.
# A run whose binaries differ (a full re-run rebuilds them, and builds are
# not reproducible) therefore fails closed: delete the release by hand
# first if that is really wanted.
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <tag> <version> <dist-dir>" >&2
  exit 2
fi
tag="$1" version="$2" dir="$3"

die() {
  echo "publish-release.sh: $*" >&2
  exit 1
}

: "${GH_REPO:?GH_REPO must name the repository}"
targets=(aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl)
names=()
for t in "${targets[@]}"; do names+=("coroh-$t"); done
names+=(SHA256SUMS)
paths=()
for n in "${names[@]}"; do
  [ -f "$dir/$n" ] && [ -s "$dir/$n" ] || die "missing or empty: $dir/$n"
  paths+=("$dir/$n")
done

# Does the release exist? `gh release view` also finds a draft by its tag.
# Only "release not found" means no; any other failure stops here.
err="$(mktemp)"
trap 'rm -f "$err"' EXIT
if ! draft="$(gh release view "$tag" --json isDraft --jq .isDraft 2> "$err")"; then
  if grep -q "release not found" "$err"; then
    gh release create "$tag" "${paths[@]}" \
      --verify-tag \
      --title "coroh $version" \
      --notes "coroh $version for macOS (arm64, x86_64) and Linux (musl; x86_64, arm64). SHA256SUMS lists each binary's SHA-256; the coroh mod pins the same digests."
    echo "release $tag created with ${#paths[@]} assets"
    exit 0
  fi
  cat "$err" >&2
  die "could not read release $tag"
fi

have="$(gh release view "$tag" --json assets --jq '.assets[].name')"
got="$(mktemp -d)"
trap 'rm -f "$err"; rm -rf "$got"' EXIT
missing=()
for n in "${names[@]}"; do
  if printf '%s\n' "$have" | grep -qxF -- "$n"; then
    gh release download "$tag" --pattern "$n" --dir "$got"
    cmp -s -- "$got/$n" "$dir/$n" \
      || die "$n on release $tag is not this run's file (re-run only the failed jobs of the run that built it, or delete the release first)"
  else
    missing+=("$dir/$n")
  fi
done
if [ "${#missing[@]}" -gt 0 ]; then
  gh release upload "$tag" "${missing[@]}"
fi
if [ "$draft" = "true" ]; then
  gh release edit "$tag" --draft=false
fi
echo "release $tag already existed: ${#missing[@]} assets uploaded, the rest identical"
