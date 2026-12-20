use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::err::{CoreError, Result};
use crate::event::{Event, Meta};
use crate::markers::MarkerRecord;

/// The on-disk home of all screendoc data (`~/.screendoc`).
pub fn data_root() -> PathBuf {
    // An explicit store location wins (tests, CI, release smoke). It is
    // local-only, like the default.
    if let Some(root) = std::env::var_os("SCREENDOC_DATA_ROOT").filter(|v| !v.is_empty()) {
        return PathBuf::from(root);
    }
    match dirs::home_dir() {
        Some(h) => h.join(".screendoc"),
        None => PathBuf::from(".screendoc"),
    }
}

/// Directory that holds all sessions.
pub fn sessions_dir() -> PathBuf {
    data_root().join("sessions")
}

/// Create the data root if needed, owner-only, and refuse unsafe layouts.
///
/// The store holds terminal output that may contain secrets, so a data
/// root that is a symlink (it could be repointed elsewhere between
/// runs), not a directory, or writable by other users is an error
/// rather than something to silently use.
pub fn ensure_data_root() -> Result<()> {
    let root = data_root();
    match fs::symlink_metadata(&root) {
        Ok(meta) => audit_data_root_meta(&root, &meta)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    create_dir_private(&root)?;
    audit_data_root(&root)?;
    #[cfg(not(unix))]
    sdoc_winacl::restrict(&root, true)?;
    #[cfg(unix)]
    {
        // An existing root may predate the private-storage policy (or have
        // been widened); it is screendoc's own directory, so tighten it.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Create `dir` and any missing ancestors, each owner-only (0700) at
/// creation time on Unix, so no directory is ever group/other-accessible.
pub(crate) fn create_dir_private(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}

/// Problems found in the on-disk store (used by `doctor` and
/// [`ensure_data_root`]).
#[derive(Debug, Clone)]
pub struct StorageFinding {
    /// Path the finding concerns.
    pub path: PathBuf,
    /// What is wrong.
    pub problem: String,
    /// How to fix it.
    pub fix: String,
}

impl std::fmt::Display for StorageFinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} ({})", self.path.display(), self.problem, self.fix)
    }
}

/// Inspect the data root, key file and session directories for unsafe
/// permissions or layouts. Returns an empty list when everything is
/// sound; never mutates anything.
pub fn audit_storage() -> Vec<StorageFinding> {
    audit_storage_at(&data_root())
}

/// [`audit_storage`] for an explicit store root (tests can then use a
/// synthetic store instead of the user's own).
pub fn audit_storage_at(root: &Path) -> Vec<StorageFinding> {
    let mut out = Vec::new();
    let root = root.to_path_buf();
    match fs::symlink_metadata(&root) {
        Err(_) => return out,
        Ok(meta) if meta.file_type().is_symlink() => out.push(StorageFinding {
            path: root.clone(),
            problem: "data root is a symlink".into(),
            fix: "replace it with a real directory".into(),
        }),
        Ok(meta) if !meta.is_dir() => out.push(StorageFinding {
            path: root.clone(),
            problem: "data root is not a directory".into(),
            fix: "remove or rename it".into(),
        }),
        Ok(_) => {}
    }
    audit_permissions(&root, 0o700, &mut out);
    #[cfg(windows)]
    if let Err(e) = sdoc_winacl::verify(&root) {
        out.push(StorageFinding {
            path: root.clone(),
            problem: format!("unsafe ACL ({e})"),
            fix: "run any screendoc command that writes (it re-applies the ACL)".into(),
        });
    }
    let key = root.join("key");
    match fs::symlink_metadata(&key) {
        Ok(meta) if meta.file_type().is_symlink() => out.push(StorageFinding {
            path: key.clone(),
            problem: "key file is a symlink".into(),
            fix: "remove it and let screendoc recreate the key".into(),
        }),
        Ok(meta) if !meta.is_file() => out.push(StorageFinding {
            path: key.clone(),
            problem: "key file is not a regular file".into(),
            fix: "remove it and let screendoc recreate the key".into(),
        }),
        Ok(_) => {
            audit_permissions(&key, 0o600, &mut out);
            #[cfg(windows)]
            if let Err(e) = sdoc_winacl::verify(&key) {
                out.push(StorageFinding {
                    path: key.clone(),
                    problem: format!("unsafe ACL ({e})"),
                    fix: format!(
                        "icacls \"{}\" /inheritance:r /grant:r \"%USERNAME%:F\"",
                        key.display()
                    ),
                });
            }
        }
        Err(_) => {}
    }
    let sessions = root.join("sessions");
    if let Ok(entries) = fs::read_dir(&sessions) {
        for entry in entries.flatten() {
            let path = entry.path();
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() => out.push(StorageFinding {
                    path: path.clone(),
                    problem: "session is a symlink".into(),
                    fix: "sessions must be real directories".into(),
                }),
                Ok(meta) if meta.is_dir() => {
                    audit_permissions(&path, 0o700, &mut out);
                    #[cfg(windows)]
                    if let Err(e) = sdoc_winacl::verify(&path) {
                        let id = entry.file_name().to_string_lossy().into_owned();
                        out.push(StorageFinding {
                            path: path.clone(),
                            problem: format!("unsafe ACL ({e})"),
                            fix: format!("screendoc recover {id}"),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Record a finding when `path` is accessible by group/other on Unix.
fn audit_permissions(path: &Path, expected: u32, out: &mut Vec<StorageFinding>) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                out.push(StorageFinding {
                    path: path.to_path_buf(),
                    problem: format!("permissions {mode:o}, expected {expected:o}"),
                    fix: format!("chmod {expected:o} {}", path.display()),
                });
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (path, expected, out);
}

/// [`ensure_data_root`] plus a hard failure on unsafe findings; used
/// when writing sessions, where silently proceeding would risk data.
fn audit_data_root(root: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(root) {
        audit_data_root_meta(root, &meta)?;
    }
    Ok(())
}

/// Reject a data root that is a symlink or not a directory.
fn audit_data_root_meta(root: &Path, meta: &fs::Metadata) -> Result<()> {
    if meta.file_type().is_symlink() {
        return Err(CoreError::Other(format!(
            "data root {} is a symlink; refusing to write sessions through it",
            root.display()
        )));
    }
    if !meta.is_dir() {
        return Err(CoreError::Other(format!("data root {} is not a directory", root.display())));
    }
    Ok(())
}

/// Current wall-clock time in Unix milliseconds.
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Process-local counter used to keep session ids unique within one process.
static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Generate a new opaque session id (timestamp-pid-counter, stable and sortable).
pub fn new_session_id() -> String {
    let n = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{ms}-{pid}-{n}", ms = now_unix_ms(), pid = std::process::id(), n = n)
}

/// What an artifact is, for the canonical inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    /// Session metadata (plaintext by design).
    Metadata,
    /// Recorded terminal content: cast, events, markers, raw capture.
    Content,
    /// Derived artifacts (rendered images) that may go stale.
    Derived,
    /// Recovery backups (possibly pre-redaction copies).
    Backup,
    /// Temporary files: lock, atomic-write scratch.
    Temporary,
    /// Anything else: sidecars and hook scripts.
    Other,
}

/// One persisted file of a session (see [`Session::artifacts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    /// Path relative to the session directory (or `frames/<file>`).
    pub name: String,
    /// Absolute path.
    pub path: PathBuf,
    /// What it is.
    pub kind: ArtifactKind,
}

/// A session and its on-disk layout.
#[derive(Debug, Clone)]
pub struct Session {
    id: String,
    dir: PathBuf,
    /// When true, the content files are encrypted record streams.
    encrypted: bool,
}

impl Session {
    /// Create a new session directory with empty logs and metadata.
    ///
    /// On Unix the data root and session directory are created `0700` and
    /// every content file `0600`: sessions capture terminal output, which
    /// may contain secrets. The data root is validated first, so a
    /// symlinked or world-writable store is reported instead of used.
    pub fn create(meta: &Meta) -> Result<Self> {
        Self::create_inner(meta, false)
    }

    /// Create a new session whose content files are encrypted at rest
    /// (AES-256-GCM under the user key file; created on demand).
    pub fn create_encrypted(meta: &Meta) -> Result<Self> {
        Self::create_inner(meta, true)
    }

    fn create_inner(meta: &Meta, encrypted: bool) -> Result<Self> {
        ensure_data_root()?;
        let dir = sessions_dir().join(&meta.id);
        restrict_dir(&dir)?;
        let mut meta = meta.clone();
        if meta.lifecycle.is_none() {
            meta.lifecycle = Some(crate::event::Lifecycle::Recording);
        }
        if meta.event_schema.is_none() {
            meta.event_schema = Some(crate::event::EVENT_SCHEMA_VERSION);
        }
        Self::save_meta_in(&dir, &meta)?;
        create_private_file(dir.join("events.jsonl"))?;
        create_private_file(dir.join("markers.jsonl"))?;
        create_private_file(dir.join("raw.cast"))?;
        if encrypted {
            create_private_file(dir.join(crate::encryption::ENCRYPTED_SIDECAR))?;
            // The key file is created on demand; the sidecar marks the
            // session so listing works without key material.
            crate::encryption::SessionKey::load_or_create()?;
        }
        Ok(Self { id: meta.id.clone(), dir, encrypted })
    }

    /// Open an existing session.
    ///
    /// The id is validated to be a single safe path component, so values
    /// like `../../etc` cannot escape the sessions directory.
    ///
    /// Opening never touches the encryption key: decryption happens
    /// lazily at the first content read, so listing and management work
    /// without key material.
    pub fn open(id: &str) -> Result<Self> {
        // An invalid id can never name a session. Reported as "not found"
        // (the public error enum stays exhaustive-match compatible) and
        // never echoed by the HTTP layer.
        if Self::validate_id(id).is_err() {
            return Err(CoreError::SessionNotFound(id.to_string()));
        }
        let dir = sessions_dir().join(id);
        // symlink_metadata: a symlinked session entry must not redirect
        // reads, cleanup or rewrites into an unrelated directory.
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            _ => return Err(CoreError::SessionNotFound(id.to_string())),
        }
        if !dir.join("meta.json").is_file() {
            return Err(CoreError::SessionNotFound(id.to_string()));
        }
        cleanup_stale_temp(&dir);
        let encrypted = Self::is_encrypted_in(&dir);
        Ok(Self { id: id.to_string(), dir, encrypted })
    }

    /// Open a session from an explicit directory, outside the default
    /// store.
    ///
    /// Used by the Safe Share staging area: a staged copy lives in a
    /// bundle directory the user chose, not in the store, but must remain
    /// a valid, inspectable and exportable session. The id is read from
    /// `meta.json` (the directory name is not trusted).
    pub fn open_dir(dir: &Path) -> Result<Self> {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            _ => {
                return Err(CoreError::SessionNotFound(dir.display().to_string()));
            }
        }
        let meta_path = dir.join("meta.json");
        if !meta_path.is_file() {
            return Err(CoreError::SessionNotFound(dir.display().to_string()));
        }
        let meta: Meta = serde_json::from_str(&fs::read_to_string(&meta_path)?)?;
        Self::validate_id(&meta.id)?;
        cleanup_stale_temp(dir);
        let encrypted = Self::is_encrypted_in(dir);
        Ok(Self { id: meta.id, dir: dir.to_path_buf(), encrypted })
    }

    /// Whether this session's content files are encrypted at rest.
    ///
    /// Detected via the `encrypted` sidecar so it works without the key.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// The sidecar check, applied to a directory (used by `open`).
    fn is_encrypted_in(dir: &Path) -> bool {
        dir.join(crate::encryption::ENCRYPTED_SIDECAR).exists()
    }

    /// The encryption key for this session (only valid when encrypted).
    pub(crate) fn key(&self) -> Result<crate::encryption::SessionKey> {
        if !self.encrypted {
            return Err(CoreError::Other("session is not encrypted".to_string()));
        }
        // Never create a key here: a read with a missing key must fail
        // loudly instead of minting a new one over a lost original.
        crate::encryption::SessionKey::load_existing()
    }

    /// A session id must be a single, non-traversal path component.
    pub fn validate_id(id: &str) -> Result<()> {
        if id.is_empty()
            || id == "."
            || id == ".."
            || id.contains('/')
            || id.contains('\\')
            || id.contains('\0')
        {
            return Err(CoreError::Other(format!("invalid session id `{id}`")));
        }
        Ok(())
    }

    /// Resolve a session from an explicit id, or fall back to the active one.
    pub fn resolve(id: Option<&str>) -> Result<Self> {
        match id {
            Some(i) => Self::open(i),
            None => {
                let active = Self::active_id().ok_or(CoreError::NoActiveSession)?;
                Self::open(&active)
            }
        }
    }

    /// List all sessions, newest first.
    pub fn list() -> Result<Vec<Meta>> {
        let mut metas = Vec::new();
        let read_dir = match fs::read_dir(sessions_dir()) {
            Ok(rd) => rd,
            Err(_) => return Ok(metas),
        };
        for entry in read_dir {
            let entry = entry?;
            let meta_path = entry.path().join("meta.json");
            if !meta_path.is_file() {
                continue;
            }
            if let Some(meta) = fs::read_to_string(&meta_path)
                .ok()
                .and_then(|t| serde_json::from_str::<Meta>(&t).ok())
            {
                metas.push(meta);
            }
        }
        metas.sort_by_key(|m| std::cmp::Reverse(m.started_unix_ms));
        Ok(metas)
    }

    /// The session id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The session directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path to the event log.
    pub fn events_path(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }

    /// Path to the marker log.
    pub fn markers_path(&self) -> PathBuf {
        self.dir.join("markers.jsonl")
    }

    /// Path to the asciinema byte stream.
    pub fn cast_path(&self) -> PathBuf {
        self.dir.join("raw.cast")
    }

    /// Path of the tmux pane capture (`raw.bin`), plaintext by nature.
    pub fn raw_capture_path(&self) -> PathBuf {
        self.dir.join("raw.bin")
    }

    /// Directory for rendered frame images.
    pub fn frames_dir(&self) -> PathBuf {
        self.dir.join("frames")
    }

    /// Path to the metadata file.
    pub fn meta_path(&self) -> PathBuf {
        self.dir.join("meta.json")
    }

    /// Load the persisted metadata.
    pub fn read_meta(&self) -> Result<Meta> {
        let text = fs::read_to_string(self.meta_path())?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Persist updated metadata (call when finalizing a session).
    pub fn save_meta(&self, meta: &Meta) -> Result<()> {
        Self::save_meta_in(&self.dir, meta)
    }

    /// Persist a lifecycle state (atomic metadata write).
    pub fn mark(&self, state: crate::event::Lifecycle) -> Result<()> {
        let mut meta = self.read_meta()?;
        meta.lifecycle = Some(state);
        self.save_meta(&meta)
    }

    /// Persist finalized metadata (duration, end event) while keeping the
    /// `finalizing` state: only [`FinalizeGuard::commit`] moves it to
    /// `finalized`, so a kill in between stays visible to recovery.
    pub fn save_finalizing_meta(&self, meta: &Meta) -> Result<()> {
        let mut m = meta.clone();
        m.lifecycle = Some(crate::event::Lifecycle::Finalizing);
        self.save_meta(&m)
    }

    /// Start finalization: persists `finalizing` and returns a guard
    /// that persists `finalized` on [`FinalizeGuard::commit`], or
    /// `recovery_required` if dropped without committing (an error or
    /// panic mid-finalization must never look like a clean finish).
    pub fn begin_finalize(&self) -> Result<FinalizeGuard<'_>> {
        self.mark(crate::event::Lifecycle::Finalizing)?;
        Ok(FinalizeGuard { session: self, committed: false })
    }

    fn save_meta_in(dir: &Path, meta: &Meta) -> Result<()> {
        let text = serde_json::to_string_pretty(meta)?;
        write_private_file(&dir.join("meta.json"), text.as_bytes())?;
        Ok(())
    }

    /// Append one event to the event log (encrypted at rest when the
    /// session is).
    pub fn append_event(&self, ev: &Event) -> Result<()> {
        use std::io::Write as _;
        let line = serde_json::to_string(ev)?;
        // Appends and redaction commits are mutually exclusive, and an
        // unfinished redaction must be recovered before new edits.
        with_session_lock(self.dir(), || {
            if crate::redact::redaction_pending(self.dir()) {
                return Err(CoreError::Other(format!(
                    "an unfinished redaction exists; run `screendoc recover {}` first",
                    self.id
                )));
            }
            if self.encrypted {
                self.append_encrypted(
                    &self.events_path(),
                    crate::encryption::FileKind::Events,
                    &line,
                )?;
            } else {
                let mut f =
                    fs::OpenOptions::new().create(true).append(true).open(self.events_path())?;
                writeln!(f, "{line}")?;
            }
            Ok(())
        })
    }

    /// Append a marker record to the marker log (used by shell hooks),
    /// encrypted at rest when the session is.
    pub fn append_marker_record(&self, rec: &MarkerRecord) -> Result<()> {
        use std::io::Write as _;
        let line = serde_json::to_string(rec)?;
        with_session_lock(self.dir(), || {
            if crate::redact::redaction_pending(self.dir()) {
                return Err(CoreError::Other(format!(
                    "an unfinished redaction exists; run `screendoc recover {}` first",
                    self.id
                )));
            }
            if self.encrypted {
                self.append_encrypted(
                    &self.markers_path(),
                    crate::encryption::FileKind::Markers,
                    &line,
                )?;
            } else {
                let mut f =
                    fs::OpenOptions::new().create(true).append(true).open(self.markers_path())?;
                writeln!(f, "{line}")?;
            }
            Ok(())
        })
    }

    /// Append one line as a record to an encrypted log, creating a fresh
    /// sealed log when the file is empty or missing.
    ///
    /// If the log was already sealed at finalization, it is rewritten with
    /// the old plaintext plus the new line (rare: a late shell hook); the
    /// rewrite keeps the file complete and authenticated.
    fn append_encrypted(
        &self,
        path: &Path,
        kind: crate::encryption::FileKind,
        line: &str,
    ) -> Result<()> {
        self.append_encrypted_locked(path, kind, line)
    }

    /// [`Self::append_encrypted`] with the session lock already held.
    fn append_encrypted_locked(
        &self,
        path: &Path,
        kind: crate::encryption::FileKind,
        line: &str,
    ) -> Result<()> {
        let key = self.key()?;
        let mut log = if path.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            let bytes = fs::read(path)?;
            if bytes.starts_with(crate::encryption::MAGIC) {
                // Legacy v1: migrate on write (v2 is the only format we
                // write now).
                let mut text = key.decrypt_stream(path)?;
                text.extend_from_slice(format!("{line}\n").as_bytes());
                return self.rewrite_text(path, kind, &String::from_utf8_lossy(&text));
            }
            let existing = key.read_log(path)?;
            if existing.complete {
                let mut text = existing.plaintext;
                text.extend_from_slice(format!("{line}\n").as_bytes());
                return self.rewrite_text(path, kind, &String::from_utf8_lossy(&text));
            }
            crate::encryption::RecordLog::open_append(path, key)?
        } else {
            crate::encryption::RecordLog::create(path, key, kind)?
        };
        log.append(format!("{line}\n").as_bytes())
    }

    /// Seal the encrypted content logs with a completion record. Called at
    /// finalization; a no-op for plaintext sessions and already-sealed logs.
    pub fn seal(&self) -> Result<()> {
        if !self.encrypted {
            return Ok(());
        }
        with_session_lock(self.dir(), || self.seal_locked())
    }

    fn seal_locked(&self) -> Result<()> {
        let key = self.key()?;
        for (path, _kind) in [
            (self.events_path(), crate::encryption::FileKind::Events),
            (self.markers_path(), crate::encryption::FileKind::Markers),
        ] {
            if path.metadata().map(|m| m.len() == 0).unwrap_or(true) {
                continue;
            }
            if fs::read(&path)?.starts_with(crate::encryption::MAGIC) {
                // Legacy v1: migrate to a complete v2 log.
                let plain = key.decrypt_stream(&path)?;
                self.rewrite_text(
                    &path,
                    if path == self.events_path() {
                        crate::encryption::FileKind::Events
                    } else {
                        crate::encryption::FileKind::Markers
                    },
                    &String::from_utf8_lossy(&plain),
                )?;
                continue;
            }
            if key.read_log(&path)?.complete {
                continue;
            }
            crate::encryption::RecordLog::open_append(&path, key.clone())?.finish()?;
        }
        Ok(())
    }

    /// Inspect and repair this session (used by `screendoc recover`).
    ///
    /// Each content file is validated independently: encrypted logs are
    /// authenticated record by record (the verified prefix is kept when
    /// the tail is unreadable), plaintext logs keep only well-formed
    /// lines. The original files are backed up inside the session
    /// directory before any rewrite, and the lifecycle state is corrected.
    /// Nothing is ever fabricated, and with `dry_run` nothing is written.
    pub fn recover(&self, dry_run: bool, force: bool) -> Result<RecoveryReport> {
        use crate::event::Lifecycle;
        let mut report = RecoveryReport {
            id: self.id.clone(),
            dry_run,
            lifecycle_before: crate::event::Lifecycle::Interrupted,
            lifecycle_after: crate::event::Lifecycle::Interrupted,
            files: Vec::new(),
            backups: Vec::new(),
        };
        let meta = match self.read_meta() {
            Ok(m) => m,
            Err(e) => {
                // Without metadata nothing can be safely repaired: the id,
                // timestamps and state are all guesses.
                report.files.push(FileRecovery {
                    file: "meta.json".into(),
                    action: RecoveryAction::Corrupt,
                    detail: format!("unreadable metadata ({e}); not repairing"),
                });
                return Ok(report);
            }
        };
        let before = meta.state();
        report.lifecycle_before = before;
        // A session may still be live (the recorder holds it open): never
        // rewrite its files behind its back unless the user insists.
        if !force
            && !dry_run
            && (matches!(before, Lifecycle::Recording | Lifecycle::Finalizing)
                || Self::active_id().as_deref() == Some(self.id.as_str()))
        {
            report.files.push(FileRecovery {
                file: "meta.json".into(),
                action: RecoveryAction::Untouched,
                detail: format!(
                    "session is in state `{before}` and may still be recording; stop it first, or pass --force"
                ),
            });
            report.lifecycle_after = before;
            return Ok(report);
        }
        // An interrupted redaction transaction is resolved first: roll it
        // back (or finish its cleanup) before the content is judged.
        // The journal is resolved under the session lock: a concurrent
        // redaction must not be observed half-way.
        let rollback = if dry_run {
            crate::redact::rollback_redaction(self, true)?
        } else {
            with_session_lock(self.dir(), || crate::redact::rollback_redaction(self, false))?
        };
        if let Some((action, detail)) = rollback {
            report.files.push(FileRecovery {
                file: ".redaction-journal.json".into(),
                action: if dry_run { RecoveryAction::WouldChange } else { action },
                detail,
            });
        }
        let (cast, events, markers) = if dry_run {
            (
                self.recover_log_file(&self.cast_path(), "raw.cast", true, &mut report)?,
                self.recover_log_file(&self.events_path(), "events.jsonl", true, &mut report)?,
                self.recover_log_file(&self.markers_path(), "markers.jsonl", true, &mut report)?,
            )
        } else {
            // Serialize with appenders: a bookmark that reported success must
            // not be overwritten by the repaired prefix.
            with_session_lock(self.dir(), || {
                Ok((
                    self.recover_log_file(&self.cast_path(), "raw.cast", false, &mut report)?,
                    self.recover_log_file(&self.events_path(), "events.jsonl", false, &mut report)?,
                    self.recover_log_file(
                        &self.markers_path(),
                        "markers.jsonl",
                        false,
                        &mut report,
                    )?,
                ))
            })?
        };
        let lost_data = cast || events || markers;

        let after = if lost_data {
            Lifecycle::Interrupted
        } else if meta.duration_ms.is_some() {
            Lifecycle::Finalized
        } else {
            Lifecycle::Interrupted
        };
        report.lifecycle_after = after;
        if after != before && !dry_run {
            self.mark(after)?;
            // A recovered session must not stay "active" (status would
            // still report it, and the next recovery would refuse it).
            Self::clear_active(&self.id)?;
        } else if after != before {
            report.files.push(FileRecovery {
                file: "meta.json".into(),
                action: RecoveryAction::WouldChange,
                detail: format!("lifecycle {before} -> {after}"),
            });
        }
        #[cfg(windows)]
        if !dry_run {
            // Sessions recorded by older versions may carry broad inherited ACLs.
            let acl_was_bad = sdoc_winacl::verify(self.dir()).is_err();
            sdoc_winacl::restrict(self.dir(), true)?;
            for f in ["events.jsonl", "markers.jsonl", "raw.cast", "meta.json"] {
                let p = self.dir().join(f);
                if p.exists() {
                    sdoc_winacl::restrict(&p, false)?;
                }
            }
            report.files.push(FileRecovery {
                file: "ACLs".into(),
                action: if acl_was_bad {
                    RecoveryAction::Repaired
                } else {
                    RecoveryAction::Untouched
                },
                detail: "restricted to the current user".into(),
            });
        }
        Ok(report)
    }

    /// Validate (and optionally repair) one content file; returns true when
    /// unreadable data was discarded.
    fn recover_log_file(
        &self,
        path: &Path,
        name: &str,
        dry_run: bool,
        report: &mut RecoveryReport,
    ) -> Result<bool> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                report.files.push(FileRecovery {
                    file: name.into(),
                    action: RecoveryAction::Missing,
                    detail: "file not present (created with the session: data was lost)".into(),
                });
                return Ok(true);
            }
            Err(e) => {
                report.files.push(FileRecovery {
                    file: name.into(),
                    action: RecoveryAction::Corrupt,
                    detail: format!("cannot be read ({e}); left untouched"),
                });
                return Ok(true);
            }
        };
        if bytes.is_empty() {
            if self
                .read_meta()
                .map(|m| m.state() == crate::event::Lifecycle::Finalized)
                .unwrap_or(false)
            {
                // Created with the session and sealed at finalization: an
                // empty file means the content was truncated away.
                report.files.push(FileRecovery {
                    file: name.into(),
                    action: RecoveryAction::Untouched,
                    detail: "empty although the session was finalized (truncated?)".into(),
                });
                return Ok(true);
            }
            report.files.push(FileRecovery {
                file: name.into(),
                action: RecoveryAction::Untouched,
                detail: "empty".into(),
            });
            return Ok(false);
        }

        let looks_encrypted = bytes.starts_with(crate::encryption::MAGIC_V2)
            || bytes.starts_with(crate::encryption::MAGIC);
        let mut complete = true;
        let (plain, stopped): (Vec<u8>, Option<String>) = if looks_encrypted {
            if !self.encrypted {
                // Refuse rather than treat ciphertext as text (which would
                // truncate it at the first binary line).
                report.files.push(FileRecovery {
                    file: name.into(),
                    action: RecoveryAction::Corrupt,
                    detail: "encrypted content but the session lacks the `encrypted` marker; left untouched".into(),
                });
                return Ok(true);
            }
            let log = self.key()?.recover_log(path)?;
            complete = log.complete || !bytes.starts_with(crate::encryption::MAGIC_V2);
            (log.plaintext, log.stopped)
        } else {
            // Plaintext: keep lines the file's own type accepts, cutting
            // only a bad tail.
            let text = String::from_utf8_lossy(&bytes);
            let mut kept = String::new();
            let mut bad: Option<String> = None;
            for (n, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    kept.push_str(line);
                    kept.push('\n');
                    continue;
                }
                let problem = match name {
                    "raw.cast" => cast_line_problem(line),
                    "events.jsonl" => {
                        serde_json::from_str::<Event>(line).err().map(|e| e.to_string())
                    }
                    "markers.jsonl" => serde_json::from_str::<crate::markers::MarkerRecord>(line)
                        .err()
                        .map(|e| e.to_string()),
                    _ => {
                        serde_json::from_str::<serde_json::Value>(line).err().map(|e| e.to_string())
                    }
                };
                if let Some(p) = problem {
                    bad = Some(format!("line {} is invalid: {p}", n + 1));
                    break;
                }
                kept.push_str(line);
                kept.push('\n');
            }
            (kept.into_bytes(), bad)
        };

        let Some(reason) = stopped else {
            if !complete {
                // No completion record: the log is only readable up to a
                // prefix, so data may be missing (an interrupted recording, or
                // a removed tail). Never let recovery call that finalized.
                report.files.push(FileRecovery {
                    file: name.into(),
                    action: RecoveryAction::Untouched,
                    detail: "incomplete: no completion record (unsealed log)".into(),
                });
                return Ok(true);
            }
            report.files.push(FileRecovery {
                file: name.into(),
                action: RecoveryAction::Untouched,
                detail: "valid".into(),
            });
            return Ok(false);
        };
        if plain.is_empty() {
            report.files.push(FileRecovery {
                file: name.into(),
                action: RecoveryAction::Corrupt,
                detail: format!("{reason}; nothing verified, left untouched"),
            });
            return Ok(true);
        }
        if !dry_run {
            let backup = self.backup_file(path, name)?;
            report.backups.push(backup);
            self.rewrite_bytes(path, &plain)?;
        }
        report.files.push(FileRecovery {
            file: name.into(),
            action: if dry_run { RecoveryAction::WouldTruncate } else { RecoveryAction::Truncated },
            detail: format!("{reason}; kept {} verified byte(s)", plain.len()),
        });
        Ok(true)
    }

    /// The canonical artifact inventory of this session.
    ///
    /// One list of every persisted file (and derived directory entry), used
    /// by both inspection/Safe Share and redaction so they cannot silently
    /// disagree about what a session contains. Temporary and recovery files
    /// are included.
    pub fn artifacts(&self) -> Result<Vec<Artifact>> {
        let mut out = Vec::new();
        for (name, kind, required) in [
            ("meta.json", ArtifactKind::Metadata, true),
            ("events.jsonl", ArtifactKind::Content, true),
            ("markers.jsonl", ArtifactKind::Content, true),
            ("raw.cast", ArtifactKind::Content, true),
            // tmux's live capture: plaintext, may outlive an interrupted run.
            ("raw.bin", ArtifactKind::Content, false),
            (crate::encryption::ENCRYPTED_SIDECAR, ArtifactKind::Other, false),
            ("hook.rc", ArtifactKind::Other, false),
            ("hook.cmd", ArtifactKind::Other, false),
        ] {
            let path = self.dir.join(name);
            if required || path.exists() {
                out.push(Artifact { name: name.into(), path, kind });
            }
        }
        // The session lock is not a data artifact (an empty advisory lock
        // file, held by this very process during inspection - on Windows a
        // second handle cannot read a locked range), so it is not listed.

        // Derived frames: any file under frames/. An unreadable directory is
        // an error, never an empty-looking artifact list.
        match fs::read_dir(self.frames_dir()) {
            Ok(entries) => {
                for e in entries.flatten() {
                    out.push(Artifact {
                        name: format!("frames/{}", e.file_name().to_string_lossy()),
                        path: e.path(),
                        kind: ArtifactKind::Derived,
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // Dynamic entries: recovery backups and atomic-write scratch files.
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let kind = if name.starts_with(".recovery-backup-") {
                    if e.path().is_dir() {
                        for f in fs::read_dir(e.path())?.flatten() {
                            out.push(Artifact {
                                name: format!("{name}/{}", f.file_name().to_string_lossy()),
                                path: f.path(),
                                kind: ArtifactKind::Backup,
                            });
                        }
                        continue;
                    }
                    ArtifactKind::Backup
                } else if name.starts_with(".redact-") {
                    // An interrupted redaction's staging area (may hold
                    // plaintext copies).
                    if e.path().is_dir() {
                        for f in fs::read_dir(e.path())?.flatten() {
                            out.push(Artifact {
                                name: format!("{name}/{}", f.file_name().to_string_lossy()),
                                path: f.path(),
                                kind: ArtifactKind::Temporary,
                            });
                        }
                        continue;
                    }
                    ArtifactKind::Temporary
                } else if name.contains(".tmp-") || name.contains(".rewrite-") {
                    ArtifactKind::Temporary
                } else {
                    continue;
                };
                out.push(Artifact { name, path: e.path(), kind });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Remove derived artifacts (`frames/`): they cannot be proven to match
    /// the sanitized source after redaction. Returns the number removed.
    pub fn invalidate_derived(&self) -> Result<usize> {
        let frames = self.frames_dir();
        match fs::symlink_metadata(&frames) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            // Never recurse through a symlink or a non-directory.
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                fs::remove_file(&frames)?;
                return Ok(0);
            }
            Ok(_) => {}
            Err(e) => return Err(e.into()),
        }
        let n = fs::read_dir(&frames)?.flatten().count();
        // It is screendoc's own derived area: remove it entirely, including
        // any nested directories a renderer created.
        fs::remove_dir_all(&frames)?;
        Ok(n)
    }

    /// Rewrite an auxiliary text artifact (e.g. the tmux `raw.bin` capture)
    /// owner-only and atomically. `name` must be one plain component.
    pub fn write_aux_text(&self, name: &str, text: &str) -> Result<()> {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err(CoreError::Other(format!("invalid artifact name `{name}`")));
        }
        write_private_file(&self.dir.join(name), text.as_bytes())
    }

    /// Remove recovery backup directories (`.recovery-backup-*`) from the
    /// session, returning how many were removed.
    ///
    /// Redaction calls this: the backups are pre-redaction copies, so
    /// keeping them would defeat the redaction.
    pub fn clear_recovery_backups(&self) -> Result<usize> {
        let mut n = 0;
        for entry in fs::read_dir(&self.dir)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".recovery-backup-") && entry.path().is_dir() {
                fs::remove_dir_all(entry.path())?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Copy one file into a per-run backup directory inside the session.
    fn backup_file(&self, path: &Path, name: &str) -> Result<PathBuf> {
        let dir = self.dir.join(format!(".recovery-backup-{}", now_unix_ms()));
        fs::create_dir_all(&dir)?;
        let dest = dir.join(name);
        fs::copy(path, &dest)?;
        Ok(dest)
    }

    /// Replace a content file with raw plaintext bytes, encrypted again when
    /// the session is (a fresh complete v2 log).
    fn rewrite_bytes(&self, path: &Path, plain: &[u8]) -> Result<()> {
        write_private_file(path, b"")?;
        if self.encrypted {
            let key = self.key()?;
            let kind = if path == self.cast_path() {
                crate::encryption::FileKind::Cast
            } else if path == self.events_path() {
                crate::encryption::FileKind::Events
            } else {
                crate::encryption::FileKind::Markers
            };
            let mut log = crate::encryption::RecordLog::create(path, key, kind)?;
            log.append(plain)?;
            log.finish()?;
        } else {
            write_private_file(path, plain)?;
        }
        Ok(())
    }

    /// Open a cast writer for this session (an encrypted record stream
    /// when the session is).
    pub fn cast_writer(&self, size: &crate::event::Size) -> Result<crate::CastWriter> {
        if self.encrypted {
            let key = self.key()?;
            let w = crate::encryption::EncWriter::new(
                &self.cast_path(),
                &key,
                crate::encryption::FileKind::Cast,
            )?;
            Ok(crate::CastWriter::new_w(Box::new(w), *size)?)
        } else {
            Ok(crate::CastWriter::new(&self.cast_path(), *size)?)
        }
    }

    /// Decrypt one content file for reading.
    ///
    /// A finalized session's v2 logs must be complete (they ended with the
    /// completion record): an authenticated but unsealed prefix means data
    /// was removed or lost, so it is an error pointing at `recover` rather
    /// than silently shortened content. Legacy v1 files have no completion
    /// proof and are read as before.
    fn decrypt_content(&self, path: &Path) -> Result<Vec<u8>> {
        let key = self.key()?;
        let bytes = fs::read(path)?;
        if !bytes.starts_with(crate::encryption::MAGIC_V2) {
            return key.decrypt_stream(path);
        }
        let log = key.read_log(path)?;
        if !log.complete
            && self
                .read_meta()
                .map(|m| m.state() == crate::event::Lifecycle::Finalized)
                .unwrap_or(false)
            && Self::active_id().as_deref() != Some(self.id.as_str())
        {
            return Err(CoreError::Decryption(format!(
                "{} is incomplete (finalized session without its completion record); run `screendoc recover {}`",
                path.display(),
                self.id
            )));
        }
        Ok(log.plaintext)
    }

    /// The plaintext cast text (decrypts transparently for encrypted
    /// sessions).
    pub fn read_cast_text(&self) -> Result<String> {
        if self.encrypted {
            let bytes = self.decrypt_content(&self.cast_path())?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        } else {
            fs::read_to_string(self.cast_path())
                .map_err(|e| CoreError::Other(format!("failed to read cast: {e}")))
        }
    }

    /// The plaintext event-log text (decrypts transparently).
    pub fn read_events_text(&self) -> Result<String> {
        if self.encrypted {
            let bytes = self.decrypt_content(&self.events_path())?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        } else {
            fs::read_to_string(self.events_path())
                .map_err(|e| CoreError::Other(format!("failed to read events: {e}")))
        }
    }

    /// Replace the cast file with `text` (encrypted at rest when the
    /// session is). Used by `redact`.
    ///
    /// The file is removed and recreated owner-only first, so a rewrite
    /// can never follow a planted symlink or keep loose permissions.
    pub fn write_cast_text(&self, text: &str) -> Result<()> {
        with_session_lock(self.dir(), || {
            self.rewrite_text(&self.cast_path(), crate::encryption::FileKind::Cast, text)
        })
    }

    /// Replace the event log with `text` (encrypted at rest when the
    /// session is). Used by `redact`.
    ///
    /// The file is removed and recreated owner-only first, so a rewrite
    /// can never follow a planted symlink or keep loose permissions.
    pub fn write_events_text(&self, text: &str) -> Result<()> {
        with_session_lock(self.dir(), || {
            self.rewrite_text(&self.events_path(), crate::encryption::FileKind::Events, text)
        })
    }

    /// Read all events, in log order (decrypted transparently for
    /// encrypted sessions).
    pub fn read_events(&self) -> Result<Vec<Event>> {
        let text = self.read_events_text()?;
        let mut events = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            events.push(serde_json::from_str(line)?);
        }
        Ok(events)
    }

    /// Read all marker records, in log order (decrypted transparently for
    /// encrypted sessions).
    pub fn read_marker_records(&self) -> Result<Vec<MarkerRecord>> {
        if self.encrypted {
            let bytes = self.decrypt_content(&self.markers_path())?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut records = Vec::new();
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                records.push(serde_json::from_str(line)?);
            }
            return Ok(records);
        }
        let text = fs::read_to_string(self.markers_path())
            .map_err(|e| CoreError::Other(format!("failed to read markers: {e}")))?;
        let mut records = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            records.push(serde_json::from_str(line)?);
        }
        Ok(records)
    }

    /// The plaintext marker-log text (decrypts transparently for
    /// encrypted sessions).
    pub fn read_markers_text(&self) -> Result<String> {
        if self.encrypted {
            let bytes = self.decrypt_content(&self.markers_path())?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        } else {
            fs::read_to_string(self.markers_path())
                .map_err(|e| CoreError::Other(format!("failed to read markers: {e}")))
        }
    }

    /// Replace the marker log with `text` (encrypted at rest when the
    /// session is). Used by `redact`.
    ///
    /// The file is removed and recreated owner-only first, so a rewrite
    /// can never follow a planted symlink or keep loose permissions.
    pub fn write_markers_text(&self, text: &str) -> Result<()> {
        with_session_lock(self.dir(), || {
            self.rewrite_text(&self.markers_path(), crate::encryption::FileKind::Markers, text)
        })
    }

    /// Replace one content file with `text`, as a fresh v2 log when the
    /// session is encrypted (a single data record plus the completion
    /// record).
    fn rewrite_text(
        &self,
        path: &Path,
        kind: crate::encryption::FileKind,
        text: &str,
    ) -> Result<()> {
        if !self.encrypted {
            // Atomic replace: the old file stays intact until the complete
            // new content is published.
            return write_private_file(path, text.as_bytes());
        }
        // Encrypted: build the complete log next to the target, then rename
        // it over it, so a crash never leaves an empty or half-written file.
        let key = self.key()?;
        let tmp = path.with_file_name(format!(
            ".{}.rewrite-{}-{}",
            path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
            std::process::id(),
            now_unix_ms()
        ));
        let _ = fs::remove_file(&tmp);
        let result = (|| -> Result<()> {
            let mut log = crate::encryption::RecordLog::create(&tmp, key, kind)?;
            log.append(text.as_bytes())?;
            log.finish()?;
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Run `f` while holding this session's lock, so every read inside it
    /// sees one consistent snapshot (a writer waits meanwhile).
    pub fn with_lock<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        with_session_lock(&self.dir, f)
    }

    /// Delete the session and all its files.
    ///
    /// Takes the session lock first, so no writer is mid-append while the
    /// files are deleted; the lock file itself is removed after release
    /// (Windows cannot delete an open file).
    pub fn remove(&self) -> Result<()> {
        let lock = self.dir.join(".session.lock");
        with_session_lock(&self.dir, || {
            for entry in fs::read_dir(&self.dir)? {
                let entry = entry?;
                if entry.file_name() == ".session.lock" {
                    continue;
                }
                let path = entry.path();
                let ft = entry.file_type()?;
                if ft.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else if ft.is_symlink() && fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
                    // A directory symlink or junction is a link: remove the
                    // link itself (Windows refuses remove_file for it).
                    #[cfg(windows)]
                    remove_dir_retrying(&path)?;
                    #[cfg(not(windows))]
                    remove_file_retrying(&path)?;
                } else {
                    remove_file_retrying(&path)?;
                }
            }
            // Unix can unlink the lock and the directory while still holding
            // the lock: a queued writer then has no path to reopen and fails
            // cleanly, instead of racing a half-deleted session.
            #[cfg(unix)]
            {
                fs::remove_file(&lock)?;
                fs::remove_dir(&self.dir)?;
            }
            Ok(())
        })?;
        remove_file_retrying(&lock)?;
        remove_dir_retrying(&self.dir)
    }

    /// Rename the session directory to `new_id`, updating the metadata id
    /// and the active pointer when it points at this session.
    ///
    /// The move never replaces an existing entry, and it refuses rather
    /// than guess when the platform has no atomic no-replace rename.
    pub fn rename(&self, new_id: &str) -> Result<Self> {
        Self::validate_id(new_id)?;
        if new_id == self.id {
            return Ok(self.clone());
        }
        let new_dir = sessions_dir().join(new_id);
        let check = || -> Result<()> {
            if new_dir.exists() {
                return Err(CoreError::Other(format!(
                    "session `{new_id}` already exists; cannot rename to it"
                )));
            }
            Ok(())
        };
        // One rename at a time per process, so holding two gates below can
        // never deadlock (a writer holds exactly one).
        static RENAME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _only_rename = RENAME.lock().unwrap_or_else(|e| e.into_inner());
        // Serialize with writers: no append may be in flight when the
        // directory changes name.
        #[cfg(unix)]
        with_session_lock(&self.dir, || {
            check()?;
            // A same-process writer opening the new id takes a different
            // gate: hold it until the name is settled.
            let new_gate = process_gate(&new_dir);
            let _new_gate = new_gate.lock().unwrap_or_else(|e| e.into_inner());
            // Read the metadata *before* the move: the old path is gone.
            let mut meta = self.read_meta()?;
            sdoc_winacl::rename_noreplace(&self.dir, &new_dir)?;
            meta.id = new_id.to_string();
            Self::save_meta_in(&new_dir, &meta)
        })?;
        // Windows cannot rename a directory while the lock file inside is
        // open, so there the lock guards the checks and the move follows it:
        // a writer that slips in makes the rename fail cleanly (access
        // denied), never corrupt the session.
        #[cfg(not(unix))]
        {
            with_session_lock(&self.dir, check)?;
            let new_gate = process_gate(&new_dir);
            let _new_gate = new_gate.lock().unwrap_or_else(|e| e.into_inner());
            // Re-check under the destination gate: nothing may appear now.
            check()?;
            let mut meta = self.read_meta()?;
            sdoc_winacl::rename_noreplace(&self.dir, &new_dir)?;
            meta.id = new_id.to_string();
            Self::save_meta_in(&new_dir, &meta)?;
        }
        let renamed = Self { id: new_id.to_string(), dir: new_dir, encrypted: self.encrypted };
        if Self::active_id().as_deref() == Some(self.id.as_str()) {
            renamed.set_active()?;
        }
        Ok(renamed)
    }

    /// Mark this session as the active one.
    pub fn set_active(&self) -> Result<()> {
        ensure_data_root()?;
        write_private_file(&Self::active_path(), self.id.as_bytes())?;
        Ok(())
    }

    /// The active session id, if any.
    pub fn active_id() -> Option<String> {
        let text = fs::read_to_string(Self::active_path()).ok()?;
        let id = text.trim().to_string();
        (!id.is_empty()).then_some(id)
    }

    /// Clear the active pointer, but only when it still points at `id`
    /// (so a stale pointer from an older run cannot be clobbered).
    pub fn clear_active(id: &str) -> Result<()> {
        let path = Self::active_path();
        if fs::read_to_string(&path).ok().as_deref() == Some(id) {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn active_path() -> PathBuf {
        data_root().join("current")
    }
}

/// What `Session::recover` did to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    /// The file is intact; nothing was done.
    Untouched,
    /// A bad tail was discarded (or would be, in a dry run).
    Truncated,
    /// Dry run: the file would be truncated.
    WouldTruncate,
    /// Dry run: the lifecycle state would change.
    WouldChange,
    /// The file could not be safely interpreted; left as-is.
    Corrupt,
    /// The file does not exist.
    Missing,
    /// A platform protection (Windows ACL) was repaired.
    Repaired,
    /// An interrupted redaction transaction was rolled back (or finished).
    RolledBack,
}

impl std::fmt::Display for RecoveryAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Untouched => "ok",
            Self::Truncated => "recovered",
            Self::WouldTruncate => "would recover",
            Self::WouldChange => "would update",
            Self::Corrupt => "corrupt",
            Self::Missing => "missing",
            Self::RolledBack => "rolled back",
            Self::Repaired => "repaired",
        };
        f.write_str(name)
    }
}

/// One file's outcome during recovery.
#[derive(Debug, Clone)]
pub struct FileRecovery {
    /// File name relative to the session directory.
    pub file: String,
    /// What happened (or would happen).
    pub action: RecoveryAction,
    /// Human-readable explanation.
    pub detail: String,
}

/// Outcome of [`Session::recover`].
#[derive(Debug, Clone)]
pub struct RecoveryReport {
    /// Session id.
    pub id: String,
    /// Whether this was a dry run (no writes).
    pub dry_run: bool,
    /// Lifecycle state found on entry.
    pub lifecycle_before: crate::event::Lifecycle,
    /// Lifecycle state after repair.
    pub lifecycle_after: crate::event::Lifecycle,
    /// Per-file outcomes.
    pub files: Vec<FileRecovery>,
    /// Backup files created (empty on a dry run).
    pub backups: Vec<PathBuf>,
}

impl RecoveryReport {
    /// Whether anything was (or would be) changed.
    pub fn changed(&self) -> bool {
        self.lifecycle_before != self.lifecycle_after
            || self.files.iter().any(|f| {
                matches!(
                    f.action,
                    RecoveryAction::Truncated
                        | RecoveryAction::WouldTruncate
                        | RecoveryAction::WouldChange
                        | RecoveryAction::RolledBack
                        | RecoveryAction::Repaired
                )
            })
    }
}

/// Guard around finalization: see [`Session::begin_finalize`].
pub struct FinalizeGuard<'a> {
    session: &'a Session,
    committed: bool,
}

impl FinalizeGuard<'_> {
    /// Mark the session finalized (call after every final write).
    pub fn commit(mut self) -> Result<()> {
        self.session.mark(crate::event::Lifecycle::Finalized)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for FinalizeGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.session.mark(crate::event::Lifecycle::RecoveryRequired);
        }
    }
}

/// Create `path` with owner-only permissions (0700 on Unix; default
/// elsewhere). Used for the session directory.
#[cfg(unix)]
fn restrict_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // The session id is a single validated component, but a pre-existing
    // symlink at that path would still redirect the writes: refuse it.
    if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(CoreError::Other(format!("session directory {} is a symlink", dir.display())));
    }
    create_dir_private(&dir.join("frames"))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(dir.join("frames"), fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Same as [`restrict_dir`] without the Unix-specific parts.
#[cfg(not(unix))]
fn restrict_dir(dir: &Path) -> Result<()> {
    // Same guard as on Unix: never create into a symlinked/reparsed dir.
    if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(CoreError::Other(format!("session directory {} is a symlink", dir.display())));
    }
    fs::create_dir_all(dir.join("frames"))?;
    sdoc_winacl::restrict(dir, true)?;
    sdoc_winacl::restrict(&dir.join("frames"), true)?;
    Ok(())
}

/// Create a new file with owner-only read/write (0600 on Unix).
#[cfg(unix)]
fn create_private_file(path: PathBuf) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let f =
        fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    drop(f);
    Ok(())
}

/// Same as [`create_private_file`] without the Unix-specific parts.
#[cfg(not(unix))]
fn create_private_file(path: PathBuf) -> Result<()> {
    fs::File::create(&path)?;
    // Windows: an explicit user-only ACL (inherited ACLs are often broad).
    sdoc_winacl::restrict(&path, false)?;
    Ok(())
}

/// Why a cast line is invalid, if it is.
///
/// The first line is the asciinema header (a JSON object); later lines are
/// `[time, type, data]` arrays.
pub(crate) fn cast_line_problem(line: &str) -> Option<String> {
    let v: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(e.to_string()),
    };
    if v.is_object() {
        return None;
    }
    match v.as_array() {
        Some(arr)
            if arr.len() >= 3
                && (arr[0].is_number()
                    || arr[0].as_str().is_some_and(|t| t.parse::<f64>().is_ok()))
                && arr[1].is_string() =>
        {
            None
        }
        _ => Some("not a [time, type, data] cast event".into()),
    }
}

/// Serialize writers to one session directory.
///
/// Shell hooks append from several short-lived processes; the encrypted log
/// append is a read-modify-write (sequence numbers), so writers must not
/// interleave. The lock is an advisory OS lock on the lock file: a crashed
/// holder is released by the OS (no stale-lock races), and readers never
/// take it. The lock excludes other screendoc processes, not arbitrary
/// programs.
///
/// Mixed-version policy (see `docs/release-validation.md`): one binary
/// version per store, and every process stopped before switching. A
/// v0.5.2-or-older process does not hold this OS lock (its lock was the
/// file's existence), so a foreign lock file without our marker is
/// refused when it is fresh, when its holder pid is still alive, or when
/// no holder can be identified; it is reclaimed only when it is aged *and*
/// its holder is provably gone. Complete mixed-version exclusion is not
/// claimed.
///
/// Content written to the lock file while it is held: our marker plus the
/// holder pid and acquisition time, so the next acquirer (or an older
/// version reading the file) can tell who owns it.
///
/// `with_session_lock_timeout(dir, wait, f)` bounds the wait for the lock;
/// [`with_session_lock`] uses a 10 s default.
const LOCK_MARKER: &str = "screendoc-lock-v2";

/// Per-session in-process gate.
///
/// The OS advisory lock is per process (Windows `LockFileEx` locks are owned
/// by the process, not the thread), so threads of one process are serialized
/// here: different sessions keep separate gates.
fn process_gate(dir: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static GATES: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let gates = GATES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut m = gates.lock().unwrap_or_else(|e| e.into_inner());
    m.entry(dir.to_path_buf()).or_default().clone()
}

pub(crate) fn with_session_lock<T>(dir: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    with_session_lock_timeout(dir, std::time::Duration::from_secs(10), f)
}

/// [`with_session_lock`] with an explicit wait bound.
pub(crate) fn with_session_lock_timeout<T>(
    dir: &Path,
    wait: std::time::Duration,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    // One deadline bounds the whole wait: the in-process gate and the OS
    // lock share it, so the total never exceeds the requested bound.
    let deadline = std::time::Instant::now() + wait;
    // Threads of this process first (the OS lock is per process on Windows).
    let gate = process_gate(dir);
    let _in_process = loop {
        match gate.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(CoreError::Other(format!(
                        "session {} is locked by another operation in this process; \
                         waited {}s acquiring it",
                        dir.display(),
                        wait.as_secs()
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    };

    let path = dir.join(".session.lock");
    // A directory left by an older (unreleased) layout would block the open.
    if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
        let stale = fs::metadata(&path)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().map(|d| d.as_secs() > STALE_LOCK_SECS).unwrap_or(false))
            .unwrap_or(false);
        if !stale {
            return Err(CoreError::Other(format!(
                "session {} has an old-style lock directory; retry shortly",
                dir.display()
            )));
        }
        fs::remove_dir_all(&path)?;
    }
    let (file, created) = open_lock_file(&path)?;

    // Mixed-version guard (policy: docs/release-validation.md). A lock file
    // without our marker may belong to a v0.5.2-or-older process, whose
    // lock was the file's *existence*. Its content is judged, never skipped:
    //   - fresh, holder alive, or holder unidentifiable: refuse;
    //   - aged and holder provably gone: reclaim.
    // An empty file is resolved first: it is either our own writer between
    // truncate and rewrite, or an abandoned file.
    let mut held: Option<sdoc_winacl::FileLock> = None;
    if !created {
        let mut content = lock_text(&path);
        if !content.starts_with(LOCK_MARKER) {
            if content.is_empty() {
                // A writer truncates before rewriting its marker: wait.
                content = wait_for_lock_text(&path, 200);
            }
            if content.is_empty() {
                // No OS holder (Some): a live legacy writer would have
                // written its token by now, so look once more and then take
                // the file. With an OS holder (None) the file is our own
                // generation mid-write: the wait loop below handles it.
                if let Some(l) = sdoc_winacl::try_lock(&file)? {
                    content = wait_for_lock_text(&path, 100);
                    if content.is_empty() {
                        held = Some(l);
                    }
                }
            }
            if !content.is_empty() && !content.starts_with(LOCK_MARKER) {
                let holder = legacy_lock_pid(&content);
                let alive = holder.is_some_and(sdoc_winacl::process_alive);
                if lock_is_fresh(&path) || alive || holder.is_none() {
                    let why = if let Some(pid) = holder.filter(|p| sdoc_winacl::process_alive(*p)) {
                        format!("an older screendoc process (pid {pid}) still holds it")
                    } else if lock_is_fresh(&path) {
                        "an older screendoc may still be writing to it".to_string()
                    } else {
                        "the holder cannot be identified (no pid in the lock file)".to_string()
                    };
                    return Err(CoreError::Other(format!(
                        "session {}: mixed-version lock: {why}. Stop every screendoc process, \
                         then retry; if none is running, remove {} and retry (see \
                         docs/troubleshooting.md, \"mixed-version lock\")",
                        dir.display(),
                        path.display()
                    )));
                }
            }
        }
    }

    let lock = match held {
        Some(l) => l,
        None => loop {
            match sdoc_winacl::try_lock(&file) {
                // An OS failure (e.g. an advisory lock unsupported on this
                // filesystem) is not "busy" and must not be retried into the
                // timeout.
                Ok(Some(lock)) => break lock,
                Ok(None) => {
                    if std::time::Instant::now() > deadline {
                        return Err(CoreError::Other(format!(
                            "session {} is locked by another screendoc process; waited {:?} without \
                         acquiring it — retry in a moment (the other process is still writing, \
                         or the store is in use by an older screendoc version)",
                            dir.display(),
                            wait
                        )));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => {
                    return Err(CoreError::Other(format!(
                        "advisory locking failed for session {dir}: {e} — this filesystem may not \
                     support it; see `screendoc doctor`",
                        dir = dir.display()
                    )));
                }
            }
        },
    };
    // Our marker tells a future (or older) reader who holds the lock. A
    // failed write must not leave a partial marker behind (the next
    // acquisition would mistake it for a foreign lock).
    let marker = format!("{LOCK_MARKER} pid={} since={}", std::process::id(), now_unix_ms());
    let written = (|| -> std::io::Result<()> {
        use std::io::{Seek as _, SeekFrom, Write as _};
        let mut f = lock.file();
        f.set_len(0)?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(marker.as_bytes())
    })();
    if let Err(e) = written {
        let _ = lock.file().set_len(0);
        // The original I/O error is preserved: callers detect "storage
        // full" (and the recorder's shutdown) from its kind.
        return Err(CoreError::Io(e));
    }
    f()
}

/// Open a lock file for reading and writing, never through a symlink (a
/// planted link would make the marker write clobber its target). Returns
/// whether this call created it, decided atomically by exclusive creation:
/// a legacy writer creating it at the same instant cannot be missed.
fn open_lock_file(path: &Path) -> Result<(fs::File, bool)> {
    let opts = || {
        let mut o = fs::OpenOptions::new();
        o.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        o
    };
    match opts().create_new(true).open(path) {
        Ok(f) => Ok((f, true)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(CoreError::Other(format!(
                    "refusing to use {}: it is a symlink, not a lock file",
                    path.display()
                )));
            }
            Ok((opts().truncate(false).open(path)?, false))
        }
        Err(e) => Err(e.into()),
    }
}

/// The lock file's text; never fails (unreadable bytes are replaced, so the
/// guard still sees something rather than skipping the file).
fn lock_text(path: &Path) -> String {
    fs::read(path).map(|b| String::from_utf8_lossy(&b).trim().to_string()).unwrap_or_default()
}

/// Re-read the lock text until it is non-empty or `ms` elapse.
fn wait_for_lock_text(path: &Path, ms: u64) -> String {
    let start = std::time::Instant::now();
    let mut content = lock_text(path);
    while content.is_empty() && start.elapsed().as_millis() < u128::from(ms) {
        std::thread::sleep(std::time::Duration::from_millis(10));
        content = lock_text(path);
    }
    content
}

/// Whether the lock file is inside the stale window (an unreadable or odd
/// timestamp counts as fresh: fail closed).
fn lock_is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().map(|d| d.as_secs() < STALE_LOCK_SECS).unwrap_or(true))
        .unwrap_or(true)
}

/// Replace `path` with `contents`, owner-only, atomically and never
/// writing through a symlink.
///
/// The content goes to a private temp file in the same directory, which
/// is then renamed over `path`: readers see either the old or the new
/// file, never a half-written one, and a crash cannot leave the session
/// without metadata. `rename` replaces a planted symlink instead of
/// following it.
pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    // The trailing timestamp lets `cleanup_stale_temp` remove leftovers
    // from a crashed process without touching a live writer's file.
    let tmp = parent.join(format!(".{name}.tmp-{}-{n}-{}", std::process::id(), now_unix_ms()));
    let _ = fs::remove_file(&tmp);
    let result = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)
        };
        #[cfg(not(unix))]
        let file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp);
        let mut file = file?;
        #[cfg(not(unix))]
        sdoc_winacl::restrict(&tmp, false)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    // The renamed entry is only durable after the directory itself is
    // synced (best effort: not every platform/filesystem allows it).
    #[cfg(unix)]
    if let Ok(d) = fs::File::open(parent) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Remove temp files left in `dir` by a crashed writer.
///
/// Only files matching the writer's `.<name>.tmp-<pid>-<n>-<unix_ms>`
/// pattern and older than an hour are removed: a live writer's file is
/// young, and anything unrecognized is never touched.
pub fn cleanup_stale_temp(dir: &Path) {
    const STALE_MS: u64 = 3_600_000;
    let now = now_unix_ms();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Exactly the writer's shape: .<name>.tmp-<pid>-<counter>-<unix_ms>.
        // Anything else (user files that merely contain ".tmp-") is never
        // touched.
        let Some(rest) = name.strip_prefix('.').and_then(|n| n.split_once(".tmp-")) else {
            continue;
        };
        let parts: Vec<&str> = rest.1.split('-').collect();
        if parts.len() != 3 || parts.iter().any(|p| p.parse::<u64>().is_err()) {
            continue;
        }
        let ts: u64 = parts[2].parse().expect("checked above");
        if now.saturating_sub(ts) > STALE_MS {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The stale-lock window: a lock file not touched within it is
/// reclaimable. A live holder that is *slow* (a huge append) still keeps
/// the lock — five minutes is far longer than any single operation.
pub const STALE_LOCK_SECS: u64 = 300;

/// A Windows sharing violation (`ERROR_SHARING_VIOLATION`/`_LOCK_VIOLATION`):
/// another handle - an antivirus scanner or indexer on a fresh file, or a
/// process we failed to serialize with - still has it open. On other
/// platforms these numbers mean something else (EPIPE, EDOM), so never
/// retry there.
fn is_sharing_violation(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33))
}

/// Remove a file, retrying a transient Windows sharing violation for a
/// bounded time; a handle that stays open still surfaces the error.
fn remove_file_retrying(path: &Path) -> Result<()> {
    let mut last: Option<std::io::Error> = None;
    for _ in 0..20 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if is_sharing_violation(&e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(last.expect("a sharing violation was recorded").into())
}

/// [`remove_file_retrying`] for a directory.
fn remove_dir_retrying(path: &Path) -> Result<()> {
    let mut last: Option<std::io::Error> = None;
    for _ in 0..20 {
        match fs::remove_dir(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if is_sharing_violation(&e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(last.expect("a sharing violation was recorded").into())
}

/// The holder pid recorded by a legacy (pre-marker) lock file, if any.
///
/// v0.5.2 wrote `pid-ms-thread-id`; anything else is unparseable and the
/// caller must treat liveness as unknown (fail closed).
fn legacy_lock_pid(content: &str) -> Option<u32> {
    // v0.5.2 wrote `pid-ms-thread`: require that whole shape, so arbitrary
    // text starting with a number is not mistaken for a dead holder.
    let mut parts = content.split('-');
    let pid = parts.next()?.trim().parse::<u32>().ok().filter(|p| *p > 0)?;
    let _ms = parts.next()?.trim().parse::<u64>().ok()?;
    parts.next()?;
    Some(pid)
}

/// A session whose `.session.lock` carries content from a *foreign* lock
/// generation (v0.5.2 or older, or hand-planted): a holder we cannot
/// coordinate with.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ForeignLockHolder {
    /// The session id.
    pub session_id: String,
    /// Whether the file is inside the stale window: an older process
    /// may still be writing (`true`), or it is old enough to be reclaimed
    /// on the next lock acquisition (`false`) - which does not prove the
    /// older process is gone, only that its token has aged out.
    pub may_be_active: bool,
}

/// Scan every session's lock file for foreign-generation content.
///
/// Pure observation: it takes no lock and changes nothing. A fresh
/// foreign file may belong to a live older screendoc process; a stale
/// one is reclaimed by the next lock acquisition, whether its writer
/// crashed or is merely idle (age is not liveness: stop older processes
/// before switching versions).
pub fn foreign_lock_holders() -> Vec<ForeignLockHolder> {
    let Ok(metas) = Session::list() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in metas {
        let lock = sessions_dir().join(&m.id).join(".session.lock");
        let Ok(content) = fs::read_to_string(&lock) else {
            continue;
        };
        let content = content.trim();
        if content.is_empty() || content.starts_with(LOCK_MARKER) {
            continue;
        }
        let fresh = fs::metadata(&lock)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().map(|d| d.as_secs() < STALE_LOCK_SECS).unwrap_or(true));
        // Age never proves it gone: a live holder pid or an unidentifiable
        // holder also counts as possibly active.
        let holder = legacy_lock_pid(content);
        let may_be_active =
            fresh || holder.is_none() || holder.is_some_and(sdoc_winacl::process_alive);
        out.push(ForeignLockHolder { session_id: m.id, may_be_active });
    }
    out
}

/// Probe whether the store's filesystem actually supports advisory locks
/// (some network filesystems do not, and the lock would silently stop
/// protecting the sessions).
///
/// Opens a probe file at the store root, takes and releases the lock, and
/// removes the probe on success. A store that does not exist yet passes
/// trivially. The raw OS error (e.g. `Operation not supported`) is
/// returned when locking itself fails.
pub fn lock_selftest() -> Result<()> {
    let root = data_root();
    match fs::symlink_metadata(&root) {
        Ok(_) => {}
        // No store yet: nothing to lock, trivially fine.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        // An inaccessible store is a failure, not a pass.
        Err(e) => return Err(e.into()),
    }
    let probe = root.join(".lock-selftest");
    let (file, _created) = open_lock_file(&probe)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Through the checked handle, never through a path that could be
        // swapped for a symlink.
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    let lock = match sdoc_winacl::try_lock(&file)? {
        Some(lock) => lock,
        None => {
            return Err(CoreError::Other(
                "the lock self-test probe is held by another process; retry".into(),
            ));
        }
    };
    let _ = lock; // released on drop
    let _ = fs::remove_file(&probe);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Mode;
    use crate::markers::Marker;

    fn test_meta() -> Meta {
        Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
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

    #[test]
    fn create_open_and_list() -> Result<()> {
        let meta = test_meta();
        let s = Session::create(&meta)?;
        let listed = Session::list()?;
        assert!(listed.iter().any(|m| m.id == meta.id));
        assert_eq!(s.id(), meta.id.as_str());
        s.remove()?;
        assert!(Session::open(&meta.id).is_err());
        Ok(())
    }

    #[test]
    fn unknown_session_fails() {
        assert!(Session::open("no-such-session").is_err());
    }

    #[test]
    fn session_ids_cannot_traverse_paths() {
        // Defense in depth: every public API that takes an id routes through
        // `open`, which must reject traversal and unsafe components.
        for bad in ["..", ".", "../etc", "..\\windows", "a/b", "a\\b", "a\0b", ""] {
            assert!(Session::open(bad).is_err(), "expected `{bad}` to be rejected");
            assert!(Session::validate_id(bad).is_err());
        }
        // A normal generated id still validates.
        assert!(Session::validate_id(&new_session_id()).is_ok());
    }

    #[test]
    fn event_and_marker_roundtrip() -> Result<()> {
        let meta = test_meta();
        let s = Session::create(&meta)?;
        let ev = Event::Chapter {
            at_ms: 42,
            title: "x".into(),
            source: crate::event::ChapterSource::Manual,
        };
        s.append_event(&ev)?;
        s.append_marker_record(&MarkerRecord {
            ts_unix_ms: now_unix_ms(),
            marker: Marker::Chapter { title: "y".into() },
        })?;

        assert_eq!(s.read_events()?, vec![ev]);
        assert_eq!(s.read_marker_records()?.len(), 1);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn encrypted_event_and_marker_roundtrip() -> Result<()> {
        let meta = test_meta();
        let s = Session::create_encrypted(&meta)?;
        let ev1 = Event::Chapter {
            at_ms: 42,
            title: "x".into(),
            source: crate::event::ChapterSource::Manual,
        };
        let ev2 = Event::Chapter {
            at_ms: 43,
            title: "y".into(),
            source: crate::event::ChapterSource::Manual,
        };
        s.append_event(&ev1)?;
        s.append_event(&ev2)?;
        s.append_marker_record(&MarkerRecord {
            ts_unix_ms: now_unix_ms(),
            marker: Marker::Chapter { title: "z".into() },
        })?;

        // Regression: each record must keep its own line so the decrypted
        // log still parses one JSON value per line.
        assert_eq!(s.read_events()?, vec![ev1, ev2]);
        assert_eq!(s.read_marker_records()?.len(), 1);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn active_pointer_roundtrip() -> Result<()> {
        let meta = test_meta();
        let s = Session::create(&meta)?;
        s.set_active()?;
        assert_eq!(Session::active_id().as_deref(), Some(meta.id.as_str()));
        Session::clear_active(&meta.id)?;
        assert_eq!(Session::active_id(), None);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn rename_updates_meta_and_refuses_existing() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        let new_id = format!("renamed-{}", s.id());
        let renamed = s.rename(&new_id)?;
        assert_eq!(renamed.id(), &new_id);
        assert!(Session::open(&new_id).is_ok());
        assert!(Session::open(s.id()).is_err());
        // The renamed session's metadata carries the new id.
        assert_eq!(renamed.read_meta()?.id, new_id);
        // Refuse to rename onto an existing session.
        let m2 = test_meta();
        let other = Session::create(&m2)?;
        assert!(renamed.rename(other.id()).is_err());
        // A noop rename returns the same session.
        assert!(renamed.rename(renamed.id()).is_ok());
        renamed.remove()?;
        other.remove()?;
        Ok(())
    }

    /// Freshly created sessions get restrictive permissions on Unix:
    /// directory 0700, log files 0600 (sessions capture secrets).
    #[test]
    #[cfg(unix)]
    fn new_sessions_are_private_on_unix() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let m = test_meta();
        let s = Session::create(&m)?;
        let dir_mode = s.dir().symlink_metadata()?.permissions().mode();
        assert_eq!(dir_mode & 0o777, 0o700, "session dir must be 0700");
        for f in ["events.jsonl", "markers.jsonl", "raw.cast", "meta.json"] {
            let p = s.dir().join(f);
            let mode = p.symlink_metadata()?.permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "file {f} must be 0600");
        }
        if s.is_encrypted() {
            let mode =
                s.dir().join(crate::encryption::ENCRYPTED_SIDECAR).metadata()?.permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "encrypted sidecar must be 0600");
        }
        s.remove()?;
        Ok(())
    }

    /// A rewrite of session content keeps the file private.
    #[test]
    #[cfg(unix)]
    fn rewrites_stay_private_on_unix() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let m = test_meta();
        let s = Session::create(&m)?;
        s.write_cast_text("replaced\n")?;
        s.write_events_text("")?;
        for p in [s.cast_path(), s.events_path()] {
            let mode = p.symlink_metadata()?.permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{} must stay 0600", p.display());
        }
        s.remove()?;
        Ok(())
    }

    /// Writing never follows a symlink planted at a content-file path.
    #[test]
    #[cfg(unix)]
    fn writes_do_not_follow_planted_symlinks() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let m = test_meta();
        let s = Session::create(&m)?;
        let victim = s.dir().join("victim.txt");
        fs::write(&victim, "keep me")?;
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600))?;
        fs::remove_file(s.cast_path())?;
        std::os::unix::fs::symlink(&victim, s.cast_path())?;
        s.write_cast_text("attacker data")?;
        assert_eq!(fs::read_to_string(&victim)?, "keep me", "symlink target must be untouched");
        let mode = s.cast_path().symlink_metadata()?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn lifecycle_transitions_are_persisted() -> Result<()> {
        use crate::event::Lifecycle;
        let m = test_meta();
        let s = Session::create(&m)?;
        assert_eq!(s.read_meta()?.state(), Lifecycle::Recording);
        let guard = s.begin_finalize()?;
        assert_eq!(s.read_meta()?.state(), Lifecycle::Finalizing);
        guard.commit()?;
        assert_eq!(s.read_meta()?.state(), Lifecycle::Finalized);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn failed_finalization_is_not_marked_finalized() -> Result<()> {
        use crate::event::Lifecycle;
        let m = test_meta();
        let s = Session::create(&m)?;
        {
            let _guard = s.begin_finalize()?;
            // Simulate an error (or panic) mid-finalization: the guard is
            // dropped without commit.
        }
        let state = s.read_meta()?.state();
        assert_eq!(state, Lifecycle::RecoveryRequired);
        assert!(state.needs_recovery());
        assert_ne!(state, Lifecycle::Finalized);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn legacy_meta_without_lifecycle_derives_state() {
        use crate::event::Lifecycle;
        let mut m = test_meta();
        m.lifecycle = None;
        m.duration_ms = Some(1234);
        assert_eq!(m.state(), Lifecycle::Finalized);
        m.duration_ms = None;
        assert_eq!(m.state(), Lifecycle::Interrupted);
    }

    #[test]
    fn metadata_rewrite_is_atomic() -> Result<()> {
        // The temp file is renamed over meta.json: after a rewrite the
        // session is still openable and no temp file is left behind.
        let m = test_meta();
        let s = Session::create(&m)?;
        s.mark(crate::event::Lifecycle::Interrupted)?;
        s.mark(crate::event::Lifecycle::Finalized)?;
        assert_eq!(Session::open(&m.id)?.read_meta()?.state(), crate::event::Lifecycle::Finalized);
        let leftovers: Vec<_> = fs::read_dir(s.dir())?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files must remain: {leftovers:?}");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn recover_truncates_a_corrupt_plaintext_tail() -> Result<()> {
        use crate::event::Lifecycle;
        let m = test_meta();
        let s = Session::create(&m)?;
        s.append_event(&Event::SessionStart {
            at_ms: 0,
            shell: Some("bash".into()),
            size: crate::Size::default(),
        })?;
        // A half-written final line.
        let mut text = fs::read_to_string(s.events_path())?;
        text.push_str("{\"e\":\"session_end\",\"at_m");
        fs::write(s.events_path(), text)?;

        let dry = s.recover(true, true)?;
        assert!(dry.dry_run);
        assert!(dry.backups.is_empty());
        assert!(dry.files.iter().any(|f| f.action == RecoveryAction::WouldTruncate));
        // Dry run changed nothing.
        assert!(fs::read_to_string(s.events_path())?.contains("session_end"));

        let report = s.recover(false, true)?;
        assert!(!report.backups.is_empty(), "the original must be backed up");
        assert!(report.files.iter().any(|f| f.action == RecoveryAction::Truncated));
        assert_eq!(s.read_events()?.len(), 1, "only the verified event remains");
        assert_eq!(s.read_meta()?.state(), Lifecycle::Interrupted);

        // Repeatable: a second pass finds nothing left to repair.
        let again = s.recover(false, true)?;
        assert!(!again.changed());
        s.remove()?;
        Ok(())
    }

    #[test]
    fn recover_salvages_a_truncated_encrypted_log() -> Result<()> {
        use crate::event::Lifecycle;
        let m = test_meta();
        let s = Session::create_encrypted(&m)?;
        for at in 0..3u64 {
            s.append_event(&Event::Chapter {
                at_ms: at,
                title: format!("c{at}"),
                source: crate::event::ChapterSource::Manual,
            })?;
        }
        // Simulate a crash mid-write: cut inside the last record.
        let len = s.events_path().metadata()?.len() as usize;
        let bytes = fs::read(s.events_path())?;
        fs::write(s.events_path(), &bytes[..len - 5])?;

        let report = s.recover(false, true)?;
        assert!(report.files.iter().any(|f| f.action == RecoveryAction::Truncated));
        // The verified prefix is readable again and re-encrypted.
        assert_eq!(s.read_events()?.len(), 2);
        let raw = fs::read(s.events_path())?;
        assert!(raw.starts_with(crate::encryption::MAGIC_V2));
        assert_eq!(s.read_meta()?.state(), Lifecycle::Interrupted);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn recover_leaves_unreadable_metadata_alone() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        fs::write(s.meta_path(), b"not json")?;
        let report = s.recover(false, true)?;
        assert!(report.files.iter().any(|f| f.action == RecoveryAction::Corrupt));
        assert_eq!(fs::read(s.meta_path())?, b"not json", "metadata must not be guessed");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn recover_refuses_ciphertext_without_marker() -> Result<()> {
        let m = test_meta();
        let s = Session::create_encrypted(&m)?;
        s.append_event(&Event::Chapter {
            at_ms: 0,
            title: "x".into(),
            source: crate::event::ChapterSource::Manual,
        })?;
        fs::remove_file(s.dir().join(crate::encryption::ENCRYPTED_SIDECAR))?;
        // Reopen: the session's encrypted flag comes from the sidecar.
        let s = Session::open(&m.id)?;
        let before = fs::read(s.events_path())?;
        let report = s.recover(false, true)?;
        assert!(report.files.iter().any(|f| f.action == RecoveryAction::Corrupt));
        assert_eq!(fs::read(s.events_path())?, before, "ciphertext must not be rewritten");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn stale_temp_files_are_cleaned_not_fresh_ones() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        let stale = s.dir().join(".meta.json.tmp-1-0-0");
        let fresh = s.dir().join(format!(".meta.json.tmp-1-0-{}", now_unix_ms()));
        let unrelated = s.dir().join("notes.txt");
        fs::write(&stale, b"x")?;
        fs::write(&fresh, b"x")?;
        fs::write(&unrelated, b"x")?;
        cleanup_stale_temp(s.dir());
        assert!(!stale.exists(), "an old temp file must be removed");
        assert!(fresh.exists(), "a young temp file may belong to a live writer");
        assert!(unrelated.exists(), "unrecognized files are never touched");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn recover_refuses_a_maybe_live_session_without_force() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        s.append_event(&Event::SessionStart {
            at_ms: 0,
            shell: Some("bash".into()),
            size: crate::Size::default(),
        })?;
        let refused = s.recover(false, false)?;
        assert!(!refused.changed());
        assert!(refused.files.iter().any(|f| f.detail.contains("--force")));
        assert_eq!(s.read_meta()?.state(), crate::event::Lifecycle::Recording);
        s.remove()?;
        Ok(())
    }

    /// A finalized session whose log lost its completion record is not
    /// silently read as a shorter stream; `recover` makes it honest again.
    #[test]
    fn incomplete_finalized_log_is_an_error_until_recovered() -> Result<()> {
        use crate::event::Lifecycle;
        let m = test_meta();
        let s = Session::create_encrypted(&m)?;
        s.append_event(&Event::Chapter {
            at_ms: 1,
            title: "x".into(),
            source: crate::event::ChapterSource::Manual,
        })?;
        let guard = s.begin_finalize()?;
        s.seal()?;
        guard.commit()?;
        assert_eq!(s.read_meta()?.state(), Lifecycle::Finalized);
        // Rewrite the events log as an unsealed log with the same content.
        let plain = s.read_events_text()?;
        let key = s.key()?;
        let mut log = crate::encryption::RecordLog::create(
            &s.events_path(),
            key,
            crate::encryption::FileKind::Events,
        )?;
        log.append(plain.as_bytes())?; // no finish: no completion record
        let err = s.read_events_text().unwrap_err();
        assert!(format!("{err}").contains("recover"), "{err}");

        let report = s.recover(false, false)?;
        assert!(report.files.iter().any(|f| f.detail.contains("incomplete")));
        assert_eq!(s.read_meta()?.state(), Lifecycle::Interrupted);
        assert_eq!(s.read_events()?.len(), 1, "the verified content stays readable");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn the_artifact_inventory_lists_everything() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        fs::write(s.raw_capture_path(), b"capture")?;
        fs::create_dir_all(s.frames_dir())?;
        fs::write(s.frames_dir().join("f.png"), b"png")?;
        let bdir = s.dir().join(".recovery-backup-1");
        fs::create_dir_all(&bdir)?;
        fs::write(bdir.join("raw.cast"), b"x")?;
        fs::write(s.dir().join(".events.jsonl.tmp-1-0-1"), b"x")?;
        fs::write(s.dir().join(".redaction-journal.json"), b"{}")?;
        fs::create_dir_all(s.dir().join(".redact-1"))?;
        fs::write(s.dir().join(".redact-1").join("raw.cast"), b"x")?;

        let names: Vec<String> = s.artifacts()?.into_iter().map(|a| a.name).collect();
        for expected in [
            "meta.json",
            "events.jsonl",
            "markers.jsonl",
            "raw.cast",
            "raw.bin",
            "frames/f.png",
            ".recovery-backup-1/raw.cast",
            ".events.jsonl.tmp-1-0-1",
            ".redact-1/raw.cast",
        ] {
            assert!(names.iter().any(|n| n == expected), "{expected} missing from {names:?}");
        }
        // Sorted and deduplicated by name.
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(names, sorted);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn auxiliary_writes_reject_paths() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        for bad in ["", ".", "..", "a/b", "a\\b"] {
            assert!(s.write_aux_text(bad, "x").is_err(), "{bad} was accepted");
        }
        s.write_aux_text("raw.bin", "ok")?;
        assert_eq!(fs::read_to_string(s.raw_capture_path())?, "ok");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn recovery_actions_have_names() {
        for a in [
            RecoveryAction::Untouched,
            RecoveryAction::Truncated,
            RecoveryAction::WouldTruncate,
            RecoveryAction::WouldChange,
            RecoveryAction::Corrupt,
            RecoveryAction::Missing,
            RecoveryAction::RolledBack,
            RecoveryAction::Repaired,
        ] {
            assert!(!a.to_string().is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_session_directory_symlink_is_refused() -> Result<()> {
        let m = test_meta();
        let real = Session::create(&m)?;
        let alias = sessions_dir().join(format!("{}-alias", m.id));
        let made = std::os::unix::fs::symlink(real.dir(), &alias);
        if made.is_err() {
            real.remove()?;
            return Ok(());
        }
        assert!(Session::open(&format!("{}-alias", m.id)).is_err());
        fs::remove_file(&alias)?;
        real.remove()?;
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn storage_audit_reports_unsafe_layouts() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("store");
        assert!(audit_storage_at(&root).is_empty(), "a missing store is not a finding");

        // Data root: a file and a symlink.
        fs::write(&root, b"x")?;
        let f = audit_storage_at(&root);
        assert!(f.iter().any(|x| x.problem.contains("not a directory")), "{f:?}");
        fs::remove_file(&root)?;
        fs::create_dir(&root)?;
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link)?;
        let f = audit_storage_at(&link);
        assert!(f.iter().any(|x| x.problem.contains("symlink")), "{f:?}");

        // Loose root permissions.
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
        let f = audit_storage_at(&root);
        assert!(f.iter().any(|x| x.problem.contains("permissions 755")), "{f:?}");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;

        // Key file: a symlink, then a directory, then loose permissions.
        let key = root.join("key");
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), &key)?;
        let f = audit_storage_at(&root);
        assert!(f.iter().any(|x| x.problem.contains("key file is a symlink")), "{f:?}");
        fs::remove_file(&key)?;
        fs::create_dir(&key)?;
        let f = audit_storage_at(&root);
        assert!(f.iter().any(|x| x.problem.contains("not a regular file")), "{f:?}");
        fs::remove_dir(&key)?;
        fs::write(&key, [1u8; 32])?;
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644))?;
        let f = audit_storage_at(&root);
        assert!(f.iter().any(|x| x.problem.contains("permissions 644")), "{f:?}");
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;

        // A symlinked session entry.
        let sessions = root.join("sessions");
        fs::create_dir(&sessions)?;
        std::os::unix::fs::symlink(&root, sessions.join("fake"))?;
        let f = audit_storage_at(&root);
        assert!(f.iter().any(|x| x.problem.contains("session is a symlink")), "{f:?}");

        // Findings render with the fix.
        let text = format!("{}", f[0]);
        assert!(
            text.contains("symlink") && text.contains('('),
            "problem and fix are shown: {text}"
        );
        Ok(())
    }

    #[test]
    fn a_redaction_journal_is_resolved_safely() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        let journal = s.dir().join(".redaction-journal.json");
        // An invalid staging name is corrupt: nothing is joined or deleted.
        fs::write(&journal, r#"{"stage":"..","files":[]}"#)?;
        let rep = s.recover(false, true)?;
        assert!(rep.files.iter().any(|f| f.action == RecoveryAction::Corrupt));
        assert!(journal.exists(), "the journal is kept for inspection");
        assert!(s.dir().exists(), "the session is never deleted");
        fs::remove_file(&journal)?;

        // Nothing committed: the staging area is rolled back and cleaned.
        let stage = s.dir().join(".redact-1");
        fs::create_dir_all(&stage)?;
        fs::write(
            &journal,
            r#"{"stage":".redact-1","files":[{"name":"raw.cast","sha256":"","committed":false}]}"#,
        )?;
        let rep = s.recover(false, true)?;
        assert!(
            rep.files.iter().any(|f| f.action == RecoveryAction::RolledBack),
            "{:?}",
            rep.files
        );
        assert!(!journal.exists());
        assert!(!stage.exists());
        s.remove()?;
        Ok(())
    }

    #[test]
    fn a_committed_journal_file_without_its_original_is_kept() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        let journal = s.dir().join(".redaction-journal.json");
        let stage = s.dir().join(".redact-2");
        fs::create_dir_all(&stage)?;
        // Mixed: one file replaced, one not - so a rollback is attempted.
        fs::write(
            &journal,
            r#"{"stage":".redact-2","files":[{"name":"raw.cast","sha256":"deadbeef","committed":true},{"name":"events.jsonl","sha256":"","committed":false}]}"#,
        )?;
        let rep = s.recover(false, true)?;
        assert!(rep.files.iter().any(|f| f.action == RecoveryAction::Corrupt), "{:?}", rep.files);
        assert!(journal.exists(), "kept: the state cannot be proven");
        fs::remove_dir_all(&stage)?;
        fs::remove_file(&journal)?;
        s.remove()?;
        Ok(())
    }

    #[test]
    fn a_mixed_journal_without_an_original_is_kept() -> Result<()> {
        use sha2::Digest as _;
        let m = test_meta();
        let s = Session::create(&m)?;
        let journal = s.dir().join(".redaction-journal.json");
        let stage = s.dir().join(".redact-3");
        fs::create_dir_all(&stage)?;
        fs::write(stage.join("raw.cast.orig"), b"original")?;
        // Mixed state (so a rollback is attempted), both committed files
        // match their digests, but events.jsonl has no saved original.
        let digest = |p: &std::path::Path| -> Result<String> {
            let mut h = sha2::Sha256::new();
            h.update(fs::read(p)?);
            Ok(format!("{:x}", h.finalize()))
        };
        let cast_digest = digest(&s.cast_path())?;
        let events_digest = digest(&s.events_path())?;
        fs::write(
            &journal,
            format!(
                r#"{{"stage":".redact-3","files":[{{"name":"raw.cast","sha256":"{cast_digest}","committed":true}},{{"name":"events.jsonl","sha256":"{events_digest}","committed":true}},{{"name":"meta.json","sha256":"","committed":false}}]}}"#
            ),
        )?;
        let rep = s.recover(false, true)?;
        assert!(rep.files.iter().any(|f| f.action == RecoveryAction::Corrupt), "{:?}", rep.files);
        assert!(journal.exists(), "kept: the state cannot be proven");
        assert_eq!(fs::read(s.cast_path())?, b"", "nothing was restored over the current files");
        fs::remove_dir_all(&stage)?;
        fs::remove_file(&journal)?;
        s.remove()?;
        Ok(())
    }

    #[test]
    fn an_unreadable_artifact_is_reported_by_inspection() -> Result<()> {
        let m = test_meta();
        let s = Session::create(&m)?;
        fs::write(s.raw_capture_path(), b"capture")?;
        let lock = with_session_lock(s.dir(), || {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(s.raw_capture_path(), fs::Permissions::from_mode(0o000))?;
            }
            Ok(())
        });
        lock?;
        let report = crate::inspect::inspect_session(&s, &crate::redact::secret_rules())?;
        #[cfg(unix)]
        assert!(
            report.artifacts.iter().any(|a| a.status == crate::inspect::ArtifactStatusKind::Failed),
            "{:?}",
            report.artifacts
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(s.raw_capture_path(), fs::Permissions::from_mode(0o600))?;
        }
        s.remove()?;
        Ok(())
    }

    // --- Session lock: cross-process contention and mixed-version guard ---

    /// Re-run of this test binary as a *separate process* for the lock
    /// contention tests. Selected by `SDOC_LOCK_CHILD`: `hold` (take the
    /// lock of `SDOC_LOCK_DIR`, keep it `SDOC_LOCK_HOLD_SECS` seconds and
    /// release normally) or `crash` (abort while holding it, so only the
    /// OS can release the advisory lock).
    #[test]
    fn lock_child_probe() {
        let mode = match std::env::var_os("SDOC_LOCK_CHILD") {
            Some(m) => m.to_string_lossy().into_owned(),
            None => return,
        };
        let dir = PathBuf::from(std::env::var("SDOC_LOCK_DIR").unwrap_or_default());
        let hold_secs: u64 =
            std::env::var("SDOC_LOCK_HOLD_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(2);
        if mode == "hold" || mode == "crash" {
            with_session_lock_timeout(&dir, std::time::Duration::from_secs(5), || {
                // A separate ready file: on Windows the held lock makes the
                // lock file itself unreadable to the parent.
                if let Some(ready) = std::env::var_os("SDOC_LOCK_READY") {
                    let _ = fs::write(ready, std::process::id().to_string());
                }
                std::thread::sleep(std::time::Duration::from_secs(hold_secs));
                if mode == "crash" {
                    std::process::abort();
                }
                Ok(())
            })
            .expect("lock_child_probe: acquire");
        }
    }

    fn spawn_lock_child(dir: &Path, mode: &str, hold_secs: u64) -> std::process::Child {
        let exe = std::env::current_exe().expect("test exe");
        std::process::Command::new(exe)
            .args(["session::tests::lock_child_probe", "--exact"])
            .env("SDOC_LOCK_CHILD", mode)
            .env("SDOC_LOCK_DIR", dir)
            .env("SDOC_LOCK_HOLD_SECS", hold_secs.to_string())
            .env("SDOC_LOCK_READY", dir.join(".lock-child-ready"))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn lock child")
    }

    /// Wait until `holder_pid` is recorded in the ready file, i.e. the
    /// child actually holds the advisory lock. (The lock file itself is
    /// unreadable while it is held on Windows.)
    fn wait_for_lock_holder(dir: &Path, holder_pid: u32, limit: std::time::Duration) {
        let ready = dir.join(".lock-child-ready");
        let start = std::time::Instant::now();
        while start.elapsed() < limit {
            if fs::read_to_string(&ready).is_ok_and(|c| c.trim() == holder_pid.to_string()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("lock holder {holder_pid} did not take the session lock within {limit:?}");
    }

    #[test]
    fn lock_holder_releases_waiter_proceeds() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let dir = s.dir().to_path_buf();
        let mut child = spawn_lock_child(&dir, "hold", 2);
        wait_for_lock_holder(&dir, child.id(), std::time::Duration::from_secs(10));
        let start = std::time::Instant::now();
        with_session_lock_timeout(&dir, std::time::Duration::from_secs(15), || Ok(())).unwrap();
        assert!(
            start.elapsed() >= std::time::Duration::from_secs(1),
            "we were not blocked behind the live holder"
        );
        child.wait().expect("child exits");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn crashed_holder_released_by_os() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let dir = s.dir().to_path_buf();
        let mut child = spawn_lock_child(&dir, "crash", 2);
        wait_for_lock_holder(&dir, child.id(), std::time::Duration::from_secs(10));
        // The child dies with the lock held; the OS must release it.
        with_session_lock_timeout(&dir, std::time::Duration::from_secs(15), || Ok(())).unwrap();
        let status = child.wait().expect("child exits");
        assert!(!status.success(), "crash probe must not exit normally");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn lock_timeout_is_bounded_and_actionable() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let dir = s.dir().to_path_buf();
        let mut child = spawn_lock_child(&dir, "hold", 3);
        wait_for_lock_holder(&dir, child.id(), std::time::Duration::from_secs(10));
        let start = std::time::Instant::now();
        let err = with_session_lock_timeout(&dir, std::time::Duration::from_millis(300), || Ok(()))
            .expect_err("the holder keeps the lock, so we must time out");
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "wait not bounded");
        let msg = err.to_string();
        assert!(msg.contains("locked"), "{msg}");
        assert!(msg.contains("waited"), "{msg}");
        child.wait().expect("child exits");
        s.remove()?;
        Ok(())
    }

    /// The in-process gate honors the wait bound on every platform (on
    /// Windows the OS lock alone would not serialize two threads).
    #[test]
    fn in_process_lock_timeout_is_bounded_and_actionable() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let s = Session::create(&test_meta())?;
        let dir = s.dir().to_path_buf();
        let held = std::sync::Arc::new(AtomicBool::new(false));
        let (d, held2) = (dir.clone(), held.clone());
        let holder = std::thread::spawn(move || {
            with_session_lock(&d, || {
                held2.store(true, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(700));
                Ok(())
            })
            .expect("holder lock")
        });
        let ready = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !held.load(Ordering::SeqCst) {
            assert!(!holder.is_finished(), "the holder thread exited before taking the lock");
            assert!(std::time::Instant::now() < ready, "the holder did not take the lock in time");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let start = std::time::Instant::now();
        let err = with_session_lock_timeout(&dir, std::time::Duration::from_millis(150), || Ok(()))
            .expect_err("the holder thread keeps the lock, so we must time out");
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "wait not bounded");
        let msg = err.to_string();
        assert!(msg.contains("locked"), "{msg}");
        assert!(msg.contains("waited"), "{msg}");
        holder.join().expect("holder joins");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn threads_serialize_same_session() -> Result<()> {
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        let s = Session::create(&test_meta())?;
        let dir = s.dir().to_path_buf();
        let depth = Arc::new(std::sync::atomic::AtomicI32::new(0));
        let peak = Arc::new(std::sync::atomic::AtomicI32::new(0));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let (dir, depth, peak) = (dir.clone(), depth.clone(), peak.clone());
            handles.push(std::thread::spawn(move || {
                for _ in 0..5 {
                    with_session_lock(&dir, || {
                        let d = depth.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(d, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        depth.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .expect("in-process lock");
                }
            }));
        }
        for h in handles {
            h.join().expect("thread joins");
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1, "two threads were inside at once");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn different_sessions_lock_independently() -> Result<()> {
        let a = Session::create(&test_meta())?;
        let b = Session::create(&test_meta())?;
        let (a_dir, b_dir) = (a.dir().to_path_buf(), b.dir().to_path_buf());
        let start = std::time::Instant::now();
        let ha = std::thread::spawn(move || {
            with_session_lock(&a_dir, || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                Ok(())
            })
            .expect("session A lock")
        });
        let hb = std::thread::spawn(move || {
            with_session_lock(&b_dir, || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                Ok(())
            })
            .expect("session B lock")
        });
        ha.join().expect("thread A joins");
        hb.join().expect("thread B joins");
        assert!(
            start.elapsed() < std::time::Duration::from_millis(1200),
            "independent sessions were serialized against each other"
        );
        a.remove()?;
        b.remove()?;
        Ok(())
    }

    #[test]
    fn mixed_version_lock_fails_closed() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        // A v0.5.2-or-older process wrote its own content into the lock
        // file (pid-ms-thread-id) and never our marker. A fresh such file
        // may belong to a live older process, so we refuse rather than
        // silently reclaim it.
        fs::write(&lock, format!("{}-{}-hook-{}", std::process::id(), now_unix_ms(), s.id()))?;
        let err = with_session_lock(s.dir(), || Ok(())).expect_err("must refuse");
        assert!(err.to_string().contains("mixed-version"), "{err}");
        // And we must not have touched the older process's file.
        let c = fs::read_to_string(&lock)?;
        assert!(!c.starts_with(LOCK_MARKER), "replaced a foreign lock file: {c}");
        // The planted lock keeps blocking every operation (fail closed):
        // only removing it - after "stopping the holder" - frees the session.
        assert!(s.remove().is_err(), "a foreign lock must block removal too");
        fs::remove_file(&lock)?;
        s.remove()?;
        Ok(())
    }

    #[test]
    fn marker_file_is_rewritten_and_reusable() -> Result<()> {
        let s = Session::create(&test_meta())?;
        with_session_lock(s.dir(), || Ok(())).expect("first acquisition");
        let c = fs::read_to_string(s.dir().join(".session.lock"))?;
        assert!(c.starts_with(LOCK_MARKER), "{c}");
        // The lock file persists after release; the next acquisition must
        // recognize our marker and proceed (no stale-lock race).
        with_session_lock(s.dir(), || Ok(())).expect("second acquisition");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn foreign_lock_holder_scan() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        // The store is shared with parallel tests: assert only on this
        // session's entries, never on the global set.
        let mine = |id: &str| -> Vec<ForeignLockHolder> {
            foreign_lock_holders().into_iter().filter(|f| f.session_id == id).collect()
        };
        // Ours or empty: never reported.
        with_session_lock(s.dir(), || Ok(())).expect("take the lock");
        assert!(mine(s.id()).is_empty(), "our own marker must not be foreign");
        // A foreign-generation file is reported while fresh…
        fs::write(&lock, "123-456-hook-abcd")?;
        let f = mine(s.id());
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].may_be_active, "a fresh foreign file is active");
        fs::remove_file(&lock)?;
        s.remove()?;
        Ok(())
    }

    /// A pid that belonged to a process that has already exited.
    fn a_dead_pid() -> Result<u32> {
        let mut c = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "no_test_matches_this_name"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let pid = c.id();
        c.wait()?;
        Ok(pid)
    }

    fn age_file(path: &Path, secs: u64) -> Result<()> {
        let f = fs::OpenOptions::new().write(true).open(path)?;
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        f.set_times(fs::FileTimes::new().set_modified(when))?;
        Ok(())
    }

    #[test]
    fn an_aged_foreign_lock_with_a_live_holder_is_refused() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        // A v0.5.2-style token naming a *live* process (this test).
        fs::write(&lock, format!("{}-{}-hook-x", std::process::id(), now_unix_ms()))?;
        age_file(&lock, STALE_LOCK_SECS + 60)?;
        let err =
            with_session_lock(s.dir(), || Ok(())).expect_err("a live holder is never reclaimed");
        assert!(err.to_string().contains("still holds it"), "{err}");
        fs::remove_file(&lock)?;
        s.remove()?;
        Ok(())
    }

    #[test]
    fn an_aged_foreign_lock_with_a_dead_holder_is_reclaimed() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        let dead = a_dead_pid()?;
        fs::write(&lock, format!("{dead}-{}-hook-x", now_unix_ms()))?;
        age_file(&lock, STALE_LOCK_SECS + 60)?;
        with_session_lock(s.dir(), || Ok(())).expect("a provably dead holder is reclaimed");
        let c = fs::read_to_string(&lock)?;
        assert!(c.starts_with(LOCK_MARKER), "the reclaimed file carries our marker: {c}");
        s.remove()?;
        Ok(())
    }

    #[test]
    fn an_unidentifiable_lock_is_refused() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        // Content that is not a legacy token names no holder: age never
        // proves it gone.
        fs::write(&lock, "not-a-pid-x")?;
        age_file(&lock, STALE_LOCK_SECS + 60)?;
        let err = with_session_lock(s.dir(), || Ok(()))
            .expect_err("liveness cannot be proven, so never reclaim by age");
        assert!(err.to_string().contains("cannot be identified"), "{err}");
        fs::remove_file(&lock)?;
        s.remove()?;
        Ok(())
    }

    #[test]
    fn an_abandoned_empty_lock_is_taken() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        // No holder token ever appears and nobody holds the OS lock:
        // the file was abandoned (create without write), so it is taken.
        fs::write(&lock, "")?;
        age_file(&lock, STALE_LOCK_SECS + 60)?;
        with_session_lock(s.dir(), || Ok(())).expect("an abandoned empty file is recoverable");
        assert!(fs::read_to_string(&lock)?.starts_with(LOCK_MARKER));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn a_future_timestamp_is_treated_as_fresh() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let lock = s.dir().join(".session.lock");
        let dead = a_dead_pid()?;
        fs::write(&lock, format!("{dead}-0-hook-x"))?;
        // Clock skew: an mtime in the future proves nothing about age.
        let f = fs::OpenOptions::new().write(true).open(&lock)?;
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        f.set_times(fs::FileTimes::new().set_modified(future))?;
        let err = with_session_lock(s.dir(), || Ok(())).expect_err("skewed time fails closed");
        assert!(err.to_string().contains("mixed-version"), "{err}");
        fs::remove_file(&lock)?;
        s.remove()?;
        Ok(())
    }

    /// Redaction computes without the lock (hooks must not block) and
    /// aborts if an append lands in between; either outcome is safe, and a
    /// retry after the writer finishes succeeds.
    #[test]
    fn concurrent_append_and_redact_serialize() -> Result<()> {
        let s = Session::create(&test_meta())?;
        s.write_cast_text("{\"version\":2,\"width\":40,\"height\":8}\n[0.0, \"o\", \"hi\"]\n")?;
        let dir = s.dir().to_path_buf();
        let (s1, d2) = (s.clone(), dir.clone());
        let writer = std::thread::spawn(move || {
            for i in 0..10u64 {
                s1.append_event(&Event::Command {
                    at_ms: i,
                    seq: i + 1,
                    exit_code: 0,
                    command: format!("echo {i}"),
                })
                .expect("append under contention");
            }
        });
        let redactor = std::thread::spawn(move || {
            let mut aborted = 0;
            for _ in 0..3 {
                let sess = Session::open_dir(&d2).expect("open");
                match crate::redact::redact_session_rules(&sess, &crate::redact::secret_rules()) {
                    Ok(_) => {}
                    // The documented fail-closed abort: an append landed
                    // between the compute and the commit. Nothing is lost,
                    // but its journal must be resolved before a retry.
                    Err(e) if e.to_string().contains("changed during redaction") => {
                        aborted += 1;
                        Session::open_dir(&d2)
                            .expect("open")
                            .recover(false, true)
                            .expect("recover after an aborted redaction");
                    }
                    Err(e) => panic!("redact failed unexpectedly: {e}"),
                }
            }
            aborted
        });
        writer.join().expect("writer joins");
        let _aborted = redactor.join().expect("redactor joins");
        // The session is intact: every event still parses.
        let events = Session::open(s.id())?.read_events()?;
        assert_eq!(events.iter().filter(|e| matches!(e, Event::Command { .. })).count(), 10);
        // With no writer left, the retry always succeeds.
        let sess = Session::open_dir(&dir)?;
        crate::redact::redact_session_rules(&sess, &crate::redact::secret_rules())?;
        s.remove()?;
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn remove_keeps_a_symlinked_directorys_target() -> Result<()> {
        let s = Session::create(&test_meta())?;
        // The target lives *outside* the session: only the link may go.
        let outside = tempfile::TempDir::new()?;
        fs::write(outside.path().join("precious"), b"x")?;
        std::os::unix::fs::symlink(outside.path(), s.dir().join("link"))?;
        s.remove()?;
        assert!(outside.path().join("precious").exists(), "remove must not follow the link");
        Ok(())
    }

    #[test]
    fn rename_never_replaces_an_existing_session() -> Result<()> {
        let a = Session::create(&test_meta())?;
        let b = Session::create(&test_meta())?;
        let err = a.rename(b.id()).expect_err("the destination exists");
        assert!(err.to_string().contains("already exists"), "{err}");
        // Both are intact.
        assert!(Session::open(a.id()).is_ok());
        assert!(Session::open(b.id()).is_ok());
        a.remove()?;
        b.remove()?;
        Ok(())
    }

    #[test]
    fn an_invalid_id_is_reported_as_not_found() {
        for id in ["../x", "a/b", "", "."] {
            match Session::open(id) {
                Err(CoreError::SessionNotFound(_)) => {}
                other => panic!("{id:?}: expected SessionNotFound, got {other:?}"),
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_symlinked_lock_file_is_refused() -> Result<()> {
        let s = Session::create(&test_meta())?;
        let target = s.dir().join("not-a-lock");
        fs::write(&target, "precious")?;
        let lock = s.dir().join(".session.lock");
        std::os::unix::fs::symlink(&target, &lock)?;
        let err = with_session_lock(s.dir(), || Ok(())).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&target)?, "precious", "the link target is untouched");
        fs::remove_file(&lock)?;
        s.remove()?;
        Ok(())
    }

    #[test]
    fn lock_selftest_passes_on_a_writable_store() -> Result<()> {
        let s = Session::create(&test_meta())?; // guarantees a store
        lock_selftest()?;
        // The probe file must not survive.
        assert!(!data_root().join(".lock-selftest").exists());
        s.remove()?;
        Ok(())
    }
}
