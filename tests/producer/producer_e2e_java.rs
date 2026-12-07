//! Real scip-java through the restricted profile, and (#1510) through the trusted profile on a
//! Gradle 9 wrapper project. The default variants skip with
//! `SKIP producer_unavailable: <reason>` when scip-java or a JDK is not provisioned (CI), and
//! download nothing: the trusted one only plans. The strict `#[ignore]` variants fail instead
//! and print an `E2E-EVIDENCE` line on pass; the Gradle one installs scip-java with
//! `trellis producer install` into the test's `HOME` and lets the wrapper download Gradle.
#![cfg(feature = "test-support")]

use crate::real;
use real::{Availability, Case};

const JAVA: Case = Case {
    producer: "scip-java",
    fixture: "java",
    extension: "java",
    trust: "restricted",
};

#[test]
fn scip_java_restricted_end_to_end() {
    real::run_case(&JAVA, Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_java_restricted_end_to_end_strict() {
    assert!(real::run_case(&JAVA, Availability::Required).is_some());
}

/// #717: the build tool the trusted plan derives is the one the pinned scip-java detects. Each
/// case runs the launcher (with a restricted plan's environment) in a directory holding only
/// those build files, with `--build-tool trellis-probe`: that matches no tool, so scip-java
/// reports what it detected and runs no build.
fn build_tool_detection(availability: Availability) -> Option<String> {
    use std::{fs, process::Command};
    use trellis::producer::{
        TrustProfile,
        profiles::Rules,
        settings,
        worktree::{RetainedInputs, RootInput},
    };
    let checkout = crate::support::start_checkout(
        |root| real::copy_tree(&real::fixture_dir("java"), root),
        &[],
    );
    let plan = availability.resolve(
        "scip-java",
        real::plan(&checkout, "scip-java", "restricted", &[]),
    )?;
    let launcher = plan["command"]["argv"][0].as_str().unwrap().to_owned();
    let env = plan["command"]["env"].as_object().unwrap().clone();
    // #1510: 0.14 also detects Gradle by a root `gradlew`.
    let cases: [&[&str]; 11] = [
        &[],
        &["pom.xml"],
        &["build.gradle"],
        &["build.gradle.kts"],
        &["settings.gradle"],
        &["settings.gradle.kts"],
        &["gradle.properties"],
        &["pom.xml", "build.gradle"],
        &["gradlew"],
        &["settings.gradle.kts", "gradlew"],
        &["pom.xml", "gradlew"],
    ];
    for files in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("w");
        for sub in ["w", "home", "tmp"] {
            fs::create_dir(dir.path().join(sub)).unwrap();
        }
        for file in files {
            fs::write(root.join(file), "\n").unwrap();
        }
        let mut command = Command::new(&launcher);
        command
            .args(["index", "--output"])
            .arg(dir.path().join("index.scip"))
            .args(["--build-tool", "trellis-probe"])
            .current_dir(&root)
            .env_clear();
        for (name, value) in &env {
            command.env(name, value.as_str().unwrap());
        }
        command
            .env("HOME", dir.path().join("home"))
            .env("TMPDIR", dir.path().join("tmp"));
        let output = command.output().unwrap();
        let text = String::from_utf8_lossy(&[output.stdout, output.stderr].concat())
            .split('\u{1b}')
            .map(|part| match part.find('m') {
                Some(end) if part.starts_with('[') => &part[end + 1..],
                _ => part,
            })
            .collect::<String>();
        let detected: Vec<&str> = if text.contains("No build tool detected") {
            Vec::new()
        } else {
            let (_, rest) = text
                .split_once("Automatically detected the build tool(s) ")
                .unwrap_or_else(|| panic!("{files:?}: unexpected scip-java output: {text}"));
            let (list, _) = rest.split_once(" but none").unwrap();
            list.split(", ").collect()
        };
        let inputs = RetainedInputs {
            config: files
                .iter()
                .map(|file| RootInput {
                    path: (*file).into(),
                    bytes: b"\n".to_vec(),
                })
                .collect(),
            dependencies: Vec::new(),
        };
        let derived = settings::java(
            &mut Rules::default(),
            &inputs,
            TrustProfile::Trusted,
            None,
            &root,
        );
        match (detected.as_slice(), derived) {
            ([], Ok(settings)) => assert!(settings[0].value.is_null(), "{files:?}"),
            ([tool], Ok(settings)) => assert_eq!(settings[0].value, *tool, "{files:?}"),
            ([_, _, ..], Err(error)) => {
                assert!(
                    error.to_string().contains("select Maven and Gradle"),
                    "{error}"
                )
            }
            (detected, derived) => {
                panic!("{files:?}: scip-java detected {detected:?}, the plan derived {derived:?}")
            }
        }
    }
    let line = format!(
        "E2E-EVIDENCE producer=scip-java buildToolDetection=matched cases={}",
        cases.len()
    );
    println!("{line}");
    Some(line)
}

#[test]
fn scip_java_build_tool_detection_matches_the_plan() {
    build_tool_detection(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_java_build_tool_detection_matches_the_plan_strict() {
    assert!(build_tool_detection(Availability::Required).is_some());
}

const GRADLE: &str = "java-gradle";

/// The trusted plan of the Gradle 9 fixture (#1510, #1528): the run is in the checkout, where
/// the wrapper runs the build, so nothing is supplied; the root build file's JDK 25 toolchain
/// selects the JDK passed as `JAVA_HOME`, and the Trellis-owned Gradle home is declared.
/// Planning runs nothing.
fn check_gradle_plan(plan: &serde_json::Value, checkout: &std::path::Path) {
    assert_eq!(plan["producer"]["verification"]["result"], "verified");
    let setting = |name: &str| {
        plan["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|setting| setting["name"] == name)
            .unwrap_or_else(|| panic!("no {name}: {plan}"))
            .clone()
    };
    assert_eq!(setting("java.buildTool")["value"], "Gradle");
    assert_eq!(setting("java.toolchain")["value"], 25);
    let launcher = setting("java.buildLauncher");
    assert_eq!(launcher["value"], "gradlew");
    let wrapper: Vec<&str> = launcher["from"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        wrapper,
        [
            "gradlew",
            "gradle/wrapper/gradle-wrapper.jar",
            "gradle/wrapper/gradle-wrapper.properties"
        ]
    );
    assert_eq!(
        plan["inputs"]["generatedConfig"],
        serde_json::json!([]),
        "{plan}"
    );
    assert_eq!(plan["command"]["cwd"], checkout.to_str().unwrap(), "{plan}");
    let env = &plan["command"]["env"];
    let java_home = env["JAVA_HOME"].as_str().unwrap();
    let release = std::fs::read_to_string(std::path::Path::new(java_home).join("release")).unwrap();
    assert!(release.contains("JAVA_VERSION=\"25"), "{release}");
    assert!(
        env["GRADLE_USER_HOME"]
            .as_str()
            .unwrap()
            .ends_with("producers/gradle"),
        "{env}"
    );
    assert!(env.get("COURSIER_MODE").is_none(), "{env}");
    let argv = &plan["command"]["argv"];
    assert_eq!(argv[4], "--build-tool");
    assert_eq!(argv[5], "Gradle");
    // scip-java's own intermediate files stay in the run's private tmp.
    assert_eq!(argv[6], "--targetroot");
    assert!(
        argv[7].as_str().unwrap().ends_with("/tmp/scip-targetroot"),
        "{argv}"
    );
}

/// Make `root` a Git checkout with one commit, under a Git configuration of its own (#1528).
fn git_commit_all(root: &std::path::Path) {
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "fixture"],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

/// The digest of `root` without the build's own state (#1528): the `build/` and `.gradle/`
/// directories a build writes in the checkout. Every other directory by name, and every other
/// file with its bytes, size and mtime.
fn captured_tree_digest(root: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::MetadataExt;
    fn walk(root: &std::path::Path, dir: &std::path::Path, hasher: &mut Sha256) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir()
                && matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("build" | ".gradle")
                )
            {
                continue;
            }
            let relative = path.strip_prefix(root).unwrap().display().to_string();
            // A directory's own size and mtime change when the build adds its `build/`.
            if meta.is_dir() {
                hasher.update(format!("{relative}\0dir\n"));
                walk(root, &path, hasher);
                continue;
            }
            hasher.update(format!(
                "{relative}\0{}\0{}\0{}\n",
                hex::encode(Sha256::digest(std::fs::read(&path).unwrap())),
                meta.len(),
                meta.mtime_nsec() + meta.mtime() * 1_000_000_000
            ));
        }
    }
    let mut hasher = Sha256::new();
    walk(root, root, &mut hasher);
    hex::encode(hasher.finalize())
}

/// The default variant: the trusted plan of the Gradle 9 fixture, with nothing run.
#[test]
fn scip_java_trusted_gradle_plan_uses_the_wrapper_and_toolchain() {
    let checkout = crate::support::start_checkout(
        |root| real::copy_tree(&real::fixture_dir(GRADLE), root),
        &[],
    );
    let Some(plan) = Availability::SkipIfUnavailable.resolve(
        "scip-java",
        real::plan(&checkout, "scip-java", "trusted", &[]),
    ) else {
        return;
    };
    check_gradle_plan(&plan, &checkout.root);
}

/// #1510 evidence: `trellis producer install scip-java` downloads and verifies the pinned
/// release launcher into the test's `HOME`, and a trusted run indexes the Gradle 9.9.3 / JDK 25
/// fixture through its wrapper: a multi-project build whose `lib` module applies a `buildSrc`
/// convention plugin and reads the root version catalog. The generated sources the build writes
/// under `build/` are dropped before admission and counted; the import covers every fixture
/// source. #1528: the fixture is a Git checkout and its build reads `git rev-parse HEAD`, as
/// gradle-git-properties does, so it indexes only in the real checkout. The run leaves every
/// file outside the build's own `build/` and `.gradle/` as it was.
fn gradle_install_and_import() -> String {
    use std::process::Command;
    let checkout = crate::support::start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir(GRADLE), root);
            git_commit_all(root);
        },
        &[],
    );
    let env = real::real_producer_env();
    let real_path = env
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, path)| path.clone())
        .unwrap();
    // The installed launcher comes first, before any other scip-java on the host.
    let path = format!("{}:{real_path}", checkout.home.join(".local/bin").display());
    let command = |args: &[&str]| -> Command {
        let mut command = checkout.cli();
        for (name, value) in &env {
            command.env(name, value);
        }
        command.env("PATH", &path).args(args);
        command
    };
    let install = command(&["producer", "install", "scip-java", "--yes", "--json"])
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        crate::child::failure(format_args!("scip-java install failed"), &install, None)
    );
    let installed: serde_json::Value = serde_json::from_slice(&install.stdout).unwrap();
    assert_eq!(installed["state"], "ready", "{installed}");

    let workspace = checkout.root.display().to_string();
    let plan = command(&[
        "producer",
        "plan",
        "--workspace",
        &workspace,
        "--producer",
        "scip-java",
        "--trust",
        "trusted",
    ])
    .output()
    .unwrap();
    assert!(
        plan.status.success(),
        "{}",
        crate::child::failure(format_args!("scip-java plan failed"), &plan, None)
    );
    let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    check_gradle_plan(&plan, &checkout.root);
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let before = captured_tree_digest(&checkout.root);
    let output = command(&[
        "producer",
        "run",
        "--workspace",
        &workspace,
        "--producer",
        "scip-java",
        "--trust",
        "trusted",
        "--plan-sha256",
        &hash,
        "--timeout-secs",
        "1800",
    ])
    .output()
    .unwrap();
    let daemon = checkout.daemon_stderr();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{}",
            crate::child::failure(
                format_args!("scip-java run: no JSON on stdout ({error})"),
                &output,
                Some(&daemon),
            )
        )
    });
    assert!(
        output.status.success() && reply["state"] == "done",
        "{}",
        crate::child::failure(
            format_args!("scip-java run did not finish done: {reply}"),
            &output,
            Some(&daemon),
        )
    );
    assert_eq!(reply["outcome"], "imported", "{reply}");
    // Generated.java and GitInfo.java.
    let omitted = &reply["buildOutputOmitted"];
    assert!(omitted["documents"].as_u64().unwrap() >= 2, "{reply}");
    let report = &reply["import"]["report"];
    let artifacts = report["artifacts"].as_array().unwrap();
    let covered: u64 = artifacts
        .iter()
        .filter_map(|a| a["documents"].as_u64())
        .sum();
    let claims: u64 = artifacts.iter().filter_map(|a| a["claims"].as_u64()).sum();
    // A, B and the `lib` module's Helper.
    assert!(covered >= 3, "{report}");
    assert!(claims > 0, "{report}");
    assert_eq!(
        captured_tree_digest(&checkout.root),
        before,
        "the run changed the checkout outside the build's own output"
    );
    // The build ran in the checkout: its output is there, scip-java's own files are not.
    assert!(
        checkout
            .root
            .join("build/generated/sources/git/demo/GitInfo.java")
            .is_file()
    );
    assert!(!checkout.root.join("build/scip-targetroot").exists());
    let line = format!(
        "E2E-EVIDENCE producer=scip-java version={} install=verified trustProfile=trusted buildLauncher=gradlew toolchain=25 inCheckout=true gitHead=read state=done publishedRevision={} documents={covered} facts={claims} buildOutputOmitted={} treeDigestUnchanged=true",
        plan["producer"]["version"].as_str().unwrap(),
        reply["import"]["publishedRevision"],
        omitted["documents"],
    );
    println!("{line}");
    line
}

#[test]
#[ignore = "strict real-producer evidence: installs scip-java and downloads Gradle"]
fn scip_java_gradle_install_and_import_strict() {
    gradle_install_and_import();
}

/// #1528 (supervisor ruling): `planSha256` binds the launcher, so a trusted run derives
/// `java.buildLauncher` again just before the producer starts. The daemon is held right after
/// it compared the plan (the PRESLOT hook); the wrapper's executable bit is flipped there, in
/// either direction; the run then fails `plan_changed` and no producer starts. Planning and the
/// refusal run nothing, so the default variant needs only scip-java and a JDK, and a stand-in
/// `gradle` on the PATH (never run) lets the PATH launcher resolve.
fn launcher_change_after_the_plan_comparison(availability: Availability) -> Option<()> {
    use std::os::unix::{fs::PermissionsExt, net::UnixStream};
    use std::process::Stdio;
    let mode = |path: &std::path::Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let real_path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, path)| path)
        .unwrap();
    for (what, approved_mode, changed_mode, approved) in [
        ("wrapper to PATH", 0o755, 0o644, "gradlew"),
        ("PATH to wrapper", 0o644, 0o755, "gradle"),
    ] {
        let hooks = tempfile::Builder::new()
            .prefix("hook-")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = hooks.path().join("preslot.sock");
        let checkout = crate::support::start_checkout(
            |root| real::copy_tree(&real::fixture_dir(GRADLE), root),
            &[(
                "TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET".to_owned(),
                socket.display().to_string(),
            )],
        );
        let gradlew = checkout.root.join("gradlew");
        mode(&gradlew, approved_mode);
        let bin = hooks.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("gradle"), b"#!/bin/sh\nexit 97\n").unwrap();
        mode(&bin.join("gradle"), 0o755);
        let path = format!("{}:{real_path}", bin.display());
        let command = |verb: &str, extra: &[&str]| {
            let mut command = real::producer_command(&checkout, verb, "scip-java", extra);
            command.env("PATH", &path);
            command
        };
        let output = command("plan", &["--trust", "trusted"]).output().unwrap();
        let planned = if output.status.success() {
            Ok(serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap())
        } else {
            let text = String::from_utf8_lossy(&output.stderr).into_owned();
            match text.split_once("producer_unavailable: ") {
                Some((_, reason)) => Err(reason.trim().to_owned()),
                None => panic!("{what}: plan failed: {text}"),
            }
        };
        let plan = availability.resolve("scip-java", planned)?;
        let launcher = plan["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|setting| setting["name"] == "java.buildLauncher")
            .unwrap()
            .clone();
        assert_eq!(launcher["value"], approved, "{what}: {plan}");
        let hash = plan["planSha256"].as_str().unwrap().to_owned();
        let child = command("run", &["--trust", "trusted", "--plan-sha256", &hash])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let ready = socket.with_extension("ready");
        trellis::testing::wait_until("the run passed its plan comparison", || ready.exists());
        mode(&gradlew, changed_mode);
        UnixStream::connect(&socket).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{what}");
        let reply: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{what}: {}", String::from_utf8_lossy(&output.stderr)));
        assert_eq!(reply["state"], "failed", "{what}: {reply}");
        assert!(
            reply["errorCode"]
                .as_str()
                .unwrap()
                .starts_with("plan_changed: the Java build launcher changed"),
            "{what}: {reply}"
        );
        // No producer started: no process, no diagnostics.
        assert_eq!(
            reply["diagnostics"],
            serde_json::Value::Null,
            "{what}: {reply}"
        );
        assert!(!checkout.root.join("build").exists(), "{what}: a build ran");
    }
    println!("E2E-EVIDENCE producer=scip-java launcherRecheck=planChanged cases=2");
    Some(())
}

#[test]
fn scip_java_launcher_change_after_the_plan_comparison_is_plan_changed() {
    launcher_change_after_the_plan_comparison(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_java_launcher_change_after_the_plan_comparison_is_plan_changed_strict() {
    assert!(launcher_change_after_the_plan_comparison(Availability::Required).is_some());
}
