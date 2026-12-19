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
# Same core: a release beats a prerelease; two prereleases compare by
# SemVer identifier rules.
if [ -z "$vp" ] && [ -n "$mp" ]; then
  exit 0
fi
if [ -n "$vp" ] && [ -z "$mp" ]; then
  exit 3
fi
if [ -z "$vp" ]; then
  exit 3 # identical
fi
# Both carry a prerelease. SemVer compares dot-separated identifiers:
# numeric identifiers compare numerically (and sort below alphanumeric
# ones), alphanumerics compare in ASCII order, and a longer identifier set
# wins when every shared identifier is equal.
#
# Numeric identifiers are unbounded in SemVer, so they are never converted
# to shell integers: leading zeros are stripped, then the longer digit
# string is the greater number and equal lengths compare as ASCII.
is_num() { case "$1" in '' | *[!0-9]*) return 1 ;; *) return 0 ;; esac; }
strip_zeros() {
  local s="$1"
  while [ "${#s}" -gt 1 ] && [ "${s:0:1}" = 0 ]; do s="${s:1}"; done
  printf '%s' "$s"
}
# Print lt, eq or gt for one identifier pair.
cmp_id() {
  local x="$1" y="$2"
  if is_num "$x" && is_num "$y"; then
    x="$(strip_zeros "$x")"
    y="$(strip_zeros "$y")"
    if [ "${#x}" -lt "${#y}" ]; then echo lt; return; fi
    if [ "${#x}" -gt "${#y}" ]; then echo gt; return; fi
  elif is_num "$x"; then
    echo lt; return # numeric sorts below alphanumeric
  elif is_num "$y"; then
    echo gt; return
  fi
  if [[ "$x" < "$y" ]]; then echo lt;
  elif [[ "$x" > "$y" ]]; then echo gt;
  else echo eq; fi
}

IFS=. read -r -a va <<< "$vp"
IFS=. read -r -a ma <<< "$mp"
n=${#va[@]}
[ "${#ma[@]}" -lt "$n" ] && n=${#ma[@]}
for ((i = 0; i < n; i++)); do
  case "$(cmp_id "${va[i]}" "${ma[i]}")" in
    gt) exit 0 ;;
    lt) exit 3 ;;
  esac
done
# The shared identifiers are equal: the longer identifier set is newer.
[ "${#va[@]}" -gt "${#ma[@]}" ] && exit 0
exit 3
