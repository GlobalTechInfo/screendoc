#!/usr/bin/env bash
# Tests for scripts/release-preflight.sh: a release must fail before tagging
# on a dirty tree (untracked, staged or unstaged), a version mismatch, a
# missing changelog entry or an existing tag.
#
# Usage: scripts/release-tests.sh   (run in CI by the `scripts` job)
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
PREFLIGHT="$HERE/release-preflight.sh"

pass=0
fail=0
check() { # check NAME EXPECTED_EXIT -- command...
  local name=$1 expected=$2
  shift 3
  "$@" >/dev/null 2>&1
  local got=$?
  if [ "$got" -eq "$expected" ]; then
    pass=$((pass + 1))
  else
    echo "FAIL  $name (exit $got, want $expected)"
    fail=$((fail + 1))
  fi
}

check_msg() { # check_msg NAME EXPECTED_EXIT MESSAGE -- command...
  local name=$1 expected=$2 msg=$3
  shift 4
  local out got
  out="$("$@" 2>&1 >/dev/null)"
  got=$?
  if [ "$got" -eq "$expected" ] && printf '%s' "$out" | grep -qF "$msg"; then
    pass=$((pass + 1))
  else
    echo "FAIL  $name (exit $got, want $expected; message '$msg' not in: $out)"
    fail=$((fail + 1))
  fi
}

# A minimal repository in the shape the preflight expects.
mkrepo() {
  local d
  # Never continue with an empty path: every later command would then
  # operate on the current repository.
  d="$(mktemp -d)" || { echo "error: cannot create a temporary directory" >&2; exit 2; }
  [ -n "$d" ] || { echo "error: empty temporary directory" >&2; exit 2; }
  git -C "$d" init -q -b main
  git -C "$d" config user.email t@example.com
  git -C "$d" config user.name t
  printf '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "1.2.3"\n' > "$d/Cargo.toml"
  printf '# CHANGELOG\n\n## [1.2.3] - 2026-01-01\n\n- initial.\n' > "$d/CHANGELOG.md"
  # The docs gate is required; a stub keeps these tests about the release checks.
  mkdir -p "$d/scripts"
  printf '#!/usr/bin/env bash\nexit 0\n' > "$d/scripts/docs-check.sh"
  chmod +x "$d/scripts/docs-check.sh"
  git -C "$d" add -A
  git -C "$d" commit -qm init
  # A real (local) origin: the preflight requires one.
  git init -q --bare "$d-remote"
  git -C "$d" remote add origin "$d-remote"
  echo "$d"
}

GUARD="$HERE/formula-guard.sh"
check "guard: newer tag proceeds" 0 -- "$GUARD" 0.5.3 0.5.2
check "guard: older tag is refused" 3 -- "$GUARD" 0.5.2 0.5.3
check "guard: a prerelease is below its release" 3 -- "$GUARD" 0.5.3-rc1 0.5.3
check "guard: a release beats its prerelease" 0 -- "$GUARD" 0.5.3 0.5.3-rc1
check "guard: equal is refused" 3 -- "$GUARD" 0.5.3 0.5.3
check "guard: equal prerelease is refused" 3 -- "$GUARD" 0.5.3-rc1 0.5.3-rc1
check "guard: numeric, not lexicographic" 0 -- "$GUARD" 0.10.0 0.9.9
check "guard: numeric prerelease compares numerically" 0 -- "$GUARD" 0.5.3-10 0.5.3-9
check "guard: numeric prerelease below is refused" 3 -- "$GUARD" 0.5.3-9 0.5.3-10
check "guard: dot-separated identifiers compare one by one" 0 -- "$GUARD" 0.5.3-2 0.5.3-1.1
check "guard: dot-separated identifiers, older is refused" 3 -- "$GUARD" 0.5.3-1.1 0.5.3-2
check "guard: huge numeric identifiers are unbounded" 0 -- "$GUARD" 0.5.3-9223372036854775808 0.5.3-9223372036854775807
check "guard: huge numeric identifiers, older is refused" 3 -- "$GUARD" 0.5.3-9223372036854775807 0.5.3-9223372036854775808
check "guard: text prerelease order" 0 -- "$GUARD" 0.5.3-rc2 0.5.3-rc1
check "guard: numeric identifier sorts below alphanumeric" 3 -- "$GUARD" 0.5.3-1 0.5.3-alpha
check "guard: usage error" 2 -- "$GUARD" 1.2.3
check "guard: v-prefixed forms" 0 -- "$GUARD" v0.6.0 v0.5.3-rc1

d="$(mkrepo)"
check "clean tree passes" 0 -- "$PREFLIGHT" 1.2.3 "$d"
check "leading v accepted" 0 -- "$PREFLIGHT" v1.2.3 "$d"
check "invalid tag rejected" 1 -- "$PREFLIGHT" banana "$d"
# Isolated from the changelog check: the notes for 9.9.9 exist, the version does not.
printf '# CHANGELOG\n\n## [1.2.3] - 2026-01-01\n\n## [9.9.9] - 2026-01-02\n' > "$d/CHANGELOG.md"
git -C "$d" commit -qam "notes for 9.9.9"
check_msg "version mismatch blocks" 1 'expected `9.9.9`' -- "$PREFLIGHT" 9.9.9 "$d"
git -C "$d" checkout -q -- CHANGELOG.md
check "not a repo rejected" 1 -- "$PREFLIGHT" 1.2.3 "$(mktemp -d)"

touch "$d/extra.txt"
check "untracked file blocks" 1 -- "$PREFLIGHT" 1.2.3 "$d"
rm "$d/extra.txt"

echo x > "$d/a"
git -C "$d" add a
check "staged change blocks" 1 -- "$PREFLIGHT" 1.2.3 "$d"
git -C "$d" reset -q
rm "$d/a"

echo x >> "$d/CHANGELOG.md"
check "unstaged change blocks" 1 -- "$PREFLIGHT" 1.2.3 "$d"
git -C "$d" checkout -- CHANGELOG.md

git -C "$d" tag v1.2.3
check "existing local tag blocks" 1 -- "$PREFLIGHT" 1.2.3 "$d"
git -C "$d" tag -d v1.2.3 >/dev/null

sed -i 's/## \[1.2.3\]/## [0.0.1]/' "$d/CHANGELOG.md"
git -C "$d" commit -qam "no release notes"
check "missing changelog entry blocks" 1 -- "$PREFLIGHT" 1.2.3 "$d"
# Restore the notes so the member test below cannot pass for this reason.
sed -i 's/## \[0.0.1\]/## [1.2.3]/' "$d/CHANGELOG.md"
git -C "$d" commit -qam "restore notes"

mkdir -p "$d/crates/x"
printf '[package]\nname = "x"\nversion = "0.0.9"\n' > "$d/crates/x/Cargo.toml"
git -C "$d" add -A
git -C "$d" commit -qm member
check_msg "member version mismatch blocks" 1 'has version `0.0.9`' -- "$PREFLIGHT" 1.2.3 "$d"
# Restore it, or the later tests would fail for this reason too.
rm -rf "$d/crates/x"
git -C "$d" add -A
git -C "$d" commit -qm "restore member"

# The checker-mode change must be committed, or the dirty-tree check fires.
chmod -x "$d/scripts/docs-check.sh"
git -C "$d" add -A
git -C "$d" commit -qm "non-executable checker"
check_msg "missing docs checker blocks" 1 'docs-check.sh is missing or not executable' -- "$PREFLIGHT" 1.2.3 "$d"
chmod +x "$d/scripts/docs-check.sh"
git -C "$d" add -A
git -C "$d" commit -qm "restore checker"

git -C "$d" remote remove origin
check_msg "missing origin blocks" 1 'no git remote' -- "$PREFLIGHT" 1.2.3 "$d"

rm -rf "$d" "$d-remote"
echo "release preflight: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
