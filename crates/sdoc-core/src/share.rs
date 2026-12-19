//! Safe Share preparation (roadmap SDOC-060-003).
//!
//! A guided, fail-closed path from "I have a recording" to "I can share a
//! verified safe copy": the session is inspected, a *staged copy* is made
//! in a user-chosen directory, the chosen redaction policy is applied to
//! the copy (never the original), the staged copy is re-inspected, and
//! only a clean result may be exported. The original session is never
//! modified, and nothing here creates an archive (archive extraction is a
//! hazard class this workflow deliberately avoids).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::err::{CoreError, Result};
use crate::inspect::{InspectReport, inspect_session};
use crate::redact::{self, CompiledRule};
use crate::session::{Session, create_dir_private, now_unix_ms};

/// The on-disk shape of a prepared share bundle.
///
/// ```text
/// <out_dir>/screendoc-share-<id>/
///   session/              the staged, redacted copy (owner-only)
///   exports/              exporter output (written by the CLI)
///   share-manifest.json   what was included and which checks ran
/// ```
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShareBundle {
    /// The session id being shared.
    pub session: String,
    /// Whether the session is encrypted at rest (the copy stays encrypted;
    /// the key file is never included in the bundle).
    pub encrypted: bool,
    /// The bundle directory.
    pub bundle_dir: PathBuf,
    /// The staged session directory.
    pub staged: PathBuf,
    /// Session artifacts copied into the bundle, by file name.
    pub included: Vec<String>,
    /// sha256 of each *source* artifact, taken before staging: proof that
    /// the original was not modified.
    pub source_digests: BTreeMap<String, String>,
    /// Findings in the source session under the chosen policy.
    pub pre_findings: usize,
    /// Findings left in the staged copy after redaction.
    pub post_findings: usize,
    /// Whether the post-redaction inspection covered every artifact.
    pub post_complete: bool,
    /// Total redactions applied to the staged copy.
    pub redactions: usize,
    /// The rule names that were applied (never the patterns themselves:
    /// they may reference secret shapes).
    pub rules: Vec<String>,
}

impl ShareBundle {
    /// Export may proceed only with this: the staged copy passed a
    /// complete inspection with no findings.
    pub fn exportable(&self) -> bool {
        self.post_complete && self.post_findings == 0
    }

    /// The share manifest: what was included, which checks ran, and the
    /// standing caveat about undetected secrets.
    pub fn manifest(&self, exports: &[String]) -> serde_json::Value {
        serde_json::json!({
            "schema": "screendoc-share-manifest-v1",
            "created_unix_ms": now_unix_ms(),
            "session": self.session,
            "encrypted": self.encrypted,
            "included": self.included,
            "excluded": [
                "the encryption key (never included)",
                "frames/ (derived images; redaction deletes them)",
                "recovery backups and redaction journals",
                "lock files and scratch files"
            ],
            "source_digests": self.source_digests,
            "rules": self.rules,
            "redactions": self.redactions,
            "pre_findings": self.pre_findings,
            "post_findings": self.post_findings,
            "post_inspection_complete": self.post_complete,
            "exports": exports,
            "warnings": [
                "terminal output may contain secrets no rule detects; review the exports before sharing",
                "the original session was not modified; verify with source_digests"
            ]
        })
    }
}

/// The canonical session artifacts a share bundle carries. `(name,
/// required)`: a missing required artifact fails the preparation, a
/// missing optional one is skipped.
fn share_artifacts() -> &'static [(&'static str, bool)] {
    &[
        ("meta.json", true),
        ("events.jsonl", true),
        ("markers.jsonl", false),
        ("raw.cast", true),
        ("raw.bin", false),
        ("hook.rc", false),
        ("hook.cmd", false),
        (crate::encryption::ENCRYPTED_SIDECAR, false),
    ]
}

/// Prepare a shareable, redacted copy of `id` under `out_dir`.
///
/// Fails closed throughout: an unreadable artifact, a symlinked artifact,
/// or a post-redaction finding blocks the result. The original session is
/// never written; only the staged copy is redacted (irreversibly - the
/// caller must have confirmed that, see [`ShareBundle::exportable`]).
pub fn prepare_share(id: &str, out_dir: &Path, rules: &[CompiledRule]) -> Result<ShareBundle> {
    let src = Session::open(id)?;

    // 1) Inspect the source first: the user sees the findings with
    //    file/field/line context before anything is staged.
    let pre: InspectReport = inspect_session(&src, rules)?;
    if !pre.is_complete() {
        return Err(CoreError::Other(format!(
            "session {id}: the inspection is incomplete (an artifact could not be \
             inspected); share is blocked until it can be read"
        )));
    }

    // 2) Stage a separate copy. Refuse to clobber an existing bundle.
    let bundle = out_dir.join(format!("screendoc-share-{id}"));
    if bundle.exists() {
        return Err(CoreError::Other(format!(
            "share bundle {} already exists; remove it first",
            bundle.display()
        )));
    }
    create_dir_private(out_dir)?;
    create_dir_private(&bundle)?;
    let staged = bundle.join("session");
    create_dir_private(&staged)?;

    // 3) Copy the canonical artifacts (regular files only; a symlinked
    //    artifact is a planted path and fails closed), digesting the
    //    source before the copy.
    let mut included = Vec::new();
    let mut digests = BTreeMap::new();
    for (name, required) in share_artifacts() {
        let from = src.dir().join(name);
        match fs::symlink_metadata(&from) {
            Ok(m) if !m.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(CoreError::Other(format!(
                    "session {id}: artifact {name} is a symlink; refusing to copy it"
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if *required {
                    return Err(CoreError::Other(format!(
                        "session {id}: required artifact {name} is missing"
                    )));
                }
                continue;
            }
            Err(e) => {
                return Err(CoreError::Other(format!("session {id}: cannot read {name}: {e}")));
            }
        }
        let bytes = fs::read(&from)?;
        let mut h = Sha256::new();
        h.update(&bytes);
        digests.insert((*name).to_string(), format!("{:x}", h.finalize()));
        let to = staged.join(name);
        if *name == "meta.json" {
            write_sanitized_meta(&to, &bytes)?;
        } else {
            fs::write(&to, &bytes)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&to, fs::Permissions::from_mode(0o600));
        }
        included.push((*name).to_string());
    }

    // 4) Open the staged copy and apply the policy to it (never the
    //    original). Redaction is a transaction: it journals in the staged
    //    directory only.
    let staged_s = Session::open_dir(&staged)?;
    let summary = if rules.is_empty() {
        redact::RedactSummary::default()
    } else {
        redact::redact_session_rules(&staged_s, rules)?
    };

    // 5) Re-inspect the staged bytes. Export is allowed only when this is
    //    complete and clean.
    let post = inspect_session(&staged_s, rules)?;

    Ok(ShareBundle {
        session: id.to_string(),
        encrypted: src.is_encrypted(),
        bundle_dir: bundle,
        staged,
        included,
        source_digests: digests,
        pre_findings: pre.findings.len(),
        post_findings: post.findings.len(),
        post_complete: post.is_complete(),
        redactions: summary.total(),
        rules: rules.iter().map(|r| r.name.clone()).collect(),
    })
}

/// The staged `meta.json` keeps only what a share needs: identity, timing
/// and format. Local context (shell, cwd, pane target, title, group, Git
/// details) is private metadata and is not shared.
fn write_sanitized_meta(to: &Path, src_bytes: &[u8]) -> Result<()> {
    let mut meta: crate::event::Meta = serde_json::from_slice(src_bytes)?;
    meta.shell = None;
    meta.cwd = None;
    meta.pane_target = None;
    meta.title = None;
    meta.group = None;
    meta.git = None;
    let text = serde_json::to_string_pretty(&meta)?;
    crate::session::write_private_file(to, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Meta, Mode};
    use crate::session::{new_session_id, now_unix_ms};

    /// A session whose content files (cast, events, markers, metadata)
    /// carry a token when `secret`, mirroring the redaction fixtures.
    fn fixture_session(secret: bool) -> Session {
        use crate::markers::{Marker, MarkerRecord};
        let token = if secret { "TOKEN1234567" } else { "plain text" };
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: Some("bash".into()),
            cwd: Some("/root/private/path".into()),
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: None,
            title: Some("local only".into()),
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&m).unwrap();
        s.append_marker_record(&MarkerRecord {
            ts_unix_ms: 1,
            marker: Marker::Chapter { title: format!("chapter {token}") },
        })
        .unwrap();
        s.append_event(&Event::Command {
            at_ms: 1,
            seq: 1,
            exit_code: 0,
            command: format!("echo {token}"),
        })
        .unwrap();
        s.append_event(&Event::Bookmark { at_ms: 3, title: format!("bookmark {token}") }).unwrap();
        s.write_cast_text(&format!("[0.0, \"o\", \"out {token}\"]\n")).unwrap();
        s
    }

    #[test]
    fn share_redacts_until_clean() -> Result<()> {
        let s = fixture_session(true);
        let out = crate::session::data_root().join(".share-test");
        let rules = vec![CompiledRule {
            name: "tok".into(),
            re: regex::Regex::new("TOKEN1234567").unwrap(),
            replacement: "***".into(),
        }];
        let b = prepare_share(s.id(), &out, &rules).unwrap();
        assert!(b.pre_findings >= 1, "the source finding must be reported");
        assert_eq!(b.post_findings, 0, "redaction must clear the finding");
        assert!(b.exportable());
        // The original was not modified: its digest is recorded, and the
        // source event file still carries the token.
        let src_events = fs::read(s.events_path()).unwrap();
        assert!(
            String::from_utf8_lossy(&src_events).contains("TOKEN1234567"),
            "the original session must keep its content"
        );
        assert!(b.source_digests.contains_key("events.jsonl"));
        fs::remove_dir_all(&out).ok();
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_of_clean_session_passes_directly() -> Result<()> {
        let s = fixture_session(false);
        let out = crate::session::data_root().join(".share-test-clean");
        let b = prepare_share(s.id(), &out, &crate::redact::secret_rules()).unwrap();
        assert_eq!(b.pre_findings, 0);
        assert!(b.exportable());
        fs::remove_dir_all(&out).ok();
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_refuses_an_existing_bundle() -> Result<()> {
        let s = fixture_session(false);
        let out = crate::session::data_root().join(".share-test-twice");
        prepare_share(s.id(), &out, &[]).unwrap();
        assert!(prepare_share(s.id(), &out, &[]).is_err());
        fs::remove_dir_all(&out).ok();
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn manifest_records_what_was_shared() -> Result<()> {
        let s = fixture_session(false);
        let out = crate::session::data_root().join(".share-test-manifest");
        let b = prepare_share(s.id(), &out, &[])?;
        let m = b.manifest(&["session.cast".to_string()]);
        assert_eq!(m["schema"], "screendoc-share-manifest-v1");
        assert_eq!(m["session"], s.id());
        assert!(m["included"].as_array().is_some_and(|a| !a.is_empty()));
        let excluded = m["excluded"].to_string();
        assert!(excluded.contains("encryption key"), "the key is never shared: {excluded}");
        assert!(m["source_digests"]["meta.json"].is_string());
        assert!(m["source_digests"]["events.jsonl"].is_string());
        assert_eq!(m["exports"][0], "session.cast");
        assert_eq!(
            m["warnings"].as_array().map(Vec::len),
            Some(2),
            "the manifest warns about undetected secrets and the untouched original"
        );
        assert_eq!(m["post_inspection_complete"], true);
        fs::remove_dir_all(&out).ok();
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_refuses_a_missing_required_artifact() -> Result<()> {
        let s = fixture_session(false);
        fs::remove_file(s.cast_path())?;
        let out = crate::session::data_root().join(".share-test-missing");
        let err = prepare_share(s.id(), &out, &[]).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("required artifact") || msg.contains("incomplete") || msg.contains("cast"),
            "{msg}"
        );
        assert!(!out.exists(), "nothing is staged when the source is incomplete");
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_meta_is_sanitized() -> Result<()> {
        let s = fixture_session(false);
        let out = crate::session::data_root().join(".share-test-meta");
        let b = prepare_share(s.id(), &out, &[])?;
        let meta: Meta = serde_json::from_slice(&fs::read(b.staged.join("meta.json"))?)?;
        assert_eq!(meta.id, s.id());
        assert!(meta.cwd.is_none(), "cwd must not be shared");
        assert!(meta.shell.is_none());
        assert!(meta.title.is_none(), "title must not be shared");
        assert!(meta.git.is_none(), "git context must not be shared");
        assert_eq!(meta.mode, Mode::Wrapper, "format fields are kept");
        fs::remove_dir_all(&out).ok();
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_refuses_a_symlinked_artifact() -> Result<()> {
        let s = fixture_session(false);
        let out = crate::session::data_root().join(".share-test-symlink");
        let target = s.dir().join("events-target.jsonl");
        fs::write(&target, b"x\n")?;
        let real = s.events_path();
        let content = fs::read(&real)?;
        fs::remove_file(&real)?;
        fn symlink_file(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target, link)
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(target, link)
            }
        }
        if symlink_file(&target, &real).is_err() {
            // Windows without the symlink privilege: nothing to check here.
            fs::write(&real, content)?;
            let _ = fs::remove_file(&target);
            s.remove().ok();
            return Ok(());
        }
        let err = prepare_share(s.id(), &out, &[]).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        fs::remove_dir_all(&out).ok();
        let _ = fs::remove_file(&real);
        fs::write(&real, content)?;
        let _ = fs::remove_file(&target);
        s.remove().ok();
        Ok(())
    }

    /// An unreadable artifact is never treated as clean: the share is
    /// blocked rather than exported with an uninspected hole.
    #[test]
    fn share_blocks_an_unreadable_artifact() -> Result<()> {
        let s = fixture_session(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The cast file exists (write_cast_text created it); make it
            // unreadable so the inspection cannot cover it.
            fs::set_permissions(s.cast_path(), fs::Permissions::from_mode(0o0))?;
        }
        // Windows has no chmod: deny sharing on an open handle instead, so
        // every other open (the inspection's) fails while it is held.
        #[cfg(windows)]
        let _deny = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new().read(true).share_mode(0).open(s.cast_path())?
        };
        let out = crate::session::data_root().join(".share-test-unreadable");
        let err = prepare_share(s.id(), &out, &[]).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("incomplete") || msg.contains("cast") || msg.contains("denied"),
            "{msg}"
        );
        fs::remove_dir_all(&out).ok();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(s.cast_path(), fs::Permissions::from_mode(0o600)).ok();
        }
        s.remove().ok();
        Ok(())
    }
}
