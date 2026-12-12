//! Deterministic comparison of two sessions.
//!
//! The comparison reads only the stored text (event logs and cast), never
//! rendered artifacts, and normalizes before comparing so that cosmetic
//! differences do not count as changes.
//!
//! Documented normalization rules:
//! - ANSI/VT escape sequences are stripped, carriage-return overwrites are
//!   resolved to the last version, and whitespace runs collapse to one space.
//! - Command text is trimmed; empty lines are dropped.
//! - With [`CompareOptions::ignore_volatile`], volatile tokens are replaced
//!   by `<volatile>`: durations (`12ms`, `1.5s`), sizes (`3 KB`), hex
//!   addresses, UUIDs and decimal numbers followed by a unit.
//! - Timestamps (`at_ms`, cast times) are never compared.
//!
//! Every emitted line is passed through the configured secret policy
//! (masked by default) before it is returned, so comparison output is safe
//! to share.

use std::collections::HashMap;

use crate::err::Result;
use crate::event::Event;
use crate::redact::{RedactionSummary, SecretPolicy, apply_secret_policy, strip_ansi};
use crate::session::Session;

/// Comparison options.
#[derive(Debug, Clone)]
pub struct CompareOptions {
    /// Compare normalized terminal output as well as commands.
    pub compare_output: bool,
    /// Replace volatile tokens (durations, sizes, hashes, uuids, …).
    pub ignore_volatile: bool,
    /// Secret policy applied to every emitted line.
    pub secrets: SecretPolicy,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self { compare_output: false, ignore_volatile: false, secrets: SecretPolicy::Mask }
    }
}

/// Which side a line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffTag {
    /// Present in both (in order).
    Same,
    /// Only in the first session.
    OnlyA,
    /// Only in the second session.
    OnlyB,
}

impl DiffTag {
    /// Single-character marker (` `, `-`, `+`).
    pub fn marker(self) -> char {
        match self {
            Self::Same => ' ',
            Self::OnlyA => '-',
            Self::OnlyB => '+',
        }
    }
}

/// One line of the comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Which side.
    pub tag: DiffTag,
    /// Normalized (and policy-masked) text.
    pub text: String,
}

/// Command-level comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandComparison {
    /// Commands only in the first session, in order.
    pub only_a: Vec<String>,
    /// Commands only in the second session, in order.
    pub only_b: Vec<String>,
    /// Number of commands matched in both.
    pub common: usize,
}

/// The result of comparing two sessions.
#[derive(Debug, Clone)]
pub struct Comparison {
    /// First session id.
    pub a: String,
    /// Second session id.
    pub b: String,
    /// Command differences.
    pub commands: CommandComparison,
    /// Output line diff (empty unless requested).
    pub output: Vec<DiffLine>,
    /// Output line counts.
    pub output_summary: OutputSummary,
    /// Normalization / limitation notes.
    pub notes: Vec<String>,
    /// Redaction outcome for the emitted text.
    pub redaction: RedactionSummary,
}

/// Output line counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutputSummary {
    /// Lines identical on both sides.
    pub same: usize,
    /// Lines only in the first session.
    pub only_a: usize,
    /// Lines only in the second session.
    pub only_b: usize,
}

impl Comparison {
    /// Whether the compared aspects are identical.
    pub fn identical(&self) -> bool {
        self.commands.only_a.is_empty()
            && self.commands.only_b.is_empty()
            && self.output_summary.only_a == 0
            && self.output_summary.only_b == 0
    }

    /// The documented JSON form.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "a": self.a,
            "b": self.b,
            "identical": self.identical(),
            "commands": {
                "only_a": self.commands.only_a,
                "only_b": self.commands.only_b,
                "common": self.commands.common,
            },
            "output": {
                "compared": !self.output.is_empty() || self.output_summary != OutputSummary::default(),
                "same": self.output_summary.same,
                "only_a": self.output_summary.only_a,
                "only_b": self.output_summary.only_b,
                "lines": self.output.iter().map(|l| serde_json::json!({
                    "tag": match l.tag { DiffTag::Same => "same", DiffTag::OnlyA => "only_a", DiffTag::OnlyB => "only_b" },
                    "text": l.text,
                })).collect::<Vec<_>>(),
            },
            "notes": self.notes,
            "redaction": {
                "policy": self.redaction.policy.name(),
                "masked": self.redaction.total(),
                "by_rule": self.redaction.by_rule_json(),
            },
        })
    }
}

/// Upper bound on the diff matrix cells (bounds memory on huge sessions).
const MAX_DIFF_CELLS: usize = 4_000_000;

/// Compare two sessions.
pub fn compare(a: &Session, b: &Session, opts: &CompareOptions) -> Result<Comparison> {
    let mut red = RedactionSummary::new(opts.secrets);
    let mask = |t: &str, red: &mut RedactionSummary| apply_secret_policy(t, opts.secrets, red);

    let cmds_a = command_list(a)?;
    let cmds_b = command_list(b)?;
    let mut commands = CommandComparison::default();
    // Bound the diff matrix the same way as for output.
    let cmd_diff = if cmds_a.len().saturating_mul(cmds_b.len()) > MAX_DIFF_CELLS {
        multiset_diff(&cmds_a, &cmds_b)
    } else {
        lcs(&cmds_a, &cmds_b)
    };
    for line in cmd_diff {
        match line.tag {
            DiffTag::Same => commands.common += 1,
            // Command text can carry secrets: it goes through the policy
            // exactly like output lines.
            DiffTag::OnlyA => commands.only_a.push(mask(&line.text, &mut red)),
            DiffTag::OnlyB => commands.only_b.push(mask(&line.text, &mut red)),
        }
    }

    let mut out = Comparison {
        a: a.id().to_string(),
        b: b.id().to_string(),
        commands,
        output: Vec::new(),
        output_summary: OutputSummary::default(),
        notes: vec![
            "normalized: ANSI stripped, carriage returns resolved, whitespace collapsed"
                .to_string(),
        ],
        redaction: red,
    };

    if opts.compare_output {
        let la = output_lines(a)?;
        let lb = output_lines(b)?;
        let na: Vec<String> =
            la.iter().map(|l| normalize_output_line(l, opts.ignore_volatile)).collect();
        let nb: Vec<String> =
            lb.iter().map(|l| normalize_output_line(l, opts.ignore_volatile)).collect();
        if opts.ignore_volatile {
            out.notes.push("volatile tokens replaced with <volatile>".into());
        }
        let lines = if na.len().saturating_mul(nb.len()) > MAX_DIFF_CELLS {
            out.notes.push(format!(
                "output too large for a line diff ({}×{} lines); compared as multisets",
                na.len(),
                nb.len()
            ));
            multiset_diff(&na, &nb)
        } else {
            lcs(&na, &nb)
        };
        for line in lines {
            match line.tag {
                DiffTag::Same => out.output_summary.same += 1,
                DiffTag::OnlyA => out.output_summary.only_a += 1,
                DiffTag::OnlyB => out.output_summary.only_b += 1,
            }
            out.output.push(DiffLine { tag: line.tag, text: mask(&line.text, &mut out.redaction) });
        }
    }
    Ok(out)
}

/// A generic diff line over `String`.
struct LineDiff {
    tag: DiffTag,
    text: String,
}

/// Normalized command list of a session (tolerant of malformed lines).
fn command_list(s: &Session) -> Result<Vec<String>> {
    Ok(read_events(s)?
        .into_iter()
        .filter_map(|e| match e {
            Event::Command { command, .. } => Some(normalize_text(&command)),
            _ => None,
        })
        .collect())
}

/// Normalized output lines (printable text of o/i cast events).
fn output_lines(s: &Session) -> Result<Vec<String>> {
    let cast = s.read_cast_text()?;
    let parsed = crate::cast_read::parse_cast_text(&cast).unwrap_or_default();
    // Output arrives in arbitrary chunks: a logical line can span several
    // cast events, so buffer until a newline instead of comparing chunks.
    let mut lines = Vec::new();
    let mut pending = String::new();
    for e in parsed.events.iter().filter(|e| e.ty == "o" || e.ty == "i") {
        pending.push_str(&e.data);
        while let Some(i) = pending.find('\n') {
            let line: String = pending.drain(..=i).collect();
            lines.push(line.trim_end_matches(['\r', '\n']).to_string());
        }
    }
    if !pending.is_empty() {
        lines.push(pending);
    }
    Ok(lines)
}

fn read_events(s: &Session) -> Result<Vec<Event>> {
    let text = s.read_events_text()?;
    Ok(text.lines().filter_map(|l| serde_json::from_str(l.trim()).ok()).collect())
}

/// Strip escapes, resolve `\r` overwrites, collapse whitespace.
fn normalize_text(text: &str) -> String {
    let visible = text
        .split('\n')
        .map(|line| match line.rfind('\r') {
            Some(i) if i + 1 < line.len() => &line[i + 1..],
            Some(_) => {
                line.trim_end_matches('\r').rsplit('\r').find(|p| !p.is_empty()).unwrap_or("")
            }
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n");
    strip_ansi(&visible).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalize one output line, optionally replacing volatile tokens.
fn normalize_output_line(line: &str, ignore_volatile: bool) -> String {
    let mut s = normalize_text(line);
    if ignore_volatile {
        s = mask_volatile(&s);
    }
    s
}

/// Replace volatile tokens (deterministic, documented).
fn mask_volatile(s: &str) -> String {
    // Hex addresses, UUIDs, and number+unit tokens (durations, sizes).
    let re = regex::Regex::new(
        r"0x[0-9a-fA-F]+|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|\b\d+(?:\.\d+)?\s?(?:ns|µs|us|ms|s|m|h|B|KB|MB|GB|TB|KiB|MiB|GiB)\b",
    )
    .expect("volatile regex compiles");
    re.replace_all(s, "<volatile>").into_owned()
}

/// Longest common subsequence diff of two string slices.
///
/// Memory is O(n·m) but bounded by [`MAX_DIFF_CELLS`] at the call sites.
fn lcs(a: &[String], b: &[String]) -> Vec<LineDiff> {
    let (n, m) = (a.len(), b.len());
    // dp[i][j] = LCS length of a[i..] and b[j..]
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] =
                if a[i] == b[j] { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }
    let mut out = Vec::with_capacity(n.max(m));
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(LineDiff { tag: DiffTag::Same, text: a[i].clone() });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(LineDiff { tag: DiffTag::OnlyA, text: a[i].clone() });
            i += 1;
        } else {
            out.push(LineDiff { tag: DiffTag::OnlyB, text: b[j].clone() });
            j += 1;
        }
    }
    for x in &a[i..] {
        out.push(LineDiff { tag: DiffTag::OnlyA, text: x.clone() });
    }
    for x in &b[j..] {
        out.push(LineDiff { tag: DiffTag::OnlyB, text: x.clone() });
    }
    out
}

/// Order-preserving multiset diff for very large inputs.
fn multiset_diff(a: &[String], b: &[String]) -> Vec<LineDiff> {
    let count: HashMap<&String, isize> =
        b.iter().fold(HashMap::new(), |mut acc: HashMap<&String, isize>, l| {
            *acc.entry(l).or_default() += 1;
            acc
        });
    let mut remaining = count;
    let mut out = Vec::new();
    for l in a {
        match remaining.get_mut(l) {
            Some(n) if *n > 0 => {
                *n -= 1;
                out.push(LineDiff { tag: DiffTag::Same, text: l.clone() });
            }
            _ => out.push(LineDiff { tag: DiffTag::OnlyA, text: l.clone() }),
        }
    }
    let mut left: HashMap<&String, isize> = HashMap::new();
    for (l, n) in &remaining {
        if *n > 0 {
            left.insert(l, *n);
        }
    }
    for l in b {
        if let Some(n) = left.get_mut(l)
            && *n > 0
        {
            *n -= 1;
            out.push(LineDiff { tag: DiffTag::OnlyB, text: l.clone() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Meta, Mode};
    use crate::session::new_session_id;

    fn meta() -> Meta {
        Meta {
            id: new_session_id(),
            lifecycle: None,
            started_unix_ms: 0,
            shell: None,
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

    fn session(commands: &[(&str, i32)], cast: &str) -> Session {
        let s = Session::create(&meta()).unwrap();
        for (i, (c, code)) in commands.iter().enumerate() {
            s.append_event(&Event::Command {
                at_ms: i as u64,
                seq: i as u64 + 1,
                exit_code: *code,
                command: (*c).into(),
            })
            .unwrap();
        }
        s.write_cast_text(cast).unwrap();
        s
    }

    #[test]
    fn command_differences_are_identified() -> Result<()> {
        let a = session(&[("cargo build", 0), ("cargo test", 0)], "{\"version\":2}\n");
        let b = session(&[("cargo build", 0), ("cargo clippy", 0)], "{\"version\":2}\n");
        let c = compare(&a, &b, &CompareOptions::default())?;
        assert_eq!(c.commands.common, 1);
        assert_eq!(c.commands.only_a, vec!["cargo test"]);
        assert_eq!(c.commands.only_b, vec!["cargo clippy"]);
        assert!(!c.identical());
        // Deterministic: the same input gives the same result.
        let c2 = compare(&a, &b, &CompareOptions::default())?;
        assert_eq!(c.commands, c2.commands);
        assert_eq!(c.to_json(), c2.to_json());
        a.remove()?;
        b.remove()?;
        Ok(())
    }

    #[test]
    fn cosmetic_output_differences_are_normalized() -> Result<()> {
        let cast_a = "{\"version\":2}\n[0.0, \"o\", \"\\u001b[31mhello\\u001b[0m  world\\r\\n\"]\n";
        let cast_b = "{\"version\":2}\n[1.0, \"o\", \"hello world\\n\"]\n";
        let a = session(&[], cast_a);
        let b = session(&[], cast_b);
        let opts = CompareOptions { compare_output: true, ..Default::default() };
        let c = compare(&a, &b, &opts)?;
        assert!(c.identical(), "{:?}", c.output);
        assert_eq!(c.output_summary.same, 1, "one logical line on each side");
        a.remove()?;
        b.remove()?;
        Ok(())
    }

    #[test]
    fn volatile_tokens_can_be_ignored() -> Result<()> {
        let a = session(&[], "{\"version\":2}\n[0.0, \"o\", \"took 12ms at 0xdeadbeef\"]\n");
        let b = session(&[], "{\"version\":2}\n[0.0, \"o\", \"took 35ms at 0xcafe\"]\n");
        let strict = CompareOptions { compare_output: true, ..Default::default() };
        assert!(!compare(&a, &b, &strict)?.identical());
        let loose =
            CompareOptions { compare_output: true, ignore_volatile: true, ..Default::default() };
        assert!(compare(&a, &b, &loose)?.identical());
        a.remove()?;
        b.remove()?;
        Ok(())
    }

    #[test]
    fn sensitive_text_is_masked_before_output() -> Result<()> {
        let aws = "AKIAIOSFODNN7EXAMPLE";
        let a = session(&[], &format!("{{\"version\":2}}\n[0.0, \"o\", \"key {aws}\"]\n"));
        let b = session(&[], "{\"version\":2}\n[0.0, \"o\", \"key other\"]\n");
        let opts = CompareOptions { compare_output: true, ..Default::default() };
        let c = compare(&a, &b, &opts)?;
        for line in &c.output {
            assert!(!line.text.contains(aws), "leak: {}", line.text);
        }
        assert!(c.redaction.total() > 0);
        a.remove()?;
        b.remove()?;
        Ok(())
    }

    #[test]
    fn large_sessions_are_bounded() -> Result<()> {
        let many: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let cast =
            format!("{{\"version\":2}}\n[0.0, \"o\", {}]\n", serde_json::to_string(&many).unwrap());
        let a = session(&[], &cast);
        let b = session(&[], &cast);
        let opts = CompareOptions { compare_output: true, ..Default::default() };
        let c = compare(&a, &b, &opts)?;
        assert!(c.identical());
        a.remove()?;
        b.remove()?;
        Ok(())
    }
}
