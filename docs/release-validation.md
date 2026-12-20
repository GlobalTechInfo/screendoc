# Release artifact validation

Runtime validation on the real target environments - cross-compilation is
not validation. Every release records the smoke-test results below, or
states the exceptions explicitly.

## Automated part

On each environment, run the installed binary through:

```sh
scripts/release-smoke.sh --out smoke-<platform>.md
```

It uses an isolated temporary store (`SCREENDOC_DATA_ROOT`, never your real
one) and prints a Markdown table. **Required** checks (a `FAIL` fails the
script):

- doctor, wrapper recording
- validate / inspect / stats of the recorded session
- cast, Markdown, JSON and web exports
- the encrypted round-trip: the artifact must exist, be non-empty, start
  with the `SDOC2ENC` header, and decrypt to the recorded fixture text
- tmux workflow: record a pane, `stop` it, and verify the plaintext capture
  was removed (tmux is required where it is installed; a host without tmux
  records a `SKIP` as an explicit exception, and a broken tmux server is a
  `FAIL`)

**Optional** checks report `SKIP` with their reason (e.g. GIF export when
ffmpeg is absent). Required checks are never skipped.

## Environment matrix

| target | how | validated on |
|---|---|---|
| Debian/Ubuntu x86_64 (glibc) | release tarball / `.deb` | every release (smoke report + `upgrade-compat` output recorded) |
| Linux aarch64 | release tarball / `.deb` | real hardware or a documented emulated target; otherwise an exception |
| Linux musl static | `scripts/build-static.sh` output | a compatible musl environment; otherwise an exception |
| macOS arm64 / x86_64 | release tarball | a real Mac (manual: doctor, recording, render, lock contention); otherwise an exception |
| Windows x86_64 | the `.zip`, PowerShell installer | a real Windows machine (manual: doctor, recording, ACL + lock contention checks); otherwise an exception |
| Termux Android aarch64 | the one-line installer | a real Termux device (manual); Termux support is only claimed for a release once recorded |
| Homebrew | `brew install screendoc` | a supported Homebrew host: install, `--version`, `brew test` (the formula's live URL/checksums are verified in CI every push) |
| tmux workflow | any host with tmux | automated in the smoke script |
| no-ffmpeg host | any host without ffmpeg | non-video exports pass, video fails clearly |

CI runners (Linux/macOS/Windows) run the full test suites; they do not
replace installing and exercising the published artifact on real targets.
A target that was not exercised is recorded as `NOT TESTED` (never
implied to pass).

## Upgrade compatibility (v0.5.2 -> this release)

`scripts/upgrade-compat.sh` uses this tree's binary, creates a fixture store with
the released v0.5.2 binary (plaintext, encrypted, chapters/bookmarks, a
redaction target, an interrupted session), then re-runs the supported
read and export operations against that store with the new binary:
doctor, list, inspect, fast playback, cast/Markdown/JSON/web rendering,
redact followed by a clean inspection, encrypted-session export, and
recovery of the interrupted session (which must report a change), then
validate. It fails if read-only operations rewrite a session's files
(byte-for-byte, on the plaintext fixture), if the encryption key or
permissions stop working, or if any operation regresses. It runs in CI on
Linux; record its output in the release notes.

```sh
cargo build                          # the script does not build the tree
scripts/upgrade-compat.sh --current ./target/debug/screendoc
```

## Downgrade behavior

The on-disk store layout did not change in this release; a v0.5.3 store is
readable by v0.5.2 (sessions, keys, encryption and recovery all remain
compatible). The only new persistent artifact is the lock-file marker,
which is lock state, not session data.

Downgrading is therefore data-safe, **but running an older and a newer
screendoc concurrently against one store is not safe in either
direction**: the two lock generations do not mutually exclude each other
(the new build refuses a live older lock file; an older build does not
know about the marker). Stop every screendoc process (recordings, hooks,
automation) before switching the installed version, then start it again.

Stopping the processes is not enough on its own: the new build leaves its
`.session.lock` marker file behind (release does not delete it), and a
v0.5.2 writer treats an existing lock file as held unless it is older
than 300 seconds - otherwise it waits 10 seconds and fails. So either wait
for the marker to age out, or, with every screendoc process stopped,
delete the leftover markers before starting the older version. Confirm the
effective store first (`${SCREENDOC_DATA_ROOT:-$HOME/.screendoc}`) and
clean that one:

```sh
STORE="${SCREENDOC_DATA_ROOT:-$HOME/.screendoc}"
find "$STORE/sessions" -name .session.lock -delete
```

The markers are lock state only; deleting them loses no session data.

## Mixed-version lock policy

Supported rule: **one binary version per store**, with every screendoc
process (recordings, hooks, automation) stopped before switching
versions. Complete mixed-version exclusion is *not* claimed.

What each side does:

- Same version: writers serialize on an advisory OS lock plus an
  in-process gate; the wait is bounded (10 s) with an actionable error.
- Newer build meeting an older lock file (no generation marker): it
  refuses when the file is fresh, when the recorded holder pid is still
  alive, or when no holder can be identified. It reclaims the file only
  when it is older than five minutes *and* the holder pid is provably
  gone. A live holder is never reclaimed because of age.
- Older build meeting a newer marker: v0.5.2 treats the existing file as
  held while it is fresh and otherwise waits or reclaims after the same
  five-minute window, so stop all processes before downgrading.

Recovery when a lock is stuck (the error says so): make sure no
screendoc process is running, then remove the stale lock files and
retry:

```sh
STORE="${SCREENDOC_DATA_ROOT:-$HOME/.screendoc}"
find "$STORE/sessions" -name .session.lock -delete
```

## Performance baselines (v0.7)

`scripts/perf-check.sh` builds a large store (120 small sessions plus a
20k-record journal and an encrypted one) and measures each workload with
wall time and peak RSS, then enforces budgets. Baselines recorded on a
development sandbox:

- list (121 sessions, JSON): 0.00-0.01 s, 13 MiB
- search (all sessions): 0.02 s, 16 MiB
- insights (20k-record journal): 0.02 s, 17 MiB
- insights (encrypted journal): 0.02 s, 17 MiB
- diff (pair): 0.02 s, 17 MiB

The budgets are 3-5 s wall and 400 MiB peak RSS: deliberately loose
(shared runners are noisy) but real. No index is added - nothing measured
is near a budget, so no measurement justifies one.

## Manual checks per release

- [ ] Install with the documented method for each platform; confirm
      `screendoc --version` matches the tag.
- [ ] Upgrade over the previous release; an old session still lists, plays,
      inspects, validates and exports.
- [ ] Uninstall (`scripts/uninstall.sh`, `uninstall.ps1`, package managers)
      leaves `~/.screendoc` intact unless purge was requested.
- [ ] Encrypted sessions stay readable, and invalid/unsealed encrypted logs
      are rejected as intended.
- [ ] `screendoc doctor` is green (or explains its warnings).
- [ ] Homebrew formula points at the released version (after the backfill PR).
- [ ] `SHA256SUMS` verifies, and the signatures too when the release was
      signed (see releases.md).
- [ ] Expected assets exist for the tag (tarballs, `.deb`/`.rpm`, Windows
      zip, `SHA256SUMS`, signatures, SBOM, attestations).

## Recording the results

Paste the smoke table into the GitHub release notes (or attach the
`smoke-<platform>.md` files) and fill this template:

```markdown
## Validation for vX.Y.Z
| target | result | evidence |
|---|---|---|
| Debian x86_64 | PASS | smoke-debian-x86_64.md |
| Windows | NOT TESTED | exception: no Windows machine available |
| Termux | NOT TESTED | exception: Termux support not claimed for this release |

Checksums/signatures: verified | not verified (reason)
Homebrew: formula at vX.Y.Z (backfill PR #N)
```

An untested platform is an exception, never a pass, and support is not
claimed for it in that release.
