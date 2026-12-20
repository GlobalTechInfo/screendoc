use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crate::ansi::{AnsiText as _, Bold as _};
use anyhow::{Context, Result};
use clap::CommandFactory;
use sdoc_core::{
    ChapterSource, Config, Event, InspectReport, Marker, MarkerRecord, Meta, Mode, Session,
    session::now_unix_ms,
};
use sdoc_record::ambient::{self, OnOptions};
use sdoc_record::tmux as tmux_rec;
use sdoc_record::wrapper::{self, WrapperOptions};

use crate::cli::{Cli, Command, ViewAction};
use crate::util::{find_in_path, fmt_duration, parse_duration, parse_size};

/// Execute a parsed CLI invocation and return the process exit code.
pub fn execute(cli: &Cli) -> Result<i32> {
    match &cli.command {
        Command::Record { tmux, tmux_group, size, cwd, command, encrypt } => {
            record(tmux, tmux_group.as_deref(), size, cwd, command, *encrypt)
        }
        Command::On { shell, encrypt } => on(shell, *encrypt),
        Command::Off { session } => off(session),
        Command::HookScript { shell } => hook_script(shell),
        Command::HookAppend { kind, seq, rc, text, session } => {
            hook_append(kind, *seq, *rc, text, session)
        }
        Command::Chapter { title, session } => chapter(title, session),
        Command::Bookmark { title, session, at } => bookmark(title, session, at),
        Command::Stats { id, json, interval, idle_threshold } => {
            stats(id, *json, interval.as_deref(), idle_threshold.as_deref())
        }
        Command::Render { id, export, list_exporters, out, goal, suggest } => render(
            id.as_deref(),
            RenderFlags::from_export(export, *list_exporters),
            out,
            goal.as_deref(),
            *suggest,
        ),
        Command::Diff { a, b, output, ignore_volatile, secrets, json } => {
            diff(a, b, *output, *ignore_volatile, secrets.as_deref(), *json)
        }
        Command::Export {
            ids,
            export,
            all,
            include_unfinished,
            template,
            watch,
            watch_interval,
            json,
            out,
        } => export_batch(
            ids,
            &RenderFlags::from_export(export, false),
            *all,
            *include_unfinished,
            template,
            *watch,
            watch_interval,
            *json,
            out,
        ),
        Command::Play { id, speed, fast, from, to } => play(id, *speed, *fast, *from, *to),
        Command::Import { file, title, json } => import(file, title, *json),
        Command::Serve { id, port, open } => serve(id, *port, *open),
        Command::Stop { session } => stop(session),
        Command::List { json, csv, tag } => list(*json, *csv, tag.as_deref()),
        Command::Tag { id, add, remove, set, clear, json } => {
            tag(id, add, remove, set.as_deref(), *clear, *json)
        }
        Command::View { action } => view(action),
        Command::Report { id, b, out, notes, json, share, secrets } => report(
            id,
            b.as_deref(),
            out.as_deref(),
            notes.as_deref(),
            *json,
            share.as_deref(),
            secrets.as_deref(),
        ),
        Command::Status { json } => status(*json),
        Command::Rm { id, yes } => remove(id, *yes),
        Command::Rename { from, to } => rename(from, to),
        Command::Prune { older_than, keep, all, yes, json } => {
            prune(older_than, *keep, *all, *yes, *json)
        }
        Command::Search { query, session, json } => search(query, session, *json),
        Command::Redact { id, pattern, replace, secret, rules, yes, json } => {
            redact(id, pattern, replace, *secret, rules, *yes, *json)
        }
        Command::Share { id, out, secret, rules, yes, json } => {
            share(id, out, *secret, rules.as_deref(), *yes, *json)
        }
        Command::Browse { port, lan, open } => browse(*port, *lan, *open),
        Command::Insights { a, b, top, min_repeats, secrets, json, markdown } => insights(
            a,
            b.as_deref(),
            *top,
            *min_repeats,
            secrets.as_deref(),
            *json,
            markdown.as_deref(),
        ),
        Command::Doctor { json } => doctor(*json),
        Command::Inspect { id, no_secret, rules, pattern, apply, yes, json } => {
            inspect(id, !*no_secret, rules.as_deref(), pattern.as_deref(), *apply, *yes, *json)
        }
        Command::Validate { id, json } => validate(id, *json),
        Command::Recover { id, dry_run, force, json } => {
            recover(id.as_deref(), *dry_run, *force, *json)
        }
        Command::Config { action } => match action {
            crate::cli::ConfigAction::Show => config_show(),
            crate::cli::ConfigAction::Get { key } => config_get(key),
            crate::cli::ConfigAction::Set { key, value } => config_set(key, value),
        },
        Command::Completions { shell } => completions(*shell),
    }
}

/// `screendoc record` — wrapper mode or tmux pane mode.
fn record(
    tmux: &Option<Option<String>>,
    tmux_group: Option<&str>,
    size: &str,
    cwd: &Option<PathBuf>,
    command: &[String],
    encrypt_flag: bool,
) -> Result<i32> {
    let cfg = Config::load();
    let encrypt = encrypt_flag || cfg.encrypt;
    if let Some(group) = tmux_group.filter(|g| !g.is_empty()) {
        let mut grp = tmux_rec::start_group(group, encrypt)?;
        println!(
            "{} recording all {} panes of tmux session {}…",
            "●".red(),
            grp.ids().len(),
            group.cyan()
        );
        println!(
            "{}",
            "  stop with Ctrl-C, or from another terminal: `screendoc stop <id>` per pane".yellow()
        );
        for id in grp.ids() {
            println!("  session {}", id.dimmed());
        }
        let stop = sdoc_core::signal::flag();
        let mut storage_error = None;
        loop {
            if let Err(e) = grp.poll() {
                if sdoc_core::is_storage_full(e.as_ref()) {
                    storage_error = Some(e);
                    break;
                }
                return Err(e);
            }
            if stop.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(150));
        }
        // Best effort on a full disk: stop() finalizes what it can.
        let summaries = match grp.stop() {
            Ok(s) => s,
            Err(e) if storage_error.is_some() || sdoc_core::is_storage_full(e.as_ref()) => {
                storage_error.get_or_insert(e);
                Vec::new()
            }
            Err(e) => return Err(e),
        };
        for s in &summaries {
            println!(
                "{} session {} finalized ({} commands).",
                "✓".green().bold(),
                s.session.id().bold(),
                s.commands
            );
        }
        if let Some(e) = storage_error {
            return Err(e.context(
                "storage full while recording; partial sessions are kept. Free disk space, then run `screendoc recover`",
            ));
        }
        return Ok(0);
    }
    match tmux {
        Some(target) => {
            let target = target.as_deref().filter(|s| !s.is_empty());
            let mut rec = tmux_rec::start(target, encrypt)?;
            println!(
                "{} recording tmux pane {} as session {}",
                "●".red(),
                rec.target().cyan(),
                rec.id().bold()
            );
            println!(
                "  stop with Ctrl-C, or from another terminal: {}",
                format!("screendoc stop {}", rec.id()).yellow()
            );
            let stop = sdoc_core::signal::flag();
            let mut storage_error = None;
            loop {
                if let Err(e) = rec.poll() {
                    if sdoc_core::is_storage_full(e.as_ref()) {
                        storage_error = Some(e);
                        break;
                    }
                    return Err(e);
                }
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(150));
            }
            let summary = match rec.stop() {
                Ok(s) => s,
                Err(e) if storage_error.is_some() || sdoc_core::is_storage_full(e.as_ref()) => {
                    let e = storage_error.take().unwrap_or(e);
                    return Err(e.context(
                        "storage full while recording; the partial session is kept. Free disk space, then run `screendoc recover <id>`",
                    ));
                }
                Err(e) => return Err(e),
            };
            println!(
                "{} session {} finalized ({} commands, {} ms).",
                "✓".green().bold(),
                summary.session.id().bold(),
                summary.commands,
                summary.session.read_meta()?.duration_ms.unwrap_or(0)
            );
            // Warn early when a tmux capture produced no terminal output:
            // such sessions render to a blank video.
            let cast_text = summary.session.read_cast_text()?;
            let evs = sdoc_render::frame::parse_cast(&cast_text).unwrap_or_default();
            if !evs.iter().any(|e| e.ty == "o") {
                println!(
                    "{}",
                    "⚠ no terminal output was captured — rendered videos will show a blank terminal"
                        .yellow()
                );
            }
            println!(
                "  render: {}",
                format!("screendoc render {} --gif --mp4 --cast", summary.session.id()).yellow()
            );
            Ok(0)
        }
        None => {
            if command.is_empty() {
                anyhow::bail!(
                    "no command given: run `screendoc record <command>`, or record a tmux pane with `screendoc record --tmux [target]`"
                );
            }
            let size = parse_size(size).context("bad --size; expected COLSXROWS, e.g. 120x30")?;
            let opts =
                WrapperOptions { command: command.to_vec(), size, cwd: cwd.clone(), encrypt };
            println!("{} recording `{}`…", "●".red(), command.join(" ").bold());
            if encrypt {
                println!("{}", "  encrypted at rest (AES-256-GCM, ~/.screendoc/key)".dimmed());
            }
            let summary = wrapper::run_wrapper(&opts)?;
            apply_retention(&cfg);
            let meta = summary.session.read_meta()?;
            if summary.interrupted {
                // Not a success: the command was cut short by a signal.
                println!(
                    "{} session {} interrupted after {} command(s), {}: the recording is kept.",
                    "⚠".yellow().bold(),
                    summary.session.id().bold(),
                    summary.commands,
                    fmt_duration(meta.duration_ms.unwrap_or(0))
                );
                return Ok(130);
            }
            println!(
                "{} session {} finalized: {} command(s), {}.",
                "✓".green().bold(),
                summary.session.id().bold(),
                summary.commands,
                fmt_duration(meta.duration_ms.unwrap_or(0))
            );
            // Surface degenerate recordings early: a session that captured
            // no terminal output will render to a blank video, which users
            // mistake for a broken export.
            let cast_text = summary.session.read_cast_text()?;
            let evs = sdoc_render::frame::parse_cast(&cast_text).unwrap_or_default();
            if !evs.iter().any(|e| e.ty == "o") {
                println!(
                    "{}",
                    "⚠ no terminal output was captured — rendered videos will show a blank terminal"
                        .yellow()
                );
            }
            println!(
                "  render: {}",
                format!("screendoc render {} --gif --mp4", summary.session.id()).yellow()
            );
            // Propagate the recorded command's exit code: a wrapper recording
            // in CI must fail when the recorded step failed.
            Ok(summary.exit_code)
        }
    }
}

/// `screendoc on` — start an ambient recording.
fn on(shell: &Option<String>, encrypt_flag: bool) -> Result<i32> {
    let cfg = Config::load();
    let encrypt = encrypt_flag || cfg.encrypt;
    let res =
        ambient::on(&OnOptions { shell: shell.clone(), encrypt }).map_err(anyhow::Error::msg)?;
    if encrypt {
        println!("{}", "  encrypted at rest (AES-256-GCM, ~/.screendoc/key)".dimmed());
    }
    println!(
        "{} session {} started ({} mode, {} shell).",
        "●".red(),
        res.session.id().bold(),
        "journal".dimmed(),
        res.shell.cyan()
    );
    println!(
        "Now run this in your shell:\n  {}\nWhen you are done: {}",
        res.eval.yellow(),
        "screendoc off".yellow()
    );
    Ok(0)
}

/// `screendoc off` — stop the ambient recording.
fn off(session: &Option<String>) -> Result<i32> {
    let summary = ambient::off(session.as_deref()).map_err(anyhow::Error::msg)?;
    println!(
        "{} session {} finalized: {} command(s) captured.",
        "✓".green().bold(),
        summary.session.id().bold(),
        summary.commands
    );
    apply_retention(&Config::load());
    println!("  render: {}", format!("screendoc render {} --cast", summary.session.id()).yellow());
    Ok(0)
}

/// `screendoc hook-script <shell>` — print the eval snippet.
fn hook_script(shell: &str) -> Result<i32> {
    let script = ambient::hook_script(shell).map_err(anyhow::Error::msg)?;
    println!("{script}");
    Ok(0)
}

/// `screendoc hook-append` — fast marker append used by shell hooks.
fn hook_append(
    kind: &str,
    seq: Option<u64>,
    rc: Option<i32>,
    text: &Option<String>,
    session: &Option<String>,
) -> Result<i32> {
    ambient::append_marker(kind, seq, rc, text.clone(), session.as_deref())
        .map_err(anyhow::Error::msg)?;
    Ok(0)
}

/// `screendoc chapter <title>` — manual chapter marker.
fn chapter(title: &str, session: &Option<String>) -> Result<i32> {
    let id = ambient::resolve_session_id(session.as_deref()).map_err(anyhow::Error::msg)?;
    let sess = Session::open(&id)?;
    let meta = sess.read_meta()?;
    if meta.mode == Mode::Wrapper && meta.duration_ms.is_some() {
        let at_ms = meta.duration_ms.unwrap_or(0);
        sess.append_event(&Event::Chapter {
            at_ms,
            title: title.to_string(),
            source: ChapterSource::Manual,
        })?;
    } else {
        sess.append_marker_record(&MarkerRecord {
            ts_unix_ms: now_unix_ms(),
            marker: Marker::Chapter { title: title.to_string() },
        })?;
    }
    println!("{} chapter “{}” added to session {}.", "✓".green().bold(), title.cyan(), id.bold());
    Ok(0)
}

/// `screendoc stats <id> [--json] [--interval D] [--idle-threshold D]`.
///
/// All metrics are derived locally from the session's own files.
fn stats(
    id: &str,
    json: bool,
    interval: Option<&str>,
    idle_threshold: Option<&str>,
) -> Result<i32> {
    use sdoc_core::analytics::{AnalyticsOptions, analyze};
    let session = Session::open(id)?;
    let mut opts = AnalyticsOptions::default();
    if let Some(i) = interval {
        opts.interval_ms = parse_duration(i)?;
    }
    if let Some(t) = idle_threshold {
        opts.idle_threshold_ms = parse_duration(t)?;
    }
    let a = analyze(&session, &opts)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&a.to_json())?);
        return Ok(0);
    }
    let dur = a.duration_ms.map(fmt_duration).unwrap_or_else(|| "unknown".into());
    println!(
        "{} {} ({} mode, {dur})",
        "●".red(),
        a.session.bold(),
        mode_str(session.read_meta()?.mode)
    );
    println!("  commands:    {} ({} failed)", a.commands, a.failed_commands);
    let codes: Vec<String> = a.exit_codes.iter().map(|(c, n)| format!("{c} ×{n}")).collect();
    println!("  exit codes:  {}", if codes.is_empty() { "-".into() } else { codes.join(", ") });
    match a.idle_ms {
        Some(ms) => println!(
            "  idle:        {} (gaps > {})",
            fmt_duration(ms),
            fmt_duration(a.idle_threshold_ms)
        ),
        None => println!("  idle:        unavailable"),
    }
    if !a.top_commands.is_empty() {
        println!("  top commands:");
        for (c, n) in &a.top_commands {
            println!("    {:<16} {n}", c);
        }
    }
    let max = a.activity.iter().map(|b| b.commands).max().unwrap_or(0);
    if max > 0 {
        println!("  activity ({} bins):", fmt_duration(a.activity_interval_ms));
        for b in &a.activity {
            if b.commands == 0 {
                continue;
            }
            let bar = "█".repeat(b.commands.min(40));
            println!("    {:>7} {bar} {}", fmt_duration(b.start_ms), b.commands);
        }
    }
    for n in &a.notes {
        println!("  {}", format!("note: {n}").dimmed());
    }
    Ok(0)
}

/// `screendoc bookmark <title> [--session <id>] [--at <time>]`.
///
/// Appends a bookmark event. Works after finalization too: the annotation
/// is append-only, never edited in place.
fn bookmark(title: &str, session: &Option<String>, at: &Option<String>) -> Result<i32> {
    let id = ambient::resolve_session_id(session.as_deref()).map_err(anyhow::Error::msg)?;
    let sess = Session::open(&id)?;
    let meta = sess.read_meta()?;
    let at_ms = match at {
        Some(a) => parse_at(a)?,
        None => {
            // Implicit time: now, clamped to a finished session's end.
            let elapsed = now_unix_ms().saturating_sub(meta.started_unix_ms);
            match meta.duration_ms {
                Some(dur) => elapsed.min(dur),
                None => elapsed,
            }
        }
    };
    if let Some(dur) = meta.duration_ms
        && at_ms > dur
    {
        anyhow::bail!(
            "--at is past the end of the session ({}); see `screendoc list`",
            fmt_duration(dur)
        );
    }
    sess.append_event(&Event::Bookmark { at_ms, title: title.to_string() })?;
    println!(
        "{} bookmark “{}” at {} added to session {}.",
        "✓".green().bold(),
        title.cyan(),
        fmt_duration(at_ms),
        id.bold()
    );
    Ok(0)
}

/// Parse a bookmark time: `m:ss` or a duration (`90s`, `2m`).
fn parse_at(s: &str) -> Result<u64> {
    if let Some((m, sec)) = s.trim().split_once(':') {
        let m: u64 = m.trim().parse().with_context(|| format!("bad minutes in `{s}`"))?;
        let sec: u64 = sec.trim().parse().with_context(|| format!("bad seconds in `{s}`"))?;
        if sec >= 60 {
            anyhow::bail!("seconds must be < 60 in `{s}`");
        }
        return m
            .checked_mul(60_000)
            .and_then(|ms| ms.checked_add(sec * 1000))
            .with_context(|| format!("time `{s}` is too large"));
    }
    parse_duration(s)
}

/// The render-output flags, grouped so the handler stays readable.
#[derive(Debug, Clone, Default)]
struct RenderFlags {
    /// Produce a GIF.
    gif: bool,
    /// Produce an MP4.
    mp4: bool,
    /// Produce a WebM (VP9).
    webm: bool,
    /// Produce an AV1 MP4.
    av1: bool,
    /// Export an asciinema cast copy.
    cast: bool,
    /// Produce a self-contained web player (.html).
    web: bool,
    /// Render one video per chapter.
    chapters: bool,
    /// With chapters, skip the full-session video.
    no_full: bool,
    /// Emit PNG stills at chapter boundaries.
    frames: bool,
    /// Export a Markdown guide.
    md: bool,
    /// Markdown sections list (None = all).
    md_sections: Option<String>,
    /// Markdown secret policy (None = mask).
    md_secrets: Option<String>,
    /// Export structured JSON.
    export_json: bool,
    /// Print the exporter capability table and exit.
    list_exporters: bool,
    /// Override the video frame rate.
    fps: Option<u32>,
    /// Override the GIF frame rate.
    gif_fps: Option<u32>,
    /// Playback speed multiplier.
    speed: Option<f64>,
    /// Idle-time limit (seconds; 0 disables compression).
    idle_limit: Option<f64>,
}

impl RenderFlags {
    /// Build from the shared CLI export arguments.
    fn from_export(a: &crate::cli::ExportArgs, list_exporters: bool) -> Self {
        Self {
            gif: a.gif,
            mp4: a.mp4,
            webm: a.webm,
            av1: a.av1,
            cast: a.cast,
            web: a.web,
            chapters: a.chapters,
            no_full: a.no_full,
            frames: a.frames,
            md: a.md,
            md_sections: a.md_sections.clone(),
            md_secrets: a.md_secrets.clone(),
            export_json: a.export_json,
            list_exporters,
            fps: a.fps,
            gif_fps: a.gif_fps,
            speed: a.speed,
            idle_limit: a.idle_limit,
        }
    }

    /// The exporter set selected by these flags, in a fixed order.
    fn exporters(&self) -> Vec<sdoc_render::Exporter> {
        use sdoc_render::Exporter;
        let mut v = Vec::new();
        for (on, e) in [
            (self.gif, Exporter::Gif),
            (self.mp4, Exporter::Mp4),
            (self.webm, Exporter::Webm),
            (self.av1, Exporter::Av1),
            (self.cast, Exporter::Cast),
            (self.web, Exporter::HtmlPlayer),
            (self.md, Exporter::Markdown),
            (self.export_json, Exporter::Json),
        ] {
            if on {
                v.push(e);
            }
        }
        v
    }

    /// Shared exporter options (policy, video overrides, Markdown
    /// sections) for a given output directory.
    fn export_options(&self, out: &Path) -> Result<sdoc_render::ExportOptions> {
        use sdoc_core::redact::SecretPolicy;
        let markdown_sections = match &self.md_sections {
            Some(list) => sdoc_render::MarkdownSections::parse(list)?,
            None => sdoc_render::MarkdownSections::default(),
        };
        let secrets = match &self.md_secrets {
            Some(p) => SecretPolicy::parse(p).map_err(|e| anyhow::anyhow!("{e}"))?,
            None => SecretPolicy::Mask,
        };
        Ok(sdoc_render::ExportOptions {
            out_dir: out.to_path_buf(),
            secrets,
            video: sdoc_render::VideoExport {
                chapters: self.chapters,
                no_full: self.no_full,
                frames: self.frames,
                fps: self.fps,
                gif_fps: self.gif_fps,
                speed: self.speed,
                idle_limit: self.idle_limit,
            },
            markdown_sections,
        })
    }

    /// Whether any video/player artifact was requested.
    fn any_video(&self) -> bool {
        self.gif
            || self.mp4
            || self.webm
            || self.av1
            || self.cast
            || self.web
            || self.chapters
            || self.frames
    }

    /// Whether any output was explicitly requested.
    fn any(&self) -> bool {
        self.any_video() || self.md || self.export_json
    }
}

/// The format presets a goal selects (roadmap SDOC-060-002).
#[derive(Debug, Clone, Copy)]
struct GoalPlan {
    gif: bool,
    mp4: bool,
    cast: bool,
    web: bool,
    md: bool,
    export_json: bool,
    chapters: bool,
    no_full: bool,
    frames: bool,
    needs_ffmpeg: bool,
    blurb: &'static str,
}

/// Map a goal name to its format presets. `None` for an unknown goal.
fn goal_plan(goal: &str) -> Option<GoalPlan> {
    let p = GoalPlan {
        gif: false,
        mp4: false,
        cast: false,
        web: false,
        md: false,
        export_json: false,
        chapters: false,
        no_full: false,
        frames: false,
        needs_ffmpeg: false,
        blurb: "",
    };
    match goal {
        "gif" => Some(GoalPlan {
            gif: true,
            needs_ffmpeg: true,
            blurb: "a short visual demonstration",
            ..p
        }),
        "video" => Some(GoalPlan { mp4: true, needs_ffmpeg: true, blurb: "video sharing", ..p }),
        "cast" => Some(GoalPlan { cast: true, blurb: "terminal replay / asciinema interop", ..p }),
        "web" => Some(GoalPlan { web: true, blurb: "portable browser playback", ..p }),
        "docs" => Some(GoalPlan {
            md: true,
            export_json: true,
            blurb: "documentation and machine processing",
            ..p
        }),
        "chapters" => Some(GoalPlan {
            mp4: true,
            chapters: true,
            // The codec is for the chapter videos: no extra full-session
            // render (an explicit --mp4 without --chapters still exports one).
            no_full: true,
            needs_ffmpeg: true,
            blurb: "one short video per chapter",
            ..p
        }),
        "stills" => Some(GoalPlan { frames: true, blurb: "PNG stills at chapter boundaries", ..p }),
        "all" => Some(GoalPlan {
            gif: true,
            mp4: true,
            cast: true,
            web: true,
            md: true,
            export_json: true,
            needs_ffmpeg: true,
            blurb: "every artifact",
            ..p
        }),
        _ => None,
    }
}

/// The set of valid goal names, for error messages.
const GOAL_NAMES: &str = "gif, video, cast, web, docs, chapters, stills, all";

/// Apply a goal's presets onto the flags (explicit flags add on top).
fn apply_goal(flags: &mut RenderFlags, goal: &str) -> Result<()> {
    let plan = goal_plan(goal)
        .ok_or_else(|| anyhow::anyhow!("unknown goal `{goal}` (choose from: {GOAL_NAMES})"))?;
    flags.gif = flags.gif || plan.gif;
    flags.mp4 = flags.mp4 || plan.mp4;
    flags.cast = flags.cast || plan.cast;
    flags.web = flags.web || plan.web;
    flags.md = flags.md || plan.md;
    flags.export_json = flags.export_json || plan.export_json;
    flags.chapters = flags.chapters || plan.chapters;
    flags.no_full = flags.no_full || plan.no_full;
    flags.frames = flags.frames || plan.frames;
    Ok(())
}

/// `render --suggest`: print which goal fits this session and exit without
/// exporting. Gives clear guidance and names the recovery step when a
/// required dependency (ffmpeg) is missing.
fn suggest_export(id: &str, _flags: &RenderFlags) -> Result<i32> {
    let session = Session::open(id)?;
    let meta = session.read_meta()?;
    let events = session.read_events().unwrap_or_default();
    let chapters = events.iter().filter(|e| matches!(e, sdoc_core::Event::Chapter { .. })).count();
    let dur_s = meta.duration_ms.unwrap_or(0) as f64 / 1000.0;
    let has_ffmpeg = find_in_path("ffmpeg").is_some();

    // Recommend a goal from the session's own facts.
    let rec = if !meta.video {
        "cast" // journal-only: there is no video stream to render
    } else if dur_s <= 15.0 {
        "gif"
    } else if chapters > 0 {
        "chapters"
    } else {
        "video"
    };
    let plan = goal_plan(rec).expect("recommendations are valid goals");

    println!("{} export guidance for {}", "●".red(), session.id().bold());
    println!(
        "  duration {} · {} chapter(s) · {}",
        meta.duration_ms.map(fmt_duration).unwrap_or_else(|| "unknown".into()),
        chapters,
        if meta.video { "video capture" } else { "journal only (no video)" }
    );
    println!("  recommended goal: {} — {}", rec.bold(), plan.blurb);
    println!("  command:      screendoc render {id} --goal {rec} --out <dir>");
    if plan.needs_ffmpeg && !has_ffmpeg {
        println!(
            "{} {rec} needs ffmpeg, which is not installed. {hint}",
            "⚠".yellow().bold(),
            hint = install_hint("ffmpeg")
        );
        println!(
            "{}",
            "  ffmpeg-free alternative: --goal cast or --goal docs (no video required).".dimmed()
        );
    }
    println!("{} goals: {GOAL_NAMES} (explicit --gif/--mp4/… flags add on top)", "note:".dimmed());
    Ok(0)
}

/// `screendoc render <id>` — produce derived artifacts.
fn render(
    id: Option<&str>,
    mut flags: RenderFlags,
    out: &Path,
    goal: Option<&str>,
    suggest: bool,
) -> Result<i32> {
    if flags.list_exporters {
        print!("{}", sdoc_render::capabilities_table());
        return Ok(0);
    }
    let id = id.ok_or_else(|| anyhow::anyhow!("a session id is required"))?;

    // Apply the goal's format presets, then honor an explicit suggestion
    // request (print guidance, export nothing).
    if let Some(g) = goal {
        apply_goal(&mut flags, g)?;
    }
    if suggest {
        return suggest_export(id, &flags);
    }

    let session = Session::open(id)?;
    let cfg = Config::load();
    if !flags.any() {
        let meta = session.read_meta()?;
        if !meta.video {
            // Journal-only sessions can only export cast / web / md / json.
            anyhow::bail!(
                "session {id} has no video (journal mode); use `screendoc render {id} --cast` or `--web`"
            );
        }
        flags.gif = true;
        flags.mp4 = true;
        flags.cast = true;
    }
    let exporters = flags.exporters();
    let opts = flags.export_options(out)?;

    let report = sdoc_render::export(&session, &exporters, &opts, &cfg)?;
    print_export_report(&report);
    if let Some(e) = report.error() {
        return Err(e);
    }
    // Surface degenerate recordings early: a session that captured no
    // terminal output will render to a blank video.
    if flags.gif || flags.mp4 || flags.webm || flags.av1 {
        let cast_text = session.read_cast_text()?;
        let evs = sdoc_render::frame::parse_cast(&cast_text).unwrap_or_default();
        if !evs.iter().any(|e| e.ty == "o") {
            println!(
                "{}",
                "⚠ no terminal output was captured — rendered videos will show a blank terminal"
                    .yellow()
            );
        }
    }
    Ok(0)
}

/// Print artifacts and warnings of an export report.
fn print_export_report(report: &sdoc_render::ExportReport) {
    for a in &report.artifacts {
        println!("  {:<13} {}", format!("{}:", a.kind), a.path.display().to_string().yellow());
    }
    for w in &report.warnings {
        println!("{}", format!("⚠ {w}").yellow());
    }
    for f in &report.failures {
        println!("{}", format!("✗ {}: {}", f.exporter.name(), f.error).red());
    }
}

/// `screendoc insights <a> [--b <id>]` — command success/failure rates,
/// repeated failures and long-running commands, for one session or a pair.
///
/// Derived only from the recorded event log (no telemetry, no inference
/// beyond it). Runtimes are labeled estimates; command text is masked with
/// the shared secret policy (default `mask`).
///
/// Exit codes: 0 = insights computed, 2 = error.
fn insights(
    a: &str,
    b: Option<&str>,
    top: u32,
    min_repeats: u32,
    secrets: Option<&str>,
    json: bool,
    markdown: Option<&Path>,
) -> Result<i32> {
    match insights_inner(a, b, top, min_repeats, secrets, json, markdown) {
        Ok(code) => Ok(code),
        // The documented status for any error (main would map it to 1).
        Err(e) => {
            eprintln!("insights failed: {e:#}");
            Ok(2)
        }
    }
}

fn insights_inner(
    a: &str,
    b: Option<&str>,
    top: u32,
    min_repeats: u32,
    secrets: Option<&str>,
    json: bool,
    markdown: Option<&Path>,
) -> Result<i32> {
    use sdoc_core::insights::{
        CompareInsights, InsightsOptions, SessionInsights, compare_insights, session_insights,
    };
    use sdoc_core::redact::SecretPolicy;

    let policy = match secrets {
        Some(p) => SecretPolicy::parse(p).map_err(|e| anyhow::anyhow!("{e}"))?,
        None => SecretPolicy::Mask,
    };
    let opts =
        InsightsOptions { top: top as usize, min_repeats: min_repeats as usize, secrets: policy };

    // Compute the result (single or comparison).
    let (single, cmp): (Option<SessionInsights>, Option<CompareInsights>) = match b {
        None => (Some(session_insights(&Session::open(a)?, &opts)?), None),
        Some(bid) => {
            (None, Some(compare_insights(&Session::open(a)?, &Session::open(bid)?, &opts)?))
        }
    };

    // Under `warn` nothing is masked: report the counts (the JSON form
    // already carries `detections`) instead of silently leaving text in.
    let warn = (policy == SecretPolicy::Warn).then(|| {
        let det = match (&single, &cmp) {
            (Some(s), _) => &s.detections,
            (_, Some(c)) => &c.detections,
            _ => &serde_json::Value::Null,
        };
        let n: u64 =
            det.as_object().map(|o| o.values().filter_map(|v| v.as_u64()).sum()).unwrap_or(0);
        (n > 0).then(|| {
            format!("warning: {n} secret-looking string(s) were left unmasked (--secrets warn)")
        })
    });
    let warn = warn.flatten();

    // The machine-readable output.
    if json {
        let v = match (&cmp, &single) {
            (_, Some(s)) => serde_json::to_value(s.to_json())?,
            (Some(c), _) => serde_json::to_value(c.to_json())?,
            _ => unreachable!(),
        };
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }
    // The issue-report Markdown document.
    if let Some(file) = markdown {
        let mut md = match (&cmp, &single) {
            (Some(c), _) => insights_markdown_compare(c),
            (_, Some(s)) => insights_markdown_single(s),
            _ => unreachable!(),
        } + "\n";
        if let Some(w) = &warn {
            md.push_str(&format!("\n> {w}\n"));
        }
        if file == Path::new("-") {
            print!("{md}");
        } else {
            std::fs::write(file, md)?;
            println!("{} {}", "✓".green().bold(), file.display().to_string().bold());
        }
        return Ok(0);
    }

    // The human summary.
    match (&single, &cmp) {
        (Some(s), _) => print_single_insights(s),
        (None, Some(c)) => {
            print_single_insights(&c.a);
            print_single_insights(&c.b);
            println!(
                "{} outcome changes A→B: {} newly failing, {} now passing",
                "●".red(),
                c.newly_failed.len(),
                c.now_passing.len()
            );
            for x in &c.newly_failed {
                println!("  {} now fails: {x}", "✗".red());
            }
            for x in &c.now_passing {
                println!("  {} passes again: {x}", "✓".green());
            }
        }
        _ => unreachable!(),
    }
    if let Some(w) = &warn {
        eprintln!("{}", w.yellow());
    }
    Ok(0)
}

/// A command as a Markdown code span that its own content cannot break:
/// table pipes are escaped and the delimiter is a backtick run longer than
/// any inside the text (CommonMark), padded when an edge is a backtick.
pub(crate) fn md_code(text: &str) -> String {
    let escaped = text.replace('|', "\\|").replace('\n', " ");
    let mut longest = 0;
    let mut cur = 0;
    for ch in escaped.chars() {
        if ch == '`' {
            cur += 1;
            longest = longest.max(cur);
        } else {
            cur = 0;
        }
    }
    let fence = "`".repeat(longest + 1);
    if escaped.starts_with('`') || escaped.ends_with('`') {
        format!("{fence} {escaped} {fence}")
    } else {
        format!("{fence}{escaped}{fence}")
    }
}

/// One session's insight summary, human-readable.
fn print_single_insights(s: &sdoc_core::SessionInsights) {
    let rate = (s.success_rate * 100.0).round();
    println!(
        "{} {} ({} commands): {} ok, {} failed, {} unknown — success {rate}%",
        "●".red(),
        s.session.bold(),
        s.total_commands,
        s.succeeded,
        s.failed,
        s.unknown
    );
    if !s.repeated_failures.is_empty() {
        println!("  repeated failures:");
        for r in &s.repeated_failures {
            println!("    {} ×{} (last rc {})", r.command, r.failures, r.last_exit_code);
        }
    }
    if !s.longest.is_empty() {
        let parts: Vec<String> = s
            .longest
            .iter()
            .map(|l| format!("{} (~{}s)", l.command, l.estimated_ms / 1000))
            .collect();
        println!("  longest (estimated): {}", parts.join(" · "));
    }
}

/// An issue-report Markdown document for one session.
fn insights_markdown_single(s: &sdoc_core::SessionInsights) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Session insights — {}\n\n", s.session));
    out.push_str(&format!(
        "- commands: {total} (succeeded {ok}, failed {fail}, unknown {unk})\n",
        total = s.total_commands,
        ok = s.succeeded,
        fail = s.failed,
        unk = s.unknown
    ));
    out.push_str(&format!("- success rate (known outcomes): {:.1}%\n", s.success_rate * 100.0));
    if !s.repeated_failures.is_empty() {
        out.push_str("\n## Repeated failures\n\n");
        out.push_str("| command | failures | last exit |\n|---|---|---|\n");
        for r in &s.repeated_failures {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                md_code(&r.command),
                r.failures,
                r.last_exit_code
            ));
        }
    }
    if !s.longest.is_empty() {
        out.push_str("\n## Longest commands (estimated)\n\n");
        out.push_str("| command | est. ms | seq |\n|---|---|---|\n");
        for l in &s.longest {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                md_code(&l.command),
                l.estimated_ms,
                l.seq
            ));
        }
    }
    out.push_str(
        "\n_Runtimes are estimates (gap to the next command); command text is \
         masked per the secret policy._\n",
    );
    out
}

/// An issue-report Markdown document comparing two sessions.
fn insights_markdown_compare(c: &sdoc_core::CompareInsights) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Session comparison — {} vs {}\n\n", c.a.session, c.b.session));
    out.push_str(&format!("| | {} | {} |\n|---|---|---|\n", c.a.session, c.b.session));
    out.push_str(&format!(
        "| success rate | {:.1}% | {:.1}% |\n",
        c.a.success_rate * 100.0,
        c.b.success_rate * 100.0
    ));
    out.push_str(&format!("| failed commands | {} | {} |\n", c.a.failed, c.b.failed));
    if !c.newly_failed.is_empty() || !c.now_passing.is_empty() {
        out.push_str("\n## Outcome changes (A → B)\n\n");
        for x in &c.newly_failed {
            out.push_str(&format!("- newly failing: {}\n", md_code(x)));
        }
        for x in &c.now_passing {
            out.push_str(&format!("- now passing: {}\n", md_code(x)));
        }
    }
    out.push_str(
        "\n_Runtimes are estimates; command text is masked per the secret \
         policy._\n",
    );
    out
}

/// `screendoc diff <a> <b> [--output] [--ignore-volatile] [--secrets P] [--json]`.
///
/// Deterministic comparison; exit 0 identical, 1 different, 2 error.
fn diff(
    a: &str,
    b: &str,
    output: bool,
    ignore_volatile: bool,
    secrets: Option<&str>,
    json: bool,
) -> Result<i32> {
    use sdoc_core::compare::{CompareOptions, compare};
    use sdoc_core::redact::SecretPolicy;
    let run = (|| -> Result<sdoc_core::Comparison> {
        let sa = Session::open(a)?;
        let sb = Session::open(b)?;
        let opts = CompareOptions {
            compare_output: output,
            ignore_volatile,
            secrets: match secrets {
                Some(p) => SecretPolicy::parse(p).map_err(|e| anyhow::anyhow!("{e}"))?,
                None => SecretPolicy::Mask,
            },
        };
        Ok(compare(&sa, &sb, &opts)?)
    })();
    let c = match run {
        Ok(c) => c,
        Err(e) => {
            eprintln!("diff failed: {e:#}");
            return Ok(2);
        }
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&c.to_json())?);
    } else {
        println!("{} comparing {} with {}", "●".red(), c.a.bold(), c.b.bold());
        for cmd in &c.commands.only_a {
            println!("{} {}", "-".red(), cmd);
        }
        for cmd in &c.commands.only_b {
            println!("{} {}", "+".green(), cmd);
        }
        println!("  {} command(s) common", c.commands.common);
        if output {
            println!(
                "  output: {} same, {} only in A, {} only in B",
                c.output_summary.same, c.output_summary.only_a, c.output_summary.only_b
            );
            let mut shown = 0usize;
            for line in &c.output {
                if line.tag == sdoc_core::compare::DiffTag::Same {
                    continue;
                }
                if shown == 200 {
                    println!("  … more differing lines omitted");
                    break;
                }
                println!("{} {}", line.tag.marker(), line.text);
                shown += 1;
            }
        }
        for n in &c.notes {
            println!("  {}", format!("note: {n}").dimmed());
        }
        if c.redaction.total() > 0 {
            println!(
                "  {}",
                format!("{} likely secret match(es) masked in this output", c.redaction.total())
                    .yellow()
            );
        }
    }
    Ok(if c.identical() { 0 } else { 1 })
}

/// `screendoc export ...` — batch export, optionally watching.
#[allow(clippy::too_many_arguments)]
fn export_batch(
    ids: &[String],
    flags: &RenderFlags,
    all: bool,
    include_unfinished: bool,
    template: &str,
    watch: bool,
    watch_interval: &str,
    json: bool,
    out: &Path,
) -> Result<i32> {
    use crate::batch::{WatchState, session_out_dir};
    let cfg = Config::load();
    let mut flags = flags.clone();
    if !flags.any() {
        flags.gif = true;
        flags.mp4 = true;
        flags.cast = true;
    }
    let exporters = flags.exporters();
    let base_opts = flags.export_options(out)?;
    let poll = parse_duration(watch_interval)?;
    if watch && ids.is_empty() && !all {
        anyhow::bail!("--watch needs --all or explicit session ids");
    }
    if ids.is_empty() && !all {
        anyhow::bail!("give session ids, or --all");
    }
    let mut watch_state = WatchState::new();
    let mut total_failed = 0usize;
    let mut first = true;
    loop {
        let mut unresolved = Vec::new();
        let metas: Vec<Meta> = if !ids.is_empty() {
            // One bad id must not lose the others' exports.
            ids.iter()
                .filter_map(|id| match Session::open(id).and_then(|s| s.read_meta()) {
                    Ok(m) => Some(m),
                    Err(e) => {
                        unresolved.push(serde_json::json!({
                            "session": id, "error": format!("{e:#}")
                        }));
                        None
                    }
                })
                .collect()
        } else {
            Session::list()?
        };
        let mut exported = Vec::new();
        let mut failed = unresolved;
        let mut skipped = Vec::new();
        for meta in &metas {
            let state = meta.state();
            if !include_unfinished && state.needs_recovery() {
                skipped.push(serde_json::json!({"session": meta.id, "reason": state.to_string()}));
                continue;
            }
            if watch && !watch_state.should_export(meta) {
                continue;
            }
            // One session's setup failure must not lose the others.
            let setup: Result<(Session, std::path::PathBuf)> = (|| {
                let session = Session::open(&meta.id)?;
                let dir = session_out_dir(out, template, meta)?;
                Ok((session, dir))
            })();
            let (session, dir) = match setup {
                Ok(v) => v,
                Err(e) => {
                    if watch {
                        watch_state.mark_failed(&meta.id);
                    }
                    failed.push(serde_json::json!({"session": meta.id, "error": format!("{e:#}")}));
                    continue;
                }
            };
            let mut opts = base_opts.clone();
            opts.out_dir = dir.clone();
            match sdoc_render::export(&session, &exporters, &opts, &cfg) {
                Ok(report) => {
                    let artifacts: Vec<String> =
                        report.artifacts.iter().map(|a| a.path.display().to_string()).collect();
                    if let Some(e) = report.error() {
                        if watch {
                            watch_state.mark_failed(&meta.id);
                        }
                        failed.push(
                            serde_json::json!({"session": meta.id, "error": format!("{e:#}")}),
                        );
                    } else {
                        exported.push(serde_json::json!({
                            "session": meta.id,
                            "dir": dir.display().to_string(),
                            "artifacts": artifacts,
                            "warnings": report.warnings,
                        }));
                    }
                }
                Err(e) => {
                    if watch {
                        watch_state.mark_failed(&meta.id);
                    }
                    failed.push(serde_json::json!({"session": meta.id, "error": format!("{e:#}")}));
                }
            }
        }
        total_failed += failed.len();
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "batch": if first { 1 } else { 0 },
                    "exported": exported,
                    "failed": failed,
                    "skipped": skipped,
                })
            );
        } else {
            for e in &exported {
                println!(
                    "{} {} → {} ({} artifact(s))",
                    "✓".green().bold(),
                    e["session"].as_str().unwrap_or("").bold(),
                    e["dir"].as_str().unwrap_or(""),
                    e["artifacts"].as_array().map(|a| a.len()).unwrap_or(0)
                );
            }
            for f in &failed {
                println!(
                    "{} {}: {}",
                    "✗".red().bold(),
                    f["session"].as_str().unwrap_or("").bold(),
                    f["error"].as_str().unwrap_or("")
                );
            }
            for k in &skipped {
                println!(
                    "{} {}: skipped ({})",
                    "–".dimmed(),
                    k["session"].as_str().unwrap_or(""),
                    k["reason"].as_str().unwrap_or("")
                );
            }
        }
        first = false;
        if !watch {
            break;
        }
        if sdoc_core::signal::flag().load(Ordering::SeqCst) {
            break;
        }
        thread::sleep(Duration::from_millis(poll));
    }
    Ok(if total_failed == 0 { 0 } else { 1 })
}

fn play(id: &str, speed: f64, fast: bool, from: Option<f64>, to: Option<f64>) -> Result<i32> {
    let session = Session::open(id)?;
    let cast_text = session.read_cast_text()?;
    let parsed = sdoc_core::cast_read::parse_cast_text(&cast_text)
        .map_err(|e| anyhow::anyhow!("failed to parse cast: {e}"))?;
    let start = from.unwrap_or(0.0).max(0.0);
    let stop = to; // None = to the end
    let tty = !fast && std::io::IsTerminal::is_terminal(&std::io::stdout());
    let stop_flag = sdoc_core::signal::flag();
    let mut out = std::io::stdout();
    let mut last = start;
    for ev in &parsed.events {
        if stop_flag.load(Ordering::SeqCst) {
            break;
        }
        if ev.t < start {
            continue;
        }
        if let Some(end) = stop
            && ev.t > end
        {
            break;
        }
        if tty {
            let gap = (ev.t - last).max(0.0) / speed.max(1e-9);
            let mut remaining = gap;
            while remaining > 0.0 && !stop_flag.load(Ordering::SeqCst) {
                let chunk = remaining.min(0.02);
                thread::sleep(Duration::from_secs_f64(chunk));
                remaining -= chunk;
            }
            last = ev.t;
        }
        replay_event(ev, &mut out)?;
    }
    out.flush()?;
    Ok(0)
}

/// Write a single cast event to a writer. Pure enough to test without a TTY.
pub fn replay_event(ev: &sdoc_core::CastEvent, w: &mut impl std::io::Write) -> Result<()> {
    match ev.ty.as_str() {
        "o" | "i" => {
            w.write_all(ev.data.as_bytes())?;
        }
        "r" => {
            if let Some((c, r)) = sdoc_render::video::parse_resize(&ev.data) {
                write!(w, "\x1b[8;{r};{c}t")?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// `screendoc import <file>` — bring an asciinema cast in as a session.
fn import(file: &Path, title: &Option<String>, json: bool) -> Result<i32> {
    // Plain text or gzip (magic-byte detected), non-UTF-8 tolerated:
    // garbage lines are skipped by the parser, so a partially-corrupt cast
    // still imports what is readable.
    let text = sdoc_core::cast_read::read_cast_file(file)?;
    let parsed = sdoc_core::cast_read::parse_cast_text(&text)
        .map_err(|e| anyhow::anyhow!("unsupported cast file: {e}"))?;

    let size =
        sdoc_core::Size { cols: parsed.cols.unwrap_or(120), rows: parsed.rows.unwrap_or(30) };
    let last = parsed.events.iter().map(|e| e.t).fold(0.0f64, f64::max);
    let id = sdoc_core::session::new_session_id();
    let meta = sdoc_core::Meta {
        id: id.clone(),
        lifecycle: None,
        started_unix_ms: sdoc_core::session::now_unix_ms(),
        shell: None,
        cwd: None,
        mode: sdoc_core::Mode::Journal,
        video: true,
        pane_target: None,
        duration_ms: Some((last * 1000.0) as u64),
        title: title.clone(),
        group: None,
        event_schema: None,
        git: None,
    };
    let session = sdoc_core::Session::create(&meta)?;
    // Enter finalization before writing content: if any write fails, the
    // guard marks the session recovery_required instead of leaving a
    // half-written session that looks merely "recording".
    let guard = session.begin_finalize()?;

    // Rewrite the (possibly v3) cast into screendoc's v2 byte stream.
    let mut writer = sdoc_core::CastWriter::new(&session.cast_path(), size)?;
    for ev in &parsed.events {
        let at_ms = (ev.t * 1000.0) as u64;
        match ev.ty.as_str() {
            "o" => writer.output(at_ms, &ev.data)?,
            "i" => writer.input(at_ms, &ev.data)?,
            "r" => {
                if let Some((c, r)) = sdoc_render::video::parse_resize(&ev.data) {
                    writer.resize(at_ms, sdoc_core::Size { cols: c, rows: r })?;
                }
            }
            _ => {}
        }
    }
    writer.finish()?;

    // Emit structured events so the session is searchable and chapterable.
    session.append_event(&Event::SessionStart { at_ms: 0, shell: None, size })?;
    for ev in &parsed.events {
        if ev.ty == "m" {
            session.append_event(&Event::Chapter {
                at_ms: (ev.t * 1000.0) as u64,
                title: ev.data.clone(),
                source: sdoc_core::ChapterSource::Manual,
            })?;
        }
    }
    let at_ms = (last * 1000.0) as u64;
    session.append_event(&Event::SessionEnd { at_ms, reason: "imported".into() })?;
    session.seal()?;
    guard.commit()?;

    if json {
        println!("{}", serde_json::json!({ "id": id }));
    } else {
        println!(
            "{} imported {} as session {}",
            "✓".green().bold(),
            file.display().to_string().cyan(),
            id.bold()
        );
        println!("  render: {}", format!("screendoc render {id} --gif --mp4").yellow());
    }
    Ok(0)
}

/// `screendoc prune` — delete old sessions.
fn prune(
    older_than: &Option<String>,
    keep: Option<u64>,
    all: bool,
    yes: bool,
    json: bool,
) -> Result<i32> {
    let metas = Session::list()?;
    let now_ms = now_unix_ms();
    let older_ms = match older_than {
        Some(d) => parse_duration(d).context("bad --older-than; expected e.g. 30d, 7w, 24h")?,
        None => 0,
    };
    let mut doomed: Vec<Meta> = if all {
        metas
    } else {
        let mut v: Vec<Meta> = metas
            .iter()
            .filter(|m| now_ms.saturating_sub(m.started_unix_ms) > older_ms)
            .cloned()
            .collect();
        if let Some(n) = keep {
            // Never drop the newest `n`.
            v.retain(|m| !metas.iter().take(n as usize).any(|k| k.id == m.id));
        }
        v
    };
    if keep.is_none() && !all {
        // Nothing to bound by recency unless older_than given; keep is a floor.
    }
    doomed.sort_by_key(|m| m.started_unix_ms);
    if doomed.is_empty() {
        if json {
            println!("{}", serde_json::json!({ "removed": [] }));
        } else {
            println!("{} nothing to prune.", "✓".green().bold());
        }
        return Ok(0);
    }
    if !yes {
        if json {
            anyhow::bail!("prune --json is machine output; pass --yes to act without prompting");
        }
        println!("Would remove {} session(s):", doomed.len());
        for m in &doomed {
            println!("  {}", m.id.dimmed());
        }
        print!("Remove? [y/N] ");
        std::io::stdout().flush()?;
        let mut a = String::new();
        std::io::stdin().read_line(&mut a)?;
        if !a.trim().eq_ignore_ascii_case("y") {
            println!("{}", "aborted.".dimmed());
            return Ok(1);
        }
    }
    let mut removed: Vec<String> = Vec::new();
    for m in doomed {
        if Session::open(&m.id)?.remove().is_ok() {
            removed.push(m.id);
        }
    }
    if json {
        println!("{}", serde_json::json!({ "removed": removed }));
    } else {
        println!("{} removed {} session(s).", "✓".green().bold(), removed.len());
    }
    Ok(0)
}

/// `screendoc search <query>` — find commands across sessions.
fn search(query: &str, session: &Option<String>, json: bool) -> Result<i32> {
    let hits = search_hits(query, session.as_deref())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&hits)?);
        return Ok(0);
    }
    if hits.is_empty() {
        println!("{}", format!("no matches for `{query}`.").dimmed());
        return Ok(0);
    }
    for h in &hits {
        match h["kind"].as_str() {
            Some("output") => {
                println!(
                    "{} {}  {}",
                    h["session"].as_str().unwrap_or("").dimmed(),
                    "output".dimmed(),
                    h["excerpt"].as_str().unwrap_or("").cyan()
                );
            }
            _ => {
                let rc = if h["exit_code"] == 0 {
                    "✓".green().to_string()
                } else {
                    "✗".red().to_string()
                };
                println!(
                    "{} {} cmd {}ms {}",
                    h["session"].as_str().unwrap_or("").dimmed(),
                    rc,
                    h["at_ms"].as_u64().unwrap_or(0),
                    truncate(h["command"].as_str().unwrap_or(""), 60).cyan()
                );
            }
        }
    }
    Ok(0)
}

/// Find events matching `query` (case-insensitive substring) across
/// sessions, optionally restricted to one session.
///
/// Matches command events (structured) and, when a session has a raw cast,
/// the captured terminal output as well (`kind: "output"`).
pub fn search_hits(query: &str, only: Option<&str>) -> Result<Vec<serde_json::Value>> {
    let needle = query.to_ascii_lowercase();
    let metas = Session::list()?;
    let mut hits: Vec<serde_json::Value> = Vec::new();
    for m in &metas {
        if let Some(only) = only
            && only != m.id.as_str()
        {
            continue;
        }
        // A listed session whose directory was removed mid-run (or is
        // corrupt/unreadable, e.g. encrypted under a missing key) must not
        // break a global search: skip it with a note.
        let sess = match Session::open(&m.id) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{} search: skipping {}: {e}", "⚠".yellow(), m.id);
                continue;
            }
        };
        match sess.read_events() {
            Ok(events) => {
                for e in events {
                    if let Event::Command { at_ms, seq, exit_code, command } = &e
                        && command.to_ascii_lowercase().contains(&needle)
                    {
                        hits.push(serde_json::json!({
                            "kind": "command",
                            "session": m.id,
                            "at_ms": at_ms,
                            "seq": seq,
                            "exit_code": exit_code,
                            "command": command,
                        }));
                    }
                }
            }
            Err(e) => {
                // Skip the whole session: its cast is not searched either, so
                // the note is accurate (the cast stays available via play).
                eprintln!("{} search: skipping {}: {e}", "⚠".yellow(), m.id);
                continue;
            }
        }
        // Also scan the raw byte stream (journal sessions have none).
        if m.video
            && let Ok(cast) = sess.read_cast_text()
            && cast.to_ascii_lowercase().contains(&needle)
        {
            let excerpt = extract_excerpt(&cast, &needle);
            hits.push(serde_json::json!({
                "kind": "output",
                "session": m.id,
                "excerpt": excerpt,
            }));
        }
    }
    Ok(hits)
}

/// A short, printable excerpt of `hay` around the first (case-insensitive)
/// occurrence of `needle`.
fn extract_excerpt(hay: &str, needle: &str) -> String {
    let hay_low = hay.to_ascii_lowercase();
    let start = hay_low.find(needle).unwrap_or(0);
    let lo = start.saturating_sub(20);
    let hi = (start + needle.len() + 40).min(hay.len());
    // Snap to char boundaries.
    let (lo, hi) = (hay.floor_char_boundary(lo), hay.ceil_char_boundary(hi).min(hay.len()));
    format!("…{}…", &hay[lo..hi])
}

/// `screendoc redact <id>` — mask secrets out of a session in place.
///
/// Rule sources, applied in this order: built-in secret detectors
/// (`--secret`), rules-file rules (`--rules`), and finally the ad-hoc
/// PATTERN (so the user's pattern wins on overlaps).
fn redact(
    id: &str,
    pattern: &Option<String>,
    replace: &str,
    secret: bool,
    rules: &Option<PathBuf>,
    yes: bool,
    json: bool,
) -> Result<i32> {
    use sdoc_core::redact::{CompiledRule, parse_rules_file, redact_session_rules, secret_rules};

    let mut rule_list: Vec<CompiledRule> = Vec::new();
    if secret {
        rule_list.extend(secret_rules());
    }
    if let Some(f) = rules {
        let text = std::fs::read_to_string(f)
            .with_context(|| format!("failed to read rules file {}", f.display()))?;
        rule_list.extend(parse_rules_file(&text)?);
    }
    if let Some(p) = pattern {
        rule_list.push(CompiledRule {
            name: "pattern".into(),
            re: sdoc_core::redact::compile_pattern(p)
                .map_err(|e| anyhow::anyhow!("invalid pattern `{p}`: {e}"))?,
            replacement: replace.to_string(),
        });
    }
    if rule_list.is_empty() {
        anyhow::bail!("give a pattern, or --secret, or --rules FILE");
    }

    let session = Session::open(id)?;
    let desc: Vec<String> = rule_list.iter().map(|r| r.name.clone()).collect();
    if !yes {
        print!(
            "Redact session {id} with {} rule(s): {} (irreversible)? [y/N] ",
            desc.len(),
            desc.join(", ")
        );
        std::io::stdout().flush()?;
        let mut a = String::new();
        std::io::stdin().read_line(&mut a)?;
        if !a.trim().eq_ignore_ascii_case("y") {
            println!("{}", "aborted.".dimmed());
            return Ok(1);
        }
    }
    let summary = redact_session_rules(&session, &rule_list)?;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "id": id,
                "total": summary.total(),
                "cast_replacements": summary.cast_replacements,
                "event_replacements": summary.event_replacements,
                "marker_replacements": summary.marker_replacements,
                "meta_replacements": summary.meta_replacements,
                "aux_replacements": summary.aux_replacements,
                "files_inspected": summary.files_inspected,
                "by_rule": summary.by_rule,
            })
        );
    } else {
        println!(
            "{} masked {} cast, {} event, {} marker, {} metadata, {} auxiliary occurrence(s) in {} ({} file(s) inspected).",
            "✓".green().bold(),
            summary.cast_replacements,
            summary.event_replacements,
            summary.marker_replacements,
            summary.meta_replacements,
            summary.aux_replacements,
            id.bold(),
            summary.files_inspected.len()
        );
        for hit in &summary.by_rule {
            if hit.rule == "pattern" {
                continue;
            }
            println!("  {} [{}]", hit.rule.cyan(), hit.masked);
        }
    }
    Ok(0)
}

/// `screendoc rename <from> <to>` — rename a session id.
fn rename(from: &str, to: &str) -> Result<i32> {
    let session = Session::open(from)?;
    let renamed = session.rename(to)?;
    println!("{} renamed {} → {}.", "✓".green().bold(), from.cyan(), renamed.id().bold());
    Ok(0)
}

/// `screendoc config show` — the effective configuration.
fn config_show() -> Result<i32> {
    let cfg = Config::load();
    println!("{}", serde_json::to_string_pretty(&cfg)?);
    if let Some(p) = Config::path() {
        if p.exists() {
            println!("{}", format!("(file: {})", p.display()).dimmed());
        } else {
            println!("{}", "(defaults only; no config file yet)".dimmed());
        }
    }
    Ok(0)
}

/// `screendoc config get <key>` — one effective key.
fn config_get(key: &str) -> Result<i32> {
    let cfg = Config::load();
    let v = config_key_value(&cfg, key)?;
    println!("{v}");
    Ok(0)
}

/// `screendoc config set <key> <value>` — update the user config file.
fn config_set(key: &str, value: &str) -> Result<i32> {
    let cfg = Config::load();
    let mut next = cfg.clone();
    apply_config_key(&mut next, key, value)?;
    let path = Config::path()
        .ok_or_else(|| anyhow::anyhow!("cannot locate a config directory on this platform"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, toml::to_string_pretty(&next)?)?;
    println!("{} set {key} = {} ({})", "✓".green().bold(), value.bold(), path.display());
    Ok(0)
}

/// The current value of a config key, as a display string.
fn config_key_value(cfg: &Config, key: &str) -> Result<String> {
    Ok(match key {
        "fps" => cfg.fps.to_string(),
        "gif_fps" => cfg.gif_fps.to_string(),
        "speed" => cfg.speed.to_string(),
        "cols" => cfg.cols.to_string(),
        "rows" => cfg.rows.to_string(),
        "port" => cfg.port.to_string(),
        "cell_width" => cfg.cell_width.to_string(),
        "cell_height" => cfg.cell_height.to_string(),
        "idle_limit" => cfg.idle_limit.to_string(),
        "theme" => cfg.theme.clone(),
        "encrypt" => cfg.encrypt.to_string(),
        "retention_days" => cfg.retention_days.to_string(),
        other => anyhow::bail!(
            "unknown config key `{other}`; known keys: fps, gif_fps, speed, cols, rows, port, \
             cell_width, cell_height, idle_limit, encrypt, retention_days, theme"
        ),
    })
}

/// Set one config key from its string form, type-checked per key.
fn apply_config_key(cfg: &mut Config, key: &str, value: &str) -> Result<()> {
    match key {
        "fps" => cfg.fps = parse_u32(key, value)?,
        "gif_fps" => cfg.gif_fps = parse_u32(key, value)?,
        "speed" => cfg.speed = parse_f64(key, value)?,
        "cols" => cfg.cols = parse_u16(key, value)?,
        "rows" => cfg.rows = parse_u16(key, value)?,
        "port" => cfg.port = parse_u16(key, value)?,
        "cell_width" => cfg.cell_width = parse_u32(key, value)?,
        "cell_height" => cfg.cell_height = parse_u32(key, value)?,
        "idle_limit" => cfg.idle_limit = parse_f64(key, value)?,
        "encrypt" => match value {
            "true" | "1" => cfg.encrypt = true,
            "false" | "0" => cfg.encrypt = false,
            other => anyhow::bail!("config key `encrypt` needs true/false, got `{other}`"),
        },
        "retention_days" => {
            let v = parse_u32(key, value)?;
            if v > 3650 {
                anyhow::bail!("retention_days must be <= 3650 (10 years)");
            }
            cfg.retention_days = v;
        }
        "theme" => {
            let known = ["xterm", "dracula", "nord", "tokyo", "solarized"];
            if !known.contains(&value) {
                anyhow::bail!("unknown theme `{value}`; known themes: {}", known.join(", "));
            }
            cfg.theme = value.to_string();
        }
        other => anyhow::bail!(
            "unknown config key `{other}`; known keys: fps, gif_fps, speed, cols, rows, port, \
             cell_width, cell_height, idle_limit, encrypt, retention_days, theme"
        ),
    }
    Ok(())
}

fn parse_u32(key: &str, v: &str) -> Result<u32> {
    v.parse().map_err(|_| anyhow::anyhow!("config key `{key}` needs a positive integer, got `{v}`"))
}

fn parse_u16(key: &str, v: &str) -> Result<u16> {
    v.parse()
        .map_err(|_| anyhow::anyhow!("config key `{key}` needs an integer 1..65535, got `{v}`"))
}

fn parse_f64(key: &str, v: &str) -> Result<f64> {
    v.parse().map_err(|_| anyhow::anyhow!("config key `{key}` needs a number, got `{v}`"))
}

/// `screendoc serve <id>` — local web player.
fn serve(id: &str, port: Option<u16>, open: bool) -> Result<i32> {
    let session = Session::open(id)?;
    let cfg = Config::load();
    let port = port.unwrap_or(cfg.port);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let player = rt
        .block_on(sdoc_render::serve::serve(&session, port))
        .with_context(|| format!("failed to start web player on port {port}"))?;
    let url = sdoc_render::player_url(&player.addr);
    println!("{} session {} at {}\n  stop with Ctrl-C", "●".red(), session.id().bold(), url.cyan());
    if open {
        webbrowser::open(&url).ok();
    }
    let stop = sdoc_core::signal::flag();
    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(200));
    }
    println!("{}", "stopped.".dimmed());
    Ok(0)
}

/// `screendoc browse` — interactive session browser (loopback by default).
///
/// Serves the whole store with a paginated, keyboard-navigable list, a
/// detail panel and a scoped player. The server is read-only; command
/// actions (play/share/diff) are offered as copyable CLI hints, never as
/// server-side writes. Ctrl-C stops it.
fn browse(port: Option<u16>, lan: bool, open: bool) -> Result<i32> {
    let cfg = Config::load();
    let port = port.unwrap_or(cfg.port);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let opts = sdoc_render::BrowseOptions { port, lan };
    let server = rt
        .block_on(sdoc_render::browse_server(&opts))
        .with_context(|| format!("failed to start the session browser on port {port}"))?;
    let url = sdoc_render::browse_url(&server.addr);
    let lan_note = if lan {
        format!("  {}{}", " (LAN: bound to every interface — trusted network only!)".yellow(), "")
    } else {
        String::new()
    };
    println!("{} session browser at {}\n  stop with Ctrl-C{lan_note}", "●".red(), url.cyan());
    if open {
        webbrowser::open(&url).ok();
    }
    let stop = sdoc_core::signal::flag();
    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(200));
    }
    println!("{}", "stopped.".dimmed());
    Ok(0)
}

/// `screendoc stop` — rescue-finalize a tmux recording.
fn stop(session: &Option<String>) -> Result<i32> {
    let sess = Session::resolve(session.as_deref())?;
    let meta = sess.read_meta()?;
    let events = sess.read_events()?;
    if let Some(target) = &meta.pane_target
        && let Some(tmux) = find_in_path("tmux")
    {
        let _ =
            process::Command::new(&tmux).arg("pipe-pane").arg("-t").arg(target).arg("-o").status();
    }
    if !events.iter().any(|e| matches!(e, Event::SessionEnd { .. })) {
        let at_ms = now_unix_ms().saturating_sub(meta.started_unix_ms);
        sess.append_event(&Event::SessionEnd { at_ms, reason: "stopped".into() })?;
        let mut finalized = meta.clone();
        if finalized.duration_ms.is_none() {
            finalized.duration_ms = Some(at_ms);
        }
        let guard = sess.begin_finalize()?;
        sess.save_finalizing_meta(&finalized)?;
        sess.seal()?;
        guard.commit()?;
        Session::clear_active(sess.id())?;
    }
    println!("{} session {} stopped.", "✓".green().bold(), sess.id().bold());
    Ok(0)
}

/// `screendoc validate <id> [--json]`.
///
/// Checks meta, events, markers and cast against the documented schema
/// (`docs/event-schema.md`). Exit codes: 0 valid, 1 issues, 2 unreadable.
fn validate(id: &str, json: bool) -> Result<i32> {
    let issues = match Session::open(id).and_then(|s| sdoc_core::validate_session(&s)) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("validate failed: {e:#}");
            return Ok(2);
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "session": id,
                "schema_version": sdoc_core::event::EVENT_SCHEMA_VERSION,
                "valid": issues.is_empty(),
                "issues": issues.iter().map(|i| serde_json::json!({
                    "file": i.file,
                    "line": i.line,
                    "problem": i.problem,
                })).collect::<Vec<_>>(),
            })
        );
    } else if issues.is_empty() {
        println!(
            "{} session {} matches schema v{}.",
            "✓".green().bold(),
            id.bold(),
            sdoc_core::event::EVENT_SCHEMA_VERSION
        );
    } else {
        println!("{} {} issue(s) in {}:", "✗".red().bold(), issues.len(), id.bold());
        for i in &issues {
            println!("  {i}");
        }
    }
    Ok(if issues.is_empty() { 0 } else { 1 })
}

/// `screendoc inspect <id> [--rules FILE] [--pattern RE] [--apply] [--json]`.
///
/// Read-only secret preflight. Exit codes: 0 no findings, 1 findings,
/// 2 scan error (bad session, invalid regex, unreadable rules file).
#[allow(clippy::fn_params_excessive_bools)]
fn inspect(
    id: &str,
    secret: bool,
    rules_file: Option<&Path>,
    pattern: Option<&str>,
    apply: bool,
    yes: bool,
    json: bool,
) -> Result<i32> {
    use sdoc_core::inspect::inspect_session;
    use sdoc_core::redact::{CompiledRule, parse_rules_file, redact_session_rules, secret_rules};

    let scanned = (|| -> Result<(InspectReport, Vec<CompiledRule>, Session)> {
        let mut rules: Vec<CompiledRule> = Vec::new();
        if secret {
            rules.extend(secret_rules());
        }
        if let Some(f) = rules_file {
            let text = std::fs::read_to_string(f)
                .with_context(|| format!("failed to read rules file {}", f.display()))?;
            rules.extend(parse_rules_file(&text)?);
        }
        if let Some(p) = pattern {
            rules.push(CompiledRule {
                name: "pattern".into(),
                re: sdoc_core::redact::compile_pattern(p)
                    .map_err(|e| anyhow::anyhow!("invalid pattern `{p}`: {e}"))?,
                replacement: "***".into(),
            });
        }
        if rules.is_empty() {
            anyhow::bail!("nothing to scan for: drop --no-secret, or give --rules/--pattern");
        }
        let session = Session::open(id)?;
        let report = inspect_session(&session, &rules)?;
        Ok((report, rules, session))
    })();

    let (report, rules, session) = match scanned {
        Ok(v) => v,
        Err(e) => {
            // Scan errors get their own exit code (2) so scripts can tell
            // them apart from findings (1).
            eprintln!("inspect failed: {e:#}");
            return Ok(2);
        }
    };

    // Fail closed: an artifact that could not be inspected means the result
    // is not clean, whatever the findings say. The report is still printed.
    let complete = report.is_complete();
    let mut refused = false;

    let mut applied = false;
    if apply && !complete {
        refused = true;
    } else if apply && !report.findings.is_empty() {
        if !yes {
            print!("Apply redaction with {} rule(s) to {id} (irreversible)? [y/N] ", rules.len());
            std::io::stdout().flush()?;
            let mut a = String::new();
            std::io::stdin().read_line(&mut a)?;
            if !a.trim().eq_ignore_ascii_case("y") {
                println!("{}", "aborted.".dimmed());
                return Ok(1);
            }
        }
        let summary = redact_session_rules(&session, &rules)?;
        applied = true;
        // Matches in fields redaction does not rewrite remain.
        let remaining = report.findings.iter().filter(|f| !f.editable).count();
        if remaining > 0 {
            println!(
                "{} {} finding(s) are in structural data that redaction does not rewrite (see the report).",
                "⚠".yellow().bold(),
                remaining
            );
        }
        if !json {
            println!(
                "{} masked {} occurrence(s) in {}.",
                "✓".green().bold(),
                summary.total(),
                id.bold()
            );
        }
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&report.to_json(applied))?);
    } else {
        println!(
            "{} scanned {} ({} rule(s), {})",
            "●".red(),
            report.session.bold(),
            report.rules.len(),
            if report.encrypted { "encrypted" } else { "plaintext" }
        );
        for f in &report.findings {
            println!("  {}:{} {:<10} [{}] {}", f.file, f.line, f.field, f.rule, f.preview);
        }
        for a in &report.artifacts {
            if a.status != sdoc_core::inspect::ArtifactStatusKind::Inspected {
                println!("  {:<28} {:<12} {}", a.file, a.status.to_string(), a.detail);
            }
        }
        if !complete {
            println!(
                "{} inspection is incomplete: some artifacts could not be checked.",
                "⚠".yellow().bold()
            );
        }
        if report.findings.is_empty() && complete {
            println!("{} no findings.", "✓".green().bold());
        } else if !report.findings.is_empty() {
            println!("{} {} finding(s).", "✗".red().bold(), report.findings.len());
            if !applied && complete {
                let mut cmd = format!("screendoc inspect {id}");
                if !secret {
                    cmd.push_str(" --no-secret");
                }
                if let Some(f) = rules_file {
                    cmd.push_str(&format!(" --rules {}", f.display()));
                }
                if let Some(p) = pattern {
                    cmd.push_str(&format!(" --pattern '{p}'"));
                }
                cmd.push_str(" --apply --yes");
                println!("  apply with: {}", cmd.yellow());
            }
        }
        for l in &report.limitations {
            println!("  {}", format!("note: {l}").dimmed());
        }
    }
    let uneditable_left = report.findings.iter().filter(|f| !f.editable).count();
    if applied && uneditable_left == 0 {
        Ok(0)
    } else if refused || !complete {
        // Incomplete wins over findings: the scan did not cover everything.
        Ok(3)
    } else if report.findings.is_empty() {
        Ok(0)
    } else {
        Ok(1)
    }
}

/// `screendoc share <id> [--out DIR] [--secret] [--rules FILE] [--yes] [--json]`.
///
/// Safe Share preparation (roadmap SDOC-060-003): inspect, stage a separate
/// copy, redact the copy, re-inspect it, export only when clean, and write
/// a manifest. The original session is never modified; an incomplete or
/// still-dirty staged copy blocks the export (fail-closed).
///
/// Exit codes: 0 = bundle ready, 1 = redaction confirmation pending,
/// 2 = preparation or export error, 3 = post-redaction checks failed.
fn share(
    id: &str,
    out: &Path,
    secret: bool,
    rules_file: Option<&Path>,
    yes: bool,
    json: bool,
) -> Result<i32> {
    match share_inner(id, out, secret, rules_file, yes, json) {
        Ok(code) => Ok(code),
        // The documented status for any preparation or export error
        // (main would otherwise map it to 1 = confirmation pending).
        Err(e) => {
            eprintln!("share failed: {e:#}");
            Ok(2)
        }
    }
}

fn share_inner(
    id: &str,
    out: &Path,
    secret: bool,
    rules_file: Option<&Path>,
    yes: bool,
    json: bool,
) -> Result<i32> {
    use sdoc_core::inspect::inspect_session;
    use sdoc_core::redact::{CompiledRule, parse_rules_file, secret_rules};
    use sdoc_core::share::prepare_share;

    // The redaction policy: built-in detectors and/or a rules file. A share
    // never runs with no detectors: without an explicit policy the built-ins
    // are the floor (a custom-only policy stays available via --rules).
    let mut rule_list: Vec<CompiledRule> = Vec::new();
    if secret || rules_file.is_none() {
        rule_list.extend(secret_rules());
    }
    if let Some(f) = rules_file {
        let text = std::fs::read_to_string(f)
            .with_context(|| format!("failed to read rules file {}", f.display()))?;
        rule_list.extend(parse_rules_file(&text)?);
    }

    // Step 1: inspect the original (fail-closed).
    let session = Session::open(id).map_err(|e| anyhow::anyhow!("open session {id}: {e}"))?;
    let pre = match inspect_session(&session, &rule_list) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("share failed: {e:#}");
            return Ok(2);
        }
    };

    // Step 2: findings with file/field/line context and masked previews.
    let pending_flag = format!("--yes{}", if secret { " --secret" } else { "" });
    if json {
        if !pre.findings.is_empty() && !yes {
            println!(
                "{}",
                serde_json::json!({
                    "id": id,
                    "state": "confirmation-pending",
                    "pre_findings": pre.findings.len(),
                    "report": pre.to_json(false),
                    "hint": "re-run with --yes to stage, redact and verify"
                })
            );
            return Ok(1);
        }
    } else if !pre.findings.is_empty() {
        println!(
            "{} session {} has {} finding(s) under the chosen policy:",
            "●".red(),
            id.bold(),
            pre.findings.len()
        );
        for f in &pre.findings {
            println!("  {}:{} {:<10} [{}] {}", f.file, f.line, f.field, f.rule, f.preview);
        }
    }

    // Step 3: redacting the staged copy is irreversible for that copy:
    // confirm it explicitly when the policy will actually mask something.
    if !pre.findings.is_empty() && !yes {
        if !json {
            println!(
                "Re-run with {} to stage a copy, apply the policy to it and verify \
                 (the original is never touched):",
                pending_flag.bold()
            );
            println!(
                "  screendoc share {id}{}{} --yes",
                if secret { " --secret" } else { "" },
                rules_file.map(|f| format!(" --rules {}", f.display())).unwrap_or_default()
            );
        }
        return Ok(1);
    }

    // Steps 4-6: stage, redact the staged copy, re-inspect it.
    let bundle = match prepare_share(id, out, &rule_list) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("share failed: {e:#}");
            return Ok(2);
        }
    };

    // Step 7: export only after the staged copy passed the required checks.
    if !bundle.exportable() {
        eprintln!(
            "share blocked: the staged copy still carries {} finding(s) or an incomplete \
             inspection; export refused (fail-closed).",
            bundle.post_findings
        );
        return Ok(3);
    }

    let staged = Session::open_dir(&bundle.staged)?;
    let cfg = sdoc_core::Config::load();
    let exp_dir = bundle.bundle_dir.join("exports");
    let opts = sdoc_render::ExportOptions::new(&exp_dir);
    let exporters = [
        sdoc_render::Exporter::Cast,
        sdoc_render::Exporter::Markdown,
        sdoc_render::Exporter::Json,
        sdoc_render::Exporter::HtmlPlayer,
    ];
    let report = sdoc_render::export(&staged, &exporters, &opts, &cfg)?;
    if let Some(err) = report.error() {
        eprintln!("share blocked: {err:#}");
        return Ok(2);
    }

    // Step 8: the manifest: what was included, which checks ran.
    let exports: Vec<String> = report
        .artifacts
        .iter()
        .map(|a| a.path.strip_prefix(&bundle.bundle_dir).unwrap_or(&a.path).display().to_string())
        .collect();
    let manifest = bundle.manifest(&exports);
    let mpath = write_share_manifest(&bundle, &manifest)?;

    if json {
        println!(
            "{}",
            serde_json::json!({
                "id": id,
                "state": "ready",
                "bundle": bundle.bundle_dir.display().to_string(),
                "manifest": mpath.display().to_string(),
                "pre_findings": bundle.pre_findings,
                "redactions": bundle.redactions,
                "post_findings": bundle.post_findings,
                "post_complete": bundle.post_complete,
                "exports": exports,
            })
        );
    } else {
        println!("{} share bundle ready: {}", "✓".green().bold(), mpath.to_string_lossy().bold());
        println!(
            "  staged {} artifact(s), redacted {} occurrence(s); the original session was not modified.",
            bundle.included.len(),
            bundle.redactions
        );
        if let Some(warnings) = manifest["warnings"].as_array() {
            for w in warnings.iter().filter_map(|v| v.as_str()) {
                println!("  {} {w}", "⚠".yellow().bold());
            }
        }
        println!(
            "{}",
            "  share the bundle directory (owner-only); review the exports before sending."
                .dimmed()
        );
    }
    Ok(0)
}

/// `screendoc recover [id] [--dry-run] [--json]`.
///
/// Without an id: list sessions needing recovery. With an id: validate every
/// content file, back up and repair what is safely interpretable, and correct
/// the lifecycle state. Never fabricates data.
fn recover(id: Option<&str>, dry_run: bool, force: bool, json: bool) -> Result<i32> {
    let Some(id) = id else {
        let needing: Vec<Meta> =
            Session::list()?.into_iter().filter(|m| m.state().needs_recovery()).collect();
        if json {
            println!("{}", serde_json::to_string_pretty(&needing)?);
        } else if needing.is_empty() {
            println!("{}", "no sessions need recovery.".dimmed());
        } else {
            for m in &needing {
                println!("{} {} [{}]", m.id.bold(), m.title.clone().unwrap_or_default(), m.state());
            }
            println!("{}", "recover one with: screendoc recover <id>".dimmed());
        }
        return Ok(0);
    };
    let session = Session::open(id)?;
    let report = session.recover(dry_run, force)?;
    if json {
        let files: Vec<serde_json::Value> = report
            .files
            .iter()
            .map(|f| {
                serde_json::json!({
                    "file": f.file,
                    "action": f.action.to_string(),
                    "detail": f.detail,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "id": report.id,
                "dry_run": report.dry_run,
                "lifecycle_before": report.lifecycle_before.to_string(),
                "lifecycle_after": report.lifecycle_after.to_string(),
                "changed": report.changed(),
                "files": files,
                "backups": report.backups.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            })
        );
        return Ok(0);
    }
    println!(
        "{} session {} (state: {} -> {})",
        if report.changed() { "●".yellow() } else { "✓".green() },
        report.id.bold(),
        report.lifecycle_before,
        report.lifecycle_after
    );
    for f in &report.files {
        println!("  {:<14} {:<14} {}", f.file, f.action.to_string(), f.detail);
    }
    for b in &report.backups {
        println!("  backup: {}", b.display().to_string().dimmed());
    }
    if dry_run && report.changed() {
        println!("{}", "dry run: nothing was changed.".dimmed());
    }
    // A corrupt file that was left untouched is still a problem.
    let corrupt = report.files.iter().any(|f| f.action == sdoc_core::RecoveryAction::Corrupt);
    Ok(if corrupt { 1 } else { 0 })
}

/// `screendoc list`.
fn tag(
    id: &str,
    add: &[String],
    remove: &[String],
    set: Option<&str>,
    clear: bool,
    json: bool,
) -> Result<i32> {
    use sdoc_core::tags::{edit_tags, read_tags};
    let s = Session::open(id)?;
    let mut add: Vec<String> = add.to_vec();
    let mut clear = clear;
    if let Some(set) = set {
        // --set replaces: start from empty.
        clear = true;
        add.extend(set.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_string));
    }
    let tags = if add.is_empty() && remove.is_empty() && !clear {
        read_tags(&s)? // no operation: just show them
    } else {
        edit_tags(&s, &add, remove, clear)?
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&tags)?);
    } else if tags.is_empty() {
        println!("{}", format!("{id}: no tags").dimmed());
    } else {
        println!("{id}: {}", tags.join(" "));
    }
    Ok(0)
}

/// Parse `YYYY-MM-DD` (UTC, whole day) or Unix milliseconds; the flag
/// says whether it was a plain date.
fn parse_when(s: &str) -> Result<(u64, bool)> {
    let s = s.trim();
    if let Ok(ms) = s.parse::<u64>() {
        return Ok((ms, false));
    }
    let bad = || anyhow::anyhow!("invalid time `{s}` (expected YYYY-MM-DD or Unix milliseconds)");
    let mut it = s.split('-');
    let (y, m, d) =
        (it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?);
    if it.next().is_some() {
        return Err(bad());
    }
    let (y, m, d): (i64, u32, u32) = (
        y.parse().map_err(|_| bad())?,
        m.parse().map_err(|_| bad())?,
        d.parse().map_err(|_| bad())?,
    );
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let max_day = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return Err(bad()),
    };
    if !(1..=max_day).contains(&d) {
        return Err(bad());
    }
    let days = days_from_civil(y, m, d);
    if days < 0 {
        return Err(bad());
    }
    Ok((days as u64 * 86_400_000, true))
}

/// Days since the Unix epoch for a civil date (Howard Hinnant's
/// algorithm: the inverse of [`civil_from_days`]).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Write a bundle's manifest (owner-only) and return its path.
fn write_share_manifest(
    bundle: &sdoc_core::share::ShareBundle,
    manifest: &serde_json::Value,
) -> Result<std::path::PathBuf> {
    let mpath = bundle.bundle_dir.join("share-manifest.json");
    let text = serde_json::to_string_pretty(manifest)?;
    std::fs::write(&mpath, &text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mpath, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(mpath)
}

fn report(
    id: &str,
    b: Option<&str>,
    out: Option<&Path>,
    notes: Option<&Path>,
    json: bool,
    share: Option<&Path>,
    secrets: Option<&str>,
) -> Result<i32> {
    match report_inner(id, b, out, notes, json, share, secrets) {
        Ok(code) => Ok(code),
        // The documented status for any error (main would map it to 1).
        Err(e) => {
            eprintln!("report failed: {e:#}");
            Ok(2)
        }
    }
}

fn report_inner(
    id: &str,
    b: Option<&str>,
    out: Option<&Path>,
    notes: Option<&Path>,
    json: bool,
    share: Option<&Path>,
    secrets: Option<&str>,
) -> Result<i32> {
    use sdoc_core::redact::SecretPolicy;
    let policy = match secrets {
        Some(p) => SecretPolicy::parse(p)?,
        None => SecretPolicy::Mask,
    };
    let notes = match notes {
        Some(f) => Some(
            std::fs::read_to_string(f)
                .with_context(|| format!("failed to read notes file {}", f.display()))?,
        ),
        None => None,
    };
    let a = Session::open(id)?;
    let bb = b.map(Session::open).transpose()?;
    let rep = crate::report::build_report(
        &a,
        bb.as_ref(),
        &crate::report::ReportOptions { secrets: policy, notes: notes.clone(), sanitized: false },
    )?;
    let body = if json { serde_json::to_string_pretty(&rep.json)? } else { rep.markdown.clone() };
    match out {
        Some(p) if p != Path::new("-") => {
            std::fs::write(p, &body).with_context(|| format!("failed to write {}", p.display()))?
        }
        _ => print!("{body}"),
    }
    if let Some(dir) = share {
        // Publishing goes through Safe Share: stage, redact, re-inspect.
        // The shared report is rebuilt without the private context Safe
        // Share strips, so the bundle cannot restore it.
        let shared = crate::report::build_report(
            &a,
            bb.as_ref(),
            &crate::report::ReportOptions {
                // Safe Share mandates masking, applied before serialization:
                // masking the encoded JSON text can miss a value that the
                // encoding itself splits (a newline becomes `\n`).
                secrets: sdoc_core::redact::SecretPolicy::Mask,
                notes,
                sanitized: true,
            },
        )?;
        let body = if json { serde_json::to_string_pretty(&shared.json)? } else { shared.markdown };
        let bundle = sdoc_core::share::prepare_share(id, dir, &sdoc_core::redact::secret_rules())?;
        if !bundle.exportable() {
            eprintln!(
                "report blocked: the staged copy still carries {} finding(s) or an incomplete \
                 inspection; not published",
                bundle.post_findings
            );
            return Ok(3);
        }
        let exp = bundle.bundle_dir.join("exports");
        std::fs::create_dir_all(&exp)?;
        let name = if json { "report.json" } else { "report.md" };
        // The bundle's inspection covered the staged session, not this
        // generated file. It was built with the mandatory masking policy
        // *before* serialization (masking the encoded JSON text could both
        // miss a secret and corrupt the syntax), so verify the result
        // parses rather than re-masking it.
        if json {
            serde_json::from_str::<serde_json::Value>(&body)
                .context("the shared report is not valid JSON")?;
        }
        std::fs::write(exp.join(name), &body)?;
        let exports = vec![format!("exports/{name}")];
        let manifest = bundle.manifest(&exports);
        let mpath = write_share_manifest(&bundle, &manifest)?;
        // With --json, stdout is exactly one JSON document.
        let msg = format!(
            "{} report published via Safe Share: {}",
            "✓".green().bold(),
            mpath.display().to_string().bold()
        );
        if json {
            eprintln!("{msg}");
        } else {
            println!("{msg}");
        }
    }
    Ok(0)
}

fn view(action: &ViewAction) -> Result<i32> {
    use sdoc_core::views::{View, delete_view, list_views, load_view, save_view};
    match action {
        ViewAction::Save { name, q, tags, status, mode, encrypted, sort, from, to } => {
            let from = from.as_deref().map(parse_when).transpose()?;
            let to = to
                .as_deref()
                .map(parse_when)
                .transpose()?
                // A plain date for --to includes that whole day.
                .map(|(ms, date)| if date { ms + 86_400_000 - 1 } else { ms });
            let v = save_view(View {
                name: name.clone(),
                q: q.clone(),
                tags: tags.clone(),
                status: status.as_deref().map(sdoc_core::browse::parse_lifecycle).transpose()?,
                mode: mode.as_deref().map(sdoc_core::browse::parse_mode).transpose()?,
                encrypted: *encrypted,
                oldest_first: match sort.as_deref() {
                    None | Some("newest") => false,
                    Some("oldest") => true,
                    Some(other) => anyhow::bail!("invalid --sort `{other}` (newest or oldest)"),
                },
                from_unix_ms: from.map(|(ms, _)| ms),
                to_unix_ms: to,
                created_unix_ms: 0,
                updated_unix_ms: 0,
            })?;
            println!("{} saved view {}", "✓".green().bold(), v.name.bold());
        }
        ViewAction::List { json } => {
            let listed = list_views()?;
            // A damaged view is reported, never silently absent.
            for p in &listed.problems {
                eprintln!("{}", format!("warning: unreadable view {p}").yellow());
            }
            if *json {
                println!("{}", serde_json::to_string_pretty(&listed)?);
            } else if listed.views.is_empty() {
                println!("{}", "no saved views.".dimmed());
            } else {
                for v in &listed.views {
                    println!("{}  {}", v.name.bold(), describe_view(v).dimmed());
                }
            }
        }
        ViewAction::Show { name, json } => {
            let v = load_view(name)?.ok_or_else(|| anyhow::anyhow!("no saved view `{name}`"))?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("{}  {}", v.name.bold(), describe_view(&v));
            }
        }
        ViewAction::Delete { name } => {
            if delete_view(name)? {
                println!("{} deleted view {}", "✓".green().bold(), name.bold());
            } else {
                println!("{}", format!("no saved view `{name}`").dimmed());
            }
        }
    }
    Ok(0)
}

fn describe_view(v: &sdoc_core::views::View) -> String {
    let mut parts = Vec::new();
    if let Some(q) = &v.q {
        parts.push(format!("q={q:?}"));
    }
    if !v.tags.is_empty() {
        parts.push(format!("tags={}", v.tags.join(",")));
    }
    if let Some(st) = &v.status {
        parts.push(format!("status={st}"));
    }
    if let Some(m) = &v.mode {
        parts.push(format!("mode={m:?}").to_lowercase());
    }
    if let Some(e) = v.encrypted {
        parts.push(format!("encrypted={e}"));
    }
    if v.oldest_first {
        parts.push("sort=oldest".into());
    }
    if let Some(f) = v.from_unix_ms {
        parts.push(format!("from={}", fmt_started(f)));
    }
    if let Some(t) = v.to_unix_ms {
        parts.push(format!("to={}", fmt_started(t)));
    }
    if parts.is_empty() { "(all sessions)".into() } else { parts.join(" ") }
}

fn list(json: bool, csv: bool, tag: Option<&str>) -> Result<i32> {
    let mut metas = Session::list()?;
    if let Some(tag) = tag {
        let want = sdoc_core::tags::normalize_tag(tag)?;
        let mut kept = Vec::new();
        for m in metas {
            let dir = sdoc_core::session::sessions_dir().join(&m.id);
            match sdoc_core::tags::read_tags_in(&dir) {
                Ok(t) => {
                    if t.contains(&want) {
                        kept.push(m);
                    }
                }
                Err(e) => {
                    // A damaged tag file must not silently hide a session.
                    eprintln!("{}", format!("warning: {}: {e}", m.id).yellow());
                    kept.push(m);
                }
            }
        }
        metas = kept;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&metas)?);
        return Ok(0);
    }
    if metas.is_empty() {
        if csv {
            println!("id,started_unix_ms,duration_ms,commands,mode,title,encrypted,state");
        } else {
            println!("{}", "no sessions recorded yet.".dimmed());
        }
        return Ok(0);
    }
    if csv {
        println!("id,started_unix_ms,duration_ms,commands,mode,title,encrypted,state");
        for m in &metas {
            let cmds = command_count(m);
            let enc = encrypted_mark(m);
            let title = m.title.clone().unwrap_or_default().replace(',', " ");
            println!(
                "{},{},{},{},{},{},{},{}",
                m.id,
                m.started_unix_ms,
                m.duration_ms.unwrap_or(0),
                cmds,
                mode_str(m.mode),
                title,
                enc,
                m.state()
            );
        }
        return Ok(0);
    }
    let header = format!(
        "{:<24} {:>8} {:>8} {:>6} {:<8} {}",
        "ID", "STARTED", "DURATION", "CMDS", "MODE", "TITLE"
    );
    println!("{}", header.bold());
    for m in &metas {
        let cmds = command_count(m);
        let dur = m.duration_ms.map(fmt_duration).unwrap_or_else(|| "…".into());
        let title = m.title.clone().unwrap_or_default();
        let state = m.state();
        let flag = if state == sdoc_core::Lifecycle::Finalized {
            String::new()
        } else {
            format!(" [{}]", state)
        };
        let id = format!("{}{}{}", truncate(&m.id, 24), encrypted_mark(m), flag);
        let line = format!(
            "{:<24} {:>8} {:>8} {:>6} {:<8} {}",
            id,
            fmt_started(m.started_unix_ms),
            dur,
            cmds,
            mode_str(m.mode),
            truncate(&title, 36)
        );
        println!("{line}");
    }
    Ok(0)
}

/// A `*` marker for encrypted sessions (sidecar check, no key needed).
fn encrypted_mark(m: &Meta) -> &'static str {
    if Session::open(&m.id).ok().map(|s| s.is_encrypted()).unwrap_or(false) { "*" } else { " " }
}

/// Apply the configured automatic retention (config `retention_days`),
/// after each recording finalizes. Silent; prints one line per removal.
fn apply_retention(cfg: &Config) {
    if cfg.retention_days == 0 {
        return;
    }
    let older_ms = u64::from(cfg.retention_days).saturating_mul(86_400_000);
    let metas = match Session::list() {
        Ok(metas) => metas,
        Err(_) => return,
    };
    let now_ms = now_unix_ms();
    for m in &metas {
        if now_ms.saturating_sub(m.started_unix_ms) > older_ms
            && Session::open(&m.id).ok().as_ref().is_some_and(|s| s.remove().is_ok())
        {
            println!(
                "{} retained: removed session {} (older than {}d).",
                "ℹ".yellow(),
                m.id.dimmed(),
                cfg.retention_days
            );
        }
    }
}

/// Count command events in a session (best effort).
fn command_count(meta: &Meta) -> String {
    match Session::open(&meta.id) {
        Ok(s) => s
            .read_events()
            .map(|e| e.iter().filter(|e| matches!(e, Event::Command { .. })).count())
            .unwrap_or_default()
            .to_string(),
        Err(_) => "-".into(),
    }
}

/// `screendoc status`.
fn status(json: bool) -> Result<i32> {
    let id = match Session::active_id() {
        Some(id) => id,
        None => {
            if json {
                println!("{}", serde_json::json!({ "active": null }));
            } else {
                println!("{}", "no active session.".dimmed());
            }
            return Ok(0);
        }
    };
    let sess = Session::open(&id)?;
    let meta = sess.read_meta()?;
    if json {
        let mut v = serde_json::to_value(&meta)?;
        if let Some(obj) = v.as_object_mut() {
            obj.insert("active".into(), serde_json::json!(true));
        }
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{} {} — {} mode, {} video, {}",
            "active".green().bold(),
            id.bold(),
            mode_str(meta.mode),
            if meta.video { "with" } else { "without" },
            meta.title.clone().unwrap_or_else(|| "(untitled)".to_string())
        );
        println!("  state:   {}", meta.state());
        if let Some(git) = &meta.git {
            println!("  git:     {}", git.summary());
        }
    }
    Ok(0)
}

/// `screendoc rm <id>`.
fn remove(id: &str, yes: bool) -> Result<i32> {
    let sess = Session::open(id)?;
    if !yes {
        print!("Remove session {id}? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !answer.trim().eq_ignore_ascii_case("y") {
            println!("{}", "aborted.".dimmed());
            return Ok(1);
        }
    }
    Session::clear_active(id)?;
    sess.remove()?;
    println!("{} session {} removed.", "✓".green().bold(), id.bold());
    Ok(0)
}

/// `screendoc doctor`.
fn doctor(json: bool) -> Result<i32> {
    let ffmpeg = find_in_path("ffmpeg").is_some();
    let tmux = find_in_path("tmux").is_some();
    let shell = find_in_path("bash").is_some();
    let cfg_path = sdoc_core::Config::path();
    let data = sdoc_core::session::data_root();
    let metas = Session::list()?;
    let sessions = metas.len();
    let needing: Vec<String> = metas
        .iter()
        .filter(|m| m.state().needs_recovery())
        .map(|m| format!("{} ({})", m.id, m.state()))
        .collect();
    let storage = sdoc_core::session::audit_storage();
    // A store that cannot be read is not a pass; audit_storage returns no
    // findings both for "clean" and "inaccessible", so check separately.
    let store_readable =
        std::fs::read_dir(sdoc_core::session::data_root()).map(|_| true).unwrap_or(false);
    let lock_selftest = sdoc_core::session::lock_selftest();
    let foreign_locks = sdoc_core::session::foreign_lock_holders();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "ffmpeg": ffmpeg,
                "tmux": tmux,
                "shell": shell,
                "config_path": cfg_path.map(|p| p.to_string_lossy().to_string()),
                "data_root": data.to_string_lossy(),
                "sessions": sessions,
                "sessions_needing_recovery": needing,
                "storage_issues": storage
                    .iter()
                    .map(|f| serde_json::json!({
                        "path": f.path.to_string_lossy(),
                        "problem": f.problem,
                        "fix": f.fix,
                    }))
                    .collect::<Vec<_>>(),
                "session_lock": {
                    "selftest_ok": lock_selftest.is_ok(),
                    "selftest_error": lock_selftest.as_ref().err().map(|e| e.to_string()),
                    "foreign_lock_holders": foreign_locks,
                }
            })
        );
        return Ok(0);
    }
    print_check("ffmpeg (video renders)", ffmpeg);
    print_check("tmux (optional, for `record --tmux`)", tmux);
    print_check("bash (shell the wrapper records)", shell);
    println!(
        "  config:  {}",
        cfg_path.map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "-".into())
    );
    println!("  data:    {}", data.to_string_lossy());
    println!("  sessions: {sessions}");
    if needing.is_empty() {
        print_check("session states", true);
    } else {
        print_check("session states", false);
        for n in &needing {
            println!("  {n}: run `screendoc recover <id>` after reviewing it");
        }
    }
    if !store_readable {
        print_check("storage permissions", false);
        println!(
            "  {}: the session store cannot be inspected (permissions?)",
            sdoc_core::session::data_root().display()
        );
    } else if storage.is_empty() {
        print_check("storage permissions", true);
    } else {
        print_check("storage permissions", false);
        for finding in &storage {
            println!("  {finding}");
        }
    }

    // Session locks: can the filesystem even hold one, and is an older
    // screendoc version holding a foreign one right now?
    match &lock_selftest {
        Ok(()) => print_check("advisory session locking", true),
        Err(e) => {
            print_check("advisory session locking", false);
            println!("  {e}");
            println!(
                "  hint:    concurrent writers may not be serialized on this filesystem \
                 (network/remote?); keep the store on local disk, or accept the risk."
            );
        }
    }
    if foreign_locks.is_empty() {
        print_check("session locks", true);
    } else {
        print_check("session locks", false);
        // Counts, not ids: a lock file's id adds nothing to the advice
        // (stop older processes), and `--json` carries the per-session
        // detail for scripts.
        let live = foreign_locks.iter().filter(|f| f.may_be_active).count();
        let aged = foreign_locks.len() - live;
        if live > 0 {
            println!(
                "  {live} lock file(s) may belong to a live older screendoc (v0.5.2 or \
                 earlier): wait for it to finish — this build refuses to take those locks"
            );
        }
        if aged > 0 {
            println!(
                "  {aged} older lock file(s) are over five minutes old: crash leftovers or \
                 idle writers; the next operation reclaims them, so stop older screendoc \
                 processes before switching versions"
            );
        }
    }

    // Platform-specific remediation, because the same miss means different
    // things on each OS.
    if !ffmpeg {
        println!(
            "  hint:    video rendering needs ffmpeg; install it ({}).",
            install_hint("ffmpeg")
        );
    }
    if !shell {
        println!(
            "  hint:    the recording wrapper launches `bash`; install it via {}.",
            install_hint("git")
        );
    }
    if !tmux && cfg!(windows) {
        println!(
            "  hint:    tmux is not on Windows; use `record` (wrapper) or run screendoc inside WSL for tmux mode."
        );
    }
    Ok(0)
}

/// A short, OS-aware "how to install X" string for doctor hints.
fn install_hint(tool: &str) -> &'static str {
    // Termux (Android) advertises itself via $PREFIX.
    let termux = std::env::var("PREFIX").ok().map(|p| p.contains("com.termux")).unwrap_or(false);
    if termux {
        match tool {
            "ffmpeg" => "pkg install ffmpeg",
            "git" => "pkg install bash",
            _ => "pkg install …",
        }
    } else if cfg!(windows) {
        match tool {
            "ffmpeg" => "winget install Gyan.FFmpeg",
            "git" => "winget install Git.Git",
            _ => "winget",
        }
    } else if cfg!(target_os = "macos") {
        "brew install …"
    } else {
        "apt-get/brew/dnf/pacman install …"
    }
}

fn print_check(label: &str, ok: bool) {
    if ok {
        println!("  {} {}", "✓".green(), label);
    } else {
        println!("  {} {}", "✗".red(), label);
    }
}

/// `screendoc completions <shell>`.
fn completions(shell: clap_complete::Shell) -> Result<i32> {
    let mut buf = Vec::new();
    let mut cmd = Cli::command();
    clap_complete::generate(shell, &mut cmd, "screendoc", &mut buf);
    let mut out = std::io::stdout();
    out.write_all(&buf)?;
    Ok(0)
}

// ---- small helpers ---------------------------------------------------------

/// Truncate a string to `n` characters (for table columns).
fn truncate(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n { format!("{t}…") } else { t }
}

/// A session mode as a short label.
fn mode_str(m: Mode) -> &'static str {
    match m {
        Mode::Wrapper => "wrapper",
        Mode::Tmux => "tmux",
        Mode::Journal => "journal",
    }
}

/// Format a Unix-millis timestamp as a short local date-time.
pub(crate) fn fmt_started(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}Z")
}

/// Convert a day count since the Unix epoch to a (year, month, day) triple.
///
/// Based on Howard Hinnant's `civil_from_days` algorithm (see the
/// `days_from_civil`/`civil_from_days` pair in his reference C++ `date.h`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::{civil_from_days, extract_excerpt, fmt_started, md_code, parse_when, replay_event};

    #[test]
    fn markdown_code_spans_cannot_be_broken_by_their_content() {
        assert_eq!(md_code("ls -la"), "`ls -la`");
        // A table delimiter is escaped even inside the span.
        assert_eq!(md_code("a | b"), "`a \\| b`");
        // The fence is always longer than any backtick run inside.
        assert_eq!(md_code("x `y` z"), "``x `y` z``");
        // An edge backtick needs the padded form.
        assert_eq!(md_code("`edge`"), "`` `edge` ``");
        // A newline would end the table row.
        assert_eq!(md_code("two\nlines"), "`two lines`");
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 1970-03-01: January (31) + February (28)
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        // 2000-02-29 (leap day): 30 years incl. 7 leap days + 31 + 28
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        // 1900-02-28 (century non-leap)
        assert_eq!(civil_from_days(-25_509), (1900, 2, 28));
        // Century-leap boundaries (verified against Python's calendar).
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
        assert_eq!(civil_from_days(47_540), (2100, 2, 28));
        assert_eq!(civil_from_days(47_541), (2100, 3, 1));
        assert_eq!(civil_from_days(-135_080), (1600, 3, 1));
    }

    #[test]
    fn civil_dates_invert_and_times_parse() {
        use super::days_from_civil;
        for days in [0i64, 59, 11_016, 47_540, -135_080] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
        assert_eq!(parse_when("86400000").unwrap(), (86_400_000, false));
        let (ms, date) = parse_when("1970-01-02").unwrap();
        assert!(date && ms == 86_400_000);
        assert!(parse_when("not-a-date").is_err());
        assert!(parse_when("1970-13-01").is_err());
    }

    #[test]
    fn started_format() {
        assert_eq!(fmt_started(0), "1970-01-01 00:00:00Z");
        assert_eq!(fmt_started(86_400_000 + 3_600_000), "1970-01-02 01:00:00Z");
        // No overflow-panic for recent timestamps in debug builds either.
        let _ = fmt_started(1_794_034_359_667);
    }

    #[test]
    fn replay_event_writes_payloads() {
        use sdoc_core::CastEvent;
        let mut buf = Vec::new();
        replay_event(&CastEvent { t: 0.0, ty: "o".into(), data: "hello".into() }, &mut buf)
            .unwrap();
        replay_event(&CastEvent { t: 1.0, ty: "r".into(), data: "120x40".into() }, &mut buf)
            .unwrap();
        // Markers are not terminal bytes.
        replay_event(&CastEvent { t: 2.0, ty: "m".into(), data: "x".into() }, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.starts_with("hello"));
        assert!(s.contains("\x1b[8;40;120t"));
        assert!(!s.contains("x\r"));
    }

    #[test]
    fn replay_event_ignores_bad_resize() {
        use sdoc_core::CastEvent;
        let mut buf = Vec::new();
        replay_event(&CastEvent { t: 0.0, ty: "r".into(), data: "nonsense".into() }, &mut buf)
            .unwrap();
        assert!(buf.is_empty(), "unparseable resize must not emit bytes");
    }

    #[test]
    fn excerpt_handles_boundaries_and_utf8() {
        // Match at the very start (no left context).
        assert_eq!(extract_excerpt("needle here", "needle"), "…needle here…");
        // CJK characters at the window edges must not split a char.
        let hay = "日本語日本語日本語needle日本語日本語";
        let ex = extract_excerpt(hay, "needle");
        assert!(ex.contains("needle"));
        std::str::from_utf8(ex.as_bytes()).expect("valid utf-8");
        // Empty needle falls back to a context window from 0.
        assert!(!extract_excerpt("abc", "").is_empty());
    }

    // --- guided export (roadmap SDOC-060-002) ---

    #[test]
    fn goal_plans_select_sane_exporters() {
        use super::{GOAL_NAMES, goal_plan};
        // Every advertised goal must actually resolve.
        for g in GOAL_NAMES.split(", ").map(str::trim) {
            assert!(goal_plan(g).is_some(), "goal `{g}` must be valid");
        }
        let gif = goal_plan("gif").unwrap();
        assert!(gif.gif && gif.needs_ffmpeg && !gif.cast);
        let cast = goal_plan("cast").unwrap();
        assert!(cast.cast && !cast.needs_ffmpeg, "cast must not need ffmpeg");
        let docs = goal_plan("docs").unwrap();
        assert!(docs.md && docs.export_json && !docs.needs_ffmpeg);
        let stills = goal_plan("stills").unwrap();
        assert!(
            stills.frames && !stills.mp4 && !stills.chapters && !stills.needs_ffmpeg,
            "stills are PNG frames only: no video encoding (and so no ffmpeg)"
        );
        // Unknown goals are refused, not guessed.
        assert!(goal_plan("banana").is_none());
    }

    #[test]
    fn apply_goal_adds_on_top_of_explicit_flags() {
        use super::apply_goal;
        use crate::cli::ExportArgs;
        // Start from an all-off flag set, add a goal, and confirm it selects
        // the right exporters.
        let mut flags = super::RenderFlags::from_export(&ExportArgs::default(), false);
        apply_goal(&mut flags, "gif").unwrap();
        assert!(flags.gif, "the gif goal must enable the gif exporter");
        // A second goal adds on top rather than replacing.
        apply_goal(&mut flags, "docs").unwrap();
        assert!(flags.gif && flags.md, "goals must be additive");
        // An explicit flag survives a goal that does not set it.
        flags.cast = true;
        apply_goal(&mut flags, "web").unwrap();
        assert!(flags.cast && flags.web, "explicit flags must survive a goal");
    }

    #[test]
    fn apply_goal_rejects_unknown_goals() {
        use super::apply_goal;
        use crate::cli::ExportArgs;
        let mut flags = super::RenderFlags::from_export(&ExportArgs::default(), false);
        let err = apply_goal(&mut flags, "nope").unwrap_err();
        assert!(err.to_string().contains("unknown goal"), "{err}");
    }
}
