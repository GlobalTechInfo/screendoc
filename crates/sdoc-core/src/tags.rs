//! User-managed session tags (roadmap SDOC-070-ORG-001).
//!
//! Tags are lightweight grouping labels kept in a per-session `tags.json`
//! (never the event log, never `meta.json`), so an older screendoc simply
//! never reads the file and the store stays compatible in both directions.
//! Edits take the session lock and replace the file atomically.

use std::path::Path;

use crate::err::{CoreError, Result};
use crate::session::{Session, with_session_lock, write_private_file};

/// The tags file name inside a session directory.
pub const TAGS_FILE: &str = "tags.json";
/// The most tags one session may carry.
pub const MAX_TAGS: usize = 32;
/// The longest tag, in characters.
pub const MAX_TAG_LEN: usize = 64;

/// Normalize and validate one tag: trimmed, lowercase, and limited to
/// letters, digits and `. _ : -`.
pub fn normalize_tag(tag: &str) -> Result<String> {
    let t = tag.trim().to_lowercase();
    if t.is_empty() {
        return Err(CoreError::Other("a tag cannot be empty".into()));
    }
    if t.chars().count() > MAX_TAG_LEN {
        return Err(CoreError::Other(format!("a tag is at most {MAX_TAG_LEN} characters: `{t}`")));
    }
    if let Some(c) =
        t.chars().find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-')))
    {
        return Err(CoreError::Other(format!(
            "invalid character `{c}` in tag `{t}` (allowed: letters, digits, `. _ : -`)"
        )));
    }
    Ok(t)
}

/// The tags stored in a session directory, sorted; a malformed file is an
/// error (callers decide how loud to be: a listing shows a warning, a tag
/// filter must not silently drop the session).
pub fn read_tags_in(dir: &Path) -> Result<Vec<String>> {
    match std::fs::read(dir.join(TAGS_FILE)) {
        Ok(bytes) => {
            let mut tags: Vec<String> = serde_json::from_slice(&bytes)
                .map_err(|e| CoreError::Other(format!("malformed {TAGS_FILE}: {e}")))?;
            tags.sort();
            tags.dedup();
            Ok(tags)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// [`read_tags_in`] with any problem flattened to "no tags" (display-only
/// callers that cannot show the error).
pub fn tags_in_dir(dir: &Path) -> Vec<String> {
    read_tags_in(dir).unwrap_or_default()
}

/// The tags of `session`, sorted and deduplicated (empty when untagged).
/// A malformed file is an error, not silently empty.
pub fn read_tags(session: &Session) -> Result<Vec<String>> {
    read_tags_in(session.dir())
}

/// Add, remove or clear tags atomically under the session lock; returns
/// the resulting sorted list.
pub fn edit_tags(
    session: &Session,
    add: &[String],
    remove: &[String],
    clear: bool,
) -> Result<Vec<String>> {
    // Validate everything before taking the lock.
    let add: Vec<String> = add.iter().map(|t| normalize_tag(t)).collect::<Result<_>>()?;
    let remove: Vec<String> = remove.iter().map(|t| normalize_tag(t)).collect::<Result<_>>()?;
    with_session_lock(session.dir(), || {
        let mut tags = read_tags(session)?;
        if clear {
            tags.clear();
        }
        tags.retain(|t| !remove.contains(t));
        for a in add {
            if !tags.contains(&a) {
                if tags.len() >= MAX_TAGS {
                    return Err(CoreError::Other(format!(
                        "a session carries at most {MAX_TAGS} tags"
                    )));
                }
                tags.push(a);
            }
        }
        tags.sort();
        tags.dedup();
        let text = serde_json::to_vec_pretty(&tags)?;
        write_private_file(&session.dir().join(TAGS_FILE), &text)?;
        Ok(tags)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Meta, Mode};
    use crate::session::{new_session_id, now_unix_ms};

    fn session() -> Session {
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: None,
            cwd: None,
            mode: Mode::Wrapper,
            video: false,
            pane_target: None,
            duration_ms: None,
            title: None,
            group: None,
            event_schema: None,
            git: None,
        };
        Session::create(&m).unwrap()
    }

    #[test]
    fn tags_are_normalized_bounded_and_unique() -> Result<()> {
        assert_eq!(normalize_tag("  Build ")?, "build");
        assert_eq!(normalize_tag("inc-42.release_x")?, "inc-42.release_x");
        assert!(normalize_tag("").is_err(), "empty is refused");
        assert!(normalize_tag("   ").is_err());
        assert!(normalize_tag("has space").is_err());
        assert!(normalize_tag("bad/slash").is_err(), "path-ish characters are refused");
        assert!(normalize_tag(&"x".repeat(MAX_TAG_LEN + 1)).is_err());
        let s = session();
        let tags = edit_tags(&s, &["B".into(), "a".into(), "b".into()], &[], false)?;
        assert_eq!(tags, ["a", "b"], "normalized, deduplicated, sorted");
        let tags = edit_tags(&s, &[], &["A".into()], false)?;
        assert_eq!(tags, ["b"]);
        let tags = edit_tags(&s, &[], &[], true)?;
        assert!(tags.is_empty());
        s.remove()?;
        Ok(())
    }

    #[test]
    fn concurrent_tag_edits_do_not_lose_tags() -> Result<()> {
        let s = session();
        let mut hs = Vec::new();
        for i in 0..8 {
            let s = s.clone();
            hs.push(std::thread::spawn(move || {
                edit_tags(&s, &[format!("t{i}")], &[], false).expect("tag edit")
            }));
        }
        for h in hs {
            h.join().expect("thread joins");
        }
        let tags = read_tags(&s)?;
        assert_eq!(tags.len(), 8, "every concurrent add survived: {tags:?}");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn the_tag_cap_is_enforced() -> Result<()> {
        let s = session();
        let many: Vec<String> = (0..MAX_TAGS).map(|i| format!("t{i}")).collect();
        edit_tags(&s, &many, &[], false)?;
        assert!(edit_tags(&s, &["one-too-many".into()], &[], false).is_err());
        s.remove()?;
        Ok(())
    }

    #[test]
    fn rename_keeps_tags_and_share_never_copies_them() -> Result<()> {
        let s = session();
        edit_tags(&s, &["project-x".into()], &[], false)?;
        let new_id = format!("{}-renamed", s.id());
        let renamed = s.rename(&new_id)?;
        assert_eq!(read_tags(&renamed)?, ["project-x"], "tags follow the session");
        // Safe Share copies only its fixed artifact list - never tags.
        let tmp = tempfile::TempDir::new()?;
        let b = crate::share::prepare_share(&new_id, &tmp.path().join("share"), &[])?;
        assert!(!b.staged.join(TAGS_FILE).exists(), "tags are not shared");
        renamed.remove()?;
        Ok(())
    }
}
