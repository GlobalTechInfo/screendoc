#!/usr/bin/env bash
# upgrade-compat: v0.5.2 -> current upgrade / data-compatibility fixtures
# (roadmap SDOC-053-UPGRADE-001).
#
# A fixture store is created with the *base* binary (v0.5.2: plaintext,
# encrypted, chapters/bookmarks, a redaction target and an interrupted
# session), then every capability is re-run against the same store with
# the *current* binary: list, inspect, search, stats, render, play,
# redact, recover. Read-only operations must not rewrite a session's
# files, and existing keys/permissions must stay usable.
#
# Usage:
#   scripts/upgrade-compat.sh [--base BIN] [--current BIN]
#
#   --base BIN     v0.5.2 binary that creates the fixtures. If omitted,
#                 the Linux release asset is downloaded (override the URL
#                 with UPGRADE_BASE_URL; non-Linux hosts must pass --base).
#   --current BIN  binary under test (default ./target/debug/screendoc
#                 or $SCREENDOC_CURRENT).
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"

BASE=""
CUR="${SCREENDOC_CURRENT:-$HERE/../target/debug/screendoc}"
while [ $# -gt 0 ]; do
  case "$1" in
    --base) BASE=$2; shift 2 ;;
    --current) CUR=$2; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

TMPD="$(mktemp -d)" || { echo "cannot create temp dir" >&2; exit 2; }
export HOME="$TMPD"
export SCREENDOC_DATA_ROOT="$TMPD/store"
STORE="$SCREENDOC_DATA_ROOT"
OUT="$TMPD/out"
trap 'rm -rf "$TMPD"' EXIT

# --- base binary ---------------------------------------------------------
if [ -z "$BASE" ]; then
  case "$(uname -s)" in
    Linux) ;;
    *) echo "--base is required on $(uname -s) (only the Linux asset auto-downloads)" >&2; exit 2 ;;
  esac
  case "$(uname -m)" in
    x86_64) ASSET=screendoc-x86_64-unknown-linux-gnu.tar.gz ;;
    arm64|aarch64) ASSET=screendoc-aarch64-unknown-linux-gnu.tar.gz ;;
    *) echo "unsupported architecture $(uname -m); pass --base" >&2; exit 2 ;;
  esac
  URL="${UPGRADE_BASE_URL:-https://github.com/GlobalTechInfo/screendoc/releases/download/v${UPGRADE_BASE_VERSION:-0.5.2}/$ASSET}"
  BASE="$TMPD/base/screendoc/screendoc"
  mkdir -p "$TMPD/base"
  echo "downloading base binary: $URL"
  curl -fsSL "$URL" | tar -xz -C "$TMPD/base" || { echo "download failed: $URL" >&2; exit 1; }
  chmod +x "$BASE"
fi
[ -x "$BASE" ] || { echo "base binary not executable: $BASE" >&2; exit 2; }
[ -x "$CUR" ] || { echo "current binary not executable: $CUR" >&2; exit 2; }

BVER="$("$BASE" --version 2>/dev/null | head -1 || echo unknown)"
CVER="$("$CUR" --version 2>/dev/null | head -1 || echo unknown)"
echo "base:    $BVER"
echo "current: $CVER"

rows=()
FAILED=0
row() { # row NAME RESULT DETAIL
  rows+=("| $1 | $2 | ${3:-} |")
  [ "$2" = FAIL ] && FAILED=1
}

# --- fixture creation with the base binary (v0.5.2 layout) --------------
newest() { ls -1t "$STORE/sessions" 2>/dev/null | head -n1; }

if "$BASE" record --size 80x24 bash -lc 'echo upgrade-plain-output; sleep 0.2' >/dev/null 2>&1; then
  PLAIN="$(newest)"; row "fixture: plaintext session" PASS "$PLAIN"
else row "fixture: plaintext session" FAIL "record failed"; fi

if "$BASE" record --encrypt --size 80x24 bash -lc 'echo upgrade-enc-output; sleep 0.2' >/dev/null 2>&1; then
  ENC="$(newest)"; row "fixture: encrypted session" PASS "$ENC"
else row "fixture: encrypted session" FAIL "record --encrypt failed"; fi

"$BASE" record --size 80x24 bash -lc 'sleep 2' >/dev/null 2>&1 &
RECPID=$!
sleep 0.7
"$BASE" chapter "Upgrade Chapter" >/dev/null 2>&1; CH_RC=$?
"$BASE" bookmark "Upgrade bookmark" >/dev/null 2>&1; BM_RC=$?
wait "$RECPID"; REC_RC=$?
CHAP="$(newest)"
if [ "$REC_RC" -eq 0 ] && [ "$CH_RC" -eq 0 ] && [ "$BM_RC" -eq 0 ]; then
  row "fixture: chapters + bookmark" PASS "$CHAP"
else
  row "fixture: chapters + bookmark" FAIL "record=$REC_RC chapter=$CH_RC bookmark=$BM_RC"
fi

# A fake GitHub PAT that the built-in secret rules must find and redact
# (the ghp_ rule wants at least 20 characters after the prefix).
FAKE_GHP="ghp_$(printf 'a%.0s' {1..18})$(printf '0%.0s' {1..18})"
if "$BASE" record --size 80x24 bash -lc "echo \"token $FAKE_GHP\"; sleep 0.2" >/dev/null 2>&1; then
  RED="$(newest)"; row "fixture: redaction target" PASS "$RED"
else row "fixture: redaction target" FAIL "record failed"; fi

# A recorder killed mid-session: the lifecycle stays `recording`. Start it
# in the background, kill -9 it (a crash), and reap it so bash prints no
# job notice.
"$BASE" record --size 80x24 bash -lc 'sleep 5' >/dev/null 2>&1 &
RCKILL=$!
sleep 1.5
kill -9 "$RCKILL" 2>/dev/null
wait "$RCKILL" 2>/dev/null || true
INT="$(newest)"
row "fixture: interrupted session" PASS "$INT"

echo "fixtures: plain=$PLAIN enc=$ENC chap=$CHAP redact=$RED interrupted=$INT"

# Freeze the on-disk state the upgrade must preserve. The lock files are
# excluded: the new lock protocol legitimately rewrites their marker.
freeze() {
  ( cd "$1" && find . -type f ! -name '.session.lock' ! -name '.lock-selftest' | LC_ALL=C sort | xargs -r sha256sum )
}

# A preservation violation is a file that existed before the read-only
# operations and is now gone or changed, or a new file that is not a
# derived/scratch artifact.
check_preserved() { # check_preserved BEFORE AFTER
  local before=$1 after=$2 h p ah
  local violations=0
  while read -r h p; do
    ah="$(awk -v p="$p" '$2==p {print $1; exit}' "$after" 2>/dev/null)"
    if [ -z "$ah" ]; then
      echo "    missing: $p"
      violations=1
    elif [ "$ah" != "$h" ]; then
      echo "    changed: $p"
      violations=1
    fi
  done < <(awk '{print $1, $2}' "$before")
  while read -r p; do
    case "$p" in
      ./frames/*|*.tmp-*|./sessions/*/.session.lock|./sessions/*/.lock-selftest) : ;;
      *) echo "    unexpected new file: $p"; violations=1 ;;
    esac
  done < <(awk 'NR==FNR {seen[$2]; next} !($2 in seen) {print $2}' "$before" "$after")
  [ "$violations" -eq 0 ]
}

MAN_BEFORE="$TMPD/manifest-plain.before"
MAN_AFTER="$TMPD/manifest-plain.after"
freeze "$STORE/sessions/$PLAIN" > "$MAN_BEFORE"

# --- capability re-run with the current binary --------------------------
run() { # run NAME -- cmd...
  local name=$1; shift
  if "$@" >/dev/null 2>&1; then row "$name" PASS ""; else row "$name" FAIL "command failed"; fi
}

run "current: doctor" "$CUR" doctor
run "current: list" "$CUR" list
run "current: inspect (plaintext)" "$CUR" inspect "$PLAIN"
run "current: search" "$CUR" search upgrade-plain-output
run "current: stats" "$CUR" stats "$PLAIN"

# Read-only operations: the session's files must stay byte-identical.
run "current: render cast" "$CUR" render "$PLAIN" --cast --out "$OUT"
run "current: render markdown" "$CUR" render "$PLAIN" --md --out "$OUT"
run "current: render json" "$CUR" render "$PLAIN" --export-json --out "$OUT"
run "current: render web" "$CUR" render "$PLAIN" --web --out "$OUT"
run "current: play (fast)" "$CUR" play "$PLAIN" --fast

freeze "$STORE/sessions/$PLAIN" > "$MAN_AFTER"
if check_preserved "$MAN_BEFORE" "$MAN_AFTER"; then
  row "data preserved (read-only)" PASS ""
else
  row "data preserved (read-only)" FAIL "read-only operations rewrote session data"
fi

# Findings exit 1: the fixture token must be found before redaction, and
# the post-redaction inspect below (exit 0) proves it is gone.
if "$CUR" inspect "$RED" >/dev/null 2>&1; then
  row "current: inspect finds the fixture token" FAIL "no finding before redaction"
else
  INSPECT_RC=$?
  if [ "$INSPECT_RC" -eq 1 ]; then
    row "current: inspect finds the fixture token" PASS ""
  else
    row "current: inspect finds the fixture token" FAIL "inspect exited $INSPECT_RC"
  fi
fi
run "current: redact (v0.5.2 session)" "$CUR" redact "$RED" --secret --yes
run "current: inspect after redact" "$CUR" inspect "$RED"
run "current: render encrypted (key usable)" "$CUR" render "$ENC" --cast --out "$OUT"
# The killed recorder is provably dead: --force lets recover finalize it,
# and the report must show that it actually changed the session.
REC_JSON="$("$CUR" recover "$INT" --force --json 2>/dev/null || true)"
case "$REC_JSON" in
  *'"changed":true'*) row "current: recover (interrupted)" PASS "" ;;
  *) row "current: recover (interrupted)" FAIL "recovery changed nothing: ${REC_JSON:-no output}" ;;
esac
run "current: validate recovered" "$CUR" validate "$INT"

# Existing permissions must survive the upgrade.
if [ "$(uname -s)" = Linux ]; then
  SMODE="$(stat -c '%a' "$STORE" 2>/dev/null)"
  KMODE="$(stat -c '%a' "$STORE/key" 2>/dev/null)"
  if [ "$SMODE" = 700 ] && [ "$KMODE" = 600 ]; then
    row "permissions preserved" PASS "store 700, key 600"
  else
    row "permissions preserved" FAIL "store=${SMODE:-missing} key=${KMODE:-missing}"
  fi
fi

echo
echo "screendoc upgrade-compat - $(uname -s) $(uname -m)"
echo
echo "| check | result | detail |"
echo "|---|---|---|"
printf '%s\n' "${rows[@]}"
echo
if [ "$FAILED" -ne 0 ]; then
  echo "upgrade-compat: FAILED" >&2
  exit 1
fi
echo "upgrade-compat: all checks passed"
