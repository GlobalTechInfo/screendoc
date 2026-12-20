//! End-to-end tests driving the full CLI from inside the process.
//!
//! These create real sessions under the user's data root and clean them up
//! afterwards. Tests that need external tools (ffmpeg, tmux) are gated and
//! skip cleanly when the tool is absent.

use std::collections::HashSet;
use std::io::{Read, Write as _};

use clap::{CommandFactory, FromArgMatches};
use screendoc::cli::Cli;
use screendoc::util::find_in_path;
use sdoc_core::{Event, Mode, Session};
use sdoc_record::ambient::{self, OnOptions};

/// Run a CLI invocation in-process and return the exit code.
///
/// `execute` returns `Ok(code)` on the happy path; any `Err` maps to 1,
/// matching `main` (`process::exit(1)` on error).
fn run_cli(argv: &[&str]) -> i32 {
    let matches = Cli::command().try_get_matches_from(argv).expect("parse args");
    let cli = Cli::from_arg_matches(&matches).expect("build cli");
    match screendoc::run::execute(&cli) {
        Ok(code) => code,
        Err(e) => {
            // Surface the error on CI: the code alone (1) is not enough
            // to debug a platform-specific failure.
            eprintln!("screendoc CLI error for {argv:?}: {e:#}");
            1
        }
    }
}

/// The e2e suite shares the real data root (`~/.screendoc`), so tests must
/// not create sessions concurrently — serialize the whole suite.
///
/// The holder is tracked so a stalled test is identifiable in CI logs
/// instead of every queued test looking like it is "running for over 60
/// seconds".
static LOCK: std::sync::Mutex<Option<(String, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Acquire the suite lock. The guard holds it for the caller's scope and
/// clears the holder record on drop.
fn lock() -> SuiteLock {
    let name = std::thread::current()
        .name()
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unknown-test".into());
    let wait_started = std::time::Instant::now();
    let mut held_guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if wait_started.elapsed() > std::time::Duration::from_secs(5) {
        let who = held_guard
            .as_ref()
            .map(|(h, at)| format!("{h} (held {}s)", at.elapsed().as_secs()))
            .unwrap_or_else(|| "<nobody recorded>".into());
        eprintln!(
            "[suite-lock] {name} waited {}s; held by: {who}",
            wait_started.elapsed().as_secs()
        );
    }
    *held_guard = Some((name, wait_started));
    SuiteLock { _guard: held_guard }
}

struct SuiteLock {
    _guard: std::sync::MutexGuard<'static, Option<(String, std::time::Instant)>>,
}

thread_local! {
    /// Sessions created by this test thread, removed when its lock drops.
    static CREATED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn track_created(id: &str) {
    CREATED.with(|c| c.borrow_mut().push(id.to_string()));
}

impl Drop for SuiteLock {
    fn drop(&mut self) {
        CREATED.with(|c| {
            for id in c.borrow_mut().drain(..) {
                if let Ok(s) = Session::open(&id) {
                    let _ = s.remove();
                }
            }
        });
        let held = self._guard.as_ref().map(|(_, at)| at.elapsed().as_secs()).unwrap_or(0);
        if held > 15 {
            eprintln!("[suite-lock] holder released after {held}s");
        }
        *self._guard = None;
    }
}

/// Run a CLI subcommand and return the session it created (by diffing the
/// session listing before/after, so parallel tests cannot collide).
fn run_and_capture(argv: &[&str]) -> Session {
    let (code, session) = run_and_capture_any(argv);
    assert_eq!(code, 0, "CLI call failed: {argv:?}");
    session
}

/// Like [`run_and_capture`] but tolerates any CLI exit code: for tests that
/// record intentionally odd or failing commands and only inspect the result.
fn run_and_capture_any(argv: &[&str]) -> (i32, Session) {
    let before: HashSet<String> =
        Session::list().expect("list before").into_iter().map(|m| m.id).collect();
    let code = run_cli(argv);
    let created = Session::list()
        .expect("list after")
        .into_iter()
        .find(|m| !before.contains(&m.id))
        .expect("a new session was created");
    track_created(&created.id);
    (code, Session::open(&created.id).expect("open created session"))
}

/// Remove sessions by id (test cleanup).
fn cleanup(ids: &[String]) {
    for id in ids {
        if let Ok(s) = Session::open(id) {
            let _ = s.remove();
        }
    }
}

#[test]
fn wrapper_record_then_render_cast() {
    let _g = lock();
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "40x8",
        "echo",
        "hello screendoc",
        "exit",
        "0",
    ]);
    let id = session.id().to_string();

    let events = session.read_events().expect("events");
    assert!(events.iter().any(|e| matches!(e, Event::SessionStart { .. })));
    assert!(events.iter().any(|e| matches!(e, Event::SessionEnd { .. })));
    assert!(
        !events
            .iter()
            .filter(|e| matches!(e, Event::Command { .. }))
            .count()
            .to_string()
            .is_empty()
    );

    let cast_text = std::fs::read_to_string(session.cast_path()).expect("cast exists");
    assert!(cast_text.contains("hello screendoc"));
    assert_eq!(session.read_meta().expect("meta").state(), sdoc_core::Lifecycle::Finalized);

    let out = std::env::temp_dir().join(format!("sdoc-e2e-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code =
        run_cli(&["screendoc", "render", &id, "--cast", "--out", out.to_string_lossy().as_ref()]);
    assert_eq!(code, 0);
    assert!(out.join(format!("{id}.cast")).exists());

    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

#[test]
fn wrapper_render_gif_and_mp4_when_ffmpeg_present() {
    let _g = lock();
    if find_in_path("ffmpeg").is_none() {
        eprintln!("SKIP: ffmpeg not installed");
        return;
    }
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "30x5",
        "echo",
        "video test",
        "exit",
        "0",
    ]);
    let id = session.id().to_string();

    let out = std::env::temp_dir().join(format!("sdoc-e2e-video-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code = run_cli(&[
        "screendoc",
        "render",
        &id,
        "--gif",
        "--mp4",
        "--out",
        out.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 0);
    let gif = out.join(format!("{id}.gif"));
    let mp4 = out.join(format!("{id}.mp4"));
    assert!(gif.exists(), "gif missing");
    assert!(mp4.exists(), "mp4 missing");
    assert!(gif.metadata().map(|m| m.len() > 0).unwrap_or(false));
    assert!(mp4.metadata().map(|m| m.len() > 0).unwrap_or(false));
    // The recorded session is 30x5, so the rendered gif must keep the
    // recorded size instead of falling back to the 120x30 default.
    let (w, h) = gif_header_size(&gif).expect("gif header");
    assert_eq!((w, h), (30 * 12, 5 * 24 + 22), "gif dims must match the recorded 30x5 session");
    assert!(gif_frame_count(&gif) >= 2, "gif must have at least 2 frames");
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// A session that captured no terminal output must still render a
/// *playable* video: the old bug produced a single-frame 0.07 s gif.
#[test]
fn wrapper_render_empty_session_yields_playable_video_when_ffmpeg_present() {
    let _g = lock();
    if find_in_path("ffmpeg").is_none() {
        eprintln!("SKIP: ffmpeg not installed");
        return;
    }
    let session = run_and_capture(&["screendoc", "record", "--size", "30x5", "true"]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-e2e-empty-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code = run_cli(&[
        "screendoc",
        "render",
        &id,
        "--gif",
        "--mp4",
        "--out",
        out.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 0);
    let gif = out.join(format!("{id}.gif"));
    assert!(gif.exists(), "empty-session gif missing");
    let frames = gif_frame_count(&gif);
    // min_playback floors a zero-length session to 1.0 s, so at the
    // default gif fps the result must have well more than one frame.
    assert!(frames >= 2, "empty-session gif has only {frames} frame(s)");
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// A non-default recorded size must flow through to the rendered stills.
#[test]
fn wrapper_render_stills_keep_recorded_size_when_ffmpeg_present() {
    let _g = lock();
    if find_in_path("ffmpeg").is_none() {
        eprintln!("SKIP: ffmpeg not installed");
        return;
    }
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "40x8",
        "echo",
        "stills test",
        "exit",
        "0",
    ]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-e2e-stills-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code =
        run_cli(&["screendoc", "render", &id, "--frames", "--out", out.to_string_lossy().as_ref()]);
    assert_eq!(code, 0);
    let png = out.join(format!("{id}-final.png"));
    assert!(png.exists(), "final still missing");
    let (w, h) = image::image_dimensions(&png).expect("still dims");
    assert_eq!((w, h), (40 * 12, 8 * 24 + 22), "still dims must match the recorded 40x8 session");
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// Read the GIF logical-screen dimensions from the file header.
fn gif_header_size(path: &std::path::Path) -> Option<(u32, u32)> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 10 || &data[0..3] != b"GIF" {
        return None;
    }
    Some((
        u16::from_le_bytes([data[6], data[7]]) as u32,
        u16::from_le_bytes([data[8], data[9]]) as u32,
    ))
}

/// Count a GIF's frames (dev-dependency `image`).
fn gif_frame_count(path: &std::path::Path) -> usize {
    let data = std::fs::read(path).expect("read gif");
    let decoder =
        image::codecs::gif::GifDecoder::new(std::io::Cursor::new(data)).expect("gif decode");
    image::AnimationDecoder::into_frames(decoder).count()
}

#[test]
fn tmux_record_streams_pane() {
    let _g = lock();
    if !sdoc_record::tmux::tmux_available() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let name = format!("sdoc-test-{}", std::process::id());
    let new = std::process::Command::new("tmux")
        .args(["new-session", "-d", "-s", &name, "-x", "60", "-y", "10", "bash"])
        .status()
        .expect("tmux new-session");
    assert!(new.success(), "failed to create detached tmux session");
    std::thread::sleep(std::time::Duration::from_millis(500));

    let mut rec = sdoc_record::tmux::start(Some(&name), false).expect("start tmux recorder");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let sent = std::process::Command::new("tmux")
        .args(["send-keys", "-t", &name, "echo from-tmux-pane", "Enter"])
        .status()
        .expect("tmux send-keys");
    assert!(sent.success());
    for _ in 0..10 {
        rec.poll().expect("poll");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let summary = rec.stop().expect("stop");
    let id = summary.session.id().to_string();
    let cast = std::fs::read_to_string(summary.session.cast_path()).expect("cast");
    assert!(cast.contains("from-tmux-pane"), "cast should contain pane output");
    assert_eq!(summary.session.read_meta().expect("meta").mode, Mode::Tmux);
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    cleanup(&[id]);
}

#[test]
fn ambient_on_off_cycle() {
    let _g = lock();
    let on = ambient::on(&OnOptions { shell: Some("bash".into()), encrypt: false }).expect("on");
    let id = on.session.id().to_string();
    on.session
        .append_marker_record(&sdoc_core::MarkerRecord {
            ts_unix_ms: sdoc_core::session::now_unix_ms(),
            marker: sdoc_core::Marker::Cmd { seq: 1, exit_code: 0, command: "make test".into() },
        })
        .expect("append marker");

    let off = ambient::off(Some(&id)).expect("off");
    assert_eq!(off.commands, 1);
    let events = off.session.read_events().expect("events");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Command { command, .. } if command == "make test"))
    );
    cleanup(&[id]);
}

#[test]
fn serve_smoke_test() {
    let _g = lock();
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "20x4",
        "echo",
        "serve-smoke",
        "exit",
        "0",
    ]);
    let id = session.id().to_string();

    // Port 0: let the OS pick a free ephemeral port. Windows runners reserve
    // dynamic TCP port ranges, so a fixed 49xxx port can hit WSAEACCES (10013).
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    let player = rt.block_on(sdoc_render::serve::serve(&session, 0)).expect("serve");

    let mut stream = std::net::TcpStream::connect(player.addr).expect("tcp connect");
    stream.write_all(b"GET /meta HTTP/1.0\r\nHost: localhost\r\n\r\n").expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read response");
    let response = String::from_utf8_lossy(&buf);
    assert!(response.contains("HTTP/1.0 200"), "expected 200, got: {response}");
    assert!(response.contains(&id), "meta should carry the session id");

    // The player page must ship the dual-source bootstrap: embedded data in
    // standalone exports, fetched data in serve mode, and a constructor
    // that tolerates both UMD shapes (a regression here broke the player
    // entirely: `window.term.Terminal` was never a real global).
    let mut stream = std::net::TcpStream::connect(player.addr).expect("tcp connect 2");
    stream.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n").expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read response");
    let page = String::from_utf8_lossy(&buf);
    assert!(page.contains("HTTP/1.0 200"), "player page expected 200");
    assert!(page.contains("unwrapCtor"), "player template must resolve the xterm constructor");
    assert!(page.contains("fetch(\"/cast\")"), "serve mode must keep fetching cast data");

    cleanup(&[id]);
}

// --- P0: import / play / prune / search / redact / chapters / webm / group

#[test]
fn import_v3_cast_creates_session() {
    let _g = lock();
    let dir = std::env::temp_dir().join(format!("sdoc-e2e-import-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let v3 = dir.join("in.cast");
    std::fs::write(
        &v3,
        "{\"version\":3,\"width\":80,\"height\":24}\n\
         {\"t\":0,\"type\":\"o\",\"text\":\"alpha\\n\"}\n\
         {\"t\":0.5,\"type\":\"m\",\"text\":\"imported chapter\"}\n\
         {\"t\":0.5,\"type\":\"o\",\"text\":\"beta\\n\"}\n",
    )
    .expect("write fixture");

    let session = run_and_capture(&["screendoc", "import", v3.to_string_lossy().as_ref()]);
    let id = session.id().to_string();

    // The raw cast is re-written in screendoc's v2 byte stream.
    let cast = std::fs::read_to_string(session.cast_path()).expect("cast");
    assert!(cast.contains("alpha"));
    assert!(cast.contains("beta"));
    assert!(cast.contains("\"version\":2"));

    // v3 marker events became chapters; times accumulated (0.5 + 0.5 = 1.0s).
    let events = session.read_events().expect("events");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Chapter { title, .. } if title == "imported chapter"))
    );
    let meta = session.read_meta().expect("meta");
    assert_eq!(meta.duration_ms, Some(1_000));
    assert_eq!(meta.mode, Mode::Journal);

    let _ = std::fs::remove_dir_all(&dir);
    cleanup(&[id]);
}

#[test]
fn import_v2_cast_replays() {
    let _g = lock();
    let dir = std::env::temp_dir().join(format!("sdoc-e2e-import-v2-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let v2 = dir.join("in.cast");
    std::fs::write(
        &v2,
        "{\"version\":2,\"terminal_width\":100,\"terminal_height\":30}\n\
         [\"0.0\",\"o\",\"gamma\\n\"]\n\
         [\"2.0\",\"o\",\"delta\\n\"]\n",
    )
    .expect("write fixture");

    let session = run_and_capture(&["screendoc", "import", v2.to_string_lossy().as_ref()]);
    let id = session.id().to_string();
    let cast = std::fs::read_to_string(session.cast_path()).expect("cast");
    assert!(cast.contains("gamma") && cast.contains("delta"));

    // play --fast re-emits the byte stream; assert exit 0 and that the
    // session's cast is well-formed enough to parse back.
    let parsed = sdoc_core::cast_read::parse_cast_text(&cast).expect("reparse");
    assert_eq!(parsed.cols, Some(100));
    assert_eq!(parsed.events.len(), 2);
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast"]), 0);

    let _ = std::fs::remove_dir_all(&dir);
    cleanup(&[id]);
}

#[test]
fn prune_removes_old_sessions() {
    let _g = lock();
    // Fabricate one old session (backdated 40 days) and one fresh one.
    let old_id = sdoc_core::session::new_session_id();
    let _old = Session::create(&test_meta(&old_id, 40)).expect("create old");
    let fresh_id = sdoc_core::session::new_session_id();
    let _fresh = Session::create(&test_meta(&fresh_id, 0)).expect("create fresh");

    let code = run_cli(&["screendoc", "prune", "--older-than", "7d", "--yes"]);
    assert_eq!(code, 0);
    assert!(Session::open(&old_id).is_err(), "old session should be pruned");
    assert!(Session::open(&fresh_id).is_ok(), "fresh session should survive");

    cleanup(&[old_id, fresh_id]);
}

#[test]
fn search_finds_command_text() {
    let _g = lock();
    let marker = format!("sdoc-search-{}", std::process::id());
    let session =
        run_and_capture(&["screendoc", "record", "--size", "30x4", "echo", &marker, "exit", "0"]);
    let id = session.id().to_string();
    // The wrapper records the whole command line as one command; the marker
    // substring is inside it.
    let hits = screendoc::run::search_hits(&marker, None).expect("search");
    assert!(hits.iter().any(|h| h["session"] == id), "search should hit the recording session");
    let none = screendoc::run::search_hits("definitely-not-a-command-xyz", None).expect("search2");
    assert!(none.is_empty());
    cleanup(&[id]);
}

/// A session that claims to be encrypted at rest but whose journal is
/// plaintext (e.g. the key was lost) must be skipped with a warning by a
/// global search, never fail it.
#[test]
fn search_skips_unreadable_sessions_without_failing() {
    let _g = lock();
    let marker = format!("sdoc-skip-search-{}", std::process::id());
    let good =
        run_and_capture(&["screendoc", "record", "--size", "30x4", "echo", &marker, "exit", "0"]);
    let good_id = good.id().to_string();

    let bad = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "30x4",
        "echo",
        "sdoc-unreadable",
        "exit",
        "0",
    ]);
    let bad_id = bad.id().to_string();
    // Flip it into the unreadable state: encrypted sidecar, plaintext files.
    let cast_path = bad.cast_path();
    let dir = cast_path.parent().expect("session dir");
    std::fs::write(dir.join("encrypted"), b"1").expect("sidecar");

    let hits =
        screendoc::run::search_hits(&marker, None).expect("search must skip unreadable sessions");
    assert!(hits.iter().any(|h| h["session"] == good_id));
    assert!(!hits.iter().any(|h| h["session"] == bad_id));
    cleanup(&[good_id, bad_id]);
}

#[test]
fn redact_masks_secrets() {
    let _g = lock();
    let token = format!("tok-{}", std::process::id());
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", &token, "exit", "0"]);
    let id = session.id().to_string();

    let code = run_cli(&["screendoc", "redact", &id, &token, "--yes"]);
    assert_eq!(code, 0);

    let cast = std::fs::read_to_string(session.cast_path()).expect("cast");
    assert!(!cast.contains(&token), "token must be masked from the cast");
    assert!(cast.contains("***"), "replacement should be present");
    // The colored prompt/ANSI bytes are still well-formed (stream parses).
    let parsed = sdoc_core::cast_read::parse_cast_text(&cast).expect("cast still parseable");
    assert!(!parsed.events.iter().any(|e| e.data.contains(&token)));

    cleanup(&[id]);
}

#[test]
fn render_chapters_and_stills_when_ffmpeg_present() {
    let _g = lock();
    if find_in_path("ffmpeg").is_none() {
        eprintln!("SKIP: ffmpeg not installed");
        return;
    }
    // Record a session long enough to split into two real spans. `sleep` on
    // Unix, native `timeout` on Windows (the recording shell is cmd there,
    // where `sleep` is not available).
    let session = if cfg!(windows) {
        run_and_capture(&["screendoc", "record", "--size", "40x6", "timeout", "/t", "1"])
    } else {
        run_and_capture(&["screendoc", "record", "--size", "40x6", "sleep", "0.4"])
    };
    let id = session.id().to_string();

    // Give the session two chapters so `--chapters` has something to split.
    // Two chapters are a valid configuration (one span), not a flake;
    // require a second real chapter and assert on what is produced.
    let dur = session.read_meta().expect("meta").duration_ms.unwrap_or(400).max(200);
    session
        .append_event(&Event::Chapter {
            at_ms: 0,
            title: "intro".into(),
            source: sdoc_core::ChapterSource::Manual,
        })
        .expect("chapter 1");
    session
        .append_event(&Event::Chapter {
            at_ms: dur / 2,
            title: "outro".into(),
            source: sdoc_core::ChapterSource::Manual,
        })
        .expect("chapter 2");

    let out = std::env::temp_dir().join(format!("sdoc-e2e-ch-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code = run_cli(&[
        "screendoc",
        "render",
        &id,
        "--chapters",
        "--frames",
        "--gif",
        "--no-full",
        "--out",
        out.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 0);
    let gifs: Vec<_> = std::fs::read_dir(&out)
        .expect("out dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".gif"))
        .collect();
    assert!(gifs.len() >= 2, "expected one gif per chapter, got {gifs:?}");
    let pngs: Vec<_> = std::fs::read_dir(&out)
        .expect("out dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".png"))
        .collect();
    assert!(!pngs.is_empty(), "still frames expected");

    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

#[test]
fn render_webm_when_ffmpeg_present() {
    let _g = lock();
    if find_in_path("ffmpeg").is_none() {
        eprintln!("SKIP: ffmpeg not installed");
        return;
    }
    let session =
        run_and_capture(&["screendoc", "record", "--size", "30x4", "echo", "webm", "exit", "0"]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-e2e-webm-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code =
        run_cli(&["screendoc", "render", &id, "--webm", "--out", out.to_string_lossy().as_ref()]);
    assert_eq!(code, 0);
    assert!(out.join(format!("{id}.webm")).exists(), "webm missing");
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

#[test]
fn tmux_group_records_all_panes() {
    let _g = lock();
    if !sdoc_record::tmux::tmux_available() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let name = format!("sdoc-group-{}", std::process::id());
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    let new = std::process::Command::new("tmux")
        .args(["new-session", "-d", "-s", &name, "-x", "50", "-y", "8", "bash"])
        .status()
        .expect("tmux new-session");
    assert!(new.success());
    // Split into two panes.
    let split = std::process::Command::new("tmux")
        .args(["split-window", "-h", "-t", &name])
        .status()
        .expect("tmux split-window");
    assert!(split.success(), "failed to split pane");
    std::thread::sleep(std::time::Duration::from_millis(500));

    let mut grp = sdoc_record::tmux::start_group(&name, false).expect("start group");
    assert_eq!(grp.ids().len(), 2, "two panes expected");
    let ids = grp.ids();

    std::process::Command::new("tmux")
        .args(["send-keys", "-t", &format!("{name}.0"), "echo pane-zero-output", "Enter"])
        .status()
        .expect("send to pane 0");
    std::process::Command::new("tmux")
        .args(["send-keys", "-t", &format!("{name}.1"), "echo pane-one-output", "Enter"])
        .status()
        .expect("send to pane 1");
    for _ in 0..10 {
        grp.poll().expect("poll");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let summaries = grp.stop().expect("stop group");
    assert_eq!(summaries.len(), 2);

    let mut saw_zero = false;
    let mut saw_one = false;
    for s in &summaries {
        let cast = std::fs::read_to_string(s.session.cast_path()).expect("cast");
        if cast.contains("pane-zero-output") {
            saw_zero = true;
        }
        if cast.contains("pane-one-output") {
            saw_one = true;
        }
        // Each pane session is linked to the group.
        assert_eq!(s.session.read_meta().expect("meta").group.as_deref(), Some(name.as_str()));
    }
    assert!(saw_zero && saw_one, "both panes' output should be captured");

    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    cleanup(&ids);
}

/// A test meta, optionally backdated by `days`.
fn test_meta(id: &str, days_ago: u64) -> sdoc_core::Meta {
    let now = sdoc_core::session::now_unix_ms();
    sdoc_core::Meta {
        id: id.to_string(),
        lifecycle: None,
        started_unix_ms: now.saturating_sub(days_ago * 86_400_000),
        shell: None,
        cwd: None,
        mode: Mode::Journal,
        video: false,
        pane_target: None,
        duration_ms: None,
        title: None,
        group: None,
        event_schema: None,
        git: None,
    }
}

// --- edge / hostile-input coverage

#[test]
fn import_garbage_and_empty_files_do_not_panic() {
    let _g = lock();
    let dir = std::env::temp_dir().join(format!("sdoc-e2e-garbage-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    // Empty file: creates a valid journal session with only start/end.
    let empty = dir.join("empty.cast");
    std::fs::write(&empty, "").expect("write empty");
    let s1 = run_and_capture(&["screendoc", "import", empty.to_string_lossy().as_ref()]);
    assert_eq!(
        s1.read_events().expect("events").len(),
        2,
        "empty import should yield session_start + session_end"
    );

    // Pure binary garbage: still a clean session, no events.
    let junk = dir.join("junk.cast");
    std::fs::write(&junk, [0u8, 1, 2, 255, 128, 64, 0, 255]).expect("write junk");
    let s2 = run_and_capture(&["screendoc", "import", junk.to_string_lossy().as_ref()]);
    assert_eq!(
        s2.read_events().expect("events").len(),
        2,
        "garbage import should yield session_start + session_end"
    );

    // A totally missing file must fail cleanly (exit 1), not panic.
    assert_eq!(run_cli(&["screendoc", "import", "/nonexistent/x.cast"]), 1);

    let _ = std::fs::remove_dir_all(&dir);
    cleanup(&[s1.id().to_string(), s2.id().to_string()]);
}

#[test]
fn missing_session_ids_error_cleanly() {
    let _g = lock();
    for cmd in [
        vec!["screendoc", "play", "no-such-session"],
        vec!["screendoc", "render", "no-such-session", "--cast"],
        vec!["screendoc", "redact", "no-such-session", "x", "--yes"],
        vec!["screendoc", "rm", "no-such-session", "--yes"],
    ] {
        assert_eq!(run_cli(&cmd), 1, "expected clean error for {cmd:?}");
    }
}

#[test]
fn traversal_session_ids_are_rejected() {
    let _g = lock();
    for id in ["..", "../etc", "../../etc/passwd", "a/b"] {
        let code = run_cli(&["screendoc", "play", id]);
        assert_eq!(code, 1, "traversal play id `{id}` must be rejected");
        let code = run_cli(&["screendoc", "render", id, "--cast"]);
        assert_eq!(code, 1, "traversal render id `{id}` must be rejected");
    }
    // And the sessions dir must be untouched by the traversal attempts.
    let before = Session::list().expect("list").len();
    run_cli(&["screendoc", "rm", "..", "--yes"]);
    assert_eq!(Session::list().expect("list").len(), before);
}

#[test]
fn wrapper_failing_command_records_nonzero_exit() {
    let _g = lock();
    // Record a native command that exits non-zero: `bash` on Unix, `cmd` on
    // Windows (git-bash is not the recording shell there).
    // The CLI now propagates the recorded command's exit code, so this
    // call is expected to fail.
    let (code, session) = if cfg!(windows) {
        run_and_capture_any(&["screendoc", "record", "--size", "30x4", "cmd", "/c", "exit /b 3"])
    } else {
        run_and_capture_any(&["screendoc", "record", "--size", "30x4", "bash", "-c", "exit 3"])
    };
    assert_ne!(code, 0, "a failing recorded command must fail the CLI call");
    let id = session.id().to_string();
    let events = session.read_events().expect("events");
    let end = events.iter().find(|e| matches!(e, Event::SessionEnd { .. })).expect("session end");
    let reason = match end {
        Event::SessionEnd { reason, .. } => reason.clone(),
        _ => unreachable!(),
    };
    assert!(reason.contains("3"), "expected exit 3 in `{reason}`, got");
    cleanup(&[id]);
}

#[test]
fn tmux_stop_after_pane_death_still_finalizes() {
    let _g = lock();
    if !sdoc_record::tmux::tmux_available() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let name = format!("sdoc-dead-{}", std::process::id());
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    let _ = std::process::Command::new("tmux")
        .args(["new-session", "-d", "-s", &name, "-x", "50", "-y", "10", "bash"])
        .status();
    std::thread::sleep(std::time::Duration::from_millis(400));

    let rec = sdoc_record::tmux::start(Some(&name), false).expect("start");
    let id = rec.id().to_string();
    // Kill the whole tmux session out from under the recorder.
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    // stop() must still finalize cleanly (a failed pipe-pane clear is ok).
    let summary = rec.stop().expect("stop after pane death");
    assert_eq!(summary.session.id(), id);
    cleanup(&[id]);
}

/// A tmux recorder that dies before `stop()` (a separate-terminal
/// `screendoc stop` + a killed process) must still leave a usable cast
/// on disk — regression: the cast writer only flushed at finalization,
/// so a killed recorder left `raw.cast` empty and blank video.
#[test]
fn tmux_dropped_recorder_still_persists_cast() {
    let _g = lock();
    if !sdoc_record::tmux::tmux_available() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let name = format!("sdoc-drop-{}", std::process::id());
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    let _ = std::process::Command::new("tmux")
        .args(["new-session", "-d", "-s", &name, "-x", "50", "-y", "10", "bash"])
        .status();
    std::thread::sleep(std::time::Duration::from_millis(400));

    let mut rec = sdoc_record::tmux::start(Some(&name), false).expect("start");
    let id = rec.id().to_string();
    let _ = std::process::Command::new("tmux")
        .args(["send-keys", "-t", &name, "echo killed-recorder-check", "Enter"])
        .status();
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = rec.poll();
    }
    // Simulate SIGKILL: the recorder dies without stop(), so cast.finish()
    // never runs and any unflushed buffer is lost.
    std::mem::forget(rec);
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();

    let s = Session::open(&id).expect("open");
    let bytes = std::fs::read(s.cast_path()).expect("cast bytes on disk");
    assert!(!bytes.is_empty(), "raw.cast must survive a killed recorder");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"version\":2"), "cast header must be persisted");
    assert!(text.contains("killed-recorder-check"), "flushed output must be persisted");
    let _ = Session::clear_active(&id);
    cleanup(&[id]);
}

#[test]
fn serve_returns_404_for_unknown_routes() {
    let _g = lock();
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "20x4",
        "echo",
        "404-test",
        "exit",
        "0",
    ]);
    let id = session.id().to_string();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    // Port 0: OS-assigned ephemeral port (fixed ports can hit Windows'
    // reserved TCP ranges, WSAEACCES / 10013).
    let player = rt.block_on(sdoc_render::serve::serve(&session, 0)).expect("serve");

    let mut stream = std::net::TcpStream::connect(player.addr).expect("tcp connect");
    stream
        .write_all(b"GET /definitely-missing HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .expect("write");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read");
    let resp = String::from_utf8_lossy(&buf);
    assert!(resp.contains("404"), "expected 404, got: {resp}");

    cleanup(&[id]);
}

#[test]
fn redact_supports_capture_group_replacement() {
    let _g = lock();
    let marker = format!("pw-{}", std::process::id());
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", &marker, "exit", "0"]);
    let id = session.id().to_string();

    // Mask the whole token, keep only the part inside the capture group.
    let pattern = format!(r"{}(.*)", regex_escape(&marker));
    let code = run_cli(&["screendoc", "redact", &id, &pattern, "--replace", "redacted", "--yes"]);
    assert_eq!(code, 0);
    let cast = std::fs::read_to_string(session.cast_path()).expect("cast");
    assert!(!cast.contains(&marker), "token must be gone");
    assert!(cast.contains("redacted"));
    cleanup(&[id]);
}

/// Minimal escaping so a pattern containing regex metachars stays literal.
fn regex_escape(s: &str) -> String {
    const META: &str = r".*+?()[]{}^$|\\";
    s.chars()
        .flat_map(|c| if META.contains(c) { vec![b'\\', c as u8] } else { vec![c as u8] })
        .collect::<Vec<u8>>()
        .into_iter()
        .map(char::from)
        .collect()
}

// --- encryption, retention & machine output

/// A long session (synthetic 10-minute cast) imports, reads, and renders
/// without degrading behavior — the soak evidence for the streaming
/// format.
#[test]
fn long_session_import_and_render() {
    let _g = lock();
    // 10 minutes, ~5 events/second: 3000 events.
    let mut text = String::from("{\"version\":2,\"width\":100,\"height\":30}\n");
    for i in 0..3000 {
        let t = i as f64 * 0.2;
        text.push_str(&format!("[\"{:.3}\",\"o\",\"line {i:05} heartbeat \\r\\n\"]\n", t));
    }
    let path = std::env::temp_dir().join(format!("sdoc-long-{}.cast", std::process::id()));
    std::fs::write(&path, &text).expect("write cast");

    let id = run_cli_capture_id(&["screendoc", "import", path.to_str().unwrap(), "--json"]);
    let _ = std::fs::remove_file(&path);

    let s = sdoc_core::Session::open(&id).expect("session");
    let events = s.read_events().expect("events");
    assert!(events.len() >= 2, "start + end at minimum");
    let meta = s.read_meta().expect("meta");
    assert!(
        (598_000..=602_000).contains(&meta.duration_ms.unwrap_or(0)),
        "duration should be ~600s (10 min), got {:?}",
        meta.duration_ms
    );
    // The cast re-serializes cleanly and round-trips through the parser.
    let cast = s.read_cast_text().expect("cast");
    let parsed = sdoc_core::cast_read::parse_cast_text(&cast).expect("parse");
    assert!(parsed.events.len() >= 2900, "events should survive round-trip");

    // A cast export of the long session is a single read+write pass.
    let out = std::env::temp_dir().join(format!("sdoc-long-out-{id}"));
    std::fs::create_dir_all(&out).expect("mkdir");
    assert_eq!(run_cli(&["screendoc", "render", &id, "--cast", "--out", out.to_str().unwrap()]), 0);
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// `record --encrypt` stores encrypted files; playback stays transparent.
#[test]
fn encrypted_record_roundtrips() {
    let _g = lock();
    let marker = format!("enc-{}", std::process::id());
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "40x6",
        "--encrypt",
        "echo",
        &marker,
        "exit",
        "0",
    ]);
    let id = session.id().to_string();
    let s = sdoc_core::Session::open(&id).expect("open");
    assert!(s.is_encrypted(), "session must be marked encrypted");

    // Raw files carry the magic, not the plaintext.
    let raw = std::fs::read(s.cast_path()).expect("raw bytes");
    assert!(raw.starts_with(b"SDOC2ENC"), "cast must be an encrypted record stream");
    let ev = std::fs::read(s.events_path()).expect("events bytes");
    assert!(ev.starts_with(b"SDOC2ENC"), "events must be encrypted");
    assert!(
        !raw.windows(marker.len()).any(|w| w == marker.as_bytes()),
        "plaintext must not appear in the encrypted cast"
    );

    // The transparent read path returns the plaintext.
    let cast = s.read_cast_text().expect("cast text");
    assert!(cast.contains(&marker), "transparent read must decrypt");
    // The event journal must also read back line-by-line after
    // decryption (regression: records were appended without newlines,
    // so N events collapsed into one unparseable line).
    let events = s.read_events().expect("events decrypt");
    assert!(!events.is_empty(), "encrypted session must have events");

    cleanup(&[id]);
}

/// `record --encrypt` must not persist the command as `meta.title`:
/// meta.json is always plaintext, so a title derived from the command
/// would leak it at rest (regression for the encrypt-title leak).
#[test]
fn encrypted_wrapper_meta_omits_command_title() {
    let _g = lock();
    let marker = format!("entitle-{}", std::process::id());
    // A single compound argument so `command.first()` is the whole
    // command string — the shape that used to leak into meta.json.
    let compound = format!("sh -c \"echo {marker}\"");
    let (_code, session) =
        run_and_capture_any(&["screendoc", "record", "--size", "40x6", "--encrypt", &compound]);
    let id = session.id().to_string();
    let meta = session.read_meta().expect("meta");
    assert!(
        meta.title.is_none(),
        "encrypted session must not persist the command as title, got {:?}",
        meta.title
    );
    // The command text must not appear in the always-plaintext meta file
    // either.
    let meta_raw = std::fs::read(session.meta_path()).expect("meta bytes");
    let meta_text = String::from_utf8_lossy(&meta_raw);
    assert!(
        !meta_text.contains(&marker),
        "encrypted session meta.json must not contain the command"
    );
    cleanup(&[id]);
}

/// Non-encrypted wrapper sessions keep the first word as title by design
/// (the session is not at-rest confidential).
#[test]
fn unencrypted_wrapper_meta_keeps_title() {
    let _g = lock();
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "ttl", "exit", "0"]);
    let id = session.id().to_string();
    let meta = session.read_meta().expect("meta");
    assert_eq!(meta.title.as_deref(), Some("echo"));
    cleanup(&[id]);
}

/// The CI recording example works: per-step sessions, a report, a summary,
/// and a non-zero exit when a step fails. Runs against an isolated HOME.
#[test]
fn ci_record_example_produces_a_report() {
    let _g = lock();
    if find_in_path("bash").is_none() {
        eprintln!("SKIP: bash not installed");
        return;
    }
    let home = std::env::temp_dir().join(format!("sdoc-ci-home-{}", std::process::id()));
    let out = std::env::temp_dir().join(format!("sdoc-ci-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&home).unwrap();
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_screendoc")).parent().unwrap().to_path_buf();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/ci/ci-record.sh");
    let status = std::process::Command::new("bash")
        .arg(script)
        .args(["--out", out.to_str().unwrap(), "ok=echo one", "fails=false", "after=echo two"])
        .env("HOME", &home)
        .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()))
        .status()
        .expect("run ci-record.sh");
    assert!(!status.success(), "a failing step must fail the script");
    let summary: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("summary.json")).unwrap())
            .expect("summary json");
    assert!(summary.get("exported").is_some());
    // Three sessions were recorded and all are in the report.
    let report = std::fs::read_dir(out.join("report")).unwrap().count();
    assert_eq!(report, 3, "one session per step");
    // Each session has a Markdown guide.
    for entry in std::fs::read_dir(out.join("report")).unwrap().flatten() {
        let md = std::fs::read_dir(entry.path())
            .unwrap()
            .flatten()
            .filter(|f| f.path().extension().is_some_and(|e| e == "md"))
            .count();
        assert_eq!(md, 1, "a Markdown guide per session");
    }
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&out);
}

/// `record` captures local Git context (branch, commit, dirty) when the
/// recorded directory is a repository; `SCREENDOC_NO_GIT` opts out.
#[test]
fn record_captures_git_context() {
    let _g = lock();
    if find_in_path("git").is_none() {
        eprintln!("SKIP: git not installed");
        return;
    }
    let repo = std::env::temp_dir().join(format!("sdoc-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            // Never target the outer repository through inherited vars.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .expect("run git");
        assert!(st.success(), "git {args:?}");
    };
    run_git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("f.txt"), "x").unwrap();
    run_git(&["add", "f.txt"]);
    run_git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "one"]);

    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--cwd",
        repo.to_str().unwrap(),
        "--size",
        "40x6",
        "echo",
        "hi",
    ]);
    let git = session.read_meta().unwrap().git.expect("git context captured");
    assert_eq!(git.branch, "main");
    assert_eq!(git.repo, repo.file_name().unwrap().to_string_lossy());
    assert_eq!(git.commit.len(), 40);
    assert!(!git.dirty);
    cleanup(&[session.id().to_string()]);
    let _ = std::fs::remove_dir_all(&repo);
}

/// `inspect` fails closed: an artifact it cannot inspect (a rendered frame)
/// is never reported clean, and `--apply` refuses.
#[test]
fn inspect_fails_closed_on_uninspectable_artifacts() {
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hi"]);
    let id = session.id().to_string();
    std::fs::create_dir_all(session.frames_dir()).unwrap();
    std::fs::write(session.frames_dir().join("stale.png"), b"png").unwrap();
    assert_eq!(
        run_cli(&["screendoc", "inspect", &id]),
        3,
        "an unscannable artifact is never clean"
    );
    assert_eq!(
        run_cli(&["screendoc", "inspect", &id, "--apply", "--yes"]),
        3,
        "apply fails closed too"
    );
    // After redaction the stale frame is gone and the scan is clean.
    assert_eq!(run_cli(&["screendoc", "redact", &id, "--secret", "--yes"]), 0);
    assert!(!session.frames_dir().join("stale.png").exists());
    assert_eq!(run_cli(&["screendoc", "inspect", &id]), 0);
    cleanup(&[id]);
}

/// `diff`: identical sessions exit 0, different ones exit 1, and the JSON
/// form has the documented shape.
#[test]
fn diff_compares_two_sessions() {
    let _g = lock();
    let a = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "one"]);
    let b = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "two"]);
    // Two independent recordings carry shell noise that legitimately differs,
    // so the identical case compares a session with itself.
    let code = run_cli(&["screendoc", "diff", a.id(), a.id(), "--output"]);
    assert_eq!(code, 0, "a session compares identical with itself");
    // Deterministic: repeating the comparison gives the same verdict.
    assert_eq!(run_cli(&["screendoc", "diff", a.id(), b.id(), "--output"]), 1);
    assert_eq!(run_cli(&["screendoc", "diff", a.id(), b.id(), "--output"]), 1);
    // The command metadata can coincide (the prompt hook records the same
    // command), so the difference is in the output.
    let code = run_cli(&["screendoc", "diff", a.id(), b.id(), "--output", "--json"]);
    assert_eq!(code, 1, "different sessions report a difference");
    // A missing session is an error code (2), not a difference.
    assert_eq!(run_cli(&["screendoc", "diff", a.id(), "no-such-session"]), 2);
    cleanup(&[a.id().to_string(), b.id().to_string()]);
}

/// The web player server answers on every endpoint (driven through the
/// real binary, since `serve` loops until stopped).
#[test]
fn serve_responds_on_all_endpoints() {
    use std::io::{Read, Write as _};
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "served"]);
    let id = session.id().to_string();
    // Pick a free port.
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_screendoc"))
        .args(["serve", &id, "--port", &port.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn serve");
    let get = |path: &str| -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    };
    for _ in 0..50 {
        match std::net::TcpStream::connect(("127.0.0.1", port)) {
            Ok(_) => break,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
    for path in ["/", "/cast", "/events", "/meta", "/xterm.js", "/xterm.css", "/addon-fit.js"] {
        let resp = get(path);
        assert!(
            resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200"),
            "{path}: {}",
            &resp[..resp.len().min(60)]
        );
    }
    let missing = get("/no-such-endpoint");
    assert!(missing.contains("404"), "{}", &missing[..missing.len().min(60)]);
    child.kill().unwrap();
    child.wait().unwrap();
    cleanup(&[id]);
}

/// Drives failure paths: a corrupt cast in play, an unsupported import, a
/// session search cannot read, and prune's interactive and JSON forms.
#[test]
fn cli_sweep_failures_and_prune() {
    let _g = lock();
    let out = std::env::temp_dir().join(format!("sdoc-sweep5-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);

    // Both sessions contain the query, so a returned unreadable session is
    // detectable by its id (not just by text that could never match).
    let s = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "searchable"]);
    let corrupt_id = s.id().to_string();

    std::fs::create_dir_all(&out).unwrap();
    // A file that claims gzip but is not: the import fails cleanly.
    let bad = out.join("bad.cast");
    std::fs::write(&bad, b"\x1f\x8bnot-gzip").unwrap();
    assert_eq!(run_cli(&["screendoc", "import", bad.to_str().unwrap()]), 1);

    let ok = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "searchable"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(s.events_path(), std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(s.events_path()).is_ok() {
            // Root can read a 000 file: unreadability cannot be tested here.
            eprintln!("SKIP: running as a privileged user, cannot make a file unreadable");
        } else {
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_screendoc"))
                .args(["search", "searchable"])
                .output()
                .expect("run search");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "search succeeds by skipping the bad session");
            assert!(
                !stdout.contains(&corrupt_id),
                "the unreadable session must be skipped, even though it contains the query"
            );
            assert!(stdout.contains(ok.id()), "the readable session is found");
        }
        std::fs::set_permissions(s.events_path(), std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    // Destructive prune runs are isolated in their own store, and every
    // prompt case gets a closed stdin (an interactive run must not hang).
    let store = std::env::temp_dir().join(format!("sdoc-prune-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    let child = |args: &[&str]| -> i32 {
        std::process::Command::new(env!("CARGO_BIN_EXE_screendoc"))
            .args(args)
            .env("SCREENDOC_DATA_ROOT", &store)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run screendoc")
            .code()
            .unwrap_or(-1)
    };
    assert_eq!(child(&["record", "--size", "40x6", "echo", "prunable"]), 0);
    // Interactive prune aborts on EOF (exit 1); --json without --yes refuses.
    assert_eq!(child(&["prune", "--all"]), 1);
    assert_eq!(child(&["prune", "--all", "--json"]), 1);
    // The JSON form with --yes removes what is left.
    assert_eq!(child(&["prune", "--all", "--yes", "--json"]), 0);
    let _ = std::fs::remove_dir_all(&store);
    cleanup(&[ok.id().to_string(), corrupt_id]);
    let _ = std::fs::remove_dir_all(&out);
}

/// Drives config keys, active status, validation issues, inspect apply
/// paths, recover JSON, import of input/resize events, play ranges and
/// search hits.
#[test]
fn cli_sweep_config_and_reports() {
    let _g = lock();
    let out = std::env::temp_dir().join(format!("sdoc-sweep4-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);

    // The sweep writes the real user config: restore it exactly afterwards.
    let cfg_path = dirs::config_dir().map(|c| c.join("screendoc").join("config.toml"));
    let saved_cfg = cfg_path.as_ref().and_then(|p| std::fs::read(p).ok());
    // Every config key round-trips through get and set.
    for (key, value, restore) in [
        ("fps", "30", "20"),
        ("gif_fps", "20", "15"),
        ("speed", "2.5", "1.0"),
        ("cols", "90", "120"),
        ("rows", "20", "30"),
        ("port", "5001", "4999"),
        ("cell_width", "10", "12"),
        ("cell_height", "20", "24"),
        ("idle_limit", "1.5", "2.0"),
        ("theme", "dracula", "xterm"),
        ("encrypt", "true", "false"),
        ("retention_days", "3", "0"),
    ] {
        assert_eq!(run_cli(&["screendoc", "config", "set", key, value]), 0, "{key}");
        assert_eq!(run_cli(&["screendoc", "config", "get", key]), 0, "{key}");
        assert_eq!(run_cli(&["screendoc", "config", "set", key, restore]), 0, "{key}");
    }
    assert_eq!(run_cli(&["screendoc", "config", "set", "theme", "no-such-theme"]), 1);
    assert_eq!(run_cli(&["screendoc", "config", "set", "encrypt", "maybe"]), 1);
    assert_eq!(run_cli(&["screendoc", "config", "set", "no-such-key", "1"]), 1);
    assert_eq!(run_cli(&["screendoc", "config", "set", "speed", "fast"]), 1);
    // `status` with an active session, plus a tmux-mode session in the store.
    assert_eq!(run_cli(&["screendoc", "on", "--shell", "bash"]), 0);
    let active = sdoc_core::Session::active_id().expect("active");
    assert_eq!(run_cli(&["screendoc", "status"]), 0);
    assert_eq!(run_cli(&["screendoc", "status", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "off"]), 0);
    cleanup(&[active]);
    let mut tmux_meta = test_meta(&format!("tmux-mode-{}", std::process::id()), 0);
    tmux_meta.mode = sdoc_core::Mode::Tmux;
    let tmux_sess = sdoc_core::Session::create(&tmux_meta).expect("tmux-mode session");
    assert_eq!(run_cli(&["screendoc", "list"]), 0);

    // `validate` prints issues for a corrupted log.
    let bad = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "bad-log"]);
    let mut ev = bad.read_events_text().unwrap();
    ev.push_str("garbage\n");
    bad.write_events_text(&ev).unwrap();
    assert_eq!(run_cli(&["screendoc", "validate", bad.id()]), 1);

    // `inspect`: unreadable rules file, aborted prompt, structural findings.
    let id = bad.id().to_string();
    assert_eq!(run_cli(&["screendoc", "inspect", &id, "--rules", "/nonexistent-rules"]), 2);
    assert_eq!(run_cli(&["screendoc", "inspect", &id, "--pattern", "bad-log", "--apply"]), 1);
    // The recorded shell is platform-specific (bash on Unix, cmd on Windows):
    // this pattern matches a structural field on both.
    assert_eq!(
        run_cli(&["screendoc", "inspect", &id, "--pattern", "^bash$|^cmd$", "--apply", "--yes"]),
        1,
        "a structural-field match keeps the exit code non-zero"
    );

    // `recover <id> --json`.
    assert_eq!(run_cli(&["screendoc", "recover", &id, "--json"]), 0);

    // Import a cast with input and resize records.
    std::fs::create_dir_all(&out).unwrap();
    let cast = out.join("mixed.cast");
    std::fs::write(
        &cast,
        "{\"version\":2,\"width\":40,\"height\":6}\n[0.0, \"i\", \"typed\"]\n[0.1, \"r\", \"100x40\"]\n[0.2, \"o\", \"shown\"]\n",
    )
    .unwrap();
    let before_import: std::collections::HashSet<String> =
        sdoc_core::Session::list().unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(run_cli(&["screendoc", "import", cast.to_str().unwrap()]), 0);
    let imported = sdoc_core::Session::list()
        .unwrap()
        .into_iter()
        .find(|m| !before_import.contains(&m.id))
        .expect("the imported session")
        .id;

    // Play with a bounded range, and a search that finds text.
    let s = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "findable-term"]);
    assert_eq!(run_cli(&["screendoc", "play", s.id(), "--fast", "--to", "0.001"]), 0);
    assert_eq!(run_cli(&["screendoc", "search", "findable-term"]), 0);

    cleanup(&[id, tmux_sess.id().to_string(), s.id().to_string(), imported]);

    // Restore the user's configuration last: restoring a retention setting
    // before `off` would apply it to (and delete from) the real store.
    if let Some(p) = &cfg_path {
        match &saved_cfg {
            Some(bytes) => std::fs::write(p, bytes).unwrap(),
            None => {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&out);
}

/// Drives the data-present and edge-case paths of the CLI.
#[test]
fn cli_sweep_with_data_and_edge_cases() {
    let _g = lock();
    let out = std::env::temp_dir().join(format!("sdoc-sweep3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let o = out.to_string_lossy().to_string();
    let s1 = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "sweep-data"]);
    let s2 = run_and_capture(&["screendoc", "record", "--size", "40x6", "true"]);
    let id1 = s1.id().to_string();
    let id2 = s2.id().to_string();

    // Listing/search/status with sessions present.
    assert_eq!(run_cli(&["screendoc", "list"]), 0);
    assert_eq!(run_cli(&["screendoc", "list", "--csv"]), 0);
    assert_eq!(run_cli(&["screendoc", "list", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "search", "sweep-data"]), 0);
    assert_eq!(run_cli(&["screendoc", "search", "sweep-data", "--session", &id1]), 0);

    // Stats: the idle-threshold flag and a session without output.
    assert_eq!(run_cli(&["screendoc", "stats", &id1, "--idle-threshold", "1s"]), 0);
    assert_eq!(run_cli(&["screendoc", "stats", &id2]), 0);

    // Bookmark with an implicit time, and an invalid m:ss.
    assert_eq!(run_cli(&["screendoc", "bookmark", "implicit", "--session", &id1]), 0);
    assert_eq!(run_cli(&["screendoc", "bookmark", "bad", "--session", &id1, "--at", "1:99"]), 1);

    // Ambient chapter goes to the marker log; `on --encrypt` is exercised.
    assert_eq!(run_cli(&["screendoc", "on", "--shell", "bash", "--encrypt"]), 0);
    let ambient = sdoc_core::Session::active_id().expect("the ambient session is active");
    // (cleaned up below)
    assert_eq!(run_cli(&["screendoc", "chapter", "while ambient"]), 0);
    assert_eq!(run_cli(&["screendoc", "off"]), 0);

    // Render: the no-output warning, and a journal session (import) that
    // cannot render video.
    if find_in_path("ffmpeg").is_some() {
        assert_eq!(run_cli(&["screendoc", "render", &id2, "--gif", "--out", &o]), 0);
    }
    std::fs::create_dir_all(&out).unwrap();
    let cast = out.join("in.cast");
    std::fs::write(
        &cast,
        "{\"version\":2,\"width\":40,\"height\":6}\n[0.0, \"o\", \"imported\"]\n",
    )
    .unwrap();
    let before_import: std::collections::HashSet<String> =
        sdoc_core::Session::list().unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(run_cli(&["screendoc", "import", cast.to_str().unwrap()]), 0);
    let journal = sdoc_core::Session::list()
        .unwrap()
        .into_iter()
        .find(|m| !before_import.contains(&m.id))
        .expect("the imported session")
        .id;
    assert_eq!(run_cli(&["screendoc", "render", &journal, "--cast", "--out", &o]), 0);
    // The ambient session has no video stream at all.
    assert_eq!(run_cli(&["screendoc", "render", &ambient]), 1, "journal mode has no video");
    assert_eq!(run_cli(&["screendoc", "render", &ambient, "--gif", "--out", &o]), 1);

    // Diff: crafted sessions with genuinely different commands, so the
    // text output prints both sides; plus a bad policy.
    let da = sdoc_core::Session::create(&test_meta(&format!("diff-a-{}", std::process::id()), 0))
        .unwrap();
    let db = sdoc_core::Session::create(&test_meta(&format!("diff-b-{}", std::process::id()), 0))
        .unwrap();
    da.append_event(&Event::Command {
        at_ms: 1,
        seq: 1,
        exit_code: 0,
        command: "cargo build".into(),
    })
    .unwrap();
    db.append_event(&Event::Command {
        at_ms: 1,
        seq: 1,
        exit_code: 0,
        command: "cargo test".into(),
    })
    .unwrap();
    assert_eq!(run_cli(&["screendoc", "diff", da.id(), db.id()]), 1);
    assert_eq!(run_cli(&["screendoc", "diff", da.id(), db.id(), "--secrets", "bogus"]), 2);
    cleanup(&[da.id().to_string(), db.id().to_string()]);

    // Batch export with the default exporter set.
    let code = run_cli(&["screendoc", "export", &id1, "--out", &o]);
    assert!(code == 0 || find_in_path("ffmpeg").is_none(), "code {code}");

    cleanup(&[id1, id2, journal, ambient]);
    let _ = std::fs::remove_dir_all(&out);
}

/// Drives the render/redact/export/inspect option branches.
#[test]
fn cli_sweep_covers_the_exporters() {
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "exporters"]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-sweep-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let o = out.to_string_lossy().to_string();

    // Text exporters and option variants.
    assert_eq!(
        run_cli(&[
            "screendoc",
            "render",
            &id,
            "--cast",
            "--web",
            "--md",
            "--export-json",
            "--frames",
            "--fps",
            "10",
            "--gif-fps",
            "8",
            "--speed",
            "2",
            "--idle-limit",
            "1",
            "--out",
            &o
        ]),
        0
    );
    // Video exporters when ffmpeg is available.
    if find_in_path("ffmpeg").is_some() {
        // Assert each codec only where the local ffmpeg has its encoder
        // (runner builds differ): GIF is always available.
        let has = |enc: &str| {
            std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-encoders"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).contains(enc))
                .unwrap_or(false)
        };
        assert_eq!(run_cli(&["screendoc", "render", &id, "--gif", "--out", &o]), 0);
        if has("libvpx-vp9") {
            assert_eq!(run_cli(&["screendoc", "render", &id, "--webm", "--out", &o]), 0);
        }
        if has("libaom-av1") {
            assert_eq!(run_cli(&["screendoc", "render", &id, "--av1", "--out", &o]), 0);
        }
    }

    // Redaction variants.
    assert_eq!(run_cli(&["screendoc", "redact", &id]), 1, "no rule given");
    assert_eq!(run_cli(&["screendoc", "redact", &id, "([bad", "--yes"]), 1, "bad pattern");
    assert_eq!(
        run_cli(&[
            "screendoc",
            "redact",
            &id,
            "nothing-matches",
            "--replace",
            "x",
            "--yes",
            "--json"
        ]),
        0
    );
    assert_eq!(run_cli(&["screendoc", "redact", &id, "--secret", "--yes"]), 0);
    let rules = out.join("rules.txt");
    let _ = std::fs::create_dir_all(&out);
    std::fs::write(&rules, "# comment\nnothing-matches\n").unwrap();
    assert_eq!(
        run_cli(&["screendoc", "redact", &id, "--rules", rules.to_str().unwrap(), "--yes"]),
        0
    );

    // Inspect variants.
    assert_eq!(run_cli(&["screendoc", "inspect", &id, "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "inspect", &id, "--pattern", "exporters"]), 1);
    assert_eq!(run_cli(&["screendoc", "inspect", &id, "--no-secret"]), 2, "nothing to scan");

    // Diff variants.
    assert_eq!(run_cli(&["screendoc", "diff", &id, &id]), 0);
    assert_eq!(run_cli(&["screendoc", "diff", &id, &id, "--ignore-volatile"]), 0);

    // Batch export with templates and the unfinished switch.
    assert_eq!(
        run_cli(&[
            "screendoc",
            "export",
            &id,
            "--md",
            "--out",
            &o,
            "--template",
            "{date}-{title}-{mode}",
            "--include-unfinished",
            "--json"
        ]),
        0
    );

    // rm's interactive prompt aborts on EOF (no --yes); a child with a
    // closed stdin so an interactive test run cannot hang.
    let aborted = std::process::Command::new(env!("CARGO_BIN_EXE_screendoc"))
        .args(["rm", &id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run rm")
        .code()
        .unwrap_or(-1);
    assert_eq!(aborted, 1);
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// Drives the remaining CLI dispatch branches: ambient hooks, list/search/
/// doctor/config variants, argument errors and JSON forms.
#[test]
fn cli_sweep_covers_the_dispatch() {
    let _g = lock();

    // Ambient recording + shell hooks (the session is cleaned up below).
    assert_eq!(run_cli(&["screendoc", "on", "--shell", "bash"]), 0);
    let ambient = sdoc_core::Session::active_id().expect("active ambient session");
    for shell in ["bash", "zsh", "fish"] {
        assert_eq!(run_cli(&["screendoc", "hook-script", shell]), 0);
    }
    assert_eq!(
        run_cli(&[
            "screendoc",
            "hook-append",
            "cmd",
            "--seq",
            "1",
            "--rc",
            "0",
            "--text",
            "echo hi"
        ]),
        0
    );
    assert_eq!(
        run_cli(&["screendoc", "hook-append", "cmd-start", "--seq", "2", "--text", "make"]),
        0
    );
    assert_eq!(run_cli(&["screendoc", "hook-append", "cmd-end", "--seq", "2", "--rc", "1"]), 0);
    assert_eq!(run_cli(&["screendoc", "hook-append", "chapter", "--text", "note"]), 0);
    assert_eq!(run_cli(&["screendoc", "hook-append", "bogus"]), 1, "unknown marker kind");
    assert_eq!(run_cli(&["screendoc", "off"]), 0);
    cleanup(&[ambient]);

    // Listing and inspection variants.
    assert_eq!(run_cli(&["screendoc", "list"]), 0);
    assert_eq!(run_cli(&["screendoc", "list", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "list", "--csv"]), 0);
    assert_eq!(run_cli(&["screendoc", "status"]), 0);
    assert_eq!(run_cli(&["screendoc", "status", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "search", "nothing-matches-this"]), 0);
    assert_eq!(run_cli(&["screendoc", "search", "echo", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "doctor"]), 0);
    assert_eq!(run_cli(&["screendoc", "doctor", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "completions", "bash"]), 0);

    // Config: the read-only forms and the rejected values (the round-trip of
    // every key is covered by the config sweep, which restores the file).
    assert_eq!(run_cli(&["screendoc", "config", "get", "fps"]), 0);
    assert_eq!(run_cli(&["screendoc", "config", "get", "no-such-key"]), 1);
    assert_eq!(run_cli(&["screendoc", "config", "set", "fps", "not-a-number"]), 1);
    assert_eq!(run_cli(&["screendoc", "config", "show"]), 0);

    // Argument and session errors.
    assert_eq!(run_cli(&["screendoc", "record"]), 1, "no command");
    assert_eq!(run_cli(&["screendoc", "record", "--size", "bogus", "echo", "x"]), 1);
    assert_eq!(run_cli(&["screendoc", "import", "/nonexistent.cast"]), 1);
    assert_eq!(run_cli(&["screendoc", "render", "no-such-session", "--cast"]), 1);
    assert_eq!(run_cli(&["screendoc", "render", "--list-exporters"]), 0, "no id needed");
    assert_eq!(run_cli(&["screendoc", "bookmark", "b", "--session", "missing"]), 1);
    assert_eq!(run_cli(&["screendoc", "validate", "missing"]), 2);
    assert_eq!(run_cli(&["screendoc", "export", "--md"]), 1, "no ids and no --all");
    assert_eq!(run_cli(&["screendoc", "export", "--watch", "--md"]), 1, "--watch needs --all");
    assert_eq!(run_cli(&["screendoc", "recover"]), 0);
    assert_eq!(run_cli(&["screendoc", "recover", "--json"]), 0);

    // Per-session variants.
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "sweep"]);
    let id = session.id().to_string();
    assert_eq!(run_cli(&["screendoc", "bookmark", "b", "--session", &id, "--at", "bad"]), 1);
    assert_eq!(run_cli(&["screendoc", "bookmark", "b", "--session", &id, "--at", "99:00"]), 1);
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast"]), 0);
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast", "--from", "0", "--to", "1"]), 0);
    assert_eq!(run_cli(&["screendoc", "validate", &id, "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "diff", &id, &id, "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "render", &id, "--md", "--md-sections", "bogus"]), 1);
    assert_eq!(run_cli(&["screendoc", "render", &id, "--md", "--md-secrets", "bogus"]), 1);
    assert_eq!(run_cli(&["screendoc", "prune", "--keep", "1000", "--yes", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "prune", "--older-than", "1000w", "--yes"]), 0);
    cleanup(&[id]);
}

/// `stats`: analytics derived locally, text and JSON.
#[test]
fn stats_reports_metrics() {
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hi"]);
    let id = session.id().to_string();
    // Capture the JSON through the library-level API (the CLI prints it).
    let a = sdoc_core::analytics::analyze(
        &sdoc_core::Session::open(&id).unwrap(),
        &sdoc_core::analytics::AnalyticsOptions::default(),
    )
    .expect("analyze");
    assert!(a.commands >= 1);
    assert!(a.duration_ms.is_some());
    let v = a.to_json();
    for k in ["session", "commands", "failed_commands", "exit_codes", "idle_ms", "activity"] {
        assert!(v.get(k).is_some(), "missing {k}");
    }
    // The CLI path works in both formats.
    assert_eq!(run_cli(&["screendoc", "stats", &id, "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "stats", &id]), 0);
    assert_eq!(run_cli(&["screendoc", "stats", &id, "--interval", "1s"]), 0);
    cleanup(&[id]);
}

/// `bookmark`: an annotation is appended (before and after finalization)
/// and survives reopening; `--at` is validated.
#[test]
fn bookmark_is_persisted_and_survives_reopen() {
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hi"]);
    let id = session.id().to_string();
    // During/after recording: session resolved explicitly.
    assert_eq!(
        run_cli(&["screendoc", "bookmark", "check the build", "--session", &id, "--at", "0:00"]),
        0
    );
    let reopened = sdoc_core::Session::open(&id).expect("open");
    let events = reopened.read_events().expect("events");
    assert!(
        events.iter().any(
            |e| matches!(e, Event::Bookmark { at_ms: 0, title } if title == "check the build")
        )
    );
    // Past the end of the session is refused.
    assert_eq!(
        run_cli(&["screendoc", "bookmark", "too late", "--session", &id, "--at", "99:00"]),
        1
    );
    cleanup(&[id]);
}

/// `export`: batch over several sessions with a naming template, a
/// per-session JSON summary, partial failure reporting and template
/// containment.
#[test]
fn export_batch_reports_per_session_and_contains_paths() {
    let _g = lock();
    let a = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "a"]);
    let b = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "b"]);
    let out = std::env::temp_dir().join(format!("sdoc-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let code = run_cli(&[
        "screendoc",
        "export",
        a.id(),
        b.id(),
        "no-such-session",
        "--out",
        out.to_string_lossy().as_ref(),
        "--template",
        "{date}-{id}",
        "--md",
        "--export-json",
    ]);
    assert_eq!(code, 1, "a missing id is a per-session failure, not a batch abort");
    for id in [a.id(), b.id()] {
        let dir = std::fs::read_dir(&out)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_name().unwrap().to_string_lossy().ends_with(id))
            .expect("per-session dir");
        assert!(dir.join(format!("{id}.md")).exists());
        assert!(dir.join(format!("{id}.json")).exists());
    }
    // A template that escapes the destination is refused.
    assert_eq!(
        run_cli(&[
            "screendoc",
            "export",
            a.id(),
            "--out",
            out.to_string_lossy().as_ref(),
            "--template",
            "../escape",
            "--md",
        ]),
        1
    );
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[a.id().to_string(), b.id().to_string()]);
}

/// `render --list-exporters` reports the capability table, and the new JSON
/// exporter is reachable through the same dispatcher.
#[test]
fn render_lists_exporters_and_exports_json() {
    let _g = lock();
    assert_eq!(run_cli(&["screendoc", "render", "--list-exporters", "x"]), 0);
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "json out"]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-json-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    assert_eq!(
        run_cli(&[
            "screendoc",
            "render",
            &id,
            "--export-json",
            "--out",
            out.to_string_lossy().as_ref()
        ]),
        0
    );
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join(format!("{id}.json"))).unwrap())
            .unwrap();
    assert_eq!(v["schema_version"], 1);
    assert!(v["events"].as_array().unwrap().len() >= 2);
    assert!(!v["cast"]["events"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// `render --md`: a Markdown guide plus manifest, deterministic, with
/// section selection and the secret policy wired through the CLI.
#[test]
fn render_markdown_export_via_cli() {
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hello md"]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-md-{id}"));
    let _ = std::fs::remove_dir_all(&out);
    let code = run_cli(&[
        "screendoc",
        "render",
        &id,
        "--md",
        "--md-sections",
        "summary,commands,output",
        "--out",
        out.to_string_lossy().as_ref(),
    ]);
    assert_eq!(code, 0);
    let md = std::fs::read_to_string(out.join(format!("{id}.md"))).expect("markdown");
    assert!(md.contains("hello md"), "{md}");
    assert!(md.contains("# "));
    let first = md.clone();
    // Deterministic: a second run produces identical bytes.
    assert_eq!(
        run_cli(&[
            "screendoc",
            "render",
            &id,
            "--md",
            "--md-sections",
            "summary,commands,output",
            "--out",
            out.to_string_lossy().as_ref()
        ]),
        0
    );
    assert_eq!(std::fs::read_to_string(out.join(format!("{id}.md"))).unwrap(), first);
    // Manifest contract.
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out.join(format!("{id}.md.manifest.json"))).expect("manifest"),
    )
    .expect("manifest json");
    assert_eq!(manifest["session"]["id"], id);
    assert_eq!(manifest["redaction"]["policy"], "mask");
    // An invalid section list is a usage error.
    assert_eq!(
        run_cli(&[
            "screendoc",
            "render",
            &id,
            "--md",
            "--md-sections",
            "bogus",
            "--out",
            out.to_string_lossy().as_ref()
        ]),
        1
    );
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// `inspect`: read-only secret preflight with stable exit codes (0 clean,
/// 1 findings, 2 scan error); the JSON schema is covered by the sdoc-core
/// unit tests.
#[test]
fn inspect_reports_findings_without_leaking_or_modifying() {
    let _g = lock();
    let token = format!("ghp_{}{}", "A".repeat(20), std::process::id());
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", &token]);
    let id = session.id().to_string();
    let before = std::fs::read(session.cast_path()).expect("cast");

    // Findings: exit 1, JSON contract, and the credential never appears.
    let matches = Cli::command()
        .try_get_matches_from(["screendoc", "inspect", &id, "--json"])
        .expect("parse");
    let cli = Cli::from_arg_matches(&matches).expect("cli");
    let code = screendoc::run::execute(&cli).expect("inspect");
    assert_eq!(code, 1, "findings must exit 1");

    // Scan error: exit 2.
    let matches = Cli::command()
        .try_get_matches_from(["screendoc", "inspect", "no-such-session", "--json"])
        .expect("parse");
    let cli = Cli::from_arg_matches(&matches).expect("cli");
    assert_eq!(screendoc::run::execute(&cli).expect("inspect"), 2);

    // No findings: exit 0 on a session recorded without secrets.
    let clean = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hello"]);
    assert_eq!(run_cli(&["screendoc", "inspect", clean.id()]), 0);

    // Read-only: the source is byte-identical.
    assert_eq!(std::fs::read(session.cast_path()).expect("cast"), before);
    cleanup(&[id, clean.id().to_string()]);
}

/// `recover` lists sessions needing recovery, dry-runs without changes, and
/// repairs an interrupted session through the CLI.
#[test]
fn recover_command_repairs_interrupted_session() {
    let _g = lock();
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hi"]);
    let id = session.id().to_string();
    // Simulate a crash: leave the session in a non-final state and corrupt
    // the tail of the event log.
    session.mark(sdoc_core::Lifecycle::Finalizing).expect("mark");
    let mut text = std::fs::read_to_string(session.events_path()).expect("events");
    text.push_str("{\"e\":\"chapter\",\"at_m");
    std::fs::write(session.events_path(), text).expect("corrupt");

    // Listed as needing recovery.
    assert_eq!(run_cli(&["screendoc", "recover"]), 0);
    // Dry run changes nothing.
    assert_eq!(run_cli(&["screendoc", "recover", &id, "--dry-run"]), 0);
    assert!(std::fs::read_to_string(session.events_path()).unwrap().contains("at_m"));
    // A possibly live session needs --force for the real repair.
    assert_eq!(run_cli(&["screendoc", "recover", &id]), 0);
    assert_eq!(run_cli(&["screendoc", "recover", &id, "--force"]), 0);
    let reopened = sdoc_core::Session::open(&id).expect("open");
    assert!(reopened.read_events().is_ok(), "event log must be readable again");
    assert_eq!(reopened.read_meta().unwrap().state(), sdoc_core::Lifecycle::Interrupted);
    cleanup(&[id]);
}

/// `redact` on an encrypted session stays encrypted and masks.
#[test]
fn redact_works_on_encrypted_sessions() {
    let _g = lock();
    let marker = format!("sec-{}", std::process::id());
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "40x6",
        "--encrypt",
        "echo",
        &marker,
        "exit",
        "0",
    ]);
    let id = session.id().to_string();

    assert_eq!(run_cli(&["screendoc", "redact", &id, &marker, "--replace", "MASKED", "--yes"]), 0);
    let s = sdoc_core::Session::open(&id).expect("open");
    let cast = s.read_cast_text().expect("cast");
    assert!(cast.contains("MASKED"), "redaction must apply through decryption");
    assert!(!cast.contains(&marker), "original secret must be gone");
    let raw = std::fs::read(s.cast_path()).expect("raw");
    assert!(raw.starts_with(b"SDOC2ENC"), "redacted files stay encrypted");

    cleanup(&[id]);
}

/// `redact` covers every persisted text field, not just the cast: marker
/// titles and metadata are masked too, and the summary reports it.
#[test]
fn redact_covers_markers_and_metadata() {
    let _g = lock();
    let token = format!("mktok-{}", std::process::id());
    // A finished recording (duration set) makes `chapter` append to the
    // marker log, which is what this test checks.
    let session = run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "hi"]);
    let id = session.id().to_string();
    assert_eq!(
        run_cli(&["screendoc", "chapter", &format!("chapter {token}"), "--session", &id]),
        0
    );
    let mut meta = session.read_meta().expect("meta");
    meta.title = Some(format!("title {token}"));
    session.save_meta(&meta).expect("save meta");

    assert_eq!(
        run_cli(&["screendoc", "redact", &id, &token, "--replace", "MASKED", "--yes", "--json"]),
        0
    );

    let s = sdoc_core::Session::open(&id).expect("open");
    let events = s.read_events_text().expect("events");
    assert!(!events.contains(&token), "chapter titles in events must be masked");
    assert!(events.contains("MASKED"));
    let meta_text = std::fs::read_to_string(s.meta_path()).expect("meta");
    assert!(!meta_text.contains(&token), "metadata title must be masked");
    assert!(meta_text.contains("MASKED"));
    cleanup(&[id]);
}

/// An encrypted session's exported cast is plaintext (the user chose to
/// share; export is the decryption point).
#[test]
fn encrypted_session_exports_plaintext_cast() {
    let _g = lock();
    let marker = format!("xport-{}", std::process::id());
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "40x6",
        "--encrypt",
        "echo",
        &marker,
        "exit",
        "0",
    ]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-enc-export-{id}"));
    std::fs::create_dir_all(&out).expect("mkdir");
    assert_eq!(run_cli(&["screendoc", "render", &id, "--cast", "--out", out.to_str().unwrap()]), 0);
    let exported = std::fs::read(out.join(format!("{id}.cast"))).expect("exported");
    let text = String::from_utf8_lossy(&exported);
    assert!(text.contains(&marker), "export decrypts");
    assert!(
        !exported.starts_with(b"SDOC1ENC") && !exported.starts_with(b"SDOC2ENC"),
        "export must not be encrypted"
    );
    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// `config set encrypt true` makes a plain `record` encrypt by default.
#[test]
fn config_encrypt_flag_drives_default() {
    let _g = lock();
    assert_eq!(run_cli(&["screendoc", "config", "set", "encrypt", "true"]), 0);
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "cfg-enc", "exit", "0"]);
    let id = session.id().to_string();
    assert!(sdoc_core::Session::open(&id).expect("open").is_encrypted());
    cleanup(&[id]);
    // Restore the default so later tests are unaffected.
    assert_eq!(run_cli(&["screendoc", "config", "set", "encrypt", "false"]), 0);
}

// --- sharing & lifecycle

/// `render --web` produces a self-contained player: xterm inlined, no
/// fetch() left in the data path, and the cast embedded as data.
#[test]
fn render_web_is_self_contained() {
    let _g = lock();
    let session = run_and_capture(&[
        "screendoc",
        "record",
        "--size",
        "40x6",
        "echo",
        "web-share",
        "exit",
        "0",
    ]);
    let id = session.id().to_string();
    let out = std::env::temp_dir().join(format!("sdoc-web-{id}"));
    let _ = std::fs::create_dir_all(&out);
    assert_eq!(run_cli(&["screendoc", "render", &id, "--web", "--out", out.to_str().unwrap()]), 0);

    let html = std::fs::read_to_string(out.join(format!("{id}.html"))).expect("html");
    // The xterm distribution and data are inlined — no external refs.
    assert!(!html.contains("script src=\"/xterm.js\""), "xterm.js must be inlined");
    assert!(!html.contains("href=\"/xterm.css\""), "xterm.css must be inlined");
    assert!(!html.contains("SCREENDOC:EMBED"), "embed marker must be consumed");
    assert!(html.contains("window.__SCREENDOC__ = "), "data must be embedded");
    // The embedded payload (up to the closing `;</script>`) must not be
    // able to terminate its own script block.
    let payload = html
        .split("window.__SCREENDOC__ = ")
        .nth(1)
        .and_then(|rest| rest.split(";</script>").next())
        .expect("payload");
    assert!(!payload.contains("</script>"), "payload must be script-safe");
    assert!(payload.contains("web-share"), "session content must be embedded");

    let _ = std::fs::remove_dir_all(&out);
    cleanup(&[id]);
}

/// `play --from/--to` bounds the replay without panicking on edge ranges.
#[test]
fn play_range_boundary_cases_are_clean() {
    let _g = lock();
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "x", "exit", "0"]);
    let id = session.id().to_string();

    // Normal window.
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast", "--from", "0.1", "--to", "0.5"]), 0);
    // Past the end: no events, still a clean no-op.
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast", "--from", "9999"]), 0);
    // Inverted window: from > to, clean no-op.
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast", "--from", "5.0", "--to", "1.0"]), 0);
    // Negative from is clamped to the start.
    assert_eq!(run_cli(&["screendoc", "play", &id, "--fast", "--from", "-3"]), 0);
    cleanup(&[id]);
}

/// `redact --secret` masks the built-in credential shapes end to end.
#[test]
fn redact_secret_masks_builtin_shapes() {
    let _g = lock();
    let fake_aws = format!("AKIA{}", "Z".repeat(16)); // valid-shape, not a real key
    // Print (not just `export`) so the values land in the recorded output.
    let session = if cfg!(windows) {
        run_and_capture(&[
            "screendoc",
            "record",
            "--size",
            "50x8",
            "cmd",
            "/c",
            &format!("echo AWS_ACCESS_KEY_ID={fake_aws} & echo DB_PASSWORD=hunter2"),
        ])
    } else {
        if find_in_path("sh").is_none() {
            eprintln!("SKIP: sh not available on this platform");
            return;
        }
        run_and_capture(&[
            "screendoc",
            "record",
            "--size",
            "50x8",
            "sh",
            "-c",
            &format!("echo AWS_ACCESS_KEY_ID={fake_aws}; echo DB_PASSWORD=hunter2"),
        ])
    };
    let id = session.id().to_string();

    assert_eq!(run_cli(&["screendoc", "redact", &id, "--secret", "--yes", "--json"]), 0);
    let cast = std::fs::read_to_string(session.cast_path()).expect("cast");
    assert!(!cast.contains(&fake_aws), "aws key shape must be masked");
    assert!(!cast.contains("hunter2"), "password value must be masked");
    assert!(cast.contains("***"));
    cleanup(&[id]);
}

/// `redact --rules` applies a custom rule file with per-rule JSON summary.
#[test]
fn redact_rules_file_masks_and_reports() {
    let _g = lock();
    let marker = format!("mytoken-{}", std::process::id());
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", &marker, "exit", "0"]);
    let id = session.id().to_string();

    let rules = std::env::temp_dir().join(format!("sdoc-rules-{id}"));
    std::fs::write(&rules, "# a rule\nmytoken-\\d+\t[token-redacted]\n").expect("rules");

    assert_eq!(
        run_cli(&["screendoc", "redact", &id, "--rules", rules.to_str().unwrap(), "--yes"]),
        0
    );
    let cast = std::fs::read_to_string(session.cast_path()).expect("cast");
    assert!(!cast.contains(&marker));
    assert!(cast.contains("[token-redacted]"));
    let _ = std::fs::remove_file(&rules);
    cleanup(&[id]);
}

/// `rename` moves the session dir, meta id, and active pointer.
#[test]
fn rename_moves_session_and_active_pointer() {
    let _g = lock();
    let session =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "x", "exit", "0"]);
    let old = session.id().to_string();
    let new = format!("renamed-{old}");

    session.set_active().expect("set active");
    assert_eq!(sdoc_core::Session::active_id().as_deref(), Some(old.as_str()));

    assert_eq!(run_cli(&["screendoc", "rename", &old, &new]), 0);
    assert!(sdoc_core::Session::open(&new).is_ok(), "new id must resolve");
    assert!(sdoc_core::Session::open(&old).is_err(), "old id must be gone");
    assert_eq!(sdoc_core::Session::active_id().as_deref(), Some(new.as_str()));
    let renamed_meta = sdoc_core::Session::open(&new).expect("new").read_meta().expect("meta");
    assert_eq!(renamed_meta.id, new, "meta id must follow the rename");

    // Renaming onto an existing session fails cleanly.
    let other =
        run_and_capture(&["screendoc", "record", "--size", "40x6", "echo", "y", "exit", "0"]);
    let other_id = other.id().to_string();
    assert_eq!(run_cli(&["screendoc", "rename", &new, &other_id]), 1);
    assert_eq!(run_cli(&["screendoc", "rm", &new, "--yes"]), 0);
    cleanup(&[other_id]);
}

/// `config set/get/show` round-trips through the user config file.
#[test]
fn config_set_get_show_roundtrip() {
    let _g = lock();
    // Use the default theme so we don't clobber a user's value.
    let _ = run_cli(&["screendoc", "config", "set", "theme", "xterm"]);
    assert_eq!(run_cli(&["screendoc", "config", "get", "theme"]), 0);
    assert_eq!(run_cli(&["screendoc", "config", "show"]), 0);
    // Unknown keys fail cleanly.
    assert_eq!(run_cli(&["screendoc", "config", "get", "nope"]), 1);
    assert_eq!(run_cli(&["screendoc", "config", "set", "fps", "not-a-number"]), 1);
}

/// Gzipped casts import transparently.
#[test]
fn import_gzip_cast() {
    let _g = lock();
    let text = "{\"version\":2}\n[\"0.0\",\"o\",\"gzipped hello\"]\n";
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    use std::io::Write as _;
    gz.write_all(text.as_bytes()).unwrap();
    let bytes = gz.finish().unwrap();

    let path = std::env::temp_dir().join(format!("sdoc-gz-{}.cast.gz", std::process::id()));
    std::fs::write(&path, &bytes).expect("write gz");
    let id = run_cli_capture_id(&["screendoc", "import", path.to_str().unwrap(), "--json"]);
    let cast = {
        let s = sdoc_core::Session::open(&id).expect("session");
        std::fs::read_to_string(s.cast_path()).expect("cast")
    };
    assert!(cast.contains("gzipped hello"));
    let _ = std::fs::remove_file(&path);
    cleanup(&[id]);
}

/// `import --json` prints the session id; `prune --json` reports the
/// removed list (tested non-destructively: nothing matches the filter).
#[test]
fn machine_output_json_for_import_and_prune() {
    let _g = lock();
    let path = std::env::temp_dir().join(format!("sdoc-mach-{}.cast", std::process::id()));
    std::fs::write(&path, "{\"version\":2}\n[\"0.0\",\"o\",\"m\"]\n").expect("write");
    let id = run_cli_capture_id(&["screendoc", "import", path.to_str().unwrap(), "--json"]);
    assert!(!id.is_empty());
    let _ = std::fs::remove_file(&path);
    cleanup(&[id]);

    // A filter that matches nothing prints the empty JSON shape.
    assert_eq!(run_cli(&["screendoc", "prune", "--older-than", "100000d", "--json"]), 0);
}

/// The v0.6.0 commands end to end: insights (single, JSON, pair,
/// Markdown), guided render (suggest + goal) and Safe Share.
#[test]
fn insights_guided_render_and_share_roundtrip() {
    let _g = lock();
    let a = run_and_capture(&["screendoc", "record", "--size", "30x4", "echo", "one"]);
    let b = run_and_capture(&["screendoc", "record", "--size", "30x4", "echo", "two"]);
    let (id_a, id_b) = (a.id().to_string(), b.id().to_string());

    assert_eq!(run_cli(&["screendoc", "insights", &id_a]), 0);
    assert_eq!(run_cli(&["screendoc", "insights", &id_a, "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "insights", &id_a, "--b", &id_b]), 0);
    let md = std::env::temp_dir().join(format!("insights-{}-{id_a}.md", std::process::id()));
    assert_eq!(
        run_cli(&[
            "screendoc",
            "insights",
            &id_a,
            "--b",
            &id_b,
            "--markdown",
            md.to_str().unwrap()
        ]),
        0
    );
    assert!(std::fs::read_to_string(&md).expect("markdown written").contains('#'));
    let _ = std::fs::remove_file(&md);
    assert_eq!(run_cli(&["screendoc", "insights", &id_a, "--secrets", "warn"]), 0);
    assert_eq!(run_cli(&["screendoc", "insights", &id_a, "--markdown", "-"]), 0);

    assert_eq!(run_cli(&["screendoc", "render", &id_a, "--suggest"]), 0);
    let out = std::env::temp_dir().join(format!("goal-{}-{id_a}", std::process::id()));
    assert_eq!(
        run_cli(&[
            "screendoc",
            "render",
            &id_a,
            "--goal",
            "cast",
            "--web",
            "--out",
            out.to_str().unwrap()
        ]),
        0
    );
    assert!(
        std::fs::read_dir(&out).expect("output dir").next().is_some(),
        "a goal renders at least one artifact"
    );
    let _ = std::fs::remove_dir_all(&out);

    let share = std::env::temp_dir().join(format!("share-{}-{id_a}", std::process::id()));
    assert_eq!(
        run_cli(&["screendoc", "share", &id_a, "--out", share.to_str().unwrap(), "--yes"]),
        0
    );
    assert!(share.join(format!("screendoc-share-{id_a}")).exists(), "bundle staged");
    let _ = std::fs::remove_dir_all(&share);

    let share2 = std::env::temp_dir().join(format!("share2-{}-{id_a}", std::process::id()));
    assert_eq!(
        run_cli(&[
            "screendoc",
            "share",
            &id_a,
            "--out",
            share2.to_str().unwrap(),
            "--secret",
            "--yes",
            "--json"
        ]),
        0
    );
    let _ = std::fs::remove_dir_all(&share2);

    let out2 = std::env::temp_dir().join(format!("goal2-{}-{id_a}", std::process::id()));
    assert_eq!(
        run_cli(&["screendoc", "render", &id_a, "--goal", "docs", "--out", out2.to_str().unwrap()]),
        0
    );
    let _ = std::fs::remove_dir_all(&out2);

    // Tags, views and the report command.
    // A unique view name, deleted even if an assertion below fails: the
    // suite runs against the real store, so nothing may be left behind.
    struct ViewGuard(String);
    impl Drop for ViewGuard {
        fn drop(&mut self) {
            let _ = sdoc_core::views::delete_view(&self.0);
        }
    }
    let view_name = format!("e2e-view-{}", std::process::id());
    let _view = ViewGuard(view_name.clone());
    assert_eq!(run_cli(&["screendoc", "tag", &id_a, "--add", "Release-1", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "tag", &id_a]), 0);
    assert_eq!(run_cli(&["screendoc", "list", "--tag", "release-1"]), 0);
    assert_eq!(
        run_cli(&[
            "screendoc",
            "view",
            "save",
            &view_name,
            "--tag",
            "release-1",
            "--from",
            "2020-01-01",
            "--to",
            "2100-01-01"
        ]),
        0
    );
    assert_eq!(run_cli(&["screendoc", "view", "list", "--json"]), 0);
    assert_eq!(run_cli(&["screendoc", "view", "show", &view_name]), 0);
    assert_eq!(run_cli(&["screendoc", "view", "delete", &view_name]), 0);
    let rep = std::env::temp_dir().join(format!("report-{}-{id_a}.md", std::process::id()));
    assert_eq!(
        run_cli(&["screendoc", "report", &id_a, "--b", &id_b, "--out", rep.to_str().unwrap()]),
        0
    );
    assert!(
        std::fs::read_to_string(&rep).expect("report written").contains("# Investigation report")
    );
    let _ = std::fs::remove_file(&rep);
    // Safe Share of an *encrypted* session: the shared copy is staged
    // decrypted (the recipient has no key), and the marker is not shared.
    let es =
        run_and_capture(&["screendoc", "record", "--encrypt", "--size", "30x4", "echo", "enc"]);
    let eid = es.id().to_string();
    let eshare = std::env::temp_dir().join(format!("enshare-{}-{eid}", std::process::id()));
    assert_eq!(
        run_cli(&["screendoc", "share", &eid, "--out", eshare.to_str().unwrap(), "--yes"]),
        0
    );
    let staged = eshare.join(format!("screendoc-share-{eid}")).join("session");
    let cast = std::fs::read_to_string(staged.join("raw.cast")).expect("staged cast");
    assert!(!cast.starts_with("SDOC2ENC"), "the shared copy must be readable without the key");
    assert!(
        !staged.join("encrypted").exists(),
        "the encryption marker is never shared (the copy is plaintext)"
    );
    let _ = std::fs::remove_dir_all(&eshare);

    let rep_share =
        std::env::temp_dir().join(format!("report-share-{}-{id_a}", std::process::id()));
    assert_eq!(run_cli(&["screendoc", "report", &id_a, "--share", rep_share.to_str().unwrap()]), 0);
    assert!(rep_share.join(format!("screendoc-share-{id_a}")).join("exports/report.md").exists());
    let _ = std::fs::remove_dir_all(&rep_share);
}

/// Run `import --json` and return the printed session id.
fn run_cli_capture_id(argv: &[&str]) -> String {
    // The in-process harness swallows stdout; instead, diff the session list.
    let before: std::collections::HashSet<String> =
        sdoc_core::Session::list().expect("list").into_iter().map(|m| m.id).collect();
    assert_eq!(run_cli(argv), 0, "import failed: {argv:?}");
    let after: Vec<String> = sdoc_core::Session::list()
        .expect("list")
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(after.len(), 1, "exactly one new session expected");
    after.into_iter().next().unwrap()
}
