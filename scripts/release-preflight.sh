#!/usr/bin/env bash
# Release preflight: everything that must hold before a tag is created.
#
# Usage: scripts/release-preflight.sh <version> [repo-root] [--tagged]
#
# `version` may be given with or without a leading `v` (1.2.3 or v1.2.3).
# Every check is a hard failure: a release must never start from a dirty
# tree, a version-mismatched tree or an existing tag.
#
# `--tagged`: run on the tag itself (the release workflow's gate job):
# the "tag must not exist yet" checks are meaningless there and are
# skipped; every other check still applies.
set -euo pipefail

TAGGED=0
args=()
for a in "$@"; do
  if [ "$a" = "--tagged" ]; then TAGGED=1; else args+=("$a"); fi
done
set -- "${args[@]}"

[ $# -ge 1 ] || { echo "usage: $0 <version> [repo-root] [--tagged]" >&2; exit 2; }
TAG="${1#v}"
ROOT="${2:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"

err() { echo "error: $*" >&2; exit 1; }

# 1. Tag format.
if ! [[ "$TAG" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  err "invalid version \`$TAG\` (expected X.Y.Z)"
fi

# 2. The root must be the top of a git work tree.
[ -d "$ROOT" ] || err "no such directory: $ROOT"
cd "$ROOT"
git rev-parse --is-inside-work-tree >/dev/null 2>&1 || err "$ROOT is not a git repository"
TOPLEVEL="$(git rev-parse --show-toplevel)"
[ "$TOPLEVEL" = "$(pwd -P)" ] || err "$ROOT is not the repository root (root is $TOPLEVEL)"

# 3. Clean tree: untracked, staged and unstaged changes all block a release.
#    A failing `git status` (e.g. a corrupt index) must abort, not look clean.
if ! STATUS="$(git status --porcelain)"; then
  err "git status failed; the tree state is unknown"
fi
if [ -n "$STATUS" ]; then
  printf '%s\n' "$STATUS" >&2
  err "working tree is dirty (untracked, staged or unstaged changes); commit or stash first"
fi

# 4. Version fields must match the tag.
#    Parsed per TOML section: a bare substring search would also match
#    unrelated lines (e.g. `rust-version.workspace = true`).
[ -f Cargo.toml ] || err "no Cargo.toml in $ROOT"
section_version() { # section_version FILE SECTION
  sed -n "/^\[$2\]/,/^\[/{s/^version *= *\"\([^\"]*\)\".*/\1/p}" "$1" | head -n1
}
WS_VER="$(section_version Cargo.toml 'workspace.package')"
[ -n "$WS_VER" ] || WS_VER="$(section_version Cargo.toml 'package')"
[ -n "$WS_VER" ] || err "no version field found in $ROOT/Cargo.toml"
[ "$WS_VER" = "$TAG" ] || err "Cargo.toml version is \`$WS_VER\`, expected \`$TAG\`"
for f in crates/*/Cargo.toml; do
  [ -f "$f" ] || continue
  # Only a [package] version that inherits the workspace version is skipped.
  if grep -qE '^version\.workspace *= *true' "$f"; then
    continue
  fi
  v="$(section_version "$f" package)"
  if [ -n "$v" ] && [ "$v" != "$TAG" ]; then
    err "$f has version \`$v\`, expected \`$TAG\`"
  fi
done

# 5. Release notes must exist.
grep -q "^## \[$TAG\]" CHANGELOG.md || err "CHANGELOG.md has no [$TAG] entry; write the release notes first"

# 6. The tag must not exist locally or on origin. Skipped in `--tagged`
#    mode: the gate runs on the tag itself, where it is expected to exist.
if [ "$TAGGED" -eq 0 ]; then
  if git rev-parse -q --verify "refs/tags/v$TAG" >/dev/null; then
    err "tag v$TAG already exists locally"
  fi
  # No origin: the tag could be created locally and only fail at push time,
  # leaving a tag that blocks the retry.
  git remote get-url origin >/dev/null 2>&1 || err "no git remote \`origin\`; the release cannot be pushed"
  REMOTE="$(git ls-remote --tags origin "refs/tags/v$TAG")" \
    || err "cannot query origin for tag v$TAG (network?)"
  [ -z "$REMOTE" ] || err "tag v$TAG already exists on origin"
fi

# 7. State what is being released.
echo "==> releasing v$TAG from $(git rev-parse --abbrev-ref HEAD) @ $(git rev-parse --short HEAD)"

# 8. Documentation stays consistent: a missing checker is a failure, not a skip.
[ -x scripts/docs-check.sh ] || err "scripts/docs-check.sh is missing or not executable; the documentation gate cannot run"
./scripts/docs-check.sh

# 9. Report the exact commit that passed, so the tag can pin it.
echo "==> preflight OK for v$TAG at $(git rev-parse HEAD)"
