//! Cross-platform security regression suite.
//!
//! One place for the security invariants, run natively on Linux, macOS and
//! Windows in CI. Each test asserts real OS state (permission bits, ACLs,
//! filesystem contents), not just return values, and every platform that
//! cannot assert something says so with an explicit `SKIP:` line instead of
//! silently passing.

use std::sync::Mutex;

use sdoc_core::{Event, Lifecycle, Meta, Mode, Session};

/// These tests share the real session store; run them one at a time.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn find_in_path(tool: &str) -> bool {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::var("PATH").unwrap_or_default().split(if cfg!(windows) { ';' } else { ':' }).any(
        |d| exts.iter().any(|ext| std::path::Path::new(d).join(format!("{tool}{ext}")).is_file()),
    )
}

fn test_meta(title: Option<&str>) -> Meta {
    Meta {
        id: sdoc_core::session::new_session_id(),
        lifecycle: None,
        started_unix_ms: sdoc_core::session::now_unix_ms(),
        shell: Some("bash".into()),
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

/// The store and key are owner-only: Unix modes, or a verified Windows ACL.
#[test]
fn storage_is_owner_only() {
    let _g = lock();
    let s = Session::create(&test_meta(None)).expect("create session");
    let key = sdoc_core::SessionKey::load_or_create().expect("key");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| p.symlink_metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(s.dir()), 0o700, "session dir");
        for f in ["events.jsonl", "markers.jsonl", "raw.cast", "meta.json"] {
            assert_eq!(mode(&s.dir().join(f)), 0o600, "{f}");
        }
        assert_eq!(mode(&sdoc_core::SessionKey::key_path()), 0o600, "key");
        assert_eq!(mode(&sdir()), 0o700, "data root");
    }
    #[cfg(windows)]
    {
        // Assert the actual ACL state, not a return value.
        sdoc_winacl::verify(s.dir()).expect("session dir ACL");
        sdoc_winacl::verify(&sdoc_core::SessionKey::key_path()).expect("key ACL");
    }
    #[cfg(not(any(unix, windows)))]
    eprintln!("SKIP: no permission model asserted on this platform");
    let _ = key;
    s.remove().unwrap();
}

fn sdir() -> std::path::PathBuf {
    sdoc_core::session::data_root()
}

/// A read with a missing key must fail and must never mint a new key.
///
/// Runs in a child process with an isolated store (`SCREENDOC_DATA_ROOT`),
/// so the real key is never touched.
#[test]
fn reads_never_create_a_key() {
    let _g = lock();
    let root = std::env::temp_dir().join(format!("sdoc-isolated-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let run = |args: &[&str]| -> std::process::Output {
        std::process::Command::new(env!("CARGO_BIN_EXE_screendoc"))
            .args(args)
            .env("SCREENDOC_DATA_ROOT", &root)
            .output()
            .expect("run screendoc")
    };
    assert!(run(&["record", "--size", "40x6", "--encrypt", "echo", "hi"]).status.success());
    let entry = std::fs::read_dir(root.join("sessions"))
        .expect("sessions dir")
        .flatten()
        .next()
        .expect("one session");
    let id = entry.file_name().to_string_lossy().into_owned();
    let key = root.join("key");
    assert!(key.exists(), "recording with --encrypt creates the key");
    std::fs::remove_file(&key).expect("remove the isolated key");
    let read = run(&["play", &id, "--fast"]);
    assert!(!read.status.success(), "reading without the key must fail");
    assert!(!key.exists(), "a read must never create a key");
    let _ = std::fs::remove_dir_all(&root);
}

/// A symlinked session directory is never opened, read or cleaned.
#[test]
fn symlinked_session_is_not_opened() {
    let _g = lock();
    let real = Session::create(&test_meta(None)).expect("create");
    let id = real.id().to_string();
    let alias = sdoc_core::session::sessions_dir().join(format!("{id}-link"));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(real.dir(), &alias);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(real.dir(), &alias);
    #[cfg(not(any(unix, windows)))]
    let made: std::io::Result<()> = Err(std::io::Error::other("no symlink support"));
    if made.is_err() {
        eprintln!("SKIP: symlinks not permitted on this platform/account");
        real.remove().unwrap();
        return;
    }
    let res = Session::open(&format!("{id}-link"));
    let _ = std::fs::remove_file(&alias);
    real.remove().unwrap();
    assert!(res.is_err(), "a symlinked session must not open");
}

/// Redaction leaves no plaintext copy of a secret in *any* persisted
/// artifact: content files, metadata, the raw capture, or derived frames.
#[test]
fn redaction_leaves_no_plaintext_copy() {
    let _g = lock();
    let token = format!("AKIA{}", "Q".repeat(16));
    let m = test_meta(Some(&token));
    let s = Session::create(&m).expect("create");
    s.append_event(&Event::Command {
        at_ms: 1,
        seq: 1,
        exit_code: 0,
        command: format!("export KEY={token}"),
    })
    .unwrap();
    s.append_marker_record(&sdoc_core::MarkerRecord {
        ts_unix_ms: 1,
        marker: sdoc_core::Marker::Chapter { title: token.clone() },
    })
    .unwrap();
    s.write_cast_text(&format!("[0.0, \"o\", \"{token}\"]\n")).unwrap();
    std::fs::write(s.raw_capture_path(), &token).unwrap();
    std::fs::create_dir_all(s.frames_dir()).unwrap();
    std::fs::write(s.frames_dir().join("f.png"), &token).unwrap();

    sdoc_core::redact_session(&s, &token, "***").expect("redact");

    // Walk every remaining file (any type) and assert the secret is gone.
    let mut stack = vec![s.dir().to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let bytes = std::fs::read(&p).unwrap();
            assert!(
                !String::from_utf8_lossy(&bytes).contains(&token),
                "secret left in {}",
                p.display()
            );
        }
    }
    // The stale derived frame is gone entirely.
    assert!(!s.frames_dir().join("f.png").exists());
    s.remove().unwrap();
}

/// Safe Share fails closed when an artifact cannot be inspected.
#[test]
fn safe_share_fails_closed() {
    let _g = lock();
    let s = Session::create(&test_meta(None)).expect("create");
    std::fs::create_dir_all(s.frames_dir()).unwrap();
    std::fs::write(s.frames_dir().join("stale.png"), b"png").unwrap();
    let report = sdoc_core::inspect_session(&s, &sdoc_core::secret_rules()).expect("inspect");
    assert!(!report.is_complete(), "an uninspectable artifact must not look clean");
    s.remove().unwrap();
}

/// A finished session's metadata says so; a crash never looks finalized.
#[test]
fn lifecycle_distinguishes_crash_from_finish() {
    let _g = lock();
    let s = Session::create(&test_meta(None)).expect("create");
    assert_eq!(s.read_meta().unwrap().state(), Lifecycle::Recording, "a fresh session");
    let guard = s.begin_finalize().unwrap();
    assert_eq!(s.read_meta().unwrap().state(), Lifecycle::Finalizing);
    guard.commit().unwrap();
    assert_eq!(s.read_meta().unwrap().state(), Lifecycle::Finalized);
    s.remove().unwrap();
}

/// Unicode names are handled end to end (title and output directory).
#[test]
fn unicode_paths_and_titles() {
    let _g = lock();
    let s = Session::create(&test_meta(Some("déploiement ✓ 日本語"))).expect("create");
    let out = std::env::temp_dir().join(format!("sdoc-ünicode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let report = sdoc_render::export(
        &s,
        &[sdoc_render::Exporter::Markdown],
        &sdoc_render::ExportOptions::new(&out),
        &sdoc_core::Config::default(),
    )
    .expect("export");
    assert!(report.failures.is_empty());
    let md = std::fs::read_dir(&out)
        .unwrap()
        .flatten()
        .find(|e| e.path().extension().is_some_and(|x| x == "md"))
        .expect("markdown file");
    assert!(std::fs::read_to_string(md.path()).unwrap().contains("日本語"));
    let _ = std::fs::remove_dir_all(&out);
    s.remove().unwrap();
}

/// A long output path works where the platform supports it.
#[test]
fn long_output_paths() {
    let _g = lock();
    if cfg!(windows) {
        eprintln!("SKIP: long paths need opt-in Windows configuration");
        return;
    }
    let s = Session::create(&test_meta(None)).expect("create");
    let base = std::env::temp_dir().join(format!("sdoc-long-{}", std::process::id()));
    let mut out = base.clone();
    out.push("a".repeat(120));
    out.push("b".repeat(120));
    let _ = std::fs::remove_dir_all(&base);
    let report = sdoc_render::export(
        &s,
        &[sdoc_render::Exporter::Json],
        &sdoc_render::ExportOptions::new(&out),
        &sdoc_core::Config::default(),
    )
    .expect("export");
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert!(out.exists());
    let _ = std::fs::remove_dir_all(&base);
    s.remove().unwrap();
}

/// The tmux capture is private and removed once the recorder shuts down.
///
/// Both CLI children share an isolated store, so a developer's recording is
/// never stopped or deleted.
#[cfg(unix)]
#[test]
fn tmux_capture_is_cleaned_on_stop() {
    let _g = lock();
    if !find_in_path("tmux") {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let store = std::env::temp_dir().join(format!("sdoc-tmux-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    let sdoc = env!("CARGO_BIN_EXE_screendoc");
    let name = format!("sdoc-sec-{}", std::process::id());
    let started = std::process::Command::new("tmux")
        .args(["new-session", "-d", "-s", &name, "echo hi; sleep 5"])
        .status()
        .map(|st| st.success())
        .unwrap_or(false);
    if !started {
        eprintln!("SKIP: cannot start a tmux server");
        return;
    }
    let mut child = std::process::Command::new(sdoc)
        .args(["record", "--tmux", &format!("{name}:0")])
        .env("SCREENDOC_DATA_ROOT", &store)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn recorder");
    // Wait for the recorder to mark its session active.
    let mut active = String::new();
    for _ in 0..50 {
        active =
            std::fs::read_to_string(store.join("current")).unwrap_or_default().trim().to_string();
        if !active.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!active.is_empty(), "the recorder marked its session active");
    let stopped = std::process::Command::new(sdoc)
        .args(["stop", "--session", &active])
        .env("SCREENDOC_DATA_ROOT", &store)
        .status()
        .expect("stop");
    assert!(stopped.success());
    // Shut the recorder down (SIGTERM); its own stop path removes the capture.
    let _ = std::process::Command::new("kill").arg("-TERM").arg(child.id().to_string()).status();
    let _ = child.wait();
    let raw = store.join("sessions").join(&active).join("raw.bin");
    assert!(!raw.exists(), "raw.bin must be removed once the recorder stops");
    let _ = std::process::Command::new("tmux").args(["kill-session", "-t", &name]).status();
    let _ = std::fs::remove_dir_all(&store);
}
