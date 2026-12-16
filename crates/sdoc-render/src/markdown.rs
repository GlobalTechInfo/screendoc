//! Markdown documentation exporter.
//!
//! Turns a recorded session into a reviewable Markdown guide: a title and
//! summary, one section per chapter/command with its terminal output, and
//! links to companion artifacts. Output is deterministic for a given
//! session, options and output directory, and untrusted terminal text is
//! never treated as Markdown or HTML: inline text is escaped and output
//! goes inside code fences chosen longer than any backtick run in the
//! content.
//!
//! A machine-readable manifest (`<id>.md.manifest.json`) is written next
//! to the document with the generator, session metadata, section list,
//! sizes and the redaction policy applied.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sdoc_core::Event;
use sdoc_core::redact::{
    RedactionSummary, SecretPolicy, apply_secret_policy as apply_policy, strip_ansi,
};

use crate::export::SessionView;

/// Sections the exporter can include.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownSections {
    /// Title, summary line and session metadata.
    pub summary: bool,
    /// The command line and exit code of each chapter.
    pub commands: bool,
    /// Captured terminal output.
    pub output: bool,
    /// Links to companion artifacts in the output directory.
    pub links: bool,
    /// Chapter still images, when they were rendered (`--frames`).
    pub stills: bool,
}

impl Default for MarkdownSections {
    fn default() -> Self {
        Self { summary: true, commands: true, output: true, links: true, stills: true }
    }
}

impl MarkdownSections {
    /// Parse a comma-separated list (`summary,commands,output,links,stills`).
    /// An empty list selects nothing; unknown names are an error.
    pub fn parse(list: &str) -> Result<Self> {
        let mut s =
            Self { summary: false, commands: false, output: false, links: false, stills: false };
        for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            match name {
                "summary" => s.summary = true,
                "commands" => s.commands = true,
                "output" => s.output = true,
                "links" => s.links = true,
                "stills" => s.stills = true,
                other => anyhow::bail!(
                    "unknown Markdown section `{other}` (use summary, commands, output, links, stills)"
                ),
            }
        }
        Ok(s)
    }

    /// Names of the enabled sections, in a fixed order.
    pub fn names(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.summary {
            v.push("summary");
        }
        if self.commands {
            v.push("commands");
        }
        if self.output {
            v.push("output");
        }
        if self.links {
            v.push("links");
        }
        if self.stills {
            v.push("stills");
        }
        v
    }
}

/// Options for [`render_markdown`].
#[derive(Debug, Clone, Default)]
pub struct MarkdownOptions {
    /// Which sections to include.
    pub sections: MarkdownSections,
    /// How likely secrets in the text are handled.
    pub secrets: SecretPolicy,
}

/// What [`render_markdown`] wrote.
#[derive(Debug, Clone)]
pub struct MarkdownExport {
    /// The Markdown document.
    pub path: PathBuf,
    /// The machine-readable manifest.
    pub manifest_path: PathBuf,
    /// Redaction outcome (rule hit counts, policy).
    pub redaction: RedactionSummary,
    /// Number of bytes of the Markdown document.
    pub bytes: usize,
}

/// One chapter/command segment of the recording.
struct Segment {
    at_ms: u64,
    title: String,
    command: Option<String>,
    exit_code: Option<i32>,
    output: String,
    /// Bookmark annotations falling in this segment.
    notes: Vec<String>,
    /// Whether a chapter event started this segment (still images are
    /// numbered by chapter, not by segment).
    has_chapter: bool,
}

/// Export a loaded session view as Markdown plus manifest into `out_dir`.
pub fn render_markdown(
    view: &SessionView,
    opts: &MarkdownOptions,
    out_dir: &Path,
) -> Result<MarkdownExport> {
    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("create output directory {}", out_dir.display()))?;
    let meta = view.meta.clone();
    let events: Vec<Event> =
        view.events.iter().filter(|e| !matches!(e, Event::Unknown)).cloned().collect();
    let base = view.base();
    let mut red = RedactionSummary::new(opts.secrets);

    let segments = build_segments(&events, &view.cast);

    let mut md = String::new();
    if opts.sections.summary {
        let title = meta.title.clone().unwrap_or_else(|| format!("Session {base}"));
        let title = apply_policy(&title, opts.secrets, &mut red);
        writeln!(md, "# {}", inline(&title))?;
        writeln!(md)?;
        let commands = events.iter().filter(|e| matches!(e, Event::Command { .. })).count();
        let duration = meta.duration_ms.unwrap_or(0);
        writeln!(
            md,
            "> Recorded {} · {} · {commands} command(s) · {} mode · schema v{}",
            utc_date(meta.started_unix_ms),
            fmt_ms(duration as usize),
            mode_name(meta.mode),
            meta.schema_version()
        )?;
        writeln!(md)?;
        writeln!(md, "Session id: `{}`", base)?;
        writeln!(md)?;
    }

    let mut chapter_no = 0usize;
    for (i, seg) in segments.iter().enumerate() {
        let title = apply_policy(&seg.title, opts.secrets, &mut red);
        writeln!(md, "## {}. {}", i + 1, inline(&title))?;
        let mut facts = vec![format!("t+{}", fmt_ms(seg.at_ms as usize))];
        if let Some(code) = seg.exit_code
            && opts.sections.commands
        {
            facts.push(if code == 0 { "exit 0".to_string() } else { format!("exit {code}") });
        }
        writeln!(md, "_{}_", facts.join(" · "))?;
        writeln!(md)?;

        if opts.sections.commands
            && let Some(cmd) = &seg.command
        {
            let cmd = apply_policy(cmd, opts.secrets, &mut red);
            writeln!(md, "**Command:** {}", inline_code(&cmd))?;
            writeln!(md)?;
        }

        for note in &seg.notes {
            let note = apply_policy(note, opts.secrets, &mut red);
            writeln!(md, "> **Bookmark:** {}", inline(&note))?;
            writeln!(md)?;
        }

        if opts.sections.output {
            // Detect on the ANSI-normalized text first (a CR may still
            // separate an assignment label from its value), then again on the
            // final visible text so cleanup cannot introduce an unscanned
            // match. The first pass masks without accounting: the second pass
            // then counts each source occurrence once.
            let mut scratch = RedactionSummary::new(opts.secrets);
            let pre = apply_policy(&strip_ansi(&seg.output), opts.secrets, &mut scratch);
            let clean = clean_output(&pre);
            let clean = apply_policy(&clean, opts.secrets, &mut red);
            // One occurrence may match in both passes (the second sees the
            // masked value); a CR may leave one visible only in the first.
            // Per rule, the larger count is the honest one.
            for hit in &scratch.by_rule {
                match red.by_rule.iter_mut().find(|h| h.rule == hit.rule) {
                    Some(h) => h.masked = h.masked.max(hit.masked),
                    None => red.by_rule.push(hit.clone()),
                }
            }
            if !clean.trim().is_empty() {
                let fence = fence_for(&clean);
                writeln!(md, "{fence}text")?;
                writeln!(md, "{clean}")?;
                writeln!(md, "{fence}")?;
                writeln!(md)?;
            }
        }

        if opts.sections.stills && seg.has_chapter {
            // Stills are numbered by chapter event, not by segment.
            let still = out_dir.join(format!("{base}-ch{chapter_no:02}.png"));
            if still.exists() {
                writeln!(
                    md,
                    "![Chapter {} still]({}-ch{chapter_no:02}.png)",
                    chapter_no + 1,
                    base
                )?;
                writeln!(md)?;
            }
            chapter_no += 1;
        }
    }

    if opts.sections.links {
        writeln!(md, "## Companion artifacts")?;
        writeln!(md)?;
        let mut any = false;
        for (ext, label) in [
            ("html", "Web player"),
            ("mp4", "Video (MP4)"),
            ("webm", "Video (WebM)"),
            ("gif", "Animation (GIF)"),
            ("cast", "Asciinema cast"),
        ] {
            let name = format!("{base}.{ext}");
            if out_dir.join(&name).exists() {
                writeln!(md, "- {label}: [`{name}`]({name})")?;
                any = true;
            }
        }
        let final_still = format!("{base}-final.png");
        if out_dir.join(&final_still).exists() {
            writeln!(md, "- Final frame: [`{final_still}`]({final_still})")?;
            any = true;
        }
        if !any {
            writeln!(md, "- No companion artifacts were exported to this directory.")?;
        }
        writeln!(md)?;
    }

    writeln!(md, "<!-- generated by screendoc {} -->", env!("CARGO_PKG_VERSION"))?;

    let path = out_dir.join(format!("{base}.md"));
    std::fs::write(&path, &md).with_context(|| format!("write {}", path.display()))?;

    let manifest = serde_json::json!({
        "generator": concat!("screendoc/", env!("CARGO_PKG_VERSION")),
        "session": {
            "id": base,
            "started_unix_ms": meta.started_unix_ms,
            "duration_ms": meta.duration_ms,
            "mode": mode_name(meta.mode),
            "schema_version": meta.schema_version(),
        },
        "markdown": {
            "file": format!("{base}.md"),
            "bytes": md.len(),
            "lines": md.lines().count(),
            "sections": opts.sections.names(),
        },
        "redaction": {
            "policy": red.policy.name(),
            "masked": red.total(),
            "by_rule": red.by_rule_json(),
            "boundary": "regex detectors are best-effort; they cannot guarantee that every secret is found",
        },
    });
    let manifest_path = out_dir.join(format!("{base}.md.manifest.json"));
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)
        .with_context(|| format!("write {}", manifest_path.display()))?;

    Ok(MarkdownExport { path, manifest_path, redaction: red, bytes: md.len() })
}

/// Merge chapters, commands and output into per-chapter segments.
///
/// A command marker is emitted when the command finishes, so terminal
/// output belongs to the *next* marker at or after it: the section for a
/// command is the command line followed by what it printed. Output after
/// the last marker stays in the last section.
fn build_segments(events: &[Event], parsed: &sdoc_core::ParsedCast) -> Vec<Segment> {
    // (at_ms, title, command, exit code, started by a chapter event)
    struct Head {
        at_ms: u64,
        title: String,
        command: Option<String>,
        exit_code: Option<i32>,
        is_chapter: bool,
    }
    let mut heads: Vec<Head> = Vec::new();
    for e in events {
        match e {
            Event::Chapter { at_ms, title, .. } => heads.push(Head {
                at_ms: *at_ms,
                title: title.clone(),
                command: None,
                exit_code: None,
                is_chapter: true,
            }),
            Event::Command { at_ms, command, exit_code, .. } => heads.push(Head {
                at_ms: *at_ms,
                title: command.clone(),
                command: Some(command.clone()),
                exit_code: Some(*exit_code),
                is_chapter: false,
            }),
            _ => {}
        }
    }
    heads.sort_by_key(|h| h.at_ms);

    let mut segs: Vec<Segment> = Vec::new();
    for Head { at_ms, title, command, exit_code, is_chapter } in heads {
        // A chapter and its command share a timestamp: one segment.
        if let Some(last) = segs.last_mut()
            && last.at_ms == at_ms
            && last.output.is_empty()
        {
            if command.is_some() {
                last.title = title;
                last.command = command;
                last.exit_code = exit_code;
            }
            last.has_chapter = last.has_chapter || is_chapter;
            continue;
        }
        segs.push(Segment {
            at_ms,
            title,
            command,
            exit_code,
            output: String::new(),
            notes: Vec::new(),
            has_chapter: is_chapter,
        });
    }

    // Only terminal output: input events can carry unechoed text (e.g. a
    // password) that must not end up in a documentation transcript.
    let mut outputs: Vec<(u64, String)> = parsed
        .events
        .iter()
        .filter(|ev| ev.ty == "o")
        .map(|ev| ((ev.t * 1000.0).round() as u64, ev.data.clone()))
        .collect();
    outputs.sort_by_key(|o| o.0);
    if segs.is_empty() && !outputs.is_empty() {
        segs.push(Segment {
            at_ms: 0,
            title: "Session output".into(),
            command: None,
            exit_code: None,
            output: String::new(),
            notes: Vec::new(),
            has_chapter: false,
        });
    }
    for (at_ms, data) in outputs {
        let idx = segs.partition_point(|seg| seg.at_ms < at_ms);
        let idx = idx.min(segs.len().saturating_sub(1));
        if let Some(seg) = segs.get_mut(idx) {
            seg.output.push_str(&data);
        }
    }
    // Bookmarks annotate the segment they fall in (and a bookmark-only
    // session still gets a segment, so they are not dropped).
    let bookmarks: Vec<(u64, String)> = events
        .iter()
        .filter_map(|e| match e {
            Event::Bookmark { at_ms, title } => Some((*at_ms, title.clone())),
            _ => None,
        })
        .collect();
    if segs.is_empty() && !bookmarks.is_empty() {
        segs.push(Segment {
            at_ms: 0,
            title: "Bookmarks".into(),
            command: None,
            exit_code: None,
            output: String::new(),
            notes: Vec::new(),
            has_chapter: false,
        });
    }
    for (at_ms, title) in bookmarks {
        if segs.is_empty() {
            break;
        }
        let idx = segs.partition_point(|seg| seg.at_ms < at_ms);
        let idx = idx.min(segs.len() - 1);
        segs[idx].notes.push(title);
    }
    segs
}

/// Strip ANSI escapes, apply carriage-return overwrites, drop control
/// characters and trailing blank lines.
fn clean_output(s: &str) -> String {
    let stripped = strip_ansi(s);
    let mut lines: Vec<String> = stripped
        .split('\n')
        .map(|line| {
            // A progress bar rewrites its line with \r; the terminal shows
            // only the last non-empty version (a CRLF line ends with \r).
            let visible = match line.rfind('\r') {
                Some(i) if i + 1 < line.len() => &line[i + 1..],
                Some(_) => {
                    line.trim_end_matches('\r').rsplit('\r').find(|p| !p.is_empty()).unwrap_or("")
                }
                None => line,
            };
            let filtered: String =
                visible.chars().filter(|c| *c == '\t' || !c.is_control()).collect();
            filtered.trim_end().to_string()
        })
        .collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Inline text for headings and prose: no newlines, Markdown/HTML
/// metacharacters escaped so terminal text cannot inject formatting or
/// markup.
fn inline(s: &str) -> String {
    let flat: String =
        s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect();
    let mut out = String::with_capacity(flat.len());
    for c in flat.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '|' | '~') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Inline code span, with a backtick fence longer than any run inside.
fn inline_code(s: &str) -> String {
    let flat = s.replace(['\n', '\r'], " ");
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in flat.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest + 1);
    let pad = if flat.starts_with('`') || flat.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{flat}{pad}{fence}")
}

/// A backtick fence longer than any backtick run in `text`.
fn fence_for(text: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

fn mode_name(m: sdoc_core::Mode) -> &'static str {
    match m {
        sdoc_core::Mode::Wrapper => "wrapper",
        sdoc_core::Mode::Tmux => "tmux",
        sdoc_core::Mode::Journal => "journal",
    }
}

fn fmt_ms(ms: usize) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// UTC calendar date (`YYYY-MM-DD`) of a Unix-millisecond timestamp.
fn utc_date(unix_ms: u64) -> String {
    let days = (unix_ms / 86_400_000) as i64;
    // Civil-from-days (Howard Hinnant's algorithm), epoch 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdoc_core::Session;
    use sdoc_core::{Event, Meta, Mode};

    fn meta(id: &str) -> Meta {
        Meta {
            id: id.into(),
            lifecycle: None,
            started_unix_ms: 1_700_000_000_000,
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(65_000),
            title: Some("Deploy guide <b>bold</b>".into()),
            group: None,
            event_schema: None,
            git: None,
        }
    }

    fn session_with(events: &[Event], cast: &str) -> Session {
        let m = meta(&sdoc_core::session::new_session_id());
        let s = Session::create(&m).unwrap();
        for e in events {
            s.append_event(e).unwrap();
        }
        s.write_cast_text(cast).unwrap();
        s
    }

    fn export(s: &Session, opts: &MarkdownOptions) -> (String, String, MarkdownExport) {
        let out = tempfile::tempdir().unwrap();
        let view = SessionView::load(s).unwrap();
        let e = render_markdown(&view, opts, out.path()).unwrap();
        let md = std::fs::read_to_string(&e.path).unwrap();
        let manifest = std::fs::read_to_string(&e.manifest_path).unwrap();
        (md, manifest, e)
    }

    #[test]
    fn renders_chapters_commands_and_output() {
        let s = session_with(
            &[
                Event::SessionStart {
                    at_ms: 0,
                    shell: Some("bash".into()),
                    size: Default::default(),
                },
                Event::Command { at_ms: 100, seq: 1, exit_code: 0, command: "cargo test".into() },
                Event::Chapter {
                    at_ms: 100,
                    title: "cargo test".into(),
                    source: sdoc_core::ChapterSource::Auto,
                },
            ],
            "{\"version\":2,\"width\":80,\"height\":24}\n[0.1, \"o\", \"running 3 tests\\r\\n\"]\n",
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(md.starts_with("# Deploy guide"), "{md}");
        assert!(md.contains("\\<b\\>bold\\</b\\>"), "title HTML must be escaped: {md}");
        assert!(md.contains("**Command:** `cargo test`"));
        assert!(md.contains("running 3 tests"));
        assert!(md.contains("## 1."));
        s.remove().unwrap();
    }

    #[test]
    fn strips_ansi_and_handles_unicode() {
        let s = session_with(
            &[Event::Chapter {
                at_ms: 0,
                title: "héllo wörld ✓".into(),
                source: sdoc_core::ChapterSource::Manual,
            }],
            "{\"version\":2,\"width\":80,\"height\":24}\n\
             [0.0, \"o\", \"\\u001b[1;31mred\\u001b[0m ✓ café\\r\\n\"]\n",
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(!md.contains("\\u{1b}"), "no escape bytes may survive");
        assert!(md.contains("red ✓ café"));
        assert!(md.contains("héllo wörld ✓"));
        s.remove().unwrap();
    }

    #[test]
    fn output_cannot_break_out_of_its_fence() {
        let evil = "```\\n# not a heading\\n<script>alert(1)</script>\\n````\\n";
        let s = session_with(
            &[Event::Chapter {
                at_ms: 0,
                title: "x".into(),
                source: sdoc_core::ChapterSource::Manual,
            }],
            &format!(
                "{{\"version\":2,\"width\":80,\"height\":24}}\n[0.0, \"o\", {}]\n",
                serde_json::to_string(evil).unwrap()
            ),
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        // The fence must be longer than the longest backtick run in content.
        assert!(md.contains("`````text"), "fence must outgrow content: {md}");
        // The script tag is inside a code fence, not raw HTML.
        let after_open = md.split("`````text").nth(1).unwrap();
        let body = after_open.split("`````").next().unwrap();
        assert!(body.contains("<script>"));
        s.remove().unwrap();
    }

    #[test]
    fn long_output_and_malformed_events() {
        let long: String = (0..2000).map(|i| format!("line {i} with some text\\r\\n")).collect();
        let s = session_with(
            &[Event::Chapter {
                at_ms: 0,
                title: "x".into(),
                source: sdoc_core::ChapterSource::Manual,
            }],
            &format!(
                "{{\"version\":2,\"width\":80,\"height\":24}}\n[0.0, \"o\", {}]\n",
                serde_json::to_string(&long).unwrap()
            ),
        );
        // A malformed event line must not abort the export.
        let mut text = s.read_events_text().unwrap();
        text.push_str("not json at all\\n");
        s.write_events_text(&text).unwrap();
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(md.contains("line 1999 with some text"));
        s.remove().unwrap();
    }

    #[test]
    fn bookmarks_are_exported_and_masked() {
        let s = session_with(
            &[
                Event::Chapter {
                    at_ms: 0,
                    title: "x".into(),
                    source: sdoc_core::ChapterSource::Manual,
                },
                Event::Bookmark { at_ms: 5, title: "look here <b>".into() },
                Event::Bookmark { at_ms: 6, title: "key AKIAIOSFODNN7EXAMPLE".into() },
            ],
            "{\"version\":2,\"width\":80,\"height\":24}\n[0.0, \"o\", \"out\n\"]\n",
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(md.contains("> **Bookmark:** look here \\<b\\>"), "{md}");
        assert!(!md.contains("AKIAIOSFODNN7EXAMPLE"), "bookmark text goes through the policy");
        s.remove().unwrap();
    }

    #[test]
    fn deterministic_for_same_session_and_options() {
        let s = session_with(
            &[Event::Command { at_ms: 5, seq: 1, exit_code: 2, command: "false".into() }],
            "{\"version\":2,\"width\":80,\"height\":24}\n[0.0, \"o\", \"x\\n\"]\n",
        );
        let (a, _, _) = export(&s, &MarkdownOptions::default());
        let (b, _, _) = export(&s, &MarkdownOptions::default());
        assert_eq!(a, b);
        s.remove().unwrap();
    }

    #[test]
    fn secrets_are_masked_by_default() {
        let aws = "AKIAIOSFODNN7EXAMPLE";
        let s = session_with(
            &[Event::Command {
                at_ms: 0,
                seq: 1,
                exit_code: 0,
                command: format!("export KEY={aws}"),
            }],
            &format!("{{\"version\":2,\"width\":80,\"height\":24}}\n[0.0, \"o\", \"{aws}\n\"]\n"),
        );
        let (md, manifest, e) = export(&s, &MarkdownOptions::default());
        assert!(!md.contains(aws), "the secret must not be exported: {md}");
        assert!(e.redaction.total() >= 2);
        // The manifest carries counts, never the secret.
        assert!(!manifest.contains(aws));
        assert!(manifest.contains("aws-access-key"));
        // allow keeps it but is explicit.
        let allow = MarkdownOptions { secrets: SecretPolicy::Allow, ..Default::default() };
        let (md2, _, _) = export(&s, &allow);
        assert!(md2.contains(aws));
        s.remove().unwrap();
    }

    #[test]
    fn section_selection_and_manifest() {
        let s = session_with(
            &[Event::Chapter {
                at_ms: 0,
                title: "x".into(),
                source: sdoc_core::ChapterSource::Manual,
            }],
            "{\"version\":2,\"width\":80,\"height\":24}\n[0.0, \"o\", \"out\\n\"]\n",
        );
        let opts = MarkdownOptions {
            sections: MarkdownSections::parse("summary,links").unwrap(),
            ..Default::default()
        };
        let (md, manifest, _) = export(&s, &opts);
        assert!(!md.contains("out"), "output section was disabled");
        assert!(md.contains("Companion artifacts"));
        let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        assert_eq!(manifest["markdown"]["sections"], serde_json::json!(["summary", "links"]));
        assert_eq!(manifest["session"]["id"], s.id());
        assert_eq!(manifest["redaction"]["policy"], "mask");
        s.remove().unwrap();
    }

    #[test]
    fn unknown_section_is_an_error() {
        assert!(MarkdownSections::parse("summary,bogus").is_err());
    }

    #[test]
    fn sections_parse_every_name() {
        let all = MarkdownSections::parse("summary,commands,output,links,stills").unwrap();
        assert_eq!(all, MarkdownSections::default());
        let none = MarkdownSections::parse("").unwrap();
        assert!(none.names().is_empty());
        assert_eq!(MarkdownSections::parse("stills").unwrap().names(), vec!["stills"]);
    }

    #[test]
    fn output_without_chapters_gets_a_preamble_segment() {
        let s = session_with(
            &[],
            "{\"version\":2,\"width\":80,\"height\":24}\n[0.0, \"o\", \"just output\\n\"]\n",
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(md.contains("## 1. Session output"), "{md}");
        assert!(md.contains("just output"));
        s.remove().unwrap();
    }

    #[test]
    fn bookmark_only_sessions_keep_their_annotations() {
        let s = session_with(
            &[Event::Bookmark { at_ms: 5, title: "note".into() }],
            "{\"version\":2,\"width\":80,\"height\":24}\n",
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(md.contains("## 1. Bookmarks"), "{md}");
        assert!(md.contains("> **Bookmark:** note"));
        s.remove().unwrap();
    }

    #[test]
    fn inline_code_outgrows_backtick_runs() {
        assert_eq!(inline_code("plain"), "`plain`");
        let s = inline_code("a ` b `` c");
        assert!(s.starts_with("```"), "{s}");
        assert!(s.ends_with("```"), "{s}");
    }

    #[test]
    fn a_chapter_and_its_command_share_one_segment() {
        let s = session_with(
            &[
                Event::Command { at_ms: 100, seq: 1, exit_code: 2, command: "false".into() },
                Event::Chapter {
                    at_ms: 100,
                    title: "false".into(),
                    source: sdoc_core::ChapterSource::Auto,
                },
            ],
            "{\"version\":2,\"width\":80,\"height\":24}\n[0.1, \"o\", \"x\"]\n",
        );
        let (md, _, _) = export(&s, &MarkdownOptions::default());
        assert!(md.contains("\n## 1.") && !md.contains("\n## 2."), "one merged segment: {md}");
        assert!(md.contains("**Command:** `false`"));
        assert!(md.contains("exit 2"));
        s.remove().unwrap();
    }

    #[test]
    fn an_unwritable_output_directory_is_an_error() {
        let s = session_with(&[], "{\"version\":2,\"width\":80,\"height\":24}\n");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let err =
            render_markdown(&SessionView::load(&s).unwrap(), &MarkdownOptions::default(), &file);
        assert!(err.is_err());
        s.remove().unwrap();
    }
}
