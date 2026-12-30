//! Workspace links planning, hashing and freshness tests (#1978).

use super::workspace_links_e2e::{World, ambient_modules, base, fixture, write};
use crate::support;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::TempDir;
use trellis::producer::resident_use;

fn world(typescript: Option<&str>) -> (World, TempDir) {
    let tools = tempfile::tempdir().unwrap();
    let bin = support::fake_npm_install(tools.path(), "scip-typescript", "0.4.0");
    let package = tools
        .path()
        .join("lib/node_modules/@sourcegraph/scip-typescript");
    write(
        &package,
        "dist/src/main.js",
        "throw new Error('planning must not execute');\n",
    );
    if let Some(version) = typescript {
        write(
            &package,
            "node_modules/typescript/lib/typescript.js",
            "throw new Error('planning must not execute TypeScript');\n",
        );
        write(
            &package,
            "node_modules/typescript/package.json",
            json!({"name":"typescript","version":version,"main":"./lib/typescript.js"}).to_string(),
        );
    }
    let environment = vec![("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))];
    (World::new(&base(10), environment, &[]), tools)
}

fn setting(plan: &Value) -> Value {
    plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["name"] == "typescript.workspaceLinks")
        .unwrap()["value"]
        .clone()
}

#[test]
fn installed_compiler_is_read_from_verified_producer_without_execution() {
    let (world, _tools) = world(Some("5.9.3"));
    let plan = world.plan();
    assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 2);
    assert!(setting(&plan)["tableSha256"].is_string());
    assert_eq!(
        plan["inputs"]["packageProjects"]["table"]["links"]["typescript"],
        "5.9.3"
    );
    assert!(
        plan["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg.as_str().is_some_and(|arg| arg.ends_with("/driver.cjs")))
    );
}

#[test]
fn other_typescript_version_uses_unchanged_no_links_path() {
    for compiler in [None, Some("5.8.3")] {
        let (world, _tools) = world(compiler);
        let plan = world.plan();
        assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 1);
        assert_eq!(
            plan["inputs"]["packageProjects"]["workspaceLinksReason"],
            "typescriptVersion"
        );
        let prepared = world.prepared();
        assert_eq!(
            prepared.build(&world.store(), None, "/run")["inputs"]["packageProjects"]["table"],
            plan["inputs"]["packageProjects"]["table"]
        );
        let expected = setting(&plan);
        assert!(
            expected["tableSha256"].is_string(),
            "version admission must not shape settings"
        );
    }
}

#[test]
fn producer_compiler_admission_does_not_change_common_workspace_settings() {
    let mut common = None;
    for compiler in [None, Some("5.8.3"), Some("5.9.3")] {
        let (world, _tools) = world(compiler);
        let plan = world.plan();
        let settings = setting(&plan);
        if let Some(expected) = &common {
            assert_eq!(&settings, expected);
        } else {
            common = Some(settings);
        }
        assert_eq!(
            plan["inputs"]["packageProjects"]["table"]["version"],
            if compiler == Some("5.9.3") { 2 } else { 1 }
        );
    }
}

#[test]
fn unsupported_installed_compiler_entry_keeps_the_no_links_path() {
    for main in [Value::Null, json!("./other.js")] {
        let (world, tools) = world(Some("5.9.3"));
        write(
            tools.path(),
            "lib/node_modules/@sourcegraph/scip-typescript/node_modules/typescript/package.json",
            json!({"name":"typescript","version":"5.9.3","main":main}).to_string(),
        );
        let plan = world.plan();
        assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 1);
        assert_eq!(
            plan["inputs"]["packageProjects"]["workspaceLinksReason"],
            "typescriptVersion"
        );
    }
}

#[test]
fn other_scip_typescript_version_keeps_the_existing_pin_guard() {
    let tools = tempfile::tempdir().unwrap();
    let bin = support::fake_npm_install(tools.path(), "scip-typescript", "0.3.0");
    let world = World::new(
        &base(10),
        vec![("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()))],
        &[],
    );
    let output = world
        .command("plan")
        .args(["--trust", "restricted"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("producer_unavailable"));
}

#[test]
fn uncaptured_member_manifest_unreadable_keeps_table_and_blocks_hoisted_fallback() {
    let (seed, _tools) = world(Some("5.9.3"));
    let mut tree = base(10);
    tree.insert("settings/package.json".into(), "{ unreadable".into());
    tree.insert(
        "package.json".into(),
        json!({"name":"root","version":"1.0.0",
        "workspaces":["app","packages/*","settings"],
        "dependencies":{"@test/foo":"workspace:*"}})
        .to_string(),
    );
    let lock = tree.get_mut("yarn.lock").unwrap();
    *lock = lock.replace("\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n",
        "\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n  dependencies:\n    \"@test/foo\": \"workspace:*\"\n");
    lock.push_str(
        "\n\"settings@workspace:settings\":\n  resolution: \"settings@workspace:settings\"\n",
    );
    let world = World::new(&tree, seed.environment.clone(), &[]);
    let plan = world.plan();
    assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 2);
    assert_eq!(
        plan["inputs"]["packageProjects"]["table"]["links"]["rootDeclared"],
        json!({})
    );
    assert_eq!(
        plan["inputs"]["packageProjects"]["table"]["links"]["declared"]["app"]["@test/foo"],
        "packages/foo"
    );
    assert!(
        !plan["inputs"]["packageProjects"]["table"]["members"]
            .as_array()
            .unwrap()
            .contains(&json!("settings")),
        "settings-only members cannot become projects or owners"
    );
}

#[test]
fn workspace_setting_change_changes_plan_sha256_but_not_approval() {
    let (world, _tools) = world(Some("5.9.3"));
    let before = world.plan();
    let prepared = world.prepared();
    let environment = trellis::producer::detect::Environment::from_process().unwrap();
    let approval = trellis::producer::plan::template_sha256(&prepared, &environment);
    write(
        &world.checkout.root,
        ".yarnrc.yml",
        "nodeLinker: node-modules\nenableTransparentWorkspaces: false\nnpmAuthToken: never-report-this\n",
    );
    let after = world.plan();
    assert_ne!(before["planSha256"], after["planSha256"]);
    assert_ne!(setting(&before), setting(&after));
    assert_eq!(
        before["inputs"]["sourceRevision"],
        after["inputs"]["sourceRevision"]
    );
    assert_eq!(
        approval,
        trellis::producer::plan::template_sha256(&world.prepared(), &environment)
    );
    assert!(!after.to_string().contains("never-report-this"));
}

#[test]
fn active_zero_candidate_table_selects_full_batch_and_materializes_inputs() {
    let (world, _tools) = world(Some("5.9.3"));
    // This plan contains no package config at all; the authored program still uses links.
    // Remove before capture by constructing a fresh checkout, rather than racing the watcher.
    let mut tree = base(10);
    tree.remove("packages/foo/tsconfig.json");
    let world = World::new(&tree, world.environment.clone(), &[]);
    let plan = world.plan();
    assert_eq!(
        plan["inputs"]["packageProjects"]["table"]["candidates"],
        json!([])
    );
    assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 2);
    let prepared = world.prepared();
    assert_eq!(
        resident_use::unserved(&prepared.row, &prepared.settings),
        Some("workspace_links_require_batch")
    );
    let generated = tempfile::tempdir().unwrap();
    // Materialization is crate-private; the public binding still proves the actual command
    // names the bound driver and v2 table, even with no candidates.
    assert_eq!(
        prepared.build(&world.store(), None, generated.path().to_str().unwrap())["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|arg| arg.as_str().is_some_and(|arg| arg.ends_with("/driver.cjs")))
            .count(),
        1
    );
}

#[test]
fn no_candidates_no_links_keeps_stock_and_has_no_generated_wrapper() {
    let (seed, _tools) = world(Some("5.9.3"));
    let mut tree = base(10);
    tree.remove(".yarnrc.yml");
    tree.remove("packages/foo/tsconfig.json");
    let world = World::new(&tree, seed.environment.clone(), &[]);
    let plan = world.plan();
    assert_eq!(plan["inputs"]["packageProjects"]["table"]["version"], 1);
    assert!(
        !plan["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg.as_str().is_some_and(|arg| arg.ends_with("/driver.cjs")))
    );
}

#[test]
fn six_c2_fixtures_keep_exact_names_and_literal_leading_space_path() {
    let manifest: Value = serde_json::from_str(include_str!(
        "../fixtures/producer/workspace-links/integration/cases.json"
    ))
    .unwrap();
    let names: Vec<_> = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| case["fixture"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "pathslot",
            "closure",
            "closure-workspace",
            "hoisting",
            "round3-paths",
            "ignore"
        ]
    );
    for name in names {
        let tree = fixture(name);
        assert!(tree.contains_key("app/use.ts"), "{name}");
        assert!(tree.contains_key("yarn.lock"), "{name}");
    }
    assert_eq!(fixture("ignore")[".gitignore"], " relay/\n");
    assert!(fixture("ignore").contains_key(" relay/index.ts"));
}

#[test]
fn next_plan_only_inputs_do_not_change_captured_basis() {
    let (seed, _tools) = world(Some("5.9.3"));
    let before = seed.plan();
    write(
        &seed.checkout.root,
        "packages/foo/.yarnrc.yml",
        "nodeLinker: node-modules\n",
    );
    let after = seed.plan();
    assert_eq!(
        before["inputs"]["sourceRevision"],
        after["inputs"]["sourceRevision"]
    );
    assert_ne!(before["planSha256"], after["planSha256"]);
    assert!(
        setting(&after)["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["reason"] == "boundary" && reason["importer"] == "packages/foo")
    );
    // Creating a plan is read-only even when a boundary changes eligibility.
    assert!(
        !Path::new(seed.checkout.root.to_str().unwrap())
            .join("node_modules")
            .exists()
    );
    assert!(
        !fs::read_dir(support::state_dir(&seed.checkout).join("runs"))
            .is_ok_and(|mut entries| entries.next().is_some())
    );
}

#[test]
fn source_ancestor_markers_are_found_through_real_capture() {
    for marker in ["yarn.lock", ".yarnrc.yml"] {
        let (seed, _tools) = world(Some("5.9.3"));
        let mut tree = base(10);
        tree.insert(
            "app/src/sub/use.ts".into(),
            "import {who} from '@test/foo'; export function nested(){return who();}\n".into(),
        );
        tree.insert(format!("app/src/sub/{marker}"), String::new());
        let world = World::new(&tree, seed.environment.clone(), &[]);
        let prepared = world.prepared();
        assert!(
            prepared
                .basis
                .requested_paths
                .iter()
                .any(|path| path == "app/src/sub/use.ts")
        );
        assert!(
            !prepared
                .basis
                .inputs
                .config
                .iter()
                .chain(&prepared.basis.inputs.dependencies)
                .any(|input| input.path == format!("app/src/sub/{marker}"))
        );
        let plan = world.plan();
        assert!(
            plan["inputs"]["packageProjects"]["table"]["links"]["boundaries"]
                .as_array()
                .unwrap()
                .contains(&json!("app/src/sub")),
            "{plan}"
        );
    }
}

#[test]
fn uncaptured_symlinked_nested_manifest_is_a_real_plan_boundary() {
    let (seed, _tools) = world(Some("5.9.3"));
    let mut tree = base(10);
    tree.insert(
        "app/src/sub/use.ts".into(),
        "import {who} from '@test/foo'; export function nested(){return who();}\n".into(),
    );
    tree.insert(
        "unavailable-manifest.json".into(),
        json!({"type":"module","dependencies":{}}).to_string(),
    );
    let world = World::new_with_setup(&tree, seed.environment.clone(), &[], |root| {
        std::os::unix::fs::symlink(
            root.join("unavailable-manifest.json"),
            root.join("app/src/sub/package.json"),
        )
        .unwrap();
    });
    let prepared = world.prepared();
    assert!(
        prepared
            .basis
            .requested_paths
            .iter()
            .any(|path| path == "app/src/sub/use.ts")
    );
    assert!(
        !prepared
            .basis
            .inputs
            .config
            .iter()
            .any(|input| input.path == "app/src/sub/package.json")
    );
    let plan = world.plan();
    assert!(
        plan["inputs"]["packageProjects"]["table"]["links"]["boundaries"]
            .as_array()
            .unwrap()
            .contains(&json!("app/src/sub")),
        "{plan}"
    );
}

#[test]
fn plain_yarn_and_pairless_workspaces_keep_the_resident_path() {
    for no_workspaces in [true, false] {
        let (seed, _tools) = world(Some("5.9.3"));
        let mut tree = base(10);
        tree.remove("packages/foo/tsconfig.json");
        if no_workspaces {
            tree.insert(
                "package.json".into(),
                json!({"name":"root","version":"1.0.0"}).to_string(),
            );
            tree.insert("yarn.lock".into(), "__metadata:\n  version: 10\n\n\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n".into());
        } else {
            tree.insert(
                "app/package.json".into(),
                json!({"name":"app","version":"1.0.0"}).to_string(),
            );
            let lock = tree.get_mut("yarn.lock").unwrap();
            *lock = lock.replace("  dependencies:\n    \"@test/foo\": \"workspace:*\"\n", "");
        }
        let world = World::new(&tree, seed.environment.clone(), &[]);
        let plan = world.plan();
        assert_eq!(
            plan["inputs"]["packageProjects"]["table"]["version"], 1,
            "{plan}"
        );
        assert!(setting(&plan)["tableSha256"].is_null(), "{plan}");
        assert!(
            setting(&plan)["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason["reason"] == "noDeclaration"),
            "{plan}"
        );
        let prepared = world.prepared();
        assert_eq!(
            resident_use::unserved(&prepared.row, &prepared.settings),
            None
        );
    }
}

#[test]
fn oversized_member_source_is_not_captured_even_as_a_positive_entry() {
    let (seed, _tools) = world(Some("5.9.3"));
    let mut tree = base(10);
    tree.insert(
        "packages/foo/src/index.ts".into(),
        format!(
            "//{}\nexport function who(){{return 1;}}\n",
            "x".repeat(2_097_152)
        ),
    );
    let world = World::new(&tree, seed.environment.clone(), &[]);
    let prepared = world.prepared();
    assert!(
        prepared
            .basis
            .inputs
            .config
            .iter()
            .chain(&prepared.basis.inputs.dependencies)
            .any(|input| input.path == "packages/foo/package.json")
    );
    assert!(
        prepared
            .basis
            .requested_paths
            .iter()
            .any(|path| path == "packages/foo/src/index.ts")
    );
    let plan = world.plan();
    assert!(
        plan["inputs"]["packageProjects"]["table"]["links"]["notCaptured"]
            .as_array()
            .unwrap()
            .contains(&json!("packages/foo/src/index.ts")),
        "{plan}"
    );
}

/// #2058: only a generated project with the pinned versions gets the driver for its ambient
/// modules, and it alone doesn't keep the run from the resident server.
#[test]
fn a_generated_project_uses_the_driver_only_with_the_pinned_versions() {
    let mut own_config = ambient_modules(false);
    own_config.insert("tsconfig.json".into(), "{}".into());
    // Without declared workspaces it has no packages that would need the driver (#1873).
    own_config.insert("package.json".into(), r#"{"name":"root"}"#.into());
    for (compiler, tree, scoped) in [
        (Some("5.9.3"), ambient_modules(false), true),
        (Some("5.9.3"), own_config, false),
        (Some("5.8.3"), ambient_modules(false), false),
        (None, ambient_modules(false), false),
    ] {
        let (seed, _tools) = world(compiler);
        let world = World::new(&tree, seed.environment.clone(), &[]);
        let plan = world.plan();
        let argv: Vec<_> = plan["command"]["argv"].as_array().unwrap().iter().collect();
        let named = |end: &str| {
            argv.iter()
                .filter(|arg| arg.as_str().unwrap().ends_with(end))
                .count()
        };
        assert_eq!(named("/driver.cjs"), usize::from(scoped), "{argv:?}");
        assert_eq!(named("/main.js"), 1, "{argv:?}");
        let table = &plan["inputs"]["packageProjects"]["table"];
        assert_eq!(table["version"], 1);
        assert_eq!(table["candidates"], json!([]));
        assert_eq!(
            table.get("generated"),
            scoped.then_some(&json!(true)),
            "{table}"
        );
        let prepared = world.prepared();
        assert_eq!(
            prepared.rules.arg("--generated-project"),
            scoped.then_some("true")
        );
        assert_eq!(
            resident_use::unserved(&prepared.row, &prepared.settings),
            None
        );
    }
}
