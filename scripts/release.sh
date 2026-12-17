#!/usr/bin/env bash
# Tag and push a release; the GitHub `release` workflow does the rest.
# Usage: scripts/release.sh 0.5.1 [--dry-run]
#
# All preflight checks (clean tree including untracked files, matching
# version, changelog entry, no existing tag, docs) run before anything is
# tagged: see scripts/release-preflight.sh. `--dry-run` builds the
# local-target binary + SHA256SUMS into $OUT_DIR (default
# /tmp/screendoc-release-dry) WITHOUT touching git or the network.
set -euo pipefail
TAG="${1:?usage: scripts/release.sh <version> [--dry-run]}"
DRY=0
[ "${2:-}" = "--dry-run" ] && DRY=1

cd "$(dirname "${BASH_SOURCE[0]}")/.."

if [ "$DRY" = "1" ]; then
  OUT_DIR="${OUT_DIR:-/tmp/screendoc-release-dry}"
  rm -rf "$OUT_DIR"; mkdir -p "$OUT_DIR/bin"
  echo "==> building local-target release binary (dry-run)"
  cargo build --release
  cp target/release/screendoc "$OUT_DIR/bin/screendoc-$(uname -m)"
  ( cd "$OUT_DIR/bin" && sha256sum * > ../SHA256SUMS )
  echo "==> dry-run artifacts in $OUT_DIR:"
  ls "$OUT_DIR" "$OUT_DIR/bin"
  exit 0
fi

# Every preflight check must pass before the tag exists, and the tag pins
# the exact commit that was validated (HEAD cannot move under us).
COMMIT="$(git rev-parse HEAD)"
./scripts/release-preflight.sh "$TAG"
[ "$(git rev-parse HEAD)" = "$COMMIT" ] || {
  echo "error: HEAD changed during preflight; re-run the release" >&2
  exit 1
}

git tag "v${TAG#v}" "$COMMIT"
if ! git push origin "v${TAG#v}"; then
  # Remove the local tag so a retry is not blocked by it.
  git tag -d "v${TAG#v}" >/dev/null
  echo "error: pushing the tag failed; the local tag was removed so the release can be retried" >&2
  exit 1
fi
echo "==> pushed v${TAG#v}; the release workflow will build and publish the artifacts"
