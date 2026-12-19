# ScreenDoc v0.5.3 Stabilization & v0.6.0 Engineering Roadmap

**Repository:** `GlobalTechInfo/screendoc`  
**Planning baseline:** `main` at `57e9ce7c4a089624993e5c0bc8d9b330f8a72924`  
**Latest inspected date:** 18 December 2026  
**Status:** Proposed engineering plan — not an implementation report

---

## 1. Executive summary

ScreenDoc v0.5.2 completed a substantial reliability and security milestone. The repository has since accumulated additional changes on `main`, including an advisory OS session lock and stronger Homebrew formula backfill protections.

The recommended next sequence is:

1. **v0.5.3 — post-release stabilization:** validate and release the changes accumulated after v0.5.2, with particular focus on mixed-version session locking, upgrade safety, Windows behavior and release automation.
2. **v0.6.0 — user experience and sharing:** improve the end-to-end workflow from finding a recording to reviewing, exporting and safely sharing it.

Do not begin v0.6.0 feature implementation until the v0.5.3 compatibility questions are resolved. Keep security, data integrity, cross-platform behavior and upgrade compatibility as permanent release gates.

This roadmap is a proposal based on the repository state and available review evidence. It is not a claim that every proposed feature is absent, nor that all real-device tests have already been performed.

## 2. Repository baseline and evidence

### 2.1 Observed repository state

The latest inspected commits include:

- `0981879` — v0.5.2 release commit.
- `dce2581` — v0.5.2 release-readiness gates, coverage and test hardening.
- `38de6a4` — session-lock implementation work, ultimately moving to an advisory OS lock.
- `178661d` — Homebrew formula backfill to v0.5.2.
- `57e9ce7` — Homebrew stale-backfill guard and version-ordering protections.

At the time of review:
- No open GitHub issues were returned.
- No open pull requests were returned.
- CI, Fuzz and CodeQL runs associated with `57e9ce7` completed successfully.

### 2.2 Existing product capabilities

The README and architecture guide describe a broad feature set already present:

- Wrapper, ambient-shell and tmux-pane / tmux-group recording.
- Structured event journal, command boundaries, exit codes and chapters.
- Encryption at rest, secret inspection, redaction and recovery.
- Terminal playback and local web player.
- GIF, MP4, WebM, AV1, asciinema cast and self-contained HTML export.
- Search, stats, diff, batch export, bookmarks and schema validation.
- Linux, macOS, Windows and Termux installation/release paths.

Avoid duplicating these capabilities. Any v0.6.0 feature must first be checked against the current implementation and documented behavior.

### 2.3 Important compatibility note

The current `CHANGELOG.md` Unreleased section documents an advisory OS session lock and explicitly notes that a v0.5.2 process and a newer process do not mutually exclude each other during an operation.

That mixed-version limitation must be handled deliberately. Do not assume that the new lock automatically makes concurrent use by old and new binaries safe.

---

# Part A — v0.5.3 Post-release stabilization

## 3. Release objective

**Goal:** release the accumulated post-v0.5.2 fixes with evidence that existing sessions remain safe and usable across upgrades and supported platforms.

This should be a focused patch release. Do not add unrelated product features.

## 4. Workstream SDOC-053-LOCK-001 — Mixed-version session-lock compatibility

**Priority:** P0  
**Area:** `crates/sdoc-core` session storage / lock implementation  
**Status:** Must investigate before release

### Problem to resolve

The changelog documents that the newer advisory lock does not mutually exclude a v0.5.2 process during an operation. A user may have multiple installed binaries, background processes, shell sessions or automation jobs accessing the same store.

### Required investigation

1. Trace every session mutation path and confirm each uses the same lock protocol.
2. Determine whether a v0.5.2 process can write, redact, prune, recover, rename or finalize a session while a newer process holds the advisory lock.
3. Determine whether the application can detect an incompatible active writer or whether the old binary cannot be safely coordinated.
4. Document the exact risk and safe operational behavior.
5. Decide whether a compatibility marker, store migration, protocol version check, or explicit prohibition on mixed-version concurrent use is appropriate.

### Implementation guidance

- Prefer a clear fail-safe over pretending that different lock protocols interoperate.
- If mixed-version concurrent access cannot be made safe, detect and explain the limitation wherever feasible.
- Do not silently delete or replace lock files that may belong to another active process.
- Keep lock acquisition bounded and provide a clear timeout error.
- Ensure lock release is automatic on process exit/crash through OS semantics.
- Avoid lock-order inversions between store-wide and per-session operations.

### Tests

- Two processes contend for the same session lock; only one enters the critical section at a time.
- A waiting process acquires the lock after the holder exits normally.
- A waiting process acquires the lock after the holder is killed/crashes and the OS releases the lock.
- Timeout behavior is deterministic and actionable.
- Different sessions can be modified concurrently where intended.
- All mutation entry points acquire the lock.
- A mixed-version test or documented compatibility test demonstrates the actual supported/unsupported behavior.
- Unix `flock` and Windows `LockFileEx` behavior are tested on native runners.

### Acceptance criteria

- [ ] Lock protocol and compatibility guarantees are documented.
- [ ] No mutation path bypasses the lock.
- [ ] Contention, timeout, crash-release and parallel-session tests pass.
- [ ] Mixed-version behavior is either safe or explicitly guarded/documented.
- [ ] No stale-lock cleanup race is introduced.

## 5. Workstream SDOC-053-LOCK-002 — Session-lock portability and operational diagnostics

**Priority:** P1  
**Area:** `crates/sdoc-winacl`, `crates/sdoc-core`, `screendoc doctor`

### Scope

- Verify Unix advisory locking behavior on Linux and macOS.
- Verify Windows locking behavior with native Windows APIs.
- Confirm lock-file permissions and parent-directory permissions.
- Ensure `doctor` or an equivalent diagnostic can explain lock-related failures without exposing sensitive paths or data.
- Confirm network filesystems and unusual filesystems are either supported and tested or clearly documented as unsupported/limited.

### Acceptance criteria

- [ ] Native Linux, macOS and Windows tests pass.
- [ ] Lock errors distinguish contention, timeout and OS failure.
- [ ] No busy-loop or unbounded wait.
- [ ] Filesystem limitations are documented.

## 6. Workstream SDOC-053-REL-001 — Homebrew backfill safety verification

**Priority:** P1  
**Area:** `scripts/formula-guard.sh`, release workflow, `packaging/homebrew/screendoc.rb`

### Existing change to validate

Commit `57e9ce7` adds SemVer-aware version comparison and guards against stale formula backfills landing after a newer formula version is already on `main`.

### Required validation

- Test stable releases and prereleases, including cases where lexical or generic version sorting gives the wrong order.
- Confirm a missing formula (404) is distinguished from API/network/permission failures.
- Confirm API failures stop the backfill rather than being treated as an empty formula.
- Confirm stale open PRs are closed or otherwise prevented from merging.
- Confirm merge-time CI protects against the check-to-merge race.
- Confirm generated formula checksums match the published release assets.

### Acceptance criteria

- [ ] Unit tests cover SemVer precedence and stale versions.
- [ ] Network/API failure paths fail closed.
- [ ] A delayed backfill cannot downgrade the formula.
- [ ] Formula URL and checksums match the actual release assets.
- [ ] `brew install` and `brew test` pass on a supported Homebrew host.

## 7. Workstream SDOC-053-UPGRADE-001 — v0.5.2-to-v0.5.3 upgrade and data compatibility

**Priority:** P1  
**Area:** storage, encryption, session metadata, installers and release validation

### Scope

Test upgrades with:
- Plaintext sessions.
- Encrypted sessions, including legacy encrypted format if still supported.
- Sessions with bookmarks, chapters and redactions.
- Interrupted/incomplete sessions that require recovery.
- Existing configuration and custom data-root settings.
- Existing keys and restrictive permissions/ACLs.

### Required scenarios

1. Install v0.5.2, create fixtures, then upgrade to v0.5.3.
2. List, inspect, search, play, render, export, redact and recover the fixtures.
3. Confirm the upgrade does not rewrite or delete data unexpectedly.
4. Confirm downgrade behavior is documented if newer metadata or storage semantics are not backward compatible.
5. Test installer upgrade and uninstall behavior without purging user data.

### Acceptance criteria

- [ ] Upgrade fixtures pass on Linux, macOS and Windows.
- [ ] Termux upgrade is tested on a real Android/Termux environment.
- [ ] Existing encryption keys remain usable.
- [ ] No unexpected session migration occurs.
- [ ] Data preservation and downgrade limitations are documented.

## 8. Workstream SDOC-053-VAL-001 — Real-target release validation

**Priority:** P1  
**Area:** `scripts/release-smoke.sh`, `docs/release-validation.md`

### Target matrix

| Target | Required validation |
|---|---|
| Debian/Ubuntu x86_64 | Install, record, inspect, render, play, export, upgrade |
| Linux aarch64 | Install and core recording/export smoke |
| macOS arm64 and x86_64 | Native install, record, render, lock contention |
| Windows x86_64 | Native install, ACL checks, lock contention, record/play/export |
| Termux Android aarch64 | `pkg` prerequisites, install, record, inspect, export |
| Homebrew | Formula install, checksum and basic command test |

### Evidence requirements

- Record OS/version, architecture, binary version and test date.
- Capture command output and exit status.
- Distinguish PASS, FAIL and SKIP.
- A required capability must not silently SKIP.
- Cross-compilation is not evidence of successful real-target execution.

### Acceptance criteria

- [ ] Required real-target matrix is completed or exceptions are explicitly approved.
- [ ] Release artifacts and checksums are verified.
- [ ] GPG signatures and Sigstore attestations are verified where published.
- [ ] Homebrew formula points to the correct release.
- [ ] Validation evidence is attached to the release record.

## 9. Workstream SDOC-053-DOC-001 — Release and compatibility documentation

**Priority:** P2  
**Area:** `CHANGELOG.md`, `docs/release-validation.md`, `docs/security-and-privacy.md`, `docs/architecture.md`, `README.md`

### Scope

- Add complete v0.5.3 release notes.
- Explain advisory session locking and mixed-version limitations.
- Document lock timeout and common troubleshooting.
- Explain Homebrew stale-backfill protection.
- Update platform validation evidence and known exceptions.
- Keep user-facing security docs consistent with actual implementation.

### Acceptance criteria

- [ ] Changelog reflects shipped behavior only.
- [ ] Architecture guide explains lock ownership and boundaries.
- [ ] Release-validation guide contains evidence and exceptions.
- [ ] Docs link check and documentation CI pass.

## 10. v0.5.3 release gates

A v0.5.3 release is ready only when:

- [ ] Session-lock compatibility is resolved or safely guarded.
- [ ] Native lock tests pass on Linux, macOS and Windows.
- [ ] Upgrade fixtures from v0.5.2 pass.
- [ ] Homebrew formula automation is verified.
- [ ] Required real-target validation is complete.
- [ ] CI, fuzz, CodeQL, dependency/license audit and docs checks pass.
- [ ] Release assets, checksums, signatures and attestations are verified.
- [ ] Changelog and release documentation are accurate.

---

# Part B — v0.6.0 Product and workflow improvements

## 11. Product direction

**Goal:** make ScreenDoc easier to use from recording discovery through review, export and safe sharing.

The proposed v0.6.0 direction is a workflow improvement, not a rewrite and not a GUI mandate. Preserve the CLI as a first-class interface. Reuse existing session, exporter, secret-policy and web-player architecture wherever possible.

Before implementation, inspect the current branch to determine whether any proposed workflow already exists partially or fully.

## 12. Workstream SDOC-060-001 — Interactive session browser

**Priority:** P1  
**Area:** CLI session listing and local web player / server

### User problem

Users with many recordings must remember session IDs and combine commands to find, inspect and open the right session.

### Proposed experience

Provide a convenient way to:
- Browse sessions in reverse chronological order.
- Search by command, output, title, repository context and date.
- Filter by recording mode, duration, status, encryption and failure state.
- Preview session metadata and command/chapter structure.
- Open a session in the existing player or launch terminal playback.
- Select a session for export, comparison or safe-share preparation.

### Design constraints

- Do not expose encrypted content or secrets in list/search previews.
- Reuse existing search and `SessionView` logic instead of building a second parser.
- Keep local server binding safe by default (loopback only).
- Require explicit opt-in before exposing a browser interface to a LAN.
- Support keyboard navigation and accessible labels.
- Work on narrow mobile screens as well as desktop.

### Suggested implementation steps

1. Audit existing `list`, `search`, `serve` and player capabilities.
2. Define a session-list API/view model with pagination.
3. Add filters and sorting with deterministic behavior.
4. Add a compact session detail/preview panel.
5. Add safe actions to open, play, compare and export.
6. Add UI and API tests for empty, large and unreadable stores.

### Tests

- Empty store, one session and large store.
- Mixed encrypted/plaintext sessions.
- Unreadable or corrupt session metadata.
- Search result correctness and pagination stability.
- Keyboard-only navigation and accessibility checks.
- Loopback-only network binding by default.
- No secret leakage in preview, logs or URLs.

### Acceptance criteria

- [ ] A user can find and open a session without manually copying its ID.
- [ ] Filters and search work together predictably.
- [ ] Large stores remain responsive and paginated.
- [ ] Secret policy and encryption boundaries are preserved.
- [ ] Browser interface is usable on mobile and desktop.
- [ ] CLI workflows remain fully supported.

## 13. Workstream SDOC-060-002 — Guided export workflow

**Priority:** P1  
**Area:** `crates/sdoc-render/src/export.rs`, CLI export/render dispatch, web player

### User problem

ScreenDoc supports many output formats and options. Users may not know which format or settings best fit their goal.

### Proposed experience

Provide a guided export path that helps users choose:
- GIF for short visual demonstrations.
- MP4/WebM/AV1 for video sharing, subject to encoder availability.
- Cast for terminal replay/interoperability.
- Self-contained HTML for portable browser playback.
- Markdown/JSON for documentation and machine processing.
- Chapter-only exports or still frames when useful.

Allow selection of:
- Full session or selected chapters/time ranges.
- Playback speed and idle compression.
- Resolution/FPS/quality options where supported.
- Output directory and predictable file naming.
- Optional manifest and metadata.

### Design constraints

- Reuse the single exporter dispatcher and shared `SessionView`.
- Preserve consistent secret policy across every exporter.
- Clearly explain optional external dependencies such as ffmpeg.
- Never silently substitute a lower-quality format without telling the user.
- Do not overwrite user files without explicit confirmation or a safe collision policy.

### Tests

- Each exporter and relevant option combination.
- Missing optional encoder/dependency behavior.
- Chapter/time-range boundaries.
- Output naming collisions.
- Secret masking and encrypted-session handling.
- Partial export failure and cleanup of temporary artifacts.

### Acceptance criteria

- [ ] Common export goals can be completed with clear guidance.
- [ ] Export output is deterministic where practical.
- [ ] Errors identify missing dependencies and recovery steps.
- [ ] No exporter bypasses the shared secret policy.
- [ ] Existing CLI flags and automation remain backward compatible.

## 14. Workstream SDOC-060-003 — Safe Share preparation workflow

**Priority:** P0  
**Area:** `inspect`, `redact`, artifact inventory, exporters and share preparation

### User problem

A user may inspect a session and still need a clear, repeatable way to prepare a shareable copy without altering the original recording.

### Proposed experience

Create a guided workflow:

1. Select the session.
2. Run a complete artifact inspection.
3. Show findings with file/field/line context and masked previews.
4. Let the user choose a redaction policy.
5. Create a separate share-preparation copy or staging area.
6. Re-run inspection against the staged output.
7. Export only after the staged copy passes the required checks.
8. Produce a manifest describing what was included and which checks ran.

### Security requirements

- Preserve the existing fail-closed inspection semantics.
- Never treat an unreadable artifact as clean.
- Never silently mutate the original recording.
- Make irreversible redaction explicit.
- Ensure temporary copies and staging artifacts have restrictive permissions/ACLs.
- Do not include encryption keys or private metadata in share bundles.
- Prevent path traversal, symlink substitution and archive extraction hazards.
- Clearly explain that terminal output may contain secrets not detected by automatic rules.

### Tests

- Secret in each persisted artifact category.
- Unreadable artifact and unsupported artifact.
- Symlink/path traversal attempts.
- Staging interruption and recovery.
- Redaction rollback and retry.
- Verify original session digest/content is unchanged.
- Verify final share bundle contains only allowlisted files.
- Verify post-redaction inspection is run on the exact bytes being exported.

### Acceptance criteria

- [ ] Original session remains unchanged by default.
- [ ] Every included artifact is inspected.
- [ ] Any inspection failure blocks export.
- [ ] User can review findings before irreversible actions.
- [ ] Staged output is re-inspected before export.
- [ ] Bundle manifest and audit summary are generated.
- [ ] Security documentation and threat model are updated.

## 15. Workstream SDOC-060-004 — Web player usability and accessibility

**Priority:** P1  
**Area:** `static/player.html`, `serve`, `render --web`

### Proposed improvements

- Responsive layout optimized for mobile screens.
- More discoverable chapter navigation.
- Keyboard shortcuts with visible help.
- Better focus handling and screen-reader labels.
- Search-result navigation and command/chapter context.
- Clear loading, missing-media and playback-error states.
- Shareable chapter/time links, if they can be implemented without leaking private session data.
- Improved performance for long sessions.

### Security constraints

- Keep local serving loopback-only by default.
- Avoid embedding secrets in query strings or URLs.
- Ensure HTML export applies the same secret policy as other exporters.
- Sanitize untrusted terminal output before rendering it as HTML.
- Do not add remote telemetry or third-party tracking by default.

### Tests

- Mobile viewport tests.
- Keyboard-only and accessibility checks.
- Long-session performance.
- Malicious terminal output / HTML injection fixtures.
- Encrypted and redacted sessions.
- Standalone HTML offline behavior.

### Acceptance criteria

- [ ] Core player controls work on mobile and desktop.
- [ ] Keyboard and accessibility behavior is tested.
- [ ] Long sessions remain usable.
- [ ] No HTML injection or secret leakage regression.
- [ ] Standalone HTML remains self-contained where promised.

## 16. Workstream SDOC-060-005 — Session insights and comparison

**Priority:** P2  
**Area:** existing `stats`, `diff`, `search` and structured event model

### Proposed improvements

Build on existing analytics rather than duplicating them:

- Compare command success/failure rates between two sessions.
- Identify commands that changed or failed.
- Show activity and duration summaries.
- Surface repeated failures and long-running commands.
- Export insights as JSON/Markdown for issue reports or documentation.
- Add filters by repository context, branch and time range where available.

### Constraints

- Be explicit about estimates versus measured values.
- Avoid collecting or transmitting telemetry.
- Do not infer more than the stored event data supports.
- Keep output deterministic and machine-readable.

### Tests

- Missing/partial event data.
- Different command sequences.
- Normalized output and volatile-token handling.
- Large session pairs and performance limits.
- JSON schema stability.
- Secret masking in generated reports.

### Acceptance criteria

- [ ] Insights are derived only from recorded data.
- [ ] Estimates are labeled clearly.
- [ ] JSON output is stable and documented.
- [ ] Secret policy is consistently applied.
- [ ] Large comparisons stay within defined performance budgets.

## 17. Workstream SDOC-060-CI-001 — Permanent quality gates

**Priority:** P0  
**Area:** CI workflows and release validation

### Required gates

- Formatting, linting and MSRV.
- Linux/macOS/Windows tests.
- Supported architecture builds.
- Fuzz smoke and scheduled fuzzing.
- CodeQL and secret scanning.
- Dependency and license audit.
- Coverage ratchet: never lower the current threshold.
- CLI reference and documentation checks.
- Example workflows and release smoke.
- Lock contention and upgrade regression tests.
- Safe Share artifact inventory tests.
- Web player injection and accessibility checks for changed UI.

### Acceptance criteria

- [ ] New features include tests before merge.
- [ ] Security-sensitive changes include negative/adversarial tests.
- [ ] CI does not silently skip required capabilities.
- [ ] Release validation distinguishes CI build evidence from real-target evidence.
- [ ] No release is cut with failing required checks.

---

# Part C — Delivery plan

## 18. Recommended sequence

### Phase 0 — Baseline freeze and review

- [ ] Confirm exact `main` commit and tag state.
- [ ] Review all changes after v0.5.2.
- [ ] Confirm changelog, formula, release workflow and version metadata.
- [ ] Establish clean v0.5.2 upgrade fixtures.
- [ ] Decide and document mixed-version lock compatibility.

**Exit:** v0.5.3 scope is agreed and no unresolved P0 data-integrity issue remains.

### Phase 1 — v0.5.3 locking and upgrade work

- [ ] Complete SDOC-053-LOCK-001.
- [ ] Complete SDOC-053-LOCK-002.
- [ ] Complete SDOC-053-UPGRADE-001.
- [ ] Add native lock regression coverage.

**Exit:** session mutation and upgrade behavior are demonstrably safe.

### Phase 2 — v0.5.3 release automation and real targets

- [ ] Complete SDOC-053-REL-001.
- [ ] Complete SDOC-053-VAL-001.
- [ ] Complete SDOC-053-DOC-001.
- [ ] Run full release gates.
- [ ] Publish v0.5.3 only after evidence is reviewed.

**Exit:** v0.5.3 release artifacts and validation evidence are complete.

### Phase 3 — v0.6.0 design and UX contracts

- [ ] Audit existing CLI, player and exporter features against the proposals.
- [ ] Define user stories and non-goals.
- [ ] Define local browser/API boundaries.
- [ ] Define Safe Share staging and manifest format.
- [ ] Define accessibility and performance budgets.
- [ ] Confirm no duplicate feature is being built.

**Exit:** design decisions and acceptance criteria are approved before implementation.

### Phase 4 — v0.6.0 core workflows

Recommended implementation order:

1. SDOC-060-003 Safe Share preparation (security foundation).
2. SDOC-060-001 Interactive session browser.
3. SDOC-060-002 Guided export workflow.
4. SDOC-060-004 Web player usability/accessibility.
5. SDOC-060-005 Session insights.

The exact order can change if the code audit shows an existing component can be extended more cheaply or safely.

### Phase 5 — v0.6.0 hardening and release

- [ ] Complete CI gates.
- [ ] Run cross-platform tests and real-target smoke.
- [ ] Test upgrade from v0.5.3.
- [ ] Review threat model and security docs.
- [ ] Verify packages, checksums, signatures and attestations.
- [ ] Verify Homebrew formula and installation paths.
- [ ] Publish v0.6.0 with migration/compatibility notes.

---

## 19. Proposed issue breakdown

| Issue ID | Priority | Title | Milestone |
|---|---:|---|---|
| SDOC-053-LOCK-001 | P0 | Resolve mixed-version session-lock compatibility | v0.5.3 |
| SDOC-053-LOCK-002 | P1 | Validate lock portability and diagnostics | v0.5.3 |
| SDOC-053-REL-001 | P1 | Verify Homebrew stale-backfill protection | v0.5.3 |
| SDOC-053-UPGRADE-001 | P1 | Add v0.5.2-to-v0.5.3 upgrade/data tests | v0.5.3 |
| SDOC-053-VAL-001 | P1 | Complete real-target release validation | v0.5.3 |
| SDOC-053-DOC-001 | P2 | Synchronize lock and release documentation | v0.5.3 |
| SDOC-060-001 | P1 | Build interactive session browser | v0.6.0 |
| SDOC-060-002 | P1 | Add guided export workflow | v0.6.0 |
| SDOC-060-003 | P0 | Add Safe Share preparation workflow | v0.6.0 |
| SDOC-060-004 | P1 | Improve web player responsiveness and accessibility | v0.6.0 |
| SDOC-060-005 | P2 | Extend session insights and comparisons | v0.6.0 |
| SDOC-060-CI-001 | P0 | Add permanent workflow regression gates | v0.6.0 |

---

## 20. Definition of done

A roadmap item is complete only when:

1. Implementation is merged and documented.
2. Tests cover normal, boundary, failure and adversarial cases appropriate to the feature.
3. Existing behavior and CLI compatibility are preserved unless a documented breaking change is approved.
4. Security and privacy boundaries are reviewed.
5. Performance impact is measured for hot paths or large-session workflows.
6. CI passes on all applicable platforms.
7. User-facing documentation and examples are updated.
8. Release notes describe actual shipped behavior, not planned behavior.

A release is complete only when the release gates in its milestone section pass and evidence is retained.

## 21. Non-goals for this roadmap

Unless the code audit reveals a compelling need, do not include these in v0.6.0:

- Rewriting the recording engine.
- Replacing the CLI with a GUI.
- Adding cloud sync or mandatory accounts.
- Uploading recordings or telemetry by default.
- Building a hosted sharing service.
- Adding formats that duplicate existing exporter capabilities.
- Broad refactoring without a measurable reliability, security or user-experience benefit.

These can be considered in later milestones with separate threat, cost and maintenance reviews.

## 22. Final recommendation

Treat **v0.5.3 as a short, safety-focused release** that closes the post-v0.5.2 compatibility and validation work. Then make **v0.6.0 the workflow milestone**: Safe Share, session discovery, guided export and a better player.

The highest-priority technical question is the mixed-version lock limitation. The highest-value product opportunity is making it straightforward to find a recording, review it, and share a verified safe copy.

Do not create GitHub issues or modify repository files from this plan until the proposed scope has been reviewed and approved.
