# Session format schema

The public, versioned description of what screendoc stores. A third-party
tool can read a session from this document alone.

**Event schema version: 1** (`sdoc_core::event::EVENT_SCHEMA_VERSION`).

## Where it lives

```
~/.screendoc/sessions/<id>/
├── meta.json        # session metadata (plaintext, also for encrypted sessions)
├── events.jsonl     # structured event log, one JSON object per line
├── markers.jsonl    # raw shell-hook markers, one record per line
├── raw.cast         # asciinema v2 byte stream
└── frames/          # derived frame images (not part of the schema)
```

With `--encrypt`, `events.jsonl`, `markers.jsonl` and `raw.cast` are
encrypted record logs (`SDOC2ENC`; the file starts with that ASCII magic;
see `docs/design.md`); `meta.json` stays plaintext by design so listing
works without the key. Readers use
screendoc or the key file at `~/.screendoc/key` to decrypt.

## meta.json

A JSON object. Required: `id`, `started_unix_ms`, `mode`, `video`.
Optional fields are omitted when absent, not written as `null`.

| field | type | meaning |
|---|---|---|
| `id` | string | Session id (opaque, also the directory name). |
| `started_unix_ms` | u64 | Wall-clock start, Unix milliseconds. |
| `shell` | string? | Recorded shell, if known. |
| `cwd` | string? | Working directory at start. |
| `mode` | `"wrapper"` \| `"tmux"` \| `"journal"` | How it was recorded. |
| `video` | bool | Whether a raw byte stream exists. |
| `pane_target` | string? | tmux pane for tmux mode. |
| `duration_ms` | u64? | Set at finalization. |
| `title` | string? | Human title. |
| `group` | string? | tmux session group. |
| `lifecycle` | string? | `recording`, `finalizing`, `finalized`, `interrupted`, `corrupt`, `recovery_required`. Absent in old sessions. |
| `event_schema` | u32? | Schema version that wrote the session. Absent means 1. |
| `git` | object? | Local Git context: `repo`, `branch`, `commit`, `dirty`. Plaintext metadata, like `cwd`. |

Readers must ignore unknown fields.

## events.jsonl

One JSON object per line, tagged by `e`. **All `at_ms` values are
milliseconds since session start** (u64).

| `e` | fields |
|---|---|
| `session_start` | `at_ms`, `shell` (string?), `size` `{cols, rows}` |
| `command` | `at_ms`, `seq` (u64, 1-based), `exit_code` (i32, `-1` unknown), `command` (string) |
| `chapter` | `at_ms`, `title` (string), `source` (`"auto"` \| `"manual"`) |
| `resize` | `at_ms`, `size` `{cols, rows}` |
| `session_end` | `at_ms`, `reason` (string) |
| `bookmark` | `at_ms`, `title` (string, the annotation) |

All fields listed for a type are required. Event types and fields not
listed here may be added by newer versions (see *Compatibility*).

### Ordering guarantees

- Lines are in append order; that order is authoritative.
- `at_ms` is non-decreasing in files written by screendoc, but readers
  should not rely on strict ordering (events can share a timestamp, and
  the log is appended from several processes in ambient mode). Sort by
  `at_ms` if time order matters.
- `bookmark` events are annotations added after the fact: they can carry
  an `at_ms` earlier than the preceding event, so they are exempt from
  append-order expectations.
- A session normally starts with `session_start` and ends with
  `session_end`; an interrupted session may lack the final event.

## markers.jsonl

Raw records from shell hooks, appended before they are merged into the
event log:

```json
{"ts_unix_ms":1700000000000,"marker":{"k":"cmd","seq":1,"exit_code":0,"command":"cargo test"}}
```

`ts_unix_ms` is **wall-clock** Unix milliseconds (unlike `at_ms`). Marker
kinds: `cmd` (`seq`, `exit_code`, `command`), `cmd_start` (`seq`,
`command`), `cmd_end` (`seq`, `exit_code`), `chapter` (`title`).

## raw.cast

asciinema v2: a JSON header line (`{"version":2,"width":..,"height":..,
..}`) followed by one JSON array per event: `[time_seconds, "o"|"i"|"r"|
"m", data]`. `time_seconds` is a float in seconds since start.

## Compatibility

- **Unknown fields** on a known object are ignored by readers.
- **Unknown event types** are skipped by readers (they are not errors).
  They are lost when a file is rewritten through the typed event model;
  redaction rewrites raw JSON and preserves them.
- **Completeness**: an encrypted content log without a completion record
  is an interrupted recording; `meta.json`'s `lifecycle` says whether the
  session finalized. See `screendoc recover`.

## Versioning policy

- The version is per session, recorded in `meta.json.event_schema`.
  Sessions without it are version 1.
- **Compatible (same version):** adding optional fields, adding new event
  types, adding new marker kinds, relaxing constraints. Readers must
  tolerate them as described above.
- **Incompatible (version bump):** removing or renaming fields, changing
  a field's type, unit or meaning, removing event types, changing
  ordering guarantees. The writer emits the new version; readers accept
  `MIN_SUPPORTED_VERSION ..= EVENT_SCHEMA_VERSION` (currently 1..=1) and
  report anything newer instead of misreading it.
- **Compatibility window:** a build reads the current version and the
  previous one whenever possible. Old sessions are never rewritten in
  place by a newer version without an explicit command.
- **Migration:** there is no automatic migration. Imported asciinema
  casts are normalized through `screendoc import`; existing sessions are
  read as-is. A future incompatible version ships a migration tool and a
  fixture set for both versions (see `crates/sdoc-core/tests/fixtures/`).

## Validation

```sh
screendoc validate <id>          # human output; 0 valid, 1 issues, 2 unreadable
screendoc validate <id> --json   # {"session","schema_version","valid","issues":[...]}
```

The validator (`sdoc_core::validate_session`) checks that metadata parses
and its version is supported, that every event and marker line parses,
that event timestamps do not go backwards, and that the cast parses. It
does not decrypt or judge content.

## Example

A minimal session, as stored:

```
meta.json:    {"id":"1700000000000-42-0","started_unix_ms":1700000000000,"shell":"bash","mode":"wrapper","video":true,"duration_ms":1000,"event_schema":1,"lifecycle":"finalized"}
events.jsonl: {"e":"session_start","at_ms":0,"shell":"bash","size":{"cols":80,"rows":24}}
              {"e":"command","at_ms":120,"seq":1,"exit_code":0,"command":"cargo test"}
              {"e":"chapter","at_ms":120,"title":"cargo test","source":"auto"}
              {"e":"session_end","at_ms":1000,"reason":"exit 0"}
raw.cast:     {"version":2,"width":80,"height":24,...}
              [0.12, "o", "$ cargo test\r\n"]
```

Runnable samples are in `crates/sdoc-core/tests/fixtures/`
(`events-v1.jsonl`, `events-v1-unknown.jsonl`, `markers-v1.jsonl`,
`meta-legacy.json`, `meta-v1.json`), exercised by
`crates/sdoc-core/tests/schema_fixtures.rs`.
