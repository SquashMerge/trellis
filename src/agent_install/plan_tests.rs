//! The planner over fixture checkouts in temporary directories (#1378): routing, symlinks,
//! refusals, warnings and the shared `AGENTS.md` block. The environment value points every
//! client path into the temporary directory; nothing reads the real HOME.
use super::*;
use std::fs;

struct World {
    _temp: tempfile::TempDir,
    env: Env,
    checkout: PathBuf,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        let checkout = root.join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(checkout.join(".git")).unwrap();
        World {
            env: Env {
                codex_home: home.join(".codex"),
                xdg_config_home: home.join(".config"),
                path: Vec::new(),
                home,
            },
            checkout,
            _temp: temp,
        }
    }

    fn request(&self, action: Action, clients: &[Client]) -> Request {
        Request {
            action,
            scope: Scope::Project,
            clients: clients.to_vec(),
            hooks: false,
            checkout: Some(self.checkout.clone()),
            trellis: PathBuf::from("/opt/trellis/bin/trellis"),
        }
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.checkout.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn apply(&self, request: &Request) -> Plan {
        let plan = super::plan(&self.env, request);
        assert!(plan.errors.is_empty(), "{:?}", plan.errors);
        apply(&plan, &mut |_| {}).unwrap();
        plan
    }
}

/// The changed files' names, sorted.
fn changed(plan: &Plan) -> Vec<String> {
    let mut names: Vec<String> = plan
        .changes
        .iter()
        .map(|change| {
            change
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn claude_uses_the_agents_md_block_when_claude_reads_agents_md() {
    let world = World::new();
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Claude]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "AGENTS.md"]);
    assert!(
        !world.checkout.join("CLAUDE.md").exists(),
        "never creates CLAUDE.md"
    );
}

#[test]
fn a_claude_md_without_an_import_routes_claude_to_its_owned_rules_file() {
    let world = World::new();
    world.write("CLAUDE.md", "# Project\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Claude]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "trellis.md"]);
    assert!(
        plan.changes
            .iter()
            .any(|c| c.path.ends_with(".claude/rules/trellis.md"))
    );
    assert!(
        plan.warnings.iter().any(|w| w.contains("CLAUDE.md")),
        "{:?}",
        plan.warnings
    );
    // An import makes Claude read AGENTS.md again.
    world.write("CLAUDE.md", "# Project\n@AGENTS.md\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Claude]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "AGENTS.md"]);
    // A CLAUDE.local.md alone also makes Claude skip AGENTS.md.
    fs::remove_file(world.checkout.join("CLAUDE.md")).unwrap();
    world.write("CLAUDE.local.md", "mine\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Claude]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "trellis.md"]);
}

#[test]
fn a_symlinked_claude_md_is_written_once_through_the_link() {
    let world = World::new();
    world.write("AGENTS.md", "# Agents\n");
    std::os::unix::fs::symlink("AGENTS.md", world.checkout.join("CLAUDE.md")).unwrap();
    let request = world.request(Action::Install, &[Client::Claude, Client::Codex]);
    let plan = world.apply(&request);
    let agents: Vec<_> = plan
        .changes
        .iter()
        .filter(|change| change.real.ends_with("AGENTS.md"))
        .collect();
    assert_eq!(agents.len(), 1, "one write for both clients");
    let link = fs::symlink_metadata(world.checkout.join("CLAUDE.md")).unwrap();
    assert!(link.file_type().is_symlink(), "the link survives");
    let text = fs::read_to_string(world.checkout.join("CLAUDE.md")).unwrap();
    assert_eq!(text.matches(&block::begin_marker(block::TOOLS)).count(), 1);
    // AGENTS.md itself a symlink to a file in the checkout: the rename lands on the target.
    let world = World::new();
    world.write("docs/agents.md", "# Agents\n");
    std::os::unix::fs::symlink("docs/agents.md", world.checkout.join("AGENTS.md")).unwrap();
    world.apply(&world.request(Action::Install, &[Client::Cursor]));
    assert!(
        fs::symlink_metadata(world.checkout.join("AGENTS.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(world.checkout.join("docs/agents.md"))
            .unwrap()
            .contains("trellis:tools")
    );
}

#[test]
fn a_symlink_out_of_the_checkout_and_a_hard_link_are_refused_and_nothing_is_planned() {
    let world = World::new();
    let outside = world.env.home.join("elsewhere.md");
    fs::write(&outside, "x\n").unwrap();
    std::os::unix::fs::symlink(&outside, world.checkout.join("AGENTS.md")).unwrap();
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Cursor]),
    );
    assert_eq!(plan.errors.len(), 1, "{:?}", plan.errors);
    assert!(
        plan.errors[0].error.starts_with("file_refused: "),
        "{:?}",
        plan.errors
    );

    let world = World::new();
    world.write("AGENTS.md", "x\n");
    fs::hard_link(
        world.checkout.join("AGENTS.md"),
        world.checkout.join("copy.md"),
    )
    .unwrap();
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Cursor]),
    );
    assert!(
        plan.errors.iter().any(|e| e.error.contains("hard-linked")),
        "{:?}",
        plan.errors
    );
}

#[test]
fn a_malformed_file_is_a_typed_refusal() {
    let world = World::new();
    world.write(".cursor/mcp.json", "{\"mcpServers\": {");
    world.write("AGENTS.md", "<!-- trellis:tools begin -->\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Cursor]),
    );
    let errors: Vec<&str> = plan.errors.iter().map(|e| e.error.as_str()).collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.iter().any(|e| e.starts_with("config_invalid: ")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("managed_block_malformed: ")),
        "{errors:?}"
    );
}

#[test]
fn codex_warns_about_an_override_and_a_block_past_32_kib() {
    let world = World::new();
    world.write("AGENTS.override.md", "override\n");
    world.write("AGENTS.md", &"x".repeat(CODEX_DOC_MAX_BYTES + 10));
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Codex]),
    );
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("AGENTS.override.md")),
        "{:?}",
        plan.warnings
    );
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("project_doc_max_bytes")),
        "{:?}",
        plan.warnings
    );
}

#[test]
fn codex_hooks_go_to_config_toml_when_that_layer_declares_hooks_in_toml() {
    let world = World::new();
    let mut request = world.request(Action::Install, &[Client::Codex]);
    request.hooks = true;
    let plan = super::plan(&world.env, &request);
    assert!(
        changed(&plan).contains(&"hooks.json".to_owned()),
        "{:?}",
        changed(&plan)
    );
    world.write(".codex/config.toml", "[hooks]\n");
    let plan = super::plan(&world.env, &request);
    assert!(
        !changed(&plan).contains(&"hooks.json".to_owned()),
        "{:?}",
        changed(&plan)
    );
    let config = plan
        .changes
        .iter()
        .find(|c| c.path.ends_with("config.toml"))
        .unwrap();
    let text = String::from_utf8(config.after.clone().unwrap()).unwrap();
    assert!(text.contains("[[hooks.UserPromptSubmit]]"), "{text}");
    assert!(text.contains("--hook-input"), "{text}");
}

#[test]
fn the_shared_agents_md_block_stays_while_another_client_uses_it() {
    let world = World::new();
    world.write("AGENTS.md", "# Agents\n");
    world.apply(&world.request(Action::Install, &[Client::Codex, Client::Cursor]));
    let plan = world.apply(&world.request(Action::Uninstall, &[Client::Cursor]));
    assert_eq!(changed(&plan), ["mcp.json"]);
    assert!(
        fs::read_to_string(world.checkout.join("AGENTS.md"))
            .unwrap()
            .contains("trellis:tools")
    );
    let plan = world.apply(&world.request(Action::Uninstall, &[Client::Codex]));
    assert_eq!(changed(&plan), ["AGENTS.md", "config.toml"]);
    assert_eq!(
        fs::read_to_string(world.checkout.join("AGENTS.md")).unwrap(),
        "# Agents\n"
    );
}

#[test]
fn all_clients_install_once_rerun_nothing_and_uninstall_byte_for_byte() {
    let world = World::new();
    let agents = "# Agents\r\n\r\nRules.";
    world.write("AGENTS.md", agents);
    world.write(
        ".vscode/mcp.json",
        "{\n  // mine\n  \"servers\": {},\n  \"inputs\": []\n}\n",
    );
    world.write(
        ".claude/settings.local.json",
        "{\n  \"model\": \"opus\"\n}\n",
    );
    let mut request = world.request(Action::Install, &Client::ALL);
    request.hooks = true;
    let installed = world.apply(&request);
    assert!(
        installed.next_steps.iter().any(|s| s.contains("/hooks")),
        "{:?}",
        installed.next_steps
    );
    let rerun = super::plan(&world.env, &request);
    assert!(rerun.is_empty(), "rerun: {:?}", changed(&rerun));
    assert!(
        rerun
            .items
            .iter()
            .all(|item| item.state == ItemState::Current),
        "{:?}",
        rerun.items
    );
    assert_eq!(installed_clients(&world), Client::ALL.to_vec());
    world.apply(&world.request(Action::Uninstall, &Client::ALL));
    // Corner case 2: AGENTS.md had no final newline and gains one.
    assert_eq!(
        fs::read_to_string(world.checkout.join("AGENTS.md")).unwrap(),
        format!("{agents}\r\n")
    );
    assert_eq!(
        fs::read_to_string(world.checkout.join(".claude/settings.local.json")).unwrap(),
        "{\n  \"model\": \"opus\"\n}\n"
    );
    // Corner case 3: the pre-existing empty `servers` is removed.
    assert_eq!(
        fs::read_to_string(world.checkout.join(".vscode/mcp.json")).unwrap(),
        "{\n  // mine\n  \"inputs\": []\n}\n"
    );
    // Corner case 1: files install created are deleted.
    for created in [
        ".mcp.json",
        ".codex/config.toml",
        ".codex/hooks.json",
        ".cursor/mcp.json",
        "opencode.json",
    ] {
        assert!(!world.checkout.join(created).exists(), "{created}");
    }
    assert!(installed_clients(&world).is_empty());
}

fn installed_clients(world: &World) -> Vec<Client> {
    super::installed(&world.env, &world.request(Action::Install, &[]))
}

#[test]
fn global_scope_writes_user_files_and_delegates_claude_registration_to_its_cli() {
    let world = World::new();
    let mut request = world.request(
        Action::Install,
        &[Client::Claude, Client::Codex, Client::Opencode],
    );
    request.scope = Scope::Global;
    request.hooks = true;
    let plan = super::plan(&world.env, &request);
    let paths: Vec<PathBuf> = plan.changes.iter().map(|c| c.path.clone()).collect();
    let home = &world.env.home;
    for expected in [
        home.join(".claude/rules/trellis.md"),
        home.join(".claude/settings.json"),
        home.join(".codex/config.toml"),
        home.join(".codex/AGENTS.md"),
        home.join(".codex/hooks.json"),
        home.join(".config/opencode/opencode.json"),
        home.join(".config/opencode/AGENTS.md"),
    ] {
        assert!(paths.contains(&expected), "{expected:?} in {paths:?}");
    }
    assert!(paths.iter().all(|path| path.starts_with(home)), "{paths:?}");
    assert_eq!(plan.commands.len(), 1);
    assert_eq!(
        plan.commands[0].argv[..6],
        ["claude", "mcp", "add-json", "--scope", "user", "trellis"]
    );
    assert!(
        plan.commands[0].program.is_none(),
        "no claude on the test PATH"
    );
    let settings = plan
        .changes
        .iter()
        .find(|c| c.path.ends_with(".claude/settings.json"))
        .unwrap();
    let text = String::from_utf8(settings.after.clone().unwrap()).unwrap();
    assert!(
        text.contains(r#"--workspace \"$CLAUDE_PROJECT_DIR\""#),
        "{text}"
    );
    let hooks = plan
        .changes
        .iter()
        .find(|c| c.path.ends_with(".codex/hooks.json"))
        .unwrap();
    let text = String::from_utf8(hooks.after.clone().unwrap()).unwrap();
    assert!(!text.contains("--workspace"), "{text}");
    let rules = plan
        .changes
        .iter()
        .find(|c| c.path.ends_with("rules/trellis.md"))
        .unwrap();
    assert!(
        String::from_utf8_lossy(rules.after.as_ref().unwrap())
            .contains("In a checkout Trellis indexes")
    );
}

#[test]
fn claude_user_registration_is_compared_by_command_and_args() {
    let world = World::new();
    let mut request = world.request(Action::Install, &[Client::Claude]);
    request.scope = Scope::Global;
    let entry = json!({"mcpServers": {"trellis": {"type": "stdio", "command": "/opt/trellis/bin/trellis", "args": ["mcp"], "env": {}}}});
    fs::write(world.env.home.join(".claude.json"), entry.to_string()).unwrap();
    let plan = super::plan(&world.env, &request);
    assert!(plan.commands.is_empty(), "{:?}", plan.commands);
    let entry = json!({"mcpServers": {"trellis": {"command": "/old/trellis", "args": ["mcp"]}}});
    fs::write(world.env.home.join(".claude.json"), entry.to_string()).unwrap();
    let plan = super::plan(&world.env, &request);
    let verbs: Vec<&str> = plan.commands.iter().map(|c| c.argv[2].as_str()).collect();
    assert_eq!(verbs, ["remove", "add-json"]);
    request.action = Action::Uninstall;
    let plan = super::plan(&world.env, &request);
    let verbs: Vec<&str> = plan.commands.iter().map(|c| c.argv[2].as_str()).collect();
    assert_eq!(verbs, ["remove"]);
}

#[test]
fn a_file_changed_after_planning_stops_with_config_changed() {
    let world = World::new();
    world.write(".cursor/mcp.json", "{}\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Cursor]),
    );
    let target = world.checkout.join(".cursor/mcp.json");
    let error = apply(&plan, &mut |path| {
        if path == target {
            fs::write(path, "{\"edited\": true}\n").unwrap();
        }
    })
    .unwrap_err();
    assert!(error.starts_with("config_changed: "), "{error}");
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "{\"edited\": true}\n",
        "kept as the client left it"
    );
    // No temporary file is left behind.
    let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".trellis-install-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn apply_keeps_the_mode_of_an_existing_file() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    world.write(".cursor/mcp.json", "{}\n");
    let path = world.checkout.join(".cursor/mcp.json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    world.apply(&world.request(Action::Install, &[Client::Cursor]));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn the_usage_block_names_only_catalog_tools_and_stays_small() {
    for global in [false, true] {
        let content = block::tools_content(global);
        assert!(content.len() <= 1100, "{} bytes", content.len());
        for word in content.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if word.starts_with("trellis_") {
                assert!(
                    crate::mcp::catalog::known(word),
                    "{word} is not a catalog tool"
                );
            }
        }
        for skill in [
            "explore-checkout",
            "impact-analysis",
            "evidence-freshness",
            "propose-rules",
        ] {
            assert!(content.contains(&format!("trellis:{skill}")), "{skill}");
        }
    }
}

#[test]
fn hook_commands_quote_paths_and_end_with_the_marker() {
    let command = hooks::events_command(
        Path::new("/Applications/My Tools/trellis"),
        hooks::Workspace::Path(Path::new("/work/it's here")),
    );
    assert_eq!(
        command,
        r#"'/Applications/My Tools/trellis' events pending --hook-input --workspace '/work/it'\''s here' 2>/dev/null || true # trellis:events"#
    );
    assert!(is_target_build(Path::new(
        "/src/trellis/target/release/trellis"
    )));
    assert!(!is_target_build(Path::new("/usr/local/bin/trellis")));
}
