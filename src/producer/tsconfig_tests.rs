//! #799: a root `tsconfig.json` package `extends` is supplied from the checkout's
//! `node_modules`, replaced by the generated tsconfig when the package is not there, and a
//! typed refusal otherwise.
use super::profiles::{self, Generated, Rules, Target};
use super::settings::{Source, TsProject};
use super::tsconfig::{self, CONFIG_UNRESOLVED, MAX_CHAIN_FILES, MAX_FILE_BYTES};
use super::worktree::{self, RetainedInputs, RetainedSource, RootInput};
use super::{ProducerName, TrustProfile};
use anyhow::Result;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::atomic::AtomicBool};

const KY_ROOT: &str = r#"{
  // JSONC, as ky's is.
  "extends": "@sindresorhus/tsconfig",
  "compilerOptions": {"outDir": "distribution",},
  "include": ["source"],
}"#;

fn ts_rules() -> Rules {
    profiles::rules(
        &profiles::row(
            Target::Real(ProducerName::ScipTypescript),
            TrustProfile::Restricted,
        )
        .unwrap(),
    )
}

fn inputs(root: &str) -> RetainedInputs {
    RetainedInputs {
        config: vec![RootInput {
            path: "tsconfig.json".into(),
            bytes: root.as_bytes().to_vec(),
        }],
        dependencies: vec![],
    }
}

fn write(workspace: &Path, path: &str, bytes: &[u8]) {
    let path = workspace.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn apply(root: &str, workspace: &Path) -> Result<Rules> {
    let mut rules = ts_rules();
    tsconfig::apply(&mut rules, &inputs(root), workspace, None)?;
    Ok(rules)
}

fn generated<'a>(rules: &'a Rules, path: &str) -> &'a Generated {
    rules
        .generated
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("no {path}: {:?}", rules.generated))
}

fn json_of(file: &Generated) -> Value {
    serde_json::from_slice(&file.bytes).unwrap()
}

fn refusal(root: &str, workspace: &Path) -> String {
    let error = apply(root, workspace).unwrap_err().to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    error
}

#[test]
fn package_in_node_modules_is_supplied_and_root_extends_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let base = br#"{"compilerOptions": {"strict": true, /* c */ "target": "es2022"}}"#;
    write(
        dir.path(),
        "node_modules/@sindresorhus/tsconfig/tsconfig.json",
        base,
    );
    write(
        dir.path(),
        "node_modules/@sindresorhus/tsconfig/package.json",
        br#"{"name":"@sindresorhus/tsconfig","exports":"./tsconfig.json"}"#,
    );
    let rules = apply(KY_ROOT, dir.path()).unwrap();

    assert_eq!(rules.omit.len(), 1);
    assert_eq!(rules.omit[0].path, "tsconfig.json");
    assert!(rules.omit[0].reason.contains("\"@sindresorhus/tsconfig\""));
    let root = generated(&rules, "worktree/tsconfig.json");
    assert!(!root.default_only, "the rewritten root is not a default");
    let root = json_of(root);
    assert_eq!(
        root["extends"],
        "./node_modules/@sindresorhus/tsconfig/tsconfig.json"
    );
    assert_eq!(root["include"], json!(["source"]));
    assert_eq!(root["compilerOptions"]["outDir"], "distribution");
    // A base with no package `extends` is supplied byte for byte.
    assert_eq!(
        generated(
            &rules,
            "worktree/node_modules/@sindresorhus/tsconfig/tsconfig.json"
        )
        .bytes,
        base
    );
    assert_eq!(rules.generated.len(), 2, "{:?}", rules.generated);
}

#[test]
fn chains_follow_relative_and_nested_package_extends() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "node_modules/a/package.json",
        br#"{"name":"a","tsconfig":"configs/base.json"}"#,
    );
    write(
        dir.path(),
        "node_modules/a/configs/base.json",
        br#"{"extends": ["./strict", "b/tsconfig.json"]}"#,
    );
    write(dir.path(), "node_modules/a/configs/strict.json", b"{}");
    // `b` is found in the root node_modules from inside `a`.
    write(
        dir.path(),
        "node_modules/b/tsconfig.json",
        b"{\"compilerOptions\":{}}",
    );
    let rules = apply(r#"{"extends": ["a", "./local.json"]}"#, dir.path()).unwrap();

    let root = json_of(generated(&rules, "worktree/tsconfig.json"));
    assert_eq!(
        root["extends"],
        json!(["./node_modules/a/configs/base.json", "./local.json"])
    );
    let base = json_of(generated(
        &rules,
        "worktree/node_modules/a/configs/base.json",
    ));
    assert_eq!(
        base["extends"],
        json!(["./strict", "../../b/tsconfig.json"])
    );
    generated(&rules, "worktree/node_modules/a/configs/strict.json");
    generated(&rules, "worktree/node_modules/b/tsconfig.json");
}

#[test]
fn absent_package_falls_back_to_the_generated_tsconfig_and_records_it() {
    let dir = tempfile::tempdir().unwrap();
    for setup in [
        // No node_modules at all.
        None,
        // The package directory holds no config.
        Some(("node_modules/@sindresorhus/tsconfig/readme.md", &b"x"[..])),
    ] {
        if let Some((path, bytes)) = setup {
            write(dir.path(), path, bytes);
        }
        let rules = apply(KY_ROOT, dir.path()).unwrap();
        assert_eq!(rules.omit.len(), 1);
        assert_eq!(rules.omit[0].path, "tsconfig.json");
        assert!(
            rules.omit[0]
                .reason
                .contains("the generated tsconfig.json replaces it"),
            "{}",
            rules.omit[0].reason
        );
        assert!(rules.omit[0].reason.contains("@sindresorhus/tsconfig"));
        // The default-only generated config is kept, and nothing else is added.
        assert_eq!(rules.generated, ts_rules().generated);
    }
}

#[test]
fn fallback_layout_lists_the_omission_and_the_generated_default() {
    let dir = tempfile::tempdir().unwrap();
    let rules = apply(KY_ROOT, dir.path()).unwrap();
    let layout = worktree::layout(&inputs(KY_ROOT), &rules);
    assert!(layout.config.is_empty(), "{:?}", layout.config);
    assert_eq!(layout.omitted.len(), 1);
    assert_eq!(layout.omitted[0].0, "tsconfig.json");
    assert_eq!(layout.generated.len(), 1);
    assert_eq!(layout.generated[0].path, "worktree/tsconfig.json");
}

/// These configs, and a source `{}` at this path.
struct WithSource(RetainedInputs, String);

impl RetainedSource for WithSource {
    fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
        visit(&self.1, b"{}".to_vec())
    }

    fn components(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        Retained(self.0.clone()).components()
    }
}

/// A retained revision holding one source and these configs.
struct Retained(RetainedInputs);

impl RetainedSource for Retained {
    fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
        visit("source/index.ts", b"export const a = 1;\n".to_vec())
    }

    fn components(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        let config = self.0.config.iter().map(|file| {
            json!({"path": file.path, "type": "present", "bytes": hex::encode(&file.bytes), "byteLength": file.bytes.len()})
        });
        Ok((config.collect(), vec![]))
    }
}

#[test]
fn materialized_worktree_holds_the_supplied_or_generated_config() {
    let workspace = tempfile::tempdir().unwrap();
    let source = Retained(inputs(KY_ROOT));

    // Absent: the generated default is the worktree's tsconfig.json.
    let rules = apply(KY_ROOT, workspace.path()).unwrap();
    let run = tempfile::tempdir().unwrap();
    worktree::materialize(&source, &rules, run.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read(run.path().join("worktree/tsconfig.json")).unwrap(),
        profiles::SCIP_TYPESCRIPT_TSCONFIG
    );

    // Present: the rewritten root and the package's config.
    write(
        workspace.path(),
        "node_modules/@sindresorhus/tsconfig/tsconfig.json",
        b"{}",
    );
    let rules = apply(KY_ROOT, workspace.path()).unwrap();
    let run = tempfile::tempdir().unwrap();
    worktree::materialize(&source, &rules, run.path(), &AtomicBool::new(false)).unwrap();
    let root: Value =
        serde_json::from_slice(&fs::read(run.path().join("worktree/tsconfig.json")).unwrap())
            .unwrap();
    assert_eq!(
        root["extends"],
        "./node_modules/@sindresorhus/tsconfig/tsconfig.json"
    );
    assert_eq!(
        fs::read(
            run.path()
                .join("worktree/node_modules/@sindresorhus/tsconfig/tsconfig.json")
        )
        .unwrap(),
        b"{}"
    );
    assert!(run.path().join("worktree/source/index.ts").is_file());
}

#[test]
fn unusable_extends_is_a_typed_refusal_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let error = refusal(r#"{"extends": 7}"#, dir.path());
    assert!(error.contains("extends 7"), "{error}");
    assert!(error.contains("not a string or an array"), "{error}");

    write(dir.path(), "node_modules/bad-json/tsconfig.json", b"{ nope");
    let error = refusal(r#"{"extends": "bad-json"}"#, dir.path());
    assert!(error.contains("extends \"bad-json\""), "{error}");
    assert!(error.contains("is not a JSON object"), "{error}");

    write(
        dir.path(),
        "node_modules/cycle/tsconfig.json",
        br#"{"extends":"./tsconfig.json"}"#,
    );
    assert!(refusal(r#"{"extends": "cycle"}"#, dir.path()).contains("extends itself"));

    write(
        dir.path(),
        "node_modules/escape/tsconfig.json",
        br#"{"extends":"../../tsconfig.json"}"#,
    );
    assert!(refusal(r#"{"extends": "escape"}"#, dir.path()).contains("leaves the checkout's"));

    write(
        dir.path(),
        "node_modules/exported/package.json",
        br#"{"exports":"../elsewhere.json"}"#,
    );
    assert!(refusal(r#"{"extends": "exported"}"#, dir.path()).contains("leaves"));

    let large = vec![b' '; MAX_FILE_BYTES as usize + 1];
    write(dir.path(), "node_modules/large/tsconfig.json", &large);
    assert!(refusal(r#"{"extends": "large"}"#, dir.path()).contains("larger than"));

    assert!(refusal(r#"{"extends": "@scope"}"#, dir.path()).contains("not a valid package"));
}

#[test]
fn a_chain_over_the_file_bound_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for at in 0..=MAX_CHAIN_FILES {
        let next = format!(r#"{{"extends":"./c{}.json"}}"#, at + 1);
        write(
            dir.path(),
            &format!("node_modules/deep/c{at}.json"),
            next.as_bytes(),
        );
    }
    write(
        dir.path(),
        "node_modules/deep/package.json",
        br#"{"tsconfig":"c0.json"}"#,
    );
    let error = refusal(r#"{"extends": "deep"}"#, dir.path());
    assert!(
        error.contains(&format!("more than {MAX_CHAIN_FILES} files")),
        "{error}"
    );
}

#[test]
fn roots_without_a_package_extends_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    for root in [
        r#"{"compilerOptions": {}}"#,
        r#"{"extends": "./base.json"}"#,
        r#"{"extends": ["../outside.json", "/abs.json"]}"#,
    ] {
        let rules = apply(root, dir.path()).unwrap();
        assert_eq!(rules, ts_rules(), "{root}");
    }
    // No root tsconfig.json: nothing to do.
    let mut rules = ts_rules();
    tsconfig::apply(&mut rules, &RetainedInputs::default(), dir.path(), None).unwrap();
    assert_eq!(rules, ts_rules());
}

/// #808 review: conditions are matched in the manifest's order, as TypeScript 5.9.3 matches
/// them (`types` first here gives `strict: true`), not in sorted key order, and a condition
/// whose target is missing passes to the next.
#[test]
fn conditional_exports_keep_the_manifest_order() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "node_modules/base/package.json",
        br#"{"exports":{"types":"./types.json","default":"./default.json"}}"#,
    );
    write(
        dir.path(),
        "node_modules/base/types.json",
        br#"{"compilerOptions":{"strict":true}}"#,
    );
    write(
        dir.path(),
        "node_modules/base/default.json",
        br#"{"compilerOptions":{"strict":false}}"#,
    );
    let rules = apply(r#"{"extends":"base"}"#, dir.path()).unwrap();
    assert_eq!(
        json_of(generated(&rules, "worktree/tsconfig.json"))["extends"],
        "./node_modules/base/types.json"
    );

    // `import` is not a condition of a config lookup; `default` after it still matches.
    write(
        dir.path(),
        "node_modules/base/package.json",
        br#"{"exports":{".":{"import":"./types.json","default":"./default.json"}}}"#,
    );
    let rules = apply(r#"{"extends":"base"}"#, dir.path()).unwrap();
    assert_eq!(
        json_of(generated(&rules, "worktree/tsconfig.json"))["extends"],
        "./node_modules/base/default.json"
    );

    // A matching condition whose file is missing passes to the next one.
    write(
        dir.path(),
        "node_modules/base/package.json",
        br#"{"exports":{"types":"./gone.json","default":"./default.json"}}"#,
    );
    let rules = apply(r#"{"extends":"base"}"#, dir.path()).unwrap();
    assert_eq!(
        json_of(generated(&rules, "worktree/tsconfig.json"))["extends"],
        "./node_modules/base/default.json"
    );
}

fn packages(dir: &Path, count: usize) -> String {
    let mut names = Vec::new();
    for i in 0..count {
        let name = format!("p{i}");
        write(
            dir,
            &format!("node_modules/{name}/package.json"),
            br#"{"tsconfig":"tsconfig.json"}"#,
        );
        write(dir, &format!("node_modules/{name}/tsconfig.json"), b"{}");
        names.push(name);
    }
    json!({ "extends": names }).to_string()
}

/// #808 review: manifests count toward the file bound. Eight packages read 16 files (eight
/// manifests and eight configs); nine read 18.
#[test]
fn the_file_bound_counts_manifests() {
    let dir = tempfile::tempdir().unwrap();
    let at_bound = packages(dir.path(), MAX_CHAIN_FILES / 2);
    let rules = apply(&at_bound, dir.path()).unwrap();
    assert_eq!(rules.generated.len(), 1 + MAX_CHAIN_FILES / 2);

    let over = packages(dir.path(), MAX_CHAIN_FILES / 2 + 1);
    let error = refusal(&over, dir.path());
    assert!(
        error.contains(&format!("reads more than {MAX_CHAIN_FILES} files")),
        "{error}"
    );
}

/// #808 review: an error other than absence is a typed refusal, never the fallback.
#[test]
fn a_permission_error_is_refused_not_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "node_modules/base/tsconfig.json", b"{}");
    let package = dir.path().join("node_modules/base");
    fs::set_permissions(&package, fs::Permissions::from_mode(0o000)).unwrap();
    let result = apply(r#"{"extends":"base"}"#, dir.path());
    fs::set_permissions(&package, fs::Permissions::from_mode(0o700)).unwrap();
    let error = result.unwrap_err().to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(error.contains("extends \"base\""), "{error}");
    assert!(error.contains("ermission denied"), "{error}");
}

/// #808 review: a config path that is not a regular file is refused, never the fallback.
#[test]
fn a_non_regular_config_is_refused_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("node_modules/base/tsconfig.json")).unwrap();
    let error = refusal(r#"{"extends":"base"}"#, dir.path());
    assert!(error.contains("is not a regular file"), "{error}");

    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("node_modules/base/package.json")).unwrap();
    let error = refusal(r#"{"extends":"base"}"#, dir.path());
    assert!(
        error.contains("package.json is not a regular file"),
        "{error}"
    );
}

/// pnpm's layout: `node_modules/preset` is a link into `.pnpm`, and the preset's own
/// dependency `base` is installed beside its real directory, in another version than the root's.
fn pnpm_layout(workspace: &Path, preset: &[u8]) {
    let store = "node_modules/.pnpm/preset@1.0.0/node_modules";
    write(workspace, &format!("{store}/preset/tsconfig.json"), preset);
    write(
        workspace,
        &format!("{store}/base/tsconfig.json"),
        br#"{"compilerOptions":{"target":"es2015"}}"#,
    );
    write(
        workspace,
        "node_modules/base/tsconfig.json",
        br#"{"compilerOptions":{"target":"es5"}}"#,
    );
    std::os::unix::fs::symlink(
        ".pnpm/preset@1.0.0/node_modules/preset",
        workspace.join("node_modules/preset"),
    )
    .unwrap();
}

/// #1986: a preset found by package name is read as the file at its real path, as TypeScript
/// 5.9.3 reads it, so its own package `extends` finds the dependency beside it.
#[test]
fn a_linked_presets_own_package_extends_is_looked_up_from_its_real_path() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base/tsconfig.json"}"#);
    let rules = apply(r#"{"extends":"preset/tsconfig.json"}"#, dir.path()).unwrap();

    let store = "node_modules/.pnpm/preset@1.0.0/node_modules";
    assert_eq!(
        json_of(generated(&rules, "worktree/tsconfig.json"))["extends"],
        format!("./{store}/preset/tsconfig.json")
    );
    assert_eq!(
        json_of(generated(
            &rules,
            &format!("worktree/{store}/preset/tsconfig.json")
        ))["extends"],
        "../base/tsconfig.json"
    );
    assert_eq!(
        json_of(generated(
            &rules,
            &format!("worktree/{store}/base/tsconfig.json")
        ))["compilerOptions"]["target"],
        "es2015"
    );
    assert_eq!(rules.generated.len(), 3, "{:?}", rules.generated);
}

/// The dependency exists only beside the real directory, so a lookup from the link finds none
/// and the generated tsconfig would replace a root config whose install is complete (#1986).
#[test]
fn a_linked_presets_dependency_missing_from_the_root_is_found() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base/tsconfig.json"}"#);
    fs::remove_dir_all(dir.path().join("node_modules/base")).unwrap();
    let rules = apply(r#"{"extends":"preset/tsconfig.json"}"#, dir.path()).unwrap();
    generated(
        &rules,
        "worktree/node_modules/.pnpm/preset@1.0.0/node_modules/base/tsconfig.json",
    );
}

/// #1986: a relative `extends` keeps the path as written, even through a linked directory,
/// since TypeScript bases that config's relative options, and its package lookups, on it.
#[test]
fn a_relative_extends_through_a_linked_directory_keeps_its_written_path() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"./config/base.json"}"#);
    let store = "node_modules/.pnpm/preset@1.0.0/node_modules";
    let shared = br#"{"compilerOptions":{"baseUrl":"."},"extends":"base"}"#;
    write(dir.path(), "node_modules/shared/deep/base.json", shared);
    write(
        dir.path(),
        "node_modules/shared/node_modules/base/tsconfig.json",
        b"{}",
    );
    std::os::unix::fs::symlink(
        dir.path().join("node_modules/shared/deep"),
        dir.path().join(format!("{store}/preset/config")),
    )
    .unwrap();
    let rules = apply(r#"{"extends":"preset/tsconfig.json"}"#, dir.path()).unwrap();

    // The relative specifier is unchanged, so the preset is supplied byte for byte.
    assert_eq!(
        generated(&rules, &format!("worktree/{store}/preset/tsconfig.json")).bytes,
        br#"{"extends":"./config/base.json"}"#
    );
    let base = json_of(generated(
        &rules,
        &format!("worktree/{store}/preset/config/base.json"),
    ));
    assert_eq!(base["compilerOptions"]["baseUrl"], ".");
    assert_eq!(base["extends"], "../../base/tsconfig.json");
    generated(&rules, &format!("worktree/{store}/base/tsconfig.json"));
    assert_eq!(rules.generated.len(), 4, "{:?}", rules.generated);
}

/// #1986: the nearest package decides. When it is there but invalid or outside the checkout's
/// `node_modules`, the root's version is not used in its place.
#[test]
fn an_unusable_nearest_package_is_refused_not_passed_over() {
    let store = "node_modules/.pnpm/preset@1.0.0/node_modules/base";
    let root = r#"{"extends":"preset/tsconfig.json"}"#;

    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base/tsconfig.json"}"#);
    write(dir.path(), &format!("{store}/tsconfig.json"), b"{ nope");
    assert!(refusal(root, dir.path()).contains("is not a JSON object"));

    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "tsconfig.json", b"{}");
    fs::remove_dir_all(dir.path().join(store)).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join(store)).unwrap();
    assert!(refusal(root, dir.path()).contains("outside the checkout's node_modules"));
}

/// Apply the root config of `files` and materialize the worktree.
fn worktree_of(files: &[(&str, &[u8])], workspace: &Path) -> (Rules, tempfile::TempDir) {
    let mut rules = ts_rules();
    tsconfig::apply(&mut rules, &retained(files), workspace, None).unwrap();
    let run = tempfile::tempdir().unwrap();
    let source = Retained(retained(files));
    worktree::materialize(&source, &rules, run.path(), &AtomicBool::new(false)).unwrap();
    (rules, run)
}

/// #1998 review: a config the root reaches by a relative `extends` can itself extend the linked
/// preset by a relative path. It gets a full copy at the path as written, with lookups from
/// there, and isn't rewritten itself.
#[test]
fn a_captured_config_reaches_the_linked_preset_too() {
    let store = "node_modules/.pnpm/preset@1.0.0/node_modules";
    let root: &[u8] = br#"{"extends":["preset/tsconfig.json","./tsconfig.local.json"]}"#;
    let preset = br#"{"compilerOptions":{"baseUrl":"."},"extends":"base"}"#;
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), preset);

    let by_path: &[u8] = br#"{"extends":"./node_modules/preset/tsconfig.json"}"#;
    let files = [("tsconfig.json", root), ("tsconfig.local.json", by_path)];
    let (_, run) = worktree_of(&files, dir.path());
    let read = |path: &str| fs::read(run.path().join("worktree").join(path)).unwrap();
    let extends =
        |path: &str| serde_json::from_slice::<Value>(&read(path)).unwrap()["extends"].clone();
    assert_eq!(
        extends("tsconfig.json"),
        json!([
            format!("./{store}/preset/tsconfig.json"),
            "./tsconfig.local.json"
        ])
    );
    assert_eq!(read("tsconfig.local.json"), by_path);
    assert_eq!(
        extends("node_modules/preset/tsconfig.json"),
        "../base/tsconfig.json"
    );
    assert_eq!(
        read("node_modules/base/tsconfig.json"),
        br#"{"compilerOptions":{"target":"es5"}}"#
    );
    assert_eq!(
        read(&format!("{store}/base/tsconfig.json")),
        br#"{"compilerOptions":{"target":"es2015"}}"#
    );
}

/// #1998 review: a captured config that names the linked preset by package gets a config where
/// the name is found, which forwards to the real path; also the base of a referenced project.
#[test]
fn a_captured_config_naming_the_linked_preset_is_forwarded() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base"}"#);
    let by_name: &[u8] = br#"{"extends":"preset/tsconfig.json"}"#;
    let root: &[u8] = br#"{"extends":["preset/tsconfig.json","./tsconfig.local.json"]}"#;
    let with_lib: &[u8] = br#"{"extends":"preset/tsconfig.json","references":[{"path":"./lib"}]}"#;
    let lib: &[u8] = br#"{"extends":"../tsconfig.base.json"}"#;
    let cases: [&[(&str, &[u8])]; 2] = [
        &[("tsconfig.json", root), ("tsconfig.local.json", by_name)],
        &[
            ("tsconfig.json", with_lib),
            ("lib/tsconfig.json", lib),
            ("tsconfig.base.json", by_name),
        ],
    ];
    for files in cases {
        let (rules, run) = worktree_of(files, dir.path());
        assert_eq!(rules.generated.len(), 4, "{:?}", rules.generated);
        let read = |path: &str| fs::read(run.path().join("worktree").join(path)).unwrap();
        assert_eq!(
            read("node_modules/preset/tsconfig.json"),
            br#"{"extends":"../.pnpm/preset@1.0.0/node_modules/preset/tsconfig.json"}"#
        );
        let (path, bytes) = files.last().unwrap();
        assert_eq!(&read(path), bytes, "a captured config is not rewritten");
    }
}

/// #1998 review: one file cannot stand for a name and for a written path into a linked package,
/// and a name that the package's manifest leads elsewhere is not found without the manifest.
/// Neither may pick another config silently, so the generated tsconfig replaces the root.
#[test]
fn a_name_that_leads_elsewhere_in_the_worktree_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), b"{}");
    for (name, manifest) in [
        ("mapped", r#"{"tsconfig":"configs/actual.json"}"#),
        ("exported", r#"{"exports":"./configs/actual.json"}"#),
    ] {
        let package = format!("node_modules/{name}");
        write(
            dir.path(),
            &format!("{package}/package.json"),
            manifest.as_bytes(),
        );
        write(dir.path(), &format!("{package}/configs/actual.json"), b"{}");
        write(dir.path(), &format!("{package}/tsconfig.json"), b"{}");
    }
    let falls_back = |root: &[u8], name: &str| {
        let local = json!({ "extends": name }).to_string();
        let (rules, run) = worktree_of(
            &[
                ("tsconfig.json", root),
                ("tsconfig.local.json", local.as_bytes()),
            ],
            dir.path(),
        );
        assert_eq!(rules.generated, ts_rules().generated, "{name}");
        let reason = &rules.omit.last().unwrap().reason;
        assert!(reason.contains("reaches tsconfig.local.json"), "{reason}");
        assert!(!run.path().join("worktree/node_modules").exists());
    };
    falls_back(
        br#"{"extends":["preset","./node_modules/preset/tsconfig.json","./tsconfig.local.json"]}"#,
        "preset",
    );
    for name in ["mapped", "exported"] {
        // Not found at all, or found as the package's other config.
        for beside in [
            "",
            r#""./node_modules/mapped/tsconfig.json",
                           "./node_modules/exported/tsconfig.json","#,
        ] {
            let root = format!(r#"{{"extends":["preset",{beside}"./tsconfig.local.json"]}}"#);
            falls_back(root.as_bytes(), name);
        }
    }
}

/// #1998 review: a config that is both a base and a referenced project has its own references
/// followed too.
#[test]
fn a_base_that_is_also_a_project_keeps_its_references() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), b"{}");
    let root: &[u8] =
        br#"{"extends":["preset","./lib/tsconfig.json"],"references":[{"path":"lib"}]}"#;
    let child: &[u8] = br#"{"extends":"../node_modules/preset/tsconfig.json"}"#;
    let (_, run) = worktree_of(
        &[
            ("tsconfig.json", root),
            (
                "lib/tsconfig.json",
                br#"{"references":[{"path":"../child"}]}"#,
            ),
            ("child/tsconfig.json", child),
        ],
        dir.path(),
    );
    let there = run
        .path()
        .join("worktree/node_modules/preset/tsconfig.json");
    assert_eq!(fs::read(there).unwrap(), b"{}");
}

/// #1998 review: a package that a later name reaches writes a path to the place of an earlier
/// name's forwarding config. It needs the preset itself there, so the generated tsconfig
/// replaces the root.
#[test]
fn a_forwarding_config_never_stands_for_a_written_path() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base"}"#);
    let written: &[u8] = br#"{"extends":"../preset/tsconfig.json"}"#;
    write(dir.path(), "node_modules/b/tsconfig.json", written);
    let root: &[u8] = br#"{"extends":"preset","references":[{"path":"first"},{"path":"second"}]}"#;
    let project: &[u8] = br#"{"extends":"./tsconfig.base.json"}"#;
    let (rules, _) = worktree_of(
        &[
            ("tsconfig.json", root),
            ("first/tsconfig.json", project),
            ("first/tsconfig.base.json", br#"{"extends":"preset"}"#),
            ("second/tsconfig.json", project),
            ("second/tsconfig.base.json", br#"{"extends":"b"}"#),
        ],
        dir.path(),
    );
    assert_eq!(rules.generated, ts_rules().generated);
}

/// #1998 review: the same for a written path into a nested `node_modules`, which isn't supplied.
#[test]
fn a_forwarding_config_never_stands_for_a_nested_written_path() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base"}"#);
    fs::create_dir_all(dir.path().join("app/node_modules")).unwrap();
    std::os::unix::fs::symlink(
        "../../node_modules/.pnpm/preset@1.0.0/node_modules/preset",
        dir.path().join("app/node_modules/preset"),
    )
    .unwrap();
    let falls_back = |written: &[u8]| {
        let (rules, _) = worktree_of(
            &[
                (
                    "tsconfig.json",
                    br#"{"extends":"preset","references":[{"path":"app"},{"path":"lib"}]}"#,
                ),
                (
                    "app/tsconfig.json",
                    br#"{"extends":"./tsconfig.base.json"}"#,
                ),
                (
                    "app/tsconfig.base.json",
                    br#"{"extends":"preset/tsconfig.json"}"#,
                ),
                ("lib/tsconfig.json", written),
            ],
            dir.path(),
        );
        rules.generated == ts_rules().generated
    };
    assert!(falls_back(
        br#"{"extends":"../app/node_modules/preset/tsconfig.json"}"#
    ));
    assert!(falls_back(
        br#"{"extends":"../app/node_modules/preset/tsconfig"}"#
    ));
    assert!(!falls_back(b"{}"));
}

/// #1998 review: an absolute path is not one in the checkout: its reference is refused.
#[test]
fn absolute_paths_of_captured_configs_are_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "node_modules/preset/tsconfig.json", b"{}");
    let absent: &[u8] = br#"{"extends":"../node_modules/absent.json"}"#;
    let root: &[u8] =
        br#"{"extends":["preset","/lib/tsconfig.json"],"references":[{"path":"/lib"}]}"#;
    let inputs = retained(&[("tsconfig.json", root), ("lib/tsconfig.json", absent)]);
    let mut rules = ts_rules();
    let project = tsconfig::apply(&mut rules, &inputs, dir.path(), None).unwrap();
    assert_ne!(rules.generated, ts_rules().generated);
    let error = tsconfig::references(&inputs, &project).unwrap_err();
    assert!(
        error.to_string().contains("outside the checkout"),
        "{error}"
    );
}

/// #1998 review: TypeScript does not look for a `node_modules` in a `node_modules`.
#[test]
fn a_node_modules_inside_node_modules_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base"}"#);
    let store = "node_modules/.pnpm/preset@1.0.0/node_modules";
    let skipped = format!("{store}/node_modules/base/tsconfig.json");
    write(dir.path(), &skipped, b"{}");
    let (_, run) = worktree_of(&[("tsconfig.json", br#"{"extends":"preset"}"#)], dir.path());
    let worktree = run.path().join("worktree");
    assert!(!worktree.join(skipped).exists());
    assert!(
        worktree
            .join(format!("{store}/base/tsconfig.json"))
            .exists()
    );
}

/// A captured config's name without a link or a manifest: TypeScript finds the supplied preset by its name, as
/// before #1986.
#[test]
fn a_captured_config_naming_an_unlinked_preset_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "node_modules/preset/tsconfig.json", b"{}");
    let root: &[u8] = br#"{"extends":["preset/tsconfig.json","./tsconfig.local.json"]}"#;
    let by_name: &[u8] = br#"{"extends":"preset/tsconfig.json"}"#;
    let (rules, run) = worktree_of(
        &[("tsconfig.json", root), ("tsconfig.local.json", by_name)],
        dir.path(),
    );
    assert_eq!(rules.generated.len(), 2, "{:?}", rules.generated);
    let read = |path: &str| fs::read(run.path().join("worktree").join(path)).unwrap();
    assert_eq!(read("tsconfig.local.json"), by_name);
    assert_eq!(read("node_modules/preset/tsconfig.json"), b"{}");
}

/// #1998 review: TypeScript reads the file a relative `extends` names, and adds `.json` only
/// when there is none. What the other file extends decides nothing.
#[test]
fn only_the_config_typescript_reads_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "node_modules/preset/tsconfig.json", b"{}");
    let absent: &[u8] = br#"{"extends":"./node_modules/absent.json"}"#;
    let apply_local = |specifier: &str, files: &[(&str, &[u8])]| {
        let root = json!({"extends": ["preset/tsconfig.json", specifier]}).to_string();
        let mut all = vec![("tsconfig.json", root.as_bytes())];
        all.extend(files);
        let mut rules = ts_rules();
        tsconfig::apply(&mut rules, &retained(&all), dir.path(), None).unwrap();
        rules.generated == ts_rules().generated
    };
    let used: &[u8] = b"{}";
    assert!(!apply_local(
        "./tsconfig.local.json",
        &[
            ("tsconfig.local.json", used),
            ("tsconfig.local.json.json", absent)
        ],
    ));
    assert!(apply_local(
        "./tsconfig.local",
        &[("tsconfig.local.json", absent)]
    ));
}

/// #1998 review: when the copy at the written path cannot be completed, the generated tsconfig
/// replaces the root as for a package, and an invalid config is refused.
#[test]
fn an_unusable_written_path_falls_back_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"extends":"base"}"#);
    fs::remove_dir_all(dir.path().join("node_modules/base")).unwrap();
    write(dir.path(), "node_modules/bad/tsconfig.json", b"{ nope");
    let apply_local = |local: &str| {
        let root = br#"{"extends":["preset/tsconfig.json","./tsconfig.local.json"]}"#;
        let files: [(&str, &[u8]); 2] = [
            ("tsconfig.json", root),
            ("tsconfig.local.json", local.as_bytes()),
        ];
        let mut rules = ts_rules();
        tsconfig::apply(&mut rules, &retained(&files), dir.path(), None)
            .map(|setting| (rules, setting))
    };
    let (rules, setting) =
        apply_local(r#"{"extends":"./node_modules/preset/tsconfig.json"}"#).unwrap();
    assert_eq!(rules.generated, ts_rules().generated);
    assert!(
        setting
            .detail
            .contains("reaches tsconfig.local.json, which extends"),
        "{}",
        setting.detail
    );
    let error = apply_local(r#"{"extends":"./node_modules/bad/tsconfig.json"}"#)
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(error.contains("tsconfig.local.json extends"), "{error}");
}

/// #1998 review: a referenced project's relative path into the linked preset is supplied; one
/// that cannot be is left to TypeScript and does not change the root's result.
#[test]
fn a_referenced_project_reaches_the_linked_preset_too() {
    let root: &[u8] = br#"{"extends":"preset/tsconfig.json","references":[{"path":"./lib"}]}"#;
    let dir = tempfile::tempdir().unwrap();
    pnpm_layout(dir.path(), br#"{"compilerOptions":{"strict":true}}"#);
    let lib: &[u8] = br#"{"extends":"../node_modules/preset/tsconfig.json"}"#;
    let (_, run) = worktree_of(
        &[("tsconfig.json", root), ("lib/tsconfig.json", lib)],
        dir.path(),
    );
    assert_eq!(
        fs::read(
            run.path()
                .join("worktree/node_modules/preset/tsconfig.json")
        )
        .unwrap(),
        br#"{"compilerOptions":{"strict":true}}"#
    );

    write(dir.path(), "node_modules/bad/tsconfig.json", b"{ nope");
    let lib: &[u8] = br#"{"extends":"../node_modules/bad/tsconfig.json"}"#;
    let (rules, _run) = worktree_of(
        &[("tsconfig.json", root), ("lib/tsconfig.json", lib)],
        dir.path(),
    );
    assert_eq!(rules.generated.len(), 2, "{:?}", rules.generated);
}

/// #1998 review: `node_modules` can itself be a link. One that leads out of the checkout counts
/// as missing, so nothing behind it is read or copied; one that stays inside is followed.
#[test]
fn a_node_modules_link_out_of_the_checkout_counts_as_missing() {
    let package: &[u8] = br#"{"compilerOptions":{"target":"es5"}}"#;
    let by_name = r#"{"extends":"preset/tsconfig.json"}"#;
    let by_both = r#"{"extends":["preset/tsconfig.json","./node_modules/preset/tsconfig.json"]}"#;

    let parent = tempfile::tempdir().unwrap();
    let elsewhere = parent.path().join("elsewhere");
    write(&elsewhere, "preset/tsconfig.json", package);
    // Its own folder, one that holds the checkout, and the checkout itself.
    write(parent.path(), "preset/tsconfig.json", package);
    let checkout = parent.path().join("checkout");
    write(&checkout, "preset/tsconfig.json", package);
    for target in [elsewhere.as_path(), Path::new(".."), Path::new(".")] {
        let link = checkout.join("node_modules");
        std::os::unix::fs::symlink(target, &link).unwrap();
        for root in [by_name, by_both] {
            let rules = apply(root, &checkout).unwrap();
            assert_eq!(rules.generated, ts_rules().generated, "{target:?}");
            let reason = &rules.omit.last().unwrap().reason;
            assert!(reason.contains("leads out of the checkout"), "{reason}");
        }
        fs::remove_file(link).unwrap();
    }

    let supplied = |checkout: &Path, folder: &str| {
        let rules = apply(by_name, checkout).unwrap();
        generated(&rules, &format!("worktree/{folder}/preset/tsconfig.json"))
            .bytes
            .clone()
    };
    write(&checkout, "deps/preset/tsconfig.json", package);
    std::os::unix::fs::symlink("deps", checkout.join("node_modules")).unwrap();
    assert_eq!(supplied(&checkout, "deps"), package, "a link inside");
    fs::remove_file(checkout.join("node_modules")).unwrap();
    fs::rename(checkout.join("deps"), checkout.join("node_modules")).unwrap();
    assert_eq!(
        supplied(&checkout, "node_modules"),
        package,
        "a real folder"
    );
}

/// #1998 review: when `node_modules` is a link to `vendor/deps`, a config found by package name
/// lies in `vendor/deps` for TypeScript, so `vendor/deps/node_modules` is looked into. From a
/// written path it is not, and copies that differ are not both supplied.
#[test]
fn a_linked_node_modules_is_looked_up_from_where_it_leads() {
    let dir = tempfile::tempdir().unwrap();
    let preset: &[u8] = br#"{"extends":"base"}"#;
    write(dir.path(), "vendor/deps/preset/tsconfig.json", preset);
    let near = "node_modules/base/tsconfig.json";
    let near_bytes: &[u8] = br#"{"compilerOptions":{"target":"es2015"}}"#;
    write(dir.path(), &format!("vendor/deps/{near}"), near_bytes);
    let far: &[u8] = br#"{"compilerOptions":{"target":"es5"}}"#;
    write(dir.path(), "vendor/deps/base/tsconfig.json", far);
    std::os::unix::fs::symlink("vendor/deps", dir.path().join("node_modules")).unwrap();

    let rules = apply(r#"{"extends":"preset"}"#, dir.path()).unwrap();
    let near = generated(&rules, &format!("worktree/vendor/deps/{near}"));
    assert_eq!(near.bytes, near_bytes);
    let preset = generated(&rules, "worktree/vendor/deps/preset/tsconfig.json");
    assert_eq!(
        preset.bytes,
        br#"{"extends":"../node_modules/base/tsconfig.json"}"#
    );

    let both = r#"{"extends":["preset","./node_modules/preset/tsconfig.json"]}"#;
    let rules = apply(both, dir.path()).unwrap();
    assert_eq!(rules.generated, ts_rules().generated);
    let reason = &rules.omit.last().unwrap().reason;
    assert!(reason.contains("node_modules is a link"), "{reason}");
    // Where both read the same, each is supplied at its own path.
    let both = r#"{"extends":["base","./node_modules/base/tsconfig.json"]}"#;
    let rules = apply(both, dir.path()).unwrap();
    let base = generated(&rules, "worktree/node_modules/base/tsconfig.json");
    assert_eq!(base.bytes, far);
    let base = generated(&rules, "worktree/vendor/deps/base/tsconfig.json");
    assert_eq!(base.bytes, far);

    // From `vendor/deps/preset`, this leads to `vendor/node_modules`, not to the root's.
    let climbs: &[u8] = br#"{"extends":"../../node_modules/base/tsconfig.json"}"#;
    write(dir.path(), "vendor/deps/preset/tsconfig.json", climbs);
    let error = refusal(r#"{"extends":"preset"}"#, dir.path());
    assert!(
        error.contains("leaves the checkout's node_modules"),
        "{error}"
    );
}

/// #1998 review: a relative option of a preset found by name counts from where `node_modules`
/// leads, so the worktree has the preset there: here `../../shared` is `vendor/shared`, not
/// `shared`. A captured config that names the preset is forwarded there.
#[test]
fn a_linked_node_modules_keeps_a_presets_relative_options() {
    let dir = tempfile::tempdir().unwrap();
    let at = "vendor/deps/preset/tsconfig.json";
    let preset: &[u8] = br#"{"compilerOptions":{"baseUrl":"../../shared"}}"#;
    write(dir.path(), at, preset);
    std::os::unix::fs::symlink("vendor/deps", dir.path().join("node_modules")).unwrap();
    // The folder `baseUrl` means, from the config that the `extends` of `from` leads to.
    let base_url = |run: &Path, from: &str| {
        let mut path = run.join("worktree").join(from);
        loop {
            let config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let folder = path.parent().unwrap().to_owned();
            if let Some(base) = config["compilerOptions"]["baseUrl"].as_str() {
                return fs::canonicalize(folder.join(base)).unwrap();
            }
            path = folder.join(config["extends"].as_str().unwrap());
        }
    };
    let root: &[u8] = br#"{"extends":"preset/tsconfig.json"}"#;
    let with_lib: &[u8] = br#"{"extends":"preset/tsconfig.json","references":[{"path":"./lib"}]}"#;
    let lib: &[u8] = br#"{"extends":"../tsconfig.base.json"}"#;
    let shared: [(&str, &[u8]); 2] = [
        ("shared/tsconfig.json", b"{}"),
        ("vendor/shared/tsconfig.json", b"{}"),
    ];
    let plain = [&[("tsconfig.json", root)][..], &shared].concat();
    let captured = [
        &[
            ("tsconfig.json", with_lib),
            ("lib/tsconfig.json", lib),
            ("tsconfig.base.json", root),
        ][..],
        &shared,
    ]
    .concat();
    // A captured preset is used as it is.
    let preset_too = [&plain[..], &[(at, preset)]].concat();
    for (files, from) in [
        (&plain, "tsconfig.json"),
        (&captured, "tsconfig.json"),
        // The forwarding config, where TypeScript finds the name.
        (&captured, "node_modules/preset/tsconfig.json"),
        (&preset_too, "tsconfig.json"),
    ] {
        let (_, run) = worktree_of(files, dir.path());
        assert_eq!(
            base_url(run.path(), from),
            fs::canonicalize(run.path().join("worktree/vendor/shared")).unwrap(),
            "{from}"
        );
    }

    // A captured config there that is not what the preset needs is kept, and the generated
    // tsconfig replaces the root.
    let (rules, _) = worktree_of(&[&plain[..], &[(at, b"{}")]].concat(), dir.path());
    assert_eq!(rules.generated, ts_rules().generated);
    let reason = &rules.omit.last().unwrap().reason;
    assert!(reason.contains(at), "{reason}");
}

/// #1998 review: behind a linked `node_modules`, a preset found by name is not generated where
/// the worktree gets a source file, nor in a nested `node_modules` that a relative path names.
/// The reason blames no entry of the root's `extends`.
#[test]
fn a_preset_is_not_generated_over_a_source_or_a_reserved_path() {
    let dir = tempfile::tempdir().unwrap();
    let preset = "local-presets/preset";
    let near = format!("{preset}/node_modules/base/tsconfig.json");
    let source = format!("{preset}/base.ts");
    write(dir.path(), "local-presets/first/tsconfig.json", b"{}");
    write(dir.path(), &near, b"{}");
    write(dir.path(), &source, b"{}");
    // Another spelling of the source. A volume that ignores case has one file for both.
    let alias = format!("{preset}/base.TS");
    write(dir.path(), &alias, b"{}");
    std::os::unix::fs::symlink("local-presets", dir.path().join("node_modules")).unwrap();

    let by_path = format!(r#"{{"extends":["first","preset","./{near}"]}}"#);
    let by_alias = by_path.replace("base/tsconfig.json", "base/TSCONFIG.json");
    for (extends, root, at) in [
        ("./base.TS", r#"{"extends":"preset"}"#, &alias),
        ("base", by_alias.as_str(), &near),
        ("./base.ts", r#"{"extends":"preset"}"#, &source),
        ("./base.ts", r#"{"extends":["first","preset"]}"#, &source),
        ("base", by_path.as_str(), &near),
    ] {
        let config = format!(r#"{{"extends":"{extends}"}}"#);
        write(
            dir.path(),
            &format!("{preset}/tsconfig.json"),
            config.as_bytes(),
        );
        let rules = apply(root, dir.path()).unwrap();
        assert_eq!(rules.generated, ts_rules().generated, "{root}");
        let reason = &rules.omit.last().unwrap().reason;
        assert!(
            reason.contains(at.as_str()) && !reason.contains("\"first\""),
            "{reason}"
        );
        // The run's worktree can be written, and holds the source as it was captured.
        let captured = WithSource(inputs(root), source.clone());
        let run = tempfile::tempdir().unwrap();
        worktree::materialize(&captured, &rules, run.path(), &AtomicBool::new(false)).unwrap();
        assert_eq!(
            fs::read(run.path().join("worktree").join(&source)).unwrap(),
            b"{}"
        );
    }
    // Without the written path, the nested base is supplied where the name leads.
    let rules = apply(r#"{"extends":["first","preset"]}"#, dir.path()).unwrap();
    assert_eq!(generated(&rules, &format!("worktree/{near}")).bytes, b"{}");
}

/// #1998 review: behind a linked `node_modules`, two generated configs whose paths differ only
/// in case, in either order, and a path that a volume can spell in another way.
#[test]
fn a_moved_preset_that_a_volume_can_take_for_another_file_is_not_generated() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let preset = "vendor/deps/preset";
    let at = format!("{preset}/tsconfig.json");
    write(dir.path(), &format!("{preset}/actual/tsconfig.json"), b"{}");
    symlink("vendor/deps", dir.path().join("node_modules")).unwrap();
    let nested = dir.path().join(preset).join("node_modules");
    fs::create_dir(&nested).unwrap();
    symlink("../actual", nested.join("base")).unwrap();
    // On a volume that ignores case, the link is there already.
    let _ = symlink("../actual", nested.join("BASE"));
    let base = br#"{"extends":"./node_modules/base/tsconfig.json"}"#;
    write(dir.path(), &at, base);
    let local = format!("{preset}/tsconfig.local.json");
    let root = format!(r#"{{"extends":["preset","./{local}"]}}"#);
    let files: [(&str, &[u8]); 2] = [
        ("tsconfig.json", root.as_bytes()),
        // Forwarded from `BASE`, which sorts after the preset's own `base`.
        (local.as_str(), br#"{"extends":"BASE"}"#),
    ];
    let (rules, _) = worktree_of(&files, dir.path());
    assert_eq!(rules.generated, ts_rules().generated);
    let reason = &rules.omit.last().unwrap().reason;
    assert!(
        reason.contains("node_modules/base/tsconfig.json"),
        "{reason}"
    );

    // The preset names the decomposed spelling, and the captured config has the composed one.
    let decomposed = "tsconfig.cafe\u{301}.json";
    write(dir.path(), &format!("{preset}/{decomposed}"), b"{}");
    let extends = format!(r#"{{"extends":"./{decomposed}"}}"#);
    write(dir.path(), &at, extends.as_bytes());
    let composed = format!("{preset}/tsconfig.caf\u{e9}.json");
    let files: [(&str, &[u8]); 2] = [
        ("tsconfig.json", br#"{"extends":"preset"}"#),
        (composed.as_str(), b"{}"),
    ];
    let (rules, _) = worktree_of(&files, dir.path());
    assert_eq!(rules.generated, ts_rules().generated);
    let reason = &rules.omit.last().unwrap().reason;
    assert!(reason.contains(decomposed), "{reason}");

    // The captured config, or its folder, has a long s, which a volume can take for an s.
    write(dir.path(), &format!("{preset}/tsconfig.s.json"), b"{}");
    write(dir.path(), &at, br#"{"extends":"./tsconfig.s.json"}"#);
    let root: &[u8] = br#"{"extends":"preset"}"#;
    for (captured, falls_back) in [
        ("vendor/deps/preset/tsconfig.\u{17f}.json", true),
        ("vendor/dep\u{17f}/preset/tsconfig.s.json", true),
        ("vendor/other/preset/tsconfig.\u{17f}.json", false),
    ] {
        let files: [(&str, &[u8]); 2] = [("tsconfig.json", root), (captured, b"{}")];
        let (rules, _) = worktree_of(&files, dir.path());
        let generated = rules.generated == ts_rules().generated;
        assert_eq!(generated, falls_back, "{captured}");
    }
}

/// #808 review: a symlink whose real target is outside the checkout's `node_modules` is
/// refused; one inside it (as pnpm lays packages out) is followed.
#[test]
fn a_symlink_out_of_node_modules_is_refused() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "outside.json", b"{}");
    fs::create_dir_all(dir.path().join("node_modules/base")).unwrap();
    symlink(
        "../../outside.json",
        dir.path().join("node_modules/base/tsconfig.json"),
    )
    .unwrap();
    let error = refusal(r#"{"extends":"base"}"#, dir.path());
    assert!(
        error.contains("resolves outside the checkout's node_modules"),
        "{error}"
    );

    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "node_modules/.pnpm/base@1/node_modules/base/tsconfig.json",
        b"{}",
    );
    symlink(
        ".pnpm/base@1/node_modules/base",
        dir.path().join("node_modules/base"),
    )
    .unwrap();
    let rules = apply(r#"{"extends":"base"}"#, dir.path()).unwrap();
    assert_eq!(
        generated(
            &rules,
            "worktree/node_modules/.pnpm/base@1/node_modules/base/tsconfig.json"
        )
        .bytes,
        b"{}"
    );
}

/// #808 review: as in TypeScript 5.9.3, a nearer package directory with no config passes
/// the lookup to the next `node_modules` outward.
#[test]
fn lookup_continues_past_a_package_with_no_config() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "node_modules/a/tsconfig.json",
        br#"{"extends":"base"}"#,
    );
    write(
        dir.path(),
        "node_modules/a/node_modules/base/package.json",
        br#"{"name":"base"}"#,
    );
    write(
        dir.path(),
        "node_modules/base/tsconfig.json",
        br#"{"compilerOptions":{"strict":true}}"#,
    );
    let rules = apply(r#"{"extends":"a"}"#, dir.path()).unwrap();
    assert!(!generated(&rules, "worktree/tsconfig.json").default_only);
    let a = json_of(generated(&rules, "worktree/node_modules/a/tsconfig.json"));
    assert_eq!(a["extends"], "../base/tsconfig.json");
    generated(&rules, "worktree/node_modules/base/tsconfig.json");

    // So does an inner package whose `exports` has none, or a missing target, for the name; its
    // own unexported `tsconfig.json` is not used (#1986).
    write(
        dir.path(),
        "node_modules/a/node_modules/base/tsconfig.json",
        br#"{"compilerOptions":{"strict":false}}"#,
    );
    for exports in [
        r#"{"exports":{"./other":"./other.json"}}"#,
        r#"{"exports":{".":"./gone.json"}}"#,
    ] {
        write(
            dir.path(),
            "node_modules/a/node_modules/base/package.json",
            exports.as_bytes(),
        );
        let rules = apply(r#"{"extends":"a"}"#, dir.path()).unwrap();
        let a = json_of(generated(&rules, "worktree/node_modules/a/tsconfig.json"));
        assert_eq!(a["extends"], "../base/tsconfig.json", "{exports}");
    }

    // With no package farther out, the generated tsconfig replaces the root's.
    fs::remove_dir_all(dir.path().join("node_modules/base")).unwrap();
    let rules = apply(r#"{"extends":"a"}"#, dir.path()).unwrap();
    assert_eq!(rules.generated, ts_rules().generated, "fell back");
}

fn retained(files: &[(&str, &[u8])]) -> RetainedInputs {
    RetainedInputs {
        config: files
            .iter()
            .map(|(path, bytes)| RootInput {
                path: (*path).into(),
                bytes: bytes.to_vec(),
            })
            .collect(),
        dependencies: vec![],
    }
}

fn choose(
    files: &[(&str, &[u8])],
    project: Option<TsProject>,
) -> Result<(Rules, super::settings::Setting)> {
    let dir = tempfile::tempdir().unwrap();
    let mut rules = ts_rules();
    let setting = tsconfig::apply(&mut rules, &retained(files), dir.path(), project)?;
    Ok((rules, setting))
}

/// #717: an unparseable root config is the typed refusal, not left to TypeScript.
#[test]
fn an_unparseable_root_config_is_refused() {
    let placeholder = crate::skipped_config::PLACEHOLDER;
    for (path, bytes, expected) in [
        (
            "tsconfig.json",
            &b"{ not json"[..],
            "tsconfig.json is not a JSON object",
        ),
        (
            "tsconfig.json",
            b"[1]",
            "tsconfig.json is not a JSON object",
        ),
        ("jsconfig.json", b"{,", "jsconfig.json is not a JSON object"),
        ("tsconfig.json", placeholder, "over the config input cap"),
    ] {
        let error = choose(&[(path, bytes)], None).unwrap_err().to_string();
        assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
        assert!(error.contains(expected), "{expected}: {error}");
    }
    // The override sidesteps a root config it does not use.
    let (rules, setting) = choose(
        &[("tsconfig.json", b"{ not json")],
        Some(TsProject::Generated),
    )
    .unwrap();
    assert_eq!(setting.value, "generated");
    assert_eq!(rules.omit[0].path, "tsconfig.json");
}

/// #717: a root `jsconfig.json` with no `tsconfig.json` is the project, through a generated
/// tsconfig that extends it; a root `tsconfig.json` wins over it.
#[test]
fn a_root_jsconfig_is_the_project_unless_a_tsconfig_is_there() {
    let js: &[u8] = br#"{"compilerOptions": {"checkJs": true}}"#;
    let (rules, setting) = choose(&[("jsconfig.json", js)], None).unwrap();
    assert_eq!(setting.value, "jsconfig.json");
    assert_eq!(setting.source, Source::Project);
    let project = generated(&rules, "worktree/tsconfig.json");
    assert_eq!(project.bytes, tsconfig::JSCONFIG_PROJECT);
    assert!(!project.default_only);
    assert!(rules.omit.is_empty());
    // The worktree holds the checkout's jsconfig.json and the generated tsconfig.json.
    let layout = worktree::layout(&retained(&[("jsconfig.json", js)]), &rules);
    assert_eq!(layout.config[0].path, "jsconfig.json");
    assert_eq!(layout.generated[0].path, "worktree/tsconfig.json");

    let ts: &[u8] = br#"{"compilerOptions": {}}"#;
    let (rules, setting) = choose(&[("tsconfig.json", ts), ("jsconfig.json", js)], None).unwrap();
    assert_eq!(setting.value, "tsconfig.json");
    assert_eq!(rules, ts_rules());
}

/// #717: `--ts-project` replaces the chosen config, and naming an absent one is refused.
#[test]
fn the_project_override_wins() {
    let js: &[u8] = b"{}";
    let ts: &[u8] = b"{}";
    let both = [("tsconfig.json", ts), ("jsconfig.json", js)];
    let (rules, setting) = choose(&both, Some(TsProject::Jsconfig)).unwrap();
    assert_eq!(setting.value, "jsconfig.json");
    assert_eq!(setting.source, Source::Override);
    assert_eq!(rules.omit[0].path, "tsconfig.json");
    assert_eq!(
        generated(&rules, "worktree/tsconfig.json").bytes,
        tsconfig::JSCONFIG_PROJECT
    );
    let layout = worktree::layout(&retained(&both), &rules);
    assert_eq!(layout.omitted[0].0, "tsconfig.json");

    let (rules, setting) = choose(&both, Some(TsProject::Generated)).unwrap();
    assert_eq!(setting.value, "generated");
    let layout = worktree::layout(&retained(&both), &rules);
    assert_eq!(layout.generated[0].path, "worktree/tsconfig.json");
    assert_eq!(
        generated(&rules, "worktree/tsconfig.json").bytes,
        profiles::SCIP_TYPESCRIPT_TSCONFIG
    );

    let error = choose(&[("jsconfig.json", js)], Some(TsProject::Tsconfig))
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(error.contains("no root tsconfig.json"), "{error}");
}

/// #822 review: an explicit `--ts-project` leaves the root config it does not use out of the
/// worktree, so an unused one over the config input cap neither is read nor refuses the run.
/// A config the chosen one extends, and the default choice, keep the cap refusal.
#[test]
fn an_override_never_materializes_an_unused_root_config() {
    struct Source(RetainedInputs);
    impl RetainedSource for Source {
        fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
            visit("index.ts", b"export const x = 1;\n".to_vec())
        }
        fn components(&self) -> Result<(Vec<Value>, Vec<Value>)> {
            let entries = self
                .0
                .config
                .iter()
                .map(|input| json!({"path": input.path, "type": "present", "bytes": hex::encode(&input.bytes)}))
                .collect();
            Ok((entries, vec![]))
        }
    }
    let placeholder = crate::skipped_config::PLACEHOLDER;
    for files in [
        vec![("jsconfig.json", placeholder)],
        vec![
            ("tsconfig.json", placeholder),
            ("jsconfig.json", placeholder),
        ],
    ] {
        let (rules, setting) = choose(&files, Some(TsProject::Generated)).unwrap();
        assert_eq!(setting.value, "generated");
        let source = Source(retained(&files));
        let run = tempfile::tempdir().unwrap();
        worktree::materialize(&source, &rules, run.path(), &AtomicBool::new(false)).unwrap();
        let worktree = run.path().join("worktree");
        assert!(!worktree.join("jsconfig.json").exists());
        assert_eq!(
            fs::read(worktree.join("tsconfig.json")).unwrap(),
            profiles::SCIP_TYPESCRIPT_TSCONFIG
        );
    }
    let materialize = |files: &[(&str, &[u8])], project| {
        let (rules, _) = choose(files, project).unwrap();
        let run = tempfile::tempdir().unwrap();
        let result = worktree::materialize(
            &Source(retained(files)),
            &rules,
            run.path(),
            &AtomicBool::new(false),
        );
        (result.map(|_| ()), run)
    };
    let both: [(&str, &[u8]); 2] = [("tsconfig.json", b"{}"), ("jsconfig.json", placeholder)];
    let (result, run) = materialize(&both, Some(TsProject::Tsconfig));
    result.unwrap();
    assert!(!run.path().join("worktree/jsconfig.json").exists());
    assert_eq!(
        fs::read(run.path().join("worktree/tsconfig.json")).unwrap(),
        b"{}"
    );
    // The used config keeps the cap refusal: a tsconfig.json that extends it, or the default.
    let extending: [(&str, &[u8]); 2] = [
        ("tsconfig.json", br#"{"extends": "./jsconfig"}"#),
        ("jsconfig.json", placeholder),
    ];
    for (files, project) in [(&extending, Some(TsProject::Tsconfig)), (&both, None)] {
        let error = materialize(files, project).0.unwrap_err().to_string();
        assert!(error.starts_with("capture_unavailable"), "{error}");
    }
}
