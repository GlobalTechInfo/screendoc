//! Reusable exporter architecture.
//!
//! One contract for every output: a [`SessionView`] is the read-once,
//! normalized view of a session (metadata, tolerant event list, parsed
//! cast), and [`export()`] dispatches a requested set of [`Exporter`]s over
//! it, returning an [`ExportReport`] of labeled artifacts, per-exporter
//! failures and warnings.
//!
//! Design rules:
//! - Static dispatch: [`Exporter`] is an enum matched in one place, not a
//!   plugin system. A new exporter is a variant, a capability entry, and a
//!   branch in [`export()`] - no recording code changes.
//! - Shared validation: capability checks (video stream, ffmpeg) and the
//!   secret policy are applied by the dispatcher, not per exporter.
//! - Video exporters share one rasterization/encode pass ([`crate::video`]);
//!   text exporters work purely from the view.
//! - Partial failure is reported, not hidden: successful artifacts stay in
//!   [`ExportReport::artifacts`].

use std::path::PathBuf;

use anyhow::{Context, Result};
use sdoc_core::redact::{RedactionSummary, SecretPolicy, apply_secret_policy};
use sdoc_core::{Config, Event, Meta, ParsedCast, Session};

use crate::markdown::{MarkdownOptions, MarkdownSections, render_markdown};
use crate::video::RenderRequest;

/// A normalized, read-once view of one session, shared by all exporters.
pub struct SessionView<'a> {
    /// The session the view was loaded from (exporters that stream from
    /// disk, like the video pipeline, use it directly).
    pub session: &'a Session,
    /// Session metadata.
    pub meta: Meta,
    /// Events in log order. Malformed lines are skipped; unknown event
    /// types are kept as [`Event::Unknown`].
    pub events: Vec<Event>,
    /// The plaintext cast text.
    pub cast_text: String,
    /// The parsed cast.
    pub cast: ParsedCast,
    /// Event-log lines that were not valid JSON and were skipped.
    pub skipped_events: usize,
}

impl<'a> SessionView<'a> {
    /// Load and normalize a session once.
    pub fn load(session: &'a Session) -> Result<Self> {
        let meta = session.read_meta().context("read session metadata")?;
        let events_text = session.read_events_text().context("read events")?;
        let mut skipped_events = 0usize;
        let events: Vec<Event> = events_text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| match serde_json::from_str::<Event>(l.trim()) {
                Ok(e) => Some(e),
                Err(_) => {
                    skipped_events += 1;
                    None
                }
            })
            .collect();
        let cast_text = session.read_cast_text().context("read cast")?;
        let cast = sdoc_core::parse_cast_text(&cast_text).unwrap_or_default();
        Ok(Self { session, meta, events, cast_text, cast, skipped_events })
    }

    /// The stem used in artifact names (the id, sanitized).
    pub fn base(&self) -> String {
        self.session.id().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
    }
}

/// What an exporter can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Needs a terminal byte stream (not available for journal sessions).
    pub needs_video: bool,
    /// Needs `ffmpeg` on `PATH`.
    pub needs_ffmpeg: bool,
    /// One-line description for `--list-exporters`.
    pub description: &'static str,
}

/// The static exporter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Exporter {
    /// Animated GIF.
    Gif,
    /// H.264 MP4.
    Mp4,
    /// VP9 WebM.
    Webm,
    /// AV1 MP4.
    Av1,
    /// Portable asciinema cast copy.
    Cast,
    /// Self-contained HTML player.
    HtmlPlayer,
    /// Markdown documentation guide.
    Markdown,
    /// Structured JSON of the session data.
    Json,
}

impl Exporter {
    /// Every exporter, in a fixed order.
    pub const ALL: [Exporter; 8] = [
        Self::Gif,
        Self::Mp4,
        Self::Webm,
        Self::Av1,
        Self::Cast,
        Self::HtmlPlayer,
        Self::Markdown,
        Self::Json,
    ];

    /// The name used on the command line and in reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Gif => "gif",
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
            Self::Av1 => "av1",
            Self::Cast => "cast",
            Self::HtmlPlayer => "html",
            Self::Markdown => "markdown",
            Self::Json => "json",
        }
    }

    /// What this exporter can do.
    pub fn capabilities(self) -> Capabilities {
        let (needs_video, needs_ffmpeg, description) = match self {
            Self::Gif => (true, true, "animated GIF"),
            Self::Mp4 => (true, true, "H.264 MP4 video"),
            Self::Webm => (true, true, "VP9 WebM video"),
            Self::Av1 => (true, true, "AV1 MP4 video"),
            Self::Cast => (false, false, "portable asciinema cast"),
            Self::HtmlPlayer => (false, false, "self-contained HTML player"),
            Self::Markdown => (false, false, "Markdown documentation guide"),
            Self::Json => (false, false, "structured JSON (metadata, events, cast)"),
        };
        Capabilities { needs_video, needs_ffmpeg, description }
    }

    /// Whether this exporter is one of the video encoders (they share one
    /// render pass).
    fn is_video_encoder(self) -> bool {
        matches!(self, Self::Gif | Self::Mp4 | Self::Webm | Self::Av1)
    }
}

/// Video-pipeline options, shared by the exporters that use it.
#[derive(Debug, Clone, Default)]
pub struct VideoExport {
    /// One short video per chapter.
    pub chapters: bool,
    /// Skip the full-session video when chapters are rendered.
    pub no_full: bool,
    /// PNG stills at chapter boundaries and the final frame.
    pub frames: bool,
    /// MP4 frame-rate override.
    pub fps: Option<u32>,
    /// GIF frame-rate override.
    pub gif_fps: Option<u32>,
    /// Playback speed multiplier.
    pub speed: Option<f64>,
    /// Idle-compression limit in seconds (0 disables).
    pub idle_limit: Option<f64>,
}

/// Options shared by every exporter.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// Output directory.
    pub out_dir: PathBuf,
    /// Likely-secret handling for text exporters.
    pub secrets: SecretPolicy,
    /// Video pipeline options.
    pub video: VideoExport,
    /// Markdown section selection.
    pub markdown_sections: MarkdownSections,
}

impl ExportOptions {
    /// Defaults writing into `out_dir`.
    pub fn new(out_dir: impl Into<PathBuf>) -> Self {
        Self {
            out_dir: out_dir.into(),
            secrets: SecretPolicy::Mask,
            video: VideoExport::default(),
            markdown_sections: MarkdownSections::default(),
        }
    }
}

/// One produced file.
#[derive(Debug, Clone)]
pub struct Artifact {
    /// Short kind label (`gif`, `frame`, `markdown`, `manifest`, …).
    pub kind: String,
    /// Where it was written.
    pub path: PathBuf,
}

/// One exporter that failed.
#[derive(Debug, Clone)]
pub struct ExportFailure {
    /// The exporter.
    pub exporter: Exporter,
    /// The error, without terminal content.
    pub error: String,
}

/// The outcome of [`export`].
#[derive(Debug, Default)]
pub struct ExportReport {
    /// Successfully written files, in request order.
    pub artifacts: Vec<Artifact>,
    /// Exporters that failed (the rest still ran).
    pub failures: Vec<ExportFailure>,
    /// Non-fatal warnings (degenerate recordings, policy hits, …).
    pub warnings: Vec<String>,
    /// Redaction outcome for text exporters.
    pub redaction: RedactionSummary,
}

impl ExportReport {
    /// An error summarizing the failures, if any.
    pub fn error(&self) -> Option<anyhow::Error> {
        let first = self.failures.first()?;
        Some(anyhow::anyhow!(
            "{} exporter(s) failed: {}: {}",
            self.failures.len(),
            first.exporter.name(),
            first.error
        ))
    }
}

/// Export the requested exporters for `session`.
///
/// Every exporter is attempted: a failure is recorded per exporter and the
/// remaining ones still run. Capability checks (video stream, `ffmpeg`) are
/// applied here, and text exporters go through the configured secret
/// policy.
pub fn export(
    session: &Session,
    exporters: &[Exporter],
    opts: &ExportOptions,
    cfg: &Config,
) -> Result<ExportReport> {
    let view = SessionView::load(session)?;
    std::fs::create_dir_all(&opts.out_dir)
        .with_context(|| format!("create output directory {}", opts.out_dir.display()))?;
    let mut report =
        ExportReport { redaction: RedactionSummary::new(opts.secrets), ..Default::default() };

    // Deduplicate while keeping the requested order.
    let mut wanted: Vec<Exporter> = Vec::new();
    for e in exporters {
        if !wanted.contains(e) {
            wanted.push(*e);
        }
    }

    // One shared video pass for all video encoders (and the options that
    // piggyback on it: chapters, frames).
    let video_encoders: Vec<Exporter> =
        wanted.iter().copied().filter(|e| e.is_video_encoder()).collect();
    let video_pass = !video_encoders.is_empty() || opts.video.chapters || opts.video.frames;
    if video_pass {
        let req = RenderRequest {
            gif: video_encoders.contains(&Exporter::Gif),
            mp4: video_encoders.contains(&Exporter::Mp4),
            webm: video_encoders.contains(&Exporter::Webm),
            av1: video_encoders.contains(&Exporter::Av1),
            cast: false,
            web: false,
            chapters: opts.video.chapters,
            no_full: opts.video.no_full,
            frames: opts.video.frames,
            fps: opts.video.fps,
            gif_fps: opts.video.gif_fps,
            speed: opts.video.speed,
            idle_limit: opts.video.idle_limit,
            out_dir: opts.out_dir.clone(),
        };
        match crate::video::render(session, &req, cfg) {
            Ok(rendered) => {
                for (e, p) in [
                    (Exporter::Gif, rendered.gif),
                    (Exporter::Mp4, rendered.mp4),
                    (Exporter::Webm, rendered.webm),
                    (Exporter::Av1, rendered.av1),
                ] {
                    if let Some(p) = p {
                        report.artifacts.push(Artifact { kind: e.name().into(), path: p });
                    }
                }
                for p in rendered.chapter_videos {
                    report.artifacts.push(Artifact { kind: "chapter-video".into(), path: p });
                }
                for p in rendered.frames {
                    report.artifacts.push(Artifact { kind: "frame".into(), path: p });
                }
            }
            Err(e) => {
                let msg = format!("{e:#}");
                for e in &video_encoders {
                    report.failures.push(ExportFailure { exporter: *e, error: msg.clone() });
                }
                if video_encoders.is_empty() {
                    if opts.video.frames {
                        // No encoder was involved: the frame pass itself
                        // failed (e.g. a PNG could not be written), so the
                        // export failed rather than being skipped.
                        anyhow::bail!("frame export failed: {msg}");
                    }
                    report.warnings.push(format!("video options skipped: {msg}"));
                }
            }
        }
    }

    for e in &wanted {
        match e {
            Exporter::Gif | Exporter::Mp4 | Exporter::Webm | Exporter::Av1 => {} // above
            Exporter::Cast => match crate::video::export_cast(session, &opts.out_dir) {
                Ok(p) => report.artifacts.push(Artifact { kind: "cast".into(), path: p }),
                Err(err) => {
                    report.failures.push(ExportFailure { exporter: *e, error: format!("{err:#}") });
                }
            },
            Exporter::HtmlPlayer => match crate::web::render_web_view(&view, &opts.out_dir) {
                Ok(p) => report.artifacts.push(Artifact { kind: "html".into(), path: p }),
                Err(err) => {
                    report.failures.push(ExportFailure { exporter: *e, error: format!("{err:#}") });
                }
            },
            Exporter::Markdown => {
                let md_opts = MarkdownOptions {
                    sections: opts.markdown_sections.clone(),
                    secrets: opts.secrets,
                };
                match render_markdown(&view, &md_opts, &opts.out_dir) {
                    Ok(x) => {
                        merge_redaction(&mut report.redaction, &x.redaction);
                        report.artifacts.push(Artifact { kind: "markdown".into(), path: x.path });
                        report
                            .artifacts
                            .push(Artifact { kind: "manifest".into(), path: x.manifest_path });
                    }
                    Err(err) => {
                        report
                            .failures
                            .push(ExportFailure { exporter: *e, error: format!("{err:#}") });
                    }
                }
            }
            Exporter::Json => match export_json(&view, opts, &mut report.redaction) {
                Ok(p) => report.artifacts.push(Artifact { kind: "json".into(), path: p }),
                Err(err) => {
                    report.failures.push(ExportFailure { exporter: *e, error: format!("{err:#}") });
                }
            },
        }
    }

    if opts.secrets == SecretPolicy::Warn && report.redaction.total() > 0 {
        report.warnings.push(format!(
            "{} likely secret match(es) were found but not masked (policy: warn)",
            report.redaction.total()
        ));
    }
    Ok(report)
}

/// Structured JSON export: metadata, every event, and the cast, with the
/// secret policy applied to all text.
fn export_json(
    view: &SessionView,
    opts: &ExportOptions,
    red: &mut RedactionSummary,
) -> Result<PathBuf> {
    let mask =
        |text: &str, red: &mut RedactionSummary| apply_secret_policy(text, opts.secrets, red);
    let events: Vec<serde_json::Value> = view
        .events
        .iter()
        .map(|e| mask_value(&serde_json::to_value(e)?, &mask, red))
        .collect::<Result<Vec<_>>>()?;
    let cast: Vec<serde_json::Value> = view
        .cast
        .events
        .iter()
        .map(|e| serde_json::json!([e.t, e.ty, mask(&e.data, red),]))
        .collect();
    // Metadata is text too: title/group/cwd/Git names go through the policy.
    let meta = mask_value(&serde_json::to_value(&view.meta)?, &mask, red)?;
    let doc = serde_json::json!({
        "session": meta,
        "schema_version": view.meta.schema_version(),
        "events": events,
        "cast": {
            "cols": view.cast.cols,
            "rows": view.cast.rows,
            "events": cast,
        },
    });
    let path = opts.out_dir.join(format!("{}.json", view.base()));
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

/// Recursively apply `mask` to every string in a JSON value.
fn mask_value(
    v: &serde_json::Value,
    mask: &impl Fn(&str, &mut RedactionSummary) -> String,
    red: &mut RedactionSummary,
) -> Result<serde_json::Value> {
    Ok(match v {
        serde_json::Value::String(s) => serde_json::Value::String(mask(s, red)),
        serde_json::Value::Array(a) => serde_json::Value::Array(
            a.iter().map(|x| mask_value(x, mask, red)).collect::<Result<_>>()?,
        ),
        serde_json::Value::Object(o) => serde_json::Value::Object(
            o.iter()
                .map(|(k, x)| Ok((k.clone(), mask_value(x, mask, red)?)))
                .collect::<Result<_>>()?,
        ),
        other => other.clone(),
    })
}

/// Merge `src` rule counts into `dst`.
fn merge_redaction(dst: &mut RedactionSummary, src: &RedactionSummary) {
    for hit in &src.by_rule {
        match dst.by_rule.iter_mut().find(|h| h.rule == hit.rule) {
            Some(d) => d.masked += hit.masked,
            None => dst.by_rule.push(hit.clone()),
        }
    }
}

/// The capability table for `--list-exporters`.
pub fn capabilities_table() -> String {
    let mut out = String::new();
    out.push_str(&format!("{:<10} {:<6} {:<7} {}\n", "EXPORTER", "VIDEO", "FFMPEG", "DESCRIPTION"));
    for e in Exporter::ALL {
        let c = e.capabilities();
        out.push_str(&format!(
            "{:<10} {:<6} {:<7} {}\n",
            e.name(),
            if c.needs_video { "yes" } else { "no" },
            if c.needs_ffmpeg { "yes" } else { "no" },
            c.description
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdoc_core::{ChapterSource, Event, Meta, Mode};

    /// Common fixture for exporter tests.
    pub fn sample_session() -> Session {
        let meta = Meta {
            id: sdoc_core::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: 1_700_000_000_000,
            shell: Some("bash".into()),
            cwd: Some("/tmp/demo".into()),
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(4_000),
            title: Some("Demo".into()),
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&meta).expect("create");
        s.append_event(&Event::SessionStart {
            at_ms: 0,
            shell: Some("bash".into()),
            size: Default::default(),
        })
        .unwrap();
        s.append_event(&Event::Command {
            at_ms: 500,
            seq: 1,
            exit_code: 0,
            command: "echo hello".into(),
        })
        .unwrap();
        s.append_event(&Event::Chapter {
            at_ms: 500,
            title: "echo hello".into(),
            source: ChapterSource::Auto,
        })
        .unwrap();
        s.append_event(&Event::Bookmark { at_ms: 900, title: "note".into() }).unwrap();
        s.append_event(&Event::SessionEnd { at_ms: 4_000, reason: "exit 0".into() }).unwrap();
        s.write_cast_text(
            "{\"version\":2,\"width\":80,\"height\":24}\n[\"0.500\", \"o\", \"hello\\r\\n\"]\n",
        )
        .unwrap();
        s
    }

    #[test]
    fn json_exporter_covers_the_session() {
        let s = sample_session();
        let out = tempfile::tempdir().unwrap();
        let opts = ExportOptions::new(out.path());
        let report = export(&s, &[Exporter::Json], &opts, &Config::default()).unwrap();
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.artifacts.len(), 1);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&report.artifacts[0].path).unwrap())
                .unwrap();
        assert_eq!(v["schema_version"], 1);
        assert!(v["events"].as_array().unwrap().len() >= 5);
        assert!(v["cast"]["events"].as_array().unwrap().len() == 1);
        assert_eq!(v["session"]["title"], "Demo");
        s.remove().unwrap();
    }

    #[test]
    fn json_exporter_masks_secrets_by_default() {
        let s = sample_session();
        let aws = "AKIAIOSFODNN7EXAMPLE";
        s.write_cast_text(&format!(
            "{{\"version\":2,\"width\":80,\"height\":24}}\n[\"0.0\", \"o\", \"{aws}\"]\n"
        ))
        .unwrap();
        let out = tempfile::tempdir().unwrap();
        let report =
            export(&s, &[Exporter::Json], &ExportOptions::new(out.path()), &Config::default())
                .unwrap();
        let text = std::fs::read_to_string(&report.artifacts[0].path).unwrap();
        assert!(!text.contains(aws), "the secret must be masked");
        assert!(report.redaction.total() > 0);
        s.remove().unwrap();
    }

    #[test]
    fn markdown_through_the_dispatcher_writes_doc_and_manifest() {
        let s = sample_session();
        let out = tempfile::tempdir().unwrap();
        let report =
            export(&s, &[Exporter::Markdown], &ExportOptions::new(out.path()), &Config::default())
                .unwrap();
        assert!(report.failures.is_empty());
        let kinds: Vec<&str> = report.artifacts.iter().map(|a| a.kind.as_str()).collect();
        assert_eq!(kinds, vec!["markdown", "manifest"]);
        s.remove().unwrap();
    }

    #[test]
    fn journal_sessions_fail_video_exporters_but_not_text_ones() {
        let m = sample_session();
        let mut meta = m.read_meta().unwrap();
        meta.mode = Mode::Journal;
        meta.video = false;
        m.save_meta(&meta).unwrap();
        let out = tempfile::tempdir().unwrap();
        let report = export(
            &m,
            &[Exporter::Gif, Exporter::Markdown, Exporter::Json],
            &ExportOptions::new(out.path()),
            &Config::default(),
        )
        .unwrap();
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].exporter, Exporter::Gif);
        assert!(report.failures[0].error.contains("journal"));
        // The text exporters still produced their artifacts.
        let kinds: Vec<&str> = report.artifacts.iter().map(|a| a.kind.as_str()).collect();
        assert!(kinds.contains(&"markdown"));
        assert!(kinds.contains(&"json"));
        assert!(report.error().is_some());
        m.remove().unwrap();
    }

    #[test]
    fn capabilities_are_reported_for_every_exporter() {
        let table = capabilities_table();
        for e in Exporter::ALL {
            assert!(table.contains(e.name()), "{} missing", e.name());
            assert!(!e.capabilities().description.is_empty());
        }
        assert_eq!(Exporter::ALL.len(), 8);
    }

    #[test]
    fn duplicate_requests_produce_one_artifact() {
        let s = sample_session();
        let out = tempfile::tempdir().unwrap();
        let report = export(
            &s,
            &[Exporter::Json, Exporter::Json],
            &ExportOptions::new(out.path()),
            &Config::default(),
        )
        .unwrap();
        assert_eq!(report.artifacts.len(), 1);
        s.remove().unwrap();
    }
}
