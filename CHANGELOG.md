# CHANGELOG

All notable changes to this project are documented in this file, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.7.0] - 2026-12-20

### Added

- `screendoc tag`: add/remove/replace/clear user tags on a session, and
  `list --tag` to filter by them. Tags live in the session's own
  `tags.json` (the event log and `meta.json` are never rewritten, so older
  versions keep working); they are normalized, bounded (32 tags of 64
  characters, `[a-z0-9._:-]`), shown and filtered in the browser, and
  never copied into Safe Share bundles.
- `screendoc view`: save/list/show/delete reusable filter views (query,
  tags, status, mode, encryption, sort, date range), one file per view
  under the store root; browse reads them with `?view=<name>` (read-only).
- `screendoc report`: a deterministic, masked investigation report for one
  session or a pair (Markdown or the stable `screendoc-report-v1` JSON),
  with optional notes, artifact digests and `--share` publication through
  Safe Share (the shared report is rebuilt sanitized and masked before
  serialization).
- Browse: tag badges and filter, saved-view selection, date-range
  filters, and a visible warning for damaged tag/view files.
- `ci-record.sh --share` publishes only Safe Share bundles (staged outside
  the upload directory), with a self-test run in CI.
- `scripts/perf-check.sh` measures large-store workloads (many sessions, a
  validated 20k-command journal, an encrypted journal) and the browser's
  HTTP data path, with wall-time and peak-RSS budgets from recorded
  baselines.
- `docs/architecture.md` records the v0.7 capability audit.

### Fixed

- `report` maps errors to its documented exit status (2), and `--json`
  keeps stdout a single JSON document.
- `rm`/`rename` serialize with a running writer (they take the session
  lock; a rename never replaces an existing session).
- A torn cast can no longer be exported by Safe Share, and the browser
  answers invalid ids/tags with 400s instead of 500s.

### Changed

- The mixed-version lock guard is liveness-aware: a foreign lock is
  refused while fresh, while its holder is alive, or when no holder can be
  identified, and reclaimed only when aged and provably dead.

## [0.6.1] - 2026-12-19

### Security

- Mixed-version lock handling is now liveness-aware: a foreign lock file
  is refused when it is fresh, when its holder pid is still alive, or
  when no holder can be identified; it is reclaimed only when it is aged
  *and* the holder is provably gone. The support policy (one version per
  store, with the recovery procedure) is documented in
  `docs/release-validation.md`.

### Fixed

- Safe Share refuses a cast that does not parse (truncated or torn): the
  inspection reports it instead of publishing a partial recording.
- The browser answers an invalid session id with 400 (never echoing it)
  instead of 500.
- `rm`/`rename` serialize with a running writer: they take the session
  lock before deleting or moving the directory.
- `render --chapters` no longer encodes an extra full-session video by
  default; a failed stills pass now fails the export.
- The cast exporter never replaces an existing cast file (the first
  unused name wins).
- Insights: unfinished records get no runtime, `-1` exits are neither
  failures nor passes in comparisons, and detections are reported (and
  warned under `--secrets warn`).
- Search is case-insensitive beyond ASCII; previews are masked before
  truncation; encrypted sessions withhold preview text in the detail
  panel too.
- Share bundles are 0700 on Unix (whatever the umask) and owner-only on
  Windows.
- The web player applies `?t=` after loading, keeps its help toggle
  working from inside the dialog, and reports copy failures with a
  selectable fallback.

### Changed

- Dependencies: `getrandom` 0.4.3 and `windows-sys` 0.101.0 (the
  dependabot PRs are superseded); the CodeQL action pins are updated
  together (they must be the same release).

## [0.6.0] - 2026-12-19

### Fixed

- The session lock is an advisory OS lock (directory-free): concurrent
  writers are serialized without stale-lock races. It excludes other
  screendoc processes, not arbitrary programs, and a mixed-version pair
  (0.5.2 with this build) is not mutually excluding during an operation.

### Security

- Mixed-version lock guard: the lock file now carries a version marker
  (with holder pid and acquisition time). A fresh lock file whose content
  is not from this lock generation may belong to a live v0.5.2-or-older
  process (whose lock was the file itself); screendoc now refuses to
  proceed and says so, instead of silently reclaiming it. Aged files are
  still reclaimed after the same 5-minute stale window.
- Threads within one process are serialized on a per-session gate before
  the OS lock (advisory locks are per process on Windows), so concurrent
  in-process writers can no longer time out against each other.
- Lock wait is bounded (10 s default) and the timeout error names the
  session, how long was waited, and the likely causes.

### Known limitation

- Do not run two screendoc versions concurrently against the same store;
  stop every screendoc process (recordings, hooks, automation), then
  switch the installed version. The newer build now refuses a foreign
  lock file when it is fresh, when its holder pid is still alive, or when
  no holder can be identified, and reclaims it only when it is aged *and*
  the holder is provably gone. It still cannot detect an older process
  writing while holding no lock, or vice versa, and the older build does
  not know the marker; complete mixed-version exclusion is not claimed.
  A stuck lock is recoverable: with no screendoc process running, delete
  `.session.lock` files (see docs/release-validation.md). Downgrading is
  data-safe: the store layout is unchanged, and the lock marker is lock
  state, not session data.
- `remove` and `rename` now take the session lock, so they serialize with
  a running writer instead of deleting or moving its directory behind it.

### Added

- `screendoc share` (roadmap SDOC-060-003, Safe Share): one guided loop
  from a recording to a verified safe copy — fail-closed inspection, a
  separate owner-only staging copy, redaction of the copy (never the
  original), re-inspection of the staged bytes, exports written only when
  clean, and a `share-manifest.json` that records what was included, which
  checks ran, and the source digests. Local context (cwd, shell, title,
  Git details) is stripped from shared metadata; the key file is never
  bundled; unreadable artifacts and symlinked artifacts block the share.
- `screendoc browse` (roadmap SDOC-060-001, interactive session browser):
  a loopback-only web UI over the whole store — a paginated, keyboard-
  navigable list with search and status/mode/encryption filters, a detail
  panel with masked command previews, and a per-session player. `--lan`
  is an explicit opt-in to bind every interface. The player gained
  shareable `?t=` time links, a `?` keyboard-help dialog, and explicit
  load-failure / empty-output states (SDOC-060-004).
- `screendoc insights` (roadmap SDOC-060-005): command success/failure
  rates, repeated failures and long-running commands for one session or a
  pair (`--b`), with `--json` (stable schema) and `--markdown` issue-report
  output. Runtimes are labeled estimates; command text is masked.
- `screendoc render --goal <gif|video|cast|web|docs|chapters|stills|all>`
  and `--suggest` (roadmap SDOC-060-002): goal presets that pick the right
  exporters, plus guidance that reads the session's own facts and names
  the recovery step when ffmpeg is missing.
- `scripts/upgrade-compat.sh` (roadmap SDOC-053-UPGRADE-001): v0.5.2 ->
  current data-compatibility fixtures; CI runs it on Linux.

## [0.5.2] - 2026-12-16

Release-readiness and security maintenance.

### Added

- Verified restrictive Windows ACLs for the session store and key file
  (new `sdoc-winacl` crate), with native assertion tests.
- `scripts/release-preflight.sh` (clean tree including untracked files,
  version match, changelog entry, no local/remote tag, `origin`, docs) and
  `scripts/release-tests.sh`, both enforced in CI.
- Fail-closed encrypted smoke checks and the release smoke test in CI.
- Cross-platform security regression suite, recovery stress suite and
  proptest invariants; the CI coverage gate is a ratchet (90% lines).

### Changed

- `inspect` covers the canonical artifact inventory and fails closed; a
  clean result means every artifact was checked.
- `search` skips a session entirely when its event log is unreadable.

### Fixed

- A partial marker sequence lost its final `ESC` byte on flush.
- The 256-color palette overflowed for the 6x6x6 cube's brightest channel.
- Concurrent key creation can no longer observe a half-written key.
- Test suites no longer leak sessions or alter the user's config/retention.

## [0.5.1] - 2026-12-13

Security hardening. All 7 items of the v3 roadmap plus the review follow-ups.

### Added

- `sdoc-winacl`: explicit, verified Windows ACLs for the session store and
  the key file (a protected DACL for the current user; owner checked).
- A canonical session artifact inventory shared by inspection and
  redaction, and a cross-platform security test suite
  (`crates/screendoc/tests/security.rs`).
- Recovery/failure-injection stress suite and proptest invariants.
- `SCREENDOC_DATA_ROOT` to relocate the store (tests, CI, smoke runs).
- `scripts/release-smoke.sh` and `docs/release-validation.md`.
- Recovery of interrupted redactions (`recover` resolves the journal).

### Changed

- `inspect` (Safe Share) covers every persisted artifact - raw capture,
  recovery backups, scratch files, hook scripts, staging - and **fails
  closed** with exit 3 when an artifact cannot be inspected; `--apply`
  refuses then. A clean 0 means everything was checked.
- Redaction is a journaled multi-file transaction (staged, validated,
  digest-verified, rolled back or finished by recovery).
- Appends, rewrites and redaction commits are serialized through one
  session lock; appends refuse while a redaction is pending.
- `record` and appends are stamped and verified against concurrent writes.
- Finalized sessions refuse unsealed encrypted logs on read.

### Fixed

- Empty encrypted files decrypt as empty streams.
- Blank cast lines, string timestamps and CR-overwritten lines are handled
  by validation, analytics and exports.
- Windows: the installer no longer deletes its temp dir before installing;
  elevated-runner ACL ownership is accepted.

### Security

- `serde_json` 1.0.157 (RUSTSEC-2026-0649, -0650, -0659), `url` 2.5.9
  (RUSTSEC-2026-0592); non-yanked `serde` 1.0.230, `pin-project-lite`
  0.2.19, `owned_ttf_parser` 0.25.3, `ab_glyph` 0.2.33.
- Read paths never create a key; data root and key files reject symlinks
  and unsafe permissions/ACLs.

## [0.5.0] - 2026-12-11

Security, reliability, product and documentation work from the
engineering roadmap.

### Added

- `inspect`: read-only secret preflight before sharing (masked previews,
  per-file/field/line locations, JSON, exit codes 0/1/2).
- `recover`: list and repair sessions left unfinished by a crash, with
  `--dry-run`/`--json`; originals are backed up and nothing is fabricated.
- `stats`: local session analytics (commands, failures, exit codes, idle
  estimate, activity bins) with JSON output.
- `diff`: deterministic comparison of two sessions (commands, normalized
  output, optional volatile-token ignoring, JSON).
- `export`: batch export with per-session naming templates and `--watch`.
- `bookmark`: timestamped annotations, shown on the player timeline and in
  the Markdown export.
- `validate`: check a session against the documented format schema.
- `render --md` (Markdown guide + manifest), `--export-json` and
  `--list-exporters`; a reusable exporter architecture with one shared
  session view and secret policy.
- A versioned public session schema (`event_schema` in `meta.json`),
  `docs/event-schema.json`-style documentation, fixtures and a validation
  tool.
- Local Git context (repository name, branch, commit, dirty state) in
  session metadata; `SCREENDOC_NO_GIT` opts out.
- Explicit session lifecycle states in `meta.json`.
- Encrypted format v2 (`SDOC2ENC`): sequence-numbered, file-bound
  authenticated records plus a completion manifest; legacy `SDOC1ENC`
  files stay readable.
- CI recording example (`examples/ci/`), a cookbook, and a documentation
  link/navigation check (`scripts/docs-check.sh`).

### Changed

- Wrapper-mode `record` propagates the recorded command's exit code
  (CI-safe); interrupted recordings print a warning and exit 130.
- SIGTERM and SIGHUP now finalize a recording in order, like Ctrl-C.
- Session and key creation are atomic and owner-only from the first byte;
  each metadata, marker and redaction file rewrite is atomic (temp file +
  rename).
- The web player gained an interactive timeline, search, copy-command
  controls and accessibility improvements.

### Fixed

- Empty encrypted files no longer fail to decrypt.
- Cast timestamps written as strings are handled by analytics.
- CR-overwritten lines are normalized in Markdown/analytics.

### Security

- Dependency updates for published advisories: `serde_json` 1.0.157
  (RUSTSEC-2026-0649, -0650, -0659), `url` 2.5.9 (RUSTSEC-2026-0592),
  plus non-yanked `serde` 1.0.230, `pin-project-lite` 0.2.19,
  `owned_ttf_parser` 0.25.3 and `ab_glyph` 0.2.33.
- CI: gitleaks secret scanning, CodeQL, SHA-pinned actions and minimal
  workflow permissions.

## [0.4.3] - 2026-11-19

### Fixed

- **tmux sessions could export a blank cast (and render a blank video) when the
  recorder was killed or stopped from a separate process.** The tmux recorder's
  cast writer buffered all output until finalization, so a SIGKILLed recorder
  left `raw.cast` empty while `raw.bin` (written by `tmux pipe-pane`) had the
  content. Cast writes are now flushed incrementally (header + each demuxed
  output chunk), so a killed or externally-stopped recorder still leaves a
  usable cast. Regression test:
  `tmux_dropped_recorder_still_persists_cast`.
- **Encrypted sessions leaked the command into plaintext `meta.json`.**
  `record --encrypt` stored the recorded command as the session title,
  defeating at-rest encryption. The title is now omitted for encrypted
  sessions. Regression tests:
  `encrypted_wrapper_meta_omits_command_title` /
  `unencrypted_wrapper_meta_keeps_title`.

### Changed

- Font rasterizer backend: rusttype 0.9.3 (pinned, unmaintained —
  RUSTSEC-2021-0140) → ab_glyph 0.2.32 (maintained), glyph metrics via
  ab_glyph's ScaleFont/PxScaleFont API. The transitive ttf-parser 0.25.1
  (RUSTSEC-2026-0192, author EOL; skrifa is the tracked alternative for the
  next major) is documented in `deny.toml [advisories]`.
- Cargo-deny gate finalized: `[advisories] ignore` for RUSTSEC-2024-0436
  (paste, dev-only, no safe upgrade) and RUSTSEC-2026-0192; `[licenses]`
  allow-list synced with the lockfile (Unicode-3.0 re-added for the icu
  unicode stack, unmatched Apache-1.1/ISC/Unicode-DFS-2016 dropped);
  `scripts/license-audit.sh` allow-list synced; `docs/LICENSES.md`
  regenerated.
- E2E suite hardened: 4 new negative-path tests (`serve_no_session`,
  `redact_rejects_invalid_regex`, `stop_rejects_unknown_id`,
  `rm_rejects_unknown_id`) and the tmux-group test reworked to let the
  group finalize on pane death; 192 tests, 0 failed.
- Release workflow: the homebrew formula backfill now commits as the owner
  identity (GlobalTechInfo author + committer) instead of the
  `github-actions[bot]` identity, so backfill PRs carry a
  GlobalTechInfo-only commit lineage.
- README: license badge uses an unambiguous three-segment shields.io URL.

## [0.4.2] - 2026-11-18

### Added

- **Multi-arch distro packages**: the release now ships .deb/.rpm for all
  supported Linux architectures — `screendoc-<ver>-{x86_64,aarch64}-linux.{deb,rpm}`
  (dynamic gnu builds, `Depends: bash, ffmpeg`) and
  `screendoc-<ver>-{i686,armv7}-linux.{deb,rpm}` (fully-static musl builds,
  no runtime dependencies). 32-bit/ARMv7 have no glibc distros on the
  release runners, so they wrap the portable static tarballs; aarch64 wraps
  the dynamic build (its static variant stays available as a tarball).

### Fixed

- **Homebrew formula staleness**: `packaging/homebrew/screendoc.rb` had
  been frozen at v0.1.0 with `sha256 "TODO"` placeholders, so it was
  unusable via Homebrew. Backfilled to v0.4.1 with real checksums and a
  livecheck block.
- **Formula auto-maintenance**: the release workflow now regenerates
  the formula on `main` after every tagged release (version + checksums
  from the release's `.sha256` assets, committed via the contents API),
  so `brew install` always tracks the newest release.

### Changed

- README: Homebrew install instructions (from the in-repo formula) and
  note that the formula is auto-backfilled by the release workflow.
- Distro package naming now includes the architecture:
  `screendoc-<ver>-{x86_64,aarch64,i686,armv7}-linux.{deb,rpm}`.

## [0.4.1] - 2026-11-18

### Fixed

- **deb/rpm package layout** (v0.4.0 shipped- bug): the distro job
  extracted the release tarball into the package root, so the .deb/.rpm
  installed the binary at `/screendoc` (filesystem root) with an empty
  `/usr/local/bin/` directory. Now extracted straight into
  `usr/local/bin/` → packages install `/usr/local/bin/screendoc` with
  no stray files.

## [0.4.0] - 2026-11-18

### Added

- **Supply-chain provenance**: every release artifact is attested with
  SLSA v1 provenance (Sigstore `actions/attest-build-provenance`), so
  downstream users can verify `which CI job built this binary` without
  trusting the release page.
- **Debian and RPM packages** (`screendoc-*-x86_64-linux.deb` /
  `.rpm`) ship alongside the tarballs; the release checksums, GPG
  signatures and the installer all cover them.
- **Published library crates**: `sdoc-core`, `sdoc-render` and
  `sdoc-record` are now publishable on crates.io (per-crate READMEs and
  LICENSE files included) for embedding the pipeline in other tools; the
  CLI crate stays private.
- **Rust API reference on GitHub Pages** (the docs site now builds
  `cargo doc` and serves it under `/api/`), plus a CI `doc` job that
  fails on any rustdoc warning or unresolved intra-doc link.
  (Fixed two broken intra-doc links found by that gate.)

## [0.3.0] - 2026-11-17

### Fixed

- **Encrypted session journals are now readable after decryption.**
  `record --encrypt` stored each event-log and marker-log record without a
  line terminator, so a session with more than one event decrypted to a
  single concatenated line and failed to parse (`json error: trailing
  characters`). Every record now carries its own newline; covered by a
  unit round-trip and the encrypted e2e test.

### Added

- **Runnable examples** (`examples/`, driven by CI): record-and-render,
  chapters + redaction, local web serving, and encrypted recording — each
  end-to-end verifiable in a sandboxed home directory.
- **Criterion micro-benchmarks** for the hot paths (rule masking, marker
  reading, cast parsing, idle compression) with a fast-mode CI job.
- **Documentation**: `docs/design.md` (architecture, data model,
  marker demux, render pipeline, encryption), `docs/user-guide.md`, and
  `docs/threat-model.md` (T1–T6 with mitigations and residual risk).
- **CI hardening**: MSRV job (Rust 1.99 `cargo check`), line-coverage
  gate (`cargo-llvm-cov`, `--fail-under-lines 70`), unused-dependency
  audit on nightly, and dedicated `examples` and `bench` jobs.

## [0.2.0] - 2026-11-17

### Fixed

- **Recorded terminal size now drives every raster render** (video, GIF,
  stills, chapters). Previously the cast header's `terminal_width`/
  `terminal_height` was dropped, so an 80x24 session rendered at the 120x30
  default. The session start size and the cast header are now honored as
  fallbacks, with explicit resize events still taking precedence.
- **Empty recordings render a minimum-length video instead of an
  unplayable single-frame artifact.** A session that captured no terminal
  output (e.g. `screendoc record true`) now yields a short, playable clip
  instead of a 1-frame 0.07 s GIF/MP4, and `record` reports it with a
  warning so the degenerate case is no longer silent.

### Added

- Release pipeline ships a **CycloneDX 1.6 SBOM** (`SBOM.json`) alongside
  the binary artifacts, signed and digested like the rest of the release.
- End-to-end regression coverage: render tests now assert GIF frame counts
  and output dimensions, including the recorded-size and empty-session
  cases that produced the defects above.

## [0.1.0] - 2026-11-11

First release.

### Added

- Three recording modes: one-shot wrapper (`record`), ambient shell hooks
  (`on`/`off`), and tmux pane or whole-session recording — each producing a
  portable session: structured event journal, asciinema byte stream, command
  boundaries with exit codes, and chapters.
- Rendering from one recording: GIF, MP4, WebM (VP9), AV1, per-chapter
  videos, still frames, asciinema cast export, a local web player, and a
  self-contained shareable `session.html` (`render --web`).
- Terminal replay with speed control and time windows (`play --from/--to`).
- Asciinema v2/v3 import, plain or gzip-compressed.
- Redaction: ad-hoc regex, built-in secret detectors (`redact --secret`),
  custom rule files, all ANSI-segment-aware, with per-rule JSON summaries.
- Session lifecycle: rename, prune, automatic retention (`retention_days`),
  search over commands and output, JSON/CSV machine output, config
  subcommand.
- Security: owner-only session files (0700/0600 on Unix) and optional
  AES-256-GCM encryption at rest.
- Quality tooling: four libFuzzer targets (marker, cast, redact, enc),
  a 46-check no-suppression valgrind sweep on a dedicated unoptimized
  profile, a 30-minute performance/soak check, and a dependency license
  audit with allowlist (`docs/LICENSES.md`).
- Packaging: pinned exact dependency versions, fully static musl builds,
  homebrew formula, and a tag-triggered release workflow with SHA-256
  checksums.
