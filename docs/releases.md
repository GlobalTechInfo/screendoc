# Releases, upgrades and migrations

## Where release notes live

[`CHANGELOG.md`](https://github.com/GlobalTechInfo/screendoc/blob/main/CHANGELOG.md) is the canonical, human-readable release
notes file, following [Keep a Changelog](https://keepachangelog.com/) and
Semantic Versioning. Every release has an entry; the GitHub release page
mirrors it.

Each entry covers:

- user-visible features, fixes and security changes;
- breaking changes, deprecations and removed options;
- minimum supported Rust version and platform changes;
- session/storage/event format changes and what they mean for old data;
- upgrade instructions, and rollback limitations;
- known issues and workarounds.

## Versioning

- Versions are SemVer (`v0.5.2`); while the project is `0.x`, a minor bump
  may contain breaking CLI changes (always listed in the changelog).
- The public session format has its own version (`event_schema` in
  `meta.json`, documented in [event-schema.md](event-schema.md)) that is
  independent of the binary version. Additive format changes keep the
  version; incompatible ones bump it.

## Upgrading

1. Read the changelog entry for the new version.
2. Install over the old binary (installers replace it; `cargo install`
   updates it).
3. Existing sessions keep working: the current binary reads the current
   and the previous schema version, and legacy encrypted files
   (`SDOC1ENC`) remain readable.

## Rollback limitations

- **Key file restrictions:** the key must be a regular file with
  owner-only permissions; symlinked keys and a symlinked data root are
  rejected (move the real directory into place instead of linking it).
- **Encrypted files are forward-only.** A newer release writes
  `SDOC2ENC` logs; an older release that only knows `SDOC1ENC` cannot read
  them. Export the data you need (cast/Markdown/JSON) *before* rolling
  back a binary, or keep the newer binary for reading.
- **No automatic migration is ever claimed to be reversible** unless the
  reverse path is tested; the changelog says explicitly which migrations
  can be undone and which cannot.
- Metadata added by a newer release (`lifecycle`, `event_schema`, `git`,
  …) is ignored by older readers - downgrading is safe for *plaintext*
  sessions, but old binaries may drop those fields when they rewrite
  `meta.json`.

## Migration policy

- No silent in-place format migration: a session written by an old version
  is read as-is (legacy reader path).
- If a future version stops reading an old format, the release notes say
  so, ship a migration command, and keep fixtures for both versions.
- Recovery (`screendoc recover`) repairs interrupted sessions from
  authenticated data only; it never fabricates content.

## Security fixes

Security issues are disclosed privately first ([SECURITY.md](https://github.com/GlobalTechInfo/screendoc/blob/main/SECURITY.md)).
A security release describes impact and remediation without publishing
exploit details, and credits the reporter unless they prefer otherwise.

## Verifying a release artifact

Every release publishes `SHA256SUMS`, per-artifact `.sha256` files and the
`PGP-KEY.asc` public key; detached `.asc` signatures are published when the
release was signed (the release workflow signs when its signing key is
configured). Download what you want
to verify and check it:

```sh
REL=https://github.com/GlobalTechInfo/screendoc/releases/download/v0.6.1
ARTIFACT=screendoc-x86_64-unknown-linux-gnu.tar.gz   # any published asset
curl -fsSLO "$REL/SHA256SUMS"
curl -fsSLO "$REL/$ARTIFACT"
sha256sum --ignore-missing -c SHA256SUMS

# When the release is signed (SHA256SUMS.asc is published):
curl -fsSLO "$REL/SHA256SUMS.asc"
curl -fsSLO https://raw.githubusercontent.com/GlobalTechInfo/screendoc/main/PGP-KEY.asc
gpg --import PGP-KEY.asc
gpg --verify SHA256SUMS.asc SHA256SUMS
```

An unsigned release (no `.asc` assets) can only be verified by checksum;
the release notes say when that is the case.

Windows has no `sha256sum` by default: compare with
`certutil -hashfile <file> SHA256` against the value in `SHA256SUMS`.

The **Homebrew formula backfill** is automated by the release workflow, but
in this repository the Actions bot is blocked from opening pull requests: the
workflow pushes the `chore/homebrew-formula-v<version>` branch and a
maintainer must open and merge that PR (the formula on main is intentionally
one release behind).

## Release checklist (maintainers)

Before tagging `v*`:

- [ ] `CHANGELOG.md` has an entry for the version (features, fixes,
      breaking changes, migration notes, known issues).
- [ ] `Cargo.toml` version matches the tag.
- [ ] `cargo fmt --check`, `cargo lint`, `cargo test --workspace` pass.
- [ ] `UPDATE_CLI_REF=1 cargo test -p screendoc --test cli_reference` was
      run if the CLI changed (`docs/cli-reference.md` committed).
- [ ] `scripts/docs-check.sh` passes (links and referenced files).
- [ ] `scripts/release-smoke.sh` was run on each target environment and
      the results are recorded (see [release-validation.md](release-validation.md)).
- [ ] `scripts/license-audit.sh` was run if dependencies changed.
- [ ] The docs state which version they describe.
- [ ] `scripts/release.sh <version>` tags and pushes; the `release`
      workflow builds and publishes.
