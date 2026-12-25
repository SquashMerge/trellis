//! #1744: nothing a release build serves or prints names a tool that 0.3 removed.

use std::{collections::BTreeSet, fs, path::Path, process::Command};

const REMOVED: [&str; 15] = [
    "trellis_workspace_describe",
    "trellis_find_symbols",
    "trellis_search_symbols",
    "trellis_declaration",
    "trellis_outgoing_calls",
    "trellis_incoming_calls",
    "trellis_read_source",
    "trellis_call_graph",
    "trellis_references",
    "trellis_rules_check",
    "trellis_rules_explain",
    "trellis_endpoints",
    "trellis_rules_diff",
    "trellis_rules_for",
    "trellis_metrics",
];

/// Where the names may still stand: Explore's answer to one of them as a target, and the older
/// tools' own code, which only a `test-support` build can reach. #1903 empties the second part.
const ALLOWED: [&str; 17] = [
    "src/mcp/explore/lookup_failure.rs",
    "src/mcp/architecture.rs",
    "src/mcp/catalog.rs",
    "src/mcp/endpoints_entry.json",
    "src/mcp/explore.rs",
    "src/mcp/explore/read.rs",
    "src/mcp/metrics.rs",
    "src/mcp/metrics_entry.json",
    "src/mcp/projection.rs",
    "src/mcp/readers.rs",
    "src/mcp/rules_diff_entry.json",
    "src/mcp/rules_for_entry.json",
    "src/mcp/show.rs",
    "src/mcp/show_target.rs",
    "src/mcp/target_search.rs",
    "src/mcp/tools.rs",
    "src/mcp/mod.rs",
];

fn names_a_removed_tool(line: &str) -> bool {
    REMOVED.iter().any(|name| {
        line.match_indices(name).any(|(at, _)| {
            !line[at + name.len()..].starts_with(|c: char| c == '_' || c.is_ascii_alphanumeric())
        })
    })
}

/// The lines of a Rust file that are neither comments nor in an inline test module. `help` keeps
/// the `///` lines, which clap prints as a command's `--help`.
fn served(text: &str, help: bool) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut inside: Option<String> = None;
    let mut test_item = false;
    for line in text.lines() {
        let code = line.trim_start();
        if let Some(end) = &inside {
            if line == end {
                inside = None;
            }
            continue;
        }
        if test_item && code.contains("mod ") && line.ends_with('{') {
            inside = Some(format!("{}}}", &line[..line.len() - code.len()]));
        } else if !code.starts_with("//") || (help && code.starts_with("///")) {
            lines.push(line);
        }
        test_item = code.starts_with("#[cfg(test)]") || (test_item && code.starts_with("#["));
    }
    lines
}

fn scan(root: &Path, directory: &Path, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.is_dir() {
            if name != "tests" && name != "node_modules" {
                scan(root, &path, found);
            }
            continue;
        }
        if name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        // An image or a font names no tool.
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let file = path.strip_prefix(root).unwrap().to_str().unwrap();
        let lines = if name.ends_with(".rs") {
            served(&text, file == "src/main.rs" || file.starts_with("src/cli/"))
        } else {
            text.lines().collect()
        };
        if lines.into_iter().any(names_a_removed_tool) {
            found.insert(file.into());
        }
    }
}

#[test]
fn no_served_text_names_a_removed_tool() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = BTreeSet::new();
    for directory in ["src", "skills", "web"] {
        scan(root, &root.join(directory), &mut found);
    }
    let allowed: BTreeSet<String> = ALLOWED.iter().map(|&file| file.into()).collect();
    assert_eq!(found, allowed, "found on the left, allowed on the right");
}

#[test]
fn the_scan_reads_code_and_skips_comments_and_test_modules() {
    let text = "// trellis_metrics\nconst A: &str = \"trellis_metrics\";\n#[cfg(test)]\nfn x() {}\n\
                #[cfg(test)]\nmod one {\n    const B: &str = \"trellis_references\";\n}\nconst C: u8 = 0;\n";
    let lines = served(text, false);
    assert_eq!(
        lines
            .iter()
            .filter(|line| names_a_removed_tool(line))
            .count(),
        1
    );
    assert!(lines.contains(&"const C: u8 = 0;"));
    assert!(!names_a_removed_tool("trellis_metrics_total"));
    let help = "/// Same as trellis_metrics\n// trellis_metrics\n//! trellis_metrics\nstruct A;\n";
    assert_eq!(served(help, false), ["struct A;"]);
    assert_eq!(
        served(help, true),
        ["/// Same as trellis_metrics", "struct A;"]
    );
}

/// An older entry can have `--tools`: the refusal says what to do, with a value or without one.
/// `events pending` lost the option too, and has the plain usage error.
#[test]
fn the_removed_tools_option_is_refused() {
    for arguments in [
        &["mcp", "--tools", "default"][..],
        &["mcp", "--tools"],
        &["events", "pending", "--session", "s", "--tools", "default"],
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")))
            .env("HOME", home.path())
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .args(arguments)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {error}");
        assert!(error.contains("--tools"), "{arguments:?}: {error}");
        assert_eq!(
            error.contains("trellis install"),
            arguments[0] == "mcp",
            "{arguments:?}: {error}"
        );
        assert!(output.stdout.is_empty());
    }
}
