//! Standalone web player: one self-contained `.html` file.
//!
//! `render --web` inlines the xterm.js distribution, the player template,
//! and the session's cast/events/meta data into a single HTML document,
//! so it can be opened from disk (or shared) with no server.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sdoc_core::Session;

/// The embedded xterm.js distribution.
const XTERM_JS: &[u8] = include_bytes!("../static/xterm/xterm.js");
/// The embedded xterm.css.
const XTERM_CSS: &[u8] = include_bytes!("../static/xterm/xterm.css");
/// The embedded fit addon.
const ADDON_FIT_JS: &[u8] = include_bytes!("../static/xterm/addon-fit.js");
/// The player page template (dual data source: fetch or embedded).
const INDEX_HTML: &str = include_str!("../static/player.html");

/// Produce a self-contained player HTML for `session` in `out_dir`.
pub fn render_web(session: &Session, out_dir: &Path) -> Result<PathBuf> {
    let view = crate::export::SessionView::load(session)?;
    render_web_view(&view, out_dir)
}

/// Produce a self-contained player HTML from an already-loaded view.
pub fn render_web_view(view: &crate::export::SessionView, out_dir: &Path) -> Result<PathBuf> {
    let payload = serde_json::json!({
        "castText": view.cast_text,
        "events": serde_json::to_value(&view.events).context("serialize events")?,
        "meta": serde_json::to_value(&view.meta).context("serialize meta")?,
        "skippedEvents": view.skipped_events,
    });
    // The payload is inlined into a <script> block; a literal `<` could end
    // the block early if a cast payload contains `</script>` — JSON has no
    // bare `<` outside string contents, so escaping every `<` as \u003c is
    // complete and safe.
    let payload_js = payload.to_string().replace('<', "\\u003c");

    let html = build_standalone(&payload_js);
    let path = out_dir.join(format!("{}.html", view.session.id()));
    std::fs::write(&path, html)?;
    Ok(path)
}

/// Assemble the standalone document from the shared player template.
fn build_standalone(payload_js: &str) -> String {
    let js = String::from_utf8_lossy(XTERM_JS).to_string();
    let css = String::from_utf8_lossy(XTERM_CSS).to_string();
    let fit = String::from_utf8_lossy(ADDON_FIT_JS).to_string();

    let mut html = INDEX_HTML.to_string();
    html = html.replace(
        "<link rel=\"stylesheet\" href=\"/xterm.css\">",
        &format!("<style>{}\n</style>", css.replace("</style>", "<\\/style>")),
    );
    html = html.replace(
        "<script src=\"/xterm.js\"></script>",
        &format!("<script>{}\n</script>", js.replace("</script>", "<\\/script>")),
    );
    html = html.replace(
        "<script src=\"/addon-fit.js\"></script>",
        &format!("<script>{}\n</script>", fit.replace("</script>", "<\\/script>")),
    );
    html = html.replace(
        "<!--SCREENDOC:EMBED-->",
        &format!("<script>window.__SCREENDOC__ = {payload_js};</script>"),
    );
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_marker_is_replaced() {
        let out = build_standalone("1");
        assert!(!out.contains("SCREENDOC:EMBED"));
        assert!(out.contains("window.__SCREENDOC__ = 1;"));
    }

    #[test]
    fn xterm_tags_are_inlined() {
        let out = build_standalone("1");
        assert!(!out.contains("<script src=\"/xterm.js\">"));
        assert!(!out.contains("<script src=\"/addon-fit.js\">"));
        assert!(!out.contains("/xterm.css"));
        assert!(out.contains("<style>"));
    }

    #[test]
    fn payload_escaping_neutralizes_script_close() {
        let payload = serde_json::json!({"castText": "evil</script><script>alert(1)</script>"});
        let js = payload.to_string().replace('<', "\\u003c");
        assert!(!js.contains("</script>"));
        // Round-trips through JSON parsing.
        let back: serde_json::Value = serde_json::from_str(&js).expect("valid JSON");
        assert_eq!(back, payload);
    }

    /// SDOC-020 / SDOC-060-004 guard: the player keeps its timeline,
    /// keyboard/ARIA support, mark bucketing, virtualized list,
    /// responsive layout and reduced-motion handling, plus the embed
    /// marker the exporters use, and the roadmap-004 UX additions
    /// (keyboard-help dialog, shareable time links, explicit states).
    #[test]
    fn player_template_keeps_timeline_and_accessibility() {
        for needle in [
            "<!--SCREENDOC:EMBED-->",
            "id=\"timeline\"",
            "role=\"slider\"",
            "aria-valuenow",
            "aria-valuetext",
            "tabindex=\"0\"",
            "prefers-reduced-motion",
            "MAX_MARKS",
            "MAX_RESULTS",
            "id=\"search\"",
            "aria-live",
            "copyButton",
            "aria-pressed",
            "screenReaderMode",
            "aria-describedby",
            "chapter.cursor",
            "list-sizer",
            "@media (max-width: 720px)",
            // SDOC-060-004 additions
            "role=\"dialog\"",
            "id=\"help-dialog\"",
            "id=\"share-link\"",
            "id=\"empty-note\"",
            "id=\"load-error\"",
            "URLSearchParams",
        ] {
            assert!(INDEX_HTML.contains(needle), "player.html lost {needle}");
        }
    }

    /// Adversarial end-to-end: a session whose recorded content contains
    /// script-breaking payloads must not yield a standalone HTML file
    /// with a live `</script>` breakout in the embedded data.
    #[test]
    fn standalone_export_survives_injection_payloads() {
        use sdoc_core::event::{Event, Meta, Mode};
        let meta = Meta {
            id: sdoc_core::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: 1_700_000_000_000,
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(1000),
            title: None,
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&meta).expect("create");
        let payload = "x</script><img src=x onerror=alert(1)><script>alert(2)</script>";
        s.write_cast_text(&format!(
            "{{\"version\":2,\"width\":80,\"height\":24}}\n[\"0.0\", \"o\", \"{}\"]\n",
            payload.replace('\\', "\\\\").replace('"', "\\\"")
        ))
        .expect("cast");
        s.append_event(&Event::Command {
            at_ms: 1,
            seq: 1,
            exit_code: 0,
            command: payload.to_string(),
        })
        .expect("command");

        let out = std::env::temp_dir().join(format!("sdoc-web-{}", s.id()));
        std::fs::create_dir_all(&out).expect("out dir");
        let path = render_web(&s, &out).expect("render standalone web player");
        let text = std::fs::read_to_string(&path).expect("html file");
        // The dangerous part of the payload is the `</script>` that would
        // terminate the embedded block early: it must never survive as a
        // literal in the document.
        assert!(
            !text.contains("</script><img"),
            "a script-breaking payload reached the HTML unescaped"
        );
        // The recorded content still round-trips: only the `<` was
        // neutralized, the payload text itself is intact in the JSON.
        let marker = "window.__SCREENDOC__ = ";
        let start = text.find(marker).expect("embedded data") + marker.len();
        let end = text[start..].find(";</script>").expect("end of embedded data");
        let data: serde_json::Value =
            serde_json::from_str(&text[start..start + end]).expect("embedded JSON");
        assert!(data["castText"].as_str().unwrap().contains("onerror=alert(1)"));
        s.remove().ok();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn render_web_requires_a_real_session() {
        // Without a data root there is no session; the call must fail
        // cleanly rather than panic.
        let s = Session::open("definitely-missing").expect_err("no such session");
        assert!(matches!(s, sdoc_core::CoreError::SessionNotFound(_)));
    }
}
