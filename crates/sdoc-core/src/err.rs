use thiserror::Error;

/// Errors that can occur in screendoc core.
#[derive(Debug, Error)]
pub enum CoreError {
    /// An underlying I/O error.
    #[error("i/o error: {0}")]
    Io(#[source] std::io::Error),

    /// A JSON serialization or deserialization error.
    #[error("json error: {0}")]
    Json(#[source] serde_json::Error),

    /// The requested session does not exist.
    #[error("session not found: {0}")]
    SessionNotFound(String),

    /// A session id that is not one path component (empty, `.`, `..`, a
    /// separator, a NUL): refused before it can reach a path.
    #[error("invalid session id: {0}")]
    InvalidId(String),

    /// No session is currently active.
    #[error("no active session; start one with `screendoc on` or `screendoc record`")]
    NoActiveSession,

    /// An inline marker failed to parse.
    #[error("malformed marker: {0}")]
    BadMarker(String),

    /// An encrypted session failed to decrypt (wrong key or corrupt data).
    #[error("decryption failed: {0}")]
    Decryption(String),

    /// A message-only error.
    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

/// Convenience result type for screendoc core operations.
pub type Result<T> = std::result::Result<T, CoreError>;

/// Whether an error (or anything in its source chain) is a
/// "no space left on device" condition.
///
/// Used by the recorders to stop safely and keep recoverable data
/// instead of aborting mid-write.
pub fn is_storage_full(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = Some(error);
    while let Some(e) = cur {
        if let Some(io) = e.downcast_ref::<std::io::Error>()
            && io.kind() == std::io::ErrorKind::StorageFull
        {
            return true;
        }
        cur = e.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_full_is_detected_through_the_source_chain() {
        let io = std::io::Error::new(std::io::ErrorKind::StorageFull, "no space");
        assert!(is_storage_full(&io));
        assert!(is_storage_full(&CoreError::Io(io)));
        assert!(!is_storage_full(&CoreError::Other("unrelated".into())));
    }

    /// A real ENOSPC: writing to `/dev/full` always fails that way
    /// (skipped where the device does not exist).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_full_disk_maps_to_storage_full() {
        use std::io::Write as _;
        let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
            eprintln!("SKIP: /dev/full is not available");
            return;
        };
        let e = f.write_all(b"x").unwrap_err();
        assert!(is_storage_full(&e), "expected ENOSPC to map to StorageFull, got {e:?}");
    }
}
