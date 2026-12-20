//! screendoc core: event model, session storage, asciinema cast writing, marker demuxing.
//!
//! The source of truth for a recording is the event log (`events.jsonl`) plus
//! the raw asciinema byte stream (`raw.cast`). All derived outputs (GIF, MP4,
//! web player) are rendered from these two artifacts.

/// Session analytics (local-only metrics from stored events).
pub mod analytics;
/// Interactive session browser data layer (list, detail, search).
pub mod browse;
/// Asciinema 2.x cast-file writing.
pub mod cast;
/// Reading asciinema v2/v3 cast files into a unified event list.
pub mod cast_read;
/// Deterministic comparison of two sessions.
pub mod compare;
/// User configuration loading.
pub mod config;
/// Optional at-rest encryption for session content files.
pub mod encryption;
/// Core error types.
pub mod err;
/// The structured event model.
pub mod event;
/// Optional local Git context for recordings.
pub mod git;
/// Command success/failure insights, per session or a pair.
pub mod insights;
/// Read-only secret preflight for sharing a session.
pub mod inspect;
/// Inline marker encoding and byte-stream demultiplexing.
pub mod markers;
/// Secret redaction for recorded sessions.
pub mod redact;
/// Public session-format schema: versioning and validation.
pub mod schema;
/// On-disk session layout and lifecycle.
pub mod session;
/// Safe Share preparation: staged, redacted, verified share bundles.
pub mod share;
/// Process-wide Ctrl-C flag (register-once handler).
pub mod signal;

pub mod tags;

pub mod views;

pub use analytics::{Analytics, AnalyticsOptions, analyze};
pub use browse::{
    ChapterInfo, ListOptions, ListPage, SearchHit, SearchResult, SessionDetail, SessionSummary,
    SortOrder, list_sessions, parse_lifecycle, parse_mode, search, session_detail,
};
pub use cast::CastWriter;
pub use cast_read::{CastEvent, ParsedCast, parse_cast_size, parse_cast_text};
pub use compare::{CompareOptions, Comparison, compare};
pub use config::Config;
pub use encryption::{EncWriter, SessionKey};
pub use err::{CoreError, Result, is_storage_full};
pub use event::{ChapterSource, Event, Lifecycle, Meta, Mode, Size};
pub use git::GitContext;
pub use insights::{
    CommandOutcome, CompareInsights, InsightsOptions, LongCommand, RepeatedFailure,
    SessionInsights, compare_insights, session_insights,
};
pub use inspect::{InspectReport, SecretFinding, inspect_session};
pub use markers::{Marker, MarkerReader, MarkerRecord, merge_markers, shorten};
pub use redact::{
    CompiledRule, RedactSummary, RedactionSummary, SecretPolicy, apply_secret_policy,
    compile_pattern, mask_rules, parse_rules_file, redact_segments, redact_session,
    redact_session_rules, secret_rules, strip_ansi,
};
pub use schema::{SchemaIssue, validate_session};
pub use session::{FileRecovery, RecoveryAction, RecoveryReport, Session};
pub use share::{ShareBundle, prepare_share};
