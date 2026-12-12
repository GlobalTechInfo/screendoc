# Troubleshooting, diagnostics and FAQ

## Collecting diagnostics safely

```sh
screendoc doctor --json     # tool + storage check (no terminal content)
screendoc validate <id>     # format check of one session
screendoc recover <id> --dry-run
```

**Before sharing any diagnostic output**, remember that sessions and casts
contain terminal content that may include secrets: run `screendoc inspect
<id>` first, redact if needed (`screendoc redact <id> --secret`), and never
paste `raw.cast` or `events.jsonl` verbatim into an issue. `doctor`, `list`
and `validate --json` output contain only metadata.

## Installation and PATH

**`screendoc: command not found` after installing** - the installer wrote to
`~/.local/bin` (or `$PREFIX/bin` on Termux). Add it to `PATH`:

```sh
export PATH="$HOME/.local/bin:$PATH"   # in ~/.bashrc / ~/.zshrc
```

**`screendoc doctor` reports a missing shell** - the wrapper records through
`bash`; install it (`apt install bash`, `brew install bash`; on Windows the
native shell is used instead).

**Windows: install script blocked** - run
`powershell -ExecutionPolicy Bypass -File scripts\install.ps1`.

## Missing external tools and codecs

- **No ffmpeg:** video exports (`--gif --mp4 --webm --av1`) fail; cast,
  web player, Markdown and JSON still work. Install: `apt install ffmpeg`,
  `brew install ffmpeg`, `winget install Gyan.FFmpeg`, `pkg install ffmpeg`.
- **No tmux:** `--tmux` modes are unavailable; wrapper and ambient modes
  work. On Windows use `record` (wrapper) or WSL for tmux.
- **AV1 export fails:** needs a recent ffmpeg with the AV1 encoder; fall
  back to `--mp4` or `--webm`.
- **Blank video:** the session captured no terminal output (the renderer
  warns about it). Check with `screendoc stats <id>` or replay it with
  `screendoc play <id>`.

## Terminal, shell, tmux and platform

- **Garbled output:** set `TERM=xterm-256color` before recording.
- **Colors missing in reports:** `NO_COLOR` disables color by design.
- **`--tmux` says it is not inside tmux:** run it inside a tmux client, or
  pass a target: `screendoc record --tmux main:0`.
- **`screendoc stop --session <id>` does nothing:** the session may already be
  finalized (`screendoc list` shows the state); stop only finalizes a live
  one.
- **Windows:** `record` uses the native shell; `--tmux` needs WSL.
- **Termux:** use the static build; `doctor` shows Termux-specific hints.

## Encryption and keys

- **`decryption failed: ...`:** wrong key or damaged file. Check that
  `~/.screendoc/key` is the one from this machine, and run
  `screendoc recover <id> --dry-run`.
- **Key lost:** encrypted sessions cannot be recovered. There is no escrow.
  Keep a backup of `~/.screendoc/key`.
- **`key file ... has unsafe permissions`:** `chmod 600 ~/.screendoc/key`.
- **`data root ... is a symlink`:** move the real directory into place
  instead of linking it.

## Corrupt or interrupted sessions

- `screendoc list` flags sessions that did not finalize. A crash or
  forced kill leaves the session in `recording`/`finalizing` (it is never
  shown as finalized); `screendoc recover` lists it, and repairs it with
  `--force` after you confirmed no recorder is still running.
- `screendoc recover` lists them; `screendoc recover <id> --dry-run` shows
  what would be repaired; `screendoc recover <id>` repairs with a backup
  and never invents output.
- `screendoc validate <id>` shows format issues line by line.
- Disk full while recording: free space, then `screendoc recover <id>`.

## FAQ

**Does it record my whole screen?** No: only the recorded terminal's byte
stream.

**Does it need the internet or an account?** No. No telemetry, no network
requests; `serve` only binds `127.0.0.1`.

**Where is my data?** `~/.screendoc/sessions/<id>/`; the key is
`~/.screendoc/key`. See [configuration.md](configuration.md#paths).

**Can I undelete a session?** No. `rm` and `prune` delete it; restore from
your own backup.

**Why did `record` return a non-zero code?** It propagates the recorded
command's exit code (useful in CI). The recording itself is still saved.

**Why is my encrypted session unreadable on another machine?** The key is
per machine home directory; copy `~/.screendoc/key` too.

**How do I share a recording safely?** `screendoc inspect <id>`, then
redact, then export (Markdown/JSON mask known secrets; the HTML player and
cast contain the text as recorded). See
[security-and-privacy.md](security-and-privacy.md).

**Can I get a video without ffmpeg?** No - video encoding needs ffmpeg.
Stills (`--frames`) do not.

**What is the difference between `render` and `export`?** `render` is one
session; `export` is a batch over many, with templates and `--watch`.
