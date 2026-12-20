# Architecture and contributor guide

How the codebase is organized, how data flows, and how to change it safely.
User-facing behavior is in [user-guide.md](user-guide.md); this page is for
people reading or modifying the code.

## Workspace map

```
crates/
├── sdoc-core      # foundation: event model, session storage, cast I/O,
│                  # markers, redaction, encryption, schema, analytics,
│                  # comparison, Git context, recovery
├── sdoc-record    # recording: pty wrapper, tmux capture, ambient hooks
├── sdoc-render    # output: frame rasterization, ffmpeg video, web player,
│                  # exporter architecture, Markdown
└── screendoc      # the CLI binary (clap) + end-to-end tests
```

Dependencies point one way: `sdoc-core` ← `sdoc-record`/`sdoc-render` ←
`screendoc`. The CLI holds no logic worth testing outside the crates.

## Data flows

**Recording.** `record` dispatches by mode: the wrapper (`sdoc-record`)
spawns bash in a pty (Unix) or pipes (Windows) and demuxes inline OSC
markers from the stream; tmux mode polls `pipe-pane` output plus a marker
file; ambient mode appends markers from shell hooks. All paths write the
same session layout and finalize through the lifecycle guard.

**Storage.** A session is `sessions/<id>/` with `meta.json` (metadata,
lifecycle), `events.jsonl` (structured events), `markers.jsonl` (raw hook
records) and `raw.cast` (asciinema v2 byte stream). Content files can be
`SDOC2ENC` encrypted record logs; `meta.json` is always plaintext.

**Playback.** `play` replays the cast to the terminal; `serve` starts a
local axum server around the embedded player (`static/player.html`), which
also works standalone through `render --web`.

**Export.** `sdoc-render::export` is the single dispatcher: it loads one
`SessionView` (metadata, events, parsed cast), checks capabilities, and
runs each requested `Exporter` under one secret policy. Video encoders
share one rasterization/ffmpeg pass; text exporters work from the view.

## Session directory and ownership

| file | writer | sensitive |
|---|---|---|
| `meta.json` | recorder, lifecycle/rename/redact | metadata only (plaintext) |
| `events.jsonl` | recorder, hooks-merge, redact, bookmark | yes |
| `markers.jsonl` | shell hooks, redact | yes |
| `raw.cast` | cast writer, redact | yes |
| `frames/` | stills renderer | derived images |
| `hook.rc`, `hook.cmd` | wrapper | no |
| `tags.json` | `tag` command (under the session lock) | user labels only; never shared |

## Security boundaries

- Encryption and redaction live in `sdoc-core` (`encryption.rs`,
  `redact.rs`); every CLI path that reads or rewrites content goes through
  `Session`'s methods, which own permissions and symlink safety.
- The secret policy (`SecretPolicy`) is shared by the exporters (and
  `diff` output); `inspect` applies an explicit rule set instead. Do not
  add a new output path that bypasses the policy.
- `docs/threat-model.md` is the canonical threat analysis;
  `docs/security-and-privacy.md` is the user-facing summary. Update both
  when changing encryption, redaction or storage.

## Adding an exporter

1. Add a variant to `Exporter` in `crates/sdoc-render/src/export.rs`.
2. Fill in `Exporter::name` and `Exporter::capabilities`.
3. Handle it in the `export` match (text exporters read from the
   `SessionView`; set-based exporters group in the shared pass).
4. Add the CLI flag to `ExportArgs` in `crates/screendoc/src/cli.rs`
   (both `render` and `export` get it automatically through the flatten),
   then wire it in `RenderFlags::from_export` and `RenderFlags::exporters`
   in `run.rs` - clap accepting a flag does nothing until it is mapped.
5. Add tests in `export.rs` using the common `sample_session` fixture.
6. Regenerate the CLI reference:
   `UPDATE_CLI_REF=1 cargo test -p screendoc --test cli_reference`.
7. Document it in `docs/user-guide.md` and the `CHANGELOG`.

Recording code never needs to change for a new exporter.

## Event schema ownership

`Event` and `Meta` in `sdoc-core/src/event.rs` are the public format;
`EVENT_SCHEMA_VERSION` is bumped only for incompatible changes. The
canonical description is [event-schema.md](event-schema.md), with fixtures
in `crates/sdoc-core/tests/fixtures/`. Additive changes keep the version and
must remain readable by old code (unknown fields/events tolerated).
`screendoc validate <id>` checks a session against it.

## v0.7 capability audit (SDOC-070-AUDIT-001)

Each v0.7 proposal was checked against what already ships: it is either a
composition of existing pieces or a confirmed gap. No interface is added
twice.

- **Session tags (SDOC-070-ORG-001)** - gap: `Meta.group` is a single
  recorder-set group that no filter can select; there is no user-managed,
  multi-valued label. Decision: a per-session `tags.json` (not a `Meta`
  field: no schema change at all) with `screendoc tag`, `list --tag`, a
  browse filter and explicit Safe Share stripping. The event log and
  `meta.json` are never rewritten; the file is written under the session
  lock. Migration: none (old sessions read as untagged; older binaries
  never read the file).
- **Saved views (SDOC-070-INV-001)** - gap: browse's filters
  (query/status/mode/encryption/sort) exist but are not persisted. A view
  is exactly such a filter set plus a name and tag selection. Decision:
  store one file per named view under the store root
  (`views/<name>.json`), read-only exposure in browse (`?view=`), no new
  write API. No session data is duplicated.
- **Reports (SDOC-070-REPORT-001)** - existing: `render --md` (a
  per-session guide), `insights --markdown` (an issue report), `diff`,
  `share`. Gap: no single reproducible report combining metadata,
  insights, chapters, artifact references and user notes under one
  deterministic, masked document. Decision: a `report` command composing
  those facts (not a new exporter), with Safe Share staging to publish.
- **Automation (SDOC-070-AUTO-001)** - existing: `--json` on list,
  search, import, prune, inspect, recover, stats, diff, insights, share and
  export; `examples/ci/`. Gap: exit codes live only in each command's help,
  and no example uploads only Safe Share output. Decision: document the
  contracts and extend the example; no schema changes.
- **Performance (SDOC-070-PERF-001)** - existing: `scripts/perf-check.sh`.
  Gap: it does not measure the large-store workloads (many sessions, large
  journals) or peak RSS. Decision: extend the script and record baselines
  before optimizing; no index is added while no measurement justifies one.
- **Docs (SDOC-070-DOC-001)** - gap: the README, guide, architecture and CI
  docs do not cover the v0.7 commands; this section is the storage map.

Schema impact: no change to the event or metadata schema at all.
`tags.json` and `views/` are new side files that older binaries never
read, so `EVENT_SCHEMA_VERSION` does not change. Downgrade: an older
binary reads and records sessions normally and simply does not show or
filter tags or views; its rewrites never touch those files.

## Build, test and release workflows

| task | command |
|---|---|
| build | `cargo build --workspace` |
| format | `cargo fmt --all` / `cargo fmt --all -- --check` |
| lint | `cargo lint` (clippy, `-D warnings`) |
| tests | `cargo test --workspace` (includes proptest invariants in `crates/sdoc-core/tests/properties.rs`) |
| full local gate | `scripts/ci-local.sh` (`--no-fuzz` without nightly) |
| fuzz (nightly) | `cargo +nightly fuzz run marker\|cast\|redact\|enc` |
| benchmarks | `cargo bench -p sdoc-core` / `-p sdoc-render` |
| memory sweep | `scripts/valgrind-check.sh` |
| coverage | `cargo llvm-cov --workspace --summary-only` (CI gate is a ratchet; the target is 98% lines) |
| licenses | `scripts/license-audit.sh` |
| release | tag `v*` → `.github/workflows/release.yml` |

CI (`.github/workflows/ci.yml`) runs fmt, clippy, tests on Linux/macOS/
Windows, build matrix, dependency audit, examples, docs and benches.
CodeQL and gitleaks run in separate workflows.

## Toolchain and platforms

- MSRV: Rust 1.99 (enforced by the `msrv` CI job and `clippy.toml`);
  `rust-toolchain.toml` pins stable with clippy/rustfmt.
- Supported: Linux (glibc or static musl), macOS (arm64/x86_64), Windows
  (MSVC, native shell or WSL), Termux (Android aarch64).
- ffmpeg is optional (video only), bash is required on Unix, tmux is
  optional.

## Coverage

Line coverage is measured with `cargo llvm-cov` and gated in CI as a
ratchet: the gate sits just below the achieved level, so it can only go
up. The target is 98% lines. Current weak spots are the large CLI
dispatch (`screendoc/src/run.rs`), tmux/ambient/serve recorders and the
error paths of the storage and encryption modules, so new tests should
prefer those. The gate is never raised above the measured value.

## Contributing

See [CONTRIBUTING.md](https://github.com/GlobalTechInfo/screendoc/blob/main/CONTRIBUTING.md) for the rules of the house
(pinned dependencies, no new lints or `#[allow]`, a test for every
behavior, adversarial tests for security-sensitive code) and the PR
workflow. Security reports go through [SECURITY.md](https://github.com/GlobalTechInfo/screendoc/blob/main/SECURITY.md), not
public issues.
