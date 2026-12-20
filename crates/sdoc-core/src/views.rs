//! Saved investigation views (roadmap SDOC-070-INV-001).
//!
//! A view is a named filter set over sessions - the browse filters plus a
//! date range - kept local to the store in `<store>/views/<name>.json`.
//! One file per view means concurrent saves of different views never
//! conflict, and a save is atomic (`write_private_file`).
//! Views hold no session data and are never sent anywhere.

use std::path::PathBuf;

use crate::browse::{ListOptions, SortOrder};
use crate::err::{CoreError, Result};
use crate::event::{Lifecycle, Mode};
use crate::session::{data_root, now_unix_ms, write_private_file};

/// The longest view name, in characters.
pub const MAX_VIEW_NAME: usize = 64;
/// The longest saved query, in characters (the browse API's limit).
pub const MAX_QUERY: usize = 200;

/// A named, reusable session filter.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct View {
    /// The (normalized) name, also the file stem.
    pub name: String,
    /// Case-insensitive substring over id/title/group/shell/repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Sessions must carry every listed tag.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// One lifecycle state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Lifecycle>,
    /// One recording mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// Encrypted / plaintext.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<bool>,
    /// Oldest-first when true (newest-first otherwise).
    #[serde(default, skip_serializing_if = "is_false")]
    pub oldest_first: bool,
    /// Started at or after this instant (Unix ms, inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_unix_ms: Option<u64>,
    /// Started at or before this instant (Unix ms, inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_unix_ms: Option<u64>,
    /// When the view was first saved.
    pub created_unix_ms: u64,
    /// When it was last changed.
    pub updated_unix_ms: u64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Normalize and validate a view name (lowercase; letters, digits and
/// `. _ : -`, like a tag, so it is also a safe file name).
pub fn normalize_name(name: &str) -> Result<String> {
    crate::tags::normalize_tag(name).map_err(|e| match e {
        CoreError::Other(m) => CoreError::Other(format!("invalid view name: {m}")),
        other => other,
    })
}

/// The directory holding the views.
pub fn views_dir() -> PathBuf {
    data_root().join("views")
}

impl View {
    /// The filter options this view stands for.
    pub fn list_options(&self) -> ListOptions {
        ListOptions {
            q: self.q.clone(),
            mode: self.mode,
            encrypted: self.encrypted,
            status: self.status,
            tags: self.tags.clone(),
            sort: if self.oldest_first { SortOrder::Oldest } else { SortOrder::Newest },
            from_unix_ms: self.from_unix_ms,
            to_unix_ms: self.to_unix_ms,
            ..Default::default()
        }
    }

    /// Whether `s` matches every constraint the view stores (the same
    /// predicates `list_sessions` applies).
    pub fn matches(&self, s: &crate::browse::SessionSummary) -> bool {
        let q_ok = self.q.as_deref().is_none_or(|q| {
            let needle = q.to_lowercase();
            [
                s.id.as_str(),
                s.title.as_deref().unwrap_or(""),
                s.group.as_deref().unwrap_or(""),
                s.shell.as_deref().unwrap_or(""),
                s.git_repo.as_deref().unwrap_or(""),
            ]
            .join("\u{1}")
            .to_lowercase()
            .contains(&needle)
        });
        q_ok && self.status.is_none_or(|st| s.state == st)
            && self.mode.is_none_or(|m| s.mode == m)
            && self.encrypted.is_none_or(|e| s.encrypted == e)
            && (s.tags_error.is_some() || self.tags.iter().all(|t| s.tags.contains(t)))
            && self.from_unix_ms.is_none_or(|f| s.started_unix_ms >= f)
            && self.to_unix_ms.is_none_or(|t| s.started_unix_ms <= t)
    }
}

/// Save (create or replace) `view`, normalizing its name and tags.
pub fn save_view(mut view: View) -> Result<View> {
    view.name = normalize_name(&view.name)?;
    view.tags =
        view.tags.iter().map(|t| crate::tags::normalize_tag(t)).collect::<Result<Vec<_>>>()?;
    view.tags.sort();
    view.tags.dedup();
    if let Some((f, t)) = view.from_unix_ms.zip(view.to_unix_ms)
        && f > t
    {
        return Err(CoreError::Other("the view's start is after its end".into()));
    }
    if let Some(q) = &view.q
        && q.chars().count() > MAX_QUERY
    {
        // The browse API rejects longer queries, so a view holding one
        // would never return results.
        return Err(CoreError::Other(format!(
            "the view's query is longer than {MAX_QUERY} characters"
        )));
    }
    let now = now_unix_ms();
    match load_view(&view.name)? {
        Some(old) => view.created_unix_ms = old.created_unix_ms,
        None => view.created_unix_ms = now,
    }
    view.updated_unix_ms = now;
    let text = serde_json::to_vec_pretty(&view)?;
    let dir = views_dir();
    crate::session::create_dir_private(&dir)?;
    write_private_file(&dir.join(format!("{}.json", view.name)), &text)?;
    Ok(view)
}

/// One view by name, if it exists.
pub fn load_view(name: &str) -> Result<Option<View>> {
    let name = normalize_name(name)?;
    match std::fs::read(views_dir().join(format!("{name}.json"))) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes)
                .map_err(|e| CoreError::Other(format!("malformed view `{name}`: {e}")))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The saved views plus the files that could not be read (so a damaged
/// view is never mistaken for a deleted one).
#[derive(Debug, Default, serde::Serialize)]
pub struct ViewList {
    /// The readable views, by name.
    pub views: Vec<View>,
    /// One message per unreadable or malformed view file.
    pub problems: Vec<String>,
}

/// Every saved view, by name, with the damaged ones reported.
pub fn list_views() -> Result<ViewList> {
    let dir = views_dir();
    let mut out = ViewList::default();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        match std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<View>(&b).map_err(|e| e.to_string()))
        {
            Ok(v) => out.views.push(v),
            Err(e) => out.problems.push(format!("{name}: {e}")),
        }
    }
    out.views.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Delete a view; `false` when it did not exist.
pub fn delete_view(name: &str) -> Result<bool> {
    let name = normalize_name(name)?;
    match std::fs::remove_file(views_dir().join(format!("{name}.json"))) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Mode;
    use crate::session::Session;

    fn base(name: &str) -> View {
        View {
            name: name.into(),
            q: Some("make".into()),
            tags: vec!["Release-1".into(), "release-1".into()],
            status: Some(Lifecycle::Finalized),
            mode: Some(Mode::Wrapper),
            encrypted: Some(false),
            oldest_first: true,
            from_unix_ms: Some(100),
            to_unix_ms: Some(200),
            created_unix_ms: 0,
            updated_unix_ms: 0,
        }
    }

    #[test]
    fn save_load_update_delete_roundtrip() -> Result<()> {
        let name = format!("sdoc-view-{}", std::process::id());
        let v = save_view(base(&name))?;
        assert_eq!(v.tags, ["release-1"], "tags are normalized and deduplicated");
        assert!(v.created_unix_ms > 0);
        let loaded = load_view(&name)?.expect("saved");
        assert_eq!(loaded, v);
        // An update keeps the creation time.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mut again = base(&name);
        again.q = Some("cargo test".into());
        let updated = save_view(again)?;
        assert_eq!(updated.created_unix_ms, v.created_unix_ms);
        assert!(updated.updated_unix_ms >= v.updated_unix_ms);
        // The update really persisted.
        assert_eq!(load_view(&name)?.expect("saved").q.as_deref(), Some("cargo test"));
        assert!(list_views()?.views.iter().any(|x| x.name == name));
        assert!(delete_view(&name)?);
        assert!(!delete_view(&name)?);
        assert!(load_view(&name)?.is_none());
        Ok(())
    }

    #[test]
    fn names_and_ranges_are_validated() -> Result<()> {
        assert_eq!(normalize_name("  Build-Failures ").unwrap(), "build-failures");
        assert!(normalize_name("").is_err());
        assert!(normalize_name("../escape").is_err(), "no path traversal");
        assert!(normalize_name("has space").is_err());
        let mut v = base("bad-range");
        v.from_unix_ms = Some(200);
        v.to_unix_ms = Some(100);
        assert!(save_view(v).is_err(), "start after end is refused");
        Ok(())
    }

    #[test]
    fn a_concurrent_save_of_different_views_keeps_both() -> Result<()> {
        let a = format!("sdoc-view-a-{}", std::process::id());
        let b = format!("sdoc-view-b-{}", std::process::id());
        let (ha, hb) = {
            let (a2, b2) = (a.clone(), b.clone());
            (
                std::thread::spawn(move || save_view(base(&a2)).unwrap()),
                std::thread::spawn(move || save_view(base(&b2)).unwrap()),
            )
        };
        ha.join().expect("a");
        hb.join().expect("b");
        let names: Vec<String> = list_views()?.views.into_iter().map(|v| v.name).collect();
        assert!(names.contains(&a) && names.contains(&b), "{names:?}");
        delete_view(&a)?;
        delete_view(&b)?;
        Ok(())
    }

    #[test]
    fn a_view_applies_to_the_list() -> Result<()> {
        let m = crate::event::Meta {
            id: crate::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: None,
            cwd: None,
            mode: Mode::Wrapper,
            video: false,
            pane_target: None,
            duration_ms: None,
            title: Some("view fixture".into()),
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&m)?;
        crate::tags::edit_tags(&s, &["viewed".into()], &[], false)?;
        let mut v = base(&format!("sdoc-view-apply-{}", std::process::id()));
        v.tags = vec!["viewed".into()];
        // Only the tag constrains the list here.
        v.q = None;
        v.status = None;
        v.from_unix_ms = None;
        v.to_unix_ms = None;
        let opts = v.list_options();
        let page = crate::browse::list_sessions(&ListOptions { page_size: 200, ..opts })?;
        assert!(page.items.iter().any(|x| x.id == s.id()), "{:?}", page.items.len());
        let summary = page.items.iter().find(|x| x.id == s.id()).unwrap();
        assert!(v.matches(summary));
        // An untagged session is filtered out (the tag is not ignored).
        let other = Session::create(&crate::event::Meta {
            id: crate::session::new_session_id(),
            ..m.clone()
        })?;
        let page =
            crate::browse::list_sessions(&ListOptions { page_size: 200, ..v.list_options() })?;
        assert!(!page.items.iter().any(|x| x.id == other.id()), "untagged sessions are excluded");
        other.remove()?;
        s.remove()?;
        Ok(())
    }
}
