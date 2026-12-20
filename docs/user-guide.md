# User guide

screendoc records terminal sessions and turns them into shareable artifacts
(GIF / MP4 / WebM / AV1 video, still frames, a live web player, and
searchable text) without leaving your terminal.

## Install

```sh
cargo install screendoc
# or grab a signed binary from the GitHub releases (verify with
# `gpg --verify` against the released PGP-KEY.asc and SHA256SUMS)
```

Requirements: `tmux`. Video rendering additionally requires `ffmpeg`.

## Quick start

```sh
# Record a command (wrapper mode) and render it:
screendoc record echo "hello from screendoc"
screendoc list                      # shows the session id
screendoc render <id> --gif --mp4   # writes <id>.gif / <id>.mp4 to ./

# Record your whole shell (ambient mode):
screendoc on
# ... use your shell as usual; each command becomes a chapter ...
screendoc off
```

## The full workflow

```sh
screendoc record --size 120x40 cargo test   # 1. record
screendoc inspect <id> --secret             # 2. inspect for secrets
screendoc share <id> --secret              # 3. share safely (confirm with --yes)
screendoc browse                          # 4. browse the store
screendoc insights <id> --markdown report.md   # 5. summarize / report
screendoc report <id> --out report.md      #    (or the fuller report)
```

Each step only reads the session except `share`, which writes a separate
verified bundle and never touches the original.

## Recording modes

| Mode | Command | When to use |
|---|---|---|
| Wrapper | `screendoc record <command…>` | One-shot: run a command in a fresh, recorded pane |
| Tmux pane | `screendoc record --tmux [target]` | Record an existing pane from outside, or the current one |
| Tmux group | `screendoc record --tmux-group <session>` | Record every pane of a session (linked sessions) |
| Ambient | `screendoc on` / `off` | Record an interactive shell session end to end |

Use `--size COLSXROWS` in wrapper mode to force the terminal dimensions —
the renderer honors the recorded size, so an 80×24 recording renders at
80×24. Use `--encrypt` to store the session's files encrypted at rest.

## Chapters and markers

- Commands are auto-chaptered: each command becomes a chapter entry in the
  session's event log.
- `screendoc chapter "my step" --session <id>` adds a manual chapter.
- `screendoc render <id> --chapters` splits the video at chapter marks.

Bookmarks annotate a moment (they appear on the player timeline and in the
Markdown export):

```sh
screendoc bookmark "check the retry logic" --session <id>   # at now
screendoc bookmark "slow query" --session <id> --at 1:23     # at a time
```

## Rendering

`render` produces derived artifacts from the recorded session:

```sh
screendoc render <id> --gif --mp4 --webm --av1   # video (needs ffmpeg)
screendoc render <id> --frames                    # still PNGs (no ffmpeg)
screendoc render <id> --cast                      # portable asciinema cast
screendoc render <id> --web                       # self-contained HTML player
screendoc render <id> --chapters                  # split video at chapters
screendoc render <id> --md                        # Markdown guide + manifest
screendoc render <id> --out ./artifacts            # where to write
```

`--md` writes `<id>.md` and `<id>.md.manifest.json`: a deterministic
documentation guide with the session summary, one section per
chapter/command (command line, exit code, captured output in fenced
blocks) and links to any companion artifacts already in the output
directory. Terminal text is escaped, never treated as Markdown or HTML.
 `--md-sections summary,commands,output,links,stills` selects sections;
 `--md-secrets mask|warn|allow` (default `mask`) applies the built-in secret
 detectors to the exported text, and the manifest records the policy and
 per-rule counts (never the matched values).

### Pick a goal instead of formats

When you don't know which flags fit, name the job and let `--goal` choose:

```sh
screendoc render <id> --suggest        # what goal fits this session, and why
screendoc render <id> --goal gif      # short visual demo (needs ffmpeg)
screendoc render <id> --goal video    # MP4 sharing (needs ffmpeg)
screendoc render <id> --goal cast     # terminal replay, no ffmpeg
screendoc render <id> --goal web      # portable .html player, no ffmpeg
screendoc render <id> --goal docs     # Markdown + JSON, no ffmpeg
screendoc render <id> --goal chapters # one short video per chapter
screendoc render <id> --goal all      # everything
```

`--suggest` reads the session's own facts (duration, chapters, whether a
video was captured) and recommends a goal, naming the install command if a
required dependency (ffmpeg) is missing. Explicit format flags always add
on top of a goal, so `--goal web --gif` is legal. The goals never change
what a session recorded; they only choose the derived artifacts.

Options: `--fps` / `--gif-fps` (frame rates), `--speed` (playback
multiplier), `--idle-limit` (idle gaps longer than this collapse).

If a session captured no terminal output (e.g. a command that exited
immediately), the renderer prints a warning: the video will show a blank
terminal with a minimum playable duration rather than a broken one-frame
artifact.

### Batch export

```sh
screendoc export --all --out ./artifacts --md --export-json
screendoc export <id1> <id2> --out ./artifacts --gif --template '{date}-{id}'
screendoc export --all --out ./artifacts --md --watch        # keep watching
```

Each session goes to `--out/<template>` (`{id}`, `{date}`, `{title}`,
`{mode}`; default `{id}`). Sessions still being written are skipped
unless `--include-unfinished`. A failure for one session is reported and
the rest still export (exit code 1). `--json` prints a machine-readable
per-session summary; `--watch` polls and only re-exports sessions whose
metadata changed. `screendoc render --list-exporters` lists every
exporter with its capabilities.

## Playback and sharing

```sh
screendoc play <id>        # replay in your terminal (no ffmpeg needed)
screendoc serve <id>       # live web player on :4999 (Ctrl-C to stop)
screendoc browse           # browse every session in a local web UI
screendoc import <file>    # import a stock asciinema cast as a session
```

The `--web` export and `serve` both use an embedded xterm.js player that
reads the cast dimensions from the file header, so they are correct for any
recorded size.

`browse` is the discovery half of the workflow: a paginated, keyboard-
navigable list of every session (search, status/mode/encryption filters, a
detail panel with chapters and masked command previews, and a per-session
player). It binds to **loopback by default**; `--lan` is an explicit opt-in
to bind every interface, so only enable it on a network you trust. The player's
`?t=<seconds>` links carry the session id and the playback time - never
terminal output - and only resolve against the running server: keep
sensitive text out of session ids before publishing a link.

`screendoc list` shows session titles, which can contain text from recorded
commands: treat its output as potentially sensitive too.

## Searching and inspecting

```sh
screendoc search "cargo test"          # grep across all sessions
screendoc search "segfault" --json     # machine-readable
screendoc status                       # what is the active session
screendoc list --csv                   # tabular listing
screendoc doctor                       # check tmux/ffmpeg/config
screendoc prune                        # drop sessions older than retention_days
```

## Interrupted sessions and recovery

Each session carries a lifecycle state: `recording` → `finalizing` →
`finalized` on a clean run. A crash or a failed finalization leaves it
`interrupted` or `recovery_required` (never a false `finalized`), and
`screendoc list` flags it.

```sh
screendoc recover              # list sessions that need recovery
screendoc recover <id> --dry-run   # show what would be repaired
screendoc recover <id>          # repair (originals are backed up first)
```

Recovery validates each file independently, keeps only data that can be
safely interpreted (authenticated records for encrypted files,
well-formed log lines for plaintext ones), and discards a corrupt tail
rather than guessing. It never fabricates terminal output or command
events, and a repaired session stays marked `interrupted` when data was
lost. Before repairing it copies the original files into
`.recovery-backup-<time>/` inside the session - those copies are **not**
redacted, and `screendoc redact` removes them when it runs. A session that
may still be recording is refused unless `--force` is passed.

Ctrl-C, `kill` (SIGTERM) and a closed terminal (SIGHUP) all stop the
recorder in order: it finalizes the session and keeps everything captured
so far (exit code 130 for an interrupted `record`). If the disk fills up,
recording stops with an actionable error instead of a success message,
and the partial session stays on disk for `screendoc recover`.

## Safe share preflight

```sh
screendoc inspect <id>                  # scan with the built-in detectors
screendoc inspect <id> --rules r.json   # plus your own rules
screendoc inspect <id> --pattern 'sk-\w+' --json
screendoc inspect <id> --apply         # review, confirm, then redact
```

`inspect` is read-only (except with `--apply`): it scans the stored text
(cast output, command text, chapter titles, end reasons, bookmarks,
metadata including Git names) with the built-in detectors plus the given
rules, and reports the detector, file, field and line of each match with
a masked preview. The rules here are the inspection set (`--no-secret`,
`--rules`, `--pattern`); the `mask`/`warn`/`allow` policy is the separate
"what to do with a match" switch used by exporters. It never prints the
matched credential, and it always states its limitations: regex detection
is best-effort and cannot guarantee that every secret is found. With
`--apply` it redacts after confirmation and exits 0.

Exit codes are stable for scripts: `0` clean (every artifact inspected),
`1` findings, `2` scan error, `3` incomplete - some persisted artifact
could not be inspected (e.g. a rendered frame image, which text scanning
cannot prove safe). `--apply` refuses to redact while the inspection is
incomplete. The scan covers the whole canonical session inventory: cast,
events, markers, metadata, a leftover tmux capture (`raw.bin`), recovery
backups, scratch files and `frames/`. `--json` emits:

```json
{
  "session": "<id>", "encrypted": false,
  "rules": ["aws-access-key", "..."],
  "findings": [{"rule": "...", "file": "raw.cast", "field": "output",
                "line": 2, "preview": "…[aws-access-key]…"}],
  "counts": {"total": 1, "by_rule": {"aws-access-key": 1}, "by_file": {"raw.cast": 1}},
  "limitations": ["..."],
  "applied": false
}
```

## Safe Share (one-command workflow)

`share` is the guided path from a recording to a verified safe copy:

```sh
screendoc share <id> --secret              # 1. inspect + show findings
screendoc share <id> --secret --yes       # 2. stage, redact the copy, verify, export
screendoc share <id> --rules my.rules --yes
screendoc share <id> --secret --yes --json # machine-readable
```

It works in eight steps: a complete fail-closed inspection of the source;
the findings shown with file/field/line context and masked previews; your
chosen redaction policy (built-in secret detectors or a rules file); a
separate staging copy under `--out` (owner-only, never the original);
redaction applied to that copy only; a re-inspection of the staged bytes;
exports (cast, Markdown, JSON, self-contained web player) written **only if
the staged copy is clean**; and a `share-manifest.json` describing what was
included, which checks ran, and the source digests that prove the original
was untouched.

Security properties: an unreadable or uninspectable artifact blocks the
share (it is never treated as clean); local context (cwd, shell, title, Git
details) is stripped from the shared metadata; the encryption key is never
included; symlinked artifacts are refused; and the bundle is a plain
directory with restrictive permissions - no archive to unzip. Terminal
output may still contain secrets no rule detects; the manifest says so and
the review step is yours.

The manual equivalent is `inspect` → `redact` (a copy) → re-`inspect` →
export. `share` automates that loop with the staging area and the manifest.

## Redaction

`redact` is **in-place and irreversible**: it rewrites the session's stored
files so the pattern never appears on disk again.
```sh
screendoc redact <id> 'sk-[A-Za-z0-9]{20,}'   # one pattern
screendoc redact <id> --secret                 # built-in secret detector
screendoc redact <id> --rules rules.json       # named rules, in order
```

Redaction covers every persisted text field: the terminal text in
`raw.cast`, command text and chapter titles in `events.jsonl`, command
text and chapter titles in `markers.jsonl`, and the title/group/cwd in
`meta.json`. Rules apply to the printable text only — ANSI escape
sequences pass through untouched, so the stream stays well-formed.
Encrypted sessions are decrypted, masked and re-encrypted in place.
`--json` reports per-field counts and the files inspected.

Redaction refuses a log that does not validate (a corrupt line): run
`screendoc recover <id>` first.

Regex redaction is best-effort: it cannot guarantee that every secret is
detected (a secret split across cast events, or one that matches no rule,
is missed). Rederive any rendered artifacts after redacting.

## Configuration

`~/.config/screendoc/config.toml`:

```toml
fps = 20
gif_fps = 15
speed = 1.0
cols = 120
rows = 30
cell_width = 12
cell_height = 24
idle_limit = 2.0
theme = "xterm"
encrypt = false
retention_days = 0
port = 4999
```

Inspect with `screendoc config show`, change a value with
`screendoc config set <key> <value>`.

## Comparing sessions

```sh
screendoc diff <a> <b>                    # command differences
screendoc diff <a> <b> --output           # also normalized terminal output
screendoc diff <a> <b> --ignore-volatile  # ignore durations, sizes, hashes, uuids
screendoc diff <a> <b> --json
```

Exit codes: `0` identical, `1` differences, `2` error. Normalization is
documented in the output notes: ANSI escapes are stripped, carriage
returns resolved, whitespace collapsed; timestamps are never compared.
 Every printed line passes the secret-masking policy (default `mask`):
 masking is best effort (it cannot detect every secret), `warn` only
 reports, `allow` leaves the text unmasked - review before publishing.

## Tags

```sh
screendoc tag <id> --add release-0.7 --add incident-42   # add (repeatable)
screendoc tag <id> --remove incident-42                  # remove one
screendoc tag <id> --set "project-x,reviewed"            # replace all
screendoc tag <id> --clear                               # remove all
screendoc tag <id>                                      # show them
screendoc list --tag release-0.7                         # filter the list
```

Tags are lowercase, trimmed, deduplicated, sorted, limited to letters,
digits and `. _ : -` (at most 64 characters each, 32 per session). They live
in the session's own `tags.json` - the event log and `meta.json` are never
rewritten - so older versions of screendoc keep working and simply do not
show them. The browser shows and filters them too. Tags are *not* copied
into Safe Share bundles (they can disclose project or incident context).

## Saved views

```sh
screendoc view save release-check --q error --tag release-0.7 --status finalized \
    --from 2026-12-01 --to 2026-12-20
screendoc view list                    # names + their filters (--json too)
screendoc view show release-check      # one (--json too)
screendoc view delete release-check
```

A view is a named filter set - the browse filters (query, tags, status,
mode, encryption, sort) plus a date range - stored per view in
`~/.screendoc/views/<name>.json`, local to the store and never sent
anywhere. Browse reads them: pick one from the "View" menu, or open
`http://127.0.0.1:4999/?view=release-check`. Names use the tag charset
(lowercase; letters, digits, `. _ : -`). Dates are UTC (`YYYY-MM-DD`) or
Unix milliseconds; `--to` with a date includes that whole day.

## Reports

```sh
screendoc report <id>                         # Markdown to stdout
screendoc report <id> --b <other>              # A-vs-B comparison
screendoc report <id> --json                  # stable JSON (screendoc-report-v1)
screendoc report <id> --notes notes.md        # include (masked) notes
screendoc report <id> --out report.md --share ./shared
```

The report composes what the store already knows - metadata, command
outcomes, repeated failures, long-running commands, chapters and the
artifact inventory with source digests - into one deterministic document.
It never includes raw terminal output, and every text field passes the
secret policy (`--secrets mask|warn|allow`, default `mask`). `--share DIR`
publishes the report through Safe Share (staged, redacted and
re-inspected; exit 3 if the checks fail).

## Insights

```sh
screendoc insights <id>                    # success rates, repeated + long commands
screendoc insights <a> --b <b>             # same, plus outcome changes A→B
screendoc insights <id> --json             # machine-readable (stable schema)
screendoc insights <a> --b <b> --markdown issue.md   # an issue-report doc
```

Insights are derived only from the recorded event log (no telemetry, no
inference beyond it). Command runtimes are **estimates** (the gap to the
next event, idle time included) and are labeled as such; a `-1` exit code
is counted as "unknown", not a failure. `--top N` and `--min-repeats N`
shape the reports. Command text passes the secret-masking policy
(`--secrets mask|warn|allow`, default `mask`) before it is emitted:
masking is best effort, `warn` and `allow` keep the original text - read
the report before attaching it to an issue.

## Git context

Recordings made inside a Git repository store the repository name,
branch, commit and dirty state in the session metadata (`status` shows
them; `list --json` includes them). Only read-only local `git` commands
run - nothing is sent anywhere. Set `SCREENDOC_NO_GIT=1` to opt out.

## Data layout

```
~/.screendoc/
├── key                    # AES-256-GCM key (0600), only if you used --encrypt
└── sessions/<id>/
    ├── meta.json
    ├── raw.cast
    ├── events.jsonl
    └── markers.jsonl
```

Sessions capture terminal output, which is assumed to contain secrets:
directories are 0700 and files 0600 on Unix; on Windows the store and key
get an explicit ACL for the current user only. `screendoc doctor` reports
storage permissions that are wider than that, symlinked session paths,
and a symlinked or non-regular key file, with the exact `chmod` to fix
each.

`--encrypt` encrypts the content files (`events.jsonl`,
`markers.jsonl`, `raw.cast`). `meta.json` stays plaintext by design:
listing, renaming and pruning sessions must work without the key, so
only non-secret metadata (id, timestamps, mode, size, duration, shell,
cwd, tmux pane target, Git repository/branch/commit) lives there - never
recorded terminal output or command text. The `encrypted` sidecar is an
empty marker for the same reason. The key file must be a regular file
with owner-only permissions (symlinks and loose permissions are
rejected; `screendoc doctor` checks it).
