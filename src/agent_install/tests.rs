//! The install planner over a checked-in fixture corpus, with golden outputs and the
//! properties every fixture must keep (#1378):
//! - install run twice gives the same bytes as install run once;
//! - uninstall(install(F)) == F byte for byte, apart from the documented corner cases;
//! - bytes outside the inserted entry are unchanged (F is a subsequence of install(F));
//! - the result parses, and its value is F's plus the entry.
//!
//! Set `TRELLIS_BLESS_AGENT_INSTALL=1` to rewrite the goldens, then review them.
use super::*;
use std::fs;

const TRELLIS: &str = "/opt/trellis/bin/trellis";
const CHECKOUT: &str = "/work/repo";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent-install")
}

fn args() -> Vec<String> {
    mcp_args(Some(Path::new(CHECKOUT)))
}

/// One fixture kind: a file format and the edit install makes to it.
struct FixtureKind {
    dir: &'static str,
    /// Input directories, besides `dir` itself.
    also: &'static [&'static str],
    edit: Edit,
}

fn kinds() -> Vec<FixtureKind> {
    let trellis = TRELLIS.to_owned();
    let stdio = json!({"type": "stdio", "command": trellis, "args": args()});
    let mut opencode = vec![trellis.clone()];
    opencode.extend(args());
    let hook = hooks::handler(
        &hooks::events_command(
            Path::new(TRELLIS),
            hooks::Workspace::Path(Path::new(CHECKOUT)),
        ),
        hooks::TIMEOUT_SECS,
    );
    let grade = hooks::handler(
        &hooks::grade_command(
            Path::new(TRELLIS),
            Client::Claude,
            hooks::Workspace::Path(Path::new(CHECKOUT)),
            false,
        ),
        hooks::GRADE_STOP_TIMEOUT_SECS,
    );
    let grade_codex = hooks::handler(
        &hooks::grade_command(
            Path::new(TRELLIS),
            Client::Codex,
            hooks::Workspace::Cwd,
            true,
        ),
        hooks::GRADE_STOP_TIMEOUT_SECS,
    );
    vec![
        FixtureKind {
            dir: "mcp-json",
            also: &[],
            edit: Edit::JsonServer {
                container: vec!["mcpServers"],
                value: stdio.clone(),
            },
        },
        FixtureKind {
            dir: "vscode-json",
            also: &["mcp-json"],
            edit: Edit::JsonServer {
                container: vec!["servers"],
                value: stdio,
            },
        },
        FixtureKind {
            dir: "opencode-json",
            also: &["mcp-json"],
            edit: Edit::JsonServer {
                container: vec!["mcp", "servers"],
                value: json!({"type": "local", "command": opencode}),
            },
        },
        FixtureKind {
            dir: "hooks-json",
            also: &[],
            edit: Edit::JsonHook {
                kind: hooks::Hook::Events,
                event: "UserPromptSubmit",
                hook: hook.clone(),
                retained: None,
            },
        },
        FixtureKind {
            dir: "codex-toml",
            also: &[],
            edit: Edit::TomlServer {
                command: trellis,
                args: args(),
            },
        },
        FixtureKind {
            dir: "codex-toml-hooks",
            also: &[],
            edit: Edit::TomlHook {
                kind: hooks::Hook::Events,
                event: "UserPromptSubmit",
                hook: hook.clone(),
                retained: None,
            },
        },
        // #1375: the grade hook's stop handler, over the same inputs, beside a user's own
        // `Stop` groups.
        FixtureKind {
            dir: "grade-hooks-json",
            also: &["hooks-json"],
            edit: Edit::JsonHook {
                kind: hooks::Hook::Grade,
                event: "Stop",
                hook: grade,
                retained: None,
            },
        },
        FixtureKind {
            dir: "grade-codex-toml-hooks",
            also: &["codex-toml-hooks"],
            edit: Edit::TomlHook {
                kind: hooks::Hook::Grade,
                event: "Stop",
                hook: grade_codex,
                retained: None,
            },
        },
        FixtureKind {
            dir: "agents-md",
            also: &[],
            edit: Edit::Block {
                content: block::tools_content(false),
            },
        },
    ]
}

fn inputs(kind: &FixtureKind) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for dir in std::iter::once(kind.dir).chain(kind.also.iter().copied()) {
        let mut names: Vec<_> = fs::read_dir(fixtures().join(dir))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.is_file() && !path.file_name().unwrap().to_string_lossy().starts_with('.')
            })
            .collect();
        names.sort();
        for path in names {
            let name = format!("{dir}-{}", path.file_name().unwrap().to_string_lossy());
            out.push((name, String::from_utf8(fs::read(&path).unwrap()).unwrap()));
        }
    }
    out
}

fn is_subsequence(small: &str, big: &str) -> bool {
    let mut big = big.bytes();
    small.bytes().all(|byte| big.any(|other| other == byte))
}

fn value_of(edit: &Edit, text: &str) -> Value {
    match edit.format() {
        Format::Json => json_text_value(text).unwrap(),
        Format::Toml => toml_ops::value(text).unwrap(),
        Format::Markdown => Value::Null,
    }
}

/// The value with install's entry added.
fn with_entry(edit: &Edit, mut value: Value) -> Value {
    match edit {
        Edit::JsonServer {
            container,
            value: entry,
        } => {
            let mut at = &mut value;
            for key in container {
                at = at
                    .as_object_mut()
                    .unwrap()
                    .entry(*key)
                    .or_insert_with(|| json!({}));
            }
            at.as_object_mut()
                .unwrap()
                .insert("trellis".into(), entry.clone());
        }
        Edit::TomlServer { command, args } => {
            value
                .as_object_mut()
                .unwrap()
                .entry("mcp_servers")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap()
                .insert("trellis".into(), toml_ops::server_value(command, args));
        }
        Edit::JsonHook {
            kind, event, hook, ..
        } => {
            let groups = value
                .as_object_mut()
                .unwrap()
                .entry("hooks")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap()
                .entry(*event)
                .or_insert_with(|| json!([]));
            let list = groups.as_array_mut().unwrap();
            match hooks::find(list, kind.marker()) {
                Some((group, handler)) => list[group]["hooks"][handler] = hook.clone(),
                None => list.push(json!({"hooks": [hook]})),
            }
        }
        Edit::TomlHook {
            kind, event, hook, ..
        } => {
            let groups = value["hooks"]
                .as_object_mut()
                .unwrap()
                .entry(*event)
                .or_insert_with(|| json!([]));
            let list = groups.as_array_mut().unwrap();
            match hooks::find(list, kind.marker()) {
                Some((group, handler)) => list[group]["hooks"][handler] = hook.clone(),
                None => list.push(json!({"hooks": [hook]})),
            }
        }
        Edit::Block { .. } | Edit::RemoveJsonServer { .. } => {}
    }
    value
}

#[test]
fn every_fixture_keeps_the_install_properties_and_matches_its_golden() {
    let bless = std::env::var_os("TRELLIS_BLESS_AGENT_INSTALL").is_some();
    let mut checked = 0;
    for kind in kinds() {
        for (name, input) in inputs(&kind) {
            let malformed = name.contains("malformed");
            let installed = kind.edit.install(&input);
            if malformed {
                assert!(installed.is_err(), "{name}: a malformed file is refused");
                assert!(kind.edit.uninstall(&input).is_err(), "{name}");
                assert!(kind.edit.state(&input).is_err(), "{name}");
                continue;
            }
            let installed = installed.unwrap_or_else(|error| panic!("{name}: {error}"));
            let golden = fixtures().join(kind.dir).join("installed").join(&name);
            if bless {
                fs::create_dir_all(golden.parent().unwrap()).unwrap();
                fs::write(&golden, &installed).unwrap();
            }
            let expected = fs::read_to_string(&golden)
                .unwrap_or_else(|_| panic!("{name}: no golden at {}", golden.display()));
            assert_eq!(installed, expected, "{name}: golden");
            checked += 1;

            // Install twice equals install once, and the result is current.
            assert_eq!(
                kind.edit.install(&installed).unwrap(),
                installed,
                "{name}: idempotent"
            );
            assert_eq!(
                kind.edit.state(&installed).unwrap().0,
                ItemState::Current,
                "{name}"
            );

            let (state, _) = kind.edit.state(&input).unwrap();
            if kind.edit.format() != Format::Markdown {
                // The result parses and is the input's value plus the entry.
                let mut base = value_of(&kind.edit, &input);
                base = with_entry(&kind.edit, base);
                assert_eq!(value_of(&kind.edit, &installed), base, "{name}: value");
            }
            // Uninstall of a file without the entry changes nothing.
            if state == ItemState::Absent {
                assert_eq!(
                    kind.edit.uninstall(&input).unwrap(),
                    input,
                    "{name}: no entry"
                );
                // Only bytes are added: everything else is unchanged and in order.
                if !json_blank(&input) || kind.edit.format() != Format::Json {
                    assert!(
                        is_subsequence(&input, &installed),
                        "{name}: bytes outside the entry"
                    );
                }
            }
            let uninstalled = kind.edit.uninstall(&installed).unwrap();
            assert_eq!(
                kind.edit.state(&uninstalled).unwrap().0,
                ItemState::Absent,
                "{name}"
            );
            let no_final_newline = !input.is_empty() && !input.ends_with('\n');
            if state != ItemState::Absent {
                // A pre-existing Trellis entry is removed, not restored.
                continue;
            }
            if json_blank(&input) || input.trim() == "{}" {
                // Corner case 1: a file left empty is deleted.
                assert!(
                    empty_after_uninstall(kind.edit.format(), &uninstalled),
                    "{name}"
                );
            } else if name.ends_with("empty-servers.json") && kind.dir == "mcp-json" {
                // Corner case 3: a pre-existing empty `mcpServers: {}` is removed.
                // The root is then empty too, so the file goes (corner case 1).
                assert!(empty_after_uninstall(Format::Json, &uninstalled), "{name}");
            } else if no_final_newline && kind.edit.format() != Format::Json {
                // Corner case 2: a file without a final newline gains one.
                let nl = block::line_ending(&input);
                assert_eq!(uninstalled, format!("{input}{nl}"), "{name}: final newline");
            } else {
                assert_eq!(uninstalled, input, "{name}: uninstall undoes install");
            }
        }
    }
    assert!(checked >= 40, "the corpus shrank: {checked}");
}
