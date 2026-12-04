use super::detect::{Declared, Environment, Exe, Resolution, SitePackages, Verification};
use super::plan::{self, Basis, LimitsRequest, Parts, PlanRequest, Prepared};
use super::profiles::{self, Target};
use super::worktree::{RetainedInputs, RootInput};
use super::{ProducerName, TrustProfile};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn basis(revision: &str) -> Basis {
    Basis {
        source_set_id: "source-set:v1:root".into(),
        root_id: "root".into(),
        source_revision: revision.into(),
        source_manifest_hash: "1".repeat(64),
        toolchain_hash: "2".repeat(64),
        config_hash: "3".repeat(64),
        dependency_hash: "4".repeat(64),
        documents: 3,
        requested_documents: 2,
        requested_paths: vec!["pkg/a.py".into(), "pkg/b.py".into()],
        inputs: RetainedInputs {
            config: vec![RootInput {
                path: "pyproject.toml".into(),
                bytes: b"[project]".to_vec(),
            }],
            dependencies: vec![],
        },
    }
}

fn build(revision: &str, trust: TrustProfile) -> Value {
    build_for(ProducerName::Pyrefly, revision, trust, 8192)
}

fn build_for(
    producer: ProducerName,
    revision: &str,
    trust: TrustProfile,
    memory_mib: u64,
) -> Value {
    let row = profiles::row(Target::Real(producer), trust).unwrap();
    let pin = row.target.pin().unwrap();
    let node = Exe {
        path: PathBuf::from("/n/node"),
        sha256: "5".repeat(64),
        dir: PathBuf::from("/n"),
    };
    // Pyrefly is one executable; the trusted profile names its python3's site-packages.
    let pyrefly = producer == ProducerName::Pyrefly;
    let resolution = Resolution {
        launcher: PathBuf::from(if pyrefly { "/b/pyrefly" } else { "/n/main.js" }),
        verification: Verification {
            method: if pyrefly {
                "executableSha256"
            } else {
                "packageManifestVersion"
            },
            observed: pin.version.clone(),
        },
        node: (!pyrefly).then(|| node.clone()),
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: Some(Exe {
            path: PathBuf::from("/p/python3"),
            sha256: "6".repeat(64),
            dir: PathBuf::from("/p"),
        }),
        site_packages: pyrefly.then(|| SitePackages {
            path: PathBuf::from("/v/lib/python3.12/site-packages"),
            python_version: "3.12".into(),
        }),
    };
    let declared = Declared::new(&Environment {
        path: "/n".into(),
        home: "/h".into(),
        ..Environment::default()
    })
    .unwrap();
    plan::build(&Parts {
        workspace: "/w",
        row,
        pin: &pin,
        resolution: &resolution,
        declared: &declared,
        stub: None,
        basis: &basis(revision),
        rules: &profiles::rules(&row),
        settings: &[],
        limits: LimitsRequest {
            timeout_secs: 1800,
            memory_mib,
        },
        run_dir: "/state/runs/{runId}",
    })
}

/// The same value with every object's keys inserted in reverse order.
fn reversed(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .rev()
                .map(|(k, v)| (k.clone(), reversed(v)))
                .collect(),
        ),
        Value::Array(items) => items.iter().map(reversed).collect(),
        other => other.clone(),
    }
}

/// A producer run admits exactly what batch import admits, so a run past the old cap imports.
#[test]
fn run_artifact_bound_is_the_batch_artifact_limit() {
    assert_eq!(
        super::exec::Limits::default().artifact_bytes,
        crate::semantic_batch::limits::BatchLimits::PRODUCTION.artifact_bytes
    );
}

#[test]
fn plan_hash_is_canonical_and_stable() {
    let plan = build("revision:v2:a", TrustProfile::Restricted);
    let hash = plan::plan_sha256(&plan);
    assert_eq!(hash.len(), 64);
    assert_eq!(
        hash,
        plan::plan_sha256(&build("revision:v2:a", TrustProfile::Restricted))
    );
    assert_eq!(hash, plan::plan_sha256(&reversed(&plan)));
    assert_eq!(
        hash,
        hex::encode(Sha256::digest(crate::native_ids::canonical(&plan)))
    );

    let hashed = plan::with_hash(plan.clone());
    assert_eq!(hashed["planSha256"], json!(hash));
    let mut without = hashed.clone();
    without.as_object_mut().unwrap().remove("planSha256");
    assert_eq!(without, plan);

    assert_ne!(
        hash,
        plan::plan_sha256(&build("revision:v2:b", TrustProfile::Restricted))
    );
    assert_ne!(
        hash,
        plan::plan_sha256(&build("revision:v2:a", TrustProfile::Trusted))
    );
}

/// Node-launched producers get a V8 old-space limit of 80% of the memory bound, floored at
/// Node's 4096 MiB default, as node's first argument; it is in the plan and its hash (#957).
#[test]
fn node_producers_size_the_v8_heap_from_the_memory_bound() {
    for producer in [ProducerName::ScipTypescript] {
        for (memory_mib, heap) in [(8192, 6553), (16384, 13107), (1024, 4096), (64, 4096)] {
            let plan = build_for(producer, "revision:v2:a", TrustProfile::Trusted, memory_mib);
            let argv = plan["command"]["argv"].as_array().unwrap();
            assert_eq!(argv[0], "/n/node");
            assert_eq!(
                argv[1],
                format!("--max-old-space-size={heap}"),
                "{producer:?}"
            );
            assert_eq!(argv[2], "/n/main.js");
            assert!(plan["command"]["env"].get("NODE_OPTIONS").is_none());
            let mut without = plan.clone();
            without["command"]["argv"].as_array_mut().unwrap().remove(1);
            assert_ne!(plan::plan_sha256(&plan), plan::plan_sha256(&without));
        }
    }
}

#[test]
fn plan_shows_the_generation_table_and_omissions() {
    let plan = build("revision:v2:a", TrustProfile::Restricted);
    assert_eq!(plan["generation"]["runtime"], json!([]));
    assert_eq!(plan["generation"]["trustProfile"], "restricted");
    assert_eq!(plan["inputs"]["omitted"][0]["path"], "pyproject.toml");
    assert!(plan["inputs"]["config"].as_array().unwrap().is_empty());
    // The omitted pyproject.toml is replaced by the generated one Pyrefly is configured by.
    assert_eq!(
        plan["inputs"]["generatedConfig"][0]["path"],
        "worktree/pyproject.toml"
    );
    assert_eq!(plan["command"]["cwd"], "/state/runs/{runId}/worktree");
    assert_eq!(plan["command"]["env"]["PATH"], "/state/runs/{runId}/bin");
    let trusted = build("revision:v2:a", TrustProfile::Trusted);
    assert_eq!(trusted["command"]["env"]["PATH"], "/usr/bin:/bin");
    // The checkout's pyproject.toml configures the trusted run: nothing is generated.
    assert_eq!(trusted["inputs"]["generatedConfig"], json!([]));
    let argv = trusted["command"]["argv"].as_array().unwrap();
    let site = argv
        .iter()
        .position(|arg| arg == "--site-package-path")
        .unwrap();
    assert_eq!(argv[site + 1], "/v/lib/python3.12/site-packages");
    let names: Vec<_> = trusted["runtimeExecutables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["name"].as_str().unwrap(),
                e["generation"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(names, [("python3", "notClaimed")]);
}

fn request(patch: impl FnOnce(&mut Value)) -> Result<PlanRequest, anyhow::Error> {
    let mut value = json!({
        "version": 1,
        "producer": "scip-java",
        "trustProfile": "restricted",
        "limits": {"timeoutSecs": 1800, "memoryMiB": 8192},
        "executable": null,
        "environment": {"PATH": "/usr/bin", "HOME": "/h"},
    });
    patch(&mut value);
    PlanRequest::parse(&value)
}

#[test]
fn plan_request_is_closed_and_bounded() {
    assert!(request(|_| {}).is_ok());
    for patch in [
        (|v: &mut Value| v["extra"] = json!(1)) as fn(&mut Value),
        |v| v["version"] = json!(2),
        |v| v["limits"]["timeoutSecs"] = json!(0),
        |v| v["limits"]["timeoutSecs"] = json!(14401),
        |v| v["limits"]["memoryMiB"] = json!(63),
        |v| v["executable"] = json!("relative/path"),
        |v| v["trustProfile"] = json!("root"),
        |v| v["environment"]["HOME"] = json!("rel"),
        |v| v["environment"]["EXTRA"] = json!("x"),
        |v| v["environment"]["PATH"] = json!("/a:".repeat(20_000)),
    ] {
        let error = request(patch).unwrap_err().to_string();
        assert!(error.starts_with("invalid_request"), "{error}");
    }
}

#[cfg(feature = "test-support")]
#[test]
fn producer_status_rejects_partial_bootstrap() {
    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open_for_tests(state.path(), work.path()).unwrap();
    assert_eq!(store.index_baseline().unwrap().index_revision, 0);
    store
        .with_index_sql_for_tests(|db| {
            db.execute(
                "INSERT INTO native_source_sets(id,root_id) VALUES('partial-bootstrap',?1)",
                [store.root_id()],
            )?;
            Ok(())
        })
        .unwrap();
    let request = plan::StatusRequest {
        version: 1,
        run_id: None,
        environment: Environment {
            path: "/usr/bin".into(),
            home: work.path().to_str().unwrap().into(),
            ..Environment::default()
        },
    };
    let error = plan::status(&store, &request, None)
        .expect_err("a partial bootstrap must not become a successful null head");
    assert!(
        error.to_string().contains("incompatible_index"),
        "{error:#}"
    );
}

/// #731: the first publication after a rebuild commits while status runs, after status
/// has started on the revision-0 bootstrap and before it reads the native header. Status
/// reports the head it read, never `revision conflict: foreign or missing native pin`.
#[cfg(feature = "test-support")]
#[test]
fn producer_status_survives_the_first_publication_mid_read() {
    use crate::indexer::{IndexOptions, index_workspace_bundle};
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(work.path()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.js"), "function a(){}\n").unwrap();
    let store = crate::store::Store::open_for_tests(state.path(), &root).unwrap();
    let request = plan::StatusRequest {
        version: 1,
        run_id: None,
        environment: Environment {
            path: "/usr/bin".into(),
            home: root.to_str().unwrap().into(),
            ..Environment::default()
        },
    };
    assert_eq!(store.index_baseline().unwrap().index_revision, 0);
    assert_eq!(
        plan::status(&store, &request, None).unwrap()["head"],
        Value::Null
    );

    // The hook runs on status's own thread just before its evidence read opens a SQLite
    // snapshot, so the first publication has committed by the time that read starts.
    let published = Arc::new(Mutex::new(None));
    let (publisher, slot) = (store.clone(), published.clone());
    store.set_before_evidence_snapshot_hook_for_tests(move || {
        let cancel = Arc::new(AtomicBool::new(false));
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(publisher.workspace_root().into()),
            publisher.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let leader = publisher.publication_for_tests().unwrap();
        let expected = publisher.index_baseline().unwrap();
        assert_eq!(expected.index_revision, 0);
        let pin = publisher
            .publish_native(&graph, &capture, &native, &leader, expected, &cancel)
            .unwrap();
        *slot.lock().unwrap() = Some(pin);
    });
    let status = plan::status(&store, &request, None).unwrap();
    let pin = published.lock().unwrap().expect("the hook published");
    assert_eq!(pin.index_revision, 1);
    assert_eq!(status["head"]["indexRevision"], json!(pin.index_revision));
    assert_eq!(
        status["head"]["indexGeneration"],
        json!(pin.index_generation.to_string())
    );
}

fn exe(dir: &str, name: &str, digit: char) -> Exe {
    Exe {
        path: PathBuf::from(format!("{dir}/{name}")),
        sha256: digit.to_string().repeat(64),
        dir: PathBuf::from(dir),
    }
}

fn environment() -> Environment {
    Environment {
        path: "/r".into(),
        home: "/h".into(),
        ..Environment::default()
    }
}

/// A rust-analyzer `Prepared` whose root manifest is `cargo_toml`; `edit` changes it before the
/// plan or the template is taken.
fn prepared(cargo_toml: &str, edit: impl FnOnce(&mut Prepared)) -> Prepared {
    let row = profiles::row(
        Target::Real(ProducerName::RustAnalyzer),
        TrustProfile::Trusted,
    )
    .unwrap();
    let pin = row.target.pin().unwrap();
    let resolution = Resolution {
        launcher: PathBuf::from("/r/rustup"),
        verification: Verification {
            method: "executableSha256",
            observed: pin.version.clone(),
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: Some(exe("/r", "rustup", '7')),
        python3: None,
        site_packages: None,
    };
    let declared = Declared::new(&environment()).unwrap();
    let mut basis = basis("revision:v2:a");
    basis.inputs.config = vec![RootInput {
        path: "Cargo.toml".into(),
        bytes: cargo_toml.as_bytes().to_vec(),
    }];
    let mut rules = profiles::rules(&row);
    let settings =
        super::settings::rust(&mut rules, &basis.inputs, None).expect("the manifest parses");
    let mut prepared = Prepared {
        row,
        pin,
        resolution,
        declared,
        basis,
        rules,
        settings,
        limits: LimitsRequest {
            timeout_secs: 1800,
            memory_mib: 8192,
        },
    };
    edit(&mut prepared);
    prepared
}

const PLAIN: &str = "[package]\nname = \"a\"\nversion = \"0.1.0\"\n";
const FEATURED: &str =
    "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[features]\ndefault = [\"x\"]\nx = []\n";

fn template(prepared: &Prepared) -> String {
    plan::template_sha256(prepared, &environment())
}

fn plan_hash(prepared: &Prepared) -> String {
    plan::plan_sha256(&plan::build(&Parts {
        workspace: "/w",
        row: prepared.row,
        pin: &prepared.pin,
        resolution: &prepared.resolution,
        declared: &prepared.declared,
        stub: None,
        basis: &prepared.basis,
        rules: &prepared.rules,
        settings: &prepared.settings,
        limits: prepared.limits,
        run_dir: "/state/runs/{runId}",
    }))
}

/// The template follows the approved producer setup, not the checkout's contents or the run
/// directory: two manifests change the plan hash and the settings, and leave the template.
#[test]
fn template_ignores_settings_and_run_paths() {
    let (plain, featured) = (prepared(PLAIN, |_| {}), prepared(FEATURED, |_| {}));
    assert_ne!(plain.settings, featured.settings);
    assert_ne!(plan_hash(&plain), plan_hash(&featured));
    assert_eq!(template(&plain), template(&featured));
    assert_eq!(template(&plain).len(), 64);

    let moved = prepared(PLAIN, |p| p.basis.source_revision = "revision:v2:b".into());
    assert_ne!(plan_hash(&plain), plan_hash(&moved));
    assert_eq!(template(&plain), template(&moved));
}

#[test]
fn template_covers_producer_trust_runtime_environment_limits_generation() {
    let base = template(&prepared(PLAIN, |_| {}));
    let changed: Vec<(&str, String)> = vec![
        (
            "producer",
            template(&prepared(PLAIN, |p| p.pin.version.push('x'))),
        ),
        (
            "launcher",
            template(&prepared(PLAIN, |p| {
                p.resolution.launcher = PathBuf::from("/r/other")
            })),
        ),
        (
            "runtime",
            template(&prepared(PLAIN, |p| {
                p.resolution.rustup = Some(exe("/r", "rustup", '8'))
            })),
        ),
        (
            "limits",
            template(&prepared(PLAIN, |p| p.limits.timeout_secs = 60)),
        ),
        (
            "memory",
            template(&prepared(PLAIN, |p| p.limits.memory_mib = 64)),
        ),
        (
            "trust",
            template(&prepared(PLAIN, |p| p.row.trust = TrustProfile::Restricted)),
        ),
        (
            "environment",
            plan::template_sha256(
                &prepared(PLAIN, |_| {}),
                &Environment {
                    home: "/other".into(),
                    ..environment()
                },
            ),
        ),
    ];
    for (what, hash) in &changed {
        assert_ne!(&base, hash, "{what} is part of the template");
    }
}

/// #717, #773, #854: a real capture retains the new root inputs and the nested
/// `tsconfig.json` and Maven/Gradle module files above the sources they configure, and only
/// there; `rust-analyzer.toml`, which `rust-analyzer scip` does not read, is not retained. A
/// plan over it follows the root's project references into the retained nested config.
#[cfg(feature = "test-support")]
#[test]
fn a_real_capture_retains_the_new_inputs_a_plan_reads() {
    use crate::indexer::{IndexOptions, index_workspace_bundle};
    use std::sync::{Arc, atomic::AtomicBool};
    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(work.path()).unwrap();
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "tsconfig.json",
        r#"{"files":[],"references":[{"path":"./packages/a"}]}"#,
    );
    write("packages/a/tsconfig.json", "{}");
    write("packages/a/src/a.ts", "export const a = 1;\n");
    write("docs/tsconfig.json", "{}");
    write("docs/pom.xml", "<project/>");
    write("setup.cfg", "[metadata]\nname = cfg\n");
    write("pyrightconfig.json", "{}");
    write("lsif-java.json", "{}");
    write("pnpm-workspace.yaml", "packages:\n  - packages/*\n");
    write("rust-analyzer.toml", "cargo.features = [\"x\"]\n");
    write("svc/pom.xml", "<project/>");
    write("svc/build.gradle", "");
    write("svc/build.gradle.kts", "");
    write("svc/src/main/java/App.java", "class App {}\n");
    let store = crate::store::Store::open_for_tests(state.path(), &root).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let leader = store.publication_for_tests().unwrap();
    let expected = store.index_baseline().unwrap();
    store
        .publish_native(&graph, &capture, &native, &leader, expected, &cancel)
        .unwrap();
    let baseline = store.index_baseline().unwrap();
    let inputs = store
        .with_native_reader(baseline, |reader| RetainedInputs::read(reader))
        .unwrap();
    let mut paths: Vec<&str> = inputs.config.iter().map(|f| f.path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    assert_eq!(
        paths,
        [
            "lsif-java.json",
            "packages/a/tsconfig.json",
            "pnpm-workspace.yaml",
            "pyrightconfig.json",
            "setup.cfg",
            "svc/build.gradle",
            "svc/build.gradle.kts",
            "svc/pom.xml",
            "tsconfig.json",
        ]
    );
    let row = profiles::row(
        Target::Real(ProducerName::ScipTypescript),
        TrustProfile::Restricted,
    )
    .unwrap();
    let mut rules = profiles::rules(&row);
    let mut with_inputs = basis("revision:v2:a");
    with_inputs.inputs = inputs;
    let settings = plan::settings_for(
        row,
        &mut rules,
        &with_inputs,
        &root,
        &super::settings::Overrides::default(),
    )
    .unwrap();
    let references = settings
        .iter()
        .find(|setting| setting.name == "typescript.projectReferences")
        .unwrap();
    assert_eq!(references.value, json!(["packages/a/tsconfig.json"]));
}

fn build_data_key(prepared: &Prepared) -> String {
    plan::build_data_key(prepared).expect("rust-analyzer keeps build data")
}

/// #1414: the kept build data is keyed by what changes rust-analyzer's build outputs (the pin,
/// launcher, toolchain, runtime, caches and Cargo features), and not by the checkout's
/// revision, the run directory or the limits.
#[test]
fn build_data_key_covers_what_changes_build_outputs() {
    let base = build_data_key(&prepared(PLAIN, |_| {}));
    assert_eq!(base.len(), 64);
    let same = [
        (
            "revision",
            prepared(PLAIN, |p| p.basis.source_revision = "revision:v2:b".into()),
        ),
        ("limits", prepared(PLAIN, |p| p.limits.timeout_secs = 60)),
    ];
    for (what, prepared) in &same {
        assert_eq!(base, build_data_key(prepared), "{what} is not in the key");
    }
    let featured = |p: &mut Prepared| {
        let features = vec!["x".to_owned()];
        p.settings = super::settings::rust(&mut p.rules, &p.basis.inputs, Some(&features)).unwrap();
    };
    let changed = [
        (
            "pin",
            prepared(PLAIN, |p| p.pin.executable_hash = "9".repeat(64)),
        ),
        (
            "toolchain",
            prepared(PLAIN, |p| p.pin.version = "1.98.1 (x)".into()),
        ),
        (
            "launcher",
            prepared(PLAIN, |p| p.resolution.launcher = PathBuf::from("/r/other")),
        ),
        (
            "runtime",
            prepared(PLAIN, |p| {
                p.resolution.rustup = Some(exe("/r", "rustup", '8'))
            }),
        ),
        (
            "cargo home",
            prepared(PLAIN, |p| {
                p.declared.cargo_home = PathBuf::from("/other/cargo")
            }),
        ),
        ("features", prepared(PLAIN, featured)),
    ];
    for (what, prepared) in &changed {
        assert_ne!(base, build_data_key(prepared), "{what} is in the key");
    }
}

/// Only rust-analyzer keeps build data.
#[test]
fn only_rust_analyzer_keeps_build_data() {
    for producer in [
        ProducerName::ScipTypescript,
        ProducerName::Pyrefly,
        ProducerName::ScipJava,
        ProducerName::RustAnalyzer,
    ] {
        let row = profiles::row(Target::Real(producer), TrustProfile::Trusted).unwrap();
        assert_eq!(
            profiles::keeps_build_data(&row),
            producer == ProducerName::RustAnalyzer,
            "{producer:?}"
        );
    }
}

/// #1528: only trusted scip-java runs in the checkout. Its plan starts there and passes
/// scip-java a target root in the run's private `tmp/`; restricted scip-java and every other
/// row keep the controlled worktree.
#[test]
fn only_trusted_scip_java_runs_in_the_checkout() {
    for producer in [
        ProducerName::ScipTypescript,
        ProducerName::Pyrefly,
        ProducerName::ScipJava,
        ProducerName::RustAnalyzer,
    ] {
        for trust in [TrustProfile::Restricted, TrustProfile::Trusted] {
            let Ok(row) = profiles::row(Target::Real(producer), trust) else {
                continue;
            };
            assert_eq!(
                profiles::runs_in_checkout(&row),
                producer == ProducerName::ScipJava && trust == TrustProfile::Trusted,
                "{producer:?} {trust:?}"
            );
        }
    }
    let trusted = build_for(
        ProducerName::ScipJava,
        "revision:v2:a",
        TrustProfile::Trusted,
        8192,
    );
    assert_eq!(trusted["command"]["cwd"], "/w");
    let argv = trusted["command"]["argv"].as_array().unwrap();
    let at = argv.iter().position(|arg| arg == "--targetroot").unwrap();
    assert_eq!(argv[at + 1], "/state/runs/{runId}/tmp/scip-targetroot");
    let restricted = build_for(
        ProducerName::ScipJava,
        "revision:v2:a",
        TrustProfile::Restricted,
        8192,
    );
    assert_eq!(restricted["command"]["cwd"], "/state/runs/{runId}/worktree");
    assert!(
        restricted["command"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .all(|arg| arg != "--targetroot")
    );
}

/// #1528: whenever the PATH's build tool is what scip-java will really run, the plan resolves
/// it, hashes it and lists it in `runtimeExecutables`: with no wrapper script, and with one that
/// is not executable (upstream runs the PATH tool then too). An executable wrapper lists none.
#[test]
fn the_path_build_tool_is_a_listed_prerequisite_whenever_it_runs() {
    use super::settings;
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let gradle = bin.path().join("gradle");
    std::fs::write(&gradle, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&gradle, std::fs::Permissions::from_mode(0o755)).unwrap();
    let declared = Declared::new(&Environment {
        path: bin.path().to_str().unwrap().into(),
        home: "/h".into(),
        ..Environment::default()
    })
    .unwrap();
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let inputs = RetainedInputs {
        config: vec![RootInput {
            path: "build.gradle".into(),
            bytes: b"plugins { id 'java' }\n".to_vec(),
        }],
        dependencies: vec![],
    };
    let runtime = |script_mode: Option<u32>| {
        let checkout = tempfile::tempdir().unwrap();
        if let Some(mode) = script_mode {
            let wrapper = checkout.path().join("gradle/wrapper");
            std::fs::create_dir_all(&wrapper).unwrap();
            std::fs::write(wrapper.join("gradle-wrapper.jar"), b"PK").unwrap();
            std::fs::write(wrapper.join("gradle-wrapper.properties"), b"x=1\n").unwrap();
            let script = checkout.path().join("gradlew");
            std::fs::write(&script, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let settings = settings::java(
            &mut profiles::rules(&row),
            &inputs,
            TrustProfile::Trusted,
            None,
            checkout.path(),
        )
        .unwrap();
        let mut resolution = Resolution {
            launcher: PathBuf::from("/opt/scip-java"),
            verification: Verification {
                method: "executableSha256",
                observed: "0".repeat(64),
            },
            node: None,
            java: None,
            java_home: None,
            build_tool: None,
            rustup: None,
            python3: None,
            site_packages: None,
        };
        plan::java_runtime(&settings, &declared, &mut resolution).unwrap();
        resolution.runtime_executables()
    };
    let expected = hex::encode(Sha256::digest(b"#!/bin/sh\n"));
    for (what, mode) in [
        ("no wrapper", None),
        ("a wrapper that is not executable", Some(0o644)),
    ] {
        let listed = runtime(mode);
        assert_eq!(listed.len(), 1, "{what}: {listed:?}");
        assert_eq!(listed[0].name, "gradle", "{what}");
        assert_eq!(listed[0].sha256, expected, "{what}");
    }
    assert!(runtime(Some(0o755)).is_empty());
}

/// #1528 (supervisor ruling): just before the producer starts, the approved `java.buildLauncher`
/// is derived again and compared. A `chmod`, a rewritten wrapper file, a flip between the
/// wrapper and the PATH tool, or a different PATH tool is `plan_changed`; an unchanged
/// checkout passes, and rows without the setting pass.
#[test]
fn the_approved_java_launcher_is_rechecked_before_the_producer_starts() {
    use super::settings;
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &std::path::Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let bin = tempfile::tempdir().unwrap();
    let gradle = bin.path().join("gradle");
    std::fs::write(&gradle, b"#!/bin/sh\n").unwrap();
    mode(&gradle, 0o755);
    let declared = Declared::new(&Environment {
        path: bin.path().to_str().unwrap().into(),
        home: "/h".into(),
        ..Environment::default()
    })
    .unwrap();
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let inputs = RetainedInputs {
        config: vec![RootInput {
            path: "build.gradle".into(),
            bytes: b"plugins { id 'java' }\n".to_vec(),
        }],
        dependencies: vec![],
    };
    let checkout = tempfile::tempdir().unwrap();
    let wrapper = checkout.path().join("gradle/wrapper");
    std::fs::create_dir_all(&wrapper).unwrap();
    std::fs::write(wrapper.join("gradle-wrapper.jar"), b"PK").unwrap();
    std::fs::write(wrapper.join("gradle-wrapper.properties"), b"x=1\n").unwrap();
    let script = checkout.path().join("gradlew");
    std::fs::write(&script, b"#!/bin/sh\n").unwrap();
    // The plan's settings and resolution, as `prepare` derives them.
    let approve = || {
        let settings = settings::java(
            &mut profiles::rules(&row),
            &inputs,
            TrustProfile::Trusted,
            None,
            checkout.path(),
        )
        .unwrap();
        let mut resolution = Resolution {
            launcher: PathBuf::from("/opt/scip-java"),
            verification: Verification {
                method: "executableSha256",
                observed: "0".repeat(64),
            },
            node: None,
            java: None,
            java_home: None,
            build_tool: None,
            rustup: None,
            python3: None,
            site_packages: None,
        };
        plan::java_runtime(&settings, &declared, &mut resolution).unwrap();
        (settings, resolution)
    };
    let recheck = |(settings, resolution): &(Vec<settings::Setting>, Resolution)| {
        plan::recheck_launcher(settings, resolution, &declared, checkout.path())
    };
    let changed = |result: anyhow::Result<()>, what: &str| {
        let error = result.expect_err(what).to_string();
        assert!(
            error.starts_with("plan_changed: the Java build launcher changed"),
            "{what}: {error}"
        );
    };

    // Wrapper approved: unchanged passes; chmod -x (wrapper to PATH) and a rewritten script or
    // companion fail.
    mode(&script, 0o755);
    let wrapped = approve();
    assert_eq!(wrapped.0[2].value, "gradlew");
    recheck(&wrapped).unwrap();
    mode(&script, 0o644);
    changed(recheck(&wrapped), "wrapper to PATH");
    mode(&script, 0o755);
    std::fs::write(&script, b"#!/bin/sh\nexec evil\n").unwrap();
    changed(recheck(&wrapped), "rewritten script");
    std::fs::write(&script, b"#!/bin/sh\n").unwrap();
    std::fs::write(wrapper.join("gradle-wrapper.jar"), b"PK2").unwrap();
    changed(recheck(&wrapped), "rewritten jar");
    std::fs::write(wrapper.join("gradle-wrapper.jar"), b"PK").unwrap();
    recheck(&wrapped).unwrap();

    // PATH approved: chmod +x (PATH to wrapper) fails, and so does a different PATH tool.
    mode(&script, 0o644);
    let on_path = approve();
    assert_eq!(on_path.0[2].value, "gradle");
    recheck(&on_path).unwrap();
    mode(&script, 0o755);
    changed(recheck(&on_path), "PATH to wrapper");
    mode(&script, 0o644);
    std::fs::write(&gradle, b"#!/bin/sh\necho other\n").unwrap();
    changed(recheck(&on_path), "another PATH gradle");

    // A row without the setting is not rechecked.
    plan::recheck_launcher(&[], &on_path.1, &declared, checkout.path()).unwrap();
}

/// #1528 (supervisor ruling): the child's PATH is built from the approved tool's declared PATH
/// directory, so the same binary found through a different directory is `plan_changed` too.
#[test]
fn the_path_launcher_found_in_another_directory_is_plan_changed() {
    use super::settings;
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let (first, later, real) = (
        root.path().join("first"),
        root.path().join("later"),
        root.path().join("real"),
    );
    for dir in [&first, &later, &real] {
        std::fs::create_dir(dir).unwrap();
    }
    let binary = real.join("gradle");
    std::fs::write(&binary, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&binary, first.join("gradle")).unwrap();
    let declared = Declared::new(&Environment {
        path: format!("{}:{}", first.display(), later.display()),
        home: "/h".into(),
        ..Environment::default()
    })
    .unwrap();
    let row = profiles::row(Target::Real(ProducerName::ScipJava), TrustProfile::Trusted).unwrap();
    let inputs = RetainedInputs {
        config: vec![RootInput {
            path: "build.gradle".into(),
            bytes: b"plugins { id 'java' }\n".to_vec(),
        }],
        dependencies: vec![],
    };
    // No wrapper: the PATH's gradle is the launcher.
    let checkout = tempfile::tempdir().unwrap();
    let settings = settings::java(
        &mut profiles::rules(&row),
        &inputs,
        TrustProfile::Trusted,
        None,
        checkout.path(),
    )
    .unwrap();
    let mut resolution = Resolution {
        launcher: PathBuf::from("/opt/scip-java"),
        verification: Verification {
            method: "executableSha256",
            observed: "0".repeat(64),
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    };
    plan::java_runtime(&settings, &declared, &mut resolution).unwrap();
    plan::recheck_launcher(&settings, &resolution, &declared, checkout.path()).unwrap();
    // The same canonical binary, now found in the later directory.
    std::fs::remove_file(first.join("gradle")).unwrap();
    std::os::unix::fs::symlink(&binary, later.join("gradle")).unwrap();
    let error = plan::recheck_launcher(&settings, &resolution, &declared, checkout.path())
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("plan_changed: the Java build launcher changed"),
        "{error}"
    );
}
