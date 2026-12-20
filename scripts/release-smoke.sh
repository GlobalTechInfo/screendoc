#!/usr/bin/env bash
# release-smoke: validate an installed screendoc binary on this machine.
#
# Runs against an isolated temporary store (never your real one) and prints a
# Markdown results table (also written with --out). Cross-compilation is not
# validation: run this on each target environment (Linux x86_64/aarch64,
# macOS, Windows via Git Bash, Termux) and paste the table into the release
# notes. See docs/release-validation.md for the full checklist.
#
# Usage: scripts/release-smoke.sh [--out FILE] [--binary PATH]
set -u
OUT=""
BIN="${SCREENDOC_BIN:-screendoc}"
while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT=$2; shift 2 ;;
    --binary) BIN=$2; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

command -v "$BIN" >/dev/null 2>&1 || { echo "$BIN is not on PATH" >&2; exit 2; }

TMPD="$(mktemp -d)"
export HOME="$TMPD"
# The store location is overridable, so isolation works on every platform
# (on Windows `dirs` ignores HOME).
export SCREENDOC_DATA_ROOT="$TMPD/store"
STORE="$SCREENDOC_DATA_ROOT"
trap 'rm -rf "$TMPD"' EXIT

if [ -n "${PREFIX:-}" ] && printf '%s' "$PREFIX" | grep -q com.termux; then
  PLATFORM="Termux ($(uname -m))"
else
  PLATFORM="$(uname -s) $(uname -m)"
fi
VERSION="$("$BIN" --version 2>/dev/null | head -1 || echo unknown)"
VERSION="${VERSION#screendoc }"

rows=()
row() { rows+=("| $1 | $2 | $3 |"); }
ok()   { row "$1" "PASS" "$2"; }
bad()  { row "$1" "FAIL" "$2"; FAILED=$((FAILED + 1)); }
skip() { row "$1" "SKIP" "$2"; }
FAILED=0

check() { # check NAME -- command...
  local name=$1; shift
  if "$@" >/dev/null 2>&1; then ok "$name" ""; else bad "$name" "command failed"; fi
}

check "doctor" "$BIN" doctor
check "record (wrapper)" "$BIN" record --size 80x24 bash -lc 'echo smoke; sleep 0.1'
ID="$(ls "$STORE/sessions" 2>/dev/null | head -n1)"
if [ -n "$ID" ]; then
  ok "session created" "$ID"
  check "validate" "$BIN" validate "$ID"
  check "inspect (clean)" "$BIN" inspect "$ID"
  check "stats" "$BIN" stats "$ID"
  check "export cast" "$BIN" render "$ID" --cast --out "$TMPD/out"
  check "export markdown" "$BIN" render "$ID" --md --out "$TMPD/out"
  check "export json" "$BIN" render "$ID" --export-json --out "$TMPD/out"
  check "export web" "$BIN" render "$ID" --web --out "$TMPD/out"
  check "render goal cast" "$BIN" render "$ID" --goal cast --out "$TMPD/out"
  check "render suggest" "$BIN" render "$ID" --suggest
  check "insights" "$BIN" insights "$ID"
  check "insights json" "$BIN" insights "$ID" --json
  check "insights markdown" "$BIN" insights "$ID" --markdown "$TMPD/insights.md"
  check "share" "$BIN" share "$ID" --out "$TMPD/share" --yes
  if [ -f "$TMPD/share/screendoc-share-$ID/share-manifest.json" ]; then
    ok "share manifest" "written"
  else
    bad "share manifest" "missing"
  fi
  # browse serves until interrupted: require it to come up loopback-only,
  # then stop it.
  "$BIN" browse --port 0 > "$TMPD/browse.log" 2>&1 &
  BROWSER_PID=$!
  for _ in $(seq 1 25); do grep -q "127\.0\.0\.1" "$TMPD/browse.log" 2>/dev/null && break; sleep 0.2; done
  if grep -q "127\.0\.0\.1" "$TMPD/browse.log" && ! grep -q "0\.0\.0\.0" "$TMPD/browse.log"; then
    ok "browse (loopback)" ""
  else
    bad "browse" "did not come up loopback-only: $(cat "$TMPD/browse.log" 2>/dev/null)"
  fi
  kill -TERM "$BROWSER_PID" 2>/dev/null || true
  wait "$BROWSER_PID" 2>/dev/null || true
  check "recover (no-op)" "$BIN" recover "$ID"
else
  bad "session created" "no session in the isolated store"
fi

if command -v ffmpeg >/dev/null 2>&1; then
  [ -n "$ID" ] && check "render gif" "$BIN" render "$ID" --gif --out "$TMPD/out"
else
  skip "render gif" "ffmpeg not installed"
fi

# Encrypted round-trip: required checks, so nothing here may be skipped - a
# missing, empty or malformed artifact is a FAIL, not an omission.
FIXTURE="encrypted-fixture-$$"
if "$BIN" record --size 80x24 --encrypt bash -lc "echo $FIXTURE; exit 0" >/dev/null 2>&1; then
  EID="$(ls "$STORE/sessions" | tail -n1)"
  CAST="$STORE/sessions/$EID/raw.cast"
  if [ ! -f "$CAST" ]; then
    bad "encrypted at rest" "raw.cast is missing"
  elif [ ! -s "$CAST" ]; then
    bad "encrypted at rest" "raw.cast is empty"
  elif [ "$(head -c8 "$CAST")" != "SDOC2ENC" ]; then
    bad "encrypted at rest" "raw.cast lacks the SDOC2ENC header"
  else
    ok "encrypted at rest" "SDOC2ENC"
  fi
  if READ="$("$BIN" play "$EID" --fast 2>&1)" && printf '%s' "$READ" | grep -q "$FIXTURE"; then
    ok "encrypted round-trip" "decrypted content matches the fixture"
  else
    bad "encrypted round-trip" "the fixture text is missing after decryption"
  fi
  check "encrypted validate" "$BIN" validate "$EID"
else
  bad "record --encrypt" "command failed"
fi

# tmux workflow (real pane streaming, then stop and cleanup check).
if command -v tmux >/dev/null 2>&1; then
  TMS="sdoc-smoke-$$"
  if tmux new-session -d -s "$TMS" 'echo tmux-smoke; sleep 5' 2>/dev/null; then
    "$BIN" record --tmux "$TMS:0" >/dev/null 2>&1 &
    REC=$!
    sleep 1
    ACTIVE="$(cat "$STORE/current" 2>/dev/null || true)"
    if [ -n "$ACTIVE" ]; then
      # Finalize from outside, then shut the recorder down (its own stop
      # path removes the plaintext capture).
      if "$BIN" stop --session "$ACTIVE" >/dev/null 2>&1; then
        ok "tmux stop" "$ACTIVE"
      else
        bad "tmux stop" "stop returned an error"
      fi
      kill -TERM "$REC" 2>/dev/null || true
      for _ in $(seq 1 25); do kill -0 "$REC" 2>/dev/null || break; sleep 0.2; done
      kill -KILL "$REC" 2>/dev/null || true
      wait "$REC" 2>/dev/null || true
      if [ -f "$STORE/sessions/$ACTIVE/raw.bin" ]; then
        bad "tmux capture cleanup" "raw.bin survived a clean stop"
      else
        ok "tmux capture cleanup" "raw.bin removed"
      fi
    else
      bad "tmux record" "no active session"
      kill -KILL "$REC" 2>/dev/null || true
    fi
    tmux kill-session -t "$TMS" 2>/dev/null || true
  else
    # tmux is installed but broken: that is not an optional capability.
    bad "tmux workflow" "tmux is installed but a server cannot be started"
  fi
else
  skip "tmux workflow" "tmux not installed"
fi

echo
echo "screendoc release smoke - $PLATFORM - v$VERSION - $(date -u +%Y-%m-%d)"
echo
echo "| check | result | detail |"
echo "|---|---|---|"
printf '%s\n' "${rows[@]}"
echo
# Write the requested report even when checks failed.
if [ -n "$OUT" ]; then
  {
    echo "screendoc release smoke - $PLATFORM - v$VERSION - $(date -u +%Y-%m-%d)"
    echo
    echo "| check | result | detail |"
    echo "|---|---|---|"
    printf '%s\n' "${rows[@]}"
  } > "$OUT"
  echo "written to $OUT"
fi
if [ "$FAILED" -ne 0 ]; then
  echo "$FAILED check(s) FAILED" >&2
  exit 1
fi
echo "all checks passed or skipped"
