//! #717: rust-analyzer reads `cargo.features` and the workspace members from the retained
//! Cargo manifests, Pyrefly its project name and version from `pyproject.toml`, and
//! scip-java its build tool from the root build files. An override replaces each, and
//! malformed or contradictory project files are the typed refusal. The plan lists each
//! setting and hashes it.
use super::detect::{Declared, Environment, Exe, Resolution, Verification};
use super::plan::{self, Basis, LimitsRequest, Parts};
use super::profiles::{self, Rules, Target};
use super::settings::{
    self, JavaBuildTool, MAX_FEATURES, Overrides, RUST_ANALYZER_CONFIG, TsProject,
    valid_python_name, valid_python_version,
};
use super::tsconfig::CONFIG_UNRESOLVED;
use super::worktree::{RetainedInputs, RootInput};
use super::{ProducerName, TrustProfile};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// This repository's shape: a single package whose example and stub binary require
/// `test-support`, and a platform feature that must stay off.
const SINGLE: &str = r#"
[package]
name = "trellis"
version = "0.1.0"

[features]
default = []
test-support = []
metal = []

[[example]]
name = "fixture"
required-features = ["test-support"]

[[bin]]
name = "trellis-producer-stub"
required-features = ["test-support"]
"#;

fn inputs_of(files: &[(&str, &str)]) -> RetainedInputs {
    inputs(files)
}

fn inputs(files: &[(&str, &str)]) -> RetainedInputs {
    RetainedInputs {
        config: files
            .iter()
            .map(|(path, text)| RootInput {
                path: (*path).into(),
                bytes: text.as_bytes().to_vec(),
            })
            .collect(),
        dependencies: vec![],
    }
}

/// The trusted plan and rules for `producer` over `files`, with the settings `prepare` derives.
fn planned(
    producer: ProducerName,
    files: &[(&str, &str)],
    overrides: &Overrides,
) -> anyhow::Result<(Value, Rules)> {
    planned_as(producer, TrustProfile::Trusted, files, overrides)
}

/// The plan and rules for `producer` under `trust` over `files`.
fn planned_as(
    producer: ProducerName,
    trust: TrustProfile,
    files: &[(&str, &str)],
    overrides: &Overrides,
) -> anyhow::Result<(Value, Rules)> {
    planned_with_paths(producer, trust, files, &[], overrides)
}

/// The plan and rules for `producer` under `trust` over `files`, with the requested documents
/// at `paths`.
fn planned_with_paths(
    producer: ProducerName,
    trust: TrustProfile,
    files: &[(&str, &str)],
    paths: &[&str],
    overrides: &Overrides,
) -> anyhow::Result<(Value, Rules)> {
    let row = profiles::row(Target::Real(producer), trust).unwrap();
    let basis = Basis {
        source_set_id: "set".into(),
        root_id: "root".into(),
        source_revision: "revision".into(),
        source_manifest_hash: "0".repeat(64),
        toolchain_hash: "0".repeat(64),
        config_hash: "0".repeat(64),
        dependency_hash: "0".repeat(64),
        documents: 1,
        requested_documents: 1,
        requested_paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        inputs: inputs(files),
    };
    let mut rules = profiles::rules(&row);
    let workspace = tempfile::tempdir().unwrap();
    let settings = plan::settings_for(row, &mut rules, &basis, workspace.path(), overrides)?;
    let pin = row.target.pin().unwrap();
    let exe = |path: &str| Exe {
        path: PathBuf::from(path),
        sha256: "0".repeat(64),
        dir: Path::new(path).parent().unwrap().to_path_buf(),
    };
    let resolution = Resolution {
        launcher: PathBuf::from("/bin/launcher"),
        verification: Verification {
            method: "executableSha256",
            observed: "0".repeat(64),
        },
        node: Some(exe("/n/node")),
        java: None,
        java_home: None,
        build_tool: None,
        rustup: Some(exe("/bin/rustup")),
        python3: None,
        site_packages: None,
    };
    let declared = Declared::new(&Environment {
        path: "/usr/bin".into(),
        home: "/h".into(),
        ..Environment::default()
    })
    .unwrap();
    let plan = plan::with_hash(plan::build(&Parts {
        workspace: "/w",
        row,
        pin: &pin,
        resolution: &resolution,
        declared: &declared,
        stub: None,
        basis: &basis,
        rules: &rules,
        settings: &settings,
        limits: LimitsRequest {
            timeout_secs: 60,
            memory_mib: 1024,
        },
        run_dir: "/state/runs/{runId}",
    }));
    Ok((plan, rules))
}

fn rust(files: &[(&str, &str)]) -> (Value, Rules) {
    planned(ProducerName::RustAnalyzer, files, &Overrides::default()).unwrap()
}

fn cargo_override(features: &[&str]) -> Overrides {
    Overrides {
        cargo_features: Some(features.iter().map(|f| (*f).to_owned()).collect()),
        ..Overrides::default()
    }
}

fn setting<'a>(plan: &'a Value, name: &str) -> &'a Value {
    plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["name"] == name)
        .unwrap_or_else(|| panic!("no {name}: {}", plan["settings"]))
}

fn config_path(plan: &Value) -> Option<&Value> {
    let argv = plan["command"]["argv"].as_array().unwrap();
    let at = argv.iter().position(|arg| arg == "--config-path")?;
    argv.get(at + 1)
}

#[track_caller]
fn refusal(files: &[(&str, &str)]) -> String {
    let error = planned(ProducerName::RustAnalyzer, files, &Overrides::default())
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    error
}

#[test]
fn required_features_are_enabled_and_listed_with_their_source() {
    let (plan, rules) = rust(&[("Cargo.toml", SINGLE)]);
    let features = setting(&plan, "cargo.features");
    assert_eq!(features["value"], json!(["test-support"]));
    assert_eq!(features["source"], "project");
    assert_eq!(features["from"][0]["path"], "Cargo.toml");
    let detail = features["detail"].as_str().unwrap();
    assert!(
        detail.contains("required-features of [[bin]] trellis-producer-stub in Cargo.toml"),
        "{detail}"
    );
    // Never all: the platform feature stays off.
    assert!(!features["value"].to_string().contains("metal"));
    let config = rules
        .generated
        .iter()
        .find(|file| file.path == RUST_ANALYZER_CONFIG)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&config.bytes).unwrap(),
        json!({"cargo": {"features": ["test-support"]}})
    );
    assert_eq!(
        config_path(&plan),
        Some(&json!(format!(
            "/state/runs/{{runId}}/{RUST_ANALYZER_CONFIG}"
        )))
    );
    let generated = plan["inputs"]["generatedConfig"].as_array().unwrap();
    assert_eq!(generated[0]["path"], RUST_ANALYZER_CONFIG, "{generated:?}");
    assert_eq!(
        setting(&plan, "cargo.workspaceMembers")["value"],
        json!(["."])
    );
}

#[test]
fn derived_features_change_the_plan_hash() {
    let without = SINGLE.replace("required-features = [\"test-support\"]", "");
    let (plain, plain_rules) = rust(&[("Cargo.toml", &without)]);
    let (gated, _) = rust(&[("Cargo.toml", SINGLE)]);
    assert_eq!(setting(&plain, "cargo.features")["value"], json!([]));
    assert_eq!(setting(&plain, "cargo.features")["source"], "default");
    assert!(config_path(&plain).is_none());
    assert!(plain_rules.generated.is_empty());
    // The derived setting itself, not only the manifest's bytes, separates the two plans.
    assert_eq!(
        setting(&gated, "cargo.features")["value"],
        json!(["test-support"])
    );
    assert_ne!(plain["command"]["argv"], gated["command"]["argv"]);
    assert_ne!(
        plain["inputs"]["generatedConfig"],
        gated["inputs"]["generatedConfig"]
    );
    assert_ne!(plain["planSha256"], gated["planSha256"]);
}

#[test]
fn workspace_members_are_qualified_and_non_members_are_not_read() {
    let member = |name: &str, feature: &str| {
        format!(
            "[package]\nname = \"{name}\"\n[features]\n{feature} = []\n[[test]]\nname = \"t\"\nrequired-features = [\"{feature}\"]\n"
        )
    };
    let (a, b) = (member("a", "fa"), member("b", "fb"));
    let (plan, _) = rust(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/skip\"]\n",
        ),
        ("crates/a/Cargo.toml", &a),
        ("crates/b/Cargo.toml", &b),
        // Excluded, and outside the members: neither is read, so neither refuses.
        ("crates/skip/Cargo.toml", "not toml ["),
        ("tests/fixture/Cargo.toml", "not toml ["),
    ]);
    assert_eq!(
        setting(&plan, "cargo.features")["value"],
        json!(["a/fa", "b/fb"])
    );
    let members = setting(&plan, "cargo.workspaceMembers");
    assert_eq!(members["value"], json!(["crates/a", "crates/b"]));
    assert_eq!(members["from"][0]["path"], "Cargo.toml");
}

#[test]
fn the_override_replaces_the_derived_features() {
    // The override is not merged with test-support, and an undeclared required feature is
    // not checked once the derived value is replaced.
    let undeclared = SINGLE.replace("test-support = []", "");
    let (plan, rules) = planned(
        ProducerName::RustAnalyzer,
        &[("Cargo.toml", &undeclared)],
        &cargo_override(&["metal"]),
    )
    .unwrap();
    let features = setting(&plan, "cargo.features");
    assert_eq!(features["value"], json!(["metal"]));
    assert_eq!(features["source"], "override");
    assert_eq!(
        serde_json::from_slice::<Value>(&rules.generated[0].bytes).unwrap(),
        json!({"cargo": {"features": ["metal"]}})
    );
    // An empty override enables nothing.
    let (none, rules) = planned(
        ProducerName::RustAnalyzer,
        &[("Cargo.toml", SINGLE)],
        &cargo_override(&[]),
    )
    .unwrap();
    assert_eq!(setting(&none, "cargo.features")["value"], json!([]));
    assert!(config_path(&none).is_none() && rules.generated.is_empty());
    let (derived, _) = rust(&[("Cargo.toml", SINGLE)]);
    assert_ne!(none["planSha256"], derived["planSha256"]);
}

#[test]
fn no_root_manifest_is_default_features() {
    let (plan, rules) = rust(&[("package.json", "{}")]);
    assert_eq!(setting(&plan, "cargo.features")["source"], "default");
    assert!(rules.generated.is_empty());
    assert_eq!(plan["settings"].as_array().unwrap().len(), 1);
}

#[test]
fn malformed_or_contradictory_manifests_are_typed_refusals() {
    let ws = "[workspace]\nmembers = [\"a\"]\n";
    let placeholder = std::str::from_utf8(crate::skipped_config::PLACEHOLDER).unwrap();
    for (files, expected) in [
        (
            vec![("Cargo.toml", "[package\nname=")],
            "Cargo.toml is not valid TOML",
        ),
        (
            vec![("Cargo.toml", ws), ("a/Cargo.toml", "= broken")],
            "a/Cargo.toml is not valid TOML",
        ),
        (
            vec![("Cargo.toml", ws), ("a/Cargo.toml", "[lib]\n")],
            "a workspace member without [package]",
        ),
        (
            vec![("Cargo.toml", "workspace = 1\n")],
            "workspace is not a table",
        ),
        (
            vec![("Cargo.toml", "[workspace]\nmembers = \"a\"\n")],
            "members is not an array of strings",
        ),
        (
            vec![("Cargo.toml", "[workspace]\nmembers = [\"a[\"]\n")],
            "is not a valid glob",
        ),
        (
            vec![(
                "Cargo.toml",
                "[package]\nname = \"p\"\n[[bin]]\nname = \"b\"\nrequired-features = \"x\"\n",
            )],
            "required-features is not an array of strings",
        ),
        (
            vec![("Cargo.toml", "bin = 3\n[package]\nname = \"p\"\n")],
            "bin is not an array of tables",
        ),
        (
            vec![(
                "Cargo.toml",
                "[package]\nname = \"p\"\n[[bin]]\nname = \"b\"\nrequired-features = [\"missing\"]\n",
            )],
            "requires feature \"missing\", which [features] does not declare",
        ),
        (
            vec![(
                "Cargo.toml",
                "[package]\nname = \"p\"\n[[bin]]\nname = \"b\"\nrequired-features = [\"a,b\"]\n",
            )],
            "which is not a Cargo feature name",
        ),
        (
            vec![("Cargo.toml", placeholder)],
            "over the config input cap",
        ),
    ] {
        let error = refusal(&files);
        assert!(error.contains(expected), "{expected}: {error}");
    }
    // An optional dependency's implicit feature is declared.
    let optional = "[package]\nname = \"p\"\n[dependencies]\nserde = { version = \"1\", optional = true }\n[[bin]]\nname = \"b\"\nrequired-features = [\"serde\"]\n";
    let (plan, _) = rust(&[("Cargo.toml", optional)]);
    assert_eq!(setting(&plan, "cargo.features")["value"], json!(["serde"]));
}

#[test]
fn hostile_manifests_are_bounded() {
    // Deep nesting is a typed refusal, not a stack overflow.
    let deep = format!(
        "[package]\nname = \"p\"\nx = {}{}\n",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    refusal(&[("Cargo.toml", &deep)]);
    // More required features than a plan enables.
    let mut many = String::from("[package]\nname = \"p\"\n[features]\n");
    for n in 0..=MAX_FEATURES {
        many.push_str(&format!("f{n} = []\n"));
    }
    let names: Vec<String> = (0..=MAX_FEATURES).map(|n| format!("\"f{n}\"")).collect();
    many.push_str(&format!(
        "[[bin]]\nname = \"b\"\nrequired-features = [{}]\n",
        names.join(",")
    ));
    let error = refusal(&[("Cargo.toml", &many)]);
    assert!(
        error.contains(&format!("more than {MAX_FEATURES} features")),
        "{error}"
    );
    let binary = RetainedInputs {
        config: vec![RootInput {
            path: "Cargo.toml".into(),
            bytes: vec![0xff, 0xfe, b'['],
        }],
        dependencies: vec![],
    };
    let error = settings::rust(&mut Rules::default(), &binary, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("is not UTF-8"), "{error}");
}

#[test]
fn overrides_are_validated_per_producer() {
    let features = |list: Vec<String>| Overrides {
        cargo_features: Some(list),
        ..Overrides::default()
    };
    assert!(
        features(vec!["test-support".into(), "dep?/f".into()])
            .validate("rust-analyzer", TrustProfile::Trusted)
            .is_ok()
    );
    for (overrides, producer) in [
        (features(vec!["x".into()]), "scip-typescript"),
        (features(vec!["a b".into()]), "rust-analyzer"),
        (features(vec!["".into()]), "rust-analyzer"),
        (features(vec!["x".repeat(129)]), "rust-analyzer"),
        (
            features((0..=MAX_FEATURES).map(|n| format!("f{n}")).collect()),
            "rust-analyzer",
        ),
        (
            Overrides {
                typescript_project: Some(TsProject::Generated),
                ..Overrides::default()
            },
            "rust-analyzer",
        ),
    ] {
        let error = overrides
            .validate(producer, TrustProfile::Trusted)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("invalid_request"), "{error}");
    }
}

/// The scip-typescript project setting is listed and changes the plan hash with the config
/// it chooses; the override wins.
#[test]
fn typescript_project_setting_is_listed_and_hashed() {
    let ts = |files: &[(&str, &str)], project: Option<TsProject>| {
        planned(
            ProducerName::ScipTypescript,
            files,
            &Overrides {
                typescript_project: project,
                ..Overrides::default()
            },
        )
        .unwrap()
        .0
    };
    let none = ts(&[], None);
    let js = ts(&[("jsconfig.json", "{}")], None);
    let project = setting(&js, "typescript.project");
    assert_eq!(project["value"], "jsconfig.json");
    assert_eq!(project["source"], "project");
    assert_eq!(project["from"][0]["path"], "jsconfig.json");
    assert_eq!(setting(&none, "typescript.project")["source"], "default");
    assert_ne!(none["planSha256"], js["planSha256"]);
    let generated = ts(&[("jsconfig.json", "{}")], Some(TsProject::Generated));
    let project = setting(&generated, "typescript.project");
    assert_eq!(project["value"], "generated");
    assert_eq!(project["source"], "override");
    assert_ne!(generated["planSha256"], js["planSha256"]);
}

/// #822 review: Cargo accepts Unicode XID feature names (Cargo 1.99.1 checks
/// `--features app/日本語`), so the plan derives one and passes it through to the config.
#[test]
fn unicode_feature_names_are_cargo_feature_names() {
    let unicode = "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[features]\n\"日本語\"=[]\n[[bin]]\nname=\"app\"\nrequired-features=[\"日本語\"]\n";
    let (plan, rules) = rust(&[("Cargo.toml", unicode)]);
    assert_eq!(setting(&plan, "cargo.features")["value"], json!(["日本語"]));
    assert_eq!(
        serde_json::from_slice::<Value>(&rules.generated[0].bytes).unwrap(),
        json!({"cargo": {"features": ["日本語"]}})
    );
    assert!(config_path(&plan).is_some());
    // The override takes the same names.
    assert!(
        cargo_override(&["日本語", "dep/ñ", "_x", "1a", "a-b+c.d"])
            .validate("rust-analyzer", TrustProfile::Trusted)
            .is_ok()
    );
    // Names Cargo refuses stay refused, derived and overridden.
    for name in [
        "-x", "+x", ".x", "a b", "a,b", "a\u{7}", "🦀", "a/b/c", "dep:x", "a=b",
    ] {
        assert!(!settings::valid_feature(name), "{name:?}");
        let error = cargo_override(&[name])
            .validate("rust-analyzer", TrustProfile::Trusted)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("invalid_request"), "{name:?}: {error}");
    }
    let rejected = "[package]\nname=\"p\"\n[features]\n\"🦀\"=[]\n[[bin]]\nname=\"b\"\nrequired-features=[\"🦀\"]\n";
    let error = refusal(&[("Cargo.toml", rejected)]);
    assert!(
        error.contains("which is not a Cargo feature name"),
        "{error}"
    );
}

/// #822 review: an optional dependency has an implicit feature only while no `[features]`
/// value names it with `dep:`, as in Cargo 1.99.1 ("does not have feature `dep`").
#[test]
fn a_dep_colon_reference_suppresses_the_implicit_feature() {
    let manifest = |features: &str| {
        format!(
            "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\ndep={{path=\"../actual\",package=\"actual\",optional=true}}\n[features]\n{features}\n[[bin]]\nname=\"app\"\nrequired-features=[\"dep\"]\n"
        )
    };
    let implicit = manifest("other=[\"dep/x\"]");
    let (plan, _) = rust(&[("Cargo.toml", &implicit)]);
    assert_eq!(setting(&plan, "cargo.features")["value"], json!(["dep"]));
    let suppressed = manifest("explicit=[\"dep:dep\"]");
    let error = refusal(&[("Cargo.toml", &suppressed)]);
    assert!(
        error.contains("requires feature \"dep\", which [features] does not declare"),
        "{error}"
    );
}

// Pyrefly (#717 part 2, #1506).

const PYPROJECT: &str = "[project]\nname = \"fixture-py\"\nversion = \"1.2.0rc1\"\n";

fn python(trust: TrustProfile, files: &[(&str, &str)], overrides: &Overrides) -> Value {
    planned_as(ProducerName::Pyrefly, trust, files, overrides)
        .unwrap()
        .0
}

/// The value the plan's command passes for `flag`.
fn arg<'a>(plan: &'a Value, flag: &str) -> Option<&'a str> {
    let argv = plan["command"]["argv"].as_array().unwrap();
    let at = argv.iter().position(|arg| arg == flag)?;
    argv.get(at + 1).and_then(Value::as_str)
}

#[track_caller]
fn python_refusal(files: &[(&str, &str)]) -> String {
    let error = planned_as(
        ProducerName::Pyrefly,
        TrustProfile::Trusted,
        files,
        &Overrides::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    error
}

#[test]
fn python_project_name_and_version_are_read_from_pyproject() {
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", PYPROJECT)],
        &Overrides::default(),
    );
    let name = setting(&plan, "python.projectName");
    assert_eq!(name["value"], "fixture-py");
    assert_eq!(name["source"], "project");
    assert_eq!(name["from"][0]["path"], "pyproject.toml");
    assert_eq!(name["detail"], "[project] name of pyproject.toml");
    assert_eq!(setting(&plan, "python.projectVersion")["value"], "1.2.0rc1");
    assert_eq!(arg(&plan, "--report-scip-project-name"), Some("fixture-py"));
    assert_eq!(
        arg(&plan, "--report-scip-project-version"),
        Some("1.2.0rc1")
    );

    // Negative control: with no pyproject.toml the defaults are passed, as before #717.
    let none = python(TrustProfile::Trusted, &[], &Overrides::default());
    assert_eq!(setting(&none, "python.projectName")["source"], "default");
    assert_eq!(
        arg(&none, "--report-scip-project-name"),
        Some("trellis-workspace")
    );
    assert_eq!(arg(&none, "--report-scip-project-version"), Some("0"));
    assert_ne!(none["planSha256"], plan["planSha256"]);

    // The derived value is in the hash: another version is another plan.
    let other = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", &PYPROJECT.replace("1.2.0rc1", "1.2.0"))],
        &Overrides::default(),
    );
    assert_eq!(arg(&other, "--report-scip-project-version"), Some("1.2.0"));
    assert_ne!(other["planSha256"], plan["planSha256"]);
}

/// Pyrefly takes a key `[project]` lacks from `[tool.poetry]`, and only then.
#[test]
fn python_poetry_fills_only_the_keys_project_lacks() {
    let mixed = "[project]\nname = \"pep621\"\ndynamic = [\"version\"]\n[tool.poetry]\nname = \"poetry-name\"\nversion = \"2.0\"\n";
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", mixed)],
        &Overrides::default(),
    );
    assert_eq!(arg(&plan, "--report-scip-project-name"), Some("pep621"));
    assert_eq!(arg(&plan, "--report-scip-project-version"), Some("2.0"));
    assert_eq!(
        setting(&plan, "python.projectVersion")["detail"],
        "[tool.poetry] version of pyproject.toml"
    );
    let poetry = "[tool.poetry]\nname = \"only-poetry\"\nversion = \"3\"\n";
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", poetry)],
        &Overrides::default(),
    );
    assert_eq!(
        arg(&plan, "--report-scip-project-name"),
        Some("only-poetry")
    );
    // A dynamic version with no poetry version is the default.
    let dynamic = "[project]\nname = \"p\"\ndynamic = [\"version\"]\n";
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", dynamic)],
        &Overrides::default(),
    );
    let version = setting(&plan, "python.projectVersion");
    assert_eq!(version["source"], "default");
    assert_eq!(version["value"], "0");
    assert_eq!(
        version["detail"],
        "pyproject.toml sets no [project] or [tool.poetry] version"
    );
}

/// The restricted profile omits pyproject.toml, so the plan neither reads it nor refuses a
/// malformed one.
#[test]
fn restricted_python_does_not_read_the_omitted_pyproject() {
    for text in [PYPROJECT, "not [toml"] {
        let plan = python(
            TrustProfile::Restricted,
            &[("pyproject.toml", text)],
            &Overrides::default(),
        );
        let name = setting(&plan, "python.projectName");
        assert_eq!(name["source"], "default");
        assert_eq!(
            name["detail"],
            "the restricted profile omits pyproject.toml and reads neither it nor setup.cfg"
        );
        assert_eq!(
            arg(&plan, "--report-scip-project-name"),
            Some("trellis-workspace")
        );
    }
}

#[test]
fn python_overrides_replace_the_derived_values() {
    let name_only = Overrides {
        python_project_name: Some("given".into()),
        ..Overrides::default()
    };
    let derived = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", PYPROJECT)],
        &Overrides::default(),
    );
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", PYPROJECT)],
        &name_only,
    );
    assert_eq!(setting(&plan, "python.projectName")["source"], "override");
    assert_eq!(arg(&plan, "--report-scip-project-name"), Some("given"));
    // The other key is still derived.
    assert_eq!(
        arg(&plan, "--report-scip-project-version"),
        Some("1.2.0rc1")
    );
    assert_ne!(plan["planSha256"], derived["planSha256"]);
    // An override applies in the restricted profile too.
    let restricted = python(TrustProfile::Restricted, &[], &name_only);
    assert_eq!(
        arg(&restricted, "--report-scip-project-name"),
        Some("given")
    );
    // Both overridden: pyproject.toml is not read, so a malformed one does not refuse.
    let both = Overrides {
        python_project_name: Some("given".into()),
        python_project_version: Some("4.0".into()),
        ..Overrides::default()
    };
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", "not [toml")],
        &both,
    );
    assert_eq!(arg(&plan, "--report-scip-project-version"), Some("4.0"));
    // An override of one key leaves the other key's malformed value unread.
    let plan = python(
        TrustProfile::Trusted,
        &[("pyproject.toml", "[project]\nname = 1\nversion = \"1\"\n")],
        &name_only,
    );
    assert_eq!(arg(&plan, "--report-scip-project-version"), Some("1"));
}

#[test]
fn malformed_pyproject_is_a_typed_refusal() {
    for (text, reason) in [
        ("not [toml", "is not valid TOML"),
        ("project = 1\n", "project is not a table"),
        ("[project]\nname = 1\n", "[project] name is not a string"),
        (
            "[project]\nname = \"a b\"\n",
            "is not a Python project name",
        ),
        ("[project]\nname = \"\"\n", "is not a Python project name"),
        (
            "[project]\nname = \"p\"\nversion = \"1.0 beta\"\n",
            "is not a PEP 440 version",
        ),
        ("[project]\nname = \"p\"\ntool = 1\n", ""),
        (
            "[project]\nname = \"p\"\n[tool]\npoetry = []\n",
            "poetry is not a table",
        ),
        ("tool = \"x\"\n", "tool is not a table"),
    ] {
        if reason.is_empty() {
            // `[project] tool` is not `[tool]`: nothing to refuse.
            python(
                TrustProfile::Trusted,
                &[("pyproject.toml", text)],
                &Overrides::default(),
            );
            continue;
        }
        let error = python_refusal(&[("pyproject.toml", text)]);
        assert!(error.contains(reason), "{text:?}: {error}");
    }
    // Negative control: a malformed [tool.poetry] is not read when [project] sets both keys.
    let plan = python(
        TrustProfile::Trusted,
        &[(
            "pyproject.toml",
            &format!("{PYPROJECT}[tool]\npoetry = 1\n"),
        )],
        &Overrides::default(),
    );
    assert_eq!(arg(&plan, "--report-scip-project-name"), Some("fixture-py"));
    for bytes in [
        vec![0xff, 0xfe, b'['],
        crate::skipped_config::PLACEHOLDER.to_vec(),
    ] {
        let inputs = RetainedInputs {
            config: vec![RootInput {
                path: "pyproject.toml".into(),
                bytes,
            }],
            dependencies: vec![],
        };
        let error = settings::python(
            &mut Rules::default(),
            &inputs,
            TrustProfile::Trusted,
            &Overrides::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    }
    // Deep nesting is bounded by the TOML parser, a refusal and not a stack overflow.
    let deep = format!(
        "[project]\nname = \"p\"\nx = {}{}\n",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    python_refusal(&[("pyproject.toml", &deep)]);
}

/// The validators follow PEP 508 names and `packaging`'s PEP 440 `VERSION_PATTERN`; the
/// cases were checked against pip 26.2.1's vendored `packaging` (evidence log).
#[test]
fn python_names_and_versions_follow_the_packaging_rules() {
    for name in ["a", "A1", "my.pkg_name-2", "0x"] {
        assert!(valid_python_name(name), "{name}");
    }
    for name in ["", "-a", "a-", ".a", "a b", "a/b", "é", &"a".repeat(257)] {
        assert!(!valid_python_name(name), "{name}");
    }
    for version in [
        "0",
        "1.0",
        "v1.0",
        "V1.0",
        "1!2.0",
        "1.0a1",
        "1.0.alpha.1",
        "1.0-preview-2",
        "1.0rc",
        "1.0c1",
        "1.0a.",
        "1.0-1",
        "1.0.post1",
        "1.0r",
        "1.0-rev.3",
        "1.0.dev",
        "1.0-dev-",
        "1.0dev2",
        "1.0a1.post2.dev3",
        "1.0+local.1-x_y",
        "1.0RC1",
        "2026.11.09",
    ] {
        assert!(valid_python_version(version), "{version}");
    }
    for version in [
        "",
        "v",
        "1.",
        ".1",
        "1..0",
        "1.0 ",
        " 1.0",
        "1.0-",
        "1.0+",
        "1.0+a..b",
        "1.0+-a",
        "1.0gamma",
        "1!",
        "!1",
        "1.0.post1.post2",
        "1.0é",
        "a1",
    ] {
        assert!(!valid_python_version(version), "{version}");
    }
    assert!(!valid_python_version(&format!("1.{}", "0".repeat(256))));
}

// scip-java (#717 part 2).

fn java(trust: TrustProfile, files: &[(&str, &str)], tool: Option<JavaBuildTool>) -> Value {
    java_result(trust, files, tool).unwrap()
}

fn java_result(
    trust: TrustProfile,
    files: &[(&str, &str)],
    tool: Option<JavaBuildTool>,
) -> anyhow::Result<Value> {
    let overrides = Overrides {
        java_build_tool: tool,
        ..Overrides::default()
    };
    Ok(planned_as(ProducerName::ScipJava, trust, files, &overrides)?.0)
}

#[test]
fn java_build_tool_is_detected_from_the_root_build_files() {
    for (file, tool) in [
        ("pom.xml", "Maven"),
        ("build.gradle", "Gradle"),
        ("build.gradle.kts", "Gradle"),
        ("settings.gradle", "Gradle"),
    ] {
        let plan = java(TrustProfile::Trusted, &[(file, "x")], None);
        let setting = setting(&plan, "java.buildTool");
        assert_eq!(setting["value"], tool, "{file}");
        assert_eq!(setting["source"], "project");
        assert_eq!(setting["from"][0]["path"], file);
        assert_eq!(arg(&plan, "--build-tool"), Some(tool));
    }
    let gradle = java(
        TrustProfile::Trusted,
        &[("build.gradle", "x"), ("settings.gradle", "y")],
        None,
    );
    assert_eq!(
        setting(&gradle, "java.buildTool")["from"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let maven = java(TrustProfile::Trusted, &[("pom.xml", "x")], None);
    assert_ne!(gradle["planSha256"], maven["planSha256"]);
}

/// Negative controls, as the pinned scip-java detects: `settings.gradle.kts` or
/// `gradle.properties` alone selects no build tool, and nothing is passed.
#[test]
fn java_files_scip_java_does_not_detect_select_nothing() {
    for files in [
        &[][..],
        &[("settings.gradle.kts", "x")][..],
        &[("gradle.properties", "x")][..],
        &[("settings.gradle.kts", "x"), ("gradle.properties", "y")][..],
    ] {
        let plan = java(TrustProfile::Trusted, files, None);
        let setting = setting(&plan, "java.buildTool");
        assert_eq!(setting["value"], Value::Null, "{files:?}");
        assert_eq!(setting["source"], "default");
        assert_eq!(arg(&plan, "--build-tool"), None);
    }
}

#[test]
fn java_maven_and_gradle_together_refuse_unless_overridden() {
    let both = [("pom.xml", "x"), ("build.gradle.kts", "y")];
    let error = java_result(TrustProfile::Trusted, &both, None)
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(
        error.contains("pom.xml, build.gradle.kts select Maven and Gradle"),
        "{error}"
    );
    let plan = java(TrustProfile::Trusted, &both, Some(JavaBuildTool::Gradle));
    let setting = setting(&plan, "java.buildTool");
    assert_eq!(setting["value"], "Gradle");
    assert_eq!(setting["source"], "override");
    assert_eq!(arg(&plan, "--build-tool"), Some("Gradle"));
    let maven = java(TrustProfile::Trusted, &both, Some(JavaBuildTool::Maven));
    assert_ne!(maven["planSha256"], plan["planSha256"]);
    // An override naming a tool the checkout has no file for is refused.
    let error = java_result(
        TrustProfile::Trusted,
        &[("pom.xml", "x")],
        Some(JavaBuildTool::Gradle),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("--java-build-tool gradle, but the checkout has no root build.gradle"),
        "{error}"
    );
}

/// The trusted scip-java settings and rules over `files` in a checkout holding `checkout`
/// (path, bytes) besides them (#1510).
fn java_in(
    files: &[(&str, &str)],
    checkout: &[(&str, &[u8])],
) -> anyhow::Result<(Vec<settings::Setting>, Rules)> {
    let workspace = tempfile::tempdir().unwrap();
    for (path, bytes) in checkout {
        let at = workspace.path().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let mut rules = profiles::rules(&row);
    let settings = settings::java(
        &mut rules,
        &inputs(files),
        TrustProfile::Trusted,
        None,
        workspace.path(),
    )?;
    Ok((settings, rules))
}

fn named<'a>(settings: &'a [settings::Setting], name: &str) -> &'a settings::Setting {
    settings
        .iter()
        .find(|setting| setting.name == name)
        .unwrap_or_else(|| panic!("no {name}: {settings:?}"))
}

/// #1510: a trusted Gradle run gets the checkout's wrapper, supplied into the worktree with
/// `gradlew` executable and every file listed with its hash; without a complete wrapper the
/// `gradle` on the declared PATH runs it.
#[test]
fn a_trusted_gradle_run_uses_the_checkout_s_wrapper() {
    let wrapper: [(&str, &[u8]); 3] = [
        ("gradlew", b"#!/bin/sh\n"),
        ("gradle/wrapper/gradle-wrapper.jar", b"PK"),
        (
            "gradle/wrapper/gradle-wrapper.properties",
            b"distributionUrl=x\n",
        ),
    ];
    let (settings, rules) = java_in(&[("build.gradle", "x")], &wrapper).unwrap();
    let launcher = named(&settings, settings::JAVA_BUILD_LAUNCHER);
    assert_eq!(launcher.value, "gradlew");
    assert_eq!(launcher.source, settings::Source::Project);
    let listed: Vec<&str> = launcher.from.iter().map(|o| o.path.as_str()).collect();
    assert_eq!(
        listed,
        [
            "gradlew",
            "gradle/wrapper/gradle-wrapper.jar",
            "gradle/wrapper/gradle-wrapper.properties"
        ]
    );
    let supplied: Vec<(&str, bool, bool)> = rules
        .generated
        .iter()
        .map(|file| (file.path.as_str(), file.executable, file.default_only))
        .collect();
    assert_eq!(
        supplied,
        [
            ("worktree/gradlew", true, true),
            ("worktree/gradle/wrapper/gradle-wrapper.jar", false, true),
            (
                "worktree/gradle/wrapper/gradle-wrapper.properties",
                false,
                true
            ),
        ]
    );
    assert_eq!(rules.generated[1].bytes, b"PK");

    // Without the jar the wrapper cannot run, so the PATH's gradle does.
    let (settings, rules) = java_in(&[("build.gradle", "x")], &wrapper[..1]).unwrap();
    let launcher = named(&settings, settings::JAVA_BUILD_LAUNCHER);
    assert_eq!(launcher.value, "gradle");
    assert_eq!(launcher.source, settings::Source::Default);
    assert!(rules.generated.is_empty());
}

/// #1510: Maven's wrapper is `mvnw` and every file of `.mvn/wrapper/`.
#[test]
fn a_trusted_maven_run_uses_the_checkout_s_wrapper() {
    let (settings, rules) = java_in(
        &[("pom.xml", "x")],
        &[
            ("mvnw", b"#!/bin/sh\n"),
            (
                ".mvn/wrapper/maven-wrapper.properties",
                b"distributionUrl=x\n",
            ),
            (".mvn/wrapper/maven-wrapper.jar", b"PK"),
        ],
    )
    .unwrap();
    assert_eq!(
        named(&settings, settings::JAVA_BUILD_LAUNCHER).value,
        "mvnw"
    );
    let supplied: Vec<&str> = rules.generated.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        supplied,
        // The wrapper, then the rest of `.mvn/` with the build inputs.
        [
            "worktree/mvnw",
            "worktree/.mvn/wrapper/maven-wrapper.properties",
            "worktree/.mvn/wrapper/maven-wrapper.jar"
        ]
    );
    let (settings, _) = java_in(&[("pom.xml", "x")], &[("mvnw", b"#!/bin/sh\n")]).unwrap();
    assert_eq!(named(&settings, settings::JAVA_BUILD_LAUNCHER).value, "mvn");
    // A Maven build reads no Gradle toolchain.
    assert!(settings.iter().all(|s| s.name != settings::JAVA_TOOLCHAIN));
}

/// #1510: a trusted Gradle run is supplied the build's own inputs from the checkout: every
/// build, settings and properties file, the root `gradle/**` (catalogs and script plugins) and
/// `buildSrc/**`, but
/// nothing from build output, dependencies or hidden directories. A symlink inside the
/// checkout is read through; one that leaves it refuses.
#[test]
fn a_trusted_gradle_run_gets_the_build_s_inputs() {
    let checkout: [(&str, &[u8]); 13] = [
        ("settings.gradle", b"include 'lib', 'app'\n"),
        ("build.gradle", b"plugins { id 'java' }\n"),
        ("lib/build.gradle.kts", b"plugins { java }\n"),
        ("app/build.gradle", b"plugins { id 'demo.conventions' }\n"),
        ("app/gradle.properties", b"a=1\n"),
        ("gradle/libs.versions.toml", b"[versions]\nlib = \"1\"\n"),
        ("gradle/docker.gradle", b"task docker {}\n"),
        (
            "buildSrc/build.gradle",
            b"plugins { id 'groovy-gradle-plugin' }\n",
        ),
        (
            "buildSrc/src/main/groovy/demo.conventions.gradle",
            b"plugins { id 'java' }\n",
        ),
        ("buildSrc/build/libs/out.jar", b"output"),
        ("node_modules/x/build.gradle", b"skipped"),
        ("build/generated/build.gradle", b"skipped"),
        (".idea/build.gradle", b"skipped"),
    ];
    let (settings, rules) = java_in(&[("build.gradle", "x")], &checkout).unwrap();
    let supplied: Vec<&str> = rules.generated.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        supplied,
        [
            "worktree/app/build.gradle",
            "worktree/app/gradle.properties",
            "worktree/build.gradle",
            "worktree/buildSrc/build.gradle",
            "worktree/lib/build.gradle.kts",
            "worktree/settings.gradle",
            "worktree/gradle/docker.gradle",
            "worktree/gradle/libs.versions.toml",
            "worktree/buildSrc/src/main/groovy/demo.conventions.gradle",
        ]
    );
    assert!(
        rules
            .generated
            .iter()
            .all(|f| f.default_only && !f.executable)
    );
    let inputs = named(&settings, settings::JAVA_BUILD_INPUTS);
    assert_eq!(inputs.value["files"], 9);

    // A build file symlinked inside the checkout is read through; one that leaves it refuses.
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("real.gradle"), b"x\n").unwrap();
    std::fs::create_dir(workspace.path().join("m")).unwrap();
    std::os::unix::fs::symlink("../real.gradle", workspace.path().join("m/build.gradle")).unwrap();
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let derive = |rules: &mut Rules| {
        settings::java(
            rules,
            &inputs_of(&[("build.gradle", "x")]),
            TrustProfile::Trusted,
            None,
            workspace.path(),
        )
    };
    let mut rules = profiles::rules(&row);
    derive(&mut rules).unwrap();
    let linked = rules
        .generated
        .iter()
        .find(|f| f.path == "worktree/m/build.gradle")
        .unwrap();
    assert_eq!(linked.bytes, b"x\n");
    std::os::unix::fs::symlink("/etc/hosts", workspace.path().join("m/settings.gradle")).unwrap();
    let error = derive(&mut profiles::rules(&row)).unwrap_err().to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(
        error.contains("m/settings.gradle is a symlink that leaves the checkout"),
        "{error}"
    );
}

/// #1510: a trusted Maven run is supplied every `pom.xml` and `.mvn/**`.
#[test]
fn a_trusted_maven_run_gets_every_pom_and_mvn_config() {
    let (_, rules) = java_in(
        &[("pom.xml", "x")],
        &[
            ("pom.xml", b"<project/>"),
            ("core/pom.xml", b"<project/>"),
            (".mvn/maven.config", b"-B\n"),
            ("target/pom.xml", b"skipped"),
        ],
    )
    .unwrap();
    let supplied: Vec<&str> = rules.generated.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        supplied,
        [
            "worktree/core/pom.xml",
            "worktree/pom.xml",
            "worktree/.mvn/maven.config"
        ]
    );
}

/// #1510: more build files than `MAX_BUILD_FILES` refuses, typed.
#[test]
fn too_many_build_files_refuse() {
    let paths: Vec<String> = (0..=settings::MAX_BUILD_FILES)
        .map(|n| format!("m{n}/build.gradle"))
        .collect();
    let checkout: Vec<(&str, &[u8])> = paths.iter().map(|p| (p.as_str(), &b"x"[..])).collect();
    let error = java_in(&[("build.gradle", "x")], &checkout)
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(
        error.contains(&format!("more than {} ", settings::MAX_BUILD_FILES)),
        "{error}"
    );
}

/// #1510: a named pipe where a wrapper file belongs refuses at once instead of blocking the
/// plan on open.
#[test]
fn a_fifo_wrapper_refuses_without_blocking() {
    let workspace = tempfile::tempdir().unwrap();
    let fifo = std::ffi::CString::new(
        workspace
            .path()
            .join("gradlew")
            .to_str()
            .unwrap()
            .as_bytes(),
    )
    .unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let error = settings::java(
        &mut profiles::rules(&row),
        &inputs_of(&[("build.gradle", "x")]),
        TrustProfile::Trusted,
        None,
        workspace.path(),
    )
    .unwrap_err()
    .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(error.contains("gradlew is not a regular file"), "{error}");
}

/// #1510: scip-java 0.14 detects Gradle by a root `gradlew` too, so `settings.gradle.kts` with
/// the wrapper and no root build file is a Gradle build.
#[test]
fn a_wrapper_only_gradle_layout_is_detected() {
    let wrapper: [(&str, &[u8]); 3] = [
        ("gradlew", b"#!/bin/sh\n"),
        ("gradle/wrapper/gradle-wrapper.jar", b"PK"),
        (
            "gradle/wrapper/gradle-wrapper.properties",
            b"distributionUrl=x\n",
        ),
    ];
    let (settings, _) = java_in(&[("settings.gradle.kts", "x")], &wrapper).unwrap();
    let tool = named(&settings, "java.buildTool");
    assert_eq!(tool.value, "Gradle");
    let from: Vec<&str> = tool.from.iter().map(|o| o.path.as_str()).collect();
    assert_eq!(from, ["gradlew"]);
    assert_eq!(
        named(&settings, settings::JAVA_BUILD_LAUNCHER).value,
        "gradlew"
    );
    // Without the wrapper, settings.gradle.kts alone still selects nothing, as upstream.
    let (settings, _) = java_in(&[("settings.gradle.kts", "x")], &[]).unwrap();
    assert_eq!(named(&settings, "java.buildTool").value, Value::Null);
    // With a root pom.xml as well, the two tools refuse.
    let error = java_in(&[("pom.xml", "x")], &wrapper[..1])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pom.xml, gradlew select Maven and Gradle"),
        "{error}"
    );
}

/// #1510: a wrapper file that is a symlink, or over the cap, refuses instead of running
/// something else.
#[test]
fn a_wrapper_that_is_not_a_regular_file_refuses() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("gradle/wrapper")).unwrap();
    std::os::unix::fs::symlink("/bin/sh", workspace.path().join("gradlew")).unwrap();
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let error = settings::java(
        &mut profiles::rules(&row),
        &inputs(&[("build.gradle", "x")]),
        TrustProfile::Trusted,
        None,
        workspace.path(),
    )
    .unwrap_err()
    .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(error.contains("gradlew"), "{error}");
}

/// #1510: the root Gradle build file's toolchain names the JDK release; none is `null`, and two
/// different releases refuse.
#[test]
fn the_gradle_toolchain_comes_from_the_root_build_file() {
    let groovy =
        "java {\n    toolchain {\n        languageVersion = JavaLanguageVersion.of(21)\n    }\n}\n";
    let (settings, _) = java_in(&[("build.gradle", groovy)], &[]).unwrap();
    let toolchain = named(&settings, settings::JAVA_TOOLCHAIN);
    assert_eq!(toolchain.value, 21);
    assert_eq!(toolchain.source, settings::Source::Project);
    assert_eq!(toolchain.from[0].path, "build.gradle");

    let kotlin = "java { toolchain { languageVersion.set(JavaLanguageVersion.of(\"25\")) } }";
    let (settings, _) = java_in(&[("build.gradle.kts", kotlin)], &[]).unwrap();
    assert_eq!(named(&settings, settings::JAVA_TOOLCHAIN).value, 25);

    let (settings, _) = java_in(&[("build.gradle", "plugins { id 'java' }")], &[]).unwrap();
    let toolchain = named(&settings, settings::JAVA_TOOLCHAIN);
    assert_eq!(toolchain.value, Value::Null);
    assert_eq!(toolchain.source, settings::Source::Default);

    let two = "a = JavaLanguageVersion.of(17)\nb = JavaLanguageVersion.of(21)\n";
    let error = java_in(&[("build.gradle", two)], &[])
        .unwrap_err()
        .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(error.contains("toolchains 17 and 21"), "{error}");

    assert!(settings::toolchain_releases("JavaLanguageVersion.of(version)", false).is_empty());
    assert!(settings::toolchain_releases("JavaLanguageVersion.of(21 + 1)", false).is_empty());
}

/// The restricted profile omits the build files, so nothing is detected or passed, and
/// Maven and Gradle together do not refuse.
#[test]
fn restricted_java_uses_the_written_lsif_java_json() {
    let plan = java(
        TrustProfile::Restricted,
        &[("pom.xml", "x"), ("build.gradle", "y")],
        None,
    );
    let setting = setting(&plan, "java.buildTool");
    assert_eq!(setting["value"], "SCIP");
    assert_eq!(setting["source"], "default");
    assert_eq!(arg(&plan, "--build-tool"), None);
}

#[test]
fn python_and_java_overrides_are_validated() {
    let ok = |overrides: Overrides, producer: &str, trust: TrustProfile| {
        overrides.validate(producer, trust).unwrap();
    };
    ok(
        Overrides {
            python_project_name: Some("p".into()),
            python_project_version: Some("1.0".into()),
            ..Overrides::default()
        },
        "pyrefly",
        TrustProfile::Restricted,
    );
    ok(
        Overrides {
            java_build_tool: Some(JavaBuildTool::Maven),
            ..Overrides::default()
        },
        "scip-java",
        TrustProfile::Trusted,
    );
    for (overrides, producer, trust) in [
        (
            Overrides {
                python_project_name: Some("p".into()),
                ..Overrides::default()
            },
            "scip-java",
            TrustProfile::Trusted,
        ),
        (
            Overrides {
                python_project_name: Some("a b".into()),
                ..Overrides::default()
            },
            "pyrefly",
            TrustProfile::Trusted,
        ),
        (
            Overrides {
                python_project_version: Some("one".into()),
                ..Overrides::default()
            },
            "pyrefly",
            TrustProfile::Trusted,
        ),
        (
            Overrides {
                java_build_tool: Some(JavaBuildTool::Gradle),
                ..Overrides::default()
            },
            "scip-java",
            TrustProfile::Restricted,
        ),
        (
            Overrides {
                java_build_tool: Some(JavaBuildTool::Gradle),
                ..Overrides::default()
            },
            "pyrefly",
            TrustProfile::Trusted,
        ),
    ] {
        let error = overrides.validate(producer, trust).unwrap_err().to_string();
        assert!(error.starts_with("invalid_request"), "{error}");
    }
    let parsed: Overrides = serde_json::from_value(json!({"javaBuildTool": "gradle"})).unwrap();
    assert_eq!(parsed.java_build_tool, Some(JavaBuildTool::Gradle));
    assert!(serde_json::from_value::<Overrides>(json!({"javaBuildTool": "Gradle"})).is_err());
}

// The rest of #717: TypeScript project references, setup.cfg and lsif-java.json.

fn typescript(files: &[(&str, &str)], project: Option<TsProject>) -> anyhow::Result<Value> {
    Ok(planned(
        ProducerName::ScipTypescript,
        files,
        &Overrides {
            typescript_project: project,
            ..Overrides::default()
        },
    )?
    .0)
}

#[track_caller]
fn typescript_refusal(files: &[(&str, &str)]) -> String {
    let error = typescript(files, None).unwrap_err().to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    error
}

const REFERENCING_ROOT: &str = r#"{
  // JSONC, as TypeScript reads it.
  "files": [],
  "references": [{"path": "./packages/a"}, {"path": "packages/b/tsconfig.json"}]
}"#;

#[test]
fn typescript_project_references_are_followed_listed_and_hashed() {
    let files = [
        ("tsconfig.json", REFERENCING_ROOT),
        (
            "packages/a/tsconfig.json",
            r#"{"extends": "../../tsconfig.base.json", "references": [{"path": "../b"}, {"path": "../c"}]}"#,
        ),
        ("packages/b/tsconfig.json", "{}"),
        (
            "packages/c/tsconfig.json",
            r#"{"references": [{"path": "../.."}]}"#,
        ),
    ];
    let plan = typescript(&files, None).unwrap();
    let references = setting(&plan, "typescript.projectReferences");
    assert_eq!(
        references["value"],
        json!([
            "packages/a/tsconfig.json",
            "packages/b/tsconfig.json",
            "packages/c/tsconfig.json"
        ])
    );
    assert_eq!(references["source"], "project");
    let from: Vec<&str> = references["from"]
        .as_array()
        .unwrap()
        .iter()
        .map(|origin| origin["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        from,
        [
            "tsconfig.json",
            "packages/a/tsconfig.json",
            "packages/b/tsconfig.json",
            "packages/c/tsconfig.json"
        ]
    );
    // A referenced config is in the worktree and the plan: editing it changes the hash.
    let mut edited = files;
    edited[2].1 = r#"{"compilerOptions": {"strict": true}}"#;
    let changed = typescript(&edited, None).unwrap();
    assert_ne!(plan["planSha256"], changed["planSha256"]);
    assert!(
        plan["inputs"]["config"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "packages/b/tsconfig.json"),
        "{}",
        plan["inputs"]
    );
}

#[test]
fn typescript_without_references_or_a_root_tsconfig_follows_none() {
    for (files, detail) in [
        (
            &[("tsconfig.json", "{}"), ("packages/a/tsconfig.json", "{}")][..],
            "the root tsconfig.json has no references",
        ),
        (&[][..], "the generated tsconfig.json has no references"),
        (
            &[("jsconfig.json", r#"{"references": [{"path": "./x"}]}"#)][..],
            "references are not inherited through extends",
        ),
    ] {
        let plan = typescript(files, None).unwrap();
        let references = setting(&plan, "typescript.projectReferences");
        assert_eq!(references["value"], json!([]), "{files:?}");
        assert_eq!(references["source"], "default");
        assert!(
            references["detail"].as_str().unwrap().contains(detail),
            "{references}"
        );
    }
}

/// `--ts-project generated` replaces the root config, and with it every reference: a broken
/// reference no longer refuses.
#[test]
fn the_ts_project_override_replaces_the_references() {
    let files = [(
        "tsconfig.json",
        r#"{"references": [{"path": "./missing"}]}"#,
    )];
    typescript_refusal(&files);
    let plan = typescript(&files, Some(TsProject::Generated)).unwrap();
    let references = setting(&plan, "typescript.projectReferences");
    assert_eq!(references["value"], json!([]));
    assert_eq!(references["source"], "default");
}

#[test]
fn unfollowable_project_references_are_typed_refusals() {
    let root = |references: &str| format!(r#"{{"references": {references}}}"#);
    for (files, expected) in [
        (
            vec![(
                "tsconfig.json".to_owned(),
                root(r#"[{"path": "./packages/a"}]"#),
            )],
            "capture retained no packages/a/tsconfig.json",
        ),
        (
            vec![(
                "tsconfig.json".to_owned(),
                root(r#"[{"path": "../outside"}]"#),
            )],
            "outside the checkout",
        ),
        (
            vec![("tsconfig.json".to_owned(), root(r#"[{"path": "/abs/a"}]"#))],
            "outside the checkout",
        ),
        (
            vec![
                (
                    "tsconfig.json".to_owned(),
                    root(r#"[{"path": "./app.json"}]"#),
                ),
                ("app.json".to_owned(), "{}".to_owned()),
            ],
            "a config not named tsconfig.json or tsconfig.<name>.json",
        ),
        (
            vec![(
                "tsconfig.json".to_owned(),
                root(r#"[{"path": "./tsconfig.app.json"}]"#),
            )],
            "capture retained no tsconfig.app.json",
        ),
        (
            vec![("tsconfig.json".to_owned(), root(r#""./a""#))],
            "references is not an array",
        ),
        (
            vec![("tsconfig.json".to_owned(), root(r#"[{"path": 3}]"#))],
            "references is not an array",
        ),
        (
            vec![
                ("tsconfig.json".to_owned(), root(r#"[{"path": "a"}]"#)),
                ("a/tsconfig.json".to_owned(), "[1]".to_owned()),
            ],
            "a/tsconfig.json is not a JSON object",
        ),
        (
            vec![
                ("tsconfig.json".to_owned(), root(r#"[{"path": "a"}]"#)),
                ("a/tsconfig.json".to_owned(), "{".to_owned()),
            ],
            "a/tsconfig.json is not a JSON object",
        ),
        (
            vec![
                ("tsconfig.json".to_owned(), root(r#"[{"path": "a"}]"#)),
                (
                    "a/tsconfig.json".to_owned(),
                    r#"{"extends": "@tsconfig/node20/tsconfig.json"}"#.to_owned(),
                ),
            ],
            "extends names a package",
        ),
        (
            vec![
                ("tsconfig.json".to_owned(), root(r#"[{"path": "a"}]"#)),
                (
                    "a/tsconfig.json".to_owned(),
                    String::from_utf8(crate::skipped_config::PLACEHOLDER.to_vec()).unwrap(),
                ),
            ],
            "over the config input cap",
        ),
    ] {
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let error = typescript_refusal(&files);
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

#[test]
fn project_references_are_bounded() {
    let count = super::tsconfig::MAX_REFERENCES + 1;
    let references: Vec<Value> = (0..count)
        .map(|i| json!({"path": format!("p{i}")}))
        .collect();
    let root = json!({ "references": references }).to_string();
    let mut files = vec![("tsconfig.json".to_owned(), root)];
    files.extend((0..count).map(|i| (format!("p{i}/tsconfig.json"), "{}".to_owned())));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    assert!(typescript_refusal(&files).contains("more than 64 configs"));
    // At the bound, it is followed.
    let at_bound = &files[..files.len() - 1];
    let mut kept: Vec<(&str, String)> = at_bound
        .iter()
        .map(|(p, t)| (*p, (*t).to_owned()))
        .collect();
    let references: Vec<Value> = (0..count - 1)
        .map(|i| json!({"path": format!("p{i}")}))
        .collect();
    kept[0].1 = json!({ "references": references }).to_string();
    let kept: Vec<(&str, &str)> = kept.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let plan = typescript(&kept, None).unwrap();
    assert_eq!(
        setting(&plan, "typescript.projectReferences")["value"]
            .as_array()
            .unwrap()
            .len(),
        count - 1
    );
}

const SETUP_CFG: &str = "# comment\n[metadata]\nname = fixture-cfg\nversion: 2.0\nclassifiers =\n    Programming Language :: Python\n\n[options]\npackages = find:\n";

#[test]
fn python_project_name_and_version_fall_back_to_setup_cfg() {
    let plan = python(
        TrustProfile::Trusted,
        &[("setup.cfg", SETUP_CFG)],
        &Overrides::default(),
    );
    for (name, value, flag) in [
        (
            "python.projectName",
            "fixture-cfg",
            "--report-scip-project-name",
        ),
        (
            "python.projectVersion",
            "2.0",
            "--report-scip-project-version",
        ),
    ] {
        let setting = setting(&plan, name);
        assert_eq!(setting["value"], value);
        assert_eq!(setting["source"], "project");
        assert_eq!(setting["from"][0]["path"], "setup.cfg");
        assert!(setting["detail"].as_str().unwrap().contains("of setup.cfg"));
        assert_eq!(arg(&plan, flag), Some(value));
    }
    // pyproject.toml wins key by key; setup.cfg fills the key it lacks.
    let both = python(
        TrustProfile::Trusted,
        &[
            ("pyproject.toml", "[project]\nname = \"from-pyproject\"\n"),
            ("setup.cfg", SETUP_CFG),
        ],
        &Overrides::default(),
    );
    assert_eq!(
        setting(&both, "python.projectName")["value"],
        "from-pyproject"
    );
    assert_eq!(
        setting(&both, "python.projectName")["from"][0]["path"],
        "pyproject.toml"
    );
    assert_eq!(setting(&both, "python.projectVersion")["value"], "2.0");
    assert_eq!(
        setting(&both, "python.projectVersion")["from"][0]["path"],
        "setup.cfg"
    );
    let none = python(TrustProfile::Trusted, &[], &Overrides::default());
    assert_ne!(plan["planSha256"], none["planSha256"]);
}

#[test]
fn setup_cfg_directives_and_the_restricted_profile_derive_nothing() {
    let directive = python(
        TrustProfile::Trusted,
        &[(
            "setup.cfg",
            "[metadata]\nname = cfg\nversion = attr: cfg.__version__\n",
        )],
        &Overrides::default(),
    );
    let version = setting(&directive, "python.projectVersion");
    assert_eq!(version["value"], "0");
    assert_eq!(version["source"], "default");
    assert_eq!(setting(&directive, "python.projectName")["value"], "cfg");
    // The restricted profile reads neither file: a malformed setup.cfg does not refuse.
    let restricted = python(
        TrustProfile::Restricted,
        &[("setup.cfg", "not ini")],
        &Overrides::default(),
    );
    let name = setting(&restricted, "python.projectName");
    assert_eq!(name["source"], "default");
    assert!(name["detail"].as_str().unwrap().contains("restricted"));
}

#[test]
fn python_overrides_replace_setup_cfg() {
    let plan = python(
        TrustProfile::Trusted,
        &[("setup.cfg", "not ini")],
        &Overrides {
            python_project_name: Some("given".into()),
            python_project_version: Some("9".into()),
            ..Overrides::default()
        },
    );
    assert_eq!(setting(&plan, "python.projectName")["source"], "override");
    assert_eq!(arg(&plan, "--report-scip-project-name"), Some("given"));
}

#[test]
fn malformed_setup_cfg_is_a_typed_refusal() {
    for (text, expected) in [
        (
            "[metadata]\nname fixture\n",
            "line 2 is not a section, key or comment",
        ),
        (
            "name = x\n[metadata]\n",
            "line 1 is a key before any section",
        ),
        (
            "[metadata]\nname = a\n[metadata]\n",
            "[metadata] appears twice",
        ),
        (
            "[metadata]\nname = a\nName = b\n",
            "[metadata] name appears twice",
        ),
        ("[metadata]\n = a\n", "empty key"),
        (
            "[metadata]\nname = not a name\n",
            "is not a Python project name",
        ),
        (
            "[metadata]\nname = a\nversion = one\n",
            "is not a PEP 440 version",
        ),
        (
            "[metadata]\nname =\n  two\n  lines\n",
            "is not a Python project name",
        ),
    ] {
        let error = python_refusal(&[("setup.cfg", text)]);
        assert!(error.contains(expected), "{text:?}: {error}");
    }
    let error = planned_as(
        ProducerName::Pyrefly,
        TrustProfile::Trusted,
        &[],
        &Overrides::default(),
    );
    assert!(error.is_ok());
    let row = profiles::row(Target::Real(ProducerName::Pyrefly), TrustProfile::Trusted).unwrap();
    let mut rules = profiles::rules(&row);
    let not_utf8 = RetainedInputs {
        config: vec![RootInput {
            path: "setup.cfg".into(),
            bytes: vec![b'[', 0xff, b']'],
        }],
        dependencies: vec![],
    };
    let error = settings::python(
        &mut rules,
        &not_utf8,
        TrustProfile::Trusted,
        &Overrides::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("setup.cfg is not UTF-8"), "{error}");
}

#[test]
fn lsif_java_json_selects_scip_java_s_own_build_tool() {
    let plan = java(TrustProfile::Trusted, &[("lsif-java.json", "{}")], None);
    let setting = setting(&plan, "java.buildTool");
    assert_eq!(setting["value"], "SCIP");
    assert_eq!(setting["source"], "project");
    assert_eq!(setting["from"][0]["path"], "lsif-java.json");
    assert_eq!(arg(&plan, "--build-tool"), Some("SCIP"));
    // With a Maven or Gradle file it is contradictory, as scip-java says; an override picks.
    for (file, tool) in [("pom.xml", "Maven"), ("build.gradle", "Gradle")] {
        let both = [("lsif-java.json", "{}"), (file, "x")];
        let error = java_result(TrustProfile::Trusted, &both, None)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
        assert!(
            error.contains(&format!("select SCIP and {tool}")),
            "{error}"
        );
        let scip = java(TrustProfile::Trusted, &both, Some(JavaBuildTool::Scip));
        assert_eq!(arg(&scip, "--build-tool"), Some("SCIP"));
    }
    let error = java_result(
        TrustProfile::Trusted,
        &[("pom.xml", "x")],
        Some(JavaBuildTool::Scip),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("has no root lsif-java.json"), "{error}");
}

/// The restricted profile writes its own `lsif-java.json` and leaves the checkout's out, with
/// the nested module build files, and Pyrefly leaves `pyrightconfig.json` out.
#[test]
fn restricted_profiles_omit_the_new_inputs() {
    let omitted = |plan: &Value| -> Vec<String> {
        plan["inputs"]["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let restricted_java = java(
        TrustProfile::Restricted,
        &[
            ("lsif-java.json", "{}"),
            ("app/pom.xml", "<project/>"),
            ("lib/build.gradle.kts", ""),
        ],
        None,
    );
    assert_eq!(
        omitted(&restricted_java),
        ["app/pom.xml", "lib/build.gradle.kts", "lsif-java.json"]
    );
    let restricted_python = python(
        TrustProfile::Restricted,
        &[("pyrightconfig.json", "{}"), ("setup.cfg", SETUP_CFG)],
        &Overrides::default(),
    );
    assert_eq!(omitted(&restricted_python), ["pyrightconfig.json"]);
    let trusted = python(
        TrustProfile::Trusted,
        &[("pyrightconfig.json", "{}")],
        &Overrides::default(),
    );
    assert!(omitted(&trusted).is_empty());
}

/// PR #883 review: a continuation under an ignored section's key is a value line, as in
/// configparser, so the `[metadata]` fallback still applies.
#[test]
fn setup_cfg_multiline_options_do_not_refuse_metadata_fallback() {
    let plan = python(
        TrustProfile::Trusted,
        &[(
            "setup.cfg",
            "[metadata]\nname = example\nversion = 1.0\n\n[options]\ninstall_requires =\n    requests\n",
        )],
        &Overrides::default(),
    );
    assert_eq!(setting(&plan, "python.projectName")["value"], "example");
    assert_eq!(setting(&plan, "python.projectVersion")["value"], "1.0");
    assert_eq!(arg(&plan, "--report-scip-project-name"), Some("example"));
    assert_eq!(arg(&plan, "--report-scip-project-version"), Some("1.0"));
}

/// #1506: a Python source no import can name gets its path as a dotted module name, in a
/// generated `--module-names` file; importable sources, a keyword component (`pkg/class/x.py`)
/// and non-ASCII paths are left to Pyrefly.
#[test]
fn pyrefly_names_unimportable_sources_by_their_path() {
    let paths = [
        "pkg/a.py",
        "pkg/__init__.py",
        "tools/metrics-bench/run.py",
        "tools/gen-docs.py",
        "tools/my-pkg/__init__.py",
        "pkg/class/x.py",
        "stubs/odd-name.pyi",
        "pkg/naïve-dir/x.py",
        "pkg/_private2.py",
    ];
    for trust in [TrustProfile::Restricted, TrustProfile::Trusted] {
        let (plan, rules) = planned_with_paths(
            ProducerName::Pyrefly,
            trust,
            &[],
            &paths,
            &Overrides::default(),
        )
        .unwrap();
        let file = rules
            .generated
            .iter()
            .find(|file| file.path == settings::PYREFLY_MODULE_NAMES)
            .unwrap();
        let names: Value = serde_json::from_slice(&file.bytes).unwrap();
        assert_eq!(
            names,
            json!({
                "stubs/odd-name.pyi": "stubs.odd-name",
                "tools/gen-docs.py": "tools.gen-docs",
                "tools/metrics-bench/run.py": "tools.metrics-bench.run",
                "tools/my-pkg/__init__.py": "tools.my-pkg",
            })
        );
        assert_eq!(
            arg(&plan, "--module-names"),
            Some("/state/runs/{runId}/producer-config/pyrefly-module-names.json")
        );
        assert!(
            plan["inputs"]["generatedConfig"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["path"] == settings::PYREFLY_MODULE_NAMES)
        );
    }
    // With every source importable, nothing is generated or passed.
    let (plan, rules) = planned_with_paths(
        ProducerName::Pyrefly,
        TrustProfile::Restricted,
        &[],
        &["pkg/a.py", "pkg/__init__.py"],
        &Overrides::default(),
    )
    .unwrap();
    assert!(
        !rules
            .generated
            .iter()
            .any(|file| file.path == settings::PYREFLY_MODULE_NAMES)
    );
    assert_eq!(arg(&plan, "--module-names"), None);
}

/// trellisbot review on #1514 and Prime2: Pyrefly itself names a dotted basename as a dotted
/// module, so two sources whose module paths meet would name one module. When exactly one of
/// them is importable it keeps the name; every other gets a unique name no import can spell,
/// which admission then excludes. Sources and their `.pyi` stubs are one module.
#[test]
fn pyrefly_module_names_never_alias_a_module() {
    let names = |files: &[(&str, &str)], paths: &[&str]| -> (Value, Value) {
        let (plan, rules) = planned_with_paths(
            ProducerName::Pyrefly,
            TrustProfile::Restricted,
            files,
            paths,
            &Overrides::default(),
        )
        .unwrap();
        let names = rules
            .generated
            .iter()
            .find(|file| file.path == settings::PYREFLY_MODULE_NAMES)
            .map_or(json!({}), |file| {
                serde_json::from_slice(&file.bytes).unwrap()
            });
        (names, plan)
    };
    let ambiguous = |names: &Value, path: &str| {
        names[path].as_str().is_some_and(|name| {
            name == crate::scip_raw::ambiguous_module_name(path) && name.contains('/')
        })
    };
    // `pkg/foo.bar.py` and the importable `pkg/foo/bar.py`: the importable one keeps it.
    let (found, _) = names(
        &[],
        &["pkg/foo.bar.py", "pkg/foo/bar.py", "pkg/foo/__init__.py"],
    );
    assert!(ambiguous(&found, "pkg/foo.bar.py"), "{found}");
    assert_eq!(found.as_object().unwrap().len(), 1, "{found}");
    // Neither importable: both get unique names, distinct from each other.
    let (found, _) = names(&[], &["a/b.c-d.py", "a/b/c-d.py"]);
    assert!(
        ambiguous(&found, "a/b.c-d.py") && ambiguous(&found, "a/b/c-d.py"),
        "{found}"
    );
    assert_ne!(found["a/b.c-d.py"], found["a/b/c-d.py"]);
    // A source and its stub are one module and share the dotted name; a module and a package
    // of one name are not.
    let (found, _) = names(
        &[],
        &[
            "x-y.py",
            "x-y.pyi",
            "z-w.py",
            "z-w/__init__.py",
            "q-r/s.py",
            "2024/report.py",
        ],
    );
    assert_eq!(found["x-y.py"], "x-y");
    assert_eq!(found["x-y.pyi"], "x-y");
    assert!(
        ambiguous(&found, "z-w.py") && ambiguous(&found, "z-w/__init__.py"),
        "{found}"
    );
    assert_eq!(found["q-r/s.py"], "q-r.s");
    assert_eq!(found["2024/report.py"], "2024.report");
    // A conventional src layout with nothing declared: a source there and one at the top with
    // the same path below it meet, so neither keeps the name; a source below `src` that the
    // convention does not root there is named from the checkout explicitly.
    let (found, _) = names(
        &[],
        &[
            "src/pkg/a.py",
            "pkg/a.py",
            "src/pkg/b.py",
            "src/__init__.py",
            "src/my-tool/x.py",
        ],
    );
    assert!(
        ambiguous(&found, "src/pkg/a.py") && ambiguous(&found, "pkg/a.py"),
        "{found}"
    );
    assert!(found.get("src/pkg/b.py").is_none(), "{found}");
    assert_eq!(found["src/__init__.py"], "src");
    assert_eq!(found["src/my-tool/x.py"], "src.my-tool.x");
    // Prime2 on #1514: a src layout (`src/keep.py`) with a dotted `src/foo.bar.py`, which
    // Pyrefly would name `foo.bar` from `src`, as it names `foo/bar.py`: it gets its path-bound
    // identity; `foo/bar.py` keeps its own name.
    let (found, _) = names(
        &[],
        &[
            "src/keep.py",
            "src/foo.bar.py",
            "foo/__init__.py",
            "foo/bar.py",
        ],
    );
    assert!(ambiguous(&found, "src/foo.bar.py"), "{found}");
    assert_eq!(found.as_object().unwrap().len(), 1, "{found}");
    // The path-bound identity is disjoint from every name a path gives: a hyphenated file named
    // like another source's identity gets its own, different name.
    let lookalike = crate::scip_raw::ambiguous_module_name("pkg/foo.bar.py").replace('/', "-");
    let lookalike_path = format!("{lookalike}.py");
    let (found, _) = names(
        &[],
        &[
            "pkg/foo.bar.py",
            "pkg/foo/bar.py",
            "pkg/foo/__init__.py",
            &lookalike_path,
        ],
    );
    assert!(ambiguous(&found, "pkg/foo.bar.py"), "{found}");
    assert_eq!(found[lookalike_path.as_str()], lookalike.as_str());
    assert_ne!(found["pkg/foo.bar.py"], found[lookalike_path.as_str()]);
    // Under a declared `src` root, a source there and one at the top with the same path below
    // it meet; neither is preferred, so neither keeps the name.
    let src = [(
        "pyproject.toml",
        "[tool.setuptools]\npackage-dir = { \"\" = \"src\" }\n",
    )];
    let (found, _) = names(&src, &["src/pkg/a.py", "pkg/a.py", "src/pkg/b.py"]);
    assert!(
        ambiguous(&found, "src/pkg/a.py") && ambiguous(&found, "pkg/a.py"),
        "{found}"
    );
    assert!(found.get("src/pkg/b.py").is_none(), "{found}");
}

/// #1506: the declared source roots that hold a requested source are passed to Pyrefly, longest
/// first, then the checkout root, with its own search-path heuristics off; in either profile.
#[test]
fn pyrefly_search_paths_are_the_declared_module_roots() {
    let pyproject = "[tool.uv.workspace]\nmembers = [\"plugins/x\", \"empty\"]\n\
                     [tool.setuptools]\npackage-dir = { \"\" = \"src\" }\n";
    for trust in [TrustProfile::Restricted, TrustProfile::Trusted] {
        let (plan, _) = planned_with_paths(
            ProducerName::Pyrefly,
            trust,
            &[("pyproject.toml", pyproject)],
            &["src/pkg/a.py", "plugins/x/m/b.py", "tools/c.py"],
            &Overrides::default(),
        )
        .unwrap();
        let argv: Vec<&str> = plan["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        let at = argv
            .iter()
            .position(|arg| *arg == "--disable-search-path-heuristics=true")
            .unwrap();
        assert_eq!(
            argv[at + 1..at + 7],
            [
                "--search-path",
                "plugins/x",
                "--search-path",
                "src",
                "--search-path",
                "."
            ],
            "{trust:?}"
        );
    }
    // No declared root: a conventional src layout's `src`, then the checkout root; with no
    // source there, the checkout root alone.
    let search_paths = |paths: &[&str]| -> Vec<String> {
        let (plan, _) = planned_with_paths(
            ProducerName::Pyrefly,
            TrustProfile::Restricted,
            &[("pyproject.toml", "[project]\nname = \"layout\"\n")],
            paths,
            &Overrides::default(),
        )
        .unwrap();
        let argv: Vec<&str> = plan["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        argv.windows(2)
            .filter(|pair| pair[0] == "--search-path")
            .map(|pair| pair[1].to_owned())
            .collect()
    };
    assert_eq!(
        search_paths(&["src/pkg/__init__.py", "src/pkg/a.py", "tools/x.py"]),
        ["src", "."]
    );
    assert_eq!(search_paths(&["src/mod.py"]), ["src", "."]);
    assert_eq!(
        search_paths(&["src/__init__.py", "src/my-tool/x.py"]),
        ["."]
    );
    assert_eq!(search_paths(&["pkg/a.py"]), ["."]);
}

// #1511: Angular-style project references and entry-only projects.

const ANGULAR_ROOT: &str = r#"{
  // JSONC, as the Angular CLI writes it.
  "compilerOptions": {"strict": true},
  "files": [],
  "references": [{"path": "./tsconfig.app.json"}, {"path": "./tsconfig.spec.json"}],
}"#;
const ANGULAR_APP: &str = r#"{
  "extends": "./tsconfig.json",
  "compilerOptions": {"outDir": "./out-tsc/app", "types": []},
  "files": ["src/main.ts"],
  "include": ["src/**/*.d.ts"],
}"#;
const ANGULAR_SPEC: &str = r#"{
  "extends": "./tsconfig.json",
  "include": ["src/**/*.spec.ts", "src/**/*.d.ts"],
}"#;

fn generated_json(rules: &Rules, path: &str) -> Option<Value> {
    rules
        .generated
        .iter()
        .find(|file| file.path == path && !file.default_only)
        .map(|file| serde_json::from_slice(&file.bytes).unwrap())
}

#[test]
fn angular_references_are_followed_and_an_entry_only_project_is_widened() {
    let files = [
        ("tsconfig.json", ANGULAR_ROOT),
        ("tsconfig.app.json", ANGULAR_APP),
        ("tsconfig.spec.json", ANGULAR_SPEC),
    ];
    let (plan, rules) =
        planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    assert_eq!(
        setting(&plan, "typescript.projectReferences")["value"],
        json!(["tsconfig.app.json", "tsconfig.spec.json"])
    );
    // The app project lists only its entry file, so the worktree gets a copy that also
    // includes every source under its directory; everything else in it is kept.
    let app = generated_json(&rules, "worktree/tsconfig.app.json").unwrap();
    assert_eq!(
        app,
        json!({
            "extends": "./tsconfig.json",
            "compilerOptions": {"outDir": "./out-tsc/app", "types": []},
            "files": ["src/main.ts"],
            "include": ["src/**/*.d.ts", "**/*"],
        })
    );
    // The solution-style root lists no files and the spec project includes by pattern: both
    // are used as they are.
    assert!(generated_json(&rules, "worktree/tsconfig.json").is_none());
    assert!(generated_json(&rules, "worktree/tsconfig.spec.json").is_none());
    let omitted = plan["inputs"]["omitted"].as_array().unwrap();
    assert_eq!(omitted.len(), 1, "{omitted:?}");
    assert_eq!(omitted[0]["path"], "tsconfig.app.json");
    assert!(
        omitted[0]["reason"]
            .as_str()
            .unwrap()
            .contains("lists entry files"),
        "{omitted:?}"
    );
    // The copy is part of the plan: editing the app config changes the hash.
    let mut edited = files;
    edited[1].1 = r#"{"files": ["src/other.ts"]}"#;
    let (changed, _) =
        planned(ProducerName::ScipTypescript, &edited, &Overrides::default()).unwrap();
    assert_ne!(plan["planSha256"], changed["planSha256"]);
}

#[test]
fn an_entry_only_root_is_widened_and_keeps_its_exclude() {
    let root = r#"{"compilerOptions": {"baseUrl": "./"}, "include": ["web/**/*.d.ts"], "files": ["web/main.ts"], "exclude": ["**/*.e2e.ts"]}"#;
    let (_, rules) = planned(
        ProducerName::ScipTypescript,
        &[("tsconfig.json", root)],
        &Overrides::default(),
    )
    .unwrap();
    let covered = generated_json(&rules, "worktree/tsconfig.json").unwrap();
    assert_eq!(covered["include"], json!(["web/**/*.d.ts", "**/*"]));
    assert_eq!(covered["exclude"], json!(["**/*.e2e.ts"]));
    assert_eq!(covered["files"], json!(["web/main.ts"]));
}

#[test]
fn an_inherited_include_is_rebased_into_the_widened_copy() {
    let files = [
        (
            "tsconfig.json",
            r#"{"files": [], "references": [{"path": "apps/web/tsconfig.app.json"}]}"#,
        ),
        (
            "tsconfig.base.json",
            r#"{"include": ["typings/**/*.d.ts", "${configDir}/env.d.ts"]}"#,
        ),
        (
            "apps/web/tsconfig.app.json",
            r#"{"extends": ["./tsconfig.mid", "../../tsconfig.base.json"], "files": ["src/main.ts"]}"#,
        ),
        // A later `extends` entry wins: the base's `include`, not this one's.
        ("apps/web/tsconfig.mid.json", r#"{"include": ["mid/**"]}"#),
    ];
    let (_, rules) = planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    let covered = generated_json(&rules, "worktree/apps/web/tsconfig.app.json").unwrap();
    assert_eq!(
        covered["include"],
        json!(["../../typings/**/*.d.ts", "${configDir}/env.d.ts", "**/*"])
    );
    // Nothing to inherit: only the widening pattern.
    let files = [
        (
            "tsconfig.json",
            r#"{"extends": "./tsconfig.base.json", "files": ["a.ts"]}"#,
        ),
        ("tsconfig.base.json", "{}"),
    ];
    let (_, rules) = planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    assert_eq!(
        generated_json(&rules, "worktree/tsconfig.json").unwrap()["include"],
        json!(["**/*"])
    );
}

#[test]
fn projects_that_list_no_entry_files_are_not_widened() {
    for root in [
        "{}",
        r#"{"files": []}"#,
        r#"{"include": ["src"]}"#,
        r#"{"files": null, "include": ["src"]}"#,
    ] {
        let (plan, rules) = planned(
            ProducerName::ScipTypescript,
            &[("tsconfig.json", root)],
            &Overrides::default(),
        )
        .unwrap();
        assert!(
            rules.generated.iter().all(|file| file.default_only),
            "{root}: {:?}",
            rules.generated
        );
        assert_eq!(plan["inputs"]["omitted"], json!([]), "{root}");
    }
    // A jsconfig.json project is read through the generated tsconfig and is left alone.
    let (_, rules) = planned(
        ProducerName::ScipTypescript,
        &[("jsconfig.json", r#"{"files": ["a.js"]}"#)],
        &Overrides::default(),
    )
    .unwrap();
    assert_eq!(
        generated_json(&rules, "worktree/tsconfig.json").unwrap(),
        serde_json::from_slice::<Value>(super::tsconfig::JSCONFIG_PROJECT).unwrap()
    );
}

#[test]
fn a_malformed_entry_project_is_a_typed_refusal() {
    for (files, expected) in [
        (
            vec![("tsconfig.json", r#"{"files": "a.ts"}"#)],
            "tsconfig.json: files is not an array",
        ),
        (
            vec![("tsconfig.json", r#"{"files": ["a.ts"], "include": "src"}"#)],
            "tsconfig.json: include is not an array of strings",
        ),
        (
            vec![
                (
                    "tsconfig.json",
                    r#"{"extends": "./tsconfig.a.json", "files": ["a.ts"]}"#,
                ),
                ("tsconfig.a.json", r#"{"extends": "./tsconfig.b.json"}"#),
                ("tsconfig.b.json", r#"{"extends": "./tsconfig.a.json"}"#),
            ],
            "extends itself",
        ),
    ] {
        let error = typescript_refusal(&files);
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

/// #1511 review (Prime2's repro): the root lists `root.ts` and references `app`, which extends
/// the root with `files: []`. Widening the root must not widen `app`: before, `app` inherited
/// no `include` and listed no files, so its copy sets `include: []` and its program stays
/// empty, instead of inheriting the root's `**/*`.
#[test]
fn widening_does_not_leak_through_extends() {
    let files = [
        (
            "tsconfig.json",
            r#"{"files": ["root.ts"], "references": [{"path": "./app"}]}"#,
        ),
        (
            "app/tsconfig.json",
            r#"{"extends": "../tsconfig.json", "files": []}"#,
        ),
    ];
    let (plan, rules) =
        planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    let root = generated_json(&rules, "worktree/tsconfig.json").unwrap();
    assert_eq!(root["include"], json!(["**/*"]));
    let app = generated_json(&rules, "worktree/app/tsconfig.json").unwrap();
    assert_eq!(
        app,
        json!({"extends": "../tsconfig.json", "files": [], "include": []})
    );
    let omitted: Vec<&str> = plan["inputs"]["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(omitted, ["app/tsconfig.json", "tsconfig.json"]);
}

/// A descendant of a widened config keeps the `include` it inherited, rebased; one with its own
/// `include`, or one whose base is not widened, is left alone.
#[test]
fn a_descendant_of_a_widened_config_keeps_its_include() {
    let root = r#"{"files": ["main.ts"], "include": ["typings/**/*.d.ts"], "references": [{"path": "./a"}, {"path": "./b"}, {"path": "./c"}]}"#;
    let files = [
        ("tsconfig.json", root),
        // Inherits the root's include, rebased.
        (
            "a/tsconfig.json",
            r#"{"extends": "../tsconfig.json", "files": []}"#,
        ),
        // No files or include of its own: it inherits both of the root's, so it keeps the
        // rebased include.
        ("b/tsconfig.json", r#"{"extends": "../tsconfig.json"}"#),
        // Its own include: untouched.
        (
            "c/tsconfig.json",
            r#"{"extends": "../tsconfig.json", "include": ["src"]}"#,
        ),
    ];
    let (_, rules) = planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    assert_eq!(
        generated_json(&rules, "worktree/tsconfig.json").unwrap()["include"],
        json!(["typings/**/*.d.ts", "**/*"])
    );
    for path in ["a", "b"] {
        assert_eq!(
            generated_json(&rules, &format!("worktree/{path}/tsconfig.json")).unwrap()["include"],
            json!(["../typings/**/*.d.ts"]),
            "{path}"
        );
    }
    assert!(generated_json(&rules, "worktree/c/tsconfig.json").is_none());

    // A base with neither files nor include, extended by a project with neither: the
    // project's include was TypeScript's default, and stays it.
    let files = [
        (
            "tsconfig.json",
            r#"{"extends": "./tsconfig.base.json", "files": ["main.ts"], "references": [{"path": "./d"}]}"#,
        ),
        ("tsconfig.base.json", r#"{"compilerOptions": {}}"#),
        ("d/tsconfig.json", r#"{"extends": "../tsconfig.base.json"}"#),
    ];
    let (_, rules) = planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    // The base is not a followed project, so it is not widened, and `d` is unchanged.
    assert!(generated_json(&rules, "worktree/d/tsconfig.json").is_none());
}

/// #1511 review (Prime2's repro): a root that extends a chain of 17 retained
/// `tsconfig.levelNN.json` files, which TypeScript 5.9.3 accepts, lists no entry files, so the
/// plan reads none of the chain and does not refuse it. A project whose chain does not reach a
/// widened config is not read either, even when another project is widened.
#[test]
fn an_unwidened_project_is_not_held_to_the_chain_bound() {
    let levels = super::tsconfig::MAX_CHAIN_FILES + 1;
    let mut owned: Vec<(String, String)> = (0..levels)
        .map(|n| {
            let text = if n + 1 < levels {
                format!(r#"{{"extends": "./tsconfig.level{:02}.json"}}"#, n + 1)
            } else {
                r#"{"compilerOptions": {"strict": true}}"#.to_owned()
            };
            (format!("tsconfig.level{n:02}.json"), text)
        })
        .collect();
    owned.push((
        "tsconfig.json".to_owned(),
        r#"{"extends": "./tsconfig.level00.json"}"#.to_owned(),
    ));
    let files: Vec<(&str, &str)> = owned
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let (plan, rules) =
        planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    assert!(rules.generated.iter().all(|file| file.default_only));
    assert_eq!(plan["inputs"]["omitted"], json!([]));

    // The same root, now referencing an entry-only app: the app is widened, and the root,
    // whose chain never reaches it, is still not read.
    owned.last_mut().unwrap().1 =
        r#"{"extends": "./tsconfig.level00.json", "references": [{"path": "./app"}]}"#.to_owned();
    owned.push((
        "app/tsconfig.json".to_owned(),
        r#"{"files": ["main.ts"]}"#.to_owned(),
    ));
    let files: Vec<(&str, &str)> = owned
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let (_, rules) = planned(ProducerName::ScipTypescript, &files, &Overrides::default()).unwrap();
    assert_eq!(
        generated_json(&rules, "worktree/app/tsconfig.json").unwrap()["include"],
        json!(["**/*"])
    );
    assert!(generated_json(&rules, "worktree/tsconfig.json").is_none());
    // A chain that does reach a widened config is still bounded: the descendant must be read.
    let mut reaching = owned.clone();
    reaching[levels - 1].1 = r#"{"extends": "./app/tsconfig.json"}"#.to_owned();
    let files: Vec<(&str, &str)> = reaching
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let error = typescript_refusal(&files);
    assert!(error.contains("reads more than 16 files"), "{error}");
}

/// #1510 (trellisbot P2): a toolchain in a comment or a string is not the build's. Only code
/// counts, through the shared lexical pass.
#[test]
fn a_toolchain_in_a_comment_or_string_does_not_count() {
    let releases = |text: &str, kotlin: bool| -> Vec<u32> {
        settings::toolchain_releases(text, kotlin)
            .into_iter()
            .collect()
    };
    // Prime2's probe: a commented 17 and an active 25.
    let probe = "// languageVersion = JavaLanguageVersion.of(17)\n\
                 java { toolchain { languageVersion = JavaLanguageVersion.of(25) } }\n";
    assert_eq!(releases(probe, false), [25]);
    assert_eq!(
        releases(
            "/*\n languageVersion = JavaLanguageVersion.of(17)\n*/\nJavaLanguageVersion.of(25)\n",
            false
        ),
        [25]
    );
    assert_eq!(
        releases(
            "def doc = '''\nJavaLanguageVersion.of(17)\n'''\nJavaLanguageVersion.of(25)\n",
            false
        ),
        [25]
    );
    assert_eq!(
        releases(
            "val doc = \"\"\"\nJavaLanguageVersion.of(17)\n\"\"\"\nJavaLanguageVersion.of(\"25\")\n",
            true
        ),
        [25]
    );
    assert_eq!(
        releases(
            "println \"JavaLanguageVersion.of(17)\"\nJavaLanguageVersion.of(25)",
            false
        ),
        [25]
    );
    // Kotlin block comments nest.
    assert_eq!(
        releases(
            "/* outer /* inner */ JavaLanguageVersion.of(17) */\nJavaLanguageVersion.of(25)",
            true
        ),
        [25]
    );
    // A `//` inside a string is not a comment.
    assert_eq!(
        releases(
            "val url = \"https://x\"; java { toolchain { languageVersion.set(JavaLanguageVersion.of(21)) } }",
            true
        ),
        [21]
    );
}

/// #1510: one entry budget covers every search for build inputs, so a huge empty tree under
/// `.mvn`, which the search for build files does not enter, still counts against it.
#[test]
fn a_deep_empty_tree_spends_the_shared_entry_budget() {
    let workspace = tempfile::tempdir().unwrap();
    let mut deep = workspace.path().join(".mvn");
    for n in 0..150 {
        deep = deep.join(format!("d{n}"));
    }
    std::fs::create_dir_all(&deep).unwrap();
    let error = settings::build_inputs_within(
        &mut Rules::default(),
        JavaBuildTool::Maven,
        workspace.path(),
        100,
    )
    .unwrap_err()
    .to_string();
    assert!(error.starts_with(CONFIG_UNRESOLVED), "{error}");
    assert!(
        error.contains("entries to search for build inputs"),
        "{error}"
    );
    // The same tree within a larger budget supplies nothing and passes.
    settings::build_inputs_within(
        &mut Rules::default(),
        JavaBuildTool::Maven,
        workspace.path(),
        1000,
    )
    .unwrap();
}

/// #1510 (supervisor ruling): in a Groovy script any `/` in code, outside comments and ordinary
/// strings, makes the script uncertain, so no toolchain is inferred at all: slashy and
/// dollar-slashy strings are not parsed, and division is treated the same way.
#[test]
fn a_groovy_slash_in_code_disables_the_toolchain() {
    let releases = |text: &str| -> Vec<u32> {
        settings::toolchain_releases(text, false)
            .into_iter()
            .collect()
    };
    let active = "java { toolchain { languageVersion = JavaLanguageVersion.of(25) } }\n";
    for prefix in [
        // Prime2's probes: a dollar-slashy and a slashy string holding a toolchain.
        "def sample = $/\nJavaLanguageVersion.of(17)\n/$\n",
        "def sample = /\nJavaLanguageVersion.of(17)\n/\n",
        // A comment before a slashy string, `return` before one, and an escaped dollar-slashy
        // close.
        "def x = /* note */ /\nJavaLanguageVersion.of(17)\nend/\n",
        "def f() { return /\nJavaLanguageVersion.of(17)\nend/ }\n",
        "def s = $/ a $/$ JavaLanguageVersion.of(17) /$\n",
        // Prime2: `$//` and `$/*` open dollar-slashy strings, not comments.
        "def x = $//\nbuildDir = 'unused'\nJavaLanguageVersion.of(17)\nend'/$\n",
        "def x = $/* text */\nbuildDir = 'unused'\nJavaLanguageVersion.of(17)\nend'/$\n",
        // Division, intentionally uncertain too.
        "def half = total / 2\n",
    ] {
        assert!(
            releases(&format!("{prefix}{active}")).is_empty(),
            "{prefix}"
        );
    }
    // Slashes in comments and ordinary strings are not code.
    assert_eq!(
        releases(&format!(
            "// a/b\n/* c/d */\ndef p = 'e/f' + \"g/h\" + '''i/j'''\n{active}"
        )),
        [25]
    );
    // Kotlin has no slashy strings: its division is code.
    assert_eq!(
        settings::toolchain_releases("val x = 4 / 2\nJavaLanguageVersion.of(21)", true)
            .into_iter()
            .collect::<Vec<_>>(),
        [21]
    );
    // An uncertain root build file sets no toolchain, so JAVA_HOME or the PATH runs the build.
    let slashy = format!("def sample = /\nJavaLanguageVersion.of(17)\n/\n{active}");
    let (settings, _) = java_in(&[("build.gradle", slashy.as_str())], &[]).unwrap();
    assert_eq!(
        named(&settings, settings::JAVA_TOOLCHAIN).value,
        Value::Null
    );
}
