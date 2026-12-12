#!/usr/bin/env bash
# 06-batch-export: record three sessions and batch-export them with a naming
# template, then check the per-session summary.
# Usage: ./06-batch-export.sh /path/to/screendoc
set -euo pipefail
BIN="${1:-}"
[ -n "$BIN" ] || { echo "usage: $0 /path/to/screendoc" >&2; exit 2; }

TMPD="$(mktemp -d)"
export HOME="$TMPD"
trap 'rm -rf "$TMPD"' EXIT

for step in one two three; do
  "$BIN" record --size 60x10 bash -lc "echo step $step"
done

OUT="$TMPD/artifacts"
"$BIN" export --all --out "$OUT" --template '{date}-{id}' --md --export-json --json \
  > "$TMPD/summary.json"

COUNT=$(grep -o '"session"' "$TMPD/summary.json" | wc -l)
[ "$COUNT" -eq 3 ] || { echo "expected 3 exported sessions, got $COUNT" >&2; exit 1; }
DIRS=$(find "$OUT" -mindepth 1 -maxdepth 1 -type d | wc -l)
[ "$DIRS" -eq 3 ] || { echo "expected 3 template dirs, got $DIRS" >&2; exit 1; }
for md in "$OUT"/*/*.md; do
  [ -s "$md" ] || { echo "empty markdown: $md" >&2; exit 1; }
done
echo "batch export: $DIRS session dir(s)"
echo "06-batch-export OK"
