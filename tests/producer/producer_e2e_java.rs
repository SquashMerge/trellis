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

/// The trusted plan of the Gradle 9 fixture (#1510): the checkout's wrapper is supplied and
/// runs the build, the root build file's JDK 25 toolchain selects the JDK passed as
/// `JAVA_HOME`, and the Trellis-owned Gradle home is declared. Planning runs nothing.
fn check_gradle_plan(plan: &serde_json::Value) {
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
    assert_eq!(setting("java.buildLauncher")["value"], "gradlew");
    // The wrapper and the build inputs the retained revision does not hold: buildSrc and the
    // version catalog. Root and module build files are retained, so they keep their bytes.
    let generated: Vec<&str> = plan["inputs"]["generatedConfig"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    for path in [
        "worktree/gradlew",
        "worktree/gradle/wrapper/gradle-wrapper.jar",
        "worktree/gradle/wrapper/gradle-wrapper.properties",
        "worktree/gradle/libs.versions.toml",
        "worktree/buildSrc/build.gradle",
        "worktree/buildSrc/src/main/groovy/demo.java-library-conventions.gradle",
    ] {
        assert!(generated.contains(&path), "{path}: {generated:?}");
    }
    assert!(
        setting("java.buildInputs")["value"]["files"]
            .as_u64()
            .unwrap()
            >= 6
    );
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
    assert_eq!(plan["command"]["argv"][4], "--build-tool");
    assert_eq!(plan["command"]["argv"][5], "Gradle");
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
    check_gradle_plan(&plan);
}

/// #1510 evidence: `trellis producer install scip-java` downloads and verifies the pinned
/// release launcher into the test's `HOME`, and a trusted run indexes the Gradle 9.9.3 / JDK 25
/// fixture through its wrapper: a multi-project build whose `lib` module applies a `buildSrc`
/// convention plugin and reads the root version catalog. The generated source the build writes under `build/` is
/// dropped before admission and counted; the import covers every fixture source.
fn gradle_install_and_import() -> String {
    use std::process::Command;
    let checkout = crate::support::start_checkout(
        |root| real::copy_tree(&real::fixture_dir(GRADLE), root),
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
    check_gradle_plan(&plan);
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let before = crate::support::workspace_tree_digest(&checkout.root);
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
    let omitted = &reply["buildOutputOmitted"];
    assert!(omitted["documents"].as_u64().unwrap() >= 1, "{reply}");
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
        crate::support::workspace_tree_digest(&checkout.root),
        before,
        "the run changed the workspace"
    );
    let line = format!(
        "E2E-EVIDENCE producer=scip-java version={} install=verified trustProfile=trusted buildLauncher=gradlew toolchain=25 state=done publishedRevision={} documents={covered} facts={claims} buildOutputOmitted={} treeDigestUnchanged=true",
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
