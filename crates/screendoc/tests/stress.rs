//! Recovery and failure-injection stress suite (SDOC-TEST-002).
//!
//! Deterministic scenarios: a recorder killed with SIGKILL/SIGTERM, a
//! permission change during a session, concurrent writers, duplicate
//! finalization, a stale lock and repeated recovery. Randomized stress runs
//! stay out of the per-PR path; these are reproducible and bounded.
//!
//! Disk-full and interrupted-redaction cases are injected deterministically
//! in `sdoc-core`'s unit tests (`is_storage_full`, `failure_at_every_step_is_recoverable`),
//! where the transaction internals are reachable.

use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use sdoc_core::{Event, Lifecycle, Meta, Mode, Session};

/// These tests share the real session store; run them one at a time.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_screendoc")
}

fn cli(args: &[&str]) -> std::process::ExitStatus {
    Command::new(bin())
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run screendoc")
}

fn code(args: &[&str]) -> i32 {
    cli(args).code().unwrap_or(-1)
}

fn test_meta() -> Meta {
    Meta {
        id: sdoc_core::session::new_session_id(),
        lifecycle: None,
        started_unix_ms: sdoc_core::session::now_unix_ms(),
        shell: Some("bash".into()),
        cwd: None,
        mode: Mode::Wrapper,
        video: true,
        pane_target: None,
        duration_ms: None,
        title: None,
        group: None,
        event_schema: None,
        git: None,
    }
}

fn ids() -> std::collections::HashSet<String> {
    Session::list().unwrap().into_iter().map(|m| m.id).collect()
}

/// The session created since `before` and since `since_ms`.
///
/// Polling (the recorder may start slowly) and time-bounded: a session a
/// developer created concurrently, before the test started, is never selected.
fn new_since(before: &std::collections::HashSet<String>, since_ms: u64) -> Meta {
    for _ in 0..50 {
        if let Some(m) = Session::list()
            .unwrap()
            .into_iter()
            .find(|m| !before.contains(&m.id) && m.started_unix_ms >= since_ms)
        {
            return m;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no new session appeared");
}

/// A SIGTERM during recording finalizes in order: exit 130, a readable
/// session, nothing left needing recovery.
#[cfg(unix)]
#[test]
fn sigterm_during_recording_finalizes() {
    let _g = lock();
    let before = ids();
    let since = sdoc_core::session::now_unix_ms();
    let mut child = Command::new(bin())
        .args(["record", "--size", "40x6", "sleep", "30"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _ = new_since(&before, since); // the session exists before the signal
    assert!(
        Command::new("kill").arg("-TERM").arg(child.id().to_string()).status().unwrap().success()
    );
    let st = child.wait().unwrap();
    assert_eq!(st.code(), Some(130), "an interrupted recording exits 130");
    let m = new_since(&before, since);
    assert_eq!(m.state(), Lifecycle::Finalized, "a handled signal finalizes");
    let s = Session::open(&m.id).unwrap();
    assert!(s.read_cast_text().is_ok());
    s.remove().unwrap();
}

/// A SIGKILL leaves the session in `recording`; recovery repairs it with
/// `--force` and the result stays readable and honest about lost data.
#[cfg(unix)]
#[test]
fn sigkill_leaves_a_recoverable_session() {
    let _g = lock();
    let before = ids();
    let since = sdoc_core::session::now_unix_ms();
    let mut child = Command::new(bin())
        .args(["record", "--size", "40x6", "sleep", "30"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _ = new_since(&before, since);
    child.kill().unwrap();
    child.wait().unwrap();
    let m = new_since(&before, since);
    assert_eq!(m.state(), Lifecycle::Recording, "a hard kill leaves it recording");
    // It is discoverable without an id (a crashed recording must not hide).
    assert!(m.state().needs_recovery());
    assert_eq!(code(&["recover", &m.id, "--force"]), 0);
    let s = Session::open(&m.id).unwrap();
    assert_eq!(s.read_meta().unwrap().state(), Lifecycle::Interrupted);
    assert!(s.read_cast_text().is_ok(), "the recovered prefix stays readable");
    // Repeated recovery is idempotent.
    assert_eq!(code(&["recover", &m.id, "--force"]), 0);
    s.remove().unwrap();
}

/// Concurrent appends from several processes are serialized: no bookmark is
/// lost and the encrypted log stays readable.
#[test]
fn concurrent_bookmarks_are_not_lost() {
    let _g = lock();
    let s = Session::create_encrypted(&test_meta()).expect("encrypted session");
    let mut kids = Vec::new();
    for i in 0..6 {
        kids.push((
            format!("note-{i}"),
            Command::new(bin())
                .args(["bookmark", &format!("note-{i}"), "--session", s.id(), "--at", "0"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        ));
    }
    for (name, k) in kids {
        let out = k.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "bookmark {name} failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let events = s.read_events().expect("log still readable");
    let notes: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Bookmark { title, .. } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 6, "every concurrent append survives: {notes:?}");
    s.remove().unwrap();
}

/// Stopping an already finalized session twice is safe.
#[test]
fn duplicate_stop_is_safe() {
    let _g = lock();
    let before = ids();
    let since = sdoc_core::session::now_unix_ms();
    let st = cli(&["record", "--size", "40x6", "echo", "hi"]);
    assert!(st.success());
    let id = new_since(&before, since).id;
    assert_eq!(code(&["stop", "--session", &id]), 0);
    assert_eq!(code(&["stop", "--session", &id]), 0);
    assert_eq!(code(&["validate", &id]), 0, "the session is still valid");
    Session::open(&id).unwrap().remove().unwrap();
}

/// An unreadable file is reported (and exits 1), then repaired once it can
/// be read again - never silently ignored.
#[cfg(unix)]
#[test]
fn permission_error_is_reported_then_repaired() {
    use std::os::unix::fs::PermissionsExt;
    let _g = lock();
    let s = Session::create(&test_meta()).expect("create");
    s.append_event(&Event::Chapter {
        at_ms: 1,
        title: "x".into(),
        source: sdoc_core::ChapterSource::Manual,
    })
    .unwrap();
    let guard = s.begin_finalize().unwrap();
    s.seal().unwrap();
    guard.commit().unwrap();
    let p = s.events_path();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(code(&["recover", s.id()]), 1, "an unreadable artifact is a failure");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(code(&["recover", s.id()]), 0);
    assert_eq!(code(&["validate", s.id()]), 0);
    s.remove().unwrap();
}

/// A stale lock is reclaimed only when its holder is provably dead; an
/// unidentifiable one fails closed instead.
#[cfg(unix)]
#[test]
fn stale_lock_is_reclaimed() {
    let _g = lock();
    let s = Session::create(&test_meta()).expect("create");
    let lockfile = s.dir().join(".session.lock");
    let age = |f: &std::path::Path| {
        assert!(
            Command::new("touch")
                // -t is portable (GNU and BSD); a 2020 timestamp is definitely stale.
                .args(["-t", "202001010000", f.to_str().unwrap()])
                .status()
                .unwrap()
                .success()
        );
    };

    // No pid to check: liveness is unknown, so age alone must not reclaim.
    std::fs::write(&lockfile, b"dead-process-lock").unwrap();
    age(&lockfile);
    assert_ne!(
        code(&["redact", s.id(), "--secret", "--yes"]),
        0,
        "an unidentifiable lock fails closed"
    );
    std::fs::remove_file(&lockfile).unwrap();

    // A dead holder's lock is reclaimed.
    let mut child = Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    std::fs::write(&lockfile, format!("{dead}-0-thread")).unwrap();
    age(&lockfile);
    assert_eq!(code(&["redact", s.id(), "--secret", "--yes"]), 0, "the stale lock is reclaimed");
    assert_eq!(code(&["validate", s.id()]), 0);
    s.remove().unwrap();
}
