#!/usr/bin/env bash
# Self-test for ci-record.sh, run by examples/run-all.sh (so in CI):
# exit-code propagation, Safe Share-only output, and no secret fixture
# in the shared artifacts.
#
# Usage: selftest.sh <screendoc binary>
set -u
BIN=${1:?usage: $0 <screendoc>}
HERE=$(cd "$(dirname "$0")" && pwd)
PATH="$(cd "$(dirname "$BIN")" && pwd):$PATH"
export PATH

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
# Isolate the session store and config.
export HOME="$WORK/home"
mkdir -p "$HOME"

TOKEN="ghp_$(printf 'a%.0s' {1..18})$(printf '0%.0s' {1..18})"
OUT="$WORK/artifacts"

# One good step carrying a secret, one failing step.
"$HERE/ci-record.sh" --out "$OUT" --share \
  "ok=echo hello $TOKEN" "bad=false" >/dev/null 2>&1
rc=$?
[ "$rc" -eq 1 ] || { echo "FAIL: a failed step must exit 1 (got $rc)"; exit 1; }

ls "$OUT"/share/screendoc-share-*/share-manifest.json >/dev/null 2>&1 ||
  { echo "FAIL: no Safe Share bundle was staged"; exit 1; }

if grep -rl -- "$TOKEN" "$OUT/share" >/dev/null 2>&1; then
  echo "FAIL: the secret fixture leaked into the shared artifacts"
  exit 1
fi

# Only the verified bundles are selected: no loose logs or scratch files
# at the upload root (the bundles' own redacted artifacts are the product).
if [ -n "$(find "$OUT/share" -maxdepth 1 -type f)" ]; then
  echo "FAIL: loose files at the upload root"
  find "$OUT/share" -maxdepth 1 -type f
  exit 1
fi
if find "$OUT/share" -name '*.log' -o -name 'share.err' | grep -q .; then
  echo "FAIL: logs were selected for upload"
  exit 1
fi

echo "ci-record selftest: OK"
