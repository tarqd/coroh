#!/usr/bin/env bash
# pin-release.sh <version> <tag> <release.ts>
#
# Opens (or brings up to date) the pull request that pins release <tag> in
# the mod: branch `release/v<version>` of $GH_REPO, at the default branch's
# head plus two commits, `plugin/coroh/hooks/release.ts` replaced by
# <release.ts> (written by write-release.sh from the same run's artifacts)
# and the plugin's version set to <version>. Made through the API with the
# runner's own `gh`, so the commits are the workflow token's and no git
# identity is configured. Run by the `pin` job of
# .github/workflows/release.yml.
#
# Safe to run again (re-running only the `pin` job):
# - the default branch already pins exactly this (the pull request was
#   merged): nothing to do;
# - the branch exists (an earlier attempt): it is reset to the default
#   branch's head (it is this workflow's own branch) and the two commits
#   are made again;
# - an open pull request from the branch exists: it is kept (the reset
#   branch updates it); else one is opened.
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <version> <tag> <release.ts>" >&2
  exit 2
fi
version="$1" tag="$2" pinned="$3"

die() {
  echo "pin-release.sh: $*" >&2
  exit 1
}

: "${GH_REPO:?GH_REPO must name the repository}"
[ -s "$pinned" ] || die "missing or empty: $pinned"
release_ts=plugin/coroh/hooks/release.ts
manifest=plugin/coroh/.claude-plugin/plugin.json
branch="release/v$version"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

base="$(gh api "repos/$GH_REPO" --jq .default_branch)"
base_sha="$(gh api "repos/$GH_REPO/git/ref/heads/$base" --jq .object.sha)"

# A file of `ref`, decoded (the API wraps its base64 in lines).
fetch() {
  gh api "repos/$GH_REPO/contents/$1?ref=$2" --jq .content | base64 -d
}

fetch "$manifest" "$base" > "$tmp/base-plugin.json"
if fetch "$release_ts" "$base" | cmp -s - "$pinned" \
  && [ "$(jq -r .version "$tmp/base-plugin.json")" = "$version" ]; then
  echo "$base already pins $tag; nothing to do"
  exit 0
fi
jq --arg v "$version" '.version = $v' "$tmp/base-plugin.json" > "$tmp/plugin.json"

# The branch, at the default branch's head: made, or reset there.
exists="$(gh api "repos/$GH_REPO/git/matching-refs/heads/$branch" \
  --jq "map(select(.ref == \"refs/heads/$branch\")) | length")"
if [ "$exists" = "0" ]; then
  gh api -X POST "repos/$GH_REPO/git/refs" -f ref="refs/heads/$branch" -f sha="$base_sha" > /dev/null
else
  gh api -X PATCH "repos/$GH_REPO/git/refs/heads/$branch" -f sha="$base_sha" -F force=true > /dev/null
fi

put() {
  local path="$1" file="$2" message="$3" sha
  sha="$(gh api "repos/$GH_REPO/contents/$path?ref=$branch" --jq .sha)"
  gh api -X PUT "repos/$GH_REPO/contents/$path" \
    -f message="$message" -f branch="$branch" -f sha="$sha" \
    -f content="$(base64 < "$file" | tr -d '\n')" > /dev/null
}
put "$release_ts" "$pinned" "coroh mod: pin the coroh $version release binaries"
put "$manifest" "$tmp/plugin.json" "coroh mod: version $version"

open="$(gh pr list --head "$branch" --base "$base" --state open --json url --jq '.[0].url // empty')"
if [ -n "$open" ]; then
  echo "updated $open"
  exit 0
fi
gh pr create --base "$base" --head "$branch" \
  --title "coroh mod: pin the coroh $version release" \
  --body "Pins the binaries of release $tag in $release_ts (base URL and SHA-256 of each target, from the artifacts the release workflow built in the same run) and sets the plugin's version to $version. Check the digests against SHA256SUMS on the release before merging."
