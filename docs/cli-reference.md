<!-- Generated from the CLI parser by `crates/screendoc/tests/cli_reference.rs`.
Do not edit by hand: run `UPDATE_CLI_REF=1 cargo test -p screendoc --test cli_reference`. -->

# CLI reference

screendoc 0.7.0

Every command and option, generated from the parser itself. Configuration is documented in [configuration.md](configuration.md); the stored format in [event-schema.md](event-schema.md).

## `screendoc`

Record your terminal and publish it as GIF, MP4, asciinema cast, and web player

```
Usage: screendoc <COMMAND>
```

Options and arguments:

- `-h, --help`: Print help
- `-V, --version`: Print version

### `screendoc bookmark`

Add a named bookmark / annotation at a time in a session

```
Usage: screendoc bookmark [OPTIONS] <TITLE>
```

Options and arguments:

- `--at <TIME>`: Time in the session (`1:23` or a duration like `90s`); default now
- `-h, --help`: Print help (see more with '--help')
- `--session <SESSION>`: Session id (default: active session)
- `<TITLE>`: The annotation text

### `screendoc browse`

Browse sessions in a local web browser: list, search, filter, open

```
Usage: screendoc browse [OPTIONS]
```

Options and arguments:

- `-h, --help`: Print help (see more with '--help')
- `--lan`: Bind to every interface (0.0.0.0) instead of loopback only. The browser can read this machine's sessions: use only on a trusted network (default: `false`)
- `--open`: Open the browser in your default browser (default: print the URL) (default: `false`)
- `--port <PORT>`: Port to bind (default from config; 0 = pick one)

### `screendoc chapter`

Add a manual chapter marker to the active session

```
Usage: screendoc chapter [OPTIONS] <TITLE>
```

Options and arguments:

- `-h, --help`: Print help
- `--session <SESSION>`: Session id (default: active session)
- `<TITLE>`: The chapter title

### `screendoc completions`

Emit shell completion scripts

```
Usage: screendoc completions <SHELL>
```

Options and arguments:

- `-h, --help`: Print help
- `<SHELL>`: Target shell [values: bash, elvish, fish, powershell, zsh]

### `screendoc config`

Show or edit the user configuration (`~/.config/screendoc/config.toml`)

```
Usage: screendoc config <COMMAND>
```

Options and arguments:

- `-h, --help`: Print help

#### `screendoc config get`

Print one key of the effective configuration

```
Usage: screendoc config get <KEY>
```

Options and arguments:

- `-h, --help`: Print help
- `<KEY>`: The config key (e.g. `fps`, `theme`, `idle_limit`)

#### `screendoc config help`

Print this message or the help of the given subcommand(s)

```
Usage: screendoc config help [COMMAND]...
```

Options and arguments:

- `<COMMAND>`: Print help for the subcommand(s)

#### `screendoc config set`

Set a key in the user config file (creating it if needed)

```
Usage: screendoc config set <KEY> <VALUE>
```

Options and arguments:

- `-h, --help`: Print help
- `<KEY>`: The config key (e.g. `fps`, `theme`, `idle_limit`)
- `<VALUE>`: The new value (parsed per key type)

#### `screendoc config show`

Print the effective configuration (file values over defaults)

```
Usage: screendoc config show
```

Options and arguments:

- `-h, --help`: Print help

### `screendoc diff`

Compare two sessions (commands, optionally normalized output)

```
Usage: screendoc diff [OPTIONS] <A> <B>
```

Options and arguments:

- `<A>`: First session id
- `<B>`: Second session id
- `-h, --help`: Print help (see more with '--help')
- `--ignore-volatile`: Ignore volatile tokens (durations, sizes, hashes, uuids) (default: `false`)
- `--json`: Print the documented JSON object (default: `false`)
- `--output`: Also compare normalized terminal output (default: `false`)
- `--secrets <POLICY>`: Secret policy for the printed lines (`mask` (default), `warn`, `allow`)

### `screendoc doctor`

Check dependencies and the screendoc environment

```
Usage: screendoc doctor [OPTIONS]
```

Options and arguments:

- `-h, --help`: Print help
- `--json`: Print as JSON (default: `false`)

### `screendoc export`

Batch-export sessions (and optionally watch for new ones)

```
Usage: screendoc export [OPTIONS] [IDS]...
```

Options and arguments:

- `--all`: Export every session (default: `false`)
- `--av1`: Produce an AV1 MP4 (default: `false`)
- `--cast`: Export an asciinema cast copy (default: `false`)
- `--chapters`: Render one short video per chapter (default: `false`)
- `--export-json`: Export structured JSON (metadata, events, cast) (default: `false`)
- `--fps <FPS>`: Override the video frame rate
- `--frames`: Emit a PNG still at each chapter boundary and the final frame (default: `false`)
- `--gif`: Produce a GIF (default: `false`)
- `--gif-fps <GIF_FPS>`: Override the GIF frame rate
- `-h, --help`: Print help (see more with '--help')
- `--idle-limit <IDLE_LIMIT>`: Idle-time limit in seconds (0 disables compression)
- `<IDS>`: Session ids to export
- `--include-unfinished`: Include sessions that were not cleanly finalized (default: `false`)
- `--json`: Machine-readable per-session summary (default: `false`)
- `--md`: Export a Markdown documentation guide (+ manifest) (default: `false`)
- `--md-secrets <POLICY>`: With `--md`: likely-secret handling (`mask` (default), `warn`, `allow`)
- `--md-sections <LIST>`: With `--md`: sections to include, comma-separated (`summary,commands,output,links,stills`; default all)
- `--mp4`: Produce an MP4 (default: `false`)
- `--no-full`: With `--chapters`, skip the full-session video (default: `false`)
- `--out <OUT>`: Output root directory (default: `.`)
- `--speed <SPEED>`: Playback speed multiplier (1.0 = real time, 2.0 = 2× faster)
- `--template <TEMPLATE>`: Per-session output directory template (`{id}`, `{date}`, `{title}`, `{mode}`; default `{id}`), relative to --out (default: `{id}`)
- `--watch`: Keep watching for new or changed finalized sessions (default: `false`)
- `--watch-interval <DURATION>`: Watch poll interval (default: `2s`)
- `--web`: Produce a self-contained shareable web player (.html) (default: `false`)
- `--webm`: Produce a WebM (VP9) (default: `false`)

### `screendoc help`

Print this message or the help of the given subcommand(s)

```
Usage: screendoc help [COMMAND]...
```

Options and arguments:

- `<COMMAND>`: Print help for the subcommand(s)

### `screendoc hook-script`

Print the hook snippet for a running shell (`eval` it)

```
Usage: screendoc hook-script <SHELL>
```

Options and arguments:

- `-h, --help`: Print help
- `<SHELL>`: Target shell: bash, zsh, or fish

### `screendoc import`

Import an asciinema cast file (v2 or v3, plain or gzip) as a session

```
Usage: screendoc import [OPTIONS] <FILE>
```

Options and arguments:

- `<FILE>`: Path to the `.cast` / `.jsonl` (optionally `.gz`) file
- `-h, --help`: Print help
- `--json`: Print only the new session id as JSON (machine output) (default: `false`)
- `--title <TITLE>`: A title to attach to the session

### `screendoc insights`

Session insights: command success rates, repeated failures and long-running commands, for one session or a pair

```
Usage: screendoc insights [OPTIONS] <A>
```

Options and arguments:

- `<A>`: Session A (also the session to inspect alone without --b)
- `--b <B>`: Session B, for a comparison
- `-h, --help`: Print help (see more with '--help')
- `--json`: Machine-readable JSON output (default: `false`)
- `--markdown <FILE>`: Write an issue-report Markdown document to FILE (`-` = stdout)
- `--min-repeats <MIN_REPEATS>`: How many failures make a command "repeated" (default: `2`)
- `--secrets <POLICY>`: Secret policy for command text (`mask` (default), `warn`, `allow`)
- `--top <TOP>`: How many of the longest commands to report (default: `5`)

### `screendoc inspect`

Preflight a session before sharing: scan for likely secrets

```
Usage: screendoc inspect [OPTIONS] <ID>
```

Options and arguments:

- `--apply`: After reviewing, apply redaction with the same rules (default: `false`)
- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session id
- `--json`: Print a machine-readable report (documented schema) (default: `false`)
- `--no-secret`: Skip the built-in secret detectors (default: `false`)
- `--pattern <RE>`: Extra regular expression to scan for
- `--rules <FILE>`: Extra rules file: one `regex` or `regex<TAB>replacement` per line
- `--yes`: Skip the confirmation prompt (with --apply) (default: `false`)

### `screendoc list`

List recorded sessions

```
Usage: screendoc list [OPTIONS]
```

Options and arguments:

- `--csv`: Print as CSV (id, started, duration_ms, commands, mode, title, encrypted) (default: `false`)
- `-h, --help`: Print help
- `--json`: Print as JSON (default: `false`)
- `--tag <TAG>`: Only sessions carrying this tag

### `screendoc off`

Stop the ambient recording and finalize the session

```
Usage: screendoc off [OPTIONS]
```

Options and arguments:

- `-h, --help`: Print help
- `--session <SESSION>`: Session id (default: active session)

### `screendoc on`

Start an ambient recording of your running shell

```
Usage: screendoc on [OPTIONS]
```

Options and arguments:

- `--encrypt`: Encrypt this session's files at rest (AES-256-GCM) (default: `false`)
- `-h, --help`: Print help
- `--shell <SHELL>`: Shell to generate hooks for (default: detected from `$SHELL`)

### `screendoc play`

Replay a session in this terminal, in real time

```
Usage: screendoc play [OPTIONS] <ID>
```

Options and arguments:

- `--fast`: Skip all waiting (writes the stream immediately; for piping) (default: `false`)
- `--from <SECONDS>`: Start replay at N seconds from the beginning
- `-h, --help`: Print help
- `<ID>`: The session id
- `--speed <SPEED>`: Playback speed multiplier (1.0 = real time) (default: `1`)
- `--to <SECONDS>`: Stop replay at N seconds (defaults to the end)

### `screendoc prune`

Delete old sessions to keep the data directory bounded

```
Usage: screendoc prune [OPTIONS]
```

Options and arguments:

- `--all`: Delete every session (default: `false`)
- `-h, --help`: Print help
- `--json`: Print the removed ids as JSON (machine output) (default: `false`)
- `--keep <N>`: Keep at most this many of the most recent sessions
- `--older-than <DURATION>`: Delete sessions older than a duration (`30d`, `7w`, `24h`)
- `--yes`: Skip the confirmation prompt (default: `false`)

### `screendoc record`

Record a command (wrapper) or a tmux pane

```
Usage: screendoc record [OPTIONS] [COMMAND]...
```

Options and arguments:

- `<COMMAND>`: The command to record
- `--cwd <CWD>`: Working directory for the recorded command
- `--encrypt`: Encrypt this session's files at rest (AES-256-GCM, key at `~/.screendoc/key`). The `encrypt` config key also enables this by default (default: `false`)
- `-h, --help`: Print help (see more with '--help')
- `--size <SIZE>`: Terminal size as `COLSXROWS` (wrapper mode) (default: `120x30`)
- `--tmux [TARGET]`: Record a tmux pane instead of running a command
- `--tmux-group <SESSION>`: Record every pane of a tmux session as linked sessions

### `screendoc recover`

Inspect or repair sessions left in a non-finalized state

```
Usage: screendoc recover [OPTIONS] [ID]
```

Options and arguments:

- `--dry-run`: Report what would be done without changing anything (default: `false`)
- `--force`: Repair even a session that may still be recording (default: `false`)
- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session id (omit to list sessions needing recovery)
- `--json`: Print a machine-readable report (default: `false`)

### `screendoc redact`

Mask secrets out of a session in place (irreversible)

```
Usage: screendoc redact [OPTIONS] <ID> [PATTERN]
```

Options and arguments:

- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session id
- `--json`: Print a per-rule summary as JSON (machine output) (default: `false`)
- `<PATTERN>`: Regular expression to mask
- `--replace <REPLACE>`: Replacement text for PATTERN (default `***`) (default: `***`)
- `--rules <FILE>`: Mask with a rules file: one rule per line, `regex` or `regex<TAB>replacement` (`#` comments allowed)
- `--secret`: Apply the built-in high-precision secret detectors (cloud keys, VCS tokens, private-key blocks, …) (default: `false`)
- `--yes`: Skip the confirmation prompt (default: `false`)

### `screendoc rename`

Rename a session's id (updates metadata and the active pointer)

```
Usage: screendoc rename <FROM> <TO>
```

Options and arguments:

- `<FROM>`: The current session id
- `-h, --help`: Print help
- `<TO>`: The new id (a single safe path component)

### `screendoc render`

Render derived artifacts (GIF / MP4 / WebM / AV1 / cast / stills / web)

```
Usage: screendoc render [OPTIONS] [ID]
```

Options and arguments:

- `--av1`: Produce an AV1 MP4 (default: `false`)
- `--cast`: Export an asciinema cast copy (default: `false`)
- `--chapters`: Render one short video per chapter (default: `false`)
- `--export-json`: Export structured JSON (metadata, events, cast) (default: `false`)
- `--fps <FPS>`: Override the video frame rate
- `--frames`: Emit a PNG still at each chapter boundary and the final frame (default: `false`)
- `--gif`: Produce a GIF (default: `false`)
- `--gif-fps <GIF_FPS>`: Override the GIF frame rate
- `--goal <GOAL>`: Pick a goal instead of individual formats: `gif`, `video`, `cast`, `web`, `docs`, `chapters`, `stills` or `all`. Explicit format flags still work and add on top of the goal
- `-h, --help`: Print help
- `<ID>`: The session id (not needed with --list-exporters)
- `--idle-limit <IDLE_LIMIT>`: Idle-time limit in seconds (0 disables compression)
- `--list-exporters`: List the available exporters and their capabilities, then exit (default: `false`)
- `--md`: Export a Markdown documentation guide (+ manifest) (default: `false`)
- `--md-secrets <POLICY>`: With `--md`: likely-secret handling (`mask` (default), `warn`, `allow`)
- `--md-sections <LIST>`: With `--md`: sections to include, comma-separated (`summary,commands,output,links,stills`; default all)
- `--mp4`: Produce an MP4 (default: `false`)
- `--no-full`: With `--chapters`, skip the full-session video (default: `false`)
- `--out <OUT>`: Output directory (default: `.`)
- `--speed <SPEED>`: Playback speed multiplier (1.0 = real time, 2.0 = 2× faster)
- `--suggest`: Print which goal fits this session (duration, chapters, ffmpeg) and exit without exporting (default: `false`)
- `--web`: Produce a self-contained shareable web player (.html) (default: `false`)
- `--webm`: Produce a WebM (VP9) (default: `false`)

### `screendoc report`

Build a reusable investigation report (Markdown or JSON)

```
Usage: screendoc report [OPTIONS] <ID>
```

Options and arguments:

- `--b <B>`: A second session: an A-vs-B comparison report
- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session to report on
- `--json`: Emit the stable JSON form instead of Markdown (default: `false`)
- `--notes <NOTES>`: A notes file to include (masked)
- `--out <OUT>`: Where to write (default stdout; `-` too)
- `--secrets <POLICY>`: Secret policy for the emitted text (`mask` (default), `warn`, `allow`)
- `--share <DIR>`: Also publish the report through Safe Share into this directory

### `screendoc rm`

Remove a session and all its files

```
Usage: screendoc rm [OPTIONS] <ID>
```

Options and arguments:

- `-h, --help`: Print help
- `<ID>`: The session id
- `--yes`: Skip the confirmation prompt (default: `false`)

### `screendoc search`

Search command text across all recorded sessions

```
Usage: screendoc search [OPTIONS] <QUERY>
```

Options and arguments:

- `-h, --help`: Print help
- `--json`: Print results as JSON (default: `false`)
- `<QUERY>`: Substring (case-insensitive) to look for in commands
- `--session <SESSION>`: Only search this session id

### `screendoc serve`

Serve the session's web player on a local port

```
Usage: screendoc serve [OPTIONS] <ID>
```

Options and arguments:

- `-h, --help`: Print help
- `<ID>`: The session id
- `--open`: Open the player in the default browser (default: `false`)
- `--port <PORT>`: Port to bind (default from config)

### `screendoc share`

Prepare a redacted, verified, shareable copy of a session (Safe Share)

```
Usage: screendoc share [OPTIONS] <ID>
```

Options and arguments:

- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session to share
- `--json`: Machine-readable output (the bundle's JSON and manifest path) (default: `false`)
- `--out <OUT>`: Where to place the share bundle (default `./screendoc-share`) (default: `screendoc-share`)
- `--rules <FILE>`: Redact with a rules file: one rule per line, `regex` or `regex<TAB>replacement` (`#` comments allowed)
- `--secret`: Redact with the built-in high-precision secret detectors (cloud keys, VCS tokens, private-key blocks, …); they run by default unless a --rules policy is given (default: `false`)
- `--yes`: Confirm the irreversible redaction of the staged copy (default: `false`)

### `screendoc stats`

Show analytics for a session (commands, failures, idle, activity)

```
Usage: screendoc stats [OPTIONS] <ID>
```

Options and arguments:

- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session id
- `--idle-threshold <DURATION>`: Output gap above which time counts as idle (default `2s`)
- `--interval <DURATION>`: Activity interval (e.g. `10s`, `1m`); default 10s
- `--json`: Print the documented JSON object (default: `false`)

### `screendoc status`

Show the active session

```
Usage: screendoc status [OPTIONS]
```

Options and arguments:

- `-h, --help`: Print help
- `--json`: Print as JSON (default: `false`)

### `screendoc stop`

Stop a tmux recording that was started in the background

```
Usage: screendoc stop [OPTIONS]
```

Options and arguments:

- `-h, --help`: Print help
- `--session <SESSION>`: Session id (default: active session)

### `screendoc tag`

Add, remove, replace or clear a session's tags (prints them)

```
Usage: screendoc tag [OPTIONS] <ID>
```

Options and arguments:

- `--add <TAG>`: Add a tag (repeatable)
- `--clear`: Remove every tag (default: `false`)
- `-h, --help`: Print help
- `<ID>`: The session id
- `--json`: Print as a JSON array (default: `false`)
- `--remove <TAG>`: Remove a tag (repeatable)
- `--set <TAGS>`: Replace every tag with this comma-separated list

### `screendoc validate`

Validate a session's stored files against the documented schema

```
Usage: screendoc validate [OPTIONS] <ID>
```

Options and arguments:

- `-h, --help`: Print help (see more with '--help')
- `<ID>`: The session id
- `--json`: Print a machine-readable report (default: `false`)

### `screendoc view`

Save, list, show or delete reusable session filter views

```
Usage: screendoc view <COMMAND>
```

Options and arguments:

- `-h, --help`: Print help

#### `screendoc view delete`

Delete one saved view

```
Usage: screendoc view delete <NAME>
```

Options and arguments:

- `-h, --help`: Print help
- `<NAME>`: The view name

#### `screendoc view help`

Print this message or the help of the given subcommand(s)

```
Usage: screendoc view help [COMMAND]...
```

Options and arguments:

- `<COMMAND>`: Print help for the subcommand(s)

#### `screendoc view list`

List the saved views

```
Usage: screendoc view list [OPTIONS]
```

Options and arguments:

- `-h, --help`: Print help
- `--json`: Print as JSON (default: `false`)

#### `screendoc view save`

Save (or replace) a view from filters (the browse filters plus a date range)

```
Usage: screendoc view save [OPTIONS] <NAME>
```

Options and arguments:

- `--encrypted <ENCRYPTED>`: Encrypted (`true`) or plaintext (`false`) sessions [values: true, false]
- `--from <FROM>`: Started at or after this time: `YYYY-MM-DD` (UTC) or Unix ms
- `-h, --help`: Print help
- `--mode <MODE>`: One recording mode (`wrapper`, `tmux`, `journal`)
- `<NAME>`: The view name (lowercase; letters, digits and `. _ : -`)
- `--q <Q>`: Case-insensitive substring over id/title/group/shell/repo
- `--sort <SORT>`: `newest` (default) or `oldest`
- `--status <STATUS>`: One lifecycle state (`recording`, `finalized`, …)
- `--tag <TAG>`: Require this tag (repeatable)
- `--to <TO>`: Started at or before this time: a date includes that whole day

#### `screendoc view show`

Show one saved view

```
Usage: screendoc view show [OPTIONS] <NAME>
```

Options and arguments:

- `-h, --help`: Print help
- `--json`: Print as JSON (default: `false`)
- `<NAME>`: The view name

