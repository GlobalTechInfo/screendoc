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
use sdoc_core::insights::{InsightsOptions, SessionInsights};
use sdoc_core::redact::{RedactionSummary, SecretPolicy, apply_secret_policy};

use crate::run::{fmt_started, md_code};

/// What a report includes beyond the session itself.
pub struct ReportOptions {
    /// The policy applied to every emitted text field.
    pub secrets: SecretPolicy,
    /// Free-form notes (masked like everything else).
    pub notes: Option<String>,
    /// Omit the private context Safe Share strips (title, shell,
    /// repository, tags). Used for a report that is published through it.
    pub sanitized: bool,
}

/// The built report: the Markdown document and the stable JSON form.
pub struct Report {
    /// The human document.
    pub markdown: String,
    /// The machine form (schema `screendoc-report-v1`).
    pub json: serde_json::Value,
}

/// sha256 of each stored top-level artifact, hashed incrementally (a
/// large cast must not be loaded into memory), plus the names that could
/// not be read (an incomplete inventory must be visible).
fn digests(dir: &Path) -> (BTreeMap<String, String>, Vec<String>) {
    use sha2::{Digest, Sha256};
    let mut out = BTreeMap::new();
    let mut errors = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (out, errors);
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !p.is_file() || name.starts_with('.') {
            continue; // locks, journals and scratch files are not data
        }
        let hash = (|| -> std::io::Result<String> {
            use std::io::Read as _;
            let mut h = Sha256::new();
            let mut reader = std::io::BufReader::new(std::fs::File::open(&p)?);
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(format!("{:x}", h.finalize()))
        })();
        match hash {
            Ok(d) => {
                out.insert(name, d);
            }
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    (out, errors)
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
fn chapters(
    session: &Session,
) -> std::result::Result<Vec<(u64, String, String)>, sdoc_core::CoreError> {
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
/// Drop terminal control characters: an imported cast can carry escape
/// sequences in chapter titles, and a report must never execute them.
/// Newlines and tabs (our own layout) stay.
fn strip_controls(s: &str) -> String {
    s.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect()
}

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

/// One session's parts, all read under its own lock.
struct Part {
    id: String,
    label: &'static str,
    md: String,
    json: serde_json::Value,
    ins: SessionInsights,
    raw: BTreeMap<String, i32>,
}

/// Read one session consistently (under its lock) and render its section.
fn one_session(
    s: &Session,
    label: &'static str,
    io: &InsightsOptions,
    secrets: SecretPolicy,
    sanitized: bool,
    summary: &mut RedactionSummary,
) -> Result<Part> {
    let part = s.with_lock(|| -> std::result::Result<Part, sdoc_core::CoreError> {
        let mask = |text: &str, summary: &mut RedactionSummary| -> String {
            apply_secret_policy(text, secrets, summary)
        };
        // One analysis (one event read), then the remaining files - all
        // under the same lock, so nothing can change in between.
        let (ins, raw) = sdoc_core::insights::analyze_session(s, io)?;
        let meta = s.read_meta()?;
        let chs = chapters(s)?;
        let (digs, digest_errors) = digests(s.dir());
        // The error text names the artifact: mask it like the inventory.
        let digest_errors: Vec<String> = digest_errors.iter().map(|e| mask(e, summary)).collect();
        let arts = artifacts(s.dir());

        // A sanitized report carries no private context at all (the same
        // fields Safe Share strips from a staged session).
        let title = meta
            .title
            .as_deref()
            .filter(|_| !sanitized)
            .map(|t| mask(t, summary))
            .unwrap_or_default();
        let shell = meta
            .shell
            .as_deref()
            .filter(|_| !sanitized)
            .map(|t| mask(t, summary))
            .unwrap_or_default();
        let repo = meta
            .git
            .as_ref()
            .filter(|_| !sanitized)
            .map(|g| mask(&g.repo, summary))
            .unwrap_or_default();
        let tags: Vec<String> = if sanitized {
            Vec::new()
        } else {
            sdoc_core::tags::tags_in_dir(s.dir()).iter().map(|t| mask(t, summary)).collect()
        };
        // Everything emitted is masked, including names and digest keys.
        let chs_json: Vec<serde_json::Value> = chs
            .iter()
            .map(|(at, t, src)| {
                serde_json::json!({"at_ms": at, "title": mask(t, summary), "source": src})
            })
            .collect();
        let arts_json: Vec<serde_json::Value> = arts
            .iter()
            .map(|(n, z)| serde_json::json!({"name": mask(n, summary), "bytes": z}))
            .collect();
        let dig_json: serde_json::Map<String, serde_json::Value> =
            digs.iter().map(|(k, v)| (mask(k, summary), serde_json::json!(v))).collect();

        let mut md = String::new();
        md.push_str(&format!("\n## Session {label}: {}\n\n", md_code(s.id())));
        if !sanitized {
            md.push_str(&format!(
                "- title: {}\n",
                if title.is_empty() { "(none)".into() } else { title.clone() }
            ));
        }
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
        for c in &chs_json {
            md.push_str(&format!(
                "- {} · {} ({})\n",
                elapsed(c["at_ms"].as_u64().unwrap_or(0)),
                md_code(c["title"].as_str().unwrap_or_default()),
                c["source"].as_str().unwrap_or_default()
            ));
        }
        md.push_str("\n### Artifacts\n\n");
        for a in &arts_json {
            md.push_str(&format!(
                "- {} - {}\n",
                md_code(a["name"].as_str().unwrap_or_default()),
                human_size(a["bytes"].as_u64().unwrap_or(0))
            ));
        }
        if !digest_errors.is_empty() {
            md.push_str(&format!(
                "\n_digest errors (the inventory is incomplete): {}_\n",
                digest_errors.join("; ")
            ));
        }

        let json = serde_json::json!({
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
            "chapters": chs_json,
            "artifacts": arts_json,
            "source_digests": dig_json,
            "digest_errors": digest_errors,
        });
        Ok(Part { id: s.id().to_string(), label, md, json, ins, raw })
    })?;
    Ok(part)
}

/// One sentence for the policy actually applied.
fn policy_note(p: SecretPolicy) -> &'static str {
    match p {
        SecretPolicy::Mask => {
            "command text and metadata are masked; masking cannot detect every secret"
        }
        SecretPolicy::Warn => "command text and metadata are NOT masked (--secrets warn)",
        SecretPolicy::Allow => "command text and metadata are NOT masked (--secrets allow)",
    }
}

/// Build the report for one session (or a pair, A vs B).
pub fn build_report(a: &Session, b: Option<&Session>, opts: &ReportOptions) -> Result<Report> {
    let io = InsightsOptions { top: 10, min_repeats: 2, secrets: opts.secrets };
    let mut summary = RedactionSummary::new(opts.secrets);

    let pa = one_session(a, "A", &io, opts.secrets, opts.sanitized, &mut summary)?;
    let pb = b
        .map(|b| one_session(b, "B", &io, opts.secrets, opts.sanitized, &mut summary))
        .transpose()?;

    // The comparison reuses the two analyses: nothing is read twice.
    let cmp = pb.as_ref().map(|pb| {
        sdoc_core::insights::compare_analyzed(
            (pa.ins.clone(), pa.raw.clone()),
            (pb.ins.clone(), pb.raw.clone()),
            &io,
        )
    });

    let mut md = String::new();
    md.push_str("# Investigation report\n\n");
    md.push_str(&format!(
        "- sessions: {}\n",
        std::iter::once(&pa)
            .chain(pb.iter())
            .map(|p| format!("{}={}", p.label, md_code(&p.id)))
            .collect::<Vec<_>>()
            .join(" ")
    ));
    md.push_str(&pa.md);
    if let Some(pb) = &pb {
        md.push_str(&pb.md);
    }

    // The command summary of each session (masked by the insights pass).
    for p in std::iter::once(&pa).chain(pb.iter()) {
        md.push_str(&format!("\n## Commands ({})\n\n", p.label));
        md.push_str(&format!(
            "- {} commands: {} ok, {} failed, {} unknown (success {:.1}%)\n",
            p.ins.total_commands,
            p.ins.succeeded,
            p.ins.failed,
            p.ins.unknown,
            p.ins.success_rate * 100.0
        ));
        for r in &p.ins.repeated_failures {
            md.push_str(&format!(
                "- repeated failure: {} ({}x, last rc {})\n",
                md_code(&r.command),
                r.failures,
                r.last_exit_code
            ));
        }
        for l in &p.ins.longest {
            md.push_str(&format!(
                "- longest (estimated): {} ~{:.1}s\n",
                md_code(&l.command),
                l.estimated_ms as f64 / 1000.0
            ));
        }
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

    // Detections (rule names and counts only): the report's own masking
    // plus each session's command detections, and the notes.
    let mut detections = summary.by_rule_json();
    for p in std::iter::once(&pa).chain(pb.iter()) {
        detections = sdoc_core::insights::merge_detections(&detections, &p.ins.detections);
    }
    if let Some(o) = detections.as_object()
        && !o.is_empty()
    {
        md.push_str(&format!(
            "\n## Detections (names only)\n\n- {}\n",
            o.iter().map(|(k, v)| format!("{k} ×{v}")).collect::<Vec<_>>().join(", ")
        ));
    }
    let notes_masked = opts
        .notes
        .as_deref()
        .map(|n| apply_secret_policy(n, opts.secrets, &mut summary))
        .unwrap_or_default();
    if !notes_masked.is_empty() {
        md.push_str("\n## Notes\n\n");
        md.push_str(&notes_masked);
        md.push('\n');
    }

    md.push_str(&format!(
        "\n---\n_{}. Runtimes are estimates. No raw terminal output is included._\n",
        policy_note(opts.secrets)
    ));

    let json = serde_json::json!({
        "schema": "screendoc-report-v1",
        "policy": format!("{:?}", opts.secrets).to_lowercase(),
        "sessions": std::iter::once(pa.json.clone()).chain(pb.iter().map(|p| p.json.clone())).collect::<Vec<_>>(),
        "outcome_changes": changes_json,
        "notes": notes_masked,
        "detections": detections,
        "warnings": [
            policy_note(opts.secrets),
            "runtimes are estimates, not measured durations",
        ],
    });
    // The Markdown is what a terminal prints: no control characters.
    Ok(Report { markdown: strip_controls(&md), json })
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
        ReportOptions { secrets: SecretPolicy::Mask, notes: None, sanitized: false }
    }

    #[test]
    fn reports_are_deterministic_and_masked() -> Result<()> {
        let token = format!("ghp_{}", "a".repeat(36));
        let cmd = format!("echo {token}");
        // Repeated failures are always listed, so the secret would show.
        let s = session(&[(1, &cmd), (1, &cmd)]);
        let before = std::fs::read(s.events_path())?;
        let one = build_report(&s, None, &opts())?;
        let two = build_report(&s, None, &opts())?;
        assert_eq!(one.markdown, two.markdown, "the same input reports identically");
        // The whole payload is gone, not just a prefix.
        assert!(!one.markdown.contains(&token), "command text is masked: {}", one.markdown);
        assert!(!one.json.to_string().contains(&token), "the JSON form is masked too");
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
            sanitized: false,
        };
        let r = build_report(&a, Some(&b), &o)?;
        assert!(r.markdown.contains("Outcome changes"), "{}", r.markdown);
        assert!(!r.markdown.contains("ghp_aaaa"), "notes are masked too");
        assert_eq!(r.json["sessions"].as_array().map(Vec::len), Some(2));
        let nf = r.json["outcome_changes"]["newly_failed"].as_array().expect("an array");
        assert!(
            nf.iter().any(|v| v.as_str() == Some("build")),
            "the broken command is reported: {nf:?}"
        );
        a.remove().ok();
        b.remove().ok();
        Ok(())
    }

    #[test]
    fn warn_policy_keeps_text_but_reports() -> Result<()> {
        let token = format!("ghp_{}", "a".repeat(36));
        let cmd = format!("echo {token}");
        let s = session(&[(1, &cmd), (1, &cmd)]);
        let o = ReportOptions { secrets: SecretPolicy::Warn, notes: None, sanitized: false };
        let r = build_report(&s, None, &o)?;
        assert_eq!(r.json["policy"], "warn");
        assert!(r.markdown.contains(&token), "warn keeps the text: {}", r.markdown);
        assert!(
            r.json["warnings"][0].as_str().unwrap_or_default().contains("NOT masked"),
            "the warning states what actually happened: {}",
            r.json["warnings"]
        );
        // The detection summary is still reported.
        assert!(r.json["detections"].as_object().is_some_and(|o| !o.is_empty()));
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn terminal_controls_are_stripped() {
        let s = session(&[]);
        s.append_event(&Event::Chapter {
            at_ms: 1,
            title: "evil\u{1b}]52;c;SGVsbG8=\u{7}title".into(),
            source: ChapterSource::Manual,
        })
        .unwrap();
        let r = build_report(&s, None, &opts()).unwrap();
        assert!(!r.markdown.contains('\u{1b}'), "escape bytes never reach the terminal");
        assert!(!r.markdown.contains('\u{7}'), "nor the OSC terminator");
        s.remove().ok();
    }

    #[test]
    #[cfg(unix)]
    fn unreadable_artifacts_are_reported_not_dropped() {
        use std::os::unix::fs::PermissionsExt;
        let s = session(&[]);
        std::fs::set_permissions(s.cast_path(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = build_report(&s, None, &opts()).unwrap();
        let errs = r.json["sessions"][0]["digest_errors"].as_array().expect("an array");
        assert!(!errs.is_empty(), "an artifact without a digest is visible: {errs:?}");
        std::fs::set_permissions(s.cast_path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        s.remove().ok();
    }
}
