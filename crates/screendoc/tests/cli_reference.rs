//! The CLI reference (`docs/cli-reference.md`) is generated from the parser
//! itself, so it cannot drift from the implementation.
//!
//! Regenerate after changing the CLI:
//!
//! ```sh
//! UPDATE_CLI_REF=1 cargo test -p screendoc --test cli_reference
//! ```
//!
//! CI runs the same test without the variable and fails when the committed
//! file is stale.

use clap::CommandFactory;
use screendoc::cli::Cli;

/// Format the whole CLI as Markdown by walking the clap command tree.
fn render_reference() -> String {
    let mut out = String::new();
    out.push_str(
        "<!-- Generated from the CLI parser by `crates/screendoc/tests/cli_reference.rs`.\n\
         Do not edit by hand: run `UPDATE_CLI_REF=1 cargo test -p screendoc --test cli_reference`. -->\n\n",
    );
    out.push_str("# CLI reference\n\n");
    out.push_str(&format!("screendoc {}\n\n", env!("CARGO_PKG_VERSION")));
    out.push_str(
        "Every command and option, generated from the parser itself. Configuration \
         is documented in [configuration.md](configuration.md); the stored format \
         in [event-schema.md](event-schema.md).\n\n",
    );
    let mut root = Cli::command();
    render_command(&mut root, "screendoc", 2, &mut out);
    out
}

fn render_command(cmd: &mut clap::Command, path: &str, level: usize, out: &mut String) {
    let hashes = "#".repeat(level.min(6));
    out.push_str(&format!("{hashes} `{path}`\n\n"));
    if let Some(about) = cmd.get_about() {
        out.push_str(&format!("{about}\n\n"));
    }
    let usage = cmd.render_usage().to_string();
    // clap renders subcommand usage without the binary/parent path.
    let usage = if let Some(parent) = path.rsplit_once(' ').map(|(p, _)| p) {
        usage.replacen("Usage: ", &format!("Usage: {parent} "), 1)
    } else {
        usage
    };
    out.push_str("```\n");
    out.push_str(usage.trim_end());
    out.push_str("\n```\n\n");

    let mut args: Vec<&clap::Arg> = cmd.get_arguments().filter(|a| !a.is_hide_set()).collect();
    args.sort_by_key(|a| a.get_id().to_string());
    if !args.is_empty() {
        out.push_str("Options and arguments:\n\n");
        for a in args {
            let mut names = Vec::new();
            if let Some(short) = a.get_short() {
                names.push(format!("-{short}"));
            }
            let mut long = a.get_long().map(|l| format!("--{l}")).unwrap_or_default();
            if a.get_action().takes_values() {
                let optional = a.get_num_args().is_some_and(|n| n.min_values() == 0);
                let vn = a
                    .get_value_names()
                    .and_then(|v| v.first())
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "VALUE".into());
                let shown = if optional { format!("[{vn}]") } else { format!("<{vn}>") };
                if !long.is_empty() {
                    long.push_str(&format!(" {shown}"));
                } else if let Some(first) = names.first_mut() {
                    *first = format!("{first} {shown}");
                }
            }
            if !long.is_empty() {
                names.push(long);
            }
            if names.is_empty() {
                let vn = a
                    .get_value_names()
                    .and_then(|v| v.first())
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| a.get_id().to_string());
                names.push(format!("<{vn}>"));
            }
            let help = a
                .get_help()
                .map(|h| h.to_string().split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            let mut line = format!("- `{}`", names.join(", "));
            if !help.is_empty() {
                line.push_str(&format!(": {help}"));
            }
            let defaults: Vec<String> =
                a.get_default_values().iter().map(|v| v.to_string_lossy().into_owned()).collect();
            if !defaults.is_empty() {
                line.push_str(&format!(" (default: `{}`)", defaults.join("`, `")));
            }
            let possible: Vec<String> = a
                .get_possible_values()
                .iter()
                .filter(|p| !p.is_hide_set())
                .map(|p| p.get_name().to_string())
                .collect();
            if !possible.is_empty() {
                line.push_str(&format!(" [values: {}]", possible.join(", ")));
            }
            out.push_str(&line);
            out.push('\n');
        }
        out.push('\n');
    }

    let mut names: Vec<String> = cmd
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(|c| c.get_name().to_string())
        .collect();
    names.sort();
    for name in names {
        if let Some(sub) = cmd.find_subcommand_mut(&name) {
            let p = format!("{path} {name}");
            render_command(sub, &p, level + 1, out);
        }
    }
}

/// The committed reference must match the parser (regenerate with
/// `UPDATE_CLI_REF=1`).
#[test]
fn cli_reference_is_current() {
    let generated = render_reference();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/cli-reference.md");
    if std::env::var_os("UPDATE_CLI_REF").is_some() {
        std::fs::write(path, &generated).expect("write docs/cli-reference.md");
        return;
    }
    let committed = std::fs::read_to_string(path).expect("docs/cli-reference.md exists");
    // A Windows checkout may have CRLF line endings; the generated text is LF.
    let committed = committed.replace("\r\n", "\n");
    assert_eq!(
        committed, generated,
        "docs/cli-reference.md is stale; run `UPDATE_CLI_REF=1 cargo test -p screendoc --test cli_reference`"
    );
}
