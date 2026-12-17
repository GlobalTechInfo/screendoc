#!/usr/bin/env bash
# formula-guard: may a Homebrew backfill for VERSION proceed, given the
# version currently on main?
#
# Usage: formula-guard.sh <version> <main-version>
# Exit:  0 = proceed, 3 = do not (main is newer or equal), 2 = bad usage
#
# SemVer precedence, not `sort -V`: a prerelease sorts *below* its stable
# version (0.5.3-rc1 < 0.5.3), while `sort -V` puts it after.
set -euo pipefail
[ $# -eq 2 ] || { echo "usage: $0 <version> <main-version>" >&2; exit 2; }
V="${1#v}"
M="${2#v}"
[ -n "$V" ] && [ -n "$M" ] || { echo "error: empty version" >&2; exit 2; }

core() { printf '%s' "${1%%-*}"; }
pre() { if [ "${1#*-}" = "$1" ]; then printf ''; else printf '%s' "${1#*-}"; fi; }

vc="$(core "$V")"
mc="$(core "$M")"
if [ "$vc" != "$mc" ]; then
  # The numerically greater core wins (`sort -V` is correct for the cores).
  if [ "$(printf '%s\n%s\n' "$vc" "$mc" | sort -V | tail -n1)" = "$vc" ]; then
    exit 0
  fi
  exit 3
fi

vp="$(pre "$V")"
mp="$(pre "$M")"
# Same core: a release beats a prerelease; two prereleases compare as text.
if [ -z "$vp" ] && [ -n "$mp" ]; then
  exit 0
fi
if [ -n "$vp" ] && [ -z "$mp" ]; then
  exit 3
fi
if [ -z "$vp" ]; then
  exit 3 # identical
fi
if [[ "$vp" > "$mp" ]]; then
  exit 0
fi
exit 3
