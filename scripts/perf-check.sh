#!/usr/bin/env bash
# Performance and soak check: synthesize a 30-minute session, import it,
# render the cast, and verify wall time + peak RSS stay within budget.
#
# Usage: scripts/perf-check.sh   (builds release first if missing)
#   PERF_OUT=/path            redirect the synthetic cast (default: tmp)
set -u
cd "$(dirname "$0")/.." || exit 1

BIN=${BIN:-target/release/screendoc}
[ -x "$BIN" ] || { command cargo build --release 2>&1 | tail -1; }
[ -x "$BIN" ] || { echo "missing $BIN"; exit 2; }

WORK=${PERF_OUT:-$(mktemp -d /tmp/sdoc-perf-XXXXXX)}
CAST="$WORK/soak30m.cast"

# 30 minutes at 5 events/s = 9000 events, plus a resize every 30 s.
python3 - "$CAST" <<'EOF'
import sys
out = open(sys.argv[1], "w")
out.write('{"version":2,"width":120,"height":30}\n')
for i in range(9000):
    t = i * 0.2
    out.write('[%.3f,"o","soak heartbeat line %05d with a little padding text\\r\\n"]\n' % (t, i))
    if i % 150 == 0:
        out.write('[%.3f,"r","100x40"]\n' % t)
out.close()
EOF
echo "synthesized $(du -h "$CAST" | cut -f1) cast: 9000 events + 60 resizes (~30 min)"

HOME_ISOLATE=$(mktemp -d "$WORK/home-XXXXXX")
export HOME="$HOME_ISOLATE"
# An inherited SCREENDOC_DATA_ROOT would move the CLI's store away from the
# one this script inspects: pin both to the isolated directory.
export SCREENDOC_DATA_ROOT="$HOME_ISOLATE/.screendoc"
STORE="$SCREENDOC_DATA_ROOT"

# --- import ---
start=$EPOCHREALTIME
ID=$("$BIN" import "$CAST" --json | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
rc=$?
end=$EPOCHREALTIME
if [ $rc -ne 0 ]; then echo "FAIL import"; exit 1; fi
echo "import: $(python3 -c "print(f'{$end - $start:.1f}s')")  (session $ID)"

# --- render cast (the full read+serialize+write pass) ---
OUTDIR="$WORK/out"
start=$EPOCHREALTIME
"$BIN" render "$ID" --cast --out "$OUTDIR" >/dev/null
rc=$?
end=$EPOCHREALTIME
if [ $rc -ne 0 ]; then echo "FAIL render-cast"; exit 1; fi
echo "render-cast: $(python3 -c "print(f'{$end - $start:.1f}s')")  ($(du -h "$OUTDIR/$ID.cast" | cut -f1))"

# --- peak RSS of the render path (child's ru_maxrss via python) ---
RSS=$(python3 - "$BIN" "$ID" "$OUTDIR" <<'EOF'
import resource, subprocess, sys
subprocess.run([sys.argv[1], "render", sys.argv[2], "--cast", "--out", sys.argv[3]],
               stdout=subprocess.DEVNULL)
print(int(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss))
EOF
)
echo "peak rss: ${RSS:-?} KB"

# --- large-store workloads: many sessions + large journals ---------------
# Each measurement runs in its own python process (ru_maxrss of children is
# per process, so a fresh one gives this command's peak RSS).
FAIL=0
LAST_KB=""
LAST_S=""
measure() { # measure NAME -- cmd...
  local name=$1; shift
  local out
  out=$(python3 - "$@" <<'PY'
import resource, subprocess, sys, time
t = time.monotonic()
r = subprocess.run(sys.argv[1:], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
dt = time.monotonic() - t
print(f"{dt:.2f} {resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss} {r.returncode}")
PY
)
  LAST_S=$(echo "$out" | cut -d' ' -f1)
  LAST_KB=$(echo "$out" | cut -d' ' -f2)
  local rc
  rc=$(echo "$out" | cut -d' ' -f3)
  # ru_maxrss is KiB on Linux, bytes on macOS: normalize to KiB.
  [ "$(uname -s)" = Darwin ] && LAST_KB=$((LAST_KB / 1024))
  echo "$name: ${LAST_S}s  $((LAST_KB / 1024)) MB  (rc $rc)"
  # Commands with a "result" exit code (diff: 1 = differences) set
  # MEASURE_MAX_RC for that call.
  { [ "$rc" -ge 0 ] && [ "$rc" -le "${MEASURE_MAX_RC:-0}" ]; } \
    || { echo "FAIL: $name exited $rc"; FAIL=1; }
}

budget() { # budget NAME MAX_SECONDS MAX_RSS_KB
  awk -v s="$LAST_S" -v m="$2" 'BEGIN { exit !(s <= m) }' ||
    { echo "FAIL: $1 took ${LAST_S}s > ${2}s"; FAIL=1; }
  [ "$LAST_KB" -le "$3" ] ||
    { echo "FAIL: $1 peak RSS ${LAST_KB}KB > ${3}KB"; FAIL=1; }
}

# Many small sessions: the list/browse store scan.
SMALL="$WORK/small.cast"
printf '{"version":2,"width":40,"height":8}\n[0.0,"o","hello"]\n' > "$SMALL"
N=120
for i in $(seq 1 "$N"); do
  "$BIN" import "$SMALL" >/dev/null 2>&1 || { echo "FAIL import $i"; FAIL=1; break; }
done
COUNT=$(ls "$STORE/sessions" | wc -l | tr -d ' ')
echo "store: $COUNT sessions"

# One large journal: 20k command events, appended in the documented schema
# and then validated *by the product*, so the fixture itself is checked.
"$BIN" record --size 100x30 bash -lc 'seq 1 20000' >/dev/null 2>&1 \
  || { echo "FAIL record big"; FAIL=1; }
BIGID=$(ls -t "$STORE/sessions" | head -n1)
OTHER=$(ls -t "$STORE/sessions" | sed -n 2p)
python3 - "$STORE/sessions/$BIGID/events.jsonl" <<'PY'
import json, sys
path = sys.argv[1]
last = 0
with open(path) as f:
    for line in f:
        try:
            ev = json.loads(line)
        except ValueError:
            continue
        last = max(last, ev.get("at_ms", 0))
with open(path, "a") as f:
    for i in range(20000):
        f.write(json.dumps({
            "e": "command", "at_ms": last + i * 5, "seq": 100000 + i,
            "exit_code": 0 if i % 7 else 1, "command": f"step {i}",
        }) + "\n")
PY
BIGSIZE=$(du -sh "$STORE/sessions/$BIGID" 2>/dev/null | cut -f1)
echo "large session: $BIGID ($BIGSIZE)"
if ! "$BIN" validate "$BIGID" >/dev/null 2>&1; then
  echo "FAIL: the large fixture does not validate"; FAIL=1
fi
NCMDS=$("$BIN" insights "$BIGID" --json 2>/dev/null \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["total_commands"])' 2>/dev/null || echo 0)
echo "large journal: $NCMDS commands"
[ "${NCMDS:-0}" -ge 20000 ] || { echo "FAIL: the large fixture has only $NCMDS commands"; FAIL=1; }

# Each workload separately. The list scan also serves browse pagination
# (the browser's data path is sdoc-core's list_sessions over the same store).
measure "list ($COUNT sessions, json)" "$BIN" list --json
budget "list" 3 409600
measure "search (all sessions)" "$BIN" search cmd
budget "search" 5 409600
measure "insights (large journal)" "$BIN" insights "$BIGID" --json
budget "insights" 3 409600
# An encrypted journal must not be faster by skipping decryption: 100
# chapter events written through the encrypted writer.
"$BIN" record --size 100x30 --encrypt bash -lc 'seq 1 5000' >/dev/null 2>&1 \
  || { echo "FAIL record encrypted"; FAIL=1; }
ENCID=$(ls -t "$STORE/sessions" | head -n1)
for i in $(seq 1 100); do
  "$BIN" chapter "perf $i" --session "$ENCID" >/dev/null 2>&1 || true
done
measure "insights (encrypted journal)" "$BIN" insights "$ENCID" --json
budget "insights (encrypted journal)" 3 409600

MEASURE_MAX_RC=1 # diff exits 1 when they differ: that is the result
measure "diff (pair)" "$BIN" diff "$BIGID" "$OTHER" --output --json
MEASURE_MAX_RC=0
budget "diff" 5 409600

# The browser's data path (list_sessions, including the per-session tag
# lookups) is measured over real HTTP, not only through `list`.
"$BIN" browse --port 0 > "$WORK/browse.log" 2>&1 &
BPID=$!
BURL=""
for _ in $(seq 1 50); do
  BURL=$(sed -n 's/.*\(http:\/\/127\.0\.0\.1:[0-9]*\).*/\1/p' "$WORK/browse.log" | head -n1)
  [ -n "$BURL" ] && break
  sleep 0.1
done
if [ -n "$BURL" ]; then
  BROWSE_S=$(python3 - "$BURL" <<'PY'
import sys, time, urllib.request
t = time.monotonic()
try:
    with urllib.request.urlopen(sys.argv[1] + "/api/sessions?page_size=50", timeout=10) as r:
        r.read()
except Exception as e:  # a failed request is a failed check
    print(e, file=sys.stderr)
    raise SystemExit(1)
print(f"{time.monotonic() - t:.2f}")
PY
) || { echo "FAIL: the browse request failed"; FAIL=1; BROWSE_S=0; }
  # Peak RSS of the server itself (Linux; other hosts skip that check).
  BROWSE_KB=$(awk '/VmHWM/{print $2}' "/proc/$BPID/status" 2>/dev/null || echo 0)
  echo "browse api (page): ${BROWSE_S}s  $((BROWSE_KB / 1024)) MB"
  awk -v s="$BROWSE_S" 'BEGIN { exit !(s <= 3) }' ||
    { echo "FAIL: browse api took ${BROWSE_S}s > 3s"; FAIL=1; }
  if [ "$BROWSE_KB" -gt 0 ]; then
    [ "$BROWSE_KB" -le 409600 ] ||
      { echo "FAIL: browse api peak RSS ${BROWSE_KB}KB > 409600KB"; FAIL=1; }
  fi
else
  echo "FAIL: the browse server did not start"
  FAIL=1
fi
kill -TERM "$BPID" 2>/dev/null || true
wait "$BPID" 2>/dev/null || true

# --- budgets (loose, measured baselines; see docs/release-validation.md) ---
if [ -n "${RSS:-}" ]; then
  [ "$RSS" -gt 409600 ] && { echo "FAIL: peak RSS ${RSS}KB > 409600KB (400MB)"; FAIL=1; }
fi
rm -rf "$WORK"
[ $FAIL -eq 0 ] && echo "perf: within budget"
exit $FAIL
