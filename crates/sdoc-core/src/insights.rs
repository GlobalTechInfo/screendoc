//! Session insights (roadmap SDOC-060-005).
//!
//! Command success/failure rates, repeated failures and long-running
//! commands, for one session or a pair. Everything is derived from the
//! recorded event log only (no telemetry, no inference beyond it); the
//! machine-readable JSON schema is versioned, and command text is masked
//! with the shared secret policy before it is emitted.

use std::collections::BTreeMap;

use crate::err::Result;
use crate::event::{ChapterSource, Event};
use crate::redact::{RedactionSummary, SecretPolicy, apply_secret_policy};
use crate::session::Session;

/// Options for [`session_insights`] / [`compare_insights`].
#[derive(Debug, Clone)]
pub struct InsightsOptions {
    /// How many of the longest commands to report.
    pub top: usize,
    /// How many failures a command needs before it counts as "repeated".
    pub min_repeats: usize,
    /// Secret policy for every emitted command text.
    pub secrets: SecretPolicy,
}

impl Default for InsightsOptions {
    fn default() -> Self {
        Self { top: 5, min_repeats: 2, secrets: SecretPolicy::Mask }
    }
}

/// One recorded command with its (masked) text and estimated runtime.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommandOutcome {
    /// 1-based command sequence number.
    pub seq: u64,
    /// Milliseconds since session start.
    pub at_ms: u64,
    /// The exit status, or -1 when unknown.
    pub exit_code: i32,
    /// Masked command text.
    pub command: String,
    /// True for a known non-zero exit status.
    pub failed: bool,
    /// Estimated runtime: the gap until the next command or the session
    /// end. An *estimate* (idle time is indistinguishable), and `None`
    /// when no later event exists to bound it.
    pub estimated_duration_ms: Option<u64>,
}

/// A command that failed at least `min_repeats` times.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RepeatedFailure {
    /// Masked, trimmed command text.
    pub command: String,
    /// How many times it failed.
    pub failures: usize,
    /// The last observed exit status.
    pub last_exit_code: i32,
}

/// One of the longest-running commands (estimated).
#[derive(Debug, Clone, serde::Serialize)]
pub struct LongCommand {
    /// Masked command text.
    pub command: String,
    /// 1-based sequence number.
    pub seq: u64,
    /// Estimated runtime in milliseconds.
    pub estimated_ms: u64,
}

/// Insights for one session.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionInsights {
    /// The session id.
    pub session: String,
    /// Total command events.
    pub total_commands: usize,
    /// Commands with a known zero exit status.
    pub succeeded: usize,
    /// Commands with a known non-zero exit status.
    pub failed: usize,
    /// Commands with an unknown (-1) exit status.
    pub unknown: usize,
    /// Success rate over known outcomes, in [0, 1] (0 when none known).
    pub success_rate: f64,
    /// Recorded duration, when known.
    pub duration_ms: Option<u64>,
    /// Commands that failed at least `min_repeats` times.
    pub repeated_failures: Vec<RepeatedFailure>,
    /// The `top` longest commands (estimated runtimes).
    pub longest: Vec<LongCommand>,
    /// Every command outcome, in sequence order.
    pub outcomes: Vec<CommandOutcome>,
    /// Per-rule secret detections (names and counts only, never values).
    pub detections: serde_json::Value,
}

impl SessionInsights {
    /// The documented JSON form (schema `screendoc-insights-v1`).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "schema": "screendoc-insights-v1",
            "session": self.session,
            "total_commands": self.total_commands,
            "succeeded": self.succeeded,
            "failed": self.failed,
            "unknown": self.unknown,
            "success_rate": self.success_rate,
            "duration_ms": self.duration_ms,
            "repeated_failures": self.repeated_failures,
            "longest": self.longest,
            "outcomes": self.outcomes,
            "detections": self.detections,
        })
    }
}

/// Insights for a pair of sessions.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CompareInsights {
    /// Insights for the first session.
    pub a: SessionInsights,
    /// Insights for the second session.
    pub b: SessionInsights,
    /// Masked command texts that failed in `b` but succeeded in `a`.
    pub newly_failed: Vec<String>,
    /// Masked command texts that failed in `a` but succeeded in `b`.
    pub now_passing: Vec<String>,
    /// Per-rule secret detections across both sessions and the lists.
    pub detections: serde_json::Value,
}

impl CompareInsights {
    /// The documented JSON form (schema `screendoc-insights-compare-v1`).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "schema": "screendoc-insights-compare-v1",
            "a": self.a.to_json(),
            "b": self.b.to_json(),
            "newly_failed": self.newly_failed,
            "now_passing": self.now_passing,
            "detections": self.detections,
        })
    }
}

/// Compute the insights for one session.
///
/// Deterministic: outcomes come from the stored event log in sequence
/// order; estimates (command runtimes) are clearly labeled. A session
/// with no command events is a valid, empty result, not an error.
pub fn session_insights(session: &Session, opts: &InsightsOptions) -> Result<SessionInsights> {
    Ok(analyze_session(session, opts)?.0)
}

/// One read of a session, shared by its summary and its raw outcome keys.
pub fn analyze_session(
    session: &Session,
    opts: &InsightsOptions,
) -> Result<(SessionInsights, BTreeMap<String, i32>)> {
    let meta = session.read_meta()?;
    let events = session.read_events()?;
    let mut summary = RedactionSummary::new(opts.secrets);

    // The command events, in sequence order.
    let commands: Vec<&Event> =
        events.iter().filter(|e| matches!(e, Event::Command { .. })).collect();

    // The last event's timestamp bounds the final command's runtime.
    let last_at: Option<u64> = events.iter().rev().find_map(|e| match e {
        Event::Command { at_ms, .. }
        | Event::Chapter { at_ms, .. }
        | Event::Bookmark { at_ms, .. }
        | Event::SessionEnd { at_ms, .. }
        | Event::Resize { at_ms, .. } => Some(*at_ms),
        Event::SessionStart { .. } | Event::Unknown => None,
    });

    let mut outcomes: Vec<CommandOutcome> = Vec::new();
    let mut fail_by_text: BTreeMap<String, (usize, i32)> = BTreeMap::new();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut unknown = 0usize;

    // A recorded start boundary per command: the split-marker producer
    // emits an Auto chapter at the command's start (the command event
    // itself carries the completion time).
    let start_hints: Vec<Option<u64>> = {
        let mut hints = Vec::new();
        let mut hint = None;
        for e in &events {
            match e {
                Event::Chapter { at_ms, source: ChapterSource::Auto, .. } => hint = Some(*at_ms),
                Event::Command { .. } => hints.push(hint.take()),
                _ => {}
            }
        }
        hints
    };

    for (i, ev) in commands.iter().enumerate() {
        let Event::Command { at_ms, seq, exit_code, command } = ev else {
            continue;
        };
        // Estimate the runtime: a recorded start boundary when there is
        // one, else the gap to the next command or to the session's last
        // event. This includes idle time, so it is an estimate, never a
        // measured duration. The command's own completion timestamp is
        // never used as its bound (that would fabricate a zero duration).
        let next_at = commands
            .get(i + 1)
            .and_then(|e| match e {
                Event::Command { at_ms: na, .. } => Some(*na),
                _ => None,
            })
            .or(last_at.filter(|n| *n > *at_ms));
        let est = match start_hints.get(i).copied().flatten() {
            // An unfinished record (unknown status, no completion after the
            // start) must not look like a completed runtime.
            Some(start) if start == *at_ms && *exit_code == -1 => None,
            Some(start) if start <= *at_ms => Some(*at_ms - start),
            _ => next_at.filter(|n| *n >= *at_ms).map(|n| n - *at_ms),
        };
        let masked = apply_secret_policy(command, opts.secrets, &mut summary);
        let cmd_failed = *exit_code != -1 && *exit_code != 0;
        if *exit_code == 0 {
            succeeded += 1;
        } else if *exit_code == -1 {
            unknown += 1;
        } else {
            failed += 1;
        }
        if cmd_failed {
            let t = command.trim().to_string();
            let entry = fail_by_text.entry(t.clone()).or_insert((0, *exit_code));
            entry.0 += 1;
            entry.1 = *exit_code;
        }
        outcomes.push(CommandOutcome {
            seq: *seq,
            at_ms: *at_ms,
            exit_code: *exit_code,
            command: masked,
            failed: cmd_failed,
            estimated_duration_ms: est,
        });
    }
    outcomes.sort_by_key(|o| o.seq);

    let known = succeeded + failed;
    let success_rate = if known == 0 { 0.0 } else { succeeded as f64 / known as f64 };

    let repeated: Vec<RepeatedFailure> = fail_by_text
        .into_iter()
        .filter(|(_, (n, _))| *n >= opts.min_repeats)
        .map(|(cmd, (n, code))| {
            let masked = apply_secret_policy(&cmd, opts.secrets, &mut summary);
            RepeatedFailure { command: masked, failures: n, last_exit_code: code }
        })
        .collect();

    let mut longest: Vec<LongCommand> = outcomes
        .iter()
        .filter_map(|o| {
            o.estimated_duration_ms.map(|ms| LongCommand {
                command: o.command.clone(),
                seq: o.seq,
                estimated_ms: ms,
            })
        })
        .collect();
    longest.sort_by(|x, y| y.estimated_ms.cmp(&x.estimated_ms).then(x.seq.cmp(&y.seq)));
    longest.truncate(opts.top);

    // The comparison's raw keys come from the same event snapshot.
    let mut raw: BTreeMap<String, i32> = BTreeMap::new();
    for e in &events {
        if let Event::Command { command, exit_code, .. } = e {
            raw.entry(command.trim().to_string()).or_insert_with(|| *exit_code);
        }
    }

    Ok((
        SessionInsights {
            session: session.id().to_string(),
            total_commands: commands.len(),
            succeeded,
            failed,
            unknown,
            success_rate,
            duration_ms: meta.duration_ms,
            repeated_failures: repeated,
            longest,
            outcomes,
            detections: summary.by_rule_json(),
        },
        raw,
    ))
}

/// Sum two per-rule detection objects.
pub fn merge_detections(a: &serde_json::Value, b: &serde_json::Value) -> serde_json::Value {
    let mut map = a.as_object().cloned().unwrap_or_default();
    if let Some(ob) = b.as_object() {
        for (k, v) in ob {
            let n = map.get(k).and_then(|x| x.as_u64()).unwrap_or(0) + v.as_u64().unwrap_or(0);
            map.insert(k.clone(), serde_json::json!(n));
        }
    }
    serde_json::Value::Object(map)
}

/// Compute the insights for two sessions plus the outcome changes between
/// them: which (trimmed, masked) command texts newly fail or newly pass
/// in `b`.
pub fn compare_insights(
    a: &Session,
    b: &Session,
    opts: &InsightsOptions,
) -> Result<CompareInsights> {
    let a2 = analyze_session(a, opts)?;
    let b2 = analyze_session(b, opts)?;
    Ok(compare_analyzed(a2, b2, opts))
}

/// Compare two sessions that were already analyzed (each from one event
/// snapshot), so nothing is read twice.
pub fn compare_analyzed(
    a: (SessionInsights, BTreeMap<String, i32>),
    b: (SessionInsights, BTreeMap<String, i32>),
    opts: &InsightsOptions,
) -> CompareInsights {
    let (ai, ra) = a;
    let (bi, rb) = b;
    let mut newly_failed = Vec::new();
    let mut now_passing = Vec::new();
    for (text, code_b) in &rb {
        // -1 is "unknown", not a failure: only a known nonzero status
        // counts, in both directions (session_insights agrees).
        if *code_b > 0
            && let Some(code_a) = ra.get(text)
            && *code_a == 0
        {
            newly_failed.push(text.clone());
        } else if *code_b == 0
            && let Some(code_a) = ra.get(text)
            && *code_a > 0
        {
            now_passing.push(text.clone());
        }
    }
    // Mask the command texts and sort for determinism.
    let mut summary = RedactionSummary::new(opts.secrets);
    let mut mask = |v: &mut Vec<String>| {
        for s in v.iter_mut() {
            *s = apply_secret_policy(s, opts.secrets, &mut summary);
        }
        v.sort();
        v.dedup();
    };
    mask(&mut newly_failed);
    mask(&mut now_passing);
    let detections = merge_detections(
        &merge_detections(&ai.detections, &bi.detections),
        &summary.by_rule_json(),
    );
    CompareInsights { a: ai, b: bi, newly_failed, now_passing, detections }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Meta, Mode};
    use crate::session::{new_session_id, now_unix_ms};

    fn make_session(commands: &[(i32, &str)]) -> (Session, String) {
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: false,
            pane_target: None,
            duration_ms: None,
            title: None,
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&m).unwrap();
        let id = s.id().to_string();
        let mut t = 0u64;
        for (i, (code, cmd)) in commands.iter().enumerate() {
            t += 1000;
            s.append_event(&Event::Command {
                at_ms: t,
                seq: (i as u64) + 1,
                exit_code: *code,
                command: cmd.to_string(),
            })
            .unwrap();
        }
        s.append_event(&Event::SessionEnd { at_ms: t + 500, reason: "test".into() }).unwrap();
        (s, id)
    }

    #[test]
    fn insights_are_computed_deterministically() {
        let (s, id) = make_session(&[
            (0, "ls"),
            (0, "ls"),
            (1, "make"),
            (1, "make"),
            (-1, "unknown-cmd"),
            (0, "echo ok"),
        ]);
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        assert_eq!(ins.total_commands, 6);
        assert_eq!(ins.succeeded, 3);
        assert_eq!(ins.failed, 2);
        assert_eq!(ins.unknown, 1);
        // Success rate is over known outcomes: 3 / (3 + 2) = 0.6.
        assert!((ins.success_rate - 0.6).abs() < 1e-9, "got {}", ins.success_rate);
        // Repeated failure: `make` failed twice.
        assert_eq!(ins.repeated_failures.len(), 1);
        assert_eq!(ins.repeated_failures[0].command, "make");
        assert_eq!(ins.repeated_failures[0].failures, 2);
        // The longest commands are the ones before the end event.
        assert!(!ins.longest.is_empty());
        for o in &ins.outcomes {
            assert!(o.seq >= 1, "outcomes carry sequence numbers");
        }
        // The JSON schema is stable and versioned.
        let v = ins.to_json();
        assert_eq!(v["schema"], "screendoc-insights-v1");
        assert!(v.get("success_rate").is_some());
        s.remove().ok();
        let _ = id;
    }

    #[test]
    fn missing_events_yield_an_empty_result_not_an_error() {
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: Some("bash".into()),
            cwd: None,
            mode: Mode::Wrapper,
            video: false,
            pane_target: None,
            duration_ms: None,
            title: None,
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&m).unwrap();
        // No command events at all.
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        assert_eq!(ins.total_commands, 0);
        assert_eq!(ins.success_rate, 0.0);
        assert!(ins.repeated_failures.is_empty());
        assert!(ins.longest.is_empty());
        s.remove().ok();
    }

    #[test]
    fn compare_detects_newly_failed_and_now_passing() {
        // `a` fails on build, `b` fixes it and breaks test.
        let (a, _) = make_session(&[(0, "compile"), (1, "build"), (0, "test")]);
        let (b, _) = make_session(&[(0, "compile"), (0, "build"), (1, "test")]);
        let cmp = compare_insights(&a, &b, &InsightsOptions::default()).unwrap();
        assert!(
            cmp.newly_failed.iter().any(|c| c.contains("test")),
            "test broke in b: {:?}",
            cmp.newly_failed
        );
        assert!(
            cmp.now_passing.iter().any(|c| c.contains("build")),
            "build was fixed in b: {:?}",
            cmp.now_passing
        );
        let j = cmp.to_json();
        assert_eq!(j["schema"], "screendoc-insights-compare-v1");
        assert!(
            j["newly_failed"].as_array().is_some_and(|a| !a.is_empty()),
            "the JSON carries the same comparison"
        );
        assert_eq!(j["a"]["schema"], "screendoc-insights-v1");
        a.remove().ok();
        b.remove().ok();
    }

    #[test]
    fn the_last_command_is_not_bounded_by_itself() {
        // A log that ends with a command (no later event): its runtime is
        // unknown, never a fabricated zero.
        let m = Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: now_unix_ms(),
            shell: None,
            cwd: None,
            mode: Mode::Wrapper,
            video: false,
            pane_target: None,
            duration_ms: None,
            title: None,
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&m).unwrap();
        s.append_event(&Event::Command {
            at_ms: 100,
            seq: 1,
            exit_code: 0,
            command: "only-command".into(),
        })
        .unwrap();
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        assert!(
            ins.longest.is_empty(),
            "no later event exists, so no runtime is claimed: {:?}",
            ins.longest
        );
        s.remove().ok();
    }

    #[test]
    fn a_recorded_start_chapter_bounds_the_runtime() {
        let (s, _) = make_session(&[(0, "build")]);
        // The split-marker shape: an Auto chapter at the start, the command
        // at its completion.
        s.append_event(&Event::Chapter {
            at_ms: 100,
            title: "build".into(),
            source: ChapterSource::Auto,
        })
        .unwrap();
        s.append_event(&Event::Command {
            at_ms: 1500,
            seq: 2,
            exit_code: 0,
            command: "build".into(),
        })
        .unwrap();
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        let o = ins.outcomes.iter().rev().find(|o| o.command == "build").unwrap();
        assert_eq!(o.estimated_duration_ms, Some(1400), "completion - recorded start");
        s.remove().ok();
    }

    #[test]
    fn comparison_treats_unknown_exits_as_unknown() {
        let (a, _) = make_session(&[(0, "build")]);
        let (b, _) = make_session(&[(-1, "build")]);
        let cmp = compare_insights(&a, &b, &InsightsOptions::default()).unwrap();
        assert!(cmp.newly_failed.is_empty(), "unknown is not failed: {:?}", cmp.newly_failed);
        let cmp = compare_insights(&b, &a, &InsightsOptions::default()).unwrap();
        assert!(cmp.now_passing.is_empty(), "unknown is not passing: {:?}", cmp.now_passing);
        a.remove().ok();
        b.remove().ok();
    }

    /// The JSON schema is a public contract: its key set must not drift
    /// silently.
    #[test]
    fn the_json_contract_is_stable() {
        let (s, _) = make_session(&[(0, "ls"), (1, "make")]);
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        let j = ins.to_json();
        let mut keys: Vec<String> = j.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "detections",
                "duration_ms",
                "failed",
                "longest",
                "outcomes",
                "repeated_failures",
                "schema",
                "session",
                "succeeded",
                "success_rate",
                "total_commands",
                "unknown",
            ]
        );
        assert_eq!(j["schema"], "screendoc-insights-v1");
        s.remove().ok();
    }

    #[test]
    fn command_text_is_masked_in_emitted_fields() {
        let secret = "ghp_abcdefghijklmnopqrstuvwx";
        let (s, _) = make_session(&[(1, &format!("deploy {secret}"))]);
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        // Every emitted command text must not carry the raw secret.
        for o in &ins.outcomes {
            assert!(!o.command.contains(secret), "outcomes: {}", o.command);
        }
        s.remove().ok();
    }

    #[test]
    fn large_session_stays_linear() {
        let n = 5000u64;
        let cmds: Vec<(i32, String)> = (0..n).map(|i| (0, format!("cmd-{i}"))).collect();
        let (s, _) = make_session(&cmds.iter().map(|(c, t)| (*c, t.as_str())).collect::<Vec<_>>());
        let start = std::time::Instant::now();
        let ins = session_insights(&s, &InsightsOptions::default()).unwrap();
        assert_eq!(ins.total_commands, n as usize);
        // 5000 command events is a modest size; this must stay fast.
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "too slow");
        s.remove().ok();
    }
}
