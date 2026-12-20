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
                "the encryption marker: an encrypted source is staged decrypted",
                "frames/ (derived images; redaction deletes them)",
                "tags.json (user labels; they can disclose project or incident context)",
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

    // 2) Stage a separate copy. The bundle is reserved *exclusively* so
    //    two concurrent preparations cannot share (and overwrite) one.
    let bundle = out_dir.join(format!("screendoc-share-{id}"));
    create_dir_private(out_dir)?;
    match fs::create_dir(&bundle) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(CoreError::Other(format!(
                "share bundle {} already exists; remove it first",
                bundle.display()
            )));
        }
        Err(e) => return Err(e.into()),
    }
    restrict_private(&bundle)?;
    let staged = bundle.join("session");
    create_dir_private(&staged)?;
    restrict_private(&staged)?;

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
        // An encrypted session is staged *decrypted* (through the session
        // API): the shared copy must be readable by its recipient, and the
        // key itself is never included.
        let bytes = if src.is_encrypted() {
            match *name {
                "meta.json" => serde_json::to_vec_pretty(&src.read_meta()?)?,
                "events.jsonl" => src.read_events_text()?.into_bytes(),
                "markers.jsonl" => src.read_markers_text()?.into_bytes(),
                "raw.cast" => src.read_cast_text()?.into_bytes(),
                // hook.rc/hook.cmd are scripts, never encrypted.
                _ => fs::read(&from)?,
            }
        } else {
            fs::read(&from)?
        };
        let mut h = Sha256::new();
        h.update(&bytes);
        digests.insert((*name).to_string(), format!("{:x}", h.finalize()));
        let to = staged.join(name);
        if *name == "meta.json" {
            write_sanitized_meta(&to, &bytes)?;
        } else {
            // Owner-only on every platform (write_private_file also
            // refuses to write through a planted symlink).
            crate::session::write_private_file(&to, &bytes)?;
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

/// Tighten a freshly created directory to the current user only: 0700 on
/// Unix (the umask may be permissive), an owner-only ACL on Windows (it
/// would otherwise inherit the parent's DACL).
fn restrict_private(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    sdoc_winacl::restrict(dir, true)?;
    Ok(())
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
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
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
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_of_clean_session_passes_directly() -> Result<()> {
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        let b = prepare_share(s.id(), &out, &crate::redact::secret_rules()).unwrap();
        assert_eq!(b.pre_findings, 0);
        assert!(b.exportable());
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_refuses_an_existing_bundle() -> Result<()> {
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        prepare_share(s.id(), &out, &[]).unwrap();
        assert!(prepare_share(s.id(), &out, &[]).is_err());
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn manifest_records_what_was_shared() -> Result<()> {
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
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
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn share_refuses_a_missing_required_artifact() -> Result<()> {
        let s = fixture_session(false);
        fs::remove_file(s.cast_path())?;
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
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
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        let b = prepare_share(s.id(), &out, &[])?;
        let meta: Meta = serde_json::from_slice(&fs::read(b.staged.join("meta.json"))?)?;
        assert_eq!(meta.id, s.id());
        assert!(meta.cwd.is_none(), "cwd must not be shared");
        assert!(meta.shell.is_none());
        assert!(meta.title.is_none(), "title must not be shared");
        assert!(meta.git.is_none(), "git context must not be shared");
        assert_eq!(meta.mode, Mode::Wrapper, "format fields are kept");
        s.remove().ok();
        Ok(())
    }

    /// The staged inventory is exactly what the bundle says it included.
    #[test]
    fn manifest_inventory_matches_the_staged_files() -> Result<()> {
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let b = prepare_share(s.id(), &tmp.path().join("share"), &[])?;
        let mut on_disk: Vec<String> = fs::read_dir(&b.staged)?
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            // Lock state is not session data (the manifest lists it as excluded).
            .filter(|n| n != ".session.lock")
            .collect();
        on_disk.sort();
        let mut claimed = b.included.clone();
        claimed.sort();
        assert_eq!(on_disk, claimed, "the manifest inventory must match the staged set");
        let m = b.manifest(&[]);
        assert_eq!(m["included"].as_array().map(Vec::len), Some(b.included.len()));
        s.remove().ok();
        Ok(())
    }

    /// A failed share leaves the source byte-for-byte unchanged.
    #[test]
    fn a_failed_share_never_touches_the_source() -> Result<()> {
        let s = fixture_session(false);
        let before = (fs::read(s.events_path())?, fs::read(s.cast_path())?);
        let tmp = tempfile::TempDir::new()?;
        // A pre-existing bundle blocks the share.
        let out = tmp.path().join("share");
        fs::create_dir_all(out.join(format!("screendoc-share-{}", s.id())))?;
        assert!(prepare_share(s.id(), &out, &[]).is_err());
        let after = (fs::read(s.events_path())?, fs::read(s.cast_path())?);
        assert_eq!(before, after, "a failed share must not modify the source");
        s.remove().ok();
        Ok(())
    }

    /// The bundle of a dead preparation is refused, never reused or
    /// overwritten: a human decides (no misleading success manifest).
    #[test]
    fn an_interrupted_bundle_is_refused_not_reused() -> Result<()> {
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        let bundle = out.join(format!("screendoc-share-{}", s.id()));
        fs::create_dir_all(bundle.join("session"))?;
        let half = bundle.join("session").join("half-copied-cast");
        fs::write(&half, b"partial")?;
        let err = prepare_share(s.id(), &out, &[]).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert_eq!(fs::read(&half)?, b"partial", "interrupted data is left for a human");
        assert!(!bundle.join("share-manifest.json").exists(), "no success manifest");
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn malformed_metadata_blocks_the_share() -> Result<()> {
        let s = fixture_session(false);
        fs::write(s.dir().join("meta.json"), b"{not json")?;
        let tmp = tempfile::TempDir::new()?;
        assert!(prepare_share(s.id(), &tmp.path().join("share"), &[]).is_err());
        s.remove().ok();
        Ok(())
    }

    #[test]
    fn a_truncated_cast_blocks_the_share() -> Result<()> {
        let s = fixture_session(false);
        let text = fs::read_to_string(s.cast_path())?;
        fs::write(s.cast_path(), &text[..text.len().saturating_sub(3)])?;
        let tmp = tempfile::TempDir::new()?;
        let r = prepare_share(s.id(), &tmp.path().join("share"), &[]);
        match &r {
            Err(_) => {}
            Ok(b) => assert!(!b.exportable(), "a truncated cast must never be exportable"),
        }
        s.remove().ok();
        Ok(())
    }

    /// A write failure (read-only destination) errors out and stages
    /// nothing; skipped when the tests run as root (root ignores modes).
    #[test]
    #[cfg(unix)]
    fn a_read_only_destination_fails_cleanly() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        fs::create_dir(&out)?;
        if fs::write(out.join("probe"), b"x").is_err() {
            return Ok(());
        }
        fs::remove_file(out.join("probe"))?;
        fs::set_permissions(&out, fs::Permissions::from_mode(0o500))?;
        let r = prepare_share(s.id(), &out, &[]);
        fs::set_permissions(&out, fs::Permissions::from_mode(0o700))?;
        if r.is_ok() {
            return Ok(()); // effective uid bypasses the mode (root)
        }
        let err = r.unwrap_err();
        assert!(err.to_string().contains("denied") || err.to_string().contains("session"), "{err}");
        assert!(!out.join(format!("screendoc-share-{}", s.id())).exists(), "nothing staged");
        s.remove().ok();
        Ok(())
    }

    /// A secret the policy cannot clear keeps the bundle unexportable:
    /// the post-inspection, not the optimistic pre-scan, decides.
    #[test]
    fn a_remaining_secret_blocks_the_export() -> Result<()> {
        use crate::redact::secret_rules;
        let s = fixture_session(false);
        // hook.rc is copied but not rewritten by redaction, so a secret
        // planted there survives the staged pass.
        fs::write(
            s.dir().join("hook.rc"),
            "export TOKEN=ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
        )?;
        let tmp = tempfile::TempDir::new()?;
        let b = prepare_share(s.id(), &tmp.path().join("share"), &secret_rules())?;
        assert!(b.pre_findings >= 1, "the planted secret is found in the source");
        assert!(b.post_findings >= 1, "and it is still there after redaction");
        assert!(!b.exportable(), "a remaining secret must block the export");
        s.remove().ok();
        Ok(())
    }

    /// A derived artifact that text scanning cannot prove safe blocks the
    /// share (fail closed) instead of being silently omitted.
    #[test]
    fn an_unscannable_artifact_blocks_the_share() -> Result<()> {
        let s = fixture_session(false);
        let frames = s.dir().join("frames");
        fs::create_dir_all(&frames)?;
        fs::write(frames.join("0.png"), b"\x89PNG not really")?;
        let tmp = tempfile::TempDir::new()?;
        let err = prepare_share(s.id(), &tmp.path().join("share"), &[]).unwrap_err();
        assert!(err.to_string().contains("incomplete"), "{err}");
        s.remove().ok();
        Ok(())
    }

    /// The id is one path component: traversal never escapes the output
    /// directory (and an invalid id is refused outright).
    #[test]
    fn a_traversal_id_cannot_escape_the_output() -> Result<()> {
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        for id in ["../evil", "..", "a/b", ""] {
            assert!(prepare_share(id, &out, &[]).is_err(), "id {id:?} must be refused");
        }
        assert!(!out.exists() || fs::read_dir(&out)?.next().is_none(), "nothing was created");
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn share_refuses_a_symlinked_artifact() -> Result<()> {
        let s = fixture_session(false);
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        let target = s.dir().join("events-target.jsonl");
        fs::write(&target, b"x\n")?;
        let real = s.events_path();
        let content = fs::read(&real)?;
        fs::remove_file(&real)?;
        std::os::unix::fs::symlink(&target, &real)?;
        let err = prepare_share(s.id(), &out, &[]).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        let _ = fs::remove_file(&real);
        fs::write(&real, content)?;
        let _ = fs::remove_file(&target);
        s.remove().ok();
        Ok(())
    }

    /// An unreadable artifact is never treated as clean: the share is
    /// blocked rather than exported with an uninspected hole.
    #[test]
    #[cfg(unix)]
    fn share_blocks_an_unreadable_artifact() -> Result<()> {
        let s = fixture_session(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The cast file exists (write_cast_text created it); make it
            // unreadable so the inspection cannot cover it.
            fs::set_permissions(s.cast_path(), fs::Permissions::from_mode(0o0))?;
        }
        let tmp = tempfile::TempDir::new()?;
        let out = tmp.path().join("share");
        let err = prepare_share(s.id(), &out, &[]).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("incomplete") || msg.contains("cast") || msg.contains("denied"),
            "{msg}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(s.cast_path(), fs::Permissions::from_mode(0o600)).ok();
        }
        s.remove().ok();
        Ok(())
    }
}
