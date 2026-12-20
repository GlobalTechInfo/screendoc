//! Restrictive Windows ACLs for screendoc's session store and key file.
//!
//! This is the only crate that contains `unsafe` code: Windows DACLs have no
//! safe API in `std`, and the workspace forbids unsafe everywhere else. Each
//! unsafe block is small, documented with a `SAFETY:` comment, and wraps one
//! FFI call.
//!
//! [`restrict`] sets a *protected* DACL (no inherited entries) that grants
//! full access to the current user only; directories get inheritable
//! entries so children created inside them stay restricted. [`verify`]
//! reads the DACL back and rejects anything that grants access to another
//! SID (or has no DACL at all).
//!
//! Limitations (documented in the user guide): administrators and SYSTEM can
//! always take ownership on Windows, so an ACL is weaker than a Unix 0600
//! file against a privileged attacker; it protects against other users and
//! inherited permissive ACLs.
//!
//! On non-Windows platforms the functions are no-ops ([`SUPPORTED`] is
//! `false`); screendoc uses Unix permission bits there.

/// Whether ACL enforcement is available on this platform.
pub const SUPPORTED: bool = cfg!(windows);

/// Whether a process with `pid` is currently alive (best effort).
///
/// A pid can be reused by another process, so callers treat `true` as
/// "may be alive" and fail closed. On unsupported platforms, and for the
/// special pid 0, this returns `true` (unknown means assume alive).
pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    proc_impl::process_alive(pid)
}

/// Rename `from` to `to` without ever replacing an existing destination
/// (a plain rename silently replaces files, and a directory on Windows).
pub fn rename_noreplace(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    rename_imp::rename_noreplace(from, to)
}

#[cfg(target_os = "linux")]
mod rename_imp {
    use std::path::Path;

    pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| {
            std::ffi::CString::new(p.as_os_str().as_bytes())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
        };
        let (a, b) = (c(from)?, c(to)?);
        // The syscall directly: musl's static lib does not export the
        // renameat2 wrapper symbol (the syscall number is universal).
        // SAFETY: both paths are valid NUL-terminated strings for the call.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        // An old kernel, or a filesystem without RENAME_NOREPLACE: fall
        // back to check-then-rename. No atomic no-replace exists for a
        // directory without the syscall, so the check is as strict as it
        // can be - any entry counts, including a dangling symlink
        // (`exists()` would miss it and the rename would replace it) -
        // and the small race is documented in Session::rename.
        if matches!(
            e.raw_os_error(),
            Some(libc::ENOSYS) | Some(libc::EINVAL) | Some(libc::EOPNOTSUPP)
        ) {
            match std::fs::symlink_metadata(to) {
                Ok(_) => {
                    return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
                }
                Err(me) if me.kind() == std::io::ErrorKind::NotFound => {}
                Err(me) => return Err(me),
            }
            return std::fs::rename(from, to);
        }
        Err(e)
    }
}

#[cfg(target_os = "macos")]
mod rename_imp {
    use std::path::Path;

    pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| {
            std::ffi::CString::new(p.as_os_str().as_bytes())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
        };
        let (a, b) = (c(from)?, c(to)?);
        // SAFETY: both paths are valid NUL-terminated strings for the call.
        let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
        if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
mod rename_imp {
    use std::path::Path;

    /// No atomic no-replace primitive: check, then rename (best effort).
    pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
        if to.exists() {
            return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
        }
        std::fs::rename(from, to)
    }
}

#[cfg(windows)]
mod rename_imp {
    use std::path::Path;

    pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let wide = |p: &Path| -> Vec<u16> {
            p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
        };
        let (a, b) = (wide(from), wide(to));
        // SAFETY: both strings are NUL-terminated; no replace flag is set,
        // so an existing destination makes the call fail.
        let ok = unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0) };
        if ok != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
}

#[cfg(unix)]
mod proc_impl {
    pub fn process_alive(pid: u32) -> bool {
        // SAFETY: signal 0 performs existence/permission checks only.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        match std::io::Error::last_os_error().raw_os_error() {
            // EPERM: it exists but belongs to another user.
            Some(libc::EPERM) => true,
            // ESRCH: provably gone.
            Some(libc::ESRCH) => false,
            // Anything else proves nothing: fail closed.
            _ => true,
        }
    }
}

#[cfg(windows)]
mod proc_impl {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub fn process_alive(pid: u32) -> bool {
        // SAFETY: a query-only handle for the given pid; closed below.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            // ERROR_INVALID_PARAMETER: no such process (provably gone).
            // Anything else (access denied, ...): it may exist - fail closed.
            const ERROR_INVALID_PARAMETER: i32 = 87;
            return std::io::Error::last_os_error().raw_os_error() != Some(ERROR_INVALID_PARAMETER);
        }
        let mut code = 0u32;
        // SAFETY: `h` is a valid handle and `code` is a live u32.
        let ok = unsafe { GetExitCodeProcess(h, &mut code) };
        // SAFETY: `h` was opened above and is closed exactly once.
        unsafe { CloseHandle(h) };
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
mod proc_impl {
    pub fn process_alive(_pid: u32) -> bool {
        true
    }
}

#[cfg(not(windows))]
mod acl {
    use std::path::Path;

    /// No-op on non-Windows platforms.
    pub fn restrict(_path: &Path, _dir: bool) -> std::io::Result<()> {
        Ok(())
    }

    /// No-op on non-Windows platforms.
    pub fn verify(_path: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
mod acl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS,
        SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid,
        GetAce, GetLengthSid, GetTokenInformation, NO_INHERITANCE, OBJECT_INHERIT_ACE,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// The current user's SID (owned buffer, so it can be used freely).
    struct UserSid(Vec<u8>);

    impl UserSid {
        fn current() -> std::io::Result<Self> {
            let mut token: HANDLE = null_mut();
            // SAFETY: plain FFI on the pseudo handle of this process; `token`
            // is a valid out-pointer and is closed below.
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let result = (|| {
                let mut len = 0u32;
                // SAFETY: first call only asks for the required size.
                unsafe {
                    GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
                }
                if len == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let mut buf = vec![0u8; len as usize];
                // SAFETY: `buf` is `len` bytes and `token` is an open handle.
                let ok = unsafe {
                    GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
                };
                if ok == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // SAFETY: on success the buffer holds a TOKEN_USER whose SID
                // points inside it.
                let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
                // SAFETY: the SID is valid inside `buf`.
                let sid_len = unsafe { GetLengthSid(sid) } as usize;
                let mut out = vec![0u8; sid_len];
                // SAFETY: both buffers are valid for sid_len bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(sid.cast::<u8>(), out.as_mut_ptr(), sid_len);
                }
                Ok(UserSid(out))
            })();
            // SAFETY: `token` was opened above and is closed exactly once.
            unsafe {
                CloseHandle(token);
            }
            result
        }

        fn as_psid(&self) -> PSID {
            self.0.as_ptr().cast_mut().cast()
        }
    }

    /// A well-known SID (e.g. `S-1-5-32-544`) as owned bytes.
    pub(super) fn well_known_sid(s: &str) -> Option<Vec<u8>> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let mut psid: PSID = null_mut();
        // SAFETY: the string is NUL-terminated; on success `psid` is a SID
        // that is copied and freed below.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut psid) };
        if ok == 0 {
            return None;
        }
        // SAFETY: `psid` is a valid SID returned by the API.
        let len = unsafe { GetLengthSid(psid) } as usize;
        let mut out = vec![0u8; len];
        // SAFETY: both buffers are valid for `len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(psid.cast::<u8>(), out.as_mut_ptr(), len);
            LocalFree(psid.cast());
        }
        Some(out)
    }

    /// A NUL-terminated UTF-16 path.
    pub(super) fn wide(path: &Path) -> Vec<u16> {
        OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Grant full access to the current user only, replacing inherited ACLs.
    pub fn restrict(path: &Path, dir: bool) -> std::io::Result<()> {
        let user = UserSid::current()?;
        let wpath = wide(path);
        let inheritance =
            if dir { OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE } else { NO_INHERITANCE };
        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: windows_sys::Win32::Foundation::GENERIC_ALL,
            grfAccessMode: SET_ACCESS,
            grfInheritance: inheritance,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: user.as_psid().cast(),
            },
        };
        let mut acl: *mut ACL = null_mut();
        // SAFETY: `ea` is one initialized entry whose trustee points at the
        // live `user` SID; the returned ACL is owned until LocalFree.
        let rc = unsafe { SetEntriesInAclW(1, &ea, null_mut(), &mut acl) };
        if rc != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        // SAFETY: `wpath` is NUL-terminated, `acl` is the ACL built above and
        // stays alive for the call.
        let rc = unsafe {
            SetNamedSecurityInfoW(
                wpath.as_ptr().cast_mut(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null_mut(),
            )
        };
        // SAFETY: `acl` was allocated by SetEntriesInAclW.
        unsafe {
            LocalFree(acl.cast());
        }
        if rc != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    /// Verify the ACL grants access only to the current user.
    pub fn verify(path: &Path) -> std::io::Result<()> {
        let user = UserSid::current()?;
        let wpath = wide(path);
        let mut owner: PSID = null_mut();
        let mut dacl: *mut ACL = null_mut();
        let mut sd: PSID = null_mut();
        // SAFETY: out-pointers are valid; on success `sd` owns the buffers
        // that `owner`/`dacl` point into and is freed below.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wpath.as_ptr().cast_mut(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        let result = (|| {
            // The owner can always rewrite the DACL, so an ACL is only as
            // strong as the owner check. Administrators and SYSTEM are
            // accepted: they can take ownership regardless (and elevated
            // runners legitimately create files owned by Administrators).
            let owner_is = |sid: &[u8]| {
                // SAFETY: both SIDs are valid; EqualSid does not mutate them.
                let same = unsafe { EqualSid(owner, sid.as_ptr().cast_mut().cast()) };
                same != 0
            };
            let owner_ok = owner_is(&user.0)
                || well_known_sid("S-1-5-32-544").is_some_and(|s| owner_is(&s))
                || well_known_sid("S-1-5-18").is_some_and(|s| owner_is(&s));
            if !owner_ok {
                return Err(std::io::Error::other(
                    "owner is neither the current user nor a system principal",
                ));
            }
            if dacl.is_null() {
                return Err(std::io::Error::other("no DACL: every user has access"));
            }
            // SAFETY: `dacl` is a valid ACL from the security descriptor.
            let count = unsafe { (*dacl).AceCount };
            for i in 0..count {
                let mut ace: *mut std::ffi::c_void = null_mut();
                // SAFETY: `dacl` is valid and `i` is below its ACE count.
                let ok = unsafe { GetAce(dacl, i as u32, &mut ace) };
                if ok == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // SAFETY: the ACE header is valid; only allow ACEs are
                // inspected and their SID is compared, not dereferenced.
                let header = unsafe { &*(ace as *const windows_sys::Win32::Security::ACE_HEADER) };
                // Deny ACEs cannot grant access; any other type (a
                // conditional allow, an object ACE, ...) is not evaluated
                // here, so it must be rejected rather than skipped.
                if header.AceType == ACCESS_DENIED_ACE_TYPE as u8 {
                    continue;
                }
                if header.AceType != ACCESS_ALLOWED_ACE_TYPE as u8 {
                    return Err(std::io::Error::other(
                        "ACL contains an ACE type that cannot be verified",
                    ));
                }
                let ace = ace as *mut ACCESS_ALLOWED_ACE;
                // SAFETY: an ACCESS_ALLOWED_ACE starts with its header and SidStart.
                let sid: PSID = unsafe { (&raw mut (*ace).SidStart).cast() };
                // SAFETY: both SIDs are valid; EqualSid does not mutate them.
                let same = unsafe { EqualSid(sid, user.as_psid()) };
                if same == 0 {
                    return Err(std::io::Error::other(
                        "ACL grants access to a SID other than the current user",
                    ));
                }
            }
            Ok(())
        })();
        // SAFETY: `sd` was allocated by GetNamedSecurityInfoW.
        unsafe {
            LocalFree(sd);
        }
        result
    }
}

pub use acl::{restrict, verify};

/// An exclusive advisory lock on an open file.
///
/// Released on drop, and by the operating system when the process dies - so
/// a crashed holder never leaves a stale lock behind. Advisory: it excludes
/// other screendoc processes, not arbitrary programs.
#[derive(Debug)]
pub struct FileLock {
    file: std::fs::File,
}

impl FileLock {
    /// The locked file (for writing owner/debug information while held).
    pub fn file(&self) -> &std::fs::File {
        &self.file
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        imp::unlock(&self.file);
    }
}

/// Try to take an exclusive advisory lock without blocking.
///
/// `Ok(Some(lock))` on success, `Ok(None)` when another process holds it.
pub fn try_lock(file: &std::fs::File) -> std::io::Result<Option<FileLock>> {
    if imp::try_lock(file)? { Ok(Some(FileLock { file: file.try_clone()? })) } else { Ok(None) }
}

#[cfg(not(windows))]
mod lock_impl {
    use std::os::fd::AsRawFd;

    /// Try an exclusive `flock` without blocking.
    pub fn try_lock(file: &std::fs::File) -> std::io::Result<bool> {
        // SAFETY: `file` is open for the duration of the call; flock only
        // takes its descriptor.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            return Ok(false);
        }
        Err(err)
    }

    /// Release the lock (also done by the OS on close/exit).
    pub fn unlock(file: &std::fs::File) {
        // SAFETY: `file` is open for the duration of the call.
        unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(windows)]
mod lock_impl {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    /// Try an exclusive `LockFileEx` without blocking.
    pub fn try_lock(file: &std::fs::File) -> std::io::Result<bool> {
        let mut ov = OVERLAPPED::default();
        // SAFETY: the handle is a valid open file handle; `ov` outlives the
        // call and the lock covers the whole file.
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle() as _,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        // ERROR_LOCK_VIOLATION: another holder.
        if err.raw_os_error() == Some(33) {
            return Ok(false);
        }
        Err(err)
    }

    /// Release the lock (also done by the OS on close/exit).
    pub fn unlock(file: &std::fs::File) {
        let mut ov = OVERLAPPED::default();
        // SAFETY: the handle is valid; unlocking the same full range.
        unsafe {
            UnlockFileEx(file.as_raw_handle() as _, 0, u32::MAX, u32::MAX, &mut ov);
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod lock_impl {
    /// No advisory lock on this platform (best effort).
    pub fn try_lock(_file: &std::fs::File) -> std::io::Result<bool> {
        Ok(true)
    }
    /// Nothing to release.
    pub fn unlock(_file: &std::fs::File) {}
}

use lock_impl as imp;

#[cfg(all(test, windows))]
mod tests {
    use super::acl::{well_known_sid, wide};
    use super::{restrict, verify};
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE,
        SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
        TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, NO_INHERITANCE, PSID};

    fn temp() -> std::path::PathBuf {
        // The counter keeps parallel tests apart: the wall clock alone can
        // repeat (its resolution on Windows is coarse).
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "sdoc-winacl-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// Merge an allow ACE for `sid` into the file's DACL (native, no external
    /// tool), so the rejection test is deterministic on every runner.
    fn grant(path: &std::path::Path, sid: &str) {
        let sid = well_known_sid(sid).expect("well-known SID");
        let wpath = wide(path);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSID = std::ptr::null_mut();
        // SAFETY: valid out-pointers; the descriptor is freed below.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wpath.as_ptr().cast_mut(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(rc, ERROR_SUCCESS, "read DACL");
        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: windows_sys::Win32::Foundation::GENERIC_READ,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: sid.as_ptr().cast_mut().cast(),
            },
        };
        let mut new_acl: *mut ACL = std::ptr::null_mut();
        // SAFETY: one initialized entry whose trustee points at `sid`.
        let rc = unsafe { SetEntriesInAclW(1, &ea, dacl, &mut new_acl) };
        assert_eq!(rc, ERROR_SUCCESS, "merge ACE");
        // SAFETY: NUL-terminated path and a valid ACL.
        let rc = unsafe {
            SetNamedSecurityInfoW(
                wpath.as_ptr().cast_mut(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                new_acl,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, ERROR_SUCCESS, "write DACL");
        // SAFETY: both were allocated by the APIs above.
        unsafe {
            LocalFree(new_acl.cast());
            LocalFree(sd);
        }
    }

    /// Replace the DACL with none at all (grants everyone full access).
    fn remove_dacl(path: &std::path::Path) {
        let wpath = wide(path);
        // SAFETY: NUL-terminated path; a null ACL is the documented "no
        // protection" value.
        let rc = unsafe {
            SetNamedSecurityInfoW(
                wpath.as_ptr().cast_mut(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, ERROR_SUCCESS, "remove DACL");
    }

    #[test]
    fn rename_noreplace_refuses_an_existing_destination() {
        let dir = temp();
        let from = dir.join("from");
        let to = dir.join("to");
        std::fs::write(&from, b"new").unwrap();
        std::fs::write(&to, b"keep").unwrap();
        assert!(super::rename_noreplace(&from, &to).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"keep", "the destination is untouched");
        assert_eq!(std::fs::read(&from).unwrap(), b"new", "the source is untouched");
        // A free destination succeeds.
        std::fs::remove_file(&to).unwrap();
        super::rename_noreplace(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_restricted_file_verifies() {
        let dir = temp();
        restrict(&dir, true).expect("restrict dir");
        let f = dir.join("key");
        std::fs::write(&f, b"x").unwrap();
        restrict(&f, false).expect("restrict file");
        // Assert the actual ACL state, not just the return value.
        verify(&f).expect("the ACL grants only the current user");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_extra_allowed_sid_is_rejected_then_restricted_again() {
        let dir = temp();
        let f = dir.join("key");
        std::fs::write(&f, b"x").unwrap();
        restrict(&f, false).expect("restrict");
        verify(&f).expect("restricted");
        grant(&f, "S-1-1-0"); // Everyone
        assert!(verify(&f).is_err(), "an extra allowed SID must be rejected");
        restrict(&f, false).expect("restrict again");
        verify(&f).expect("restrict restores the expected ACL");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_null_dacl_is_rejected() {
        let dir = temp();
        let f = dir.join("key");
        std::fs::write(&f, b"x").unwrap();
        restrict(&f, false).expect("restrict");
        remove_dacl(&f);
        assert!(verify(&f).is_err(), "no DACL means everyone has access");
        restrict(&f, false).expect("restrict again");
        verify(&f).expect("restored");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
