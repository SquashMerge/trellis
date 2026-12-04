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
    // Copilot registers in the root .mcp.json (ruling B), so VS Code's file is untouched.
    assert_eq!(
        fs::read_to_string(world.checkout.join(".vscode/mcp.json")).unwrap(),
        "{\n  // mine\n  \"servers\": {},\n  \"inputs\": []\n}\n"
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

/// Review of #1503: a project path that no longer resolves to the planned file inside the
/// checkout at apply time (a directory replaced after the preview) is refused, and nothing
/// outside the checkout is created or changed.
#[test]
fn apply_rechecks_that_each_path_still_resolves_inside_the_checkout() {
    use std::os::unix::fs::symlink;
    let world = World::new();
    world.write(".cursor/mcp.json", "{}\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Cursor]),
    );
    let outside = world.env.home.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("mcp.json"), "{}\n").unwrap();
    fs::rename(world.checkout.join(".cursor"), world.env.home.join("moved")).unwrap();
    symlink(&outside, world.checkout.join(".cursor")).unwrap();
    let error = apply(&plan, &mut |_| {}).unwrap_err();
    assert!(error.starts_with("config_changed: "), "{error}");
    assert_eq!(
        fs::read_to_string(outside.join("mcp.json")).unwrap(),
        "{}\n"
    );
    let names: Vec<_> = fs::read_dir(&outside)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "no temporary file outside: {names:?}");

    // A file install creates: its new directory became a link out of the checkout.
    let world = World::new();
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Cursor]),
    );
    let outside = world.env.home.join("elsewhere");
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, world.checkout.join(".cursor")).unwrap();
    let error = apply(&plan, &mut |_| {}).unwrap_err();
    assert!(error.starts_with("config_changed: "), "{error}");
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing created outside"
    );
}

/// Review of #1503: uninstall removes Claude's instructions from the route install took, even
/// when a CLAUDE.md added since then changed the route.
#[test]
fn claude_uninstall_removes_the_old_route_after_the_route_changed() {
    let world = World::new();
    world.write("AGENTS.md", "# Agents\n");
    world.apply(&world.request(Action::Install, &[Client::Claude]));
    assert!(world.checkout.join("AGENTS.md").exists());
    world.write("CLAUDE.md", "# Project\n");
    world.apply(&world.request(Action::Uninstall, &[Client::Claude]));
    assert_eq!(
        fs::read_to_string(world.checkout.join("AGENTS.md")).unwrap(),
        "# Agents\n"
    );
    // And the other way round: the rules route, then CLAUDE.md removed.
    world.apply(&world.request(Action::Install, &[Client::Claude]));
    assert!(world.checkout.join(".claude/rules/trellis.md").exists());
    fs::remove_file(world.checkout.join("CLAUDE.md")).unwrap();
    world.apply(&world.request(Action::Uninstall, &[Client::Claude]));
    assert!(!world.checkout.join(".claude/rules/trellis.md").exists());
    assert_eq!(
        fs::read_to_string(world.checkout.join("AGENTS.md")).unwrap(),
        "# Agents\n"
    );
}

/// Review of #1503: a CLAUDE.md above the checkout also makes Claude skip AGENTS.md, imports
/// may be inline, and an import in code is not one.
#[test]
fn claude_routing_follows_ancestors_and_real_imports() {
    let world = World::new();
    let parent = world.checkout.parent().unwrap().to_path_buf();
    fs::write(parent.join("CLAUDE.md"), "# Everything here\n").unwrap();
    assert_eq!(
        claude_route_blocker(&world.checkout, &world.env.home),
        Some(parent.join("CLAUDE.md"))
    );
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Claude]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "trellis.md"]);
    fs::remove_file(parent.join("CLAUDE.md")).unwrap();

    world.write("AGENTS.md", "# Agents\n");
    for (text, reads) in [
        ("Read the shared notes in @AGENTS.md first.\n", true),
        ("```\n@AGENTS.md\n```\n", false),
        ("Mention `@AGENTS.md` only.\n", false),
        ("@./AGENTS.md\n", true),
        ("email me@AGENTS.md\n", false),
    ] {
        world.write("CLAUDE.md", text);
        assert_eq!(
            claude_reads_agents_md(&world.checkout, &world.env.home),
            reads,
            "{text:?}"
        );
    }
    fs::remove_file(world.checkout.join("CLAUDE.md")).unwrap();
    world.write(".claude/CLAUDE.md", "@../AGENTS.md\n");
    assert!(claude_reads_agents_md(&world.checkout, &world.env.home));
}

/// Review of #1503: a hook group with fields of its own is the user's; install and uninstall
/// edit only the Trellis handler in it.
#[test]
fn a_user_hook_group_keeps_its_fields() {
    let world = World::new();
    let old = "/old/trellis events pending --session x || true # trellis:events";
    let settings = json!({"hooks": {"UserPromptSubmit": [
        {"matcher": "keep", "description": "mine", "hooks": [{"type": "command", "command": old}]}
    ]}});
    world.write(".claude/settings.local.json", &format!("{settings:#}\n"));
    let mut request = world.request(Action::Install, &[Client::Claude]);
    request.hooks = true;
    world.apply(&request);
    let value: Value = serde_json::from_str(
        &fs::read_to_string(world.checkout.join(".claude/settings.local.json")).unwrap(),
    )
    .unwrap();
    let group = &value["hooks"]["UserPromptSubmit"][0];
    assert_eq!(group["matcher"], "keep");
    assert_eq!(group["description"], "mine");
    assert!(
        group["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains("--hook-input")
    );
    world.apply(&world.request(Action::Uninstall, &[Client::Claude]));
    let value: Value = serde_json::from_str(
        &fs::read_to_string(world.checkout.join(".claude/settings.local.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        value["hooks"]["UserPromptSubmit"],
        json!([{"matcher": "keep", "description": "mine", "hooks": []}])
    );
}

/// Review of #1503: OpenCode merges `.opencode/` after the checkout's direct config, and a
/// `.opencode/` config above the checkout after both. Install writes where its entry wins,
/// reports entries that override it, and uninstall removes every one in the scope.
#[test]
fn opencode_plans_against_config_precedence() {
    let world = World::new();
    let stale = "{\n  \"mcp\": {\n    \"servers\": {\n      \"trellis\": {\"type\": \"local\", \"command\": [\"/old/trellis\", \"mcp\"]}\n    }\n  }\n}\n";
    world.write("opencode.json", stale);
    world.write(".opencode/opencode.json", "{}\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Opencode]),
    );
    let mcp: Vec<&PathBuf> = plan
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Mcp)
        .map(|item| &item.path)
        .collect();
    assert_eq!(mcp, [&world.checkout.join(".opencode/opencode.json")]);
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("also registers trellis")),
        "{:?}",
        plan.warnings
    );
    world.apply(&world.request(Action::Install, &[Client::Opencode]));
    world.apply(&world.request(Action::Uninstall, &[Client::Opencode]));
    assert!(opencode_entry(&world.checkout.join("opencode.json")).is_none());
    assert!(opencode_entry(&world.checkout.join(".opencode/opencode.json")).is_none());

    // A `.opencode/` config above the checkout overrides the checkout's direct config.
    let world = World::new();
    let parent = world.checkout.parent().unwrap().to_path_buf();
    fs::create_dir_all(parent.join(".opencode")).unwrap();
    fs::write(parent.join(".opencode/opencode.json"), stale).unwrap();
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Opencode]),
    );
    assert_eq!(
        plan.shadowed,
        [(Client::Opencode, parent.join(".opencode/opencode.json"))]
    );
    assert!(
        plan.warnings.iter().any(|w| w.contains("takes precedence")),
        "{:?}",
        plan.warnings
    );

    // A same-directory json/jsonc pair: their order isn't documented, so it is reported.
    let world = World::new();
    world.write("opencode.json", stale);
    world.write("opencode.jsonc", "{}\n");
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Opencode]),
    );
    assert!(
        plan.warnings.iter().any(|w| w.contains("isn't documented")),
        "{:?}",
        plan.warnings
    );
    assert_eq!(
        plan.shadowed,
        [(Client::Opencode, world.checkout.join("opencode.json"))]
    );
}

/// Re-review of #1503: imports follow CommonMark code spans (backtick runs of any length) and
/// fences; anything unproven finds no import, which routes Claude to the rules file.
#[test]
fn claude_imports_skip_code_spans_of_any_length_and_fences() {
    for (text, found) in [
        ("Use ``@AGENTS.md`` literally\n", false),
        ("`` a ` @AGENTS.md ``\n", false),
        ("`code` then @AGENTS.md\n", true),
        ("```\n@AGENTS.md\n```\n", false),
        ("~~~~\n```\n@AGENTS.md\n~~~~\n", false),
        (
            "````\n@AGENTS.md\n```\nstill code\n````\n@AGENTS.md\n",
            true,
        ),
        ("    @AGENTS.md\n", false),
        // A run left unclosed is literal text (CommonMark), so the import is real.
        ("`unclosed @AGENTS.md\n", true),
        // A span continues across line endings within a paragraph (the bot's and Prime's
        // probe) ...
        ("Mention ``\n@AGENTS.md\n`` only.\n", false),
        ("`a\n@AGENTS.md\nb`\n", false),
        // ... but not across a blank line, which ends the paragraph: the opening run is
        // literal and the import is real.
        ("Mention ``\n\n@AGENTS.md\n\n`` later\n", true),
        // An escaped backtick opens nothing ...
        ("\\`x @AGENTS.md\n", true),
        // ... but backslashes pair up: only an odd run escapes the backtick (Prime's probe).
        ("\\` @AGENTS.md `\n", true),
        ("\\\\` @AGENTS.md `\n", false),
        ("\\\\\\` @AGENTS.md `\n", true),
        // Backslashes inside a span are literal: this span closes on the last backtick.
        ("`a \\` @AGENTS.md\n", true),
        // An indented line continuing a paragraph is still text.
        ("Read this:\n    @AGENTS.md\n", true),
    ] {
        assert_eq!(
            claude_imports(text)
                .iter()
                .any(|import| import == "AGENTS.md"),
            found,
            "{text:?}"
        );
    }
    // Prime's probe: a double-backtick span routes Claude to the rules file, and doctor's
    // import check agrees.
    let world = World::new();
    world.write("AGENTS.md", "# Agents\n");
    world.write("CLAUDE.md", "Use ``@AGENTS.md`` literally\n");
    assert!(!claude_reads_agents_md(&world.checkout, &world.env.home));
    assert!(!claude_imports_agents_md(&world.checkout, &world.env.home));
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Claude]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "trellis.md"]);

    // One, two and three backslashes before the backtick, through routing and doctor's
    // import check: only an even run leaves the backtick to open a span around the import.
    for (backslashes, imports) in [(1, true), (2, false), (3, true)] {
        let text = format!("{}` @AGENTS.md `\n", "\\".repeat(backslashes));
        world.write("CLAUDE.md", &text);
        assert_eq!(
            claude_imports_agents_md(&world.checkout, &world.env.home),
            imports,
            "{text:?}"
        );
        assert_eq!(
            claude_reads_agents_md(&world.checkout, &world.env.home),
            imports,
            "{text:?}"
        );
        let plan = super::plan(
            &world.env,
            &world.request(Action::Install, &[Client::Claude]),
        );
        let route = if imports { "AGENTS.md" } else { "trellis.md" };
        assert_eq!(changed(&plan), [".mcp.json", route], "{text:?}");
    }

    // The multiline span (the bot's and Prime's probe), through routing and doctor.
    world.write("CLAUDE.md", "Mention ``\n@AGENTS.md\n`` only.\n");
    assert!(!claude_reads_agents_md(&world.checkout, &world.env.home));
    assert!(!claude_imports_agents_md(&world.checkout, &world.env.home));
    let plan = world.apply(&world.request(Action::Install, &[Client::Claude]));
    assert_eq!(changed(&plan), [".mcp.json", "trellis.md"]);
    let report = doctor::report(
        &world.env,
        Some(&world.checkout),
        Path::new("/opt/trellis/bin/trellis"),
        doctor::HookStatus::DaemonNotRunning,
    );
    let claude = &report["scopes"][0]["clients"][0];
    assert_eq!(claude["client"], "claude");
    assert_eq!(claude["clean"], true, "{claude:#}");
    assert!(
        claude["notes"]
            .to_string()
            .contains("makes Claude Code skip AGENTS.md"),
        "{claude:#}"
    );
}

/// Re-review of #1503 (Prime's probe): a hook group holding only the Trellis handler and a
/// user comment is the user's; removing the handler keeps the comment, in JSON and TOML.
#[test]
fn a_commented_hook_group_keeps_its_comment() {
    let json = r#"{"hooks":{"UserPromptSubmit":[{/* why this group exists */"hooks":[{"type":"command","command":"old # trellis:events"}]}]}}"#;
    let removed = hooks::remove_json(json, hooks::EVENTS_MARKER).unwrap();
    assert_eq!(
        removed,
        r#"{"hooks":{"UserPromptSubmit":[{/* why this group exists */"hooks":[]}]}}"#
    );
    // An edit keeps it too.
    let hook = hooks::handler("new # trellis:events");
    let edited = hooks::set_json(json, hooks::EVENTS_MARKER, &hook).unwrap();
    assert!(edited.contains("/* why this group exists */"), "{edited}");

    let toml = "[hooks]\n\n[[hooks.UserPromptSubmit]]\n# why this group exists\n[[hooks.UserPromptSubmit.hooks]]\ntype = \"command\"\ncommand = \"old # trellis:events\"\n";
    let removed = toml_ops::remove_hook(toml, hooks::EVENT, hooks::EVENTS_MARKER).unwrap();
    assert!(removed.contains("# why this group exists"), "{removed}");
    assert!(
        toml_ops::find_hook(&removed, hooks::EVENT, hooks::EVENTS_MARKER)
            .unwrap()
            .is_none()
    );
    let before_header = "[hooks]\n\n# why this group exists\n[[hooks.UserPromptSubmit]]\n[[hooks.UserPromptSubmit.hooks]]\ntype = \"command\"\ncommand = \"old # trellis:events\"\n";
    let removed = toml_ops::remove_hook(before_header, hooks::EVENT, hooks::EVENTS_MARKER).unwrap();
    assert!(removed.contains("# why this group exists"), "{removed}");
    // A group install created, with no comment, still goes whole.
    let owned = "[hooks]\n\n[[hooks.UserPromptSubmit]]\n[[hooks.UserPromptSubmit.hooks]]\ntype = \"command\"\ncommand = \"old # trellis:events\"\n";
    assert_eq!(
        toml_ops::remove_hook(owned, hooks::EVENT, hooks::EVENTS_MARKER).unwrap(),
        "[hooks]\n"
    );
}

/// Re-review of #1503: the shared AGENTS.md block stays while OpenCode is still registered in
/// any of its configs, including one install didn't prefer.
#[test]
fn the_shared_block_stays_for_an_opencode_entry_in_any_config() {
    let world = World::new();
    world.write("AGENTS.md", "# Agents\n");
    world.apply(&world.request(Action::Install, &[Client::Opencode, Client::Cursor]));
    world.write(".opencode/opencode.json", "{\n  \"model\": \"x\"\n}\n");
    assert!(installed_clients(&world).contains(&Client::Opencode));
    world.apply(&world.request(Action::Uninstall, &[Client::Cursor]));
    assert!(
        fs::read_to_string(world.checkout.join("AGENTS.md"))
            .unwrap()
            .contains("trellis:tools")
    );
}

/// Owner ruling B (2026-12-03): Copilot registers in the workspace-root `.mcp.json`, the entry
/// Claude Code uses.
#[test]
fn copilot_alone_registers_in_the_root_mcp_json() {
    let world = World::new();
    let plan = world.apply(&world.request(Action::Install, &[Client::Copilot]));
    assert_eq!(changed(&plan), [".mcp.json", "AGENTS.md"]);
    let value: Value =
        serde_json::from_str(&fs::read_to_string(world.checkout.join(".mcp.json")).unwrap())
            .unwrap();
    assert_eq!(value["mcpServers"]["trellis"]["type"], "stdio");
    assert!(!world.checkout.join(".vscode").exists());
    world.apply(&world.request(Action::Uninstall, &[Client::Copilot]));
    assert!(!world.checkout.join(".mcp.json").exists());
}

#[test]
fn claude_and_copilot_share_one_entry_kept_while_either_may_use_it() {
    let world = World::new();
    let both = [Client::Claude, Client::Copilot];
    let plan = world.apply(&world.request(Action::Install, &both));
    let mcp: Vec<_> = plan
        .changes
        .iter()
        .filter(|c| c.path.ends_with(".mcp.json"))
        .collect();
    assert_eq!(mcp.len(), 1, "one write for both clients");
    let clients: Vec<Client> = plan
        .items
        .iter()
        .filter(|item| item.path.ends_with(".mcp.json"))
        .map(|item| item.client)
        .collect();
    assert_eq!(clients, both);

    // Uninstalling Claude keeps the entry while Copilot may still use it (.vscode/ exists).
    fs::create_dir_all(world.checkout.join(".vscode")).unwrap();
    let plan = world.apply(&world.request(Action::Uninstall, &[Client::Claude]));
    assert!(
        plan.warnings.iter().any(|w| w.contains("uninstall both")),
        "{:?}",
        plan.warnings
    );
    assert!(
        fs::read_to_string(world.checkout.join(".mcp.json"))
            .unwrap()
            .contains("trellis")
    );
    // Copilot is then the last one: uninstalling it removes the entry.
    world.apply(&world.request(Action::Uninstall, &[Client::Copilot]));
    assert!(!world.checkout.join(".mcp.json").exists());
    assert!(
        !world.checkout.join("AGENTS.md").exists(),
        "no client is left to use the block"
    );

    // The other way round: Claude still present (.claude/) keeps it on Copilot's uninstall.
    world.apply(&world.request(Action::Install, &both));
    fs::create_dir_all(world.checkout.join(".claude")).unwrap();
    world.apply(&world.request(Action::Uninstall, &[Client::Copilot]));
    assert!(world.checkout.join(".mcp.json").exists());
    world.apply(&world.request(Action::Uninstall, &both));
    assert!(!world.checkout.join(".mcp.json").exists());
}

/// Ruling B: a `servers.trellis` entry an earlier install wrote to `.vscode/mcp.json` is
/// migrated by install and removed by uninstall, both in the plan.
#[test]
fn copilot_migrates_its_legacy_vscode_entry() {
    let world = World::new();
    let legacy = "{\n  \"servers\": {\n    \"github\": {\"type\": \"http\", \"url\": \"https://example.invalid\"},\n    \"trellis\": {\"type\": \"stdio\", \"command\": \"/old/trellis\", \"args\": [\"mcp\"]}\n  }\n}\n";
    world.write(".vscode/mcp.json", legacy);
    let plan = super::plan(
        &world.env,
        &world.request(Action::Install, &[Client::Copilot]),
    );
    assert_eq!(changed(&plan), [".mcp.json", "AGENTS.md", "mcp.json"]);
    assert!(
        plan.items
            .iter()
            .any(|item| item.path.ends_with(".vscode/mcp.json")
                && item.state == ItemState::Different)
    );
    apply(&plan, &mut |_| {}).unwrap();
    let vscode = fs::read_to_string(world.checkout.join(".vscode/mcp.json")).unwrap();
    assert!(
        !vscode.contains("trellis") && vscode.contains("github"),
        "{vscode}"
    );
    // Uninstall removes it too.
    world.write(".vscode/mcp.json", legacy);
    world.apply(&world.request(Action::Uninstall, &[Client::Copilot]));
    assert!(
        !fs::read_to_string(world.checkout.join(".vscode/mcp.json"))
            .unwrap()
            .contains("trellis")
    );
}
