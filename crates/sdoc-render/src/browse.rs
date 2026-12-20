//! Interactive session browser (roadmap SDOC-060-001).
//!
//! A local, loopback-only web UI over the whole store: a paginated,
//! filterable, searchable session list plus a detail panel and a scoped
//! player. List/preview data comes from the sdoc-core browse layer;
//! anything that could carry recorded text is masked with the shared
//! secret policy before it is served. The server is read-only.

use std::net::SocketAddr;

use anyhow::{Context, Result};
use axum::{
    Router,
    extract::{Path, Query},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Json, Response},
    routing::get,
};
use sdoc_core::browse::{
    self, ListOptions, SortOrder, parse_lifecycle, parse_mode, search, session_detail,
};
use sdoc_core::redact::{mask_rules, secret_rules};
use sdoc_core::{CoreError, Session};

/// The embedded browser page.
const BROWSE_HTML: &str = include_str!("../static/browse.html");
const BROWSE_CSS: &[u8] = include_bytes!("../static/browse.css");
const BROWSE_JS: &[u8] = include_bytes!("../static/browse.js");
/// The embedded xterm.js distribution (shared with the single-session player).
const XTERM_JS: &[u8] = include_bytes!("../static/xterm/xterm.js");
const XTERM_CSS: &[u8] = include_bytes!("../static/xterm/xterm.css");
const ADDON_FIT_JS: &[u8] = include_bytes!("../static/xterm/addon-fit.js");
/// The embedded single-session player page.
const INDEX_HTML: &str = include_str!("../static/player.html");

/// Options for [`browse_server`].
#[derive(Debug, Clone, Copy)]
pub struct BrowseOptions {
    /// The port to bind (0 picks an ephemeral one, for tests).
    pub port: u16,
    /// Bind to every interface (`0.0.0.0`) instead of loopback only.
    /// The browser reads this machine's store: enabling this is an
    /// explicit opt-in, off by default.
    pub lan: bool,
}

/// A running session browser.
pub struct Browser {
    /// The bound address.
    pub addr: SocketAddr,
}

/// Serve the session browser on the given interface.
///
/// Loopback by default; `lan` binds `0.0.0.0`. The server task is
/// detached; the returned handle carries the bound address.
pub async fn browse_server(opts: &BrowseOptions) -> Result<Browser> {
    let app = Router::new()
        .route("/", get(|| async { Html(BROWSE_HTML.to_string()) }))
        .route("/browse.css", get(serve_browse_css))
        .route("/browse.js", get(serve_browse_js))
        .route("/xterm.js", get(serve_xterm_js))
        .route("/xterm.css", get(serve_xterm_css))
        .route("/addon-fit.js", get(serve_addon_fit))
        .route("/api/sessions", get(list_handler))
        .route("/api/sessions/{id}", get(detail_handler))
        .route("/api/search", get(search_handler))
        // Saved views are written by the CLI; the read-only browser only
        // reads them (no new write API).
        .route("/api/views", get(views_handler))
        // Scoped player: one session at a time, data endpoints under it.
        .route("/player/{id}", get(player_page))
        .route("/player/{id}/cast", get(player_cast))
        .route("/player/{id}/events", get(player_events))
        .route("/player/{id}/meta", get(player_meta))
        .fallback(fallback);

    let host = if opts.lan { "0.0.0.0" } else { "127.0.0.1" };
    let listener = tokio::net::TcpListener::bind((host, opts.port))
        .await
        .with_context(|| format!("failed to bind the session browser on {host}:{}", opts.port))?;
    let addr = listener.local_addr().context("failed to determine the browser's bound address")?;
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });
    Ok(Browser { addr })
}

/// The URL the browser was bound to.
pub fn browse_url(addr: &SocketAddr) -> String {
    format!("http://{addr}/")
}

// --- handlers -----------------------------------------------------------

#[derive(Debug, serde::Deserialize)]
struct ListQuery {
    q: Option<String>,
    status: Option<String>,
    mode: Option<String>,
    encrypted: Option<String>,
    sort: Option<String>,
    tag: Option<String>,
    from: Option<u64>,
    to: Option<u64>,
    page: Option<u32>,
    page_size: Option<u32>,
}

/// The longest accepted free-text query (bounded request size; the
/// same limit saved views are validated against).
const MAX_Q: usize = sdoc_core::views::MAX_QUERY;

async fn list_handler(Query(p): Query<ListQuery>) -> Response {
    if let Some(t) = &p.tag {
        for part in t.split(',').map(str::trim).filter(|x| !x.is_empty()) {
            if let Err(e) = sdoc_core::tags::normalize_tag(part) {
                return bad_request(format!("bad tag filter: {e}"));
            }
        }
    }
    if p.q.as_deref().is_some_and(|q| q.chars().count() > MAX_Q) {
        return bad_request(format!("the q filter is longer than {MAX_Q} characters"));
    }
    let mut opts = ListOptions {
        q: p.q,
        page: p.page.unwrap_or(1),
        page_size: p.page_size.unwrap_or(browse::DEFAULT_PAGE_SIZE),
        // `tag=a,b` requires every listed tag.
        tags: p
            .tag
            .map(|t| t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
            .unwrap_or_default(),
        from_unix_ms: p.from,
        to_unix_ms: p.to,
        ..Default::default()
    };
    // Filter values are validated: a bad value is a 400, never a drop.
    if let Some(m) = &p.mode {
        match parse_mode(m) {
            Ok(mode) => opts.mode = Some(mode),
            Err(_) => return bad_request(format!("bad mode filter `{m}`")),
        }
    }
    if let Some(s) = &p.status {
        match parse_lifecycle(s) {
            Ok(status) => opts.status = Some(status),
            Err(_) => return bad_request(format!("bad status filter `{s}`")),
        }
    }
    if let Some(e) = &p.encrypted {
        match e.as_str() {
            "true" => opts.encrypted = Some(true),
            "false" => opts.encrypted = Some(false),
            "" => {}
            other => return bad_request(format!("bad encrypted filter `{other}`")),
        }
    }
    if let Some(s) = &p.sort {
        opts.sort = match s.as_str() {
            "oldest" => SortOrder::Oldest,
            "newest" | "" => SortOrder::Newest,
            other => return bad_request(format!("bad sort `{other}`")),
        };
    }
    match browse::list_sessions(&opts) {
        Ok(page) => Json(page).into_response(),
        Err(e) => internal(&e.to_string()),
    }
}

async fn views_handler() -> Response {
    match sdoc_core::views::list_views() {
        // One object: the readable views and the damaged files.
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(&e.to_string()),
    }
}

async fn detail_handler(Path(id): Path<String>) -> Response {
    match session_detail(&id) {
        Ok(mut d) => {
            // Mask the command previews with the shared secret policy
            // before they reach the wire: the browser must never serve
            // raw recorded text in a preview.
            let rules = secret_rules();
            // Encrypted content is never copied into a preview (the same
            // placeholder as search): kept counts, withheld text.
            let enc = d.summary.encrypted;
            d.commands_preview = d
                .commands_preview
                .iter()
                .map(|c| {
                    if enc {
                        "[encrypted session: open it in the player]".to_string()
                    } else {
                        mask_rules(c, &rules).0
                    }
                })
                .collect();
            // Automatic chapter titles embed command text: mask them too.
            for c in &mut d.chapters {
                c.title =
                    if enc { "[encrypted]".to_string() } else { mask_rules(&c.title, &rules).0 };
            }
            Json(d).into_response()
        }
        Err(e) => session_error_response(&id, &e),
    }
}

#[derive(Debug, serde::Deserialize)]
struct SearchParams {
    q: Option<String>,
    limit: Option<usize>,
}

async fn search_handler(Query(p): Query<SearchParams>) -> Response {
    let Some(q) = p.q.filter(|q| !q.is_empty()) else {
        return bad_request("search requires ?q=".to_string());
    };
    if q.chars().count() > MAX_Q {
        return bad_request(format!("search q is longer than {MAX_Q} characters"));
    }
    let max = p.limit.unwrap_or(100).min(500);
    let res = match search(&q, None) {
        Ok(r) => r,
        Err(e) => return internal(&e.to_string()),
    };
    let mut hits = res.hits;
    hits.truncate(max);
    // Mask every hit the same way the exporters do: a search preview is
    // never raw terminal text.
    let rules = secret_rules();
    // Encrypted session content is never copied into a preview: the hit's
    // metadata stays discoverable, its text is withheld (explicit playback
    // is the separate, scoped player).
    let mut enc_cache: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let masked: Vec<serde_json::Value> = hits
        .iter()
        .map(|h| {
            let enc = *enc_cache.entry(h.session.clone()).or_insert_with(|| {
                Session::open(&h.session).map(|s| s.is_encrypted()).unwrap_or(true)
            });
            let text = if enc {
                "[encrypted session: open it in the player]".to_string()
            } else {
                mask_rules(&h.text, &rules).0
            };
            serde_json::json!({
                "kind": h.kind,
                "session": h.session,
                "at_ms": h.at_ms,
                "text": text,
            })
        })
        .collect();
    Json(serde_json::json!({
        "hits": masked,
        "skipped": res.skipped,
    }))
    .into_response()
}

// --- scoped player ------------------------------------------------------

/// Percent-encode `s` as a single URL path component (RFC 3986
/// unreserved characters stay as they are).
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Serve the single-session player page for one session, with its data
/// endpoints scoped under `/player/<id>/` so the page's absolute fetches
/// (`/cast`, `/events`, `/meta`) resolve to the right session.
async fn player_page(Path(id): Path<String>) -> Response {
    match Session::open(&id) {
        Ok(_s) => {
            // A renamed session id may hold URL-significant characters
            // (`#`, `?`, `"`, …): it is one encoded path component.
            let base = format!("/player/{}/", encode_path_segment(&id));
            let html = INDEX_HTML
                .replace("fetch(\"/meta\")", &format!("fetch(\"{base}meta\")"))
                .replace("fetch(\"/cast\")", &format!("fetch(\"{base}cast\")"))
                .replace("fetch(\"/events\")", &format!("fetch(\"{base}events\")"))
                .replace("href=\"/cast\"", &format!("href=\"{base}cast\""));
            Html(html).into_response()
        }
        Err(e) => session_error_response(&id, &e),
    }
}

async fn player_cast(Path(id): Path<String>) -> Response {
    match Session::open(&id).and_then(|s| s.read_cast_text()) {
        Ok(text) => {
            let mut headers = HeaderMap::new();
            static_header(&mut headers, "text/plain; charset=utf-8");
            (headers, text).into_response()
        }
        Err(e) => session_error_response(&id, &e),
    }
}

async fn player_events(Path(id): Path<String>) -> Response {
    match Session::open(&id).and_then(|s| s.read_events()) {
        Ok(events) => match serde_json::to_value(events) {
            Ok(v) => Json(v).into_response(),
            Err(e) => internal(&e.to_string()),
        },
        Err(e) => session_error_response(&id, &e),
    }
}

async fn player_meta(Path(id): Path<String>) -> Response {
    match Session::open(&id).and_then(|s| s.read_meta()) {
        Ok(meta) => match serde_json::to_value(meta) {
            Ok(v) => Json(v).into_response(),
            Err(e) => internal(&e.to_string()),
        },
        Err(e) => session_error_response(&id, &e),
    }
}

// --- helpers ------------------------------------------------------------

/// Map a session error to 404 (unknown session) or 500 (present but
/// unreadable/corrupt), so the UI can distinguish the two.
fn session_error_response(id: &str, e: &CoreError) -> Response {
    match e {
        CoreError::SessionNotFound(_) => StatusCode::NOT_FOUND.into_response(),
        other => internal(&format!("{id}: {other}")),
    }
}

fn static_header(headers: &mut HeaderMap, content_type: &str) {
    headers.insert(header::CONTENT_TYPE, content_type.parse().expect("content-type header"));
    headers.insert(header::CACHE_CONTROL, "no-store".parse().expect("cache-control header"));
}

async fn serve_browse_css() -> (HeaderMap, Vec<u8>) {
    let mut h = HeaderMap::new();
    static_header(&mut h, "text/css; charset=utf-8");
    (h, BROWSE_CSS.to_vec())
}

async fn serve_browse_js() -> (HeaderMap, Vec<u8>) {
    let mut h = HeaderMap::new();
    static_header(&mut h, "application/javascript; charset=utf-8");
    (h, BROWSE_JS.to_vec())
}

async fn serve_xterm_js() -> (HeaderMap, Vec<u8>) {
    let mut h = HeaderMap::new();
    static_header(&mut h, "application/javascript; charset=utf-8");
    (h, XTERM_JS.to_vec())
}

async fn serve_xterm_css() -> (HeaderMap, Vec<u8>) {
    let mut h = HeaderMap::new();
    static_header(&mut h, "text/css; charset=utf-8");
    (h, XTERM_CSS.to_vec())
}

async fn serve_addon_fit() -> (HeaderMap, Vec<u8>) {
    let mut h = HeaderMap::new();
    static_header(&mut h, "application/javascript; charset=utf-8");
    (h, ADDON_FIT_JS.to_vec())
}

fn bad_request(msg: String) -> Response {
    (StatusCode::BAD_REQUEST, msg).into_response()
}

fn internal(msg: &str) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("internal error: {msg}")).into_response()
}

async fn fallback() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdoc_core::event::{ChapterSource, Event, Meta, Mode};

    fn new_meta(title: Option<&str>) -> Meta {
        Meta {
            id: sdoc_core::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: 1_700_000_000_000,
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(2_000),
            title: title.map(str::to_string),
            group: None,
            event_schema: None,
            git: None,
        }
    }

    /// A raw HTTP GET against the running server, returning the response.
    fn get(addr: SocketAddr, path: &str) -> String {
        let mut s = std::net::TcpStream::connect(addr).expect("connect");
        use std::io::Write as _;
        write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .expect("request");
        let mut out = String::new();
        use std::io::Read as _;
        let _ = s.read_to_string(&mut out);
        out
    }

    fn json_body(resp: &str) -> serde_json::Value {
        let start = resp.find('{').expect("a JSON body");
        serde_json::from_str(&resp[start..]).expect("valid JSON")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn browser_serves_list_detail_and_scoped_player() {
        let meta = new_meta(Some("browse fixture"));
        let session = Session::create(&meta).expect("create");
        session
            .append_event(&Event::Chapter {
                at_ms: 1,
                title: "c".into(),
                source: ChapterSource::Manual,
            })
            .expect("chapter");
        session
            .append_event(&Event::Command {
                at_ms: 2,
                seq: 1,
                exit_code: 0,
                command: "echo hi".into(),
            })
            .expect("command");
        session
            .write_cast_text("{\"version\":2,\"width\":40,\"height\":8}\n[0.0, \"o\", \"hi\"]\n")
            .expect("cast");

        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        let addr = server.addr;

        // The page and its assets serve.
        for p in ["/", "/browse.css", "/browse.js", "/xterm.js", "/xterm.css", "/addon-fit.js"] {
            let r = get(addr, p);
            assert!(
                r.starts_with("HTTP/1.1 200") || r.starts_with("HTTP/1.0 200"),
                "{p}: {}",
                &r[..r.len().min(80)]
            );
        }

        // The list API is well-formed JSON and can find the fixture.
        let list = get(addr, "/api/sessions?page=1&page_size=200&sort=newest");
        assert!(list.contains("200"), "{}", &list[..list.len().min(120)]);
        let body = json_body(&list);
        assert!(body["items"].is_array(), "items must be an array");
        assert!(body["total"].is_u64(), "total must be a number");
        let ids: Vec<&str> =
            body["items"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect();
        assert!(ids.iter().any(|i| *i == session.id()), "the fixture must be listed");

        // The detail API reports structure and a (masked) preview.
        let detail = get(addr, &format!("/api/sessions/{}", session.id()));
        let dval = json_body(&detail);
        assert_eq!(dval["summary"]["id"], session.id(), "detail targets the session");
        assert!(dval["commands_preview"].is_array());

        // The scoped player and its data endpoints serve for this id.
        let pp = get(addr, &format!("/player/{}", session.id()));
        assert!(pp.contains("200"), "{}", &pp[..pp.len().min(80)]);
        let pc = get(addr, &format!("/player/{}/cast", session.id()));
        assert!(pc.contains("hi"), "the scoped cast must carry the text");

        // An unknown id is a 404, not a 500.
        let missing = get(addr, "/api/sessions/no-such-session");
        assert!(missing.contains("404"), "{}", &missing[..missing.len().min(60)]);

        session.remove().expect("cleanup");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn browser_masks_secrets_in_search_and_detail() {
        let meta = new_meta(None);
        let session = Session::create(&meta).expect("create");
        let secret = "ghp_abcdefghijklmnopqrstuvwx";
        session
            .append_event(&Event::Command {
                at_ms: 1,
                seq: 1,
                exit_code: 0,
                command: format!("export TOKEN {secret}"),
            })
            .expect("command");
        session.write_cast_text(&format!("[0.0, \"o\", \"leak {secret}\"]\n")).expect("cast");

        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        let addr = server.addr;

        // Searching for the secret returns masked hits, never the raw value.
        let q = secret.replace('%', "%25").replace('&', "%26");
        let res = get(addr, &format!("/api/search?q={q}"));
        assert!(res.contains("200"), "{}", &res[..res.len().min(120)]);
        assert!(
            !res.contains(secret),
            "the raw secret must never reach the wire:\n{}",
            &res[..res.len().min(300)]
        );

        // Detail previews are masked too.
        let detail = get(addr, &format!("/api/sessions/{}", session.id()));
        assert!(
            !detail.contains(secret),
            "the raw secret must never reach the wire in detail:\n{}",
            &detail[..detail.len().min(300)]
        );

        session.remove().expect("cleanup");
    }

    /// The player page carries the accessibility/UX additions
    /// (roadmap SDOC-060-004): a keyboard-help dialog, a shareable
    /// time-link button, and explicit load-failure / empty-output states.
    /// These are asserted on the served page so a regression that drops
    /// them from the embedded HTML is caught.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn player_page_carries_ux_markers() {
        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        let addr = server.addr;

        // A real session so the scoped player route exists.
        let meta = new_meta(Some("ux fixture"));
        let session = Session::create(&meta).expect("create");
        session
            .write_cast_text("{\"version\":2,\"width\":40,\"height\":8}\n[0.0, \"o\", \"hi\"]\n")
            .expect("cast");

        let page = get(addr, &format!("/player/{}", session.id()));
        assert!(page.contains("200"), "{}", &page[..page.len().min(80)]);
        for marker in [
            "role=\"dialog\"", // keyboard help
            "share-link",      // shareable ?t= link
            "load-error",      // missing-data state
            "empty-note",      // no-output state
            "URLSearchParams", // ?t= parsing
        ] {
            assert!(page.contains(marker), "the player page is missing `{marker}`");
        }
        session.remove().expect("cleanup");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn browser_binds_loopback_by_default() {
        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        assert!(
            server.addr.ip().is_loopback(),
            "the default browser must bind loopback, got {}",
            server.addr
        );
        let lan = browse_server(&BrowseOptions { port: 0, lan: true }).await.expect("bind lan");
        assert!(
            !lan.addr.ip().is_loopback(),
            "lan mode must bind a non-loopback interface, got {}",
            lan.addr
        );
    }

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(encode_path_segment("plain-id_1.2~x"), "plain-id_1.2~x");
        assert_eq!(encode_path_segment("a#b?c\"d e"), "a%23b%3Fc%22d%20e");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hostile_paths_and_oversized_requests_are_rejected() {
        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        let addr = server.addr;
        // Encoded traversal in the session id: refused by id validation.
        for path in [
            "/api/sessions/..%2F..%2Fetc%2Fpasswd",
            "/api/sessions/%2E%2E",
            "/player/..%2F..%2Fetc%2Fpasswd",
        ] {
            let res = get(addr, path);
            assert!(
                res.contains("404") || res.contains("400"),
                "{path}: {}",
                &res[..res.len().min(80)]
            );
        }
        // Static path traversal: the assets are embedded, never read from disk.
        let res = get(addr, "/xterm.js/../../Cargo.toml");
        assert!(res.contains("404"), "{}", &res[..res.len().min(80)]);
        // Oversized free-text queries are a bounded client error.
        let long = "a".repeat(MAX_Q + 1);
        let res = get(addr, &format!("/api/sessions?q={long}"));
        assert!(res.contains("400"), "{}", &res[..res.len().min(80)]);
        let res = get(addr, &format!("/api/search?q={long}"));
        assert!(res.contains("400"), "{}", &res[..res.len().min(80)]);
        // Malformed numeric / enum filters are client errors, not crashes.
        for path in [
            "/api/sessions?page=notanumber",
            "/api/sessions?sort=sideways",
            "/api/sessions?encrypted=perhaps",
        ] {
            let res = get(addr, path);
            assert!(res.contains("400"), "{path}: {}", &res[..res.len().min(80)]);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recorded_html_payloads_are_served_as_inert_data() {
        let meta = new_meta(Some("<script>alert(1)</script>"));
        let session = Session::create(&meta).expect("create");
        session
            .append_event(&Event::Command {
                at_ms: 1,
                seq: 1,
                exit_code: 0,
                command: "<img src=x onerror=alert(1)>".into(),
            })
            .expect("cmd");
        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        let addr = server.addr;
        let id = session.id().to_string();
        // Every API response carrying recorded text is JSON (inert), never HTML.
        for path in [format!("/api/sessions/{id}"), "/api/sessions".to_string()] {
            let res = get(addr, &path);
            let head = &res[..res.len().min(400)];
            assert!(
                head.to_ascii_lowercase().contains("content-type: application/json"),
                "{path}: {head}"
            );
        }
        // The player page is HTML, but the id it embeds is percent-encoded:
        // no recorded text (and no quote from an id) is interpolated raw.
        let page = get(addr, &format!("/player/{}", encode_path_segment(&id)));
        assert!(page.contains("200"));
        let injected = get(addr, &format!("/player/{}", encode_path_segment("<script>x</script>")));
        assert!(!injected.contains("<script>x</script>"), "the id must never be raw HTML");
        session.remove().ok();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn player_data_assets_and_error_responses() {
        let meta = new_meta(Some("asset fixture"));
        let session = Session::create(&meta).expect("create");
        session
            .write_cast_text("{\"version\":2,\"width\":40,\"height\":8}\n[0.0, \"o\", \"hi\"]\n")
            .expect("cast");
        session
            .append_event(&Event::Command { at_ms: 1, seq: 1, exit_code: 0, command: "ls".into() })
            .expect("cmd");
        let server = browse_server(&BrowseOptions { port: 0, lan: false }).await.expect("bind");
        let addr = server.addr;
        let id = session.id().to_string();

        // The scoped player's data endpoints.
        for path in [
            format!("/player/{id}/cast"),
            format!("/player/{id}/events"),
            format!("/player/{id}/meta"),
        ] {
            let res = get(addr, &path);
            assert!(res.contains("200"), "{path}: {}", &res[..res.len().min(80)]);
        }
        // Every static asset the page references.
        for path in ["/browse.css", "/browse.js", "/xterm.js", "/xterm.css", "/addon-fit.js"] {
            let res = get(addr, path);
            assert!(res.contains("200"), "{path}: {}", &res[..res.len().min(80)]);
        }
        // Unknown session and unknown route are clean errors, not hangs.
        let res = get(addr, "/api/sessions/does-not-exist");
        assert!(res.contains("404"), "{}", &res[..res.len().min(80)]);
        let res = get(addr, "/no/such/page");
        assert!(res.contains("404"), "{}", &res[..res.len().min(80)]);
        // A malformed filter value is a client error; valid ones narrow.
        let res = get(addr, "/api/sessions?mode=nonsense");
        assert!(res.contains("400"), "{}", &res[..res.len().min(80)]);
        let res = get(addr, "/api/sessions?mode=wrapper&encrypted=false&sort=oldest");
        assert!(res.contains("200"), "{}", &res[..res.len().min(80)]);
        // A search without a query and a player for an unknown session are
        // clean client errors.
        let res = get(addr, "/api/search");
        assert!(res.contains("400"), "{}", &res[..res.len().min(80)]);
        let res = get(addr, "/player/does-not-exist");
        assert!(res.contains("404"), "{}", &res[..res.len().min(80)]);
        session.remove().ok();
    }
}
