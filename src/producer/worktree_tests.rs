use super::profiles::{self, Target};
use super::worktree::{self, RetainedInputs, RetainedSource};
use super::{ProducerName, TrustProfile};
use anyhow::Result;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, sync::atomic::AtomicBool};

fn present(path: &str, bytes: &[u8]) -> Value {
    json!({"path": path, "type": "present", "bytes": hex::encode(bytes), "byteLength": bytes.len()})
}

/// An in-memory retained revision.
struct Retained {
    documents: Vec<(&'static str, &'static [u8])>,
    config: Vec<Value>,
    dependencies: Vec<Value>,
}

impl RetainedSource for Retained {
    fn each_document(&self, visit: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
        for (path, bytes) in &self.documents {
            visit(path, bytes.to_vec())?;
        }
        Ok(())
    }

    fn components(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        Ok((self.config.clone(), self.dependencies.clone()))
    }
}

fn retained() -> Retained {
    let dependencies = vec![
        present("package.json", b"{\"name\":\"x\"}"),
        present("Cargo.toml", b"[package]\n"),
        json!({"path": "Cargo.lock", "type": "absent"}),
        present("pom.xml", b"<project/>"),
        present("build.gradle", b"// g"),
        present("pyproject.toml", b"[project]\n"),
    ];
    let mut config = dependencies.clone();
    config.push(json!({"nativeAdmission": {"maxFileBytes": 2_097_152}}));
    config.push(present(".gitignore", b"target\n"));
    Retained {
        documents: vec![("src/a.js", b"a()\n"), ("pkg/b.py", b"b = 1\n")],
        config,
        dependencies,
    }
}

fn run(source: &Retained, producer: ProducerName, trust: TrustProfile) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let rules = profiles::rules(&profiles::row(Target::Real(producer), trust).unwrap());
    worktree::materialize(source, &rules, dir.path(), &AtomicBool::new(false)).unwrap();
    dir
}

fn exists(dir: &tempfile::TempDir, path: &str) -> bool {
    dir.path().join("worktree").join(path).exists()
}

#[test]
fn worktree_bytes_equal_retained_revision() {
    let source = retained();
    let dir = run(
        &source,
        ProducerName::ScipTypescript,
        TrustProfile::Restricted,
    );
    let tree = dir.path().join("worktree");
    for (path, bytes) in &source.documents {
        assert_eq!(fs::read(tree.join(path)).unwrap(), *bytes);
    }
    // Present in both config and dependencies, written once with retained bytes.
    assert_eq!(
        fs::read(tree.join("package.json")).unwrap(),
        b"{\"name\":\"x\"}"
    );
    assert_eq!(fs::read(tree.join("Cargo.toml")).unwrap(), b"[package]\n");
    assert_eq!(fs::read(tree.join(".gitignore")).unwrap(), b"target\n");
    assert!(!exists(&dir, "Cargo.lock"));
    let count = worktree::materialize(
        &source,
        &profiles::Rules::default(),
        tempfile::tempdir().unwrap().path(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(count, 2 + 6 - 1 + 1);
}

#[test]
fn restricted_java_omits_build_files_and_writes_config() {
    let dir = run(
        &retained(),
        ProducerName::ScipJava,
        TrustProfile::Restricted,
    );
    assert!(!exists(&dir, "pom.xml"));
    assert!(!exists(&dir, "build.gradle"));
    assert!(exists(&dir, "package.json"));
    assert_eq!(
        fs::read(dir.path().join("worktree/lsif-java.json")).unwrap(),
        br#"{"dependencies":[]}"#
    );
    let inputs = RetainedInputs::read(&retained()).unwrap();
    let rules = profiles::rules(
        &profiles::row(
            Target::Real(ProducerName::ScipJava),
            TrustProfile::Restricted,
        )
        .unwrap(),
    );
    let layout = worktree::layout(&inputs, &rules);
    let omitted: Vec<_> = layout.omitted.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(omitted, ["build.gradle", "pom.xml"]);
    assert!(layout.config.iter().all(|f| f.path != "pom.xml"));
    assert_eq!(layout.generated[0].path, "worktree/lsif-java.json");
}

/// #652: scip-typescript gets a generated ES2022 `tsconfig.json` in its worktree, never one in
/// the checkout; a checkout's own root `tsconfig.json` replaces it in the plan and the run.
#[test]
fn typescript_writes_a_default_tsconfig_unless_the_checkout_has_one() {
    let rules = profiles::rules(
        &profiles::row(
            Target::Real(ProducerName::ScipTypescript),
            TrustProfile::Restricted,
        )
        .unwrap(),
    );
    let tsconfig: Value =
        serde_json::from_slice(profiles::SCIP_TYPESCRIPT_TSCONFIG).expect("valid JSON");
    assert_eq!(tsconfig["compilerOptions"]["target"], "es2022");
    assert_eq!(tsconfig["compilerOptions"]["allowJs"], true);
    assert_eq!(tsconfig["compilerOptions"]["jsx"], "preserve");
    let source = retained();
    let dir = run(
        &source,
        ProducerName::ScipTypescript,
        TrustProfile::Restricted,
    );
    assert_eq!(
        fs::read(dir.path().join("worktree/tsconfig.json")).unwrap(),
        profiles::SCIP_TYPESCRIPT_TSCONFIG
    );
    let layout = worktree::layout(&RetainedInputs::read(&source).unwrap(), &rules);
    assert_eq!(layout.generated.len(), 1);
    assert_eq!(layout.generated[0].path, "worktree/tsconfig.json");

    let mut own = retained();
    own.config.push(present("tsconfig.json", b"{\"own\":true}"));
    let dir = run(&own, ProducerName::ScipTypescript, TrustProfile::Restricted);
    assert_eq!(
        fs::read(dir.path().join("worktree/tsconfig.json")).unwrap(),
        b"{\"own\":true}"
    );
    let layout = worktree::layout(&RetainedInputs::read(&own).unwrap(), &rules);
    assert!(layout.generated.is_empty(), "{:?}", layout.generated);
}

#[test]
fn trusted_java_includes_build_files() {
    let dir = run(&retained(), ProducerName::ScipJava, TrustProfile::Trusted);
    assert!(exists(&dir, "pom.xml"));
    assert!(exists(&dir, "build.gradle"));
    assert!(!exists(&dir, "lsif-java.json"));
}

/// The restricted worktree omits the checkout's `pyproject.toml` and holds the generated one
/// Pyrefly is configured by instead (#1506).
#[test]
fn restricted_python_omits_pyproject() {
    let dir = run(&retained(), ProducerName::Pyrefly, TrustProfile::Restricted);
    assert!(exists(&dir, "pkg/b.py"));
    assert_eq!(
        fs::read(dir.path().join("worktree/pyproject.toml")).unwrap(),
        profiles::PYREFLY_PROJECT_CONFIG
    );
    assert!(!dir.path().join("producer-config").exists());
}

#[test]
fn trusted_python_includes_pyproject() {
    let dir = run(&retained(), ProducerName::Pyrefly, TrustProfile::Trusted);
    // The checkout's own, not the generated default.
    assert_eq!(
        fs::read(dir.path().join("worktree/pyproject.toml")).unwrap(),
        b"[project]\n"
    );
    assert!(!dir.path().join("producer-config").exists());
}

/// A trusted checkout without a `pyproject.toml` gets the generated one (#1506).
#[test]
fn trusted_python_without_pyproject_gets_the_generated_one() {
    let mut source = retained();
    source
        .config
        .retain(|entry| entry["path"] != "pyproject.toml");
    source
        .dependencies
        .retain(|entry| entry["path"] != "pyproject.toml");
    let dir = run(&source, ProducerName::Pyrefly, TrustProfile::Trusted);
    assert_eq!(
        fs::read(dir.path().join("worktree/pyproject.toml")).unwrap(),
        profiles::PYREFLY_PROJECT_CONFIG
    );
}

/// #581: a config input captured unread is refused, never written as that file.
#[test]
fn a_skipped_config_input_refuses_the_worktree() {
    let mut source = retained();
    let skipped = present("Cargo.lock", crate::skipped_config::PLACEHOLDER);
    source.dependencies[2] = skipped.clone();
    source.config[2] = skipped;
    let dir = tempfile::tempdir().unwrap();
    let error = worktree::materialize(
        &source,
        &profiles::Rules::default(),
        dir.path(),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "capture_unavailable: config input Cargo.lock is over the config input cap and was not read"
    );
    assert!(!exists(&dir, "Cargo.lock") && !exists(&dir, "src/a.js"));
}

#[test]
fn cancellation_stops_between_files() {
    let dir = tempfile::tempdir().unwrap();
    let error = worktree::materialize(
        &retained(),
        &profiles::Rules::default(),
        dir.path(),
        &AtomicBool::new(true),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "cancelled");
}

#[test]
fn worktree_dirs_and_files_are_private() {
    let dir = run(
        &retained(),
        ProducerName::ScipTypescript,
        TrustProfile::Restricted,
    );
    let tree = dir.path().join("worktree");
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&tree.join("src")), 0o700);
    assert_eq!(mode(&tree.join("pkg")), 0o700);
    assert_eq!(mode(&tree.join("src/a.js")), 0o600);
    assert_eq!(mode(&tree.join("package.json")), 0o600);
}

fn context_hash(source: &Retained, rules: &profiles::Rules) -> String {
    worktree::context_hash(
        rules,
        &source.config,
        &source.dependencies,
        &|path| {
            Ok(source
                .documents
                .iter()
                .any(|(document, _)| *document == path))
        },
        &AtomicBool::new(false),
    )
    .unwrap()
}

#[test]
fn context_uses_profile_omissions_but_keeps_supplied_and_unknown_inputs() {
    let rules = profiles::rules(
        &profiles::row(
            Target::Real(ProducerName::Pyrefly),
            TrustProfile::Restricted,
        )
        .unwrap(),
    );
    let mut source = retained();
    let original = context_hash(&source, &rules);
    source
        .config
        .retain(|entry| entry["path"] != "pyproject.toml");
    source
        .dependencies
        .retain(|entry| entry["path"] != "pyproject.toml");
    assert_eq!(context_hash(&source, &rules), original);
    source
        .config
        .push(json!({"path":"pyproject.toml","type":"absent"}));
    source
        .dependencies
        .push(present("pyproject.toml", b"changed omitted input"));
    assert_eq!(context_hash(&source, &rules), original);

    source
        .config
        .push(json!({"path":"requirements.txt","type":"absent"}));
    assert_eq!(context_hash(&source, &rules), original);
    source
        .config
        .push(present("requirements.txt", b"# supplied\n"));
    let added = context_hash(&source, &rules);
    assert_ne!(added, original);
    source
        .config
        .retain(|entry| entry["path"] != "requirements.txt");
    assert_eq!(context_hash(&source, &rules), original);
    source.config.push(json!({"futureContext":{"mode":"a"}}));
    assert_ne!(context_hash(&source, &rules), original);
    source.config.pop();
    source
        .config
        .push(json!({"path":"Cargo.toml","type":"future","mode":"a"}));
    assert_ne!(context_hash(&source, &rules), original);
    source.config.pop();
    source
        .config
        .iter_mut()
        .find(|entry| entry.get("nativeAdmission").is_some())
        .unwrap()["nativeAdmission"]["maxFileBytes"] = json!(1024);
    assert_ne!(context_hash(&source, &rules), original);

    let trusted = profiles::rules(
        &profiles::row(Target::Real(ProducerName::Pyrefly), TrustProfile::Trusted).unwrap(),
    );
    let trusted_original = context_hash(&source, &trusted);
    source
        .dependencies
        .retain(|entry| entry["path"] != "pyproject.toml");
    assert_ne!(context_hash(&source, &trusted), trusted_original);
    let generated_original = context_hash(&source, &rules);
    let mut changed_generated = rules;
    changed_generated.generated[0].bytes.push(b' ');
    assert_ne!(
        context_hash(&source, &changed_generated),
        generated_original
    );
}

#[test]
fn context_first_wins_agrees_with_materialization_and_listing() {
    let rules = profiles::Rules::default();
    let mut source = Retained {
        documents: vec![("source.py", b"source wins")],
        config: vec![
            present("source.py", b"ignored config"),
            present("root.json", b"config wins"),
        ],
        dependencies: vec![present("root.json", b"ignored dependency")],
    };
    let original = context_hash(&source, &rules);
    source.config[0] = present("source.py", b"changed ignored config");
    source.dependencies[0] = present("root.json", b"changed ignored dependency");
    assert_eq!(context_hash(&source, &rules), original);
    let dir = tempfile::tempdir().unwrap();
    worktree::materialize(&source, &rules, dir.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read(dir.path().join("worktree/source.py")).unwrap(),
        b"source wins"
    );
    assert_eq!(
        fs::read(dir.path().join("worktree/root.json")).unwrap(),
        b"config wins"
    );
    let layout = worktree::layout(&RetainedInputs::read(&source).unwrap(), &rules);
    assert!(layout.dependency_manifests.is_empty());
    source.config[1] = present("root.json", b"changed config winner");
    assert_ne!(context_hash(&source, &rules), original);
}

#[test]
fn context_tracks_effective_generated_defaults_including_source_precedence() {
    let mut rules = profiles::rules(
        &profiles::row(
            Target::Real(ProducerName::ScipTypescript),
            TrustProfile::Restricted,
        )
        .unwrap(),
    );
    let mut source = Retained {
        documents: vec![],
        config: vec![],
        dependencies: vec![],
    };
    let generated = context_hash(&source, &rules);
    source
        .config
        .push(json!({"path":"tsconfig.json","type":"absent"}));
    assert_eq!(context_hash(&source, &rules), generated);
    rules.generated[0].bytes.push(b' ');
    assert_ne!(context_hash(&source, &rules), generated);
    source.config.push(present("tsconfig.json", b"root config"));
    let supplied = context_hash(&source, &rules);
    assert_ne!(supplied, generated);
    rules.generated[0].bytes.push(b' ');
    assert_eq!(context_hash(&source, &rules), supplied);
    let layout = worktree::layout(&RetainedInputs::read(&source).unwrap(), &rules);
    assert!(layout.generated.is_empty());
    let dir = tempfile::tempdir().unwrap();
    worktree::materialize(&source, &rules, dir.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read(dir.path().join("worktree/tsconfig.json")).unwrap(),
        b"root config"
    );

    source.documents.push(("tsconfig.json", b"source config"));
    let source_wins = context_hash(&source, &rules);
    source
        .config
        .push(present("tsconfig.json", b"later ignored config"));
    source.config[1] = present("tsconfig.json", b"changed ignored config");
    assert_eq!(context_hash(&source, &rules), source_wins);
    let dir = tempfile::tempdir().unwrap();
    worktree::materialize(&source, &rules, dir.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read(dir.path().join("worktree/tsconfig.json")).unwrap(),
        b"source config"
    );
    rules.generated[0].path = "worktree/another.json".into();
    assert_ne!(context_hash(&source, &rules), source_wins);
}

#[test]
fn context_cancellation_is_checked_even_without_inputs() {
    let error = worktree::context_hash(
        &profiles::Rules::default(),
        &[],
        &[],
        &|_| Ok(false),
        &AtomicBool::new(true),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "cancelled");
}

/// Write every present document and root input of `source` into a fresh checkout.
fn checkout_of(source: &Retained) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, bytes: &[u8]| {
        let at = dir.path().join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, bytes).unwrap();
    };
    for (path, bytes) in &source.documents {
        write(path, bytes);
    }
    for entry in source.config.iter().chain(&source.dependencies) {
        if let (Some(path), Some(bytes)) = (entry["path"].as_str(), entry["bytes"].as_str()) {
            write(path, &hex::decode(bytes).unwrap());
        }
    }
    dir
}

/// #1528: a run in the checkout binds every retained document and root input by content, and
/// an input the capture found absent must stay absent. Each kind of change is a difference,
/// named by its path; build output and other files outside the binding are not.
#[test]
fn a_checkout_binding_sees_every_change_to_the_captured_tree() {
    let source = retained();
    let cancel = AtomicBool::new(false);
    let binding = worktree::Binding::capture(&source, &cancel).unwrap();
    // Two documents and seven distinct root input paths (Cargo.lock absent).
    assert_eq!(binding.len(), 9);
    let difference =
        |dir: &tempfile::TempDir| binding.first_difference(dir.path(), &cancel).unwrap();

    let checkout = checkout_of(&source);
    assert_eq!(difference(&checkout), None);
    // The build's own output and untracked files are not the captured tree.
    fs::create_dir_all(checkout.path().join("build/classes")).unwrap();
    fs::write(checkout.path().join("build/classes/A.class"), b"\xca\xfe").unwrap();
    fs::write(checkout.path().join("notes.txt"), b"x").unwrap();
    assert_eq!(difference(&checkout), None);

    type Change = fn(&std::path::Path);
    let changes: [(&str, Change, &str); 6] = [
        (
            "an edited source",
            |root| fs::write(root.join("src/a.js"), b"b()\n").unwrap(),
            "src/a.js",
        ),
        (
            "a same-length edit",
            |root| fs::write(root.join("src/a.js"), b"c()\n").unwrap(),
            "src/a.js",
        ),
        (
            "a deleted source",
            |root| fs::remove_file(root.join("pkg/b.py")).unwrap(),
            "pkg/b.py",
        ),
        (
            "an edited manifest",
            |root| fs::write(root.join("pom.xml"), b"<project></project>").unwrap(),
            "pom.xml",
        ),
        (
            "an absent input created",
            |root| fs::write(root.join("Cargo.lock"), b"").unwrap(),
            "Cargo.lock",
        ),
        (
            "a source replaced by a symlink",
            |root| {
                fs::rename(root.join("src/a.js"), root.join("src/real.js")).unwrap();
                std::os::unix::fs::symlink("real.js", root.join("src/a.js")).unwrap();
            },
            "src/a.js",
        ),
    ];
    for (what, change, path) in changes {
        let checkout = checkout_of(&source);
        change(checkout.path());
        assert_eq!(difference(&checkout).as_deref(), Some(path), "{what}");
    }

    // A named pipe where a source belongs is a difference, found without blocking.
    let checkout = checkout_of(&source);
    fs::remove_file(checkout.path().join("src/a.js")).unwrap();
    let fifo = std::ffi::CString::new(checkout.path().join("src/a.js").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(difference(&checkout).as_deref(), Some("src/a.js"));
}

/// #1528: a source or config input the capture admitted unread holds only its placeholder, so
/// the binding cannot compare it and leaves it out rather than calling every run stale.
#[test]
fn a_checkout_binding_leaves_out_inputs_captured_unread() {
    let skipped =
        crate::skipped_source::placeholder("javascript", crate::skipped_source::Skip::Oversized);
    let skipped: &'static [u8] = Box::leak(skipped.into_bytes().into_boxed_slice());
    let source = Retained {
        documents: vec![("src/a.js", b"a()\n"), ("src/huge.js", skipped)],
        config: vec![present("package.json", crate::skipped_config::PLACEHOLDER)],
        dependencies: Vec::new(),
    };
    let cancel = AtomicBool::new(false);
    let binding = worktree::Binding::capture(&source, &cancel).unwrap();
    assert_eq!(binding.len(), 1);
    let checkout = tempfile::tempdir().unwrap();
    fs::create_dir_all(checkout.path().join("src")).unwrap();
    fs::write(checkout.path().join("src/a.js"), b"a()\n").unwrap();
    fs::write(checkout.path().join("src/huge.js"), vec![b'x'; 4096]).unwrap();
    fs::write(checkout.path().join("package.json"), vec![b' '; 4096]).unwrap();
    assert_eq!(
        binding.first_difference(checkout.path(), &cancel).unwrap(),
        None
    );
}
