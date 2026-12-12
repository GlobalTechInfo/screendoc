use serde::{Deserialize, Serialize};

/// Terminal grid size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    /// Width in columns.
    pub cols: u16,
    /// Height in rows.
    pub rows: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self { cols: 120, rows: 30 }
    }
}

impl From<(u16, u16)> for Size {
    fn from((cols, rows): (u16, u16)) -> Self {
        Self { cols, rows }
    }
}

impl std::fmt::Display for Size {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.cols, self.rows)
    }
}

/// Origin of a chapter marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChapterSource {
    /// Derived automatically from a command boundary.
    Auto,
    /// Added manually by the user (`screendoc chapter`).
    Manual,
}

/// How a session was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Command executed inside a recorded pseudo-terminal.
    Wrapper,
    /// Existing tmux pane streamed via `pipe-pane`.
    Tmux,
    /// Shell journal only (ambient hooks, no raw byte stream).
    Journal,
}

/// Version of the public event schema (see `docs/event-schema.md`).
///
/// Bumped only for incompatible changes; additive changes (new optional
/// fields, new event types) keep the version, and readers must tolerate
/// them. Sessions without a recorded version are version 1.
pub const EVENT_SCHEMA_VERSION: u32 = 1;

/// A structured event in a session log.
///
/// All timestamps are milliseconds since session start.
///
/// Unknown event types (written by a newer screendoc) deserialize as
/// [`Event::Unknown`] instead of failing, and unknown fields on known
/// events are ignored: a compatible reader never breaks on additive
/// changes. `Unknown` events carry no data and are skipped by consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "e", rename_all = "snake_case")]
pub enum Event {
    /// The session started.
    SessionStart {
        /// Milliseconds since start (always 0).
        at_ms: u64,
        /// The recorded shell, if known.
        shell: Option<String>,
        /// The initial terminal size.
        size: Size,
    },
    /// A command boundary captured at the prompt, with exit status.
    Command {
        /// Milliseconds since start.
        at_ms: u64,
        /// 1-based sequence number of the command within the session.
        seq: u64,
        /// Exit status of the command, or `-1` when unknown.
        exit_code: i32,
        /// The command text as entered.
        command: String,
    },
    /// A chapter marker (automatic or manual).
    Chapter {
        /// Milliseconds since start.
        at_ms: u64,
        /// Chapter title.
        title: String,
        /// Where the chapter came from.
        source: ChapterSource,
    },
    /// The terminal was resized.
    Resize {
        /// Milliseconds since start.
        at_ms: u64,
        /// The new size.
        size: Size,
    },
    /// The session ended.
    SessionEnd {
        /// Milliseconds since start.
        at_ms: u64,
        /// Human-readable end reason.
        reason: String,
    },
    /// A named bookmark / annotation at a point in the recording.
    Bookmark {
        /// Milliseconds since start.
        at_ms: u64,
        /// The annotation text.
        title: String,
    },
    /// An event type this reader does not know (forward compatibility).
    #[serde(other)]
    Unknown,
}

impl Event {
    /// The millisecond timestamp of this event.
    pub fn at_ms(&self) -> u64 {
        match self {
            Self::SessionStart { at_ms, .. }
            | Self::Command { at_ms, .. }
            | Self::Chapter { at_ms, .. }
            | Self::Resize { at_ms, .. }
            | Self::SessionEnd { at_ms, .. }
            | Self::Bookmark { at_ms, .. } => *at_ms,
            Self::Unknown => 0,
        }
    }
}

/// Persisted session metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    /// The opaque session identifier.
    pub id: String,
    /// Lifecycle state; `None` for sessions recorded before it existed
    /// (see [`Meta::state`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<Lifecycle>,
    /// Wall-clock start time, Unix milliseconds.
    pub started_unix_ms: u64,
    /// The recorded shell, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Working directory the session started in, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// How the session was recorded.
    pub mode: Mode,
    /// Whether a raw byte stream (video) is available.
    pub video: bool,
    /// tmux pane target this session was streamed from, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_target: Option<String>,
    /// Duration in milliseconds, set at finalization.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Human-provided title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Group name linking sessions recorded from the same tmux session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Event schema version that wrote this session; `None` for sessions
    /// recorded before it was persisted (they are version 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_schema: Option<u32>,
    /// Local Git context at record time, when captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<crate::git::GitContext>,
}
/// Lifecycle state of a session, persisted in `meta.json`.
///
/// Transitions:
/// - `Recording → Finalizing → Finalized` on a clean recording.
/// - `Finalizing → RecoveryRequired` when finalization fails (the
///   `FinalizeGuard` in `Session` writes it on error or panic).
/// - `Recording`/`Finalizing` left in `meta.json` mean the process died:
///   the session is interrupted, not finalized.
/// - `Corrupt` marks unreadable files or failed integrity checks.
///
/// The state describes the files and finalization, not the recorded
/// command: a recording stopped with Ctrl-C, SIGTERM or a hangup is
/// finalized cleanly (its end reason in the event log says it was
/// interrupted).
///
/// A session that predates lifecycle states has none persisted; see
/// [`Meta::state`] for how it is derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    /// The recorder is still writing.
    Recording,
    /// The recording ended and finalization is in progress.
    Finalizing,
    /// Finalization completed; the session is clean.
    Finalized,
    /// The recording or finalization did not complete.
    Interrupted,
    /// Files are unreadable or failed an integrity check.
    Corrupt,
    /// Finalization failed part-way; run `screendoc recover`.
    RecoveryRequired,
}

impl Lifecycle {
    /// Whether this state needs `screendoc recover` (or manual review).
    pub fn needs_recovery(self) -> bool {
        // `recording` too: a crashed recorder leaves it behind. `recover`
        // refuses to repair it without `--force` (it may still be live).
        matches!(
            self,
            Self::Recording
                | Self::Finalizing
                | Self::Interrupted
                | Self::Corrupt
                | Self::RecoveryRequired
        )
    }
}

impl std::fmt::Display for Lifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Recording => "recording",
            Self::Finalizing => "finalizing",
            Self::Finalized => "finalized",
            Self::Interrupted => "interrupted",
            Self::Corrupt => "corrupt",
            Self::RecoveryRequired => "recovery_required",
        };
        f.write_str(name)
    }
}

impl Meta {
    /// The event schema version of this session (1 when not recorded).
    pub fn schema_version(&self) -> u32 {
        self.event_schema.unwrap_or(1)
    }

    /// The effective lifecycle state.
    ///
    /// Sessions that predate lifecycle states have none persisted: a
    /// recorded duration means it was finalized, otherwise it is treated
    /// as interrupted (never claim a clean finish without evidence).
    pub fn state(&self) -> Lifecycle {
        self.lifecycle.unwrap_or(if self.duration_ms.is_some() {
            Lifecycle::Finalized
        } else {
            Lifecycle::Interrupted
        })
    }
}
