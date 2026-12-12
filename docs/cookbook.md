# Cookbook

Task-oriented recipes. Every example uses synthetic data only, lists what
you need, and shows what to expect. Runnable versions live in
[`examples/`](https://github.com/GlobalTechInfo/screendoc/blob/main/examples) and run in CI (`examples/run-all.sh`).

## Capture an installation or deployment

**Needs:** bash, the installer you are documenting.

```sh
screendoc record --size 120x40 bash -lc 'set -o pipefail; make install 2>&1 | tee /tmp/install.log'
```

(`pipefail` keeps the installer's exit status instead of `tee`'s.)

**Expect:** a finalized session; the log file is a copy of the output.
Then export: `screendoc render <id> --md` for a reviewable install guide.

## Document a debugging session

```sh
screendoc record --size 120x40 bash
# ... debug interactively, exit when done ...
screendoc bookmark "root cause found" --session <id> --at 3:20
screendoc inspect <id>
screendoc render <id> --md --web
```

**Expect:** a Markdown guide with the command history and a bookmark
annotation, plus an HTML player for the full session.

## A terminal demo for a README

```sh
screendoc record --size 100x24 ./demo.sh
screendoc render <id> --gif          # needs ffmpeg
```

**Expect:** `<id>.gif` in the current directory. Keep the recording short;
`--speed 2` and `--idle-limit 1` shrink it further.

## Generate Markdown documentation from a session

```sh
screendoc render <id> --md --md-secrets mask --out docs/recordings
```

**Expect:** `<id>.md` and `<id>.md.manifest.json`; known credential shapes
are masked. Review the guide before committing it.

## Capture a CI job or a reproducible bug report

```sh
# local reproduction
screendoc record --size 120x40 bash -lc 'cargo test --workspace'   # exit code propagates

# in CI: record selected steps and keep a sanitized report
examples/ci/ci-record.sh --out artifacts "tests=cargo test --workspace"
```

**Expect:** a non-zero exit when the recorded command failed, and a report
directory. Details: [ci.md](ci.md).

## Batch-export a directory of sessions

```sh
screendoc export --all --out artifacts --template '{date}-{id}' --md --export-json --json
# keep watching for new recordings
screendoc export --all --out artifacts --md --watch
```

**Expect:** one directory per session under `artifacts/`, a JSON summary on
stdout, and `--watch` only re-exporting sessions whose metadata changed.
Runnable example: [`examples/06-batch-export.sh`](https://github.com/GlobalTechInfo/screendoc/blob/main/examples/06-batch-export.sh).

## Use structured output from scripts

```sh
screendoc list --json | jq -r '.[].id'
screendoc stats <id> --json | jq '.failed_commands'
screendoc diff <a> <b> --output --json > diff.json; echo "exit=$?"
screendoc inspect <id> --json | jq '.counts'
```

**Expect:** stable JSON objects; exit codes are documented per command
(`inspect`: 0/1/2, `diff`: 0/1/2, `validate`: 0/1/2).

## Add Git context to a recording

```sh
cd my-repo
screendoc record --size 100x30 cargo test
screendoc status       # shows repo@branch commit (dirty) for the active session
screendoc list --json | jq '.[0].git'
```

**Expect:** repository name, branch, commit and dirty flag in the metadata.
Opt out with `SCREENDOC_NO_GIT=1`.

## Compare two runs

```sh
screendoc record --size 100x30 bash -lc 'cargo test'    # before a change
screendoc record --size 100x30 bash -lc 'cargo test'    # after
screendoc diff <a> <b> --output --ignore-volatile
```

**Expect:** commands only in one run, and output lines that differ
(durations and hashes ignored).
