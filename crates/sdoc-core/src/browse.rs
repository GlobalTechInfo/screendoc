//! Interactive session browser data layer (roadmap SDOC-060-001).
//!
//! Summaries, filtering, pagination and search over the store, built on
//! the existing `Session`/`Meta` model - no second parser. Nothing here
//! reads terminal content into the list view: a session's list entry is
//! metadata only, and search previews are the caller's responsibility to
//! mask with the shared secret policy.
use crate::redact::{mask_rules, secret_rules};

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::err::{CoreError, Result};
use crate::event::{Event, Lifecycle, Meta, Mode};
use crate::session::{Session, sessions_dir};

/// One row of the session list: metadata only, never terminal content.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SessionSummary {
    /// The session id.
    pub id: String,
    /// A user-facing label if one was set (may quote recorded text; the
    /// CLI's `list` already surfaces it - the browser keeps the same
    /// policy).
    pub title: Option<String>,
    /// Group label, when set.
    pub group: Option<String>,
    /// Wall-clock start, Unix ms.
    pub started_unix_ms: u64,
    /// Total duration, when finalized.
    pub duration_ms: Option<u64>,
    /// How it was recorded.
    pub mode: Mode,
    /// Whether the content files are encrypted at rest. The browser never
    /// shows decrypted content in the list; this only renders a badge.
    pub encrypted: bool,
    /// Lifecycle state.
    pub state: Lifecycle,
    /// The recorded shell, when known.
    pub shell: Option<String>,
    /// The Git repository name, when captured (sanitized, not a path).
    pub git_repo: Option<String>,
    /// User tags (sorted; see [`crate::tags`]).
    pub tags: Vec<String>,
    /// Why the tags could not be read, when that is the case.
    pub tags_error: Option<String>,
}

impl SessionSummary {
    /// The summary for one listed session. Corrupt session *directories*
    /// (a removed store entry) simply do not appear: `Session::list`
    /// already skips meta files it cannot parse.
    pub fn from_meta(id: &str, m: &Meta) -> Result<Self> {
        let dir = sessions_dir().join(id);
        let encrypted = dir.join(crate::encryption::ENCRYPTED_SIDECAR).exists();
        let (tags, tags_error) = match crate::tags::read_tags_in(&dir) {
            Ok(t) => (t, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        Ok(Self {
            id: m.id.clone(),
            title: m.title.clone(),
            group: m.group.clone(),
            started_unix_ms: m.started_unix_ms,
            duration_ms: m.duration_ms,
            mode: m.mode,
            encrypted,
            state: m.state(),
            shell: m.shell.clone(),
            git_repo: m.git.as_ref().map(|g| g.repo.clone()),
            tags,
            tags_error,
        })
    }
}

/// How the list is ordered: newest first (default) or oldest first. The
/// tie-break on `id` keeps pagination deterministic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    /// Most recently started first.
    #[default]
    Newest = 0,
    /// Oldest first.
    Oldest,
}

/// Query parameters for one page of the list.
#[derive(Debug, Clone, Default)]
pub struct ListOptions {
    /// Case-insensitive substring over id, title, group, shell and repo.
    pub q: Option<String>,
    /// Restrict to one recording mode.
    pub mode: Option<Mode>,
    /// Restrict to encrypted / plaintext.
    pub encrypted: Option<bool>,
    /// Restrict to one lifecycle state.
    pub status: Option<Lifecycle>,
    /// Restrict to sessions carrying every one of these tags.
    pub tags: Vec<String>,
    /// Restrict to sessions started at or after this instant (Unix ms).
    pub from_unix_ms: Option<u64>,
    /// Restrict to sessions started at or before this instant (Unix ms).
    pub to_unix_ms: Option<u64>,
    /// Newest-first (default) or oldest-first.
    pub sort: SortOrder,
    /// 1-based page index.
    pub page: u32,
    /// Rows per page (capped at [`MAX_PAGE_SIZE`]).
    pub page_size: u32,
}

/// The hard cap on a page, so a large store stays responsive.
pub const MAX_PAGE_SIZE: u32 = 200;
/// The default page size.
pub const DEFAULT_PAGE_SIZE: u32 = 50;

/// One page of the list, with deterministic totals for pagination.
#[derive(Debug, Clone, Serialize)]
pub struct ListPage {
    /// The sessions on this page, in sort order.
    pub items: Vec<SessionSummary>,
    /// How many sessions match the filters, across all pages.
    pub total: usize,
    /// The page number served (1-based, after clamping).
    pub page: u32,
    /// The effective page size (capped, defaulted).
    pub page_size: u32,
    /// Total pages for the current filter set.
    pub total_pages: u32,
}

/// List sessions with filters and pagination.
///
/// Reads only `meta.json` (plus a sidecar stat for the encryption badge),
/// so it is cheap on large stores and never touches encrypted content.
pub fn list_sessions(opts: &ListOptions) -> Result<ListPage> {
    let page_size = opts.page_size.clamp(1, MAX_PAGE_SIZE);
    let page = opts.page.clamp(1, u32::MAX);
    let needle = opts.q.as_deref().map(|q| q.to_lowercase()).filter(|q| !q.is_empty());

    let metas = Session::list()?;
    let mut rows: Vec<SessionSummary> =
        metas.iter().filter_map(|m| SessionSummary::from_meta(&m.id, m).ok()).collect();

    // Filter.
    if let Some(mode) = opts.mode {
        rows.retain(|s| s.mode == mode);
    }
    if let Some(enc) = opts.encrypted {
        rows.retain(|s| s.encrypted == enc);
    }
    if let Some(status) = opts.status {
        rows.retain(|s| s.state == status);
    }
    if !opts.tags.is_empty() {
        let want =
            opts.tags.iter().map(|t| crate::tags::normalize_tag(t)).collect::<Result<Vec<_>>>()?;
        // A row whose tags could not be read is kept: it cannot be proven
        // not to match, and it must stay visible with its warning.
        rows.retain(|s| s.tags_error.is_some() || want.iter().all(|t| s.tags.contains(t)));
    }
    if let Some(f) = opts.from_unix_ms {
        rows.retain(|s| s.started_unix_ms >= f);
    }
    if let Some(t) = opts.to_unix_ms {
        rows.retain(|s| s.started_unix_ms <= t);
    }
    if let Some(needle) = &needle {
        rows.retain(|s| {
            let hay = [
                s.id.as_str(),
                s.title.as_deref().unwrap_or(""),
                s.group.as_deref().unwrap_or(""),
                s.shell.as_deref().unwrap_or(""),
                s.git_repo.as_deref().unwrap_or(""),
            ]
            .join("\u{1}");
            ci_find(&hay, needle).is_some()
        });
    }

    // Deterministic order: started, then id (never the unstable insertion
    // order of `Session::list` on a clock tie).
    rows.sort_by(|a, b| match opts.sort {
        SortOrder::Newest => {
            b.started_unix_ms.cmp(&a.started_unix_ms).then_with(|| b.id.cmp(&a.id))
        }
        SortOrder::Oldest => {
            a.started_unix_ms.cmp(&b.started_unix_ms).then_with(|| a.id.cmp(&b.id))
        }
    });

    let total = rows.len();
    let total_pages = total.div_ceil(page_size as usize) as u32;
    let page = if total_pages == 0 { 1 } else { page.min(total_pages) };
    let start = (page - 1) as usize * page_size as usize;
    let items = rows.iter().skip(start).take(page_size as usize).cloned().collect();

    Ok(ListPage { items, total, page, page_size, total_pages })
}

/// One chapter, for the detail panel.
#[derive(Debug, Clone, Serialize)]
pub struct ChapterInfo {
    /// The chapter title.
    pub title: String,
    /// Milliseconds since start.
    pub at_ms: u64,
    /// Where the chapter came from (automatic or manual).
    pub source: crate::event::ChapterSource,
}

/// The detail view for one session: metadata, structure, and a bounded
/// command preview. The preview is *raw*: the web layer must mask it with
/// the shared secret policy before responding.
#[derive(Debug, Clone, Serialize)]
pub struct SessionDetail {
    /// The list-view summary for this session.
    pub summary: SessionSummary,
    /// All chapters, in log order.
    pub chapters: Vec<ChapterInfo>,
    /// How many command events the session has.
    pub commands: usize,
    /// Total structured events.
    pub events: usize,
    /// The last 20 command texts (newest last). Mask before showing.
    pub commands_preview: Vec<String>,
}

/// The detail view for `id`. Errors when the session cannot be opened; a
/// session whose events are unreadable errors too (the detail panel must
/// not pretend a corrupt log is empty).
pub fn session_detail(id: &str) -> Result<SessionDetail> {
    let session = Session::open(id)?;
    let meta = session.read_meta()?;
    let summary = SessionSummary::from_meta(id, &meta)?;
    let events = session.read_events()?;
    let commands: Vec<Event> =
        events.iter().filter(|e| matches!(e, Event::Command { .. })).cloned().collect();
    let chapters = events
        .iter()
        .filter_map(|e| {
            if let Event::Chapter { at_ms, title, source } = e {
                Some(ChapterInfo { title: title.clone(), at_ms: *at_ms, source: *source })
            } else {
                None
            }
        })
        .collect();
    let commands_preview = commands
        .iter()
        .skip(commands.len().saturating_sub(20))
        .take(20)
        .map(|e| match e {
            Event::Command { command, .. } => command.clone(),
            _ => String::new(),
        })
        .collect();
    Ok(SessionDetail {
        summary,
        chapters,
        commands: commands.len(),
        events: events.len(),
        commands_preview,
    })
}

/// A raw search hit (the caller masks `text` with the secret policy).
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    /// `command` (a structured command event) or `output` (the raw cast).
    pub kind: &'static str,
    /// The matching session.
    pub session: String,
    /// Milliseconds since start (commands only; 0 for output hits).
    pub at_ms: u64,
    /// The matched text, unmasked.
    pub text: String,
}

/// The result of a store-wide search, including sessions that had to be
/// skipped (unreadable) so the caller can be transparent about coverage.
#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    /// Matches, in store order.
    pub hits: Vec<SearchHit>,
    /// Sessions that could not be read and were skipped.
    pub skipped: Vec<String>,
}

/// Case-insensitive substring search over command events and, for
/// video sessions, the raw cast. Reuses the same logic the CLI's
/// `search` uses; the difference is that this returns structured hits
/// instead of printing them.
pub fn search(query: &str, only: Option<&str>) -> Result<SearchResult> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return Ok(SearchResult { hits: Vec::new(), skipped: Vec::new() });
    }
    let metas = Session::list()?;
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for m in &metas {
        if let Some(only) = only
            && only != m.id.as_str()
        {
            continue;
        }
        // An unreadable or removed session must not break a global search.
        let sess = match Session::open(&m.id) {
            Ok(s) => s,
            Err(_) => {
                skipped.push(m.id.clone());
                continue;
            }
        };
        // A session whose content cannot be read is reported as skipped,
        // never silently left unsearched; readable content still counts.
        let mut unreadable = false;
        match sess.read_events() {
            Ok(events) => {
                for e in &events {
                    if let Event::Command { at_ms, command, .. } = e
                        && ci_find(command, &needle).is_some()
                    {
                        hits.push(SearchHit {
                            kind: "command",
                            session: m.id.clone(),
                            at_ms: *at_ms,
                            text: command.clone(),
                        });
                    }
                }
            }
            Err(_) => unreadable = true,
        }
        if m.video {
            match sess.read_cast_text() {
                Ok(cast) => {
                    if ci_find(&cast, &needle).is_some() {
                        // Mask the whole text *before* truncating: an
                        // excerpt cut first can hide the context the
                        // detectors need. Matching above stays raw.
                        let safe = mask_rules(&cast, &secret_rules()).0;
                        hits.push(SearchHit {
                            kind: "output",
                            session: m.id.clone(),
                            at_ms: 0,
                            text: excerpt(&safe, &needle),
                        });
                    }
                }
                Err(_) => unreadable = true,
            }
        }
        if unreadable && !skipped.iter().any(|id| id == &m.id) {
            skipped.push(m.id.clone());
        }
    }
    Ok(SearchResult { hits, skipped })
}

/// Case-insensitive substring search that returns the match start as a
/// byte offset into `hay` (Unicode-aware: lowercasing can change lengths,
/// so the offset is mapped back to the original text).
fn ci_find(hay: &str, needle_lower: &str) -> Option<usize> {
    if needle_lower.is_empty() {
        return Some(0);
    }
    let mut low = String::with_capacity(hay.len());
    // offsets[i] = the byte offset in `hay` of lowercased byte i.
    let mut offsets: Vec<usize> = Vec::with_capacity(hay.len());
    for (i, ch) in hay.char_indices() {
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let enc = lc.encode_utf8(&mut buf);
            offsets.extend(std::iter::repeat_n(i, enc.len()));
            low.push_str(enc);
        }
    }
    let pos = low.find(needle_lower)?;
    offsets.get(pos).copied()
}

/// A short, context-padded excerpt around the first match (char-safe).
pub fn excerpt(hay: &str, needle: &str) -> String {
    let start = ci_find(hay, needle).unwrap_or(0);
    let lo = start.saturating_sub(20);
    let hi = (start + needle.len() + 40).min(hay.len());
    let (lo, hi) = (floor_char_boundary(hay, lo), ceil_char_boundary(hay, hi));
    let hi = hi.min(hay.len());
    format!("…{}…", &hay[lo..hi])
}

fn floor_char_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Parse a mode filter value (`wrapper`/`tmux`/`journal`).
pub fn parse_mode(s: &str) -> Result<Mode> {
    serde_json::from_str(&format!("{s:?}")).map_err(|e| CoreError::Other(e.to_string()))
}

/// Parse a lifecycle filter value (`recording`, `finalized`, …).
pub fn parse_lifecycle(s: &str) -> Result<Lifecycle> {
    serde_json::from_str(&format!("{s:?}")).map_err(|e| CoreError::Other(e.to_string()))
}

/// Where session directories live (exposed for the web layer's tests).
pub fn store_sessions_dir() -> PathBuf {
    sessions_dir()
}

/// Open a session directory directly (re-exported for the web layer,
/// which serves staged/out-of-store copies).
pub fn open_session_dir(dir: &Path) -> Result<Session> {
    Session::open_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{new_session_id, now_unix_ms};

    /// A session tagged with a unique `token` title so parallel tests in
    /// the shared store cannot contaminate a filter's result set.
    fn tagged(encrypted: bool, token: &str) -> (String, Meta) {
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: None,
            title: Some(token.to_string()),
            group: None,
            event_schema: None,
            git: None,
        };
        let id = m.id.clone();
        if encrypted {
            Session::create_encrypted(&m).unwrap()
        } else {
            Session::create(&m).unwrap()
        };
        (id, m)
    }

    fn unique() -> String {
        // A per-process counter keeps parallel tests from sharing a token
        // (the wall clock alone can repeat within a millisecond).
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("sdoc-browse-{}-{}-{n}", std::process::id(), now_unix_ms())
    }

    #[test]
    fn list_is_well_formed_even_when_empty() {
        // A filter nothing in the store can satisfy is empty (or not, if a
        // parallel test races it - the shape must still hold).
        let page =
            list_sessions(&ListOptions { q: Some(unique()), page_size: 10, ..Default::default() })
                .unwrap();
        assert_eq!(page.total_pages, page.total.div_ceil(10) as u32, "pages must match total");
        assert!(page.items.len() <= 10, "a page never exceeds its size");
        if page.total == 0 {
            assert_eq!(page.page, 1, "an empty list still reports page 1");
            assert_eq!(page.total_pages, 0);
        }
    }

    #[test]
    fn pagination_is_deterministic_and_stable() {
        let t = unique();
        let mut created = Vec::new();
        for i in 0..7 {
            let (id, _m) = tagged(false, &format!("{t}-{i}"));
            created.push(id);
        }
        // Exactly the tagged sessions: 7 rows, page size 3 -> 3 pages.
        for p in 1..=3u32 {
            let page = list_sessions(&ListOptions {
                q: Some(t.clone()),
                page: p,
                page_size: 3,
                ..Default::default()
            })
            .unwrap();
            assert_eq!(page.total, 7, "page {p} must see all 7");
            assert_eq!(page.total_pages, 3, "page {p}");
            assert_eq!(page.page, p);
            assert_eq!(page.items.len(), if p == 3 { 1 } else { 3 });
        }
        // The first page is stable across repeated reads (clock ties on
        // `started_unix_ms` break by id, never by read order).
        let read = |p: u32| {
            list_sessions(&ListOptions {
                q: Some(t.clone()),
                page: p,
                page_size: 3,
                ..Default::default()
            })
            .unwrap()
            .items
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>()
        };
        let first = read(1);
        assert_eq!(first, read(1), "the same page is identical on re-read");
        for id in &created {
            Session::open(id).ok().map(|s| s.remove().ok());
        }
    }

    #[test]
    fn filters_narrow_the_list() {
        let t = unique();
        let (plain_id, _) = tagged(false, &format!("{t}-plain"));
        let (enc_id, _) = tagged(true, &format!("{t}-enc"));

        let page = list_sessions(&ListOptions {
            q: Some(t.clone()),
            encrypted: Some(false),
            ..Default::default()
        })
        .unwrap();
        assert!(
            page.items.iter().any(|s| s.id == plain_id),
            "the plaintext session matches the plaintext filter"
        );
        assert!(
            !page.items.iter().any(|s| s.id == enc_id),
            "an encrypted session must not match encrypted=false"
        );
        assert!(
            page.items.iter().all(|s| s.title.as_deref().unwrap_or("").starts_with(&t)),
            "only tagged sessions match the q filter"
        );

        let page = list_sessions(&ListOptions {
            q: Some(t.clone()),
            mode: Some(Mode::Wrapper),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(page.total, 2, "both fixtures are wrapper mode");

        for id in [plain_id, enc_id] {
            Session::open(&id).ok().map(|s| s.remove().ok());
        }
    }

    #[test]
    fn detail_reports_structure_and_preview() {
        let t = unique();
        let (id, _m) = tagged(false, &t);
        let s = Session::open(&id).unwrap();
        s.append_event(&Event::Chapter {
            at_ms: 5,
            title: "setup".into(),
            source: crate::event::ChapterSource::Manual,
        })
        .unwrap();
        s.append_event(&Event::Command {
            at_ms: 10,
            seq: 1,
            exit_code: 0,
            command: "ls -la".into(),
        })
        .unwrap();
        let d = session_detail(&id).unwrap();
        assert_eq!(d.chapters.len(), 1);
        assert_eq!(d.commands, 1);
        assert_eq!(d.commands_preview, vec!["ls -la"]);
        // The summary tracks the *live* meta, not the pre-event snapshot.
        assert_eq!(d.summary.id, id);
        assert_eq!(d.summary.state, Session::open(&id).unwrap().read_meta().unwrap().state());
        s.remove().ok();
    }

    #[test]
    fn search_finds_commands_and_output() {
        let t = unique();
        let (id, _) = tagged(false, &t);
        let s = Session::open(&id).unwrap();
        s.append_event(&Event::Command {
            at_ms: 1,
            seq: 1,
            exit_code: 0,
            command: format!("cargo test {t}"),
        })
        .unwrap();
        s.write_cast_text(&format!("[0.0, \"o\", \"needle {t} here\"]\n")).unwrap();
        let res = search(t.as_str(), None).unwrap();
        assert!(
            res.hits.iter().any(|h| h.kind == "output"),
            "the cast output must match: {:?}",
            res.hits
        );
        assert!(
            res.hits.iter().any(|h| h.kind == "command"),
            "the command event must match: {:?}",
            res.hits
        );
        s.remove().ok();
    }

    #[test]
    fn a_corrupt_session_directory_is_skipped_not_fatal() {
        // A session directory whose meta.json is unreadable JSON is skipped
        // by Session::list; the store-wide operations must not trip on it.
        let dir = sessions_dir().join(format!("zz-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        std::fs::write(dir.join("meta.json"), b"{not json").ok();
        let t = unique();
        let res = search(t.as_str(), None).unwrap();
        assert!(
            !res.hits.iter().any(|h| h.session.starts_with("zz-corrupt-")),
            "a corrupt session cannot produce a hit"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn filter_values_parse_and_directories_open() {
        assert_eq!(parse_mode("wrapper").unwrap(), Mode::Wrapper);
        assert!(parse_mode("not-a-mode").is_err(), "unknown modes are an error");
        assert_eq!(parse_lifecycle("finalized").unwrap(), Lifecycle::Finalized);
        assert!(parse_lifecycle("not-a-state").is_err(), "unknown states are an error");
        assert!(store_sessions_dir().ends_with("sessions"));
        let t = unique();
        let (id, _) = tagged(false, &t);
        let dir = Session::open(&id).unwrap().dir().to_path_buf();
        assert_eq!(open_session_dir(&dir).unwrap().id(), id);
        Session::open(&id).ok().map(|s| s.remove().ok());
    }

    #[test]
    fn list_filters_by_state_and_sorts_oldest_first() {
        let t = unique();
        let (id, _) = tagged(false, &t);
        let page = list_sessions(&ListOptions {
            q: Some(t.clone()),
            sort: SortOrder::Oldest,
            page_size: 0,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(page.page_size, 1, "a page size of 0 clamps to 1");
        let state = page.items[0].state;
        let page = list_sessions(&ListOptions {
            q: Some(t.clone()),
            status: Some(state),
            sort: SortOrder::Oldest,
            ..Default::default()
        })
        .unwrap();
        assert!(page.items.iter().all(|s| s.state == state));
        assert!(page.items.iter().any(|s| s.id == id));
        Session::open(&id).ok().map(|s| s.remove().ok());
    }

    #[test]
    fn search_ignores_empty_needles_and_honors_only() {
        let r = search("", None).unwrap();
        assert!(r.hits.is_empty() && r.skipped.is_empty(), "an empty needle matches nothing");
        let t = unique();
        let (keep, _) = tagged(false, &t);
        let (skip, _) = tagged(false, &t);
        for id in [&keep, &skip] {
            Session::open(id)
                .unwrap()
                .append_event(&Event::Command {
                    at_ms: 1,
                    seq: 1,
                    command: format!("run {t}"),
                    exit_code: 0,
                })
                .unwrap();
        }
        let res = search(&t, Some(&keep)).unwrap();
        assert!(!res.hits.is_empty());
        assert!(res.hits.iter().all(|h| h.session == keep), "{:?}", res.hits);
        for id in [keep, skip] {
            Session::open(&id).ok().map(|s| s.remove().ok());
        }
    }

    #[test]
    fn preview_shows_the_most_recent_commands() {
        let t = unique();
        let (id, _) = tagged(false, &t);
        let s = Session::open(&id).unwrap();
        for i in 0..21u64 {
            s.append_event(&Event::Command {
                at_ms: i,
                seq: i + 1,
                command: format!("cmd-{i:02}"),
                exit_code: 0,
            })
            .unwrap();
        }
        let d = session_detail(&id).unwrap();
        assert_eq!(d.commands_preview.len(), 20);
        assert_eq!(d.commands_preview[0], "cmd-01", "the oldest command is dropped");
        assert_eq!(d.commands_preview[19], "cmd-20", "the newest command is kept");
        s.remove().ok();
    }

    #[test]
    fn unreadable_content_is_reported_as_skipped() {
        let t = unique();
        let (id, _) = tagged(false, &t);
        let s = Session::open(&id).unwrap();
        s.append_event(&Event::Command {
            at_ms: 1,
            seq: 1,
            command: format!("searchable {t}"),
            exit_code: 0,
        })
        .unwrap();
        std::fs::write(s.events_path(), b"{not json\n").unwrap();
        let r = search(&t, Some(&id)).unwrap();
        assert!(r.skipped.contains(&id), "an unsearched session is reported: {:?}", r.skipped);
        s.remove().ok();
    }

    #[test]
    fn output_previews_are_masked_before_truncation() {
        let t = unique();
        let (id, _) = tagged(false, &t);
        let s = Session::open(&id).unwrap();
        let token = format!("ghp_{}{}", "a".repeat(18), "0".repeat(18));
        s.write_cast_text(&format!(
            "{{\"version\":2,\"width\":40,\"height\":8}}\n[0.0, \"o\", \"{token} {t}\"]\n"
        ))
        .unwrap();
        let needle = &token[token.len() - 20..];
        let r = search(needle, Some(&id)).unwrap();
        let out = r.hits.iter().find(|h| h.kind == "output").expect("cast hit");
        assert!(out.text.contains("***"), "the policy is applied: {}", out.text);
        assert!(!out.text.contains(&token[..20]), "no secret in the preview: {}", out.text);
        s.remove().ok();
    }

    #[test]
    fn search_is_case_insensitive_beyond_ascii() {
        let t = unique();
        let (id, _) = tagged(false, &format!("{t}-Équipe"));
        let page =
            list_sessions(&ListOptions { q: Some(format!("{t}-équipe")), ..Default::default() })
                .unwrap();
        assert!(page.items.iter().any(|s| s.id == id), "Unicode case must match");
        Session::open(&id).ok().map(|s| s.remove().ok());
    }

    #[test]
    fn excerpt_is_char_safe_at_multibyte_boundaries() {
        let hay = format!("{}needle{}", "é".repeat(30), "ü".repeat(30));
        let e = excerpt(&hay, "needle");
        assert!(e.contains("needle"), "{e}");
        assert!(e.starts_with('…') && e.ends_with('…'), "{e}");
    }
}
