//! screendoc renderer: terminal frame rasterization, ffmpeg GIF/MP4 pipeline,
//! and a local web player.
//!
//! The renderer turns a session's asciinema byte stream plus its chapter
//! events into derived artifacts: animated GIF/MP4 (via `ffmpeg`), an
//! exported cast copy, and a browser-based live player.

/// Interactive session browser (list, detail, scoped player, loopback-only).
pub mod browse;
/// Reusable exporter architecture (one contract, static dispatch).
pub mod export;
/// Frame rasterization, cast parsing, and color palettes.
pub mod frame;
/// Markdown documentation exporter (deterministic, escaped, policy-aware).
pub mod markdown;
/// The local web player (axum server + embedded xterm.js).
pub mod serve;
/// GIF/MP4 video encoding and cast export.
pub mod video;
/// Standalone (self-contained) web player export.
pub mod web;

pub use browse::{BrowseOptions, Browser, browse_server, browse_url};
pub use export::{
    Artifact, Capabilities, ExportFailure, ExportOptions, ExportReport, Exporter, SessionView,
    VideoExport, capabilities_table, export,
};
pub use frame::{ColorTheme, FrameOptions, OverlaySpec, Rasterizer};
pub use markdown::{MarkdownExport, MarkdownOptions, MarkdownSections, render_markdown};
pub use serve::{chapters, player_url};
pub use video::{Codec, RenderRequest, Rendered, compress_idle};
pub use web::render_web;
