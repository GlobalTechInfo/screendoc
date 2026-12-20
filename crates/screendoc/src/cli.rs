use std::path::PathBuf;

use clap::{Parser, Subcommand};
use clap_complete::Shell;

/// screendoc — record your terminal and publish it.
/// Exporter selection, shared by `render` and `export`.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct ExportArgs {
    /// Produce a GIF.
    #[arg(long)]
    pub gif: bool,
    /// Produce an MP4.
    #[arg(long)]
    pub mp4: bool,
    /// Produce a WebM (VP9).
    #[arg(long)]
    pub webm: bool,
    /// Produce an AV1 MP4.
    #[arg(long)]
    pub av1: bool,
    /// Export an asciinema cast copy.
    #[arg(long)]
    pub cast: bool,
    /// Produce a self-contained shareable web player (.html).
    #[arg(long)]
    pub web: bool,
    /// Render one short video per chapter.
    #[arg(long)]
    pub chapters: bool,
    /// With `--chapters`, skip the full-session video.
    #[arg(long)]
    pub no_full: bool,
    /// Emit a PNG still at each chapter boundary and the final frame.
    #[arg(long)]
    pub frames: bool,
    /// Export a Markdown documentation guide (+ manifest).
    #[arg(long)]
    pub md: bool,
    /// With `--md`: sections to include, comma-separated
    /// (`summary,commands,output,links,stills`; default all).
    #[arg(long, value_name = "LIST")]
    pub md_sections: Option<String>,
    /// With `--md`: likely-secret handling (`mask` (default), `warn`,
    /// `allow`).
    #[arg(long, value_name = "POLICY")]
    pub md_secrets: Option<String>,
    /// Export structured JSON (metadata, events, cast).
    #[arg(long)]
    pub export_json: bool,
    /// Override the video frame rate.
    #[arg(long)]
    pub fps: Option<u32>,
    /// Override the GIF frame rate.
    #[arg(long)]
    pub gif_fps: Option<u32>,
    /// Playback speed multiplier (1.0 = real time, 2.0 = 2× faster).
    #[arg(long)]
    pub speed: Option<f64>,
    /// Idle-time limit in seconds (0 disables compression).
    #[arg(long)]
    pub idle_limit: Option<f64>,
}

/// Top-level command line.
#[derive(Debug, Parser)]
#[command(
    name = "screendoc",
    version,
    about = "Record your terminal and publish it as GIF, MP4, asciinema cast, and web player",
    long_about = None
)]
pub struct Cli {
    /// The subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Record a command (wrapper) or a tmux pane.
    Record {
        /// Record a tmux pane instead of running a command.
        ///
        /// Optional target (`screendoc record --tmux main:0`); when omitted,
        /// the current pane is used (must run inside tmux).
        #[arg(long, num_args(0..=1), value_name = "TARGET")]
        tmux: Option<Option<String>>,

        /// Record every pane of a tmux session as linked sessions.
        #[arg(long, value_name = "SESSION")]
        tmux_group: Option<String>,

        /// Terminal size as `COLSXROWS` (wrapper mode).
        #[arg(long, default_value = "120x30")]
        size: String,

        /// Working directory for the recorded command.
        #[arg(long)]
        cwd: Option<PathBuf>,

        /// Encrypt this session's files at rest (AES-256-GCM, key at
        /// `~/.screendoc/key`). The `encrypt` config key also enables
        /// this by default.
        #[arg(long)]
        encrypt: bool,

        /// The command to record.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Start an ambient recording of your running shell.
    On {
        /// Shell to generate hooks for (default: detected from `$SHELL`).
        #[arg(long)]
        shell: Option<String>,

        /// Encrypt this session's files at rest (AES-256-GCM).
        #[arg(long)]
        encrypt: bool,
    },

    /// Stop the ambient recording and finalize the session.
    Off {
        /// Session id (default: active session).
        #[arg(long)]
        session: Option<String>,
    },

    /// Print the hook snippet for a running shell (`eval` it).
    HookScript {
        /// Target shell: bash, zsh, or fish.
        shell: String,
    },

    /// Append a structured marker (used by shell hooks; not for humans).
    #[command(hide = true)]
    HookAppend {
        /// Marker kind: `cmd`, `cmd-start`, `cmd-end`, or `chapter`.
        kind: String,
        /// Command sequence number.
        #[arg(long)]
        seq: Option<u64>,
        /// Exit status.
        #[arg(long)]
        rc: Option<i32>,
        /// Command text (or chapter title).
        #[arg(long)]
        text: Option<String>,
        /// Session id (default: `$SCREENDOC_SESSION` or the active session).
        #[arg(long)]
        session: Option<String>,
    },

    /// Add a manual chapter marker to the active session.
    Chapter {
        /// The chapter title.
        title: String,
        /// Session id (default: active session).
        #[arg(long)]
        session: Option<String>,
    },

    /// Show analytics for a session (commands, failures, idle, activity).
    ///
    /// Computed locally from the stored files; nothing leaves the machine.
    Stats {
        /// The session id.
        id: String,
        /// Print the documented JSON object.
        #[arg(long)]
        json: bool,
        /// Activity interval (e.g. `10s`, `1m`); default 10s.
        #[arg(long, value_name = "DURATION")]
        interval: Option<String>,
        /// Output gap above which time counts as idle (default `2s`).
        #[arg(long, value_name = "DURATION")]
        idle_threshold: Option<String>,
    },

    /// Add a named bookmark / annotation at a time in a session.
    ///
    /// Allowed during recording and after finalization (the annotation is
    /// appended, never edited in place).
    Bookmark {
        /// The annotation text.
        title: String,
        /// Session id (default: active session).
        #[arg(long)]
        session: Option<String>,
        /// Time in the session (`1:23` or a duration like `90s`); default now.
        #[arg(long, value_name = "TIME")]
        at: Option<String>,
    },

    /// Render derived artifacts (GIF / MP4 / WebM / AV1 / cast / stills / web).
    Render {
        /// The session id (not needed with --list-exporters).
        id: Option<String>,
        /// What to export (default: GIF + MP4 + cast).
        #[command(flatten)]
        export: ExportArgs,
        /// List the available exporters and their capabilities, then exit.
        #[arg(long)]
        list_exporters: bool,
        /// Output directory.
        #[arg(long, default_value = ".")]
        out: PathBuf,
        /// Pick a goal instead of individual formats: `gif`, `video`,
        /// `cast`, `web`, `docs`, `chapters`, `stills` or `all`. Explicit
        /// format flags still work and add on top of the goal.
        #[arg(long, value_name = "GOAL")]
        goal: Option<String>,
        /// Print which goal fits this session (duration, chapters, ffmpeg)
        /// and exit without exporting.
        #[arg(long)]
        suggest: bool,
    },

    /// Compare two sessions (commands, optionally normalized output).
    ///
    /// Exit codes: 0 = identical, 1 = differences, 2 = error.
    Diff {
        /// First session id.
        a: String,
        /// Second session id.
        b: String,
        /// Also compare normalized terminal output.
        #[arg(long)]
        output: bool,
        /// Ignore volatile tokens (durations, sizes, hashes, uuids).
        #[arg(long)]
        ignore_volatile: bool,
        /// Secret policy for the printed lines (`mask` (default), `warn`,
        /// `allow`).
        #[arg(long, value_name = "POLICY")]
        secrets: Option<String>,
        /// Print the documented JSON object.
        #[arg(long)]
        json: bool,
    },

    /// Batch-export sessions (and optionally watch for new ones).
    ///
    /// Without ids and without --all, nothing is selected. Sessions that are
    /// still being written are skipped unless --include-unfinished.
    Export {
        /// Session ids to export.
        ids: Vec<String>,
        /// What to export (default: GIF + MP4 + cast).
        #[command(flatten)]
        export: ExportArgs,
        /// Export every session.
        #[arg(long)]
        all: bool,
        /// Include sessions that were not cleanly finalized.
        #[arg(long)]
        include_unfinished: bool,
        /// Per-session output directory template (`{id}`, `{date}`,
        /// `{title}`, `{mode}`; default `{id}`), relative to --out.
        #[arg(long, value_name = "TEMPLATE", default_value = "{id}")]
        template: String,
        /// Keep watching for new or changed finalized sessions.
        #[arg(long)]
        watch: bool,
        /// Watch poll interval.
        #[arg(long, value_name = "DURATION", default_value = "2s")]
        watch_interval: String,
        /// Machine-readable per-session summary.
        #[arg(long)]
        json: bool,
        /// Output root directory.
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },

    /// Replay a session in this terminal, in real time.
    Play {
        /// The session id.
        id: String,
        /// Playback speed multiplier (1.0 = real time).
        #[arg(long, default_value_t = 1.0)]
        speed: f64,
        /// Skip all waiting (writes the stream immediately; for piping).
        #[arg(long)]
        fast: bool,
        /// Start replay at N seconds from the beginning.
        #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
        from: Option<f64>,
        /// Stop replay at N seconds (defaults to the end).
        #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
        to: Option<f64>,
    },

    /// Import an asciinema cast file (v2 or v3, plain or gzip) as a session.
    Import {
        /// Path to the `.cast` / `.jsonl` (optionally `.gz`) file.
        file: PathBuf,
        /// A title to attach to the session.
        #[arg(long)]
        title: Option<String>,
        /// Print only the new session id as JSON (machine output).
        #[arg(long)]
        json: bool,
    },

    /// Serve the session's web player on a local port.
    Serve {
        /// The session id.
        id: String,
        /// Port to bind (default from config).
        #[arg(long)]
        port: Option<u16>,
        /// Open the player in the default browser.
        #[arg(long)]
        open: bool,
    },

    /// Stop a tmux recording that was started in the background.
    Stop {
        /// Session id (default: active session).
        #[arg(long)]
        session: Option<String>,
    },

    /// List recorded sessions.
    List {
        /// Print as JSON.
        #[arg(long)]
        json: bool,
        /// Print as CSV (id, started, duration_ms, commands, mode, title, encrypted).
        #[arg(long)]
        csv: bool,
        /// Only sessions carrying this tag.
        #[arg(long, value_name = "TAG")]
        tag: Option<String>,
    },

    /// Add, remove, replace or clear a session's tags (prints them).
    Tag {
        /// The session id.
        id: String,
        /// Add a tag (repeatable).
        #[arg(long = "add", value_name = "TAG")]
        add: Vec<String>,
        /// Remove a tag (repeatable).
        #[arg(long = "remove", value_name = "TAG")]
        remove: Vec<String>,
        /// Replace every tag with this comma-separated list.
        #[arg(long, value_name = "TAGS")]
        set: Option<String>,
        /// Remove every tag.
        #[arg(long)]
        clear: bool,
        /// Print as a JSON array.
        #[arg(long)]
        json: bool,
    },

    /// Show the active session.
    Status {
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Remove a session and all its files.
    Rm {
        /// The session id.
        id: String,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
    },

    /// Rename a session's id (updates metadata and the active pointer).
    Rename {
        /// The current session id.
        from: String,
        /// The new id (a single safe path component).
        to: String,
    },

    /// Delete old sessions to keep the data directory bounded.
    Prune {
        /// Delete sessions older than a duration (`30d`, `7w`, `24h`).
        #[arg(long, value_name = "DURATION")]
        older_than: Option<String>,
        /// Keep at most this many of the most recent sessions.
        #[arg(long, value_name = "N")]
        keep: Option<u64>,
        /// Delete every session.
        #[arg(long)]
        all: bool,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
        /// Print the removed ids as JSON (machine output).
        #[arg(long)]
        json: bool,
    },

    /// Search command text across all recorded sessions.
    Search {
        /// Substring (case-insensitive) to look for in commands.
        query: String,
        /// Only search this session id.
        #[arg(long)]
        session: Option<String>,
        /// Print results as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Mask secrets out of a session in place (irreversible).
    ///
    /// Give a regular expression, `--secret` (built-in credential
    /// detectors), `--rules FILE` (custom rule lines), or any combination.
    /// Docs: <https://globaltechinfo.github.io/screendoc/security-and-privacy.md>
    Redact {
        /// The session id.
        id: String,
        /// Regular expression to mask.
        pattern: Option<String>,
        /// Replacement text for PATTERN (default `***`).
        #[arg(long, default_value = "***")]
        replace: String,
        /// Apply the built-in high-precision secret detectors
        /// (cloud keys, VCS tokens, private-key blocks, …).
        #[arg(long)]
        secret: bool,
        /// Mask with a rules file: one rule per line,
        /// `regex` or `regex<TAB>replacement` (`#` comments allowed).
        #[arg(long, value_name = "FILE")]
        rules: Option<PathBuf>,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
        /// Print a per-rule summary as JSON (machine output).
        #[arg(long)]
        json: bool,
    },

    /// Prepare a redacted, verified, shareable copy of a session (Safe Share).
    ///
    /// Stages a separate copy, applies the redaction policy to that copy
    /// (never the original), re-inspects it, exports only if it is clean,
    /// and writes a share manifest describing what was included and which
    /// checks ran. The original session is never modified.
    ///
    /// Exit codes: 0 = bundle ready, 1 = redaction confirmation pending,
    /// 2 = preparation or export error, 3 = post-redaction checks failed.
    Share {
        /// The session to share.
        id: String,
        /// Where to place the share bundle (default `./screendoc-share`).
        #[arg(long, default_value = "screendoc-share")]
        out: PathBuf,
        /// Redact with the built-in high-precision secret detectors
        /// (cloud keys, VCS tokens, private-key blocks, …); they run by
        /// default unless a --rules policy is given.
        #[arg(long)]
        secret: bool,
        /// Redact with a rules file: one rule per line,
        /// `regex` or `regex<TAB>replacement` (`#` comments allowed).
        #[arg(long, value_name = "FILE")]
        rules: Option<PathBuf>,
        /// Confirm the irreversible redaction of the staged copy.
        #[arg(long)]
        yes: bool,
        /// Machine-readable output (the bundle's JSON and manifest path).
        #[arg(long)]
        json: bool,
    },

    /// Browse sessions in a local web browser: list, search, filter, open.
    ///
    /// Serves the whole store on loopback (`127.0.0.1`) with a paginated,
    /// keyboard-navigable list, a detail panel and a per-session player.
    /// `--lan` is an explicit opt-in to bind every interface instead.
    Browse {
        /// Port to bind (default from config; 0 = pick one).
        #[arg(long)]
        port: Option<u16>,
        /// Bind to every interface (0.0.0.0) instead of loopback only.
        /// The browser can read this machine's sessions: use only on a
        /// trusted network.
        #[arg(long)]
        lan: bool,
        /// Open the browser in your default browser (default: print the URL).
        #[arg(long)]
        open: bool,
    },

    /// Session insights: command success rates, repeated failures and
    /// long-running commands, for one session or a pair.
    ///
    /// Derived only from the recorded events (no telemetry); runtimes are
    /// labeled estimates; command text is masked with the secret policy.
    Insights {
        /// Session A (also the session to inspect alone without --b).
        a: String,
        /// Session B, for a comparison.
        #[arg(long)]
        b: Option<String>,
        /// How many of the longest commands to report.
        #[arg(long, default_value = "5")]
        top: u32,
        /// How many failures make a command "repeated".
        #[arg(long, default_value = "2")]
        min_repeats: u32,
        /// Secret policy for command text (`mask` (default), `warn`,
        /// `allow`).
        #[arg(long, value_name = "POLICY")]
        secrets: Option<String>,
        /// Machine-readable JSON output.
        #[arg(long)]
        json: bool,
        /// Write an issue-report Markdown document to FILE (`-` = stdout).
        #[arg(long, value_name = "FILE")]
        markdown: Option<PathBuf>,
    },

    /// Build a reusable investigation report (Markdown or JSON).
    ///
    /// Composes metadata, insights, chapters and artifacts into one
    /// deterministic, masked document; optionally publishes it through
    /// Safe Share. Exit codes: 0 = written, 2 = error, 3 = share checks
    /// failed.
    Report {
        /// The session to report on.
        id: String,
        /// A second session: an A-vs-B comparison report.
        #[arg(long)]
        b: Option<String>,
        /// Where to write (default stdout; `-` too).
        #[arg(long)]
        out: Option<PathBuf>,
        /// A notes file to include (masked).
        #[arg(long)]
        notes: Option<PathBuf>,
        /// Emit the stable JSON form instead of Markdown.
        #[arg(long)]
        json: bool,
        /// Also publish the report through Safe Share into this directory.
        #[arg(long, value_name = "DIR")]
        share: Option<PathBuf>,
        /// Secret policy for the emitted text (`mask` (default), `warn`,
        /// `allow`).
        #[arg(long, value_name = "POLICY")]
        secrets: Option<String>,
    },

    /// Check dependencies and the screendoc environment.
    Doctor {
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Preflight a session before sharing: scan for likely secrets.
    ///
    /// Read-only unless --apply is given (which redacts after review).
    /// Docs: <https://globaltechinfo.github.io/screendoc/security-and-privacy.md>
    /// Exit codes: 0 = clean (every artifact inspected), 1 = findings,
    /// 2 = scan error, 3 = incomplete (an artifact could not be inspected;
    /// --apply refuses in that case).
    Inspect {
        /// The session id.
        id: String,
        /// Skip the built-in secret detectors.
        #[arg(long)]
        no_secret: bool,
        /// Extra rules file: one `regex` or `regex<TAB>replacement` per line.
        #[arg(long, value_name = "FILE")]
        rules: Option<PathBuf>,
        /// Extra regular expression to scan for.
        #[arg(long, value_name = "RE")]
        pattern: Option<String>,
        /// After reviewing, apply redaction with the same rules.
        #[arg(long)]
        apply: bool,
        /// Skip the confirmation prompt (with --apply).
        #[arg(long)]
        yes: bool,
        /// Print a machine-readable report (documented schema).
        #[arg(long)]
        json: bool,
    },

    /// Validate a session's stored files against the documented schema.
    ///
    /// Reads (and therefore decrypts) the session's content to check it.
    /// Exit codes: 0 = valid, 1 = issues found, 2 = the session cannot be read.
    Validate {
        /// The session id.
        id: String,
        /// Print a machine-readable report.
        #[arg(long)]
        json: bool,
    },

    /// Inspect or repair sessions left in a non-finalized state.
    ///
    /// Without an id, lists the sessions that need recovery.
    /// Docs: <https://globaltechinfo.github.io/screendoc/security-and-privacy.md>
    Recover {
        /// The session id (omit to list sessions needing recovery).
        id: Option<String>,
        /// Report what would be done without changing anything.
        #[arg(long)]
        dry_run: bool,
        /// Repair even a session that may still be recording.
        #[arg(long)]
        force: bool,
        /// Print a machine-readable report.
        #[arg(long)]
        json: bool,
    },

    /// Show or edit the user configuration (`~/.config/screendoc/config.toml`).
    Config {
        /// The config subcommand.
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Save, list, show or delete reusable session filter views.
    View {
        /// The view subcommand.
        #[command(subcommand)]
        action: ViewAction,
    },

    /// Emit shell completion scripts.
    Completions {
        /// Target shell.
        #[arg(value_enum)]
        shell: Shell,
    },
}

/// `screendoc config` subcommands.
/// The view subcommand.
#[derive(Debug, Subcommand)]
pub enum ViewAction {
    /// Save (or replace) a view from filters (the browse filters plus a
    /// date range).
    Save {
        /// The view name (lowercase; letters, digits and `. _ : -`).
        name: String,
        /// Case-insensitive substring over id/title/group/shell/repo.
        #[arg(long)]
        q: Option<String>,
        /// Require this tag (repeatable).
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// One lifecycle state (`recording`, `finalized`, …).
        #[arg(long)]
        status: Option<String>,
        /// One recording mode (`wrapper`, `tmux`, `journal`).
        #[arg(long)]
        mode: Option<String>,
        /// Encrypted (`true`) or plaintext (`false`) sessions.
        #[arg(long)]
        encrypted: Option<bool>,
        /// `newest` (default) or `oldest`.
        #[arg(long)]
        sort: Option<String>,
        /// Started at or after this time: `YYYY-MM-DD` (UTC) or Unix ms.
        #[arg(long)]
        from: Option<String>,
        /// Started at or before this time: a date includes that whole day.
        #[arg(long)]
        to: Option<String>,
    },
    /// List the saved views.
    List {
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one saved view.
    Show {
        /// The view name.
        name: String,
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Delete one saved view.
    Delete {
        /// The view name.
        name: String,
    },
}

/// The config subcommand.
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print the effective configuration (file values over defaults).
    Show,
    /// Print one key of the effective configuration.
    Get {
        /// The config key (e.g. `fps`, `theme`, `idle_limit`).
        key: String,
    },
    /// Set a key in the user config file (creating it if needed).
    Set {
        /// The config key (e.g. `fps`, `theme`, `idle_limit`).
        key: String,
        /// The new value (parsed per key type).
        value: String,
    },
}

impl Cli {
    /// Parse command-line arguments from the environment.
    pub fn parse() -> Self {
        <Self as clap::Parser>::parse()
    }
}
