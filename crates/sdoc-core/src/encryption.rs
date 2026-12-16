//! Optional at-rest encryption for session files.
//!
//! Sessions capture terminal output, which may contain secrets. With
//! `--encrypt`, the content files (`events.jsonl`, `markers.jsonl`,
//! `raw.cast`) are stored as per-line AES-256-GCM records under a
//! user-held key file (`~/.screendoc/key`, mode 0600). `meta.json` and
//! the `encrypted` sidecar stay plaintext so session listing keeps
//! working without touching the key.
//!
//! ## Format v2 (`SDOC2ENC`): authenticated record log
//!
//! ```text
//! "SDOC2ENC"                         ; 8-byte magic
//! [u8 file-kind][u8 header-len][header JSON (file id)]
//! repeat:
//!   SEALED (kind 0x01) | DATA (kind 0x02) | COMPLETE (kind 0x03)   ; u8
//!   [u64 LE seq]                     ; DATA/COMPLETE only, 1-based
//!   [u32 LE total_payload_len]        ; DATA/COMPLETE only
//!   nonce (12 bytes, random)
//!   ciphertext || GCM tag (16)
//! ```
//!
//! Every record's associated data (AAD) binds the magic, file kind, the
//! random per-file id from the header, the record kind and the sequence
//! number, so records cannot be moved between files, positions or
//! kinds. A SEALED record is an empty authenticated record written when
//! the file is created: it makes even a zero-length log verifiably ours.
//! COMPLETE is the final record, written when the session is finalized;
//! its payload is a manifest (record count, plaintext length, SHA-256 of
//! the plaintext), so a missing, reordered, duplicated or removed record
//! is detected: no proper prefix of a sealed file validates, and a
//! non-final record cannot be dropped without breaking the sequence.
//!
//! An unsealed file validates through its last contiguous record; that
//! is the defined state of a recording that crashed or was killed before
//! finalization (the log is authenticated up to that point, and the
//! session lifecycle marks it interrupted). Legacy v1 files (`SDOC1ENC`)
//! remain readable: they are per-record authenticated but carry no
//! ordering or completion proof.
//!
//! Every record is authenticated, so truncation or bit-flipping is
//! detected at read time; a missing/short record is a clean error, never
//! a panic (fuzzed: `fuzz/fuzz_targets/enc.rs`).

use std::fs;
use std::io::Write;

use aes_gcm::{
    Aes256Gcm,
    aead::{Aead, KeyInit},
};
use getrandom::fill;
use sha2::{Digest, Sha256};

use crate::err::{CoreError, Result};

/// The magic prefix of a legacy (v1) encrypted session file.
pub const MAGIC: &[u8] = b"SDOC1ENC";

/// The magic prefix of the current (v2) encrypted record log.
pub const MAGIC_V2: &[u8] = b"SDOC2ENC";

/// Which session file a v2 log belongs to (bound into every record's AAD).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// `raw.cast`.
    Cast = 1,
    /// `events.jsonl`.
    Events = 2,
    /// `markers.jsonl`.
    Markers = 3,
}

impl FileKind {
    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Cast),
            2 => Some(Self::Events),
            3 => Some(Self::Markers),
            _ => None,
        }
    }
}

/// Record kinds in a v2 log.
const REC_SEALED: u8 = 0x01;
const REC_DATA: u8 = 0x02;
const REC_COMPLETE: u8 = 0x03;
/// Fixed length of a v2 header field: file kind + header length + file id.
const HEADER_LEN: usize = 1 + 1 + 16;

/// Result of reading a v2 log.
#[derive(Debug, Clone)]
pub struct DecryptedLog {
    /// Concatenated plaintext of every data record.
    pub plaintext: Vec<u8>,
    /// Number of data records read.
    pub records: u64,
    /// Whether the stream ended with a valid completion record.
    pub complete: bool,
    /// Set by [`SessionKey::recover_log`] when the tail could not be read:
    /// the reason, with `plaintext` holding the authenticated prefix only.
    pub stopped: Option<String>,
}

/// The key file name inside the data root.
const KEY_FILE: &str = "key";

/// The `encrypted` sidecar that marks a session without opening the key.
pub const ENCRYPTED_SIDECAR: &str = "encrypted";

/// A session encryption key (256-bit, kept in a 0600 file).
///
/// Display hides the material; the key is secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionKey([u8; 32]);

impl SessionKey {
    /// Construct a key from its 32 raw bytes (used by tests and fuzz
    /// targets; production code goes through [`Self::load_or_create`]).
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The data-root path of the key file.
    pub fn key_path() -> std::path::PathBuf {
        crate::session::data_root().join(KEY_FILE)
    }

    /// Load the key file, creating it (32 random bytes, mode 0600 on
    /// Unix) when absent.
    ///
    /// Creation is atomic (`create_new`): two concurrent first runs
    /// cannot replace each other's key; the loser reads the winner's
    /// key. A key file that is not a regular file (symlink, fifo, ...)
    /// or has unsafe permissions is rejected.
    pub fn load_or_create() -> Result<Self> {
        Self::load_or_create_in(&Self::key_path())
    }

    /// Load the key file without ever creating it.
    ///
    /// Reads and recovery use this: a missing key must be an error, not a
    /// freshly generated key that hides a lost or misplaced original.
    pub fn load_existing() -> Result<Self> {
        match Self::read_existing(&Self::key_path())? {
            Some(key) => Ok(key),
            None => Err(CoreError::Decryption(format!(
                "no key file at {}; encrypted sessions need the original key (there is no recovery without it)",
                Self::key_path().display()
            ))),
        }
    }

    /// [`Self::load_or_create`] for an explicit key path.
    fn load_or_create_in(path: &std::path::Path) -> Result<Self> {
        match Self::read_existing(path) {
            Ok(Some(key)) => return Ok(key),
            Ok(None) => {}
            // Another creator may be between creating the file and setting its
            // permissions/ACL: fall through to the racing path below, which
            // waits for the winner, instead of failing on the half-made file.
            Err(_) if path.exists() => {}
            Err(e) => return Err(e),
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            restrict_key_dir(parent)?;
        }
        let mut k = [0u8; 32];
        fill(&mut k).map_err(|e| CoreError::Other(format!("CSPRNG unavailable: {e}")))?;
        match Self::create_new(path, &k) {
            Ok(()) => Ok(Self(k)),
            // Another process won the race: wait briefly for it to finish
            // writing (on platforms without atomic publish the file can be
            // observed empty or short), then read and validate its key.
            Err(_) if path.exists() => {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                loop {
                    match Self::read_existing(path) {
                        Ok(Some(key)) => return Ok(key),
                        Ok(None) => {
                            return Err(CoreError::Other(
                                "key file vanished during creation".into(),
                            ));
                        }
                        Err(_) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Read and validate an existing key file. `Ok(None)` when absent.
    fn read_existing(path: &std::path::Path) -> Result<Option<Self>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(CoreError::Other(format!("failed to stat key file: {e}")));
            }
        };
        if !meta.file_type().is_file() {
            return Err(CoreError::Decryption(format!(
                "key file {} is not a regular file",
                path.display()
            )));
        }
        check_key_permissions(path, &meta)?;
        let bytes = fs::read(path)
            .map_err(|e| CoreError::Other(format!("failed to read key file: {e}")))?;
        let k: [u8; 32] = bytes.try_into().map_err(|b: Vec<u8>| {
            CoreError::Decryption(format!(
                "key file {} has {} bytes; expected 32",
                path.display(),
                b.len()
            ))
        })?;
        Ok(Some(Self(k)))
    }

    /// Atomically publish the key file (owner-only from the first byte).
    ///
    /// The key is written to a private temp file and then hard-linked
    /// into place: readers never observe a partially written key, and
    /// `link` fails if another process already published one.
    #[cfg(unix)]
    fn create_new(path: &std::path::Path, key: &[u8; 32]) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let mut suffix = [0u8; 8];
        fill(&mut suffix).map_err(|e| CoreError::Other(format!("CSPRNG unavailable: {e}")))?;
        let suffix: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
        let tmp = parent.join(format!(".key.tmp-{}-{suffix}", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let result = (|| -> std::io::Result<()> {
            let mut f =
                fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            f.write_all(key)?;
            f.sync_all()?;
            fs::hard_link(&tmp, path)?;
            // A synced file is not durable until its directory entry is:
            // a power loss could otherwise lose the key name while the
            // encrypted sessions survive.
            if let Ok(d) = fs::File::open(parent) {
                d.sync_all()?;
            }
            Ok(())
        })();
        let _ = fs::remove_file(&tmp);
        result.map_err(|e| CoreError::Other(format!("failed to create key file: {e}")))?;
        restrict_key_file(path)?;
        Ok(())
    }

    /// Same as the Unix version: creation is exclusive; the file is
    /// then restricted to the current user through the platform ACL.
    #[cfg(not(unix))]
    fn create_new(path: &std::path::Path, key: &[u8; 32]) -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| CoreError::Other(format!("failed to create key file: {e}")))?;
        f.write_all(key)?;
        f.sync_all()?;
        drop(f);
        restrict_key_file(path)?;
        Ok(())
    }

    /// Encrypt `line` into one authenticated record appended to `file`.
    /// Creates the file with the magic when it is new.
    pub fn append_record(&self, file: &mut fs::File, line: &[u8]) -> Result<()> {
        if file.metadata().map(|m| m.len() == 0).unwrap_or(false) {
            file.write_all(MAGIC)?;
        }
        let mut nonce = [0u8; 16];
        fill(&mut nonce).map_err(|e| CoreError::Other(format!("CSPRNG unavailable: {e}")))?;
        let cipher = Aes256Gcm::new_from_slice(&self.0)
            .map_err(|e| CoreError::Other(format!("invalid key: {e}")))?;
        let nonce12 = &nonce[..12];
        let nonce = generic_array::GenericArray::from_slice(nonce12).to_owned();
        let ct = cipher
            .encrypt(&nonce, line)
            .map_err(|e| CoreError::Other(format!("encryption failed: {e}")))?;
        let payload_len = nonce12.len() + ct.len();
        let mut out = Vec::with_capacity(4 + payload_len);
        out.extend_from_slice(&(payload_len as u32).to_le_bytes());
        out.extend_from_slice(nonce12);
        out.extend_from_slice(&ct);
        file.write_all(&out)?;
        Ok(())
    }

    /// Decrypt a whole encrypted file into plaintext.
    ///
    /// A file without the magic is returned as an error (it is either a
    /// plaintext file or corrupt); a truncated record or a failed
    /// authentication is a [`CoreError::Decryption`].
    pub fn decrypt_stream(&self, path: &std::path::Path) -> Result<Vec<u8>> {
        let bytes = fs::read(path)
            .map_err(|e| CoreError::Other(format!("failed to read {}: {e}", path.display())))?;
        // An empty encrypted file is a valid empty stream (nothing was
        // ever appended, e.g. a session with no markers yet).
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        if bytes.starts_with(MAGIC_V2) {
            return Ok(self.read_log(path)?.plaintext);
        }
        if !bytes.starts_with(MAGIC) {
            return Err(CoreError::Decryption(format!(
                "{} is not an encrypted session file",
                path.display()
            )));
        }
        let bytes = &bytes[MAGIC.len()..];
        let cipher = Aes256Gcm::new_from_slice(&self.0)
            .map_err(|e| CoreError::Other(format!("invalid key: {e}")))?;
        let mut out = Vec::new();
        let mut off = 0usize;
        while off < bytes.len() {
            let len_u32: [u8; 4] = bytes
                .get(off..off + 4)
                .ok_or_else(|| CoreError::Decryption("truncated record header".into()))?
                .try_into()
                .expect("4 bytes");
            let len = u32::from_le_bytes(len_u32) as usize;
            off += 4;
            let payload = bytes
                .get(off..off + len)
                .ok_or_else(|| CoreError::Decryption("truncated record".into()))?;
            if payload.len() < 12 {
                return Err(CoreError::Decryption("short record (missing nonce)".into()));
            }
            let (nonce, ct) = payload.split_at(12);
            let pt = cipher
                .decrypt(&generic_array::GenericArray::from_slice(nonce).to_owned(), ct)
                .map_err(|_| {
                    CoreError::Decryption(
                        "authentication failed (wrong key or corrupt file)".into(),
                    )
                })?;
            out.extend_from_slice(&pt);
            off += len;
        }
        Ok(out)
    }
}

/// A `Write` that appends each `write` call as one v2 data record.
///
/// Used as the cast-writer sink for encrypted sessions: the cast writer
/// formats one JSON line per `write`, so the record boundaries stay
/// meaningful even if multiple writes arrive. Dropping the writer leaves
/// the log unsealed (a crashed recording); [`Self::finish`] seals it.
pub struct EncWriter {
    log: RecordLog,
}

impl EncWriter {
    /// Open (create) the v2 log for `path` with the key.
    pub fn new(path: &std::path::Path, key: &SessionKey, kind: FileKind) -> Result<Self> {
        Ok(Self { log: RecordLog::create(path, key.clone(), kind)? })
    }

    /// The underlying file, for length checks.
    pub fn file(&self) -> &fs::File {
        &self.log.file
    }

    /// Write the completion record (the file stays open).
    pub fn finish(&mut self) -> Result<()> {
        self.log.finish()
    }
}

impl Drop for EncWriter {
    /// Seals the log on drop: a cast writer that goes out of scope at the
    /// end of a recording leaves a complete file, exactly like the
    /// explicit `finish` in the finalization path.
    fn drop(&mut self) {
        let _ = self.log.finish();
    }
}

impl crate::cast::CastSink for EncWriter {
    /// Write the completion record; the error reaches the finalizer.
    fn finish(&mut self) -> std::io::Result<()> {
        self.log.finish().map_err(std::io::Error::other)
    }
}

impl Write for EncWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.log.append(buf).map_err(std::io::Error::other)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.log.file.flush()
    }
}

/// An open v2 encrypted record log (see the module docs for the format).
///
/// One log is one session file. Appends carry an increasing sequence
/// number; [`Self::finish`] writes the completion record with a manifest
/// of what was written, so readers can prove completeness.
pub struct RecordLog {
    file: fs::File,
    key: SessionKey,
    kind: FileKind,
    file_id: [u8; 16],
    next_seq: u64,
    written: u64,
    plain_len: u64,
    hasher: Sha256,
    finished: bool,
}

impl RecordLog {
    /// Create a new, sealed (empty) log at `path`.
    pub fn create(path: &std::path::Path, key: SessionKey, kind: FileKind) -> Result<Self> {
        // Keep the I/O error itself: callers detect "storage full" from it.
        let file = fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)?;
        let mut file_id = [0u8; 16];
        fill(&mut file_id).map_err(|e| CoreError::Other(format!("CSPRNG unavailable: {e}")))?;
        let mut log = Self {
            file,
            key,
            kind,
            file_id,
            next_seq: 1,
            written: 0,
            plain_len: 0,
            hasher: Sha256::new(),
            finished: false,
        };
        let mut header = Vec::with_capacity(MAGIC_V2.len() + HEADER_LEN);
        header.extend_from_slice(MAGIC_V2);
        header.push(kind.code());
        header.push(16);
        header.extend_from_slice(&file_id);
        log.file.write_all(&header)?;
        log.write_record(REC_SEALED, None, b"")?;
        Ok(log)
    }

    /// Reopen an existing v2 log for appending at `path` (an interrupted
    /// recording being continued). Fails if the log is already complete.
    pub fn open_append(path: &std::path::Path, key: SessionKey) -> Result<Self> {
        let log = key.read_log(path)?;
        if log.complete {
            return Err(CoreError::Decryption(format!(
                "{} is already complete; nothing to append",
                path.display()
            )));
        }
        let bytes = fs::read(path)?;
        let file_id = v2_file_id(&bytes)?;
        let kind = v2_kind(&bytes)?;
        let mut hasher = Sha256::new();
        hasher.update(&log.plaintext);
        Ok(Self {
            file: fs::OpenOptions::new().append(true).open(path)?,
            key,
            kind,
            file_id,
            next_seq: log.records + 1,
            written: log.records,
            plain_len: log.plaintext.len() as u64,
            hasher,
            finished: false,
        })
    }

    /// Append `data` as the next authenticated record.
    pub fn append(&mut self, data: &[u8]) -> Result<()> {
        let seq = self.next_seq;
        self.write_record(REC_DATA, Some(seq), data)?;
        self.hasher.update(data);
        self.plain_len += data.len() as u64;
        self.written += 1;
        self.next_seq += 1;
        self.file.flush()?;
        Ok(())
    }

    /// Write the completion record. Idempotent: later calls (including
    /// the one from `EncWriter`'s drop) do nothing.
    pub fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let mut payload = Vec::new();
        payload.extend_from_slice(&self.written.to_le_bytes());
        payload.extend_from_slice(&self.plain_len.to_le_bytes());
        payload.extend_from_slice(&self.hasher.clone().finalize());
        let seq = self.next_seq;
        self.write_record(REC_COMPLETE, Some(seq), &payload)?;
        self.next_seq += 1;
        self.file.flush()?;
        Ok(())
    }

    fn write_record(&mut self, kind: u8, seq: Option<u64>, data: &[u8]) -> Result<()> {
        let mut nonce = [0u8; 12];
        fill(&mut nonce).map_err(|e| CoreError::Other(format!("CSPRNG unavailable: {e}")))?;
        let aad = aad(self.kind, &self.file_id, kind, seq);
        let cipher = Aes256Gcm::new_from_slice(&self.key.0)
            .map_err(|e| CoreError::Other(format!("invalid key: {e}")))?;
        let ct = cipher
            .encrypt(
                &generic_array::GenericArray::from_slice(&nonce).to_owned(),
                aes_gcm::aead::Payload { msg: data, aad: &aad },
            )
            .map_err(|e| CoreError::Other(format!("encryption failed: {e}")))?;
        let mut out = Vec::with_capacity(1 + 8 + 4 + 12 + ct.len());
        out.push(kind);
        if let Some(seq) = seq {
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&((12 + ct.len()) as u32).to_le_bytes());
        }
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        self.file.write_all(&out)?;
        Ok(())
    }
}

impl SessionKey {
    /// Read and verify a v2 log: returns the plaintext, the data-record
    /// count and whether the completion record was present and valid.
    ///
    /// Records are authenticated one by one with their expected sequence
    /// number and file binding, so a reordered, duplicated, missing or
    /// foreign record fails authentication. A sealed log must end with
    /// the completion record; an unsealed one may end at any record
    /// (interrupted recording) but is flagged `complete: false`.
    pub fn read_log(&self, path: &std::path::Path) -> Result<DecryptedLog> {
        let mut log = self.parse_log(path)?;
        if let Some(reason) = log.stopped.take() {
            return Err(CoreError::Decryption(reason));
        }
        Ok(log)
    }

    /// Like [`Self::read_log`] but keeps the authenticated prefix when the
    /// tail is unreadable: `plaintext` is exactly the records that
    /// verified, and `stopped` says why the rest was discarded. Never
    /// fabricates data; used by `screendoc recover`. Handles legacy v1
    /// files too (their records are independently authenticated, so a
    /// prefix is still meaningful).
    pub fn recover_log(&self, path: &std::path::Path) -> Result<DecryptedLog> {
        let bytes = fs::read(path)
            .map_err(|e| CoreError::Other(format!("failed to read {}: {e}", path.display())))?;
        if bytes.starts_with(MAGIC_V2) {
            return self.parse_bytes(&bytes);
        }
        if bytes.starts_with(MAGIC) {
            return self.recover_v1(&bytes);
        }
        Err(CoreError::Decryption(format!("{} is not an encrypted log", path.display())))
    }

    /// Salvage the authenticated prefix of a legacy v1 file.
    fn recover_v1(&self, bytes: &[u8]) -> Result<DecryptedLog> {
        let cipher = Aes256Gcm::new_from_slice(&self.0)
            .map_err(|e| CoreError::Other(format!("invalid key: {e}")))?;
        let mut out = Vec::new();
        let mut records = 0u64;
        let mut off = MAGIC.len();
        let mut stopped = None;
        while off < bytes.len() {
            let read = (|| -> Result<(Vec<u8>, usize)> {
                let len_u32: [u8; 4] = bytes
                    .get(off..off + 4)
                    .ok_or_else(|| CoreError::Decryption("truncated record header".into()))?
                    .try_into()
                    .expect("4 bytes");
                let len = u32::from_le_bytes(len_u32) as usize;
                let end = off
                    .checked_add(4)
                    .and_then(|o| o.checked_add(len))
                    .ok_or_else(|| CoreError::Decryption("record length overflows".into()))?;
                let payload = bytes
                    .get(off + 4..end)
                    .ok_or_else(|| CoreError::Decryption("truncated record".into()))?;
                if payload.len() < 12 {
                    return Err(CoreError::Decryption("short record (missing nonce)".into()));
                }
                let (nonce, ct) = payload.split_at(12);
                let pt = cipher
                    .decrypt(&generic_array::GenericArray::from_slice(nonce).to_owned(), ct)
                    .map_err(|_| {
                        CoreError::Decryption(
                            "authentication failed (wrong key or corrupt file)".into(),
                        )
                    })?;
                Ok((pt, end))
            })();
            match read {
                Ok((pt, next)) => {
                    out.extend_from_slice(&pt);
                    records += 1;
                    off = next;
                }
                Err(CoreError::Decryption(reason)) => {
                    stopped = Some(reason);
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(DecryptedLog { plaintext: out, records, complete: false, stopped })
    }

    /// The shared v2 parser. Structural failures stop the walk and are
    /// reported in `stopped` (the prefix stays valid); header failures
    /// are errors.
    fn parse_log(&self, path: &std::path::Path) -> Result<DecryptedLog> {
        let bytes = fs::read(path)
            .map_err(|e| CoreError::Other(format!("failed to read {}: {e}", path.display())))?;
        self.parse_bytes(&bytes)
    }

    /// The shared v2 parser over already-read bytes.
    fn parse_bytes(&self, bytes: &[u8]) -> Result<DecryptedLog> {
        if !bytes.starts_with(MAGIC_V2) {
            return Err(CoreError::Decryption("not a v2 encrypted log".into()));
        }
        let kind = v2_kind(bytes)?;
        let file_id = v2_file_id(bytes)?;
        let cipher = Aes256Gcm::new_from_slice(&self.0)
            .map_err(|e| CoreError::Other(format!("invalid key: {e}")))?;
        let mut out = Vec::new();
        let mut hasher = Sha256::new();
        let mut off = MAGIC_V2.len() + HEADER_LEN;
        let mut expected_seq = 1u64;
        let mut records = 0u64;
        let mut complete = false;
        let mut saw_sealed = false;
        let mut stopped = None;
        while off < bytes.len() {
            if complete {
                stopped = Some("trailing data after the completion record".into());
                break;
            }
            let step = (|| -> Result<Option<u8>> {
                let rec = *bytes
                    .get(off)
                    .ok_or_else(|| CoreError::Decryption("truncated record kind".into()))?;
                off += 1;
                match rec {
                    REC_SEALED if expected_seq == 1 && records == 0 => {
                        if saw_sealed {
                            return Err(CoreError::Decryption("duplicate sealed record".into()));
                        }
                        let pt = open_record(&cipher, bytes, &mut off, kind, &file_id, rec, None)?;
                        if !pt.is_empty() {
                            return Err(CoreError::Decryption("sealed record is not empty".into()));
                        }
                        saw_sealed = true;
                    }
                    REC_DATA | REC_COMPLETE if !saw_sealed => {
                        return Err(CoreError::Decryption(
                            "log does not start with its sealed record".into(),
                        ));
                    }
                    REC_DATA => {
                        let pt = open_record(
                            &cipher,
                            bytes,
                            &mut off,
                            kind,
                            &file_id,
                            rec,
                            Some(expected_seq),
                        )?;
                        hasher.update(&pt);
                        out.extend_from_slice(&pt);
                        records += 1;
                        expected_seq += 1;
                    }
                    REC_COMPLETE => {
                        let pt = open_record(
                            &cipher,
                            bytes,
                            &mut off,
                            kind,
                            &file_id,
                            rec,
                            Some(expected_seq),
                        )?;
                        verify_manifest(&pt, records, out.len() as u64, &hasher)?;
                        complete = true;
                    }
                    other => {
                        return Err(CoreError::Decryption(format!(
                            "unexpected record kind {other} at sequence {expected_seq}"
                        )));
                    }
                }
                Ok(None)
            })();
            match step {
                Ok(_) => {}
                Err(CoreError::Decryption(reason)) => {
                    stopped = Some(reason);
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        // A sealed log (one that has data) that lost its completion
        // record is indistinguishable from an unsealed one at this layer;
        // callers decide whether completeness is required (see
        // `Session::read_*`, which uses the lifecycle state).
        Ok(DecryptedLog { plaintext: out, records, complete, stopped })
    }
}

/// Decrypt one record, checking its AAD binding and position.
fn open_record(
    cipher: &Aes256Gcm,
    bytes: &[u8],
    off: &mut usize,
    kind: FileKind,
    file_id: &[u8; 16],
    rec: u8,
    seq: Option<u64>,
) -> Result<Vec<u8>> {
    let payload: Vec<u8>;
    if seq.is_some() {
        let seq_bytes: [u8; 8] = bytes
            .get(*off..*off + 8)
            .ok_or_else(|| CoreError::Decryption("truncated record sequence".into()))?
            .try_into()
            .expect("8 bytes");
        if Some(u64::from_le_bytes(seq_bytes)) != seq {
            return Err(CoreError::Decryption("record sequence mismatch".into()));
        }
        *off += 8;
        let len: [u8; 4] = bytes
            .get(*off..*off + 4)
            .ok_or_else(|| CoreError::Decryption("truncated record header".into()))?
            .try_into()
            .expect("4 bytes");
        *off += 4;
        // Checked: a forged length must not overflow the offset on 32-bit.
        let end = off
            .checked_add(u32::from_le_bytes(len) as usize)
            .ok_or_else(|| CoreError::Decryption("record length overflows".into()))?;
        payload = bytes
            .get(*off..end)
            .ok_or_else(|| CoreError::Decryption("truncated record".into()))?
            .to_vec();
        *off = end;
    } else {
        // SEALED: fixed 12-byte nonce + 16-byte tag, no plaintext.
        payload = bytes
            .get(*off..*off + 28)
            .ok_or_else(|| CoreError::Decryption("truncated sealed record".into()))?
            .to_vec();
        *off += 28;
    }
    if payload.len() < 28 {
        return Err(CoreError::Decryption("short record (missing nonce)".into()));
    }
    let (nonce, ct) = payload.split_at(12);
    let aad = aad(kind, file_id, rec, seq);
    cipher
        .decrypt(
            &generic_array::GenericArray::from_slice(nonce).to_owned(),
            aes_gcm::aead::Payload { msg: ct, aad: &aad },
        )
        .map_err(|_| {
            CoreError::Decryption("authentication failed (wrong key or corrupt file)".into())
        })
}

/// Check a completion manifest against what was actually read.
fn verify_manifest(pt: &[u8], records: u64, plain_len: u64, hasher: &Sha256) -> Result<()> {
    if pt.len() != 8 + 8 + 32 {
        return Err(CoreError::Decryption("malformed completion manifest".into()));
    }
    let got_records = u64::from_le_bytes(pt[..8].try_into().expect("8 bytes"));
    let got_len = u64::from_le_bytes(pt[8..16].try_into().expect("8 bytes"));
    if got_records != records || got_len != plain_len {
        return Err(CoreError::Decryption(format!(
            "incomplete log: manifest says {got_records} records/{got_len} bytes, read {records}/{plain_len}"
        )));
    }
    if pt[16..] != hasher.clone().finalize()[..] {
        return Err(CoreError::Decryption("plaintext digest mismatch".into()));
    }
    Ok(())
}

/// The associated data binding a record to its file, kind, and position.
fn aad(kind: FileKind, file_id: &[u8; 16], rec: u8, seq: Option<u64>) -> Vec<u8> {
    let mut aad = Vec::with_capacity(MAGIC_V2.len() + 1 + 16 + 1 + 8);
    aad.extend_from_slice(MAGIC_V2);
    aad.push(kind.code());
    aad.extend_from_slice(file_id);
    aad.push(rec);
    if let Some(seq) = seq {
        aad.extend_from_slice(&seq.to_le_bytes());
    }
    aad
}

/// The file kind of a v2 log's header.
fn v2_kind(bytes: &[u8]) -> Result<FileKind> {
    let code = *bytes
        .get(MAGIC_V2.len())
        .ok_or_else(|| CoreError::Decryption("truncated v2 header".into()))?;
    FileKind::from_code(code)
        .ok_or_else(|| CoreError::Decryption(format!("unknown v2 file kind {code}")))
}

/// The per-file id of a v2 log's header.
fn v2_file_id(bytes: &[u8]) -> Result<[u8; 16]> {
    let start = MAGIC_V2.len() + 2;
    let id = bytes
        .get(start..start + 16)
        .ok_or_else(|| CoreError::Decryption("truncated v2 header".into()))?;
    Ok(id.try_into().expect("16 bytes"))
}

/// Create the key's parent directory owner-only (0700 on Unix).
#[cfg(unix)]
fn restrict_key_dir(dir: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_key_dir(_dir: &std::path::Path) -> Result<()> {
    Ok(())
}

/// Reject a key file readable or writable by anyone but its owner.
#[cfg(unix)]
fn check_key_permissions(path: &std::path::Path, meta: &fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(CoreError::Decryption(format!(
            "key file {} has unsafe permissions {mode:o}; expected 600",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_key_permissions(path: &std::path::Path, _meta: &fs::Metadata) -> Result<()> {
    // Refuse a key file other users can access.
    sdoc_winacl::verify(path).map_err(|e| {
        CoreError::Decryption(format!(
            "key file {} has an unsafe ACL ({e}); expected access for the current user only",
            path.display()
        ))
    })
}

/// Set the key file to owner-only.
#[cfg(unix)]
fn restrict_key_file(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_key_file(path: &std::path::Path) -> Result<()> {
    // Windows: an explicit user-only ACL on the key.
    sdoc_winacl::restrict(path, false)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    #[test]
    fn key_roundtrip_and_modes() {
        let dir = temp_dir();
        let path = dir.path().join("data/key");
        // load_or_create_from is the path-scoped form of load_or_create;
        // the production entry point only supplies the real data root.
        let key = SessionKey::load_or_create_in(&path).expect("key");
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "key file must be 0600");
            let dmode = fs::metadata(path.parent().unwrap()).unwrap().permissions().mode();
            assert_eq!(dmode & 0o777, 0o700, "key dir must be 0700");
        }
        // Second load returns the same key.
        assert_eq!(key, SessionKey::load_or_create_in(&path).unwrap());
    }

    #[test]
    fn concurrent_key_creation_agrees() {
        let dir = temp_dir();
        let path = dir.path().join("data/key");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let p = path.clone();
            handles.push(std::thread::spawn(move || SessionKey::load_or_create_in(&p)));
        }
        let keys: Vec<SessionKey> =
            handles.into_iter().map(|h| h.join().unwrap().unwrap()).collect();
        for k in &keys {
            assert_eq!(k, &keys[0], "all concurrent creators must agree on one key");
        }
    }

    #[test]
    fn wrong_length_key_fails_safely() {
        let dir = temp_dir();
        let path = dir.path().join("data/key");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"too short").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(matches!(
            SessionKey::load_or_create_in(&path).unwrap_err(),
            CoreError::Decryption(_)
        ));
        // The bad file is not silently replaced.
        assert_eq!(fs::read(&path).unwrap(), b"too short");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_key_is_rejected() {
        let dir = temp_dir();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let real = dir.path().join("elsewhere");
        fs::write(&real, [7u8; 32]).unwrap();
        std::os::unix::fs::symlink(&real, data.join("key")).unwrap();
        assert!(SessionKey::load_or_create_in(&data.join("key")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_key_permissions_are_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let path = dir.path().join("data/key");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, [1u8; 32]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            SessionKey::load_or_create_in(&path).unwrap_err(),
            CoreError::Decryption(_)
        ));
    }

    #[test]
    fn record_stream_roundtrip() {
        let dir = temp_dir();
        let p = dir.path().join("data.enc");
        let key = SessionKey::load_or_create().unwrap();
        let mut f = fs::File::create(&p).unwrap();
        key.append_record(&mut f, b"line one\n").unwrap();
        key.append_record(&mut f, b"line two\n").unwrap();
        let pt = key.decrypt_stream(&p).unwrap();
        assert_eq!(String::from_utf8(pt).unwrap(), "line one\nline two\n");
    }

    #[test]
    fn wrong_key_fails_cleanly() {
        let dir = temp_dir();
        let p = dir.path().join("data.enc");
        let key = SessionKey::load_or_create().unwrap();
        let mut f = fs::File::create(&p).unwrap();
        key.append_record(&mut f, b"secret\n").unwrap();

        // A key that differs in one byte must fail authentication,
        // not panic.
        let mut wrong_bytes = key.0;
        wrong_bytes[0] ^= 0xff;
        let wrong = SessionKey(wrong_bytes);
        let err = wrong.decrypt_stream(&p).unwrap_err();
        assert!(matches!(err, CoreError::Decryption(_)));
    }

    #[test]
    fn tampered_ciphertext_is_detected() {
        let dir = temp_dir();
        let p = dir.path().join("data.enc");
        let key = SessionKey::load_or_create().unwrap();
        let mut f = fs::File::create(&p).unwrap();
        key.append_record(&mut f, b"secret\n").unwrap();
        // Flip a byte inside the ciphertext region (after the magic +
        // 4-byte length + 12-byte nonce).
        let mut raw = fs::read(&p).unwrap();
        raw[MAGIC.len() + 4 + 12 + 2] ^= 0x01;
        fs::write(&p, &raw).unwrap();
        let err = key.decrypt_stream(&p).unwrap_err();
        assert!(matches!(err, CoreError::Decryption(_)));
    }

    #[test]
    fn truncated_stream_fails_cleanly() {
        let dir = temp_dir();
        let p = dir.path().join("data.enc");
        let key = SessionKey::load_or_create().unwrap();
        let mut f = fs::File::create(&p).unwrap();
        key.append_record(&mut f, b"line\n").unwrap();
        let mut raw = fs::read(&p).unwrap();
        raw.truncate(raw.len() - 3); // cut inside the record
        fs::write(&p, &raw).unwrap();
        assert!(matches!(key.decrypt_stream(&p).unwrap_err(), CoreError::Decryption(_)));
    }

    #[test]
    fn plaintext_file_is_rejected() {
        let dir = temp_dir();
        let p = dir.path().join("plain.enc");
        fs::write(&p, b"no magic here").unwrap();
        let key = SessionKey::load_or_create().unwrap();
        assert!(matches!(key.decrypt_stream(&p).unwrap_err(), CoreError::Decryption(_)));
    }

    #[test]
    fn hostile_lengths_do_not_panic() {
        // A forged length field pointing past EOF must error, never
        // panic (the fuzz target `enc` drives this path with garbage).
        let dir = temp_dir();
        let p = dir.path().join("forged.enc");
        let mut raw = Vec::new();
        raw.extend_from_slice(MAGIC);
        raw.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        raw.extend_from_slice(b"short");
        fs::write(&p, &raw).unwrap();
        let key = SessionKey::load_or_create().unwrap();
        assert!(matches!(key.decrypt_stream(&p).unwrap_err(), CoreError::Decryption(_)));
    }

    #[test]
    fn enc_writer_buffers_multiple_writes_as_records() {
        let dir = temp_dir();
        let p = dir.path().join("w.enc");
        let key = SessionKey::load_or_create().unwrap();
        let mut w = EncWriter::new(&p, &key, FileKind::Events).unwrap();
        w.write_all(b"abc").unwrap();
        w.write_all(b"def\n").unwrap();
        let pt = key.decrypt_stream(&p).unwrap();
        assert_eq!(String::from_utf8(pt).unwrap(), "abcdef\n");
    }

    /// A throwaway test key (random; never a constant).
    fn test_key() -> SessionKey {
        let mut k = [0u8; 32];
        fill(&mut k).expect("CSPRNG");
        SessionKey::from_bytes(k)
    }

    /// A sealed v2 log with three data records: "one\ntwo\nthree\n".
    /// Split a v2 file into its header and record slices.
    fn split_records(full: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut recs = Vec::new();
        let mut off = MAGIC_V2.len() + HEADER_LEN;
        while off < full.len() {
            let start = off;
            let kind = full[off];
            off += 1;
            if kind != REC_SEALED {
                off += 8;
                let len = u32::from_le_bytes(full[off..off + 4].try_into().unwrap()) as usize;
                off += 4 + len;
            } else {
                off += 28;
            }
            recs.push(full[start..off].to_vec());
        }
        (full[..MAGIC_V2.len() + HEADER_LEN].to_vec(), recs)
    }

    fn sealed_log(dir: &tempfile::TempDir) -> (std::path::PathBuf, SessionKey) {
        let p = dir.path().join("log.enc");
        let key = test_key();
        let mut log = RecordLog::create(&p, key.clone(), FileKind::Events).unwrap();
        for line in ["one\n", "two\n", "three\n"] {
            log.append(line.as_bytes()).unwrap();
        }
        log.finish().unwrap();
        (p, key)
    }

    #[test]
    fn v2_roundtrip_and_completeness() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let log = key.read_log(&p).unwrap();
        assert_eq!(String::from_utf8(log.plaintext).unwrap(), "one\ntwo\nthree\n");
        assert_eq!(log.records, 3);
        assert!(log.complete);
        // decrypt_stream accepts v2 files too.
        assert_eq!(key.decrypt_stream(&p).unwrap(), b"one\ntwo\nthree\n");
    }

    #[test]
    fn v2_empty_log_is_sealed_and_readable() {
        let dir = temp_dir();
        let p = dir.path().join("empty.enc");
        let key = test_key();
        RecordLog::create(&p, key.clone(), FileKind::Markers).unwrap();
        let log = key.read_log(&p).unwrap();
        assert!(log.plaintext.is_empty());
        assert!(!log.complete, "an unsealed empty log has no manifest yet");
        assert_eq!(key.decrypt_stream(&p).unwrap(), b"");
    }

    #[test]
    fn v2_truncation_at_every_boundary_is_an_error_or_incomplete() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let full = fs::read(&p).unwrap();
        for cut in 0..full.len() {
            let t = dir.path().join("cut.enc");
            fs::write(&t, &full[..cut]).unwrap();
            match key.read_log(&t) {
                // Only a proper prefix that ends exactly after a record is
                // readable, and it must never claim completeness.
                Ok(log) => {
                    assert!(
                        !log.complete,
                        "a truncated log must not claim completeness (cut {cut})"
                    );
                    assert!(log.plaintext.len() <= 14);
                }
                // A cut inside a record is a clean decryption error.
                Err(CoreError::Decryption(_)) => {}
                Err(e) => panic!("unexpected error at cut {cut}: {e}"),
            }
        }
    }

    #[test]
    fn v2_removed_tail_record_is_detected() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let (header, recs) = split_records(&fs::read(&p).unwrap());
        // recs = [sealed, data1, data2, data3, complete]; keep up to data2.
        let mut cut = header;
        for r in &recs[..3] {
            cut.extend_from_slice(r);
        }
        let t = dir.path().join("cut-tail.enc");
        fs::write(&t, &cut).unwrap();
        let log = key.read_log(&t).unwrap();
        assert!(!log.complete, "a log missing its last record cannot claim completeness");
        assert_eq!(log.plaintext, b"one\ntwo\n");
    }

    #[test]
    fn v2_reordered_and_duplicated_records_are_detected() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let (header, recs) = split_records(&fs::read(&p).unwrap());
        // recs = [sealed, data1, data2, data3, complete]
        // Swap the first two data records.
        let mut swapped = header.clone();
        for r in [&recs[0], &recs[2], &recs[1], &recs[3], &recs[4]] {
            swapped.extend_from_slice(r);
        }
        let t = dir.path().join("swapped.enc");
        fs::write(&t, &swapped).unwrap();
        assert!(matches!(key.read_log(&t), Err(CoreError::Decryption(_))));

        // Duplicate a data record.
        let mut duped = header;
        for r in [&recs[0], &recs[1], &recs[1], &recs[2], &recs[3], &recs[4]] {
            duped.extend_from_slice(r);
        }
        let t = dir.path().join("duped.enc");
        fs::write(&t, &duped).unwrap();
        assert!(matches!(key.read_log(&t), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn v2_records_cannot_be_spliced_between_files() {
        let dir = temp_dir();
        let (p1, key) = sealed_log(&dir);
        let p2 = dir.path().join("other.enc");
        let mut log = RecordLog::create(&p2, key.clone(), FileKind::Events).unwrap();
        log.append(b"other\n").unwrap();
        log.finish().unwrap();
        // Paste log 2's first data record into log 1 at the same position:
        // the per-file id in the AAD makes it fail authentication.
        let (header, mut r1) = split_records(&fs::read(&p1).unwrap());
        let (_, r2) = split_records(&fs::read(&p2).unwrap());
        assert_eq!(r1[1][0], REC_DATA);
        r1[1] = r2[1].clone();
        let mut spliced = header;
        for r in r1 {
            spliced.extend_from_slice(&r);
        }
        let t = dir.path().join("spliced.enc");
        fs::write(&t, &spliced).unwrap();
        assert!(matches!(key.read_log(&t), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn v2_wrong_key_and_trailing_data_are_rejected() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let mut wrong_bytes = key.0;
        wrong_bytes[0] ^= 0xff;
        let wrong = SessionKey(wrong_bytes);
        assert!(matches!(wrong.read_log(&p), Err(CoreError::Decryption(_))));
        let mut full = fs::read(&p).unwrap();
        full.extend_from_slice(&[REC_DATA]);
        let t = dir.path().join("trailing.enc");
        fs::write(&t, &full).unwrap();
        assert!(matches!(key.read_log(&t), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn legacy_v1_files_still_read() {
        // Build a v1 file by hand (old format: magic + length-prefixed
        // nonce+ciphertext records with no AAD and no sequence).
        let dir = temp_dir();
        let p = dir.path().join("legacy.enc");
        let key = test_key();
        let cipher = Aes256Gcm::new_from_slice(&key.0).unwrap();
        let mut file = fs::File::create(&p).unwrap();
        file.write_all(MAGIC).unwrap();
        for line in [b"legacy\n".as_slice(), b"record\n".as_slice()] {
            let mut nonce = [0u8; 12];
            fill(&mut nonce).unwrap();
            let ct = cipher
                .encrypt(&generic_array::GenericArray::from_slice(&nonce).to_owned(), line)
                .unwrap();
            let payload_len = 12 + ct.len();
            file.write_all(&(payload_len as u32).to_le_bytes()).unwrap();
            file.write_all(&nonce).unwrap();
            file.write_all(&ct).unwrap();
        }
        drop(file);
        assert_eq!(key.decrypt_stream(&p).unwrap(), b"legacy\nrecord\n");
        // But v1 has no completion proof, so it is not a v2 log.
        assert!(key.read_log(&p).is_err());
    }

    #[test]
    fn v2_append_after_complete_is_refused() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        assert!(RecordLog::open_append(&p, key).is_err());
    }

    #[test]
    fn a_key_path_that_is_a_directory_is_rejected() {
        let dir = temp_dir();
        let p = dir.path().join("key");
        fs::create_dir(&p).unwrap();
        assert!(matches!(SessionKey::load_or_create_in(&p), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn an_empty_key_file_is_rejected() {
        let dir = temp_dir();
        let p = dir.path().join("key");
        fs::write(&p, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(matches!(SessionKey::load_or_create_in(&p), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn an_unknown_header_kind_is_rejected() {
        let dir = temp_dir();
        let p = dir.path().join("x.enc");
        let mut raw = Vec::new();
        raw.extend_from_slice(MAGIC_V2);
        raw.push(99); // not a known FileKind
        raw.push(16);
        raw.extend_from_slice(&[0u8; 16]);
        fs::write(&p, &raw).unwrap();
        assert!(test_key().read_log(&p).is_err());
    }

    #[test]
    fn a_truncated_v2_header_is_rejected() {
        let dir = temp_dir();
        let p = dir.path().join("h.enc");
        fs::write(&p, MAGIC_V2).unwrap();
        assert!(test_key().read_log(&p).is_err());
    }

    #[test]
    fn a_log_not_starting_with_its_seal_is_rejected() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let (header, recs) = split_records(&fs::read(&p).unwrap());
        // Put a data record before the sealed one.
        let mut raw = header;
        raw.extend_from_slice(&recs[1]);
        for r in &recs {
            raw.extend_from_slice(r);
        }
        let t = dir.path().join("noseal.enc");
        fs::write(&t, &raw).unwrap();
        assert!(matches!(key.read_log(&t), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn a_duplicate_seal_is_rejected() {
        let dir = temp_dir();
        let (p, key) = sealed_log(&dir);
        let (header, recs) = split_records(&fs::read(&p).unwrap());
        let mut raw = header;
        for r in [&recs[0], &recs[0], &recs[1], &recs[2], &recs[3], &recs[4]] {
            raw.extend_from_slice(r);
        }
        let t = dir.path().join("dupseal.enc");
        fs::write(&t, &raw).unwrap();
        assert!(matches!(key.read_log(&t), Err(CoreError::Decryption(_))));
    }

    #[test]
    fn v1_salvage_keeps_the_authenticated_prefix() {
        let dir = temp_dir();
        let p = dir.path().join("legacy.enc");
        let key = test_key();
        let cipher = Aes256Gcm::new_from_slice(&key.0).unwrap();
        let mut file = fs::File::create(&p).unwrap();
        file.write_all(MAGIC).unwrap();
        for line in [b"first\n".as_slice(), b"second\n".as_slice()] {
            let mut nonce = [0u8; 12];
            fill(&mut nonce).unwrap();
            let ct = cipher
                .encrypt(&generic_array::GenericArray::from_slice(&nonce).to_owned(), line)
                .unwrap();
            file.write_all(&((12 + ct.len()) as u32).to_le_bytes()).unwrap();
            file.write_all(&nonce).unwrap();
            file.write_all(&ct).unwrap();
        }
        drop(file);
        // Cut inside the second record.
        let full = fs::read(&p).unwrap();
        fs::write(&p, &full[..full.len() - 3]).unwrap();
        let log = key.recover_log(&p).expect("salvage");
        assert_eq!(log.plaintext, b"first\n", "only the verified prefix is kept");
        assert!(log.stopped.is_some(), "the discarded tail is reported");
        assert!(key.read_log(&p).is_err(), "v1 is not a v2 log");
    }

    #[test]
    fn enc_writer_finish_is_idempotent() {
        let dir = temp_dir();
        let p = dir.path().join("w.enc");
        let key = test_key();
        let mut w = EncWriter::new(&p, &key, FileKind::Events).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
        w.finish().unwrap(); // the drop-time seal must not add a second one
        let log = key.read_log(&p).unwrap();
        assert!(log.complete);
        assert_eq!(log.plaintext, b"x");
    }
}
