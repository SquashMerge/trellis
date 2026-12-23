//! The real resident rust-analyzer driver (#1419). The equality harness compares the driver
//! with `rust-analyzer scip` on the rust-analyzer fixtures; and a daemon's automatic runs use a
//! resident server, a full emission first and a delta after, whose outgoing calls equal a full
//! import's at the same revision (the issue's acceptance check). The driver is built outside
//! Trellis's workspace (`tools/resident-ra/build.py build`) and named by
//! `TRELLIS_RA_DRIVER_BIN`; each test skips with `SKIP producer_unavailable: <reason>` when it,
//! rustup, toolchain 1.99.1 or its rust-analyzer is missing (CI), and has a strict `#[ignore]`
//! variant that fails instead. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::producer_auto::Mcp;
use crate::real::{self, Availability};
use crate::support::{self, start_checkout};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

const PRODUCER: &str = "rust-analyzer";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The driver binary under test, when one is provisioned.
fn driver(availability: Availability) -> Option<PathBuf> {
    let found = std::env::var_os("TRELLIS_RA_DRIVER_BIN")
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    if found.is_none() {
        assert!(
            availability == Availability::SkipIfUnavailable,
            "{PRODUCER}: producer_unavailable: TRELLIS_RA_DRIVER_BIN names no driver binary"
        );
        println!("SKIP producer_unavailable: {PRODUCER}: no resident driver binary");
    }
    found
}

/// The equality harness over the rust-analyzer fixtures.
fn harness(availability: Availability) -> Option<String> {
    let driver = driver(availability)?;
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path().join("result.json");
    let fixtures = repo().join("tests/fixtures");
    let mut command = Command::new("python3");
    command
        .arg("-I")
        .arg(repo().join("tools/resident-ra/harness.py"))
        .arg("--driver")
        .arg(&driver)
        .args(["--toolchain", "1.99.1", "--out"])
        .arg(&out)
        .arg("--scratch")
        .arg(scratch.path().join("work"));
    // Body-only edit steps, and must-escalate cases, on the targets and packages fixtures.
    for name in ["targets", "packages", "dispatch", "inheritance"] {
        let workspace = fixtures.join(format!("scip-rust-analyzer-{name}/workspace"));
        let steps = fixtures.join(format!("resident-ra/{name}-steps.json"));
        let spec = if steps.is_file() {
            format!("{name}={}:{}", workspace.display(), steps.display())
        } else {
            format!("{name}={}", workspace.display())
        };
        command.arg("--corpus").arg(spec);
    }
    command.arg("--corpus").arg(format!(
        "producers-rust={}",
        real::fixture_dir("rust").display()
    ));
    // Build-script and proc-macro inputs, which only a new server picks up.
    command.arg("--corpus").arg(format!(
        "build-inputs={}:{}",
        fixtures.join("resident-ra/build-inputs").display(),
        fixtures
            .join("resident-ra/build-inputs-steps.json")
            .display()
    ));
    command.envs(real::real_producer_env());
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "harness failed:\n{stdout}\n{stderr}"
    );
    let result: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["result"], "passed", "{result}");
    let line = format!(
        "E2E-EVIDENCE producer=rust-analyzer resident harness corpora={} steps={}",
        result["corpora"], result["steps"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn the_resident_driver_equals_the_cli_on_the_fixtures() {
    harness(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn the_resident_driver_equals_the_cli_on_the_fixtures_strict() {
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

fn outgoing(mcp: &mut Mcp, name: &str) -> Value {
    let mut symbol = Value::Null;
    trellis::testing::wait_until("the symbol is indexed", || {
        let found = mcp.tool(
            "trellis_find_symbols",
            json!({"schemaVersion": 1, "query": name, "limit": 5}),
        );
        symbol = found["data"]["symbols"][0]["symbolId"].clone();
        symbol.is_string()
    });
    let answer = mcp.tool(
        "trellis_outgoing_calls",
        json!({"schemaVersion": 1, "symbolId": symbol, "limit": 50}),
    );
    evidence(&answer["data"])
}

/// A daemon's automatic runs of real rust-analyzer through its resident server, and the
/// delta's outgoing calls against a full import at the same revision.
fn resident_runs(availability: Availability) -> Option<String> {
    let driver = driver(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.push((name, value));
    env.push(support::native_watcher());
    env.push((
        "TRELLIS_TEST_RA_DRIVER".to_owned(),
        driver.display().to_string(),
    ));
    let checkout = start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("rust"), root);
            fs::create_dir(root.join(".git")).unwrap();
        },
        &env,
    );
    let manual_run = |checkout: &support::Checkout| -> Option<Value> {
        let plan =
            availability.resolve(PRODUCER, real::plan(checkout, PRODUCER, "trusted", &[]))?;
        let hash = plan["planSha256"].as_str().unwrap().to_owned();
        let output = real::producer_command(
            checkout,
            "run",
            PRODUCER,
            &["--trust", "trusted", "--plan-sha256", &hash],
        )
        .output()
        .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["outcome"], "imported", "{reply}");
        Some(reply)
    };
    manual_run(&checkout)?;
    edit(
        &checkout,
        "src/util.rs",
        "pub fn double(value: u32) -> u32 {\n    value * 3\n}\n",
    );
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");

    edit(
        &checkout,
        "src/lib.rs",
        "mod util;\n\n/// Doubles `value` through the helper in the sibling module.\npub fn double_checked(value: u32) -> u32 {\n    let twice = util::double(value);\n    twice.max(util::double(1))\n}\n",
    );
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: delta", "{}", records[1]);

    // The issue's acceptance: the delta's outgoing calls equal a full import's.
    let mut mcp = Mcp::handshake(Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    let from_delta = outgoing(&mut mcp, "double_checked");
    // No automatic run takes the head the manual run imports.
    support::write_producers_toml(&checkout.root, "");
    manual_run(&checkout)?;
    let from_full = outgoing(&mut mcp, "double_checked");
    assert_eq!(from_delta, from_full);
    assert!(
        from_full.to_string().contains("double"),
        "the calls are bound: {from_full}"
    );
    let line =
        "E2E-EVIDENCE producer=rust-analyzer resident runs=full,delta outgoingCallsEqualFull=true"
            .to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_rust_analyzer_driver() {
    resident_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_rust_analyzer_driver_strict() {
    assert!(resident_runs(Availability::Required).is_some());
}

/// Waits until the callers of `target` include `count` that only the producer names.
fn producer_callers(mcp: &mut Mcp, count: u64) {
    let found = mcp.tool(
        "trellis_find_symbols",
        json!({"schemaVersion": 1, "query": "target", "limit": 5}),
    );
    let symbol = found["data"]["symbols"][0]["symbolId"].clone();
    let mut answer = Value::Null;
    trellis::testing::wait_until(&format!("{count} producer callers"), || {
        answer = mcp.tool(
            "trellis_incoming_calls",
            json!({"schemaVersion": 1, "symbolId": symbol, "limit": 50}),
        )["data"]
            .clone();
        answer["producerCalls"]["total"].as_u64().unwrap_or(0) == count
    });
}

/// #1834's table, and a manual run with `--cargo-features`, which no automatic run replaces
/// without an edit.
fn calls_written_by_a_macro_return(availability: Availability) -> Option<()> {
    const LIB: &str = "macro_rules! go {\n    () => {\n        target()\n    };\n}\npub fn target() {}\npub fn caller() {\n    go!();\n}\n";
    let driver = driver(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.push((name, value));
    env.push(support::native_watcher());
    env.push((
        "TRELLIS_TEST_RA_DRIVER".to_owned(),
        driver.display().to_string(),
    ));
    let checkout = start_checkout(
        |root| {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir(root.join(".git")).unwrap();
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"macros\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n",
            )
            .unwrap();
            fs::write(
                root.join("Cargo.lock"),
                "version = 4\n\n[[package]]\nname = \"macros\"\nversion = \"0.1.0\"\n",
            )
            .unwrap();
            fs::write(root.join("src/lib.rs"), LIB).unwrap();
        },
        &env,
    );
    let manual_run = |extra: &[&str]| -> Option<()> {
        let plan =
            availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "trusted", extra))?;
        let hash = plan["planSha256"].as_str().unwrap().to_owned();
        let mut args = vec!["--trust", "trusted", "--plan-sha256", &hash];
        args.extend_from_slice(extra);
        let output = real::producer_command(&checkout, "run", PRODUCER, &args)
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["outcome"], "imported", "{reply}");
        Some(())
    };
    let mut mcp = Mcp::handshake(Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    manual_run(&[])?;
    producer_callers(&mut mcp, 0);
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");
    let runs = ended(&checkout, 1);
    assert_eq!(runs[0]["resident"], "resident: full (first use)");
    producer_callers(&mut mcp, 1);
    // A second manual run at the same head: the same server's full emission again.
    manual_run(&[])?;
    let runs = ended(&checkout, 2);
    assert_eq!(runs[1]["outcome"], "imported", "{}", runs[1]);
    producer_callers(&mut mcp, 1);
    edit(&checkout, "src/lib.rs", &format!("{LIB}// edited\n"));
    ended(&checkout, 3);
    producer_callers(&mut mcp, 1);
    manual_run(&[])?;
    let runs = ended(&checkout, 4);
    assert_eq!(runs[3]["outcome"], "imported", "{}", runs[3]);
    producer_callers(&mut mcp, 1);

    manual_run(&["--cargo-features", "extra"])?;
    producer_callers(&mut mcp, 0);
    edit(&checkout, "src/lib.rs", LIB);
    let head = support::producer_status(&checkout)["head"]["sourceRevision"].clone();
    let runs = ended(&checkout, 5);
    assert_eq!(runs.len(), 5, "{runs:?}");
    assert_eq!(runs[4]["sourceRevision"], head);
    producer_callers(&mut mcp, 1);
    println!("E2E-EVIDENCE producer=rust-analyzer macro calls return after a manual run");
    Some(())
}

#[test]
fn calls_written_by_a_macro_return_after_a_manual_run() {
    calls_written_by_a_macro_return(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn calls_written_by_a_macro_return_after_a_manual_run_strict() {
    assert!(calls_written_by_a_macro_return(Availability::Required).is_some());
}

/// A daemon with the resident rust-analyzer driver on the Rust fixture plus a build script
/// (`build_rs`) and the files it may read, after the manual run that approves automatic runs
/// and the first automatic run (a full emission), whose record is returned.
fn with_build_script(
    availability: Availability,
    build_rs: &str,
) -> Option<(support::Checkout, Value)> {
    let driver = driver(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.push((name, value));
    env.push(support::native_watcher());
    env.push((
        "TRELLIS_TEST_RA_DRIVER".to_owned(),
        driver.display().to_string(),
    ));
    let checkout = start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("rust"), root);
            fs::write(root.join("build.rs"), build_rs).unwrap();
            fs::create_dir(root.join("gen")).unwrap();
            // Not a file Trellis captures: a producer's worktree never holds it.
            fs::write(root.join("gen/names.txt"), "generated\n").unwrap();
            // A `build/` directory is captured (#1651): the script may `include!` from it.
            fs::create_dir(root.join("build")).unwrap();
            fs::write(
                root.join("build/inputs.rs"),
                "const NAMES: &str = \"pub fn generated() {}\\n\";\n",
            )
            .unwrap();
            fs::create_dir(root.join(".git")).unwrap();
        },
        &env,
    );
    let plan = availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "trusted", &[]))?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        PRODUCER,
        &["--trust", "trusted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"], "imported", "{reply}");
    edit(&checkout, "src/util.rs", &util(3));
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");
    let first = ended(&checkout, 1).remove(0);
    assert_eq!(first["outcome"], "imported", "{first}");
    assert_eq!(first["resident"], "resident: full (first use)");
    Some((checkout, first))
}

fn util(factor: u32) -> String {
    format!("pub fn double(value: u32) -> u32 {{\n    value * {factor}\n}}\n")
}

/// A build script that `include!`s a file under `build/`, as Trellis's own does, and names its
/// inputs narrowly (#1651): it records its output in the server's worktree, so an edit outside
/// its inputs takes the delta path on the same server, and an edit to one restarts it.
fn narrow_build_script(availability: Availability) -> Option<String> {
    let build_rs = "include!(\"build/inputs.rs\");\n\nfn main() {\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    println!(\"cargo:rerun-if-changed=build/inputs.rs\");\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    std::fs::write(std::path::Path::new(&out).join(\"names.rs\"), NAMES).unwrap();\n}\n";
    let (checkout, first) = with_build_script(availability, build_rs)?;
    assert_eq!(first.get("buildScriptsWithoutOutput"), None, "{first}");

    edit(&checkout, "src/util.rs", &util(4));
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: delta", "{}", records[1]);

    edit(
        &checkout,
        "build/inputs.rs",
        "const NAMES: &str = \"pub fn generated() {}\\npub fn more() {}\\n\";\n",
    );
    let records = ended(&checkout, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert_eq!(
        records[2]["resident"], "resident: full (inputs changed)",
        "{}",
        records[2]
    );
    let line = "E2E-EVIDENCE producer=rust-analyzer resident buildScript=narrow outside=delta inside=reload".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn a_narrow_build_script_keeps_other_edits_on_the_resident_delta_path() {
    narrow_build_script(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn a_narrow_build_script_keeps_other_edits_on_the_resident_delta_path_strict() {
    assert!(narrow_build_script(Availability::Required).is_some());
}

/// A build script that fails in the worktree, here on a file Trellis does not capture, records
/// no output: its whole package is a build input, so every edit restarts the server, and each
/// run's record names it (#1651).
fn failing_build_script(availability: Availability) -> Option<String> {
    let build_rs = "fn main() {\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    println!(\"cargo:rerun-if-changed=gen/names.txt\");\n    std::fs::read_to_string(\"gen/names.txt\").expect(\"read gen/names.txt\");\n}\n";
    let (checkout, first) = with_build_script(availability, build_rs)?;
    assert_eq!(
        first["buildScriptsWithoutOutput"],
        json!(["trellis_fixture"]),
        "{first}"
    );

    edit(&checkout, "src/util.rs", &util(4));
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(
        records[1]["resident"], "resident: full (inputs changed)",
        "{}",
        records[1]
    );
    assert_eq!(
        records[1]["buildScriptsWithoutOutput"],
        json!(["trellis_fixture"])
    );
    let line =
        "E2E-EVIDENCE producer=rust-analyzer resident buildScript=failed reported=true".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn a_build_script_without_output_is_reported_and_restarts_on_every_edit() {
    failing_build_script(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn a_build_script_without_output_is_reported_and_restarts_on_every_edit_strict() {
    assert!(failing_build_script(Availability::Required).is_some());
}
