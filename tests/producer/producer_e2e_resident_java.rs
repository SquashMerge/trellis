//! The real resident scip-java driver (#1547). The equality harness compares the driver with the
//! scip-java CLI on the `java-gradle` fixture with the `resident-java/probe` overlay (overrides
//! across files and Gradle projects, Lombok, records, enums, nested, inner and anonymous classes,
//! lambdas, generics, a test source set), relationships included; and a daemon's automatic runs
//! use a resident server, a full emission first and a delta after. Each test needs scip-java on
//! the declared `PATH` (or `TRELLIS_SCIP_JAVA_BIN`) and a JDK 25, and lets the fixture's wrapper
//! download Gradle and the probe's dependencies into a scratch Gradle home; each skips with
//! `SKIP producer_unavailable: <reason>` when one is missing (CI), and has a strict `#[ignore]`
//! variant that fails instead.
#![cfg(feature = "test-support")]

use crate::real::{self, Availability};
use crate::support::{self, start_checkout};
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

const PRODUCER: &str = "scip-java";

#[test]
#[ignore = "strict bound real Java first FULL and original compiler shards"]
fn compact_join_1663_java_stored_proof() {
    assert!(std::env::var_os("TRELLIS_TEST_1663_JAVA_SHARDS").is_some());
    crate::producer_e2e_resident::compact_producer_proof(
        PRODUCER,
        Some("src/main/java/demo/A.java"),
    );
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The scip-java launcher and the JDK 25 a trusted plan of the fixture resolves. The default
/// variant runs only when `TRELLIS_SCIP_JAVA_BIN` names a launcher: it downloads Gradle and the
/// probe's dependencies, which an ordinary test run must not.
fn provisioned(availability: Availability) -> Option<(PathBuf, PathBuf)> {
    let named = std::env::var_os("TRELLIS_SCIP_JAVA_BIN").map(PathBuf::from);
    if named.is_none() && availability == Availability::SkipIfUnavailable {
        println!("SKIP producer_unavailable: {PRODUCER}: TRELLIS_SCIP_JAVA_BIN names no launcher");
        return None;
    }
    let checkout = start_checkout(
        |root| real::copy_tree(&real::fixture_dir("java-gradle"), root),
        &[],
    );
    let plan = availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "trusted", &[]))?;
    let launcher =
        named.unwrap_or_else(|| PathBuf::from(plan["command"]["argv"][0].as_str().unwrap()));
    let jdk = PathBuf::from(plan["command"]["env"]["JAVA_HOME"].as_str().unwrap());
    Some((launcher, jdk))
}

/// The equality harness over the fixture and the probe overlay.
fn harness(availability: Availability) -> Option<String> {
    let (launcher, jdk) = provisioned(availability)?;
    let scratch = tempfile::Builder::new()
        .prefix("resident-java-")
        .tempdir_in("/tmp")
        .unwrap();
    let out = scratch.path().join("result.json");
    let fixtures = repo().join("tests/fixtures");
    let output = Command::new("python3")
        .arg("-I")
        .arg(repo().join("tools/resident-java/harness.py"))
        .arg("--trellis")
        .arg(env!("CARGO_BIN_EXE_trellis"))
        .arg("--launcher")
        .arg(&launcher)
        .arg("--jdk")
        .arg(&jdk)
        .arg("--out")
        .arg(&out)
        .arg("--scratch")
        .arg(scratch.path().join("work"))
        .arg("--corpus")
        .arg(format!(
            "java-gradle-probe={}+{}:{}",
            fixtures.join("producers/java-gradle").display(),
            fixtures.join("resident-java/probe").display(),
            fixtures.join("resident-java/probe-steps.json").display()
        ))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "harness failed:\n{stdout}\n{stderr}"
    );
    let result: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["result"], "passed", "{result}");
    let line = format!(
        "E2E-EVIDENCE producer=scip-java resident harness steps={} deltaSecs={}",
        result["steps"], result["corpora"][0]["deltaSecs"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn the_resident_java_driver_equals_the_cli_on_the_fixture() {
    harness(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn the_resident_java_driver_equals_the_cli_on_the_fixture_strict() {
    assert!(harness(Availability::Required).is_some());
}

/// Every automatic run record that ended, oldest first.
fn ended(checkout: &support::Checkout, count: usize) -> Vec<Value> {
    let runs = support::state_dir(checkout).join("runs");
    let mut seen = Vec::new();
    trellis::testing::wait_until(&format!("{count} automatic runs ended"), || {
        let mut records: Vec<Value> = fs::read_dir(&runs)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| fs::read(entry.path().join("run.json")).ok())
                    .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .filter(|record| record["origin"] == "auto" && record["finishedAt"].is_u64())
                    .collect()
            })
            .unwrap_or_default();
        records.sort_by_key(|record| record["createdAt"].as_u64());
        seen = records;
        seen.len() >= count
    });
    seen
}

fn edit(checkout: &support::Checkout, path: &str, from: &str, to: &str) {
    let revision = || support::producer_status(checkout)["head"]["sourceRevision"].clone();
    let before = revision();
    let file = checkout.root.join(path);
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text.matches(from).count(), 1, "{path}: {from}");
    fs::write(&file, text.replace(from, to)).unwrap();
    trellis::testing::wait_until("head moved", || revision() != before);
}

/// A daemon's automatic runs of real scip-java through its resident server, in the checkout.
fn resident_runs(availability: Availability) -> Option<String> {
    let (_, _) = provisioned(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.push((name, value));
    env.push(support::native_watcher());
    // The driver this checkout builds, qualified or not yet.
    env.push((
        "TRELLIS_TEST_JAVA_DRIVER_QUALIFIED".to_owned(),
        "1".to_owned(),
    ));
    let checkout = start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("java-gradle"), root);
            for args in [
                &["init", "-q"][..],
                &["add", "-A"],
                &["commit", "-qm", "fixture"],
            ] {
                let status = Command::new("git")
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
                assert!(status.success());
            }
        },
        &env,
    );
    let plan = availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "trusted", &[]))?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        PRODUCER,
        &[
            "--trust",
            "trusted",
            "--plan-sha256",
            &hash,
            "--timeout-secs",
            "1800",
        ],
    )
    .output()
    .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"], "imported", "{reply}");
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "src/main/java/demo/A.java",
        "return Generated.one();",
        "return Generated.one() + 1;",
    );
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");

    edit(
        &checkout,
        "src/main/java/demo/A.java",
        "return Generated.one() + 1;",
        "return Generated.one() + 2;",
    );
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: delta", "{}", records[1]);
    let line = "E2E-EVIDENCE producer=scip-java resident runs=full,delta".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_scip_java_driver() {
    resident_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_scip_java_driver_strict() {
    assert!(resident_runs(Availability::Required).is_some());
}
