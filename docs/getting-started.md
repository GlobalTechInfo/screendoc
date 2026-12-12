# Getting started

A first recording and export in a few minutes, then short guides for the
common tasks. Every command is copyable; `screendoc <command> --help` has
the full option list ([CLI reference](cli-reference.md)).

## 1. Install

Supported: Linux, macOS, Windows (native shell or WSL), Termux on Android.

**Linux / macOS / Termux** (verifies SHA-256, installs prerequisites when a
package manager is available):

```sh
curl -fsSL https://raw.githubusercontent.com/GlobalTechInfo/screendoc/main/scripts/install.sh | bash
```

**Windows** (PowerShell, from a checkout of the repository):

```powershell
git clone https://github.com/GlobalTechInfo/screendoc
cd screendoc
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

**From source** (Rust ≥ 1.99):

```sh
git clone https://github.com/GlobalTechInfo/screendoc && cd screendoc
cargo install --path crates/screendoc --locked
```

## 2. Verify the install

```sh
screendoc doctor
```

Expected: `✓ ffmpeg`, `✓ bash` (and `✓ tmux` if installed), the config and
data paths. Missing `ffmpeg` only disables video renders (cast, web,
Markdown and JSON still work); install it with your package manager.

## 3. Record your first session

```sh
screendoc record --size 100x30 echo hello
```

Expected: `● recording …`, then `✓ session <id> finalized`. The id is
what the other commands take. Use `screendoc record --size 100x30 bash` to
record an interactive shell (type `exit` to stop).

## 4. Record an interactive shell

Three ways, pick one:

- `screendoc record bash` - a fresh recorded shell in a pty.
- `screendoc on` … `screendoc off` - ambient recording of your *current*
  shell (bash/zsh/fish; `screendoc on` prints the line to run:
  `eval "$(screendoc hook-script bash)"` for bash/zsh, or
  `screendoc hook-script fish | source` for fish, which works on every
  supported fish version).
- `screendoc record --tmux` - stream an existing tmux pane without a
  wrapper (needs tmux).

Ambient recording journals your commands and exit codes through shell
hooks (no terminal output or video); the wrapper captures the exact byte
stream. See [user-guide.md](user-guide.md#recording-modes).

## 5. Record inside tmux

```sh
screendoc record --tmux            # the current pane
screendoc record --tmux main:0     # a specific pane
screendoc record --tmux-group work # every pane of a session
screendoc stop --session <id>                # stop from another terminal
```

## 6. Inspect, search and replay

```sh
screendoc list                    # all sessions
screendoc search "cargo test"      # grep across sessions
screendoc play <id>               # replay in this terminal
screendoc serve <id> --open       # web player (timeline + search)
```

## 7. Export

```sh
screendoc render <id> --gif --mp4 --webm --av1   # video (ffmpeg)
screendoc render <id> --cast --web               # cast + HTML player
screendoc render <id> --md                       # Markdown guide
```

Outputs go to `--out DIR` (default `.`). Batch over several sessions with
`screendoc export --all --out artifacts --md`.

## 8. Redact and review before sharing

```sh
screendoc inspect <id>          # preflight: 0 clean, 1 findings, 2 error
screendoc redact <id> --secret   # mask built-in credential shapes
screendoc redact <id> --rules my-rules.txt
```

`inspect` never modifies the session; `redact` rewrites it in place
(irreversible). Neither guarantees that every secret is found - review the
recording too. See [security-and-privacy.md](security-and-privacy.md).

## 9. Encrypt, back up and restore

```sh
screendoc record --encrypt <command>   # or encrypt = true in the config
screendoc prune --older-than 30d       # retention
screendoc rm <id>                     # delete one session
```

Back up `~/.screendoc` **and** `~/.screendoc/key` (without the key,
encrypted sessions are unreadable forever), plus the configuration file
(`$XDG_CONFIG_HOME/screendoc/config.toml`, or `~/.config/screendoc/config.toml`
when `XDG_CONFIG_HOME` is unset; other platforms: [configuration.md](configuration.md)):
restoring only the data directory would lose
settings such as `encrypt = true`. Restore is copying both back.

## 10. Diagnose and recover an interrupted recording

```sh
screendoc list                 # a session not finalized is flagged
screendoc recover              # list sessions needing recovery
screendoc recover <id> --dry-run
screendoc recover <id>         # finalized sessions: repair directly
screendoc recover <id> --force # killed recorder: see below
screendoc validate <id>        # check against the format schema
```

A killed recorder leaves its session in `recording` (or `finalizing`).
Find its id with `screendoc list`, make sure the recorder is really
stopped, then run `screendoc recover <id> --force`: without `--force`
recovery refuses a session that might still be live, and refuses a
repair of an in-progress state. Originals are backed up inside the
session before anything is rewritten.

Recovery keeps only data that can be safely interpreted and never
invents missing output.

## 11. Automate in scripts or CI

```sh
screendoc record --size 120x40 bash -lc 'make test'   # exit code propagates
screendoc export --all --out artifacts --md --json    # machine summary
```

See [ci.md](ci.md) for GitHub Actions / GitLab examples and
[cookbook.md](cookbook.md) for more scripts.
