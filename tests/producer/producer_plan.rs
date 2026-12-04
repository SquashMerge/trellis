//! `trellis producer plan` and `producer status`: every inspectable field, a
//! stable hash, the refusal of restricted rust-analyzer, and no execution.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{fs, path::Path, process::Output};

use crate::support;
use support::{Checkout, fake_npm_install, pinned_version, start_checkout, stub_env, tripwire_dir};

const PRODUCERS: [&str; 4] = [
    "scip-java",
    "scip-typescript",
    "scip-python",
    "rust-analyzer",
];

fn sources(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.js"), "export const a = 1;\n").unwrap();
    fs::write(root.join("package.json"), "{\"name\":\"fixture\"}\n").unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"fixture\"\n",
    )
    .unwrap();
    fs::write(root.join("build.gradle"), "// build\n").unwrap();
}

fn with_path(checkout: &Checkout, dirs: &[&Path], args: &[&str]) -> Output {
    let path = dirs
        .iter()
        .map(|dir| dir.display().to_string())
        .chain(["/usr/bin".to_owned(), "/bin".to_owned()])
        .collect::<Vec<_>>()
        .join(":");
    checkout
        .cli()
        .env("PATH", path)
        .args(args)
        .arg("--workspace")
        .arg(&checkout.root)
        .output()
        .unwrap()
}

#[track_caller]
fn json_out(output: &Output) -> Value {
    crate::child::cli_json(output, "producer CLI")
}

fn stderr(output: &Output) -> String {
    assert!(!output.status.success());
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn plan(checkout: &Checkout, dirs: &[&Path], producer: &str, trust: &str) -> Output {
    with_path(
        checkout,
        dirs,
        &["producer", "plan", "--producer", producer, "--trust", trust],
    )
}

#[test]
fn plan_lists_every_inspectable_field() {
    let tmp = tempfile::tempdir().unwrap();
    let ts = fake_npm_install(
        &tmp.path().join("ts"),
        "scip-typescript",
        &pinned_version("scip-typescript"),
    );
    let py = fake_npm_install(
        &tmp.path().join("py"),
        "scip-python",
        &pinned_version("scip-python"),
    );
    let checkout = start_checkout(sources, &[]);

    let plan_ts = json_out(&plan(&checkout, &[&ts], "scip-typescript", "restricted"));
    assert_eq!(plan_ts["producer"]["name"], "scip-typescript");
    assert_eq!(
        plan_ts["producer"]["languages"],
        json!(["javascript", "typescript"])
    );
    assert_eq!(
        plan_ts["producer"]["version"],
        pinned_version("scip-typescript")
    );
    assert_eq!(plan_ts["producer"]["positionEncoding"], "utf16");
    assert_eq!(
        plan_ts["producer"]["verification"]["method"],
        "packageManifestVersion"
    );
    assert_eq!(plan_ts["producer"]["verification"]["result"], "verified");
    assert_eq!(plan_ts["trustProfile"], "restricted");
    assert_eq!(plan_ts["workspace"], checkout.root.to_str().unwrap());
    let hash = plan_ts["planSha256"].as_str().unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    let argv = plan_ts["command"]["argv"].as_array().unwrap();
    assert!(argv[0].as_str().unwrap().ends_with("/node"));
    // #652: the plan generates an ES2022 tsconfig in the run's worktree instead of
    // `--infer-tsconfig`, whose ES5 default target drops ES2015+ identifiers.
    assert!(!argv.contains(&json!("--infer-tsconfig")), "{argv:?}");
    let generated = plan_ts["inputs"]["generatedConfig"].as_array().unwrap();
    assert_eq!(generated.len(), 1, "{generated:?}");
    assert_eq!(generated[0]["path"], "worktree/tsconfig.json");
    let cwd = plan_ts["command"]["cwd"].as_str().unwrap();
    assert!(cwd.ends_with("/runs/{runId}/worktree"), "{cwd}");
    assert!(
        plan_ts["command"]["env"]["PATH"]
            .as_str()
            .unwrap()
            .ends_with(":/usr/bin:/bin")
    );
    let runtime = plan_ts["runtimeExecutables"].as_array().unwrap();
    assert_eq!(runtime[0]["name"], "node");
    assert_eq!(runtime[0]["generation"], "runtime");
    assert_eq!(plan_ts["generation"]["runtime"][0]["name"], "node");
    assert!(
        plan_ts["generation"]["observed"]
            .as_array()
            .unwrap()
            .contains(&json!("runtime"))
    );
    let inputs = &plan_ts["inputs"];
    assert!(
        inputs["sourceRevision"]
            .as_str()
            .unwrap()
            .starts_with("revision:v2:")
    );
    assert_eq!(inputs["sourceManifestHash"].as_str().unwrap().len(), 64);
    assert_eq!(
        inputs["documents"]["requestedLanguages"],
        json!(["javascript", "typescript"])
    );
    assert_eq!(inputs["documents"]["requested"], 1);
    assert!(
        inputs["config"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "package.json")
    );
    assert!(inputs["omitted"].as_array().unwrap().is_empty());
    for key in [
        "network",
        "packageManager",
        "javaBuildLogic",
        "annotationProcessors",
        "javascriptLifecycleScripts",
        "rustBuildScripts",
        "rustProcMacros",
        "pythonEnvironmentInspection",
    ] {
        for field in ["decision", "enforcement", "detail"] {
            assert!(plan_ts["policy"][key][field].is_string(), "{key}.{field}");
        }
    }
    assert_eq!(
        plan_ts["policy"]["javascriptLifecycleScripts"]["decision"],
        "deny"
    );
    assert_eq!(plan_ts["limits"]["memoryEnforcement"], "sampled");
    assert_eq!(plan_ts["limits"]["timeoutSecs"], 1800);
    assert_eq!(plan_ts["output"]["artifact"], "out/index.scip");

    let restricted = json_out(&plan(&checkout, &[&py], "scip-python", "restricted"));
    let omitted = restricted["inputs"]["omitted"].as_array().unwrap();
    assert_eq!(omitted.len(), 1);
    assert_eq!(omitted[0]["path"], "pyproject.toml");
    assert_eq!(
        restricted["inputs"]["generatedConfig"][0]["path"],
        "producer-config/environment.json"
    );
    assert_eq!(
        restricted["policy"]["pythonEnvironmentInspection"]["decision"],
        "deny"
    );
    assert_eq!(
        restricted["policy"]["pythonEnvironmentInspection"]["enforcement"],
        "structural"
    );

    let trusted = json_out(&plan(&checkout, &[&py], "scip-python", "trusted"));
    assert_eq!(
        trusted["policy"]["pythonEnvironmentInspection"]["decision"],
        "allow"
    );
    assert!(trusted["inputs"]["omitted"].as_array().unwrap().is_empty());
    // #717: only the trusted plan reads the project name from pyproject.toml.
    let name = |plan: &Value| plan["settings"][0].clone();
    assert_eq!(name(&trusted)["name"], "python.projectName");
    assert_eq!(name(&trusted)["value"], "fixture");
    assert_eq!(name(&trusted)["source"], "project");
    assert_eq!(name(&restricted)["value"], "trellis-workspace");
    assert_eq!(name(&restricted)["source"], "default");

    let overridden = json_out(&with_path(
        &checkout,
        &[&py],
        &[
            "producer",
            "plan",
            "--producer",
            "scip-python",
            "--python-project-name",
            "given",
        ],
    ));
    assert_eq!(name(&overridden)["value"], "given");
    assert_eq!(name(&overridden)["source"], "override");
    for wrong in [
        &["--python-project-version", "not a version"][..],
        &["--java-build-tool", "gradle"][..],
    ] {
        let error = stderr(&with_path(
            &checkout,
            &[&py],
            &[
                &["producer", "plan", "--producer", "scip-python"][..],
                wrong,
            ]
            .concat(),
        ));
        assert!(error.contains("invalid_request"), "{wrong:?}: {error}");
    }
}

/// #1511: an Angular-shaped checkout. Capture retains `tsconfig.app.json` and
/// `tsconfig.spec.json`, the plan follows the root's references to them and widens the app
/// project, which lists only its entry file, with a generated copy.
#[test]
fn angular_project_configs_are_captured_followed_and_widened() {
    let tmp = tempfile::tempdir().unwrap();
    let ts = fake_npm_install(
        &tmp.path().join("ts"),
        "scip-typescript",
        &pinned_version("scip-typescript"),
    );
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript-angular");
    let checkout = start_checkout(|root| crate::real::copy_tree(&fixture, root), &[]);
    let plan = json_out(&plan(&checkout, &[&ts], "scip-typescript", "restricted"));
    let paths = |key: &str| -> Vec<String> {
        plan["inputs"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let config = paths("config");
    assert!(config.contains(&"tsconfig.json".to_owned()), "{config:?}");
    assert!(
        config.contains(&"tsconfig.spec.json".to_owned()),
        "{config:?}"
    );
    // The app config is replaced by its widened copy.
    assert!(
        !config.contains(&"tsconfig.app.json".to_owned()),
        "{config:?}"
    );
    assert_eq!(paths("omitted"), ["tsconfig.app.json"]);
    assert_eq!(paths("generatedConfig"), ["worktree/tsconfig.app.json"]);
    let references = plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["name"] == "typescript.projectReferences")
        .unwrap();
    assert_eq!(
        references["value"],
        json!(["tsconfig.app.json", "tsconfig.spec.json"])
    );
    assert_eq!(
        references["from"]
            .as_array()
            .unwrap()
            .iter()
            .map(|origin| origin["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["tsconfig.json", "tsconfig.app.json", "tsconfig.spec.json"]
    );
}

/// #799: a root `tsconfig.json` whose `extends` names an npm package. The plan supplies the
/// package's config from the checkout's `node_modules`, falls back to the generated tsconfig
/// when the package is absent, and refuses with a typed error naming the `extends` otherwise,
/// for both `plan` and `run`.
#[test]
fn tsconfig_package_extends_is_supplied_replaced_or_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let ts = fake_npm_install(
        &tmp.path().join("ts"),
        "scip-typescript",
        &pinned_version("scip-typescript"),
    );
    let checkout = start_checkout(
        |root| {
            sources(root);
            fs::write(
                root.join("tsconfig.json"),
                "{\n  // JSONC\n  \"extends\": \"@acme/tsconfig\",\n  \"include\": [\"src\"],\n}\n",
            )
            .unwrap();
        },
        &[],
    );
    let paths = |plan: &Value, key: &str| -> Vec<String> {
        plan["inputs"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap().to_owned())
            .collect()
    };

    // Absent: the generated tsconfig replaces the repo's, and the plan says so.
    let fallback = json_out(&plan(&checkout, &[&ts], "scip-typescript", "restricted"));
    assert_eq!(
        paths(&fallback, "generatedConfig"),
        ["worktree/tsconfig.json"]
    );
    let omitted = &fallback["inputs"]["omitted"][0];
    assert_eq!(omitted["path"], "tsconfig.json");
    let reason = omitted["reason"].as_str().unwrap();
    assert!(reason.contains("@acme/tsconfig"), "{reason}");
    assert!(
        reason.contains("generated tsconfig.json replaces it"),
        "{reason}"
    );
    assert!(!paths(&fallback, "config").contains(&"tsconfig.json".to_owned()));

    // Present: the package's config is supplied and the root's `extends` rewritten.
    let package = checkout.root.join("node_modules/@acme/tsconfig");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("tsconfig.json"),
        "{\"compilerOptions\":{\"strict\":true}}",
    )
    .unwrap();
    let supplied = json_out(&plan(&checkout, &[&ts], "scip-typescript", "restricted"));
    assert_eq!(
        paths(&supplied, "generatedConfig"),
        [
            "worktree/tsconfig.json",
            "worktree/node_modules/@acme/tsconfig/tsconfig.json"
        ]
    );
    assert_eq!(supplied["inputs"]["omitted"][0]["path"], "tsconfig.json");
    assert_ne!(supplied["planSha256"], fallback["planSha256"]);

    // A supplied file's change changes the plan.
    fs::write(package.join("tsconfig.json"), "{\"compilerOptions\":{}}").unwrap();
    let changed = json_out(&plan(&checkout, &[&ts], "scip-typescript", "restricted"));
    assert_ne!(changed["planSha256"], supplied["planSha256"]);

    // Present but unusable: a typed refusal naming the `extends`, never `producer_failed`.
    fs::write(package.join("tsconfig.json"), "{ not json").unwrap();
    let refused = stderr(&plan(&checkout, &[&ts], "scip-typescript", "restricted"));
    assert!(refused.contains("producer_config_unresolved"), "{refused}");
    assert!(refused.contains("extends \"@acme/tsconfig\""), "{refused}");
    let hash = changed["planSha256"].as_str().unwrap();
    let run = stderr(&with_path(
        &checkout,
        &[&ts],
        &[
            "producer",
            "run",
            "--producer",
            "scip-typescript",
            "--trust",
            "restricted",
            "--plan-sha256",
            hash,
        ],
    ));
    assert!(run.contains("producer_config_unresolved"), "{run}");
    assert!(!run.contains("producer_failed"), "{run}");
}

/// #717: the plan reads the project's own settings (a root `jsconfig.json` here), lists them
/// with their source, and a `producer plan`/`run` flag replaces them. The run must repeat the
/// override: a run without it is a different plan.
#[test]
fn project_settings_and_their_override_reach_plan_and_run() {
    let tmp = tempfile::tempdir().unwrap();
    let ts = fake_npm_install(
        &tmp.path().join("ts"),
        "scip-typescript",
        &pinned_version("scip-typescript"),
    );
    let checkout = start_checkout(
        |root| {
            sources(root);
            fs::write(root.join("jsconfig.json"), "{\"compilerOptions\":{}}\n").unwrap();
        },
        &[],
    );
    let base = ["producer", "plan", "--producer", "scip-typescript"];
    let derived = json_out(&with_path(&checkout, &[&ts], &base));
    let setting = &derived["settings"][0];
    assert_eq!(setting["name"], "typescript.project");
    assert_eq!(setting["value"], "jsconfig.json");
    assert_eq!(setting["source"], "project");
    assert_eq!(setting["from"][0]["path"], "jsconfig.json");

    let overridden = json_out(&with_path(
        &checkout,
        &[&ts],
        &[&base[..], &["--ts-project", "generated"]].concat(),
    ));
    assert_eq!(overridden["settings"][0]["value"], "generated");
    assert_eq!(overridden["settings"][0]["source"], "override");
    assert_ne!(overridden["planSha256"], derived["planSha256"]);

    let run = stderr(&with_path(
        &checkout,
        &[&ts],
        &[
            "producer",
            "run",
            "--producer",
            "scip-typescript",
            "--plan-sha256",
            overridden["planSha256"].as_str().unwrap(),
        ],
    ));
    assert!(run.contains("plan_changed"), "{run}");

    let wrong = stderr(&with_path(
        &checkout,
        &[&ts],
        &[&base[..], &["--cargo-features", "x"]].concat(),
    ));
    assert!(wrong.contains("invalid_request"), "{wrong}");
}

#[test]
fn plan_and_status_execute_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (tripwire, marker) = tripwire_dir(tmp.path());
    let stub_marker = tmp.path().join("stub.marker");
    let envs = stub_env(
        tmp.path(),
        &json!({"marker": stub_marker, "emit": tmp.path().join("none.scip")}),
    );
    let checkout = start_checkout(sources, &envs);
    let producer_state = support::state_dir(&checkout);
    let before = support::workspace_tree_digest(&producer_state);
    let cli = |args: &[&str]| {
        let mut command = checkout.cli();
        for (key, value) in &envs {
            command.env(key, value);
        }
        command
            .env("PATH", format!("{}:/usr/bin:/bin", tripwire.display()))
            .args(args)
            .arg("--workspace")
            .arg(&checkout.root)
            .output()
            .unwrap()
    };
    for producer in PRODUCERS.iter().chain(&["trellis-synthetic-scip"]) {
        for trust in ["restricted", "trusted"] {
            let output = cli(&["producer", "plan", "--producer", producer, "--trust", trust]);
            if *producer == "trellis-synthetic-scip" {
                assert_eq!(json_out(&output)["producer"]["name"], *producer);
            } else if output.status.success() {
                // A host that really has the producer installed plans it; the
                // tripwire scripts shadow only the launchers and runtimes.
                assert_eq!(json_out(&output)["trustProfile"], trust);
            } else {
                let error = String::from_utf8_lossy(&output.stderr);
                assert!(
                    error.contains("producer_unavailable") || error.contains("profile_unsupported"),
                    "{error}"
                );
            }
        }
    }
    let status = json_out(&cli(&["producer", "status"]));
    assert!(status["activeRun"].is_null());
    for producer in status["producers"].as_array().unwrap() {
        assert!(producer["lastRun"].is_null());
    }
    assert!(!marker.exists(), "a tripwire script ran");
    assert!(!stub_marker.exists(), "the stub ran");
    assert_eq!(
        support::workspace_tree_digest(&producer_state),
        before,
        "planning or status changed producer state"
    );
}

#[test]
fn rust_analyzer_restricted_plan_is_profile_unsupported() {
    let checkout = start_checkout(sources, &[]);
    let output = plan(&checkout, &[], "rust-analyzer", "restricted");
    assert!(stderr(&output).contains("profile_unsupported"));
}

#[test]
fn plan_is_stable_until_basis_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let envs = stub_env(tmp.path(), &json!({"exit": 0}));
    let checkout = start_checkout(sources, &envs);
    let first = json_out(&plan(
        &checkout,
        &[],
        "trellis-synthetic-scip",
        "restricted",
    ));
    let second = json_out(&plan(
        &checkout,
        &[],
        "trellis-synthetic-scip",
        "restricted",
    ));
    assert_eq!(first, second);

    fs::write(checkout.root.join("src/a.js"), "export const a = 2;\n").unwrap();
    let index = checkout
        .cli()
        .args(["index", "--workspace"])
        .arg(&checkout.root)
        .output()
        .unwrap();
    crate::child::assert_cli_success(&index, "index");
    let third = json_out(&plan(
        &checkout,
        &[],
        "trellis-synthetic-scip",
        "restricted",
    ));
    assert_ne!(third["planSha256"], first["planSha256"]);
    assert_ne!(
        third["inputs"]["sourceRevision"],
        first["inputs"]["sourceRevision"]
    );
}

#[test]
fn status_reports_detection_and_imported_only() {
    let tmp = tempfile::tempdir().unwrap();
    let ts = fake_npm_install(
        tmp.path(),
        "scip-typescript",
        &pinned_version("scip-typescript"),
    );
    let checkout = start_checkout(sources, &[]);
    let status = json_out(&with_path(&checkout, &[&ts], &["producer", "status"]));
    assert!(
        status["head"]["sourceRevision"]
            .as_str()
            .unwrap()
            .starts_with("revision:v2:")
    );
    assert!(status["activeRun"].is_null());
    let producers = status["producers"].as_array().unwrap();
    let by_name = |name: &str| producers.iter().find(|p| p["name"] == name).unwrap();
    for name in PRODUCERS {
        let producer = by_name(name);
        assert_eq!(producer["mode"], "importedOnly");
        assert!(producer["lastRun"].is_null());
        assert!(producer["pickup"].is_null());
    }
    assert_eq!(
        by_name("scip-typescript")["detection"]["result"],
        "available"
    );
    assert_eq!(
        by_name("scip-typescript")["trustProfiles"]["trusted"]["result"],
        "available"
    );
    assert_eq!(by_name("scip-java")["detection"]["result"], "unavailable");
    assert!(by_name("scip-java")["detection"]["reason"].is_string());
    let rust = by_name("rust-analyzer");
    assert_eq!(
        rust["trustProfiles"]["restricted"]["result"],
        "profile_unsupported"
    );
}

#[test]
fn trusted_java_and_rust_plans_declare_downloads_and_caches() {
    use std::path::PathBuf;
    use trellis::producer::{
        ProducerName, TrustProfile,
        detect::{Declared, Environment, Exe, Resolution, Verification},
        plan::{Basis, LimitsRequest, Parts, build},
        profiles::{Row, Target},
    };
    let environment = Environment {
        path: "/usr/bin".into(),
        home: "/home/u".into(),
        rustup_home: Some("/home/u/.rustup".into()),
        cargo_home: Some("/home/u/.cargo".into()),
        coursier_cache: Some("/home/u/coursier/v1".into()),
        coursier_archive_cache: Some("/home/u/coursier/arc".into()),
    };
    let declared = Declared::new(&environment).unwrap();
    let exe = |path: &str| Exe {
        path: PathBuf::from(path),
        sha256: "0".repeat(64),
        dir: PathBuf::from(path).parent().unwrap().to_path_buf(),
    };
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
        inputs: Default::default(),
    };
    let planned = |producer: ProducerName, resolution: Resolution| {
        let pin = trellis::scip_admission::pinned_producer_by_id(producer.as_str()).unwrap();
        let row = Row {
            target: Target::Real(producer),
            trust: TrustProfile::Trusted,
        };
        build(&Parts {
            workspace: "/w",
            row,
            pin: &pin,
            resolution: &resolution,
            declared: &declared,
            stub: None,
            basis: &basis,
            rules: &trellis::producer::profiles::rules(&row),
            settings: &[],
            limits: LimitsRequest {
                timeout_secs: 60,
                memory_mib: 1024,
            },
            run_dir: "/state/runs/{runId}",
        })
    };
    let resolution = |java: bool| Resolution {
        launcher: PathBuf::from("/bin/launcher"),
        verification: Verification {
            method: "executableSha256",
            observed: "0".repeat(64),
        },
        node: None,
        java: java.then(|| exe("/jdk/bin/java")),
        java_home: None,
        rustup: (!java).then(|| exe("/bin/rustup")),
        python3: None,
    };

    let java = planned(ProducerName::ScipJava, resolution(true));
    assert_eq!(java["policy"]["network"]["decision"], "allow");
    assert!(
        java["policy"]["network"]["detail"]
            .as_str()
            .unwrap()
            .contains("download")
    );
    let caches = java["inputs"]["declaredCaches"].as_array().unwrap();
    let named = |name: &str| caches.iter().find(|c| c["name"] == name).unwrap()["path"].clone();
    assert_eq!(named("COURSIER_CACHE"), "/home/u/coursier/v1");
    assert_eq!(named("COURSIER_ARCHIVE_CACHE"), "/home/u/coursier/arc");

    let rust = planned(ProducerName::RustAnalyzer, resolution(false));
    assert_eq!(rust["policy"]["network"]["decision"], "allow");
    assert!(
        rust["policy"]["network"]["detail"]
            .as_str()
            .unwrap()
            .contains("download")
    );
    let caches = rust["inputs"]["declaredCaches"].as_array().unwrap();
    let named = |name: &str| caches.iter().find(|c| c["name"] == name).unwrap()["path"].clone();
    assert_eq!(named("RUSTUP_HOME"), "/home/u/.rustup");
    assert_eq!(named("CARGO_HOME"), "/home/u/.cargo");
}
