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
| Debian/Ubuntu x86_64 (glibc) | release tarball / `.deb` | every release (smoke report recorded) |
| Linux aarch64 | release tarball / `.deb` | real hardware or a documented emulated target; otherwise an exception |
| Linux musl static | `scripts/build-static.sh` output | a compatible musl environment; otherwise an exception |
| macOS arm64 / x86_64 | release tarball | a real Mac (manual); otherwise an exception |
| Windows MSVC | the `.zip`, PowerShell installer | a real Windows machine (manual: doctor, recording, ACL tests run in CI); otherwise an exception |
| Termux Android aarch64 | the one-line installer | a real Termux device (manual); Termux support is only claimed for a release once recorded |
| tmux workflow | any host with tmux | automated in the smoke script |
| no-ffmpeg host | any host without ffmpeg | non-video exports pass, video fails clearly |

CI runners (Linux/macOS/Windows) run the full test suites; they do not
replace installing and exercising the published artifact on real targets.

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
