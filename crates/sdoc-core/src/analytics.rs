//! Session analytics: metrics derived from the stored event log and cast.
//!
//! Everything is computed locally from the session's own files; nothing is
//! sent anywhere. The event log is processed line by line (only counters
//! are kept), so large sessions do not cost large memory. Metrics that
//! cannot be estimated from the available data are `None` and explained
//! in [`Analytics::notes`].

use std::collections::BTreeMap;

use crate::err::Result;
use crate::event::Event;
use crate::session::Session;

/// One activity interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// Interval start, milliseconds since session start.
    pub start_ms: u64,
    /// Commands that started in this interval.
    pub commands: usize,
    /// Terminal output chunks in this interval.
    pub output_chunks: usize,
}

/// Metrics for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analytics {
    /// Session id.
    pub session: String,
    /// Recorded duration, when known.
    pub duration_ms: Option<u64>,
    /// Number of command events.
    pub commands: usize,
    /// Commands that exited non-zero.
    pub failed_commands: usize,
    /// Exit-code distribution, sorted by code.
    pub exit_codes: Vec<(i32, usize)>,
    /// Estimated idle time: the sum of gaps between terminal output
    /// chunks longer than [`Self::idle_threshold_ms`]. `None` without a
    /// cast.
    pub idle_ms: Option<u64>,
    /// Gap length above which time counts as idle.
    pub idle_threshold_ms: u64,
    /// Most frequent command programs (top 5, count desc then name).
    pub top_commands: Vec<(String, usize)>,
    /// Activity per interval.
    pub activity: Vec<Activity>,
    /// The interval width used by [`Self::activity`].
    pub activity_interval_ms: u64,
    /// What was unavailable or adjusted, and why.
    pub notes: Vec<String>,
}

impl Analytics {
    /// Convert to the documented JSON object.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "session": self.session,
            "duration_ms": self.duration_ms,
            "commands": self.commands,
            "failed_commands": self.failed_commands,
            "exit_codes": self.exit_codes.iter().map(|(c, n)| serde_json::json!({"code": c, "count": n})).collect::<Vec<_>>(),
            "idle_ms": self.idle_ms,
            "idle_threshold_ms": self.idle_threshold_ms,
            "top_commands": self.top_commands.iter().map(|(c, n)| serde_json::json!({"command": c, "count": n})).collect::<Vec<_>>(),
            "activity_interval_ms": self.activity_interval_ms,
            "activity": self.activity.iter().map(|a| serde_json::json!({
                "start_ms": a.start_ms, "commands": a.commands, "output_chunks": a.output_chunks
            })).collect::<Vec<_>>(),
            "notes": self.notes,
        })
    }
}

/// Analytics options.
#[derive(Debug, Clone)]
pub struct AnalyticsOptions {
    /// Requested activity interval width (may be widened for very long
    /// sessions).
    pub interval_ms: u64,
    /// Gap above which output pause counts as idle.
    pub idle_threshold_ms: u64,
}

impl Default for AnalyticsOptions {
    fn default() -> Self {
        Self { interval_ms: 10_000, idle_threshold_ms: 2_000 }
    }
}

/// Maximum number of activity intervals kept (bounds memory on very long
/// sessions; the interval is widened instead).
const MAX_INTERVALS: usize = 1000;

/// Compute analytics for `session`.
pub fn analyze(session: &Session, opts: &AnalyticsOptions) -> Result<Analytics> {
    let meta = session.read_meta()?;
    let mut notes = Vec::new();

    // Event log, line by line: only counters are kept.
    let mut commands = 0usize;
    let mut failed = 0usize;
    let mut exit_codes: BTreeMap<i32, usize> = BTreeMap::new();
    let mut programs: BTreeMap<String, usize> = BTreeMap::new();
    let mut command_times: Vec<u64> = Vec::new();
    let mut max_event_ms = 0u64;
    let mut bad_lines = 0usize;
    let events_text = session.read_events_text()?;
    for line in events_text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Event>(line) {
            Ok(Event::Command { at_ms, exit_code, command, .. }) => {
                commands += 1;
                // -1 means "unknown", which is not a failure.
                if exit_code > 0 {
                    failed += 1;
                }
                *exit_codes.entry(exit_code).or_default() += 1;
                let program = command.split_whitespace().next().unwrap_or("").to_string();
                if !program.is_empty() {
                    *programs.entry(program).or_default() += 1;
                }
                command_times.push(at_ms);
                max_event_ms = max_event_ms.max(at_ms);
            }
            Ok(ev) => max_event_ms = max_event_ms.max(ev.at_ms()),
            Err(_) => bad_lines += 1,
        }
    }
    if bad_lines > 0 {
        notes.push(format!("{bad_lines} malformed event line(s) were skipped"));
    }

    let mut top_commands: Vec<(String, usize)> = programs.into_iter().collect();
    top_commands.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_commands.truncate(5);

    // Cast, line by line: idle gaps and output activity.
    let cast_text = session.read_cast_text()?;
    let mut last_t: Option<f64> = None;
    let mut idle_ms = 0u64;
    let mut output_times: Vec<u64> = Vec::new();
    let mut cast_end_ms = 0u64;
    let mut have_cast = false;
    for line in cast_text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        let Some(arr) = v.as_array() else {
            continue;
        };
        // asciinema v2 allows the time as a number or a numeric string
        // (screendoc writes `"0.002"`).
        let Some(t) = arr.first().and_then(|t| match t {
            serde_json::Value::Number(n) => n.as_f64(),
            serde_json::Value::String(s) => s.parse::<f64>().ok(),
            _ => None,
        }) else {
            continue;
        };
        let ty = arr.get(1).and_then(|t| t.as_str()).unwrap_or("");
        if !matches!(ty, "o" | "i" | "r") {
            continue;
        }
        have_cast = true;
        cast_end_ms = cast_end_ms.max((t * 1000.0).round() as u64);
        if ty == "o" || ty == "i" {
            output_times.push((t * 1000.0).round() as u64);
            if let Some(prev) = last_t {
                let gap = ((t - prev) * 1000.0).round().max(0.0) as u64;
                if gap > opts.idle_threshold_ms {
                    idle_ms += gap;
                }
            }
            last_t = Some(t);
        }
    }
    let idle = if have_cast {
        Some(idle_ms)
    } else {
        notes.push("no terminal output in the cast; idle time is unavailable".into());
        None
    };
    let duration = meta.duration_ms.or(if have_cast || max_event_ms > 0 {
        Some(max_event_ms.max(cast_end_ms))
    } else {
        None
    });
    if duration.is_none() {
        notes.push("session duration is unknown (not finalized and no timestamps)".into());
    }

    // Activity bins, widened if the session would need too many.
    let span = duration.unwrap_or(0);
    let mut interval = opts.interval_ms.max(1);
    if span / interval > MAX_INTERVALS as u64 {
        interval = span.div_ceil(MAX_INTERVALS as u64).max(1);
        notes.push(format!("activity interval widened to {} to bound memory", fmt_ms(interval)));
    }
    let bins = (span / interval + 1) as usize;
    let mut activity = vec![Activity { start_ms: 0, commands: 0, output_chunks: 0 }; bins];
    for a in &mut activity {
        a.start_ms = 0;
    }
    for (i, a) in activity.iter_mut().enumerate() {
        a.start_ms = i as u64 * interval;
    }
    for t in command_times {
        let i = ((t / interval) as usize).min(bins - 1);
        activity[i].commands += 1;
    }
    for t in output_times {
        let i = ((t / interval) as usize).min(bins - 1);
        activity[i].output_chunks += 1;
    }

    Ok(Analytics {
        session: session.id().to_string(),
        duration_ms: duration,
        commands,
        failed_commands: failed,
        exit_codes: exit_codes.into_iter().collect(),
        idle_ms: idle,
        idle_threshold_ms: opts.idle_threshold_ms,
        top_commands,
        activity,
        activity_interval_ms: interval,
        notes,
    })
}

fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}s", s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Meta;

    fn meta() -> Meta {
        Meta {
            id: crate::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: 0,
            shell: Some("bash".into()),
            cwd: None,
            mode: crate::event::Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: Some(60_000),
            title: None,
            group: None,
            event_schema: None,
            git: None,
        }
    }

    fn cmd(seq: u64, at_ms: u64, code: i32, command: &str) -> Event {
        Event::Command { at_ms, seq, exit_code: code, command: command.into() }
    }

    #[test]
    fn counts_commands_failures_and_distribution() -> Result<()> {
        let s = Session::create(&meta())?;
        for (i, (code, c)) in
            [(0, "cargo test"), (0, "cargo build"), (1, "cargo test"), (127, "nope")]
                .iter()
                .enumerate()
        {
            s.append_event(&cmd(i as u64 + 1, i as u64 * 1000, *code, c))?;
        }
        let a = analyze(&s, &AnalyticsOptions::default())?;
        assert_eq!(a.commands, 4);
        assert_eq!(a.failed_commands, 2);
        assert_eq!(a.exit_codes, vec![(0, 2), (1, 1), (127, 1)]);
        assert_eq!(a.top_commands, vec![("cargo".to_string(), 3), ("nope".to_string(), 1)]);
        assert_eq!(a.duration_ms, Some(60_000));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn estimates_idle_time_from_cast_gaps() -> Result<()> {
        let s = Session::create(&meta())?;
        // 0s, 0.5s, then a 10s pause, then 10.5s: one 10s idle gap.
        // String timestamps: the format the cast writer actually emits.
        s.write_cast_text(
            "{\"version\":2,\"width\":80,\"height\":24}\n\
             [\"0.000\", \"o\", \"a\"]\n[\"0.500\", \"o\", \"b\"]\n[\"10.500\", \"o\", \"c\"]\n[\"11.000\", \"o\", \"d\"]\n",
        )?;
        let a = analyze(&s, &AnalyticsOptions::default())?;
        assert_eq!(a.idle_ms, Some(10_000));
        assert_eq!(a.idle_threshold_ms, 2000);
        s.remove()?;
        Ok(())
    }

    #[test]
    fn activity_is_binned_and_bounded() -> Result<()> {
        let s = Session::create(&meta())?;
        for i in 0..25u64 {
            s.append_event(&cmd(i + 1, i * 1000, 0, "echo"))?;
        }
        let a = analyze(&s, &AnalyticsOptions { interval_ms: 10_000, idle_threshold_ms: 2000 })?;
        assert_eq!(a.activity_interval_ms, 10_000);
        assert_eq!(a.activity.len(), 7); // ceil(60s / 10s) + 1
        assert_eq!(a.activity[0].commands, 10);
        assert_eq!(a.activity[1].commands, 10);
        assert_eq!(a.activity[2].commands, 5);
        // A tiny interval on a long session is widened, not materialized.
        let a = analyze(&s, &AnalyticsOptions { interval_ms: 1, idle_threshold_ms: 2000 })?;
        assert!(a.activity.len() <= MAX_INTERVALS + 1);
        assert!(a.notes.iter().any(|n| n.contains("widened")));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn unavailable_estimates_are_labelled() -> Result<()> {
        let mut m = meta();
        m.duration_ms = None;
        let s = Session::create(&m)?;
        let a = analyze(&s, &AnalyticsOptions::default())?;
        assert_eq!(a.idle_ms, None);
        assert!(a.notes.iter().any(|n| n.contains("idle")));
        s.remove()?;
        Ok(())
    }

    #[test]
    fn json_has_documented_fields() -> Result<()> {
        let s = Session::create(&meta())?;
        s.append_event(&cmd(1, 0, 0, "ls"))?;
        let v = analyze(&s, &AnalyticsOptions::default())?.to_json();
        for k in [
            "session",
            "duration_ms",
            "commands",
            "failed_commands",
            "exit_codes",
            "idle_ms",
            "idle_threshold_ms",
            "top_commands",
            "activity_interval_ms",
            "activity",
            "notes",
        ] {
            assert!(v.get(k).is_some(), "missing {k}");
        }
        assert_eq!(v["commands"], 1);
        assert_eq!(v["exit_codes"][0], serde_json::json!({"code": 0, "count": 1}));
        s.remove()?;
        Ok(())
    }
}
