//! Read-only secret preflight ("safe share") for sessions.
//!
//! [`inspect_session`] scans every persisted text field with the built-in
//! secret detectors and any user rules, and reports *where* something
//! matched (file, field, line) with a masked preview. It never modifies the
//! session and never prints a matched credential: the preview masks the
//! match and its surroundings with the same rules that a redaction would
//! apply.
//!
//! The report is best-effort by nature: regular expressions cannot
//! guarantee that every secret is found (see [`InspectReport::limitations`]).

use crate::err::{CoreError, Result};
use crate::redact::{CompiledRule, mask_rules};
use crate::session::Session;

/// One potential secret found by the preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretFinding {
    /// Detector (rule) name.
    pub rule: String,
    /// Stored file the match was found in (`raw.cast`, `events.jsonl`, …).
    pub file: String,
    /// Field within that file (`output`, `command`, `title`, …).
    pub field: String,
    /// 1-based line number in the stored file.
    pub line: usize,
    /// Masked context: the match is replaced by the rule name, and the
    /// surrounding text is itself masked with every rule.
    pub preview: String,
    /// Whether redaction rewrites this field. Findings in structural
    /// fields (event type, sizes, shell, …) are reported but cannot be
    /// masked, so an apply never claims to have handled them.
    pub editable: bool,
}

/// Per-artifact inspection outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactStatusKind {
    /// Scanned; no match.
    Inspected,
    /// Scanned; matches found (redaction masks them).
    Sanitized,
    /// Removed because it cannot be proven to match sanitized source.
    Invalidated,
    /// Cannot be scanned safely (e.g. rendered images).
    Unsupported,
    /// Could not be read.
    Failed,
}

impl std::fmt::Display for ArtifactStatusKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Inspected => "inspected",
            Self::Sanitized => "sanitized",
            Self::Invalidated => "invalidated",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        })
    }
}

/// One artifact's inspection outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactStatus {
    /// Artifact name relative to the session directory.
    pub file: String,
    /// Outcome.
    pub status: ArtifactStatusKind,
    /// Why (never contains matched values).
    pub detail: String,
}

/// Result of a preflight scan.
#[derive(Debug, Clone)]
pub struct InspectReport {
    /// Session id scanned.
    pub session: String,
    /// Whether the session is encrypted at rest.
    pub encrypted: bool,
    /// Rule names that were applied, in order.
    pub rules: Vec<String>,
    /// Findings, in file/line order.
    pub findings: Vec<SecretFinding>,
    /// What the scan could not do; always non-empty.
    pub limitations: Vec<String>,
    /// Per-artifact outcome, from the canonical session inventory.
    pub artifacts: Vec<ArtifactStatus>,
}

impl InspectReport {
    /// Whether every artifact was inspected, sanitized or invalidated.
    ///
    /// A "clean" Safe Share result requires this: an uninspectable artifact
    /// (a rendered image, an unreadable file) must never look clean.
    pub fn is_complete(&self) -> bool {
        self.artifacts.iter().all(|a| {
            matches!(
                a.status,
                ArtifactStatusKind::Inspected
                    | ArtifactStatusKind::Sanitized
                    | ArtifactStatusKind::Invalidated
            )
        })
    }

    /// The documented JSON form (`--json`).
    pub fn to_json(&self, applied: bool) -> serde_json::Value {
        let mut by_rule = std::collections::BTreeMap::<&str, usize>::new();
        let mut by_file = std::collections::BTreeMap::<&str, usize>::new();
        for f in &self.findings {
            *by_rule.entry(&f.rule).or_default() += 1;
            *by_file.entry(&f.file).or_default() += 1;
        }
        serde_json::json!({
            "session": self.session,
            "encrypted": self.encrypted,
            "rules": self.rules,
            "findings": self.findings.iter().map(|f| serde_json::json!({
                "rule": f.rule,
                "file": f.file,
                "field": f.field,
                "line": f.line,
                "preview": f.preview,
            })).collect::<Vec<_>>(),
            "counts": {
                "total": self.findings.len(),
                "by_rule": by_rule,
                "by_file": by_file,
            },
            "limitations": self.limitations,
            "complete": self.is_complete(),
            "artifacts": self.artifacts.iter().map(|a| serde_json::json!({
                "file": a.file,
                "status": a.status.to_string(),
                "detail": a.detail,
            })).collect::<Vec<_>>(),
            "applied": applied,
        })
    }
}

/// The scan limitations, always reported so a clean result is not read as
/// a guarantee.
pub fn default_limitations() -> Vec<String> {
    [
        "regex detectors are best-effort: no rule set can guarantee that every secret is found",
        "a secret split across output chunks, ANSI escapes or event boundaries may be missed",
        "only stored text is scanned; rendered artifacts (GIF/MP4/HTML) and frame images are not",
        "encoded or transformed payloads (base64, compressed) are not decoded before matching",
        "matching is line-oriented: a multiline secret (e.g. a PEM block spanning lines) may be missed",
        "coverage is exactly the applied rule set: review it before trusting a clean result",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Scan a session for likely secrets without modifying it.
pub fn inspect_session(session: &Session, rules: &[CompiledRule]) -> Result<InspectReport> {
    match crate::session::with_session_lock(session.dir(), || inspect_locked(session, rules)) {
        Ok(r) => Ok(r),
        // Read-only storage: the lock file cannot be created, but nothing can
        // change concurrently on a read-only mount either.
        Err(CoreError::Io(e)) if is_read_only(&e) => inspect_locked(session, rules),
        Err(e) => Err(e),
    }
}

/// Whether an I/O error means the store is read-only.
fn is_read_only(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied
        || e.raw_os_error() == Some(30) // EROFS (Linux)
        || e.raw_os_error() == Some(5) // EROFS/access denied (Windows)
}

fn inspect_locked(session: &Session, rules: &[CompiledRule]) -> Result<InspectReport> {
    let mut findings = Vec::new();
    let mut artifacts: Vec<ArtifactStatus> = Vec::new();

    // Inventory-driven pass: anything the typed scan below does not cover
    // (raw capture, recovery backups, scratch files, frames) is handled
    // here, so no persisted artifact is silently omitted.
    let primary = ["raw.cast", "events.jsonl", "markers.jsonl", "meta.json"];
    for art in session.artifacts()? {
        if primary.contains(&art.name.as_str()) {
            continue;
        }
        if art.kind == crate::session::ArtifactKind::Derived {
            artifacts.push(ArtifactStatus {
                file: art.name,
                status: ArtifactStatusKind::Unsupported,
                detail: "rendered image: text scanning cannot prove it safe; redaction deletes it"
                    .into(),
            });
            continue;
        }
        let before = findings.len();
        match std::fs::read(&art.path) {
            Err(e) => artifacts.push(ArtifactStatus {
                file: art.name,
                status: ArtifactStatusKind::Failed,
                detail: format!("cannot be read ({e})"),
            }),
            Ok(bytes) if bytes.is_empty() => artifacts.push(ArtifactStatus {
                file: art.name,
                status: ArtifactStatusKind::Inspected,
                detail: "empty".into(),
            }),
            Ok(bytes)
                if session.is_encrypted()
                    && art.name != "raw.bin"
                    && (bytes.starts_with(crate::encryption::MAGIC)
                        || bytes.starts_with(crate::encryption::MAGIC_V2)) =>
            {
                artifacts.push(ArtifactStatus {
                    file: art.name,
                    status: ArtifactStatusKind::Inspected,
                    detail: "encrypted at rest: no plaintext to scan".into(),
                })
            }
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                for (n, line) in text.lines().enumerate() {
                    scan_text(&mut findings, rules, &art.name, "text", n + 1, line);
                }
                let hit = findings.len() - before;
                artifacts.push(ArtifactStatus {
                    file: art.name,
                    // Read-only: a match is reported, not called sanitized.
                    status: ArtifactStatusKind::Inspected,
                    detail: if hit > 0 {
                        format!("{hit} match(es) found (redaction masks them)")
                    } else {
                        "scanned".into()
                    },
                });
            }
        }
    }

    // raw.cast: the payload of o/i events (as written by redaction).
    let cast_text = session.read_cast_text()?;
    let mut cast_problem: Option<String> = None;
    for (n, line) in cast_text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<serde_json::Value>(trimmed) {
            // The v2 header object.
            Ok(v) if v.is_object() => {}
            // A well-formed event array: scan the o/i payloads.
            Ok(v) if v.as_array().is_some_and(|a| a.len() >= 3) => {
                let arr = v.as_array().expect("checked");
                if matches!(arr[1].as_str(), Some("o") | Some("i"))
                    && let Some(text) = arr[2].as_str()
                {
                    scan_text(&mut findings, rules, "raw.cast", "output", n + 1, text);
                }
            }
            // Anything else - a torn line, a truncated object - is still
            // text that could hold a secret, and it proves the cast is
            // incomplete.
            _ => {
                scan_text(&mut findings, rules, "raw.cast", "unparsed", n + 1, trimmed);
                cast_problem.get_or_insert_with(|| format!("line {} is malformed", n + 1));
            }
        }
    }
    // A cast that does not parse (truncated, torn) cannot be proven safe:
    // the share must fail closed rather than publish a partial recording.
    if let Some(problem) = cast_problem {
        artifacts.push(ArtifactStatus {
            file: "raw.cast".into(),
            status: ArtifactStatusKind::Failed,
            detail: format!("{problem}; the cast may be truncated or torn"),
        });
    }

    // events.jsonl
    let ev_text = session.read_events_text()?;
    for (n, line) in ev_text.lines().enumerate() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim())
            && let Some(obj) = v.as_object()
        {
            // Every string field, so a future field is not silently unscanned.
            for (field, value) in obj {
                if let Some(text) = value.as_str() {
                    scan_text(&mut findings, rules, "events.jsonl", field, n + 1, text);
                }
            }
        } else if !line.trim().is_empty() {
            scan_text(&mut findings, rules, "events.jsonl", "unparsed", n + 1, line.trim());
        }
    }

    // markers.jsonl
    let mk_text = session.read_markers_text()?;
    for (n, line) in mk_text.lines().enumerate() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim())
            && let Some(marker) = v.get("marker").and_then(|m| m.as_object())
        {
            for (field, value) in marker {
                if let Some(text) = value.as_str() {
                    scan_text(&mut findings, rules, "markers.jsonl", field, n + 1, text);
                }
            }
        } else if !line.trim().is_empty() {
            scan_text(&mut findings, rules, "markers.jsonl", "unparsed", n + 1, line.trim());
        }
    }

    // meta.json: user-provided free text.
    let meta = session.read_meta()?;
    for (field, value) in [("title", &meta.title), ("group", &meta.group), ("cwd", &meta.cwd)] {
        if let Some(text) = value {
            scan_text(&mut findings, rules, "meta.json", field, 1, text);
        }
    }
    if let Some(g) = &meta.git {
        scan_text(&mut findings, rules, "meta.json", "git.repo", 1, &g.repo);
        scan_text(&mut findings, rules, "meta.json", "git.branch", 1, &g.branch);
    }

    for name in primary {
        let hits = findings.iter().filter(|f| f.file == name).count();
        artifacts.push(ArtifactStatus {
            file: name.to_string(),
            status: ArtifactStatusKind::Inspected,
            detail: if hits > 0 {
                format!("{hits} match(es) found (redaction masks them)")
            } else {
                "scanned".into()
            },
        });
    }
    artifacts.sort_by(|a, b| a.file.cmp(&b.file));

    Ok(InspectReport {
        session: session.id().to_string(),
        encrypted: session.is_encrypted(),
        rules: rules.iter().map(|r| r.name.clone()).collect(),
        findings,
        limitations: default_limitations(),
        artifacts,
    })
}

/// The shared field policy: which text fields redaction rewrites.
///
/// Inspection scans every string field, but only these are editable - a
/// match in structural data (an event type, a terminal size, the shell
/// name) cannot be masked without corrupting the record.
pub fn is_editable(file: &str, field: &str) -> bool {
    match file {
        "events.jsonl" => matches!(field, "command" | "title" | "reason"),
        "markers.jsonl" => matches!(field, "command" | "title"),
        "meta.json" => matches!(field, "title" | "group" | "cwd" | "git.repo" | "git.branch"),
        // Cast payloads, the raw capture, hook scripts and scratch files
        // are masked as text; unparsed lines are preserved as-is.
        _ => field != "unparsed",
    }
}

/// Apply every rule to one text field and record each match.
fn scan_text(
    findings: &mut Vec<SecretFinding>,
    rules: &[CompiledRule],
    file: &str,
    field: &str,
    line: usize,
    text: &str,
) {
    for rule in rules {
        for m in rule.re.find_iter(text) {
            findings.push(SecretFinding {
                rule: rule.name.clone(),
                file: file.to_string(),
                field: field.to_string(),
                line,
                preview: masked_preview(text, m.start(), m.end(), &rule.name, rules),
                editable: is_editable(file, field),
            });
        }
    }
}

/// A short context window around a match with the match replaced by the
/// rule name and the context masked by every rule, so no credential is
/// ever printed.
fn masked_preview(
    text: &str,
    start: usize,
    end: usize,
    rule: &str,
    rules: &[CompiledRule],
) -> String {
    const CTX: usize = 30;
    // Mask the whole token around the match: a rule that matched only part
    // of a credential must not leave the rest visible in the context.
    let (start, end) = expand_token(text, start, end);
    let before_start = text[..start].char_indices().rev().nth(CTX - 1).map(|(i, _)| i).unwrap_or(0);
    let after_end = text[end..].char_indices().nth(CTX).map(|(i, _)| end + i).unwrap_or(text.len());
    let (before, _) = mask_rules(&text[before_start..start], rules);
    let (after, _) = mask_rules(&text[end..after_end], rules);
    let lead = if before_start > 0 { "…" } else { "" };
    let trail = if after_end < text.len() { "…" } else { "" };
    format!("{lead}{before}[{rule}]{after}{trail}")
}

/// Widen `[start, end)` to the surrounding non-whitespace token.
fn expand_token(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut s = start;
    while s > 0 {
        let prev = text[..s].chars().next_back().expect("s > 0 is a char boundary");
        if prev.is_whitespace() {
            break;
        }
        s -= prev.len_utf8();
    }
    let mut e = end;
    for c in text[e..].chars() {
        if c.is_whitespace() {
            break;
        }
        e += c.len_utf8();
    }
    (s, e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Meta, Mode};
    use crate::redact::secret_rules;

    fn meta() -> Meta {
        Meta {
            id: crate::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: crate::session::now_unix_ms(),
            shell: Some("bash".into()),
            cwd: Some("/home/user/project".into()),
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: None,
            title: Some("deploy".into()),
            group: None,
            event_schema: None,
            git: None,
        }
    }

    #[test]
    fn finds_credentials_in_every_field_and_never_shows_them() -> Result<()> {
        let mut m = meta();
        m.cwd = Some("dir AKIAIOSFODNN7EXAMPLE".into());
        m.title = Some("deploy ghp_ABCDEFghijklmnopQKLMNOpqrs".into());
        let s = Session::create(&m)?;
        s.append_event(&Event::Command {
            at_ms: 1,
            seq: 1,
            exit_code: 0,
            command: "export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE".into(),
        })?;
        s.write_cast_text("[0.0, \"o\", \"token sk-abcdefghijklmnopqrstuvwxyz\"]\n")?;

        let report = inspect_session(&s, &secret_rules())?;
        assert!(!report.findings.is_empty());
        let files: std::collections::HashSet<_> =
            report.findings.iter().map(|f| f.file.as_str()).collect();
        assert!(files.contains("meta.json"));
        assert!(files.contains("events.jsonl"));
        assert!(files.contains("raw.cast"));
        for f in &report.findings {
            assert!(!f.preview.contains("AKIAIOSFODNN7EXAMPLE"), "leak: {}", f.preview);
            assert!(!f.preview.contains("ghp_ABCDEF"), "leak: {}", f.preview);
            assert!(!f.preview.contains("sk-abcdefghijklmnop"), "leak: {}", f.preview);
            assert!(f.preview.contains(&format!("[{}]", f.rule)));
        }
        assert!(!report.limitations.is_empty());
        // Read-only: the session is unchanged.
        assert!(s.read_events_text()?.contains("AKIAIOSFODNN7EXAMPLE"));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn clean_and_false_positive_texts_produce_no_findings() -> Result<()> {
        let m = meta();
        let s = Session::create(&m)?;
        s.append_event(&Event::Chapter {
            at_ms: 1,
            title: "build and test".into(),
            source: crate::event::ChapterSource::Manual,
        })?;
        // Too short to be an AWS key: a false-positive shape, not a secret.
        s.write_cast_text("[0.0, \"o\", \"AKIA123 is not a key\"]\n")?;
        let report = inspect_session(&s, &secret_rules())?;
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn custom_rules_are_applied() -> Result<()> {
        let m = meta();
        let s = Session::create(&m)?;
        s.write_cast_text("[0.0, \"o\", \"internal-token 42abc\"]\n")?;
        let rules = vec![CompiledRule {
            name: "internal".into(),
            re: regex::Regex::new("42abc").unwrap(),
            replacement: "***".into(),
        }];
        let report = inspect_session(&s, &rules)?;
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].rule, "internal");
        assert!(!report.findings[0].preview.contains("42abc"));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn encrypted_sessions_are_scanned_through_decryption() -> Result<()> {
        let m = meta();
        let s = Session::create_encrypted(&m)?;
        s.append_event(&Event::Command {
            at_ms: 1,
            seq: 1,
            exit_code: 0,
            // Clearly a placeholder; still matches the bearer-token shape
            // the detector targets.
            command: "the server said: Bearer placeholder-placeholder=".into(),
        })?;
        let report = inspect_session(&s, &secret_rules())?;
        assert!(report.encrypted);
        assert!(report.findings.iter().any(|f| f.rule == "bearer-token"));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn json_contract_has_the_documented_fields() -> Result<()> {
        let m = meta();
        let s = Session::create(&m)?;
        let report = inspect_session(&s, &secret_rules())?;
        let v = report.to_json(false);
        for k in ["session", "encrypted", "rules", "findings", "counts", "limitations", "applied"] {
            assert!(v.get(k).is_some(), "missing {k}");
        }
        assert_eq!(v["applied"], false);
        assert_eq!(v["counts"]["total"], 0);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn every_inventoried_artifact_is_inspected_or_flagged() -> Result<()> {
        let m = meta();
        let s = Session::create(&m)?;
        // A leftover tmux capture with a secret.
        std::fs::write(s.raw_capture_path(), "AKIAIOSFODNN7EXAMPLE\n")?;
        // A recovery backup with a secret.
        let bdir = s.dir().join(".recovery-backup-1");
        std::fs::create_dir_all(&bdir)?;
        std::fs::write(bdir.join("raw.cast"), "ghp_ABCDEFghijklmnopQKLMNOpqrs\n")?;
        // Derived frames cannot be scanned.
        std::fs::create_dir_all(s.frames_dir())?;
        std::fs::write(s.frames_dir().join("f.png"), b"png")?;

        let report = inspect_session(&s, &secret_rules())?;
        assert!(report.findings.iter().any(|f| f.file == "raw.bin"), "{:?}", report.findings);
        assert!(report.findings.iter().any(|f| f.file.starts_with(".recovery-backup-")));
        let status =
            |name: &str| report.artifacts.iter().find(|a| a.file == name).map(|a| a.status);
        assert_eq!(status("frames/f.png"), Some(ArtifactStatusKind::Unsupported));
        assert_eq!(status("raw.bin"), Some(ArtifactStatusKind::Inspected));
        assert!(!report.is_complete(), "an unscannable artifact means incomplete");
        for f in &report.findings {
            assert!(!f.preview.contains("AKIAIOSFODNN7EXAMPLE"), "leak: {}", f.preview);
            assert!(!f.preview.contains("ghp_ABCDEF"), "leak: {}", f.preview);
        }
        let v = report.to_json(false);
        assert_eq!(v["complete"], false);
        assert!(v["artifacts"].as_array().unwrap().iter().any(|a| a["status"] == "unsupported"));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn a_clean_session_is_complete() -> Result<()> {
        let m = meta();
        let s = Session::create(&m)?;
        let report = inspect_session(&s, &secret_rules())?;
        assert!(report.is_complete());
        for name in ["meta.json", "events.jsonl", "markers.jsonl", "raw.cast"] {
            assert!(report.artifacts.iter().any(|a| a.file == name), "{name} missing");
        }
        s.remove()?;
        Ok(())
    }
}
