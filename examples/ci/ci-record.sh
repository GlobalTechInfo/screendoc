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
#   --share  publish only Safe Share bundles (upload that directory only)
#   --html   also export the self-contained HTML player
#   --json   also export the structured JSON
#
# No API key or network access is needed. Terminal content may still contain
# secrets: masking is best-effort, so do not echo credentials in recorded
# commands, and treat the uploaded artifacts as sensitive (see docs/ci.md).
set -u

out="."
extra=()
share=0
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out=$2; shift 2 ;;
    --share) share=1; shift ;;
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
ids=()
for spec in "$@"; do
  label=${spec%%=*}
  cmd=${spec#*=}
  if [ -z "$label" ] || [ "$label" = "$spec" ]; then
    # No command substitution here: the spec is data, never executed.
    echo "bad step '$spec': expected label=command" >&2
    failed=1
    failed_steps+=("$spec")
    continue
  fi
  echo "▶ [$label] $cmd"
  screendoc record --size 120x40 bash -lc "$cmd" 2>&1 | tee "$out/$label.log"
  code=${PIPESTATUS[0]}
  # The id is printed on the finalize line; collect it so only this run's
  # sessions are exported (the store may not be empty on a reused machine).
  id=$(sed -n 's/.*session \([0-9][0-9-]*\) .*/\1/p' "$out/$label.log" | tail -n1)
  [ -n "$id" ] && ids+=("$id")
  if [ "$code" -ne 0 ]; then
    echo "✗ [$label] exited $code"
    failed=1
    failed_steps+=("$label")
  fi
done

# Export exactly the sessions recorded in this run.
mkdir -p "$out/report"
if [ ${#ids[@]} -eq 0 ]; then
  echo "no sessions were recorded; nothing to export" >&2
  failed=1
else
  screendoc export "${ids[@]}" --out "$out/report" --md ${extra[@]+"${extra[@]}"} --json \
    > "$out/summary.json" 2> "$out/export.err" || {
      echo "export failed (see $out/export.err)" >&2
      failed=1
    }
fi

echo "report:  $out/report"
echo "summary: $out/summary.json"

# The Safe Share copy: the only output a workflow may upload (the logs and
# the report may carry recorded text; the bundle is redacted and verified).
# Bundles are staged outside the upload directory and moved in only after
# screendoc share succeeds, so a failed share is never uploaded.
if [ "$share" = 1 ] && [ ${#ids[@]} -gt 0 ]; then
  mkdir -p "$out/share"
  stage="$out/.share-stage"
  rm -rf "$stage"
  mkdir -p "$stage"
  for id in "${ids[@]}"; do
    if screendoc share "$id" --out "$stage" --yes >> "$out/share.err" 2>&1; then
      mv "$stage/screendoc-share-$id" "$out/share/" || {
        echo "could not move the share bundle for $id into $out/share" >&2
        failed=1
      }
    else
      echo "share failed for $id (see $out/share.err)" >&2
      failed=1
    fi
  done
  rm -rf "$stage"
  echo "share:   $out/share  (upload only this directory)"
fi
if [ "$failed" -ne 0 ]; then
  echo "failed: ${failed_steps[*]:-export}" >&2
  exit 1
fi
