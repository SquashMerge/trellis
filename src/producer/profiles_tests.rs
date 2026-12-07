use super::detect::{Declared, Environment, Exe, Resolution, SitePackages, Verification};
use super::profiles::{
    self, Component, Decision, Enforcement, GenerationTable, Row, Stub, Target, rows,
};
use super::{ProducerName, TrustProfile};
use std::path::PathBuf;

const RUN: &str = "/state/runs/{runId}";

fn exe(path: &str, dir: &str) -> Exe {
    Exe {
        path: PathBuf::from(path),
        sha256: "ab".repeat(32),
        dir: PathBuf::from(dir),
    }
}

fn resolution() -> Resolution {
    Resolution {
        launcher: PathBuf::from("/opt/launcher"),
        verification: Verification {
            method: "testStub",
            observed: String::new(),
        },
        node: Some(exe("/nodes/real/node", "/nodes/bin")),
        java: Some(exe("/jdk/bin/java", "/jdk/bin")),
        java_home: Some(PathBuf::from("/jdk")),
        build_tool: None,
        rustup: Some(exe("/opt/launcher", "/cargo/bin")),
        python3: Some(exe("/py/bin/python3", "/py/bin")),
        site_packages: Some(SitePackages {
            path: PathBuf::from("/py/lib/python3.12/site-packages"),
            python_version: "3.12".into(),
        }),
    }
}

fn declared() -> Declared {
    Declared::new(&Environment {
        path: "/nodes/bin:/usr/bin".into(),
        home: "/home/dev".into(),
        ..Environment::default()
    })
    .unwrap()
}

fn row(producer: ProducerName, trust: TrustProfile) -> Row {
    profiles::row(Target::Real(producer), trust).unwrap()
}

fn spec(row: &Row) -> profiles::CommandSpec {
    let stub = Stub {
        path: PathBuf::from("/stub"),
        args: vec!["--mode-file".into(), "/mode.json".into()],
    };
    let pin = row.target.pin().unwrap();
    profiles::command(
        row,
        &resolution(),
        &declared(),
        Some(&stub),
        &pin,
        &profiles::rules(row),
        RUN,
        8192,
    )
}

fn keys(row: &Row) -> Vec<String> {
    spec(row).env.into_keys().collect()
}

#[test]
fn profile_commands_are_closed_table() {
    let out = format!("{RUN}/out/index.scip");
    let ts = spec(&row(ProducerName::ScipTypescript, TrustProfile::Restricted));
    assert_eq!(
        ts.argv,
        [
            "/nodes/real/node",
            "--max-old-space-size=6553",
            "/opt/launcher",
            "index",
            "--output",
            &out,
            "--no-progress-bar"
        ]
    );
    let java = spec(&row(ProducerName::ScipJava, TrustProfile::Trusted));
    // A trusted run is in the checkout, so scip-java's own files go to the run's tmp (#1528).
    let targetroot = format!("{RUN}/tmp/scip-targetroot");
    assert_eq!(
        java.argv,
        [
            "/opt/launcher",
            "index",
            "--output",
            &out,
            "--targetroot",
            &targetroot
        ]
    );
    let restricted = spec(&row(ProducerName::ScipJava, TrustProfile::Restricted));
    assert_eq!(
        restricted.argv,
        ["/opt/launcher", "index", "--output", &out]
    );
    let rust = spec(&row(ProducerName::RustAnalyzer, TrustProfile::Trusted));
    assert_eq!(
        rust.argv,
        [
            "/opt/launcher",
            "run",
            "1.99.1",
            "rust-analyzer",
            "scip",
            ".",
            "--output",
            &out
        ]
    );
    let stub = spec(&profiles::row(Target::Stub, TrustProfile::Restricted).unwrap());
    assert_eq!(
        stub.argv,
        [
            "/opt/launcher",
            "--mode-file",
            "/mode.json",
            "index",
            "--output",
            &out
        ]
    );
    let py = spec(&row(ProducerName::Pyrefly, TrustProfile::Trusted));
    assert_eq!(
        py.argv,
        [
            "/opt/launcher",
            "check",
            "--config",
            "pyproject.toml",
            "--report-scip",
            &out,
            "--report-scip-project-name",
            "trellis-workspace",
            "--report-scip-project-version",
            "0",
            "--skip-interpreter-query",
            "--output-format",
            "omit-errors",
            "--summary=none",
            "--disable-search-path-heuristics=true",
            "--search-path",
            ".",
            "--site-package-path",
            "/py/lib/python3.12/site-packages",
            "--python-version",
            "3.12",
        ]
    );
}

#[test]
fn commands_are_headless_batch_subcommands() {
    for row in rows(true) {
        let argv = spec(&row).argv;
        assert!(
            argv.iter()
                .any(|a| a == "index" || a == "scip" || a == "check"),
            "{argv:?}"
        );
        assert!(argv.iter().any(|a| a == "--output" || a == "--report-scip"));
        assert!(!argv.iter().any(|a| a == "--watch" || a == "lsp"));
        assert!(!argv.iter().any(|a| a.contains("ide") || a.contains("open")));
    }
}

/// #1510: scip-java 0.14 provisions no JDK, so neither profile sets Coursier; the restricted
/// one runs no build tool, so it gets no build tool home.
#[test]
fn restricted_java_runs_no_build_tool_and_no_coursier() {
    let restricted = spec(&row(ProducerName::ScipJava, TrustProfile::Restricted));
    assert!(!restricted.env.contains_key("COURSIER_MODE"));
    assert!(!restricted.env.contains_key("GRADLE_OPTS"));
    assert!(!restricted.env.contains_key("GRADLE_USER_HOME"));
    assert_eq!(restricted.env["JAVA_HOME"], "/jdk");
    let trusted = spec(&row(ProducerName::ScipJava, TrustProfile::Trusted));
    assert!(!trusted.env.contains_key("COURSIER_MODE"));
}

/// #1510: trusted runs share the Trellis-owned Gradle and Maven homes under the declared
/// HOME's caches, and the JDK's `bin` is first on the PATH.
#[test]
fn trusted_java_disables_gradle_daemon_and_shares_build_tool_homes() {
    let trusted = spec(&row(ProducerName::ScipJava, TrustProfile::Trusted));
    assert_eq!(trusted.env["GRADLE_OPTS"], "-Dorg.gradle.daemon=false");
    assert_eq!(trusted.env["JAVA_HOME"], "/jdk");
    let caches = if cfg!(target_os = "macos") {
        "/home/dev/Library/Caches/Trellis/producers"
    } else {
        "/home/dev/.cache/trellis/producers"
    };
    assert_eq!(trusted.env["GRADLE_USER_HOME"], format!("{caches}/gradle"));
    assert_eq!(trusted.env["MAVEN_USER_HOME"], format!("{caches}/maven"));
    // Only a Maven build gets the Java `user.home` override.
    assert!(!trusted.env.contains_key("JDK_JAVA_OPTIONS"));
    let maven_row = row(ProducerName::ScipJava, TrustProfile::Trusted);
    let mut maven_rules = profiles::rules(&maven_row);
    maven_rules.args.push(("--build-tool", "Maven".into()));
    let pin = maven_row.target.pin().unwrap();
    let maven = profiles::command(
        &maven_row,
        &resolution(),
        &declared(),
        None,
        &pin,
        &maven_rules,
        RUN,
        8192,
    );
    assert_eq!(
        maven.env["JDK_JAVA_OPTIONS"],
        format!("-Duser.home=\"{caches}/maven\" -Dmaven.repo.local=\"{caches}/maven/repository\"")
    );
    assert!(!maven.env.contains_key("MAVEN_OPTS"));
    assert!(
        trusted.env["PATH"].starts_with("/jdk/bin:"),
        "{}",
        trusted.env["PATH"]
    );
    let row = row(ProducerName::ScipJava, TrustProfile::Trusted);
    let created: Vec<String> = profiles::created_caches(&row, &declared())
        .iter()
        .map(|dir| dir.display().to_string())
        .collect();
    assert_eq!(
        created,
        [format!("{caches}/gradle"), format!("{caches}/maven")]
    );
    assert!(
        profiles::created_caches(
            &self::row(ProducerName::ScipJava, TrustProfile::Restricted),
            &declared()
        )
        .is_empty()
    );
}

#[test]
fn rust_analyzer_disables_rustup_auto_install() {
    let rust = spec(&row(ProducerName::RustAnalyzer, TrustProfile::Trusted));
    assert_eq!(rust.env["RUSTUP_AUTO_INSTALL"], "0");
    assert_eq!(rust.env["CARGO_TARGET_DIR"], format!("{RUN}/target"));
    assert_eq!(rust.env["PATH"], "/cargo/bin:/usr/bin:/bin");
}

#[test]
fn rust_restricted_is_refused() {
    let error = profiles::row(
        Target::Real(ProducerName::RustAnalyzer),
        TrustProfile::Restricted,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        error,
        "profile_unsupported: rust-analyzer cannot disable build scripts or proc macros"
    );
    assert!(
        profiles::refusal(
            Target::Real(ProducerName::RustAnalyzer),
            TrustProfile::Trusted
        )
        .is_none()
    );
    let trusted = profiles::policies(&row(ProducerName::RustAnalyzer, TrustProfile::Trusted));
    assert_eq!(trusted.rust_build_scripts.decision, Decision::Allow);
    assert_eq!(trusted.rust_proc_macros.decision, Decision::Allow);
}

#[test]
fn restricted_java_reports_processors_structural() {
    let restricted = profiles::policies(&row(ProducerName::ScipJava, TrustProfile::Restricted));
    for policy in [
        &restricted.annotation_processors,
        &restricted.java_build_logic,
    ] {
        assert_eq!(policy.decision, Decision::Deny);
        assert_eq!(policy.enforcement, Enforcement::Structural);
    }
    assert_eq!(restricted.network.decision, Decision::Deny);
    assert!(!restricted.network.detail.contains("COURSIER"));
    let trusted = profiles::policies(&row(ProducerName::ScipJava, TrustProfile::Trusted));
    assert_eq!(trusted.annotation_processors.decision, Decision::Allow);
    assert!(trusted.network.detail.contains("download"));
}

#[test]
fn javascript_profiles_invoke_no_package_manager() {
    for producer in [ProducerName::ScipTypescript] {
        for trust in [TrustProfile::Restricted, TrustProfile::Trusted] {
            let row = row(producer, trust);
            let argv = spec(&row).argv;
            for manager in ["npm", "npx", "yarn", "pnpm", "bun"] {
                assert!(!argv.iter().any(|a| a == manager));
            }
            let policies = profiles::policies(&row);
            assert_eq!(
                policies.javascript_lifecycle_scripts.decision,
                Decision::Deny
            );
            assert_eq!(
                policies.javascript_lifecycle_scripts.enforcement,
                Enforcement::Structural
            );
            assert_eq!(policies.package_manager.decision, Decision::Deny);
        }
    }
}

#[test]
fn python_restricted_runs_no_interpreter_and_reads_no_environment() {
    let row = row(ProducerName::Pyrefly, TrustProfile::Restricted);
    let spec = spec(&row);
    assert_eq!(spec.env["PATH"], format!("{RUN}/bin"));
    assert!(spec.bin_links.is_empty());
    assert!(spec.argv.contains(&"--skip-interpreter-query".to_owned()));
    // The resolution's site-packages is the trusted profile's only.
    assert!(!spec.argv.contains(&"--site-package-path".to_owned()));
    assert!(!spec.argv.contains(&"--python-version".to_owned()));
    let rules = profiles::rules(&row);
    assert_eq!(rules.omit[0].path, "pyproject.toml");
    assert_eq!(rules.omit[1].path, "pyrightconfig.json");
    // #1508: the other configs that can name an interpreter or search paths, now captured.
    let omitted: Vec<&str> = rules.omit.iter().map(|omission| &*omission.path).collect();
    assert_eq!(
        omitted[2..],
        ["pyrefly.toml", ".pyrefly.toml", "mypy.ini"],
        "pytest's configs are supplied in both profiles"
    );
    assert_eq!(rules.generated.len(), 1);
    assert_eq!(rules.generated[0].path, "worktree/pyproject.toml");
    assert_eq!(rules.generated[0].bytes, profiles::PYREFLY_PROJECT_CONFIG);
    assert!(rules.generated[0].default_only);
    let policies = profiles::policies(&row);
    assert_eq!(
        policies.python_environment_inspection.decision,
        Decision::Deny
    );
    assert_eq!(
        policies.python_environment_inspection.enforcement,
        Enforcement::ProducerFlag
    );
    assert_eq!(policies.package_manager.decision, Decision::Deny);
    assert_eq!(
        policies.javascript_lifecycle_scripts.decision,
        Decision::NotApplicable
    );
}

#[test]
fn python_trusted_names_the_declared_interpreters_site_packages() {
    let row = row(ProducerName::Pyrefly, TrustProfile::Trusted);
    let spec = spec(&row);
    assert_eq!(spec.env["PATH"], "/usr/bin:/bin");
    assert!(spec.bin_links.is_empty());
    let rules = profiles::rules(&row);
    assert!(rules.omit.is_empty());
    // Written only when the checkout supplies no pyproject.toml.
    assert_eq!(rules.generated[0].path, "worktree/pyproject.toml");
    assert!(rules.generated[0].default_only);
    assert_eq!(
        profiles::policies(&row)
            .python_environment_inspection
            .decision,
        Decision::Allow
    );
    // Without a site-packages directory, none is named; no interpreter is queried either way.
    let mut bare = resolution();
    bare.site_packages = None;
    let pin = row.target.pin().unwrap();
    let argv = profiles::command(
        &row,
        &bare,
        &declared(),
        None,
        &pin,
        &profiles::rules(&row),
        RUN,
        8192,
    )
    .argv;
    assert!(argv.contains(&"--skip-interpreter-query".to_owned()));
    assert!(!argv.contains(&"--site-package-path".to_owned()));
}

/// #1506: Pyrefly exits 1 when the check found type errors after writing its index; that exit
/// writes an index for Pyrefly only.
#[test]
fn only_pyrefly_writes_its_index_on_exit_one() {
    for row in rows(true) {
        assert!(profiles::exit_writes_index(&row, 0));
        assert_eq!(
            profiles::exit_writes_index(&row, 1),
            row.target == Target::Real(ProducerName::Pyrefly),
            "{row:?}"
        );
        for code in [2, 3, 101, 134, -1] {
            assert!(!profiles::exit_writes_index(&row, code), "{row:?} {code}");
        }
    }
}

#[test]
fn child_env_keys_per_profile_are_closed() {
    let base = ["HOME", "LANG", "PATH", "TMPDIR"];
    let with = |extra: &[&str]| {
        let mut all: Vec<String> = base.iter().chain(extra).map(|s| (*s).to_owned()).collect();
        all.sort();
        all
    };
    let ts = row(ProducerName::ScipTypescript, TrustProfile::Restricted);
    assert_eq!(keys(&ts), with(&[]));
    assert_eq!(
        keys(&row(ProducerName::Pyrefly, TrustProfile::Trusted)),
        with(&[])
    );
    assert_eq!(
        keys(&profiles::row(Target::Stub, TrustProfile::Trusted).unwrap()),
        with(&[])
    );
    assert_eq!(
        keys(&row(ProducerName::ScipJava, TrustProfile::Restricted)),
        with(&["JAVA_HOME"])
    );
    assert_eq!(
        keys(&row(ProducerName::ScipJava, TrustProfile::Trusted)),
        with(&[
            "GRADLE_OPTS",
            "GRADLE_USER_HOME",
            "JAVA_HOME",
            "MAVEN_USER_HOME"
        ])
    );
    assert_eq!(
        keys(&row(ProducerName::RustAnalyzer, TrustProfile::Trusted)),
        with(&[
            "CARGO_HOME",
            "CARGO_TARGET_DIR",
            "RUSTUP_AUTO_INSTALL",
            "RUSTUP_HOME"
        ])
    );
    for row in rows(true) {
        let spec = spec(&row);
        assert_eq!(spec.env["HOME"], format!("{RUN}/home"));
        assert_eq!(spec.env["TMPDIR"], format!("{RUN}/tmp"));
        assert!(
            spec.env["PATH"].ends_with("/usr/bin:/bin") || spec.env["PATH"] == format!("{RUN}/bin")
        );
    }
}

fn consistent_tables() -> Vec<(String, GenerationTable)> {
    let mut tables: Vec<_> = rows(true)
        .iter()
        .map(|row| {
            (
                format!("{} {:?}", row.target.name(), row.trust),
                profiles::run_generation(row, &resolution()),
            )
        })
        .collect();
    tables.push(("pickup".into(), profiles::pickup_generation()));
    tables
}

#[test]
fn observed_and_asserted_partition_components() {
    for (name, table) in consistent_tables() {
        assert!(table.is_consistent(), "{name}");
        let mut all: Vec<_> = table.observed.iter().chain(&table.asserted).collect();
        all.sort();
        assert_eq!(all.len(), 7, "{name}");
    }
    let mut broken = profiles::pickup_generation();
    broken.observed.push(Component::Source);
    assert!(!broken.is_consistent());
}

#[test]
fn runtime_list_nonempty_iff_runtime_observed() {
    for (name, table) in consistent_tables() {
        assert_eq!(
            !table.runtime.is_empty(),
            table.observed.contains(&Component::Runtime),
            "{name}"
        );
    }
    let node = profiles::run_generation(
        &row(ProducerName::ScipTypescript, TrustProfile::Restricted),
        &resolution(),
    );
    assert_eq!(node.runtime.len(), 1);
    assert_eq!(node.runtime[0].name, "node");
    assert_eq!(
        node.observed,
        [
            Component::Source,
            Component::Config,
            Component::DependencyManifests,
            Component::ProducerVersion,
            Component::Runtime
        ]
    );
    for producer in [ProducerName::ScipJava, ProducerName::RustAnalyzer] {
        let table = profiles::run_generation(&row(producer, TrustProfile::Trusted), &resolution());
        assert!(table.runtime.is_empty());
        assert!(table.asserted.contains(&Component::Runtime));
        assert!(table.observed.contains(&Component::ProducerExecutable));
    }
    let stub = profiles::run_generation(
        &profiles::row(Target::Stub, TrustProfile::Restricted).unwrap(),
        &resolution(),
    );
    assert_eq!(stub.observed.len(), 3);
    assert!(profiles::pickup_generation().observed.is_empty());
}

/// #1510: a path with spaces stays one `JDK_JAVA_OPTIONS` argument; one with a double quote is
/// single-quoted; one with both quote characters cannot be quoted, and a Maven home like that is
/// refused, typed.
#[test]
fn java_options_are_quoted() {
    assert_eq!(
        profiles::java_option_quoted("/Users/a b/Library/Caches").unwrap(),
        "\"/Users/a b/Library/Caches\""
    );
    assert_eq!(profiles::java_option_quoted("/x\"y").unwrap(), "'/x\"y'");
    assert_eq!(profiles::java_option_quoted("/x'y").unwrap(), "\"/x'y\"");
    assert_eq!(profiles::java_option_quoted("/x'\"y"), None);
    let both = Declared::new(&Environment {
        path: "/usr/bin".into(),
        home: "/home/o'b\"x".into(),
        ..Environment::default()
    })
    .unwrap();
    let error = profiles::maven_java_options(&both).unwrap_err().to_string();
    assert!(
        error.starts_with("invalid_request: the Trellis Maven home"),
        "{error}"
    );
    assert!(profiles::maven_java_options(&declared()).is_ok());
}
