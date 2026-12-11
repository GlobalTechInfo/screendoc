#!/usr/bin/env bash
# Record CI steps with screendoc and export a sanitized report.
#
# Usage:
#   ci-record.sh --out DIR [exporter flags...] "label=command" ["label=command"...]
#
# Every step is recorded as its own session (the command runs through
# `bash -lc`, so quoting is the caller's string). Steps keep running after a
# failure and the script exits 1 if any step failed, so CI reports it.
# The report is exported with screendoc's default secret-masking policy:
#   DIR/report/<id>/...   per-session Markdown (+ HTML/JSON with flags)
#   DIR/summary.json      machine-readable export summary
#
# Exporter flags (passed through to `screendoc export`):
#   --html   also export the self-contained HTML player
#   --json   also export the structured JSON
#
# No API key or network access is needed. Terminal content may still contain
# secrets: masking is best-effort, so do not echo credentials in recorded
# commands, and treat the uploaded artifacts as sensitive (see docs/ci.md).
set -u

out="."
extra=()
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out=$2; shift 2 ;;
    --html) extra+=(--web); shift ;;
    --json) extra+=(--export-json); shift ;;
    --) shift; break ;;
    --*) echo "unknown option: $1" >&2; exit 2 ;;
    *) break ;;
  esac
done
if [ $# -eq 0 ]; then
  echo "usage: ci-record.sh --out DIR [--html] [--json] \"label=command\" ..." >&2
  exit 2
fi

command -v screendoc >/dev/null 2>&1 || {
  echo "screendoc is not on PATH (install it, e.g. cargo install --path .)" >&2
  exit 2
}
mkdir -p "$out"
failed=0
failed_steps=()
for spec in "$@"; do
  label=${spec%%=*}
  cmd=${spec#*=}
  if [ -z "$label" ] || [ "$label" = "$spec" ]; then
    echo "bad step `$spec`: expected label=command" >&2
    failed=1
    failed_steps+=("$spec")
    continue
  fi
  echo "▶ [$label] $cmd"
  screendoc record --size 120x40 bash -lc "$cmd"
  code=$?
  if [ "$code" -ne 0 ]; then
    echo "✗ [$label] exited $code"
    failed=1
    failed_steps+=("$label")
  fi
done

# Export everything recorded in this run. On an ephemeral CI runner the
# store starts empty, so --all is exactly this run's sessions.
mkdir -p "$out/report"
screendoc export --all --out "$out/report" --md ${extra[@]+"${extra[@]}"} --json \
  > "$out/summary.json" 2> "$out/export.err" || {
    echo "export failed (see $out/export.err)" >&2
    failed=1
  }

echo "report:  $out/report"
echo "summary: $out/summary.json"
if [ "$failed" -ne 0 ]; then
  echo "failed: ${failed_steps[*]:-export}" >&2
  exit 1
fi
