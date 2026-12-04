//! The real resident Pyrefly driver (#1508). The equality harness compares the driver with
//! `pyrefly check --report-scip` on the probe corpus (with its adversarial and reload probes);
//! and a daemon's automatic runs use a resident server, a full emission first and a delta
//! after, whose evidence equals a full import's at the same revision (the issue's acceptance
//! check). The driver is built outside Trellis's workspace (`tools/resident-pyrefly/build.py
//! build`) and named by `TRELLIS_PYREFLY_DRIVER_BIN`; the pinned `pyrefly` is found on the
//! declared `PATH`. Each test skips with `SKIP producer_unavailable: <reason>` when either is
//! missing (CI), and has a strict `#[ignore]` variant that fails instead. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::producer_auto::Mcp;
use crate::real::{self, Availability};
use crate::support::{self, start_checkout};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

const PRODUCER: &str = "pyrefly";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The driver binary under test and the `pyrefly` on the declared `PATH`, when both are there.
fn provisioned(availability: Availability) -> Option<(PathBuf, PathBuf)> {
    let driver = std::env::var_os("TRELLIS_PYREFLY_DRIVER_BIN")
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    let path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .unwrap_or_default();
    let cli = std::env::split_paths(&path)
        .map(|dir| dir.join("pyrefly"))
        .find(|candidate| candidate.is_file());
    match (driver, cli) {
        (Some(driver), Some(cli)) => Some((driver, cli)),
        (driver, _) => {
            let reason = if driver.is_none() {
                "TRELLIS_PYREFLY_DRIVER_BIN names no driver binary"
            } else {
                "no pyrefly on the declared PATH"
            };
            assert!(
                availability == Availability::SkipIfUnavailable,
                "{PRODUCER}: producer_unavailable: {reason}"
            );
            println!("SKIP producer_unavailable: {PRODUCER}: {reason}");
            None
        }
    }
}

/// The equality harness over the probe corpus.
fn harness(availability: Availability) -> Option<String> {
    let (driver, cli) = provisioned(availability)?;
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path().join("result.json");
    let fixtures = repo().join("tests/fixtures/resident-pyrefly");
    let output = Command::new("python3")
        .arg("-I")
        .arg(repo().join("tools/resident-pyrefly/harness.py"))
        .arg("--driver")
        .arg(&driver)
        .arg("--pyrefly")
        .arg(&cli)
        .arg("--out")
        .arg(&out)
        .arg("--scratch")
        .arg(scratch.path().join("work"))
        .arg("--corpus")
        .arg(format!(
            "probe={}:{}",
            fixtures.join("probe").display(),
            fixtures.join("probe-steps.json").display()
        ))
        .arg("--site")
        .arg(format!("probe={}", fixtures.join("site").display()))
        .arg("--corpus")
        .arg(format!(
            "producers-python={}",
            real::fixture_dir("python").display()
        ))
        .args(["--generate", "producers-python=4"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "harness failed:\n{stdout}\n{stderr}"
    );
    let result: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["result"], "passed", "{result}");
    let line = format!(
        "E2E-EVIDENCE producer=pyrefly resident harness corpora={} steps={}",
        result["corpora"], result["steps"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn the_resident_pyrefly_driver_equals_the_cli_on_the_probe_corpus() {
    harness(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn the_resident_pyrefly_driver_equals_the_cli_on_the_probe_corpus_strict() {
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

fn edit(checkout: &support::Checkout, path: &str, text: &str) {
    let revision = || support::producer_status(checkout)["head"]["sourceRevision"].clone();
    let before = revision();
    fs::write(checkout.root.join(path), text).unwrap();
    trellis::testing::wait_until("head moved", || revision() != before);
}

/// `value` without what names a batch, a capture or an answer rather than the evidence.
fn evidence(value: &Value) -> Value {
    const NAMES: [&str; 10] = [
        "provenance",
        "provenanceId",
        "semanticBases",
        "semanticBasisRef",
        "basisRef",
        "basis",
        "requestId",
        "capturedProofId",
        "artifactHash",
        "liveMarker",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| !NAMES.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), evidence(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(evidence).collect()),
        other => other.clone(),
    }
}

/// The semantic answers about `name`: its outgoing calls and its references.
fn answers(mcp: &mut Mcp, name: &str) -> Value {
    let mut symbol = Value::Null;
    trellis::testing::wait_until("the symbol is indexed", || {
        let found = mcp.tool(
            "trellis_find_symbols",
            json!({"schemaVersion": 1, "query": name, "limit": 5}),
        );
        symbol = found["data"]["symbols"][0]["symbolId"].clone();
        symbol.is_string()
    });
    let calls = mcp.tool(
        "trellis_outgoing_calls",
        json!({"schemaVersion": 1, "symbolId": symbol, "limit": 50}),
    );
    let references = mcp.tool(
        "trellis_references",
        json!({"schemaVersion": 1, "symbolId": symbol, "limit": 50}),
    );
    json!({"calls": evidence(&calls["data"]), "references": evidence(&references["data"])})
}

/// A daemon's automatic runs of real Pyrefly through its resident server, and the delta's
/// answers against a full import at the same revision.
fn resident_runs(availability: Availability) -> Option<String> {
    let (driver, _) = provisioned(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.push((name, value));
    env.push(support::native_watcher());
    env.push((
        "TRELLIS_TEST_PYREFLY_DRIVER".to_owned(),
        driver.display().to_string(),
    ));
    let checkout = start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("python"), root);
            fs::create_dir(root.join(".git")).unwrap();
        },
        &env,
    );
    let manual_run = |checkout: &support::Checkout| -> Option<Value> {
        let plan =
            availability.resolve(PRODUCER, real::plan(checkout, PRODUCER, "restricted", &[]))?;
        let hash = plan["planSha256"].as_str().unwrap().to_owned();
        let output = real::producer_command(
            checkout,
            "run",
            PRODUCER,
            &["--trust", "restricted", "--plan-sha256", &hash],
        )
        .output()
        .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["outcome"], "imported", "{reply}");
        Some(reply)
    };
    manual_run(&checkout)?;
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "pkg/a.py",
        "def greet(name):\n    return \"hi \" + name\n",
    );
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");

    // A root pytest config reaches the real server as one of its inputs and restarts it
    // (#1521 review): its new server's first use is a full emission.
    edit(&checkout, "pytest.ini", "[pytest]\npython_files = *.py\n");
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full (inputs changed)");

    edit(
        &checkout,
        "pkg/b.py",
        "from pkg.a import greet\n\n\ndef welcome(user):\n    return greet(user) + greet(\"!\")\n",
    );
    let records = ended(&checkout, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert_eq!(records[2]["resident"], "resident: delta", "{}", records[2]);

    // The issue's acceptance: the delta's evidence equals a full import's.
    let mut mcp = Mcp::handshake(Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    let from_delta = answers(&mut mcp, "welcome");
    // No automatic run takes the head the manual run imports.
    support::write_producers_toml(&checkout.root, "");
    manual_run(&checkout)?;
    let from_full = answers(&mut mcp, "welcome");
    assert_eq!(from_delta, from_full);
    assert!(
        from_full["calls"].to_string().contains("greet"),
        "the calls are bound: {from_full}"
    );
    let line =
        "E2E-EVIDENCE producer=pyrefly resident runs=full,delta evidenceEqualFull=true".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_pyrefly_driver() {
    resident_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_pyrefly_driver_strict() {
    assert!(resident_runs(Availability::Required).is_some());
}
