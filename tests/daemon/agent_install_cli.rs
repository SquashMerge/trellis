//! `trellis install`, `uninstall` and `doctor` as a user runs them (#1378). Every run gets a
//! temporary `HOME`, `CODEX_HOME`, `XDG_CONFIG_HOME` and `COPILOT_HOME` and a `PATH` of stubs:
//! a `claude` that records its arguments, and `trellis` linked to the binary under test. No
//! real client binary runs and no real config is read.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    checkout: PathBuf,
    bin: PathBuf,
}

impl World {
    fn new() -> World {
        let temp = tempfile::Builder::new()
            .prefix("install-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        let checkout = root.join("repo");
        let bin = root.join("bin");
        for dir in [&home, &bin, &checkout] {
            fs::create_dir_all(dir).unwrap();
        }
        trellis::testing::git(&checkout, &["init", "-q"]);
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trellis"), bin.join("trellis")).unwrap();
        World {
            _temp: temp,
            home,
            checkout,
            bin,
        }
    }

    /// Put a `claude` on PATH that records its arguments, one per line.
    fn stub_claude(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let record = self.home.join("claude-argv");
        let stub = self.bin.join("claude");
        fs::write(
            &stub,
            format!(
                "#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\n' \"$arg\"; done >> '{}'\necho --- >> '{}'\n",
                record.display(),
                record.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        record
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut bare = Command::new(env!("CARGO_BIN_EXE_trellis"));
        bare.env_clear();
        let mut command = trellis::testing::owned(bare);
        command
            .args(args)
            .current_dir(&self.checkout)
            .env("HOME", &self.home)
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("COPILOT_HOME", self.home.join(".copilot"))
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.checkout.join(relative)).unwrap()
    }

    /// Every file under the temporary root with its bytes, for "nothing was written" checks.
    fn tree(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    if !path.ends_with(".git") {
                        walk(&path, out);
                    }
                } else if meta.is_file() {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(self.home.parent().unwrap(), &mut out);
        out
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn dry_run_previews_every_file_and_writes_nothing() {
    let world = World::new();
    fs::write(world.checkout.join("AGENTS.md"), "# Agents\n").unwrap();
    let before = world.tree();
    let output = world.run(&[
        "install",
        "--agents",
        "claude,codex",
        "--hooks",
        "--dry-run",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    for expected in [
        "create ",
        ".mcp.json",
        ".codex/config.toml",
        "modify ",
        "AGENTS.md",
        "+<!-- trellis:tools begin -->",
        "--hook-input",
        "Dry run: nothing was written.",
    ] {
        assert!(text.contains(expected), "{expected:?} in\n{text}");
    }
    assert_eq!(world.tree(), before, "a dry run writes nothing");
}

#[test]
fn without_a_terminal_or_yes_it_refuses_and_writes_nothing() {
    let world = World::new();
    let before = world.tree();
    let output = world.run(&["install", "--agents", "cursor"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("confirmation_required"),
        "{}",
        stderr(&output)
    );
    assert_eq!(world.tree(), before);
    let output = world.run(&["install", "--yes"]);
    assert!(
        stderr(&output).contains("agents_required"),
        "{}",
        stderr(&output)
    );
    let output = world.run(&["install", "--global", "--agents", "cursor", "--yes"]);
    assert!(
        stderr(&output).contains("scope_unsupported"),
        "{}",
        stderr(&output)
    );
    assert_eq!(world.tree(), before);
}

#[test]
fn install_rerun_and_uninstall_converge_and_restore_the_files() {
    let world = World::new();
    let agents = "# Agents\n\nRun the tests.\n";
    fs::write(world.checkout.join("AGENTS.md"), agents).unwrap();
    let before = world.tree();
    let all = "claude,codex,cursor,copilot,opencode";
    let output = world.run(&["install", "--agents", all, "--hooks", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let mcp: Value = serde_json::from_str(&world.read(".mcp.json")).unwrap();
    let trellis = world.bin.join("trellis");
    assert_eq!(
        mcp["mcpServers"]["trellis"],
        json!({"type": "stdio", "command": trellis, "args": ["mcp", "--workspace", world.checkout]})
    );
    assert!(world.read("AGENTS.md").starts_with(agents));
    let settings = world.read(".claude/settings.local.json");
    assert!(
        settings.contains("events pending --hook-input"),
        "{settings}"
    );
    // A bare --hooks installs every hook: the grade hook too (#1375).
    assert!(
        settings.contains("hook grade --client claude") && settings.contains("\"Stop\""),
        "{settings}"
    );

    // A rerun changes nothing: no prompt, no write, same mtimes.
    let mtime = fs::metadata(world.checkout.join(".mcp.json"))
        .unwrap()
        .modified()
        .unwrap();
    let rerun = world.run(&["install", "--agents", all, "--hooks"]);
    assert!(rerun.status.success(), "{}", stderr(&rerun));
    assert!(
        stdout(&rerun).contains("Nothing to change."),
        "{}",
        stdout(&rerun)
    );
    assert_eq!(
        fs::metadata(world.checkout.join(".mcp.json"))
            .unwrap()
            .modified()
            .unwrap(),
        mtime
    );

    let doctor = world.json(&["doctor", "--json"]);
    assert_eq!(doctor["clean"], true, "{doctor:#}");
    assert_eq!(
        doctor["eventsHook"]["state"], "daemon_not_running",
        "{doctor:#}"
    );
    assert_eq!(
        doctor["gradeHook"]["state"], "daemon_not_running",
        "{doctor:#}"
    );

    let output = world.run(&["uninstall", "--agents", all, "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let after: Vec<_> = world
        .tree()
        .into_iter()
        .filter(|(path, _)| !path.starts_with(&world.bin))
        .collect();
    let before: Vec<_> = before
        .into_iter()
        .filter(|(path, _)| !path.starts_with(&world.bin))
        .collect();
    assert_eq!(after, before, "uninstall restores every file");
}

/// #1744: what an older version left, an entry with `--tools` and an instruction block that
/// names removed tools, is reported by doctor, replaced by install and removed by uninstall, for
/// every client.
#[test]
fn an_older_versions_entries_and_block_are_replaced_and_removed() {
    let world = World::new();
    fs::write(world.checkout.join("AGENTS.md"), "# Agents\n").unwrap();
    let before = world.tree();
    let all = "claude,codex,cursor,copilot,opencode";
    let output = world.run(&["install", "--agents", all, "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let current = world.tree();
    let age = || {
        let mut entries = 0;
        for (path, bytes) in &current {
            let Ok(text) = std::str::from_utf8(bytes) else {
                continue;
            };
            let older = text
                .replace(
                    "\"--workspace\"",
                    "\"--tools\", \"explore\", \"--workspace\"",
                )
                .replace("trellis_explore", "trellis_workspace_describe");
            if older != text {
                entries += usize::from(older.contains("--tools"));
                fs::write(path, older).unwrap();
            }
        }
        // Claude Code and Copilot share `.mcp.json`; Codex, Cursor and OpenCode have their own.
        assert_eq!(entries, 4);
        assert!(
            world
                .read("AGENTS.md")
                .contains("trellis_workspace_describe")
        );
    };
    age();
    let doctor = world.json(&["doctor", "--json"]);
    assert_eq!(doctor["clean"], false, "{doctor:#}");
    let plan = world.json(&["install", "--agents", all, "--dry-run", "--json"]);
    let items = plan["items"].as_array().unwrap();
    assert!(!items.is_empty());
    assert!(
        items.iter().all(|item| item["state"] == "different"),
        "{plan:#}"
    );
    let output = world.run(&["install", "--agents", all, "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        world.tree(),
        current,
        "install writes today's entries and block"
    );
    age();
    let output = world.run(&["uninstall", "--agents", all, "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(world.tree(), before, "uninstall removes the older ones too");
}

#[test]
fn doctor_reports_an_entry_install_would_change() {
    let world = World::new();
    let output = world.run(&["install", "--agents", "cursor", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let path = world.checkout.join(".cursor/mcp.json");
    let edited = world
        .read(".cursor/mcp.json")
        .replace("\"mcp\"", "\"serve\"");
    fs::write(&path, edited).unwrap();
    let doctor = world.json(&["doctor", "--json"]);
    assert_eq!(doctor["clean"], false, "{doctor:#}");
    let output = world.run(&["doctor"]);
    assert!(output.status.success());
    assert!(
        stdout(&output).contains("install would change"),
        "{}",
        stdout(&output)
    );
    let plan = world.json(&["install", "--agents", "cursor", "--dry-run", "--json"]);
    assert_eq!(plan["files"][0]["change"], "modify", "{plan:#}");
    assert_eq!(plan["items"][0]["state"], "different", "{plan:#}");
}

#[test]
fn claude_user_scope_runs_the_installed_claude_cli() {
    let world = World::new();
    // Without claude on PATH the command is printed for the user.
    let output = world.run(&["install", "--global", "--agents", "claude", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("run this yourself: claude mcp add-json --scope user trellis"),
        "{}",
        stdout(&output)
    );
    assert!(world.home.join(".claude/rules/trellis.md").exists());

    let record = world.stub_claude();
    let output = world.run(&["install", "--global", "--agents", "claude", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let argv = fs::read_to_string(&record).unwrap();
    let lines: Vec<&str> = argv.lines().collect();
    assert_eq!(
        lines[..6],
        ["mcp", "add-json", "--scope", "user", "trellis", lines[5]]
    );
    let entry: Value = serde_json::from_str(lines[5]).unwrap();
    assert_eq!(
        entry,
        json!({"type": "stdio", "command": world.bin.join("trellis"), "args": ["mcp"]})
    );

    // Claude keeps the entry in its own state file, which install only reads.
    fs::write(
        world.home.join(".claude.json"),
        json!({"mcpServers": {"trellis": entry}}).to_string(),
    )
    .unwrap();
    let rerun = world.run(&["install", "--global", "--agents", "claude"]);
    assert!(
        stdout(&rerun).contains("Nothing to change."),
        "{}",
        stdout(&rerun)
    );
    fs::remove_file(&record).unwrap();
    let output = world.run(&["uninstall", "--global", "--agents", "claude", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(&record).unwrap(),
        "mcp\nremove\n--scope\nuser\ntrellis\n---\n"
    );
    assert!(!world.home.join(".claude/rules/trellis.md").exists());
}

#[test]
fn a_file_changed_before_its_rename_stops_with_config_changed() {
    let world = World::new();
    let target = world.checkout.join(".cursor/mcp.json");
    let output = world
        .command(&["install", "--agents", "cursor", "--yes"])
        .env("TRELLIS_TEST_INSTALL_CHANGE_BEFORE_COMMIT", &target)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("config_changed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "\n",
        "left as the other writer left it"
    );
}

#[test]
fn a_malformed_file_refuses_the_whole_plan() {
    let world = World::new();
    fs::write(
        world.checkout.join("AGENTS.md"),
        "<!-- trellis:tools begin -->\n",
    )
    .unwrap();
    let before = world.tree();
    let output = world.run(&["install", "--agents", "cursor,claude", "--yes"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("managed_block_malformed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(world.tree(), before, "no other file was written either");
}

#[test]
fn detected_clients_are_listed_in_the_preview() {
    let world = World::new();
    fs::create_dir_all(world.checkout.join(".cursor")).unwrap();
    let output = world.run(&["install", "--dry-run"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Detected agents: cursor"),
        "{}",
        stdout(&output)
    );
    let plan = world.json(&["install", "--dry-run", "--json"]);
    assert_eq!(plan["detected"], true);
    assert_eq!(plan["agents"], json!(["cursor"]));
    // A target/ build is flagged.
    assert!(
        plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("target/")),
        "{plan:#}"
    );
}

/// The preview says which files Git tracks. No program that the repository or the user has
/// configured runs for that, and Git's environment doesn't lead to another repository.
#[test]
fn tracked_files_are_found_without_configured_programs_or_gits_environment() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    let git = |args: &[&str]| trellis::testing::git(&world.checkout, args);
    fs::write(world.checkout.join("AGENTS.md"), "# Agents\n").unwrap();
    git(&["add", "AGENTS.md"]);
    let sentinel = world.home.join("executed");
    let helper = world.home.join("helper");
    let body = format!("#!/bin/sh\necho called >> '{}'\n", sentinel.display());
    fs::write(&helper, body).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    for name in ["git", "sh"] {
        std::os::unix::fs::symlink(&helper, world.bin.join(name)).unwrap();
    }
    let program = helper.to_str().unwrap();
    for key in [
        "core.fsmonitor",
        "filter.probe.clean",
        "filter.probe.process",
    ] {
        git(&["config", key, program]);
    }
    fs::write(world.checkout.join(".gitattributes"), "* filter=probe\n").unwrap();
    let user = format!("[core]\n\tfsmonitor = {program}\n");
    fs::write(world.home.join(".gitconfig"), user).unwrap();
    let other = world.home.join("other");
    fs::create_dir(&other).unwrap();
    trellis::testing::git(&other, &["init", "-q"]);

    let output = world
        .command(&["install", "--agents", "codex", "--dry-run"])
        .env("GIT_DIR", other.join(".git"))
        .env("GIT_WORK_TREE", &other)
        .env("GIT_INDEX_FILE", other.join(".git/index"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    let tracked: Vec<_> = text
        .lines()
        .filter(|l| l.contains("[tracked by Git"))
        .collect();
    assert_eq!(tracked.len(), 1, "{text}");
    assert!(tracked[0].contains("AGENTS.md"), "{text}");
    assert!(!sentinel.exists(), "a configured program ran");
}

/// Review of #1503: `--json` without `--yes` prints the plan, with the files, flags and
/// commands, and refuses with `confirmation_required`: it never asks and never applies.
#[test]
fn json_without_yes_prints_the_plan_and_applies_nothing() {
    let world = World::new();
    let before = world.tree();
    let output = world.run(&["install", "--agents", "cursor", "--json"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("confirmation_required"),
        "{}",
        stderr(&output)
    );
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["confirmationRequired"], true, "{plan:#}");
    assert_eq!(plan["applied"], Value::Null);
    let files: Vec<&str> = plan["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(files.len(), 2, "{plan:#}");
    assert!(plan["files"][0]["diff"].as_str().unwrap().contains("+"));
    assert_eq!(world.tree(), before, "nothing applied");
}

/// Re-review of #1503 (Prime's probe): uninstall with `--agents` omitted finds OpenCode
/// registered in a config install didn't prefer once a `.opencode/` config appears.
#[test]
fn default_uninstall_finds_opencode_in_every_config() {
    let world = World::new();
    let output = world.run(&["install", "--agents", "opencode", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(world.checkout.join("opencode.json").exists());
    fs::create_dir_all(world.checkout.join(".opencode")).unwrap();
    fs::write(
        world.checkout.join(".opencode/opencode.json"),
        "{\"model\": \"x\"}\n",
    )
    .unwrap();
    let plan = world.json(&["uninstall", "--dry-run", "--json"]);
    assert_eq!(plan["agents"], json!(["opencode"]), "{plan:#}");
    let files: Vec<&str> = plan["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert!(
        files
            .iter()
            .any(|path| path.ends_with("/opencode.json") && !path.contains(".opencode/")),
        "{files:?}"
    );
    assert!(
        files.iter().any(|path| path.ends_with("AGENTS.md")),
        "{files:?}"
    );
}

/// #1375: `--hooks` names the hooks to install, and `--fail-on` needs the grade hook. A rerun
/// without `--fail-on` keeps the installed mode, and doctor sees it as current.
#[test]
fn hooks_name_which_hooks_and_fail_on_needs_the_grade_hook() {
    let world = World::new();
    let output = world.run(&[
        "install", "--agents", "claude", "--hooks", "events", "--yes",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let settings = world.read(".claude/settings.local.json");
    assert!(
        settings.contains("# trellis:events") && !settings.contains("# trellis:grade"),
        "{settings}"
    );

    let before = world.tree();
    let output = world.run(&["install", "--agents", "claude", "--fail-on", "new", "--yes"]);
    assert!(!output.status.success(), "--fail-on needs --hooks");
    let output = world.run(&[
        "install",
        "--agents",
        "claude",
        "--hooks",
        "events",
        "--fail-on",
        "new",
        "--yes",
    ]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("invalid_request: --fail-on applies to the grade hook"),
        "{}",
        stderr(&output)
    );
    assert_eq!(world.tree(), before, "a refused install writes nothing");

    let output = world.run(&[
        "install",
        "--agents",
        "claude",
        "--hooks",
        "grade",
        "--fail-on",
        "new",
        "--yes",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let settings: Value = serde_json::from_str(&world.read(".claude/settings.local.json")).unwrap();
    let stop = settings["hooks"]["Stop"][0]["hooks"][0].clone();
    assert!(
        stop["command"]
            .as_str()
            .unwrap()
            .contains("hook grade --client claude --workspace "),
        "{stop}"
    );
    assert!(
        stop["command"]
            .as_str()
            .unwrap()
            .contains(" --fail-on new "),
        "{stop}"
    );
    assert_eq!(stop["timeout"], 45);
    assert_eq!(
        settings["hooks"]["UserPromptSubmit"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "the events hook stays: {settings:#}"
    );

    let rerun = world.json(&[
        "install",
        "--agents",
        "claude",
        "--hooks",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(rerun["nothingToChange"], true, "{rerun:#}");
    let doctor = world.json(&["doctor", "--json"]);
    assert_eq!(doctor["clean"], true, "{doctor:#}");
    let items = doctor["scopes"][0]["clients"][0]["items"]
        .as_array()
        .unwrap();
    let grade: Vec<&Value> = items
        .iter()
        .filter(|item| item["hook"] == "grade")
        .collect();
    // Claude Code's prompt, stop and subagent handlers (#1375 part 3).
    assert_eq!(grade.len(), 4, "{doctor:#}");
    assert!(
        grade
            .iter()
            .all(|item| item["state"] == "current" && item["failOn"] == "new"),
        "{doctor:#}"
    );

    let output = world.run(&["uninstall", "--agents", "claude", "--yes"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!world.checkout.join(".claude/settings.local.json").exists());
}
