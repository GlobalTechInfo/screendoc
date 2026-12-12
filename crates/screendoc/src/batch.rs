//! Batch-export helpers: output naming, path containment and watch
//! tracking.
//!
//! Pure functions, kept out of the CLI handler so they are unit-testable:
//! session ids are already validated single path components, but a
//! *template* could try to escape the destination, so every resolved
//! directory is checked component by component.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use sdoc_core::Meta;

/// A short, filesystem-safe slug for a title (lowercase, `-` separated).
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    out.chars().take(40).collect()
}

/// Expand an output template for one session.
///
/// Placeholders: `{id}` (session id), `{date}` (UTC `YYYYMMDD` of the start),
/// `{title}` (slugified title, or empty), `{mode}` (`wrapper`/`tmux`/
/// `journal`). Unknown placeholders are left as-is.
pub fn expand_template(template: &str, meta: &Meta) -> String {
    let days = (meta.started_unix_ms / 86_400_000) as i64;
    let date = format_days(days);
    let mode = match meta.mode {
        sdoc_core::Mode::Wrapper => "wrapper",
        sdoc_core::Mode::Tmux => "tmux",
        sdoc_core::Mode::Journal => "journal",
    };
    template
        .replace("{id}", &meta.id)
        .replace("{date}", &date)
        .replace("{title}", &slug(meta.title.as_deref().unwrap_or("")))
        .replace("{mode}", mode)
}

/// `YYYYMMDD` for days since the Unix epoch (civil-from-days).
fn format_days(days: i64) -> String {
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
    format!("{y:04}{m:02}{d:02}")
}

/// Resolve the per-session output directory and prove it stays inside
/// `root`.
///
/// The expanded template must be a relative path with no `..` or root
/// components; the result is `root.join(expanded)`.
pub fn session_out_dir(root: &Path, template: &str, meta: &Meta) -> Result<PathBuf> {
    let expanded = expand_template(template, meta);
    if expanded.trim().is_empty() {
        anyhow::bail!("the output template expanded to an empty path");
    }
    let rel = Path::new(&expanded);
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!(
                    "the output template `{template}` expands to `{expanded}`, which escapes the destination"
                );
            }
        }
    }
    // The destination itself is the user's choice: create it (following
    // its own symlinks is fine). Only the template part below is guarded.
    std::fs::create_dir_all(root)
        .with_context(|| format!("create destination {}", root.display()))?;
    // Create one component at a time, refusing symlinks: create_dir_all
    // would happily follow a symlinked component out of the destination.
    let mut dir = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(c) => dir.push(c),
            Component::CurDir => continue,
            _ => unreachable!("rejected above"),
        }
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.file_type().is_symlink() => {
                anyhow::bail!("output path {} contains a symlink", dir.display());
            }
            Ok(m) if m.is_dir() => {}
            Ok(_) => anyhow::bail!("output path {} exists and is not a directory", dir.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&dir)
                    .with_context(|| format!("create output directory {}", dir.display()))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    // Defense in depth: resolve symlinks and confirm containment.
    let root_c = std::fs::canonicalize(root)
        .with_context(|| format!("resolve destination {}", root.display()))?;
    let dir_c = std::fs::canonicalize(&dir)
        .with_context(|| format!("resolve output directory {}", dir.display()))?;
    if !dir_c.starts_with(&root_c) {
        anyhow::bail!(
            "output directory {} escapes the destination {}",
            dir_c.display(),
            root_c.display()
        );
    }
    Ok(dir)
}

/// A change stamp for one session: its duration plus the modification
/// time and size of every file an export reads.
type Stamp = (Option<u64>, Vec<(Option<SystemTime>, u64)>);

/// Tracks what a watch loop already exported, so unchanged sessions are
/// not re-exported.
#[derive(Debug, Default)]
pub struct WatchState {
    seen: BTreeMap<String, Stamp>,
}

impl WatchState {
    /// An empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `meta` is new or changed since it was last exported (and
    /// mark it as handled). A session is considered changed when its
    /// duration or its `meta.json` modification time changes.
    pub fn should_export(&mut self, meta: &Meta) -> bool {
        let dir = sdoc_core::session::sessions_dir().join(&meta.id);
        let files = ["meta.json", "events.jsonl", "markers.jsonl", "raw.cast"]
            .iter()
            .map(|f| {
                let m = std::fs::metadata(dir.join(f));
                (m.as_ref().ok().and_then(|m| m.modified().ok()), m.map(|m| m.len()).unwrap_or(0))
            })
            .collect();
        let stamp = (meta.duration_ms, files);
        match self.seen.get(&meta.id) {
            Some(prev) if *prev == stamp => false,
            _ => {
                self.seen.insert(meta.id.clone(), stamp);
                true
            }
        }
    }

    /// Forget a session so the next poll retries it (after a failed export).
    pub fn mark_failed(&mut self, id: &str) {
        self.seen.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdoc_core::{Mode, session::new_session_id};

    fn meta(title: Option<&str>) -> Meta {
        Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: 1_700_000_000_000,
            shell: None,
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(1000),
            title: title.map(str::to_string),
            group: None,
            event_schema: None,
            git: None,
        }
    }

    #[test]
    fn template_expands_documented_placeholders() {
        let mut m = meta(Some("Deploy: prod!"));
        m.id = "123-4-5".into();
        let out = expand_template("{date}-{id}-{title}-{mode}", &m);
        assert_eq!(out, "20231114-123-4-5-deploy-prod-wrapper");
        // Unknown placeholders are left alone.
        assert_eq!(expand_template("{nope}", &m), "{nope}");
    }

    #[test]
    fn slugs_are_safe_and_bounded() {
        assert_eq!(slug("Hello, World!"), "hello-world");
        assert_eq!(slug(""), "");
        assert_eq!(slug("../../etc/passwd"), "etc-passwd");
        assert!(slug(&"a".repeat(100)).len() <= 40);
    }

    #[test]
    fn escaping_templates_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let m = meta(None);
        for bad in ["../outside", "/absolute", "a/../../b", "{id}/.."] {
            assert!(session_out_dir(root.path(), bad, &m).is_err(), "{bad} was accepted");
        }
        let ok = session_out_dir(root.path(), "{id}", &m).unwrap();
        assert!(ok.starts_with(root.path()));
        assert!(ok.ends_with(&m.id));
    }

    #[test]
    fn watch_state_exports_once_per_change() {
        let m = meta(None);
        let mut st = WatchState::new();
        assert!(st.should_export(&m), "a new session is exported");
        assert!(!st.should_export(&m), "an unchanged session is not");
        let mut changed = m.clone();
        changed.duration_ms = Some(2000);
        assert!(st.should_export(&changed), "a changed session is");
        assert!(!st.should_export(&changed));
    }
}
