# Recording CI/CD workflows

screendoc can record build/test/deploy steps on a CI runner and publish a
sanitized report as a build artifact. Everything runs locally on the
runner: **no API key, account or external service is involved**, and no
terminal content leaves the machine.

## Quick start

`examples/ci/ci-record.sh` records each step as its own session, exports
the report, and fails the job when a recorded step failed:

```sh
examples/ci/ci-record.sh --out artifacts --html \
  "build=cargo build --workspace" \
  "tests=cargo test --workspace"
```

Each `label=command` runs through `bash -lc`. The script writes:

- `artifacts/report/<session-id>/` — Markdown (`--html` adds the
  self-contained HTML player, `--json` the structured JSON) per step;
- `artifacts/summary.json` — machine-readable export summary;
- `artifacts/export.err` — export diagnostics, if any.

The script exits `1` when any step failed (steps after a failure still
run), so the CI job reflects the real outcome while the report is kept.

With `--share` it also publishes a Safe Share bundle per step under
`artifacts/share/` (redacted, re-inspected, with a manifest) - upload
**only that directory**: the step logs and the report directory carry
recorded text that has not passed the Safe Share checks.

## Exit codes and machine output

Every command that CI scripts drive documents its codes in `--help`; the
short version:

- `share` - `0` bundle ready, `1` redaction confirmation pending (review
  the findings, re-run with `--yes`), `2` preparation/export error, `3`
  post-redaction checks failed (nothing is published).
- `report` - `0` written, `2` error, `3` the Safe Share publication was
  blocked.
- `insights` - `0` report written, `2` error.
- `render` - `0` artifacts written, `1` error (an unknown `--goal` is
  refused with the valid names). `--suggest` only prints.
- `browse` - runs until Ctrl-C (`0`); a bind failure is an error (`1`).
- `tag` / `view` - `0` done, `1` an error (invalid value, unknown view).

Machine-readable output: `list --json`, `status --json`, `search --json`,
`stats --json`, `diff --json`, `insights --json`, `report --json`,
`share --json`, `export --json`, `recover --json`, `inspect --json`,
`import --json`, `prune --json`, and `view list/show --json`. The insights,
report and share schemas carry a `schema` field; they are versioned and
additive. `share --json` prints paths and counts (no `schema` field); the
manifest it names carries `screendoc-share-manifest-v1`.

## GitHub Actions

See [`examples/ci/github-actions.yml`](https://github.com/GlobalTechInfo/screendoc/blob/main/examples/ci/github-actions.yml):
install with `cargo install --path . --locked` (or download a release
binary), run the script, then upload `artifacts/` with
`actions/upload-artifact` using `if: always()` so a failed run keeps its
report.

## GitLab CI

See [`examples/ci/gitlab-ci.yml`](https://github.com/GlobalTechInfo/screendoc/blob/main/examples/ci/gitlab-ci.yml): the same
script inside `script:`, with `artifacts: when: always`.

## Other CI systems

Any runner with `bash` (the script uses arrays) works: run
`ci-record.sh` and archive the output directory with the provider's
artifact mechanism (Jenkins `archiveArtifacts`, Buildkite artifacts,
CircleCI `store_artifacts`, …).
For a single step you can also call screendoc directly:

```sh
screendoc record --size 120x40 bash -lc 'make test'
screendoc export --all --out artifacts --md
```

## Secrets

- screendoc masks likely secrets in exported text with its built-in
  detectors (the default policy). This is best-effort: it cannot
  guarantee that every secret is found.
- Do not print credentials in recorded commands (`set -x`, `env`,
  `echo "$TOKEN"`). Masking is a safety net, not a guarantee.
- Use `screendoc inspect <id>` to review a recording before uploading it.
- CI providers mask their own registered secrets in logs, but the files
  screendoc writes are artifacts, not logs: they are not filtered by the
  provider.

## Retention and access control

Uploaded artifacts are ordinary CI artifacts: **the CI provider's
retention and access controls apply**, not screendoc's. Recommendations:

- keep artifact retention short (the examples use 7 days);
- restrict artifact access to the people who may see the terminal content
  (private repositories, protected environments);
- delete artifacts when a recording is no longer needed
  (`screendoc prune` locally, the provider's UI for uploaded ones);
- treat the report like the terminal output it contains: it can include
  file paths, environment details and command output.
