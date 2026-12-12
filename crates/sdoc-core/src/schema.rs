//! Public session-format schema: versioning and validation.
//!
//! The documented schema lives in `docs/event-schema.md`. This module is
//! the machine-checkable half: [`validate_session`] checks a stored
//! session against the current schema and reports every problem with its
//! file and line, without modifying anything.
//!
//! Version policy (see the doc for the full rules):
//! - The current version is [`crate::event::EVENT_SCHEMA_VERSION`].
//! - Sessions without a recorded version are version 1.
//! - Additive changes (new optional fields, new event types) keep the
//!   version; incompatible changes bump it.
//! - A reader accepts the current and previous major version; a session
//!   from a newer version is reported, not silently misread.

use crate::err::Result;
use crate::event::{EVENT_SCHEMA_VERSION, Event};
use crate::markers::MarkerRecord;
use crate::session::Session;

/// One schema violation in a stored file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaIssue {
    /// Stored file name (`events.jsonl`, `markers.jsonl`, `meta.json`,
    /// `raw.cast`).
    pub file: String,
    /// 1-based line number (0 when the file as a whole is at fault).
    pub line: usize,
    /// What is wrong.
    pub problem: String,
}

impl std::fmt::Display for SchemaIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.problem)
    }
}

/// The oldest schema version this build still reads.
pub const MIN_SUPPORTED_VERSION: u32 = 1;

/// Whether a recorded schema version is readable by this build.
pub fn is_supported(version: u32) -> bool {
    (MIN_SUPPORTED_VERSION..=EVENT_SCHEMA_VERSION).contains(&version)
}

/// Validate a session's stored text files against the documented schema.
///
/// Reports, per file: unparseable metadata, a schema version this build
/// does not support, malformed event or marker lines, and event timestamps
/// that go backwards. Unknown event types and unknown fields are *not*
/// reported: they are the supported forward-compatibility path.
pub fn validate_session(session: &Session) -> Result<Vec<SchemaIssue>> {
    let mut issues = Vec::new();

    match session.read_meta() {
        Ok(meta) => {
            let v = meta.schema_version();
            if !is_supported(v) {
                issues.push(SchemaIssue {
                    file: "meta.json".into(),
                    line: 0,
                    problem: format!(
                        "event schema version {v} is not supported by this build (supports {MIN_SUPPORTED_VERSION}..={EVENT_SCHEMA_VERSION}); upgrade screendoc"
                    ),
                });
            }
        }
        Err(e) => issues.push(SchemaIssue {
            file: "meta.json".into(),
            line: 0,
            problem: format!("metadata does not parse: {e}"),
        }),
    }

    let events = session.read_events_text()?;
    let mut last_at = 0u64;
    for (n, line) in events.lines().enumerate() {
        let line_no = n + 1;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Event>(line) {
            Ok(Event::Unknown) => {}
            Ok(ev) => {
                // Bookmarks can be added at any earlier time after the fact,
                // so they are exempt from the append-order check.
                if matches!(ev, Event::Bookmark { .. }) {
                    continue;
                }
                let at = ev.at_ms();
                if at < last_at {
                    issues.push(SchemaIssue {
                        file: "events.jsonl".into(),
                        line: line_no,
                        problem: format!("timestamp {at} goes backwards (previous {last_at})"),
                    });
                }
                last_at = at.max(last_at);
            }
            Err(e) => issues.push(SchemaIssue {
                file: "events.jsonl".into(),
                line: line_no,
                problem: format!("invalid event: {e}"),
            }),
        }
    }

    let markers = session.read_markers_text()?;
    for (n, line) in markers.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if let Err(e) = serde_json::from_str::<MarkerRecord>(line) {
            issues.push(SchemaIssue {
                file: "markers.jsonl".into(),
                line: n + 1,
                problem: format!("invalid marker record: {e}"),
            });
        }
    }

    let cast = session.read_cast_text()?;
    if let Err(e) = crate::cast_read::parse_cast_text(&cast) {
        issues.push(SchemaIssue {
            file: "raw.cast".into(),
            line: 0,
            problem: format!("cast does not parse: {e}"),
        });
    }

    Ok(issues)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{ChapterSource, Event, Meta, Mode};
    use crate::session::new_session_id;

    fn meta() -> Meta {
        Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: 0,
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: None,
            title: None,
            group: None,
            event_schema: None,
            git: None,
        }
    }

    #[test]
    fn a_fresh_session_validates() -> Result<()> {
        let s = Session::create(&meta())?;
        s.append_event(&Event::SessionStart {
            at_ms: 0,
            shell: Some("bash".into()),
            size: crate::Size::default(),
        })?;
        s.append_event(&Event::Chapter {
            at_ms: 5,
            title: "x".into(),
            source: ChapterSource::Manual,
        })?;
        assert_eq!(validate_session(&s)?, vec![]);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn unknown_events_and_fields_are_accepted() -> Result<()> {
        let s = Session::create(&meta())?;
        s.write_events_text(
            "{\"e\":\"session_start\",\"at_ms\":0,\"shell\":null,\"size\":{\"cols\":80,\"rows\":24},\"future_field\":1}\n\
             {\"e\":\"hologram\",\"at_ms\":1,\"payload\":\"x\"}\n",
        )?;
        assert_eq!(validate_session(&s)?, vec![], "additive changes must not break readers");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn malformed_lines_and_backwards_time_are_reported() -> Result<()> {
        let s = Session::create(&meta())?;
        s.write_events_text(
            "{\"e\":\"chapter\",\"at_ms\":10,\"title\":\"a\",\"source\":\"manual\"}\n\
             {\"e\":\"chapter\",\"at_ms\":5,\"title\":\"b\",\"source\":\"manual\"}\n\
             {\"e\":\"chapter\"\n",
        )?;
        let issues = validate_session(&s)?;
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues[0].problem.contains("backwards"));
        assert!(issues[0].line == 2);
        assert!(issues[1].problem.contains("invalid event"));
        assert!(issues[1].line == 3);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn unsupported_future_version_is_reported() -> Result<()> {
        let mut m = meta();
        m.event_schema = Some(EVENT_SCHEMA_VERSION + 1);
        let s = Session::create(&m)?;
        let issues = validate_session(&s)?;
        assert_eq!(issues.len(), 1);
        assert!(issues[0].problem.contains("not supported"));
        assert!(!is_supported(EVENT_SCHEMA_VERSION + 1));
        assert!(is_supported(1) && is_supported(EVENT_SCHEMA_VERSION));
        s.remove()?;
        Ok(())
    }
}
