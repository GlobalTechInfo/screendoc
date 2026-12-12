#!/usr/bin/env bash
# 05-markdown-report: turn a recorded workflow into a Markdown guide and a
# structured JSON export, then verify both.
# Usage: ./05-markdown-report.sh /path/to/screendoc
set -euo pipefail
BIN="${1:-}"
[ -n "$BIN" ] || { echo "usage: $0 /path/to/screendoc" >&2; exit 2; }

TMPD="$(mktemp -d)"
export HOME="$TMPD"
trap 'rm -rf "$TMPD"' EXIT

# Record a small "workflow" with a failing step and a bookmark.
"$BIN" record --size 80x24 \
  bash -lc 'echo "== setup =="; mkdir -p demo && cd demo; echo "== run =="; ls; echo "== fail =="; false; echo "still recorded"'

ID="$(ls "$HOME/.screendoc/sessions" | head -n1)"
[ -n "$ID" ] || { echo "no session was recorded" >&2; exit 1; }
"$BIN" bookmark "the failing step" --session "$ID" --at 0:00

OUT="$TMPD/out"
"$BIN" render "$ID" --md --export-json --out "$OUT"

[ -s "$OUT/$ID.md" ] || { echo "missing $OUT/$ID.md" >&2; exit 1; }
[ -s "$OUT/$ID.md.manifest.json" ] || { echo "missing manifest" >&2; exit 1; }
[ -s "$OUT/$ID.json" ] || { echo "missing $OUT/$ID.json" >&2; exit 1; }

grep -q "Bookmark" "$OUT/$ID.md" || { echo "bookmark missing from the Markdown" >&2; exit 1; }
grep -q "still recorded" "$OUT/$ID.md" || { echo "output missing from the Markdown" >&2; exit 1; }
grep -q '"schema_version"' "$OUT/$ID.json" || { echo "JSON export malformed" >&2; exit 1; }
echo "markdown: $(wc -l < "$OUT/$ID.md") line(s), json: $(wc -c < "$OUT/$ID.json") bytes"
echo "05-markdown-report OK"
