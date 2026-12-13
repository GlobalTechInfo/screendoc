# Configuration and environment

## Config file

`~/.config/screendoc/config.toml` - or, on Linux, wherever
`XDG_CONFIG_HOME` points (`$XDG_CONFIG_HOME/screendoc/config.toml`). It is
`dirs::config_dir()`, so on macOS it is
`~/Library/Application Support/screendoc/config.toml` and on Windows
`%APPDATA%\screendoc\config.toml`.

Every key is optional; missing keys use the defaults. An unreadable or
invalid file is ignored silently (defaults apply). Inspect and edit with:

```sh
screendoc config show
screendoc config get fps
screendoc config set fps 30
```

| key | default | meaning |
|---|---|---|
| `fps` | `20` | MP4 frame rate |
| `gif_fps` | `15` | GIF frame rate |
| `speed` | `1.0` | playback speed multiplier for rendered video |
| `cols` | `120` | default terminal width |
| `rows` | `30` | default terminal height |
| `port` | `4999` | web player port (`serve`) |
| `cell_width` | `12` | raster cell width in pixels |
| `cell_height` | `24` | raster cell height in pixels |
| `idle_limit` | `2.0` | max seconds of idle time kept in video (0 disables) |
| `theme` | `"xterm"` | render theme (`xterm`, `dracula`, `nord`, `solarized`, `tokyo`) |
| `encrypt` | `false` | encrypt new session content files at rest |
| `retention_days` | `0` | auto-delete sessions older than N days after each recording (0 disables) |

## Precedence

Command-line flags win over the config file, which wins over the defaults
(e.g. `--encrypt` or `encrypt = true`; `--fps` or `fps`).

## Environment variables

| variable | effect |
|---|---|
| `SCREENDOC_DATA_ROOT` | override the data root (default `~/.screendoc`); isolates tests, CI and smoke runs on every platform |
| `SCREENDOC_SESSION` | session id used by hooks and `hook-append` when no `--session` is given |
| `SCREENDOC_NO_GIT` | set to `1` to skip Git context capture |
| `NO_COLOR` | disable colored output |
| `SHELL` | shell detected by `on`/`hook-script` when `--shell` is omitted |
| `TMUX` | used by `record --tmux` to find the current pane |
| `PREFIX` | Termux prefix: changes install hints in `doctor` |
| `SCREENDOCP_SHELL` | Windows only: `cmd` (default) or `powershell` for the recording shell |
| `PATH` | locates `ffmpeg`, `tmux`, `git` and `bash` |

## Paths

| path | contents |
|---|---|
| `~/.screendoc/` | data root (0700): `key`, `current`, `sessions/` |
| `~/.screendoc/key` | AES-256-GCM key (0600), only when encryption is used |
| `~/.screendoc/sessions/<id>/` | one session (0700): `meta.json`, `events.jsonl`, `markers.jsonl`, `raw.cast`, `frames/` |
| `~/.config/screendoc/config.toml` | configuration |

There is no cache directory. The storage format is documented in
[event-schema.md](event-schema.md) and the security implications in
[security-and-privacy.md](security-and-privacy.md).
