# Security, privacy and data handling

What screendoc captures, where it goes, and what it does and does not
protect. Read this before recording something you may share. The detailed
adversary analysis is in [threat-model.md](threat-model.md).

## What is captured, and when

**Captured** (during a recording):

- Terminal output of the recorded process, byte for byte (the cast).
- What that output implies: anything printed, including typed input the
  terminal echoes, passwords typed at a prompt without echo are *not* in
  the output unless the program prints them.
- Command text and exit codes from the shell hooks, plus chapter titles.
- Metadata: session id, start time, duration, mode, terminal size, shell,
  working directory, and (unless `SCREENDOC_NO_GIT` is set) the Git
  repository name, branch, commit and dirty state.
- Bookmark annotations you add.

**Not captured:**

- Environment variables (they can still appear in output if a command
  prints them).
- Clipboard contents, other files, keystroke timings beyond the stream
  itself.
- Git remotes or credentials (only the local repository name and refs).
- Anything from your screen outside the recorded terminal.

**Capture starts** when you run `record` (or `on` for ambient recording)
and **stops** when the recorded command exits, you press Ctrl-C, send
SIGTERM, close the terminal (SIGHUP), or run `stop`. Each stop finalizes
the session; a forced kill leaves it `interrupted` for
`screendoc recover`.

## Where data is stored

```
~/.screendoc/                    # data root (0700)
├── key                          # AES-256-GCM key, 0600, only with --encrypt
├── current                      # active session id
└── sessions/<id>/               # 0700
    ├── meta.json                # metadata, 0600, plaintext
    ├── events.jsonl             # 0600 (encrypted with --encrypt)
    ├── markers.jsonl            # 0600 (encrypted with --encrypt)
    ├── raw.cast                 # 0600 (encrypted with --encrypt)
    └── frames/                  # derived stills
~/.config/screendoc/config.toml  # configuration
```

Exports (GIF, MP4, WebM, cast, HTML player, Markdown, JSON) are written
wherever you ask with `--out`, and are **not** encrypted. Scratch files
from atomic writes are created next to their target with owner-only
permissions and removed on success or failure (stale ones on the next
open); the tmux capture (`raw.bin`) is removed on a clean stop.

There is no cache directory and no hidden copy elsewhere.
`SCREENDOC_DATA_ROOT` relocates the whole store (used by tests and CI).

## Persisted artifacts and plaintext

| artifact | can hold plaintext terminal text? | notes |
|---|---|---|
| `meta.json` | metadata only | id, timestamps, mode, size, duration, shell, cwd, tmux target, Git names, title (unencrypted recordings only) |
| `events.jsonl`, `markers.jsonl`, `raw.cast` | yes, unless `--encrypt` | encrypted record logs with `--encrypt` |
| `raw.bin` (tmux capture) | **yes, always** | tmux writes it directly; 0600, removed on a clean stop, may survive a crash until `recover`/`rm` |
| `frames/` | derived images of the terminal | can show any recorded text; deleted by redaction |
| `.recovery-backup-*` | copies of the files recovery rewrites | may be pre-redaction; deleted by redaction |
| `.redaction-journal.json`, `.redact-*` | digests and staged copies | 0600/0700, removed after commit or recovery |
| `.session.lock` | no (a holder pid + timestamp marker only) | not a data artifact: an advisory OS lock, released automatically when the process exits; a fresh lock file from an older lock generation is refused (mixed-version guard, best effort: an empty file caught mid-write or a marker older than five minutes can evade it, so stop all versions before switching) |
| `hook.rc`, `hook.cmd`, `encrypted` | no terminal content | scripts / empty marker |

## What inspect scans

`inspect` reads every artifact above that holds text: the primary content
files (field-aware), a leftover `raw.bin`, recovery backups, scratch files
and the hook scripts. It does **not**:
- scan `frames/` images (it reports them `unsupported`; text rules cannot
  prove an image safe - redaction deletes them);
- decrypt anything beyond what the session key already decrypts (files it
  cannot read are reported `failed`, never silently skipped);
- decode base64 or compressed payloads before matching;
- match a secret that spans several lines or is split across output
  chunks or ANSI sequences.

A clean result (`0`) means every artifact was inspected and no configured
rule matched. It is not proof that no secret is present: the detectors are
regex-based and cover known shapes only.

## Encryption at rest

`--encrypt` (or `encrypt = true`) stores `events.jsonl`, `markers.jsonl`
and `raw.cast` as authenticated AES-256-GCM record logs under the key in
`~/.screendoc/key`. Records are sequence-numbered and bound to their file,
and a finalized file carries a completion record, so deletion, reordering
or duplication of records is detected on read (legacy `SDOC1ENC` files are
still readable but carry no completion proof).

- **Plaintext even when encrypted:** `meta.json` (id, timestamps, mode,
  size, duration, shell, cwd, Git context; the title only for
  unencrypted recordings) and the empty `encrypted` marker. Listing and
  pruning must work without the key.
- **What it protects:** the session store against other users of the
  machine and against someone who copies the session files.
- **What it does not:** an attacker who also has the key file (or your
  account) can decrypt everything.
- **Losing the key loses the data.** There is no escrow or recovery.
  Back up `~/.screendoc/key` together with your sessions (and keep the
  backup somewhere safe).
- On Windows, sensitive files and directories get an explicit *protected*
  DACL that grants the current user only (no inherited entries); key reads
  verify it and refuse an unsafe ACL. Limitation: administrators and SYSTEM
  can always take ownership, so an ACL is weaker than a Unix `0600` file
  against a privileged attacker - it protects against other users and
  broad inherited ACLs.
- The key file must be a regular file with owner-only permissions:
  symlinked or group/other-readable key files are rejected, and the data
  root is refused if it is a symlink. `screendoc doctor` reports unsafe
  storage.

## Redaction

`screendoc redact` rewrites every stored text field in place: cast output,
event command/title/reason, marker command/title, and metadata
title/group/cwd. Encrypted sessions are decrypted, transformed and
re-encrypted.

- Built-in detectors (`--secret`) cover common credential shapes: cloud
  keys, VCS tokens, bearer tokens, private-key blocks, credential
  assignments. `--rules FILE` adds your own patterns.
- **It is best-effort.** A secret split across output chunks or ANSI
  sequences, or one that matches no rule, is missed. Redaction is not a
  guarantee of anonymity.
- Redaction is irreversible for the stored copies it rewrites. It also
  deletes derived `frames/` (they cannot be proven to match the sanitized
  source - re-render if needed) and recovery backups, and masks a leftover
  `raw.bin`. Artifacts exported *before* redaction are not rewritten
  (delete and re-export).
- Redaction is a journaled multi-file transaction: a crash leaves either
  the complete pre-redaction or the complete post-redaction state, and
  `screendoc recover` resolves an interrupted one (see
  [user-guide.md](user-guide.md#interrupted-sessions-and-recovery)).

## Safe Share preflight

`screendoc inspect <id>` scans without modifying anything and reports
detector, file, field and line with a masked preview. Exit codes: `0`
clean (every artifact inspected), `1` findings, `2` error, `3` incomplete
(an artifact could not be inspected - never reported as clean). The scan
covers the whole session inventory, including a leftover tmux capture,
recovery backups and scratch files; rendered `frames/` images are reported
as unsupported because text scanning cannot prove them safe (redaction
deletes them). A clean result is **not** a guarantee that the recording is
safe to share: the detectors are regex-based and cover only known shapes.
Review the recording (`screendoc play <id>`) as well.

## Sharing artifacts

- In tmux mode the live pane capture (`raw.bin`) is written by tmux
  itself, so it is plaintext inside the session directory even with
  `--encrypt` (owner-only, 0600). It is demuxed into the encrypted cast and
  deleted on a clean stop; an unclean stop leaves it for recovery, and
  `screendoc rm` deletes it with the session.
- The **cast**, **HTML player**, **Markdown** and **JSON** exports contain
  the recorded text. The HTML player embeds it as escaped JSON in a
  self-contained page (it does not execute recorded text), but opening
  it runs the bundled terminal component like any local HTML page.
- The **Markdown/JSON exporters** apply the secret policy (`mask` by
  default) so known credential shapes are replaced before writing.
- Video exports (GIF/MP4/WebM/AV1) are rendered images of the terminal -
  secrets visible on screen are visible in the video.
- Once an artifact leaves your machine, retention and access control
  belong to whatever service you uploaded it to (see [ci.md](ci.md) for CI
  artifacts).

## Deletion, retention, backup and recovery

- `screendoc rm <id>` deletes a session directory; `screendoc prune`
  removes old sessions (`retention_days` config applies automatically
  after each recording). Exported artifacts are yours to delete.
- Backups are your responsibility: copy `~/.screendoc` (including the key
  if you use encryption) or export artifacts you want to keep.
- `screendoc recover` repairs interrupted sessions, keeping authenticated
  records for encrypted files and well-formed lines for plaintext ones,
  backs up what it rewrites, and never fabricates output. Recovery backups
  are not redacted - `screendoc redact` removes them.

## Telemetry and network access

**screendoc has no telemetry and makes no network requests on its own.**
It never phones home, checks for updates, or uploads anything.

The only network activity is what you explicitly start:

- `screendoc serve` runs a local HTTP server bound to `127.0.0.1` (not
  reachable from other machines) and, with `--open`, asks your default
  browser to open it.
- Git context capture runs local `git` read-only commands (no fetch, no
  network).

Recorded commands themselves may use the network; that is the command you
chose to record, not screendoc.
