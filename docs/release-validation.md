# Release artifact validation

Runtime validation on the real target environments - cross-compilation is
not validation. Every release records the smoke-test results below, or
states the exceptions explicitly.

## Automated part

On each environment, run the installed binary through:

```sh
scripts/release-smoke.sh --out smoke-<platform>.md
```

It uses an isolated temporary store (never your real one) and prints a
Markdown table: doctor, wrapper recording, validate/inspect/stats, cast /
Markdown / JSON / web exports, GIF when ffmpeg is present, an encrypted
round-trip that checks the `SDOC2ENC` magic at rest, and the tmux
workflow (record a pane, stop it, verify the plaintext capture was
removed). `FAIL` counts as a failure; `SKIP` lines carry their reason.

## Environment matrix

| environment | how | validates |
|---|---|---|
| Linux x86_64 (glibc) | release tarball / `.deb` | the default build, pty wrapper |
| Linux aarch64 | release tarball / `.deb` | arm64 on real hardware or emulated CI |
| Linux musl static | `scripts/build-static.sh` output | no glibc dependency |
| macOS arm64 + x86_64 | tarball | macOS pty, codesign-free run |
| Windows MSVC | the `.zip`, PowerShell installer | native shell recording, ACLs (`screendoc doctor`) |
| Termux (Android aarch64) | the one-line installer | `$PREFIX` handling, static build |
| tmux workflow | any host with tmux | `record --tmux`, `stop`, capture cleanup |
| no-ffmpeg host | any host without ffmpeg | cast/web/Markdown/JSON still work, video fails clearly |

## Manual checks per release

- [ ] Install with the documented method for each platform; confirm
      `screendoc --version` matches the tag.
- [ ] Upgrade over the previous release; existing sessions still list,
      play and export (`screendoc validate <id>` on an old session).
- [ ] Uninstall (`scripts/uninstall.sh`, `uninstall.ps1`, package managers)
      leaves `~/.screendoc` intact unless purge was requested.
- [ ] `screendoc doctor` is green (or explains its warnings).
- [ ] Homebrew formula installs the released version (after the backfill
      PR lands).
- [ ] The sha256 sums and signatures verify (`SHA256SUMS.asc`).
- [ ] tmux and Termux workflows on real environments before claiming full
      support there.

## Recording the results

Paste the smoke table into the GitHub release notes (or link the attached
`smoke-<platform>.md` files) and tick the checklist in `docs/releases.md`.
If an environment could not be tested, say so in the release notes - an
untested platform is an exception, not a pass.
