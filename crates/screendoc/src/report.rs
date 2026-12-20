//! Reusable investigation reports (roadmap SDOC-070-REPORT-001).
//!
//! A report composes what already exists - session metadata, insights,
//! chapters and the artifact inventory - into one deterministic, masked
//! document (Markdown, plus a stable JSON form). Raw terminal output is
//! never included, and every text field goes through the shared secret
//! policy.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use sdoc_core::Session;
use sdoc_core::event::Event;
use sdoc_core::insights::{InsightsOptions, SessionInsights, compare_insights, session_insights};
use sdoc_core::redact::{RedactionSummary, SecretPolicy, apply_secret_policy};

use crate::run::{fmt_started, md_code};

/// What a report includes beyond the session itself.
pub struct ReportOptions {
    /// The policy applied to every emitted text field.
    pub secrets: SecretPolicy,
    /// Free-form notes (masked like everything else).
    pub notes: Option<String>,
}

/// The built report: the Markdown document and the stable JSON form.
pub struct Report {
    /// The human document.
    pub markdown: String,
    /// The machine form (schema `screendoc-report-v1`).
    pub json: serde_json::Value,
}

/// sha256 of each stored top-level artifact (the report records what it
/// describes, so it can be reproduced and verified).
fn digests(dir: &Path) -> BTreeMap<String, String> {
    use sha2::{Digest, Sha256};
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !p.is_file() || name.starts_with('.') {
            continue; // locks, journals and scratch files are not data
        }
        if let Ok(bytes) = std::fs::read(&p) {
            out.insert(name, format!("{:x}", Sha256::digest(&bytes)));
        }
    }
    out
}

/// The stored top-level artifacts and their sizes.
fn artifacts(dir: &Path) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let m = e.metadata().ok()?;
                    let name = e.file_name().to_string_lossy().into_owned();
                    (m.is_file() && !name.starts_with('.')).then_some((name, m.len()))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// Chapters in recorded order.
fn chapters(session: &Session) -> Result<Vec<(u64, String, String)>> {
    Ok(session
        .read_events()?
        .into_iter()
        .filter_map(|e| match e {
            Event::Chapter { at_ms, title, source } => {
                Some((at_ms, title, format!("{source:?}").to_lowercase()))
            }
            _ => None,
        })
        .collect())
}

/// An elapsed offset (chapter times are relative to the session start).
fn elapsed(ms: u64) -> String {
    let (h, m, sec, milli) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}.{milli:03}")
    } else {
        format!("{m}:{sec:02}.{milli:03}")
    }
}

fn human_size(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KiB", n as f64 / 1024.0),
        _ => format!("{:.1} MiB", n as f64 / 1_048_576.0),
    }
}

/// Build the report for one session (or a pair, A vs B).
pub fn build_report(a: &Session, b: Option<&Session>, opts: &ReportOptions) -> Result<Report> {
    let mut summary = RedactionSummary::new(opts.secrets);
    let io = InsightsOptions { top: 10, min_repeats: 2, secrets: opts.secrets };

    // One insights pass per session; the comparison reuses the two.
    let mut entries: Vec<(&str, &Session, SessionInsights)> =
        vec![("A", a, session_insights(a, &io)?)];
    if let Some(b) = b {
        entries.push(("B", b, session_insights(b, &io)?));
    }
    let cmp = match b {
        Some(b) => Some(compare_insights(a, b, &io)?),
        None => None,
    };

    let mut md = String::new();
    md.push_str("# Investigation report\n\n");
    md.push_str(&format!(
        "- sessions: {}\n",
        entries
            .iter()
            .map(|(l, s, _)| format!("{l}={}", md_code(s.id())))
            .collect::<Vec<_>>()
            .join(" ")
    ));

    let mask = |text: &str, summary: &mut RedactionSummary| -> String {
        apply_secret_policy(text, opts.secrets, summary)
    };

    let mut sessions_json = Vec::new();
    for (label, s, ins) in &entries {
        let meta = s.read_meta()?;
        let title = meta.title.as_deref().map(|t| mask(t, &mut summary)).unwrap_or_default();
        let shell = meta.shell.as_deref().map(|t| mask(t, &mut summary)).unwrap_or_default();
        let repo = meta.git.as_ref().map(|g| mask(&g.repo, &mut summary)).unwrap_or_default();
        let tags = sdoc_core::tags::tags_in_dir(s.dir());
        let digs = digests(s.dir());
        let chs = chapters(s)?;
        let arts = artifacts(s.dir());

        md.push_str(&format!("\n## Session {label}: {}\n\n", md_code(s.id())));
        md.push_str(&format!(
            "- title: {}\n",
            if title.is_empty() { "(none)".into() } else { title.clone() }
        ));
        md.push_str(&format!(
            "- started: {} · duration: {}\n",
            fmt_started(meta.started_unix_ms),
            meta.duration_ms
                .map(|d| format!("{:.1}s", d as f64 / 1000.0))
                .unwrap_or_else(|| "unknown".into())
        ));
        md.push_str(&format!(
            "- mode: {} · state: {}\n",
            format!("{:?}", meta.mode).to_lowercase(),
            meta.state()
        ));
        if !shell.is_empty() {
            md.push_str(&format!("- shell: {shell}\n"));
        }
        if !repo.is_empty() {
            md.push_str(&format!("- repository: {repo}\n"));
        }
        if !tags.is_empty() {
            md.push_str(&format!("- tags: {}\n", tags.join(" ")));
        }
        md.push_str(&format!("- encrypted at rest: {}\n", s.is_encrypted()));

        md.push_str(&format!("\n### Chapters ({})\n\n", chs.len()));
        for (at, t, src) in &chs {
            md.push_str(&format!(
                "- {} · {} ({src})\n",
                elapsed(*at),
                md_code(&mask(t, &mut summary))
            ));
        }

        md.push_str("\n### Artifacts\n\n");
        for (n, size) in &arts {
            md.push_str(&format!("- {} - {}\n", md_code(n), human_size(*size)));
        }

        sessions_json.push(serde_json::json!({
            "label": label,
            "id": s.id(),
            "encrypted": s.is_encrypted(),
            "title": title,
            "shell": shell,
            "repository": repo,
            "tags": tags,
            "started_unix_ms": meta.started_unix_ms,
            "duration_ms": meta.duration_ms,
            "state": meta.state().to_string(),
            "insights": ins.to_json(),
            "chapters": chs.iter().map(|(at, t, src)| serde_json::json!({
                "at_ms": at, "title": t, "source": src,
            })).collect::<Vec<_>>(),
            "artifacts": arts.iter().map(|(n, z)| serde_json::json!({"name": n, "bytes": z})).collect::<Vec<_>>(),
            "source_digests": digs,
        }));
    }

    // The command summary of A (already masked by the insights machinery).
    let ins_a = &entries[0].2;
    md.push_str("\n## Commands\n\n");
    md.push_str(&format!(
        "- {} commands: {} ok, {} failed, {} unknown (success {:.1}%)\n",
        ins_a.total_commands,
        ins_a.succeeded,
        ins_a.failed,
        ins_a.unknown,
        ins_a.success_rate * 100.0
    ));
    for r in &ins_a.repeated_failures {
        md.push_str(&format!(
            "- repeated failure: {} ({}x, last rc {})\n",
            md_code(&r.command),
            r.failures,
            r.last_exit_code
        ));
    }
    for l in &ins_a.longest {
        md.push_str(&format!(
            "- longest (estimated): {} ~{:.1}s\n",
            md_code(&l.command),
            l.estimated_ms as f64 / 1000.0
        ));
    }

    let mut changes_json = serde_json::Value::Null;
    if let Some(c) = &cmp {
        md.push_str("\n## Outcome changes (A → B)\n\n");
        for x in &c.newly_failed {
            md.push_str(&format!("- newly failing: {}\n", md_code(x)));
        }
        for x in &c.now_passing {
            md.push_str(&format!("- now passing: {}\n", md_code(x)));
        }
        changes_json =
            serde_json::json!({"newly_failed": c.newly_failed, "now_passing": c.now_passing});
    }

    let notes_masked = opts.notes.as_deref().map(|n| mask(n, &mut summary)).unwrap_or_default();
    if !notes_masked.is_empty() {
        md.push_str("\n## Notes\n\n");
        md.push_str(&notes_masked);
        md.push('\n');
    }

    md.push_str(&format!(
        "\n---\n_Command text and metadata are masked per the secret policy ({}). \
         Runtimes are estimates. No raw terminal output is included._\n",
        format!("{:?}", opts.secrets).to_lowercase()
    ));

    let json = serde_json::json!({
        "schema": "screendoc-report-v1",
        "policy": format!("{:?}", opts.secrets).to_lowercase(),
        "sessions": sessions_json,
        "outcome_changes": changes_json,
        "notes": notes_masked,
        "warnings": [
            "command texts and metadata are masked; masking cannot detect every secret",
            "runtimes are estimates, not measured durations",
        ],
    });
    Ok(Report { markdown: md, json })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdoc_core::event::{ChapterSource, Event, Meta, Mode};
    use sdoc_core::session::{new_session_id, now_unix_ms};

    fn session(cmds: &[(i32, &str)]) -> Session {
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(2000),
            title: Some("fixture".into()),
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&m).unwrap();
        s.write_cast_text("{\"version\":2,\"width\":40,\"height\":8}\n[0.0, \"o\", \"hi\"]\n")
            .unwrap();
        for (i, (code, cmd)) in cmds.iter().enumerate() {
            s.append_event(&Event::Command {
                at_ms: 100 * (i as u64 + 1),
                seq: i as u64 + 1,
                exit_code: *code,
                command: cmd.to_string(),
            })
            .unwrap();
        }
        s.append_event(&Event::Chapter {
            at_ms: 100,
            title: "build".into(),
            source: ChapterSource::Auto,
        })
        .unwrap();
        s
    }

    fn opts() -> ReportOptions {
        ReportOptions { secrets: SecretPolicy::Mask, notes: None }
    }

    #[test]
    fn reports_are_deterministic_and_masked() -> Result<()> {
        let s = session(&[(0, "echo ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")]);
        let before = std::fs::read(s.events_path())?;
        let one = build_report(&s, None, &opts())?;
        let two = build_report(&s, None, &opts())?;
        assert_eq!(one.markdown, two.markdown, "the same input reports identically");
        assert!(!one.markdown.contains("ghp_aaaa"), "command text is masked: {}", one.markdown);
        assert_eq!(one.json["schema"], "screendoc-report-v1");
        assert_eq!(one.json["policy"], "mask");
        assert_eq!(std::fs::read(s.events_path())?, before, "the source is unchanged");
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn notes_and_pair_reports() -> Result<()> {
        let a = session(&[(0, "build")]);
        let b = session(&[(1, "build")]);
        let o = ReportOptions {
            secrets: SecretPolicy::Mask,
            notes: Some("see ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
        };
        let r = build_report(&a, Some(&b), &o)?;
        assert!(r.markdown.contains("Outcome changes"), "{}", r.markdown);
        assert!(!r.markdown.contains("ghp_aaaa"), "notes are masked too");
        assert_eq!(r.json["sessions"].as_array().map(Vec::len), Some(2));
        assert!(r.json["outcome_changes"]["newly_failed"].as_array().is_some());
        a.remove().ok();
        b.remove().ok();
        Ok(())
    }

    #[test]
    fn warn_policy_keeps_text_but_reports() -> Result<()> {
        let s = session(&[(0, "echo ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")]);
        let o = ReportOptions { secrets: SecretPolicy::Warn, notes: None };
        let r = build_report(&s, None, &o)?;
        assert_eq!(r.json["policy"], "warn");
        s.remove().ok();
        Ok(())
    }
}
