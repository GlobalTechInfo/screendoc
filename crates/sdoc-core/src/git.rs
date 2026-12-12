//! Optional local Git context for recordings.
//!
//! Captured at record time, best effort and strictly local: a few
//! read-only `git` invocations in the recorded directory. Nothing is sent
//! anywhere, and the stored repository identity is the directory *name*,
//! never the full path (metadata is plaintext even for encrypted
//! sessions).
//!
//! Opt out with `SCREENDOC_NO_GIT=1` in the environment.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Local Git context captured at record time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitContext {
    /// Repository directory name (sanitized; not the full path).
    pub repo: String,
    /// Current branch (`HEAD` when detached).
    pub branch: String,
    /// Full commit hash.
    pub commit: String,
    /// Whether the working tree had uncommitted changes.
    pub dirty: bool,
}

impl GitContext {
    /// The abbreviated commit for display.
    pub fn short_commit(&self) -> String {
        self.commit.chars().take(7).collect()
    }

    /// A one-line summary, e.g. `repo@main abc1234 (dirty)`.
    pub fn summary(&self) -> String {
        format!(
            "{}@{} {}{}",
            self.repo,
            self.branch,
            self.short_commit(),
            if self.dirty { " (dirty)" } else { "" }
        )
    }
}

/// Capture Git context for `dir`.
///
/// Returns `None` when git is unavailable, the directory is not inside a
/// repository, or `SCREENDOC_NO_GIT` is set (to anything but `0`/empty).
pub fn capture(dir: Option<&Path>) -> Option<GitContext> {
    if std::env::var_os("SCREENDOC_NO_GIT").is_some_and(|v| !v.is_empty() && v != "0") {
        return None;
    }
    let dir = dir.unwrap_or_else(|| Path::new("."));
    let top = git(dir, &["rev-parse", "--show-toplevel"])?;
    let repo = Path::new(&top).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(top);
    let branch = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|| "HEAD".into());
    let commit = git(dir, &["rev-parse", "HEAD"])?;
    // core.fsmonitor is a repository-configured command that `git status`
    // would execute: never run repository code while recording.
    let dirty = !git(dir, &["-c", "core.fsmonitor=false", "status", "--porcelain"])
        .unwrap_or_default()
        .is_empty();
    Some(GitContext { repo, branch, commit, dirty })
}

/// Run one read-only git command in `dir`; `None` on any failure.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Inherited location variables (e.g. inside a Git hook) would make
        // git ignore -C and report the caller's repository instead.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_PREFIX")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_ok(dir: &Path, args: &[&str]) {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
    }

    #[test]
    fn captures_repo_branch_commit_and_dirty_state() {
        if std::process::Command::new("git").arg("--version").output().is_err() {
            eprintln!("SKIP: git not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        git_ok(p, &["init", "-q", "-b", "main"]);
        std::fs::write(p.join("a.txt"), "a").unwrap();
        git_ok(p, &["add", "a.txt"]);
        git_ok(p, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "one"]);
        let ctx = capture(Some(p)).expect("git context");
        assert_eq!(ctx.branch, "main");
        assert_eq!(ctx.commit.len(), 40);
        assert_eq!(ctx.short_commit().len(), 7);
        assert!(!ctx.dirty);
        assert_eq!(ctx.repo, p.file_name().unwrap().to_string_lossy());

        std::fs::write(p.join("b.txt"), "b").unwrap();
        let dirty = capture(Some(p)).expect("git context");
        assert!(dirty.dirty, "an untracked file makes the tree dirty");
        assert!(dirty.summary().contains("(dirty)"));
    }

    #[test]
    fn no_repository_means_no_context() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(capture(Some(dir.path())), None);
    }

    #[test]
    fn detatched_and_empty_repos_do_not_panic() {
        if std::process::Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        git_ok(dir.path(), &["init", "-q"]);
        // No commit yet: HEAD does not resolve, so there is no context.
        assert_eq!(capture(Some(dir.path())), None);
    }
}
