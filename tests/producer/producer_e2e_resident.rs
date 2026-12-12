//! The real resident scip-typescript driver (#1417). The equality harness compares its deltas,
//! order-coupling probes included, with the CLI at the same revision; and a daemon's automatic
//! runs use a resident server, a full emission first and a delta after. Each test skips with
//! `SKIP producer_unavailable: <reason>` when scip-typescript is not provisioned (CI), and has a
//! strict `#[ignore]` variant that fails instead. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::real::{self, Availability};
use crate::support;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const PRODUCER: &str = "scip-typescript";

#[test]
#[ignore = "strict bound real-producer stored-artifact acquisition"]
fn compact_join_1663_typescript_stored_proof() {
    compact_producer_proof(PRODUCER, None);
}

fn proof_env_path(name: &str) -> PathBuf {
    let path =
        PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing explicit {name}")));
    assert!(path.is_absolute(), "{name} must be absolute");
    path
}

/// External selectors use the caller's private checkout and binary, never the default fixture
/// or the operator HOME. Successful supplied manual acquisitions may be reused.
pub(crate) fn compact_producer_proof(
    producer: &str,
    resident_edit: Option<&str>,
) -> trellis::semantic_batch::testing::CompactProofBinding {
    use sha2::Digest;
    use trellis::{
        producer::state::{RunOrigin, RunState, StateDir},
        semantic_batch::testing,
        store::topology::{TopologyRoots, WorkspaceIdentity},
    };
    assert_eq!(std::env::var("TRELLIS_1663_PRODUCER").unwrap(), producer);
    assert!(
        std::env::var_os("MIMIR_HEAVY_LOCK_HELD").is_some(),
        "external acquisition requires the shared lease"
    );
    let root = fs::canonicalize(proof_env_path("TRELLIS_1663_WORKSPACE")).unwrap();
    let home = fs::canonicalize(proof_env_path("TRELLIS_1663_HOME")).unwrap();
    let binary = proof_env_path("TRELLIS_1663_TRELLIS_BIN");
    assert!(binary.is_file());
    let run_json = proof_env_path("TRELLIS_1663_RUN_JSON");
    if !run_json.is_file() || resident_edit.is_some() {
        assert_eq!(
            fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap(),
            home,
            "acquisition HOME must be private and explicit"
        );
    }
    let commands = std::cell::RefCell::new(Vec::new());
    let mut action = "reuse";
    let mut edit_evidence = Value::Null;
    let command = |args: &[&str]| {
        let output = Command::new(&binary)
            .args(args)
            .arg("--workspace")
            .arg(&root)
            .env("HOME", &home)
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env(support::native_watcher().0, support::native_watcher().1)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let ordinal = commands.borrow().len();
        let evidence = run_json.parent().unwrap();
        fs::write(
            evidence.join(format!("acquire-{ordinal}.stdout")),
            &output.stdout,
        )
        .unwrap();
        fs::write(
            evidence.join(format!("acquire-{ordinal}.stderr")),
            &output.stderr,
        )
        .unwrap();
        commands.borrow_mut().push(serde_json::json!({
            "argv": args, "workspace": root, "exit": output.status.code(),
        }));
        assert!(
            output.status.success(),
            "proof command {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    if !run_json.is_file() {
        action = "manual-full";
        command(&["index"]);
        let trust = if producer == "scip-typescript" {
            "restricted"
        } else {
            "trusted"
        };
        let plan: Value = serde_json::from_slice(&command(&[
            "producer",
            "plan",
            "--producer",
            producer,
            "--trust",
            trust,
            "--timeout-secs",
            "1800",
        ]))
        .unwrap();
        let hash = plan["planSha256"].as_str().expect("planSha256");
        let reply = command(&[
            "producer",
            "run",
            "--producer",
            producer,
            "--trust",
            trust,
            "--timeout-secs",
            "1800",
            "--plan-sha256",
            hash,
        ]);
        fs::write(&run_json, reply).unwrap();
    }
    let manual: Value = serde_json::from_slice(&fs::read(&run_json).unwrap()).unwrap();
    assert_eq!(manual["state"], "done");
    assert_eq!(manual["outcome"], "imported");
    assert_eq!(manual["producer"], producer);
    if let Some(edit_path) = resident_edit
        && manual["resident"] != "resident: full (first use)"
    {
        action = "resident-first-full";
        let roots =
            TopologyRoots::isolated_for_tests(support::cache_dir(&home), support::data_dir(&home));
        let identity = WorkspaceIdentity::discover_unattached(Some(&root), &root).unwrap();
        let state = StateDir::existing(&roots, &identity)
            .unwrap()
            .expect("preserved producer state");
        let previous: std::collections::BTreeSet<_> = state
            .runs()
            .unwrap()
            .into_iter()
            .map(|r| r.run_id)
            .collect();
        support::enable_auto(
            &root,
            producer,
            "resident = true\nloadGate = false\nbatteryGate = false",
        );
        let file = root.join(edit_path);
        let mut text = fs::read_to_string(&file).unwrap();
        let before = hex::encode(sha2::Sha256::digest(text.as_bytes()));
        text.push_str("\n// compact document-range proof acquisition\n");
        edit_evidence = serde_json::json!({
            "path": edit_path, "beforeSha256": before,
            "afterSha256": hex::encode(sha2::Sha256::digest(text.as_bytes())),
        });
        fs::write(&file, text).unwrap();
        command(&["index"]);
        let status: Value = serde_json::from_slice(&command(&["producer", "status"])).unwrap();
        let expected_revision = status["head"]["sourceRevision"]
            .as_str()
            .expect("captured edit revision");
        let mut selected = None;
        trellis::testing::wait_until("bound first resident FULL publication", || {
            for record in state.runs().unwrap() {
                if previous.contains(&record.run_id)
                    || record.producer != producer
                    || record.origin != RunOrigin::Auto
                    || record.source_revision != expected_revision
                    || !record.state.is_terminal()
                {
                    continue;
                }
                assert_eq!(record.state, RunState::Done, "{record:?}");
                assert_eq!(record.outcome.as_deref(), Some("imported"), "{record:?}");
                assert_eq!(
                    record.resident.as_deref(),
                    Some("resident: full (first use)"),
                    "{record:?}"
                );
                selected = Some(record);
                return true;
            }
            false
        });
        fs::write(
            &run_json,
            serde_json::to_vec_pretty(&selected.unwrap()).unwrap(),
        )
        .unwrap();
    }
    let binding = testing::compact_join_pin_from_env().unwrap();
    let binding_path = proof_env_path("TRELLIS_1663_BINDING");
    fs::write(&binding_path, serde_json::to_vec_pretty(&binding).unwrap()).unwrap();
    let bundle = proof_env_path("TRELLIS_1663_BUNDLE");
    let proof = bundle.with_file_name("stored-producer-proof");
    let compared = testing::compact_join_prove_bound_selection(&binding, &proof).unwrap();
    assert_eq!(compared["result"], "passed");
    fs::write(
        run_json.parent().unwrap().join("acquisition.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "producer": producer, "action": action, "commands": commands.into_inner(),
            "runId": binding.run_id, "publishedRevision": binding.published_revision,
            "storedProof": proof, "edit": edit_evidence,
        }))
        .unwrap(),
    )
    .unwrap();
    println!(
        "1663 acquisition producer={producer} action={action} runId={} storedProof=passed",
        binding.run_id
    );
    binding
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The pinned package's directory, from the launcher on the declared `PATH`.
fn package(availability: Availability) -> Option<PathBuf> {
    let path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .unwrap_or_default();
    let found = std::env::split_paths(&path)
        .map(|dir| dir.join(PRODUCER))
        .find(|candidate| candidate.is_file())
        .and_then(|launcher| fs::canonicalize(launcher).ok())
        .and_then(|main| {
            main.ancestors()
                .skip(1)
                .take(4)
                .find(|dir| {
                    dir.join("dist/src/main.js").is_file()
                        && fs::read_to_string(dir.join("package.json"))
                            .is_ok_and(|text| text.contains("\"@sourcegraph/scip-typescript\""))
                })
                .map(Path::to_path_buf)
        });
    if found.is_none() {
        assert!(
            availability == Availability::SkipIfUnavailable,
            "{PRODUCER}: producer_unavailable: no scip-typescript package on the declared PATH"
        );
        println!("SKIP producer_unavailable: {PRODUCER}: no scip-typescript package");
    }
    found
}

fn node() -> Option<PathBuf> {
    let path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
}

/// Run the equality harness over the order probe, the union-member probe and the mixed
/// TypeScript fixture.
fn harness(availability: Availability) -> Option<String> {
    let package = package(availability)?;
    let node = node().expect("node beside a provisioned scip-typescript");
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path().join("result.json");
    let fixtures = repo().join("tests/fixtures");
    let output = Command::new(node)
        .arg(repo().join("tools/resident-ts/harness.mjs"))
        .arg("--package")
        .arg(&package)
        .arg("--out")
        .arg(&out)
        .arg("--scratch")
        .arg(scratch.path().join("work"))
        .arg("--corpus")
        .arg(format!(
            "order-probe={}:{}",
            fixtures.join("resident-ts/order-probe").display(),
            fixtures
                .join("resident-ts/order-probe-steps.json")
                .display()
        ))
        .arg("--corpus")
        .arg(format!(
            "union-order={}:{}",
            fixtures.join("resident-ts/union-order").display(),
            fixtures
                .join("resident-ts/union-order-steps.json")
                .display()
        ))
        .arg("--corpus")
        .arg(format!(
            "typescript-mixed={}",
            fixtures.join("typescript-mixed").display()
        ))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "harness failed:\n{stderr}");
    let result: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["result"], "passed", "{result}");
    let line = format!(
        "E2E-EVIDENCE producer=scip-typescript resident harness steps={} corpora={}",
        result["steps"], result["corpora"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn the_resident_driver_equals_the_cli_on_its_probes() {
    harness(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn the_resident_driver_equals_the_cli_on_its_probes_strict() {
    assert!(harness(Availability::Required).is_some());
}

/// Every run record of the checkout's automatic runs that ended, oldest first.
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

/// A daemon's automatic runs of real scip-typescript through its resident server.
fn resident_runs(availability: Availability) -> Option<String> {
    let fixture = repo().join("tests/fixtures/resident-ts/order-probe");
    let (name, value) = support::auto_intervals(50, 0, 200);
    let checkout = support::start_checkout(
        |root| real::copy_tree(&fixture, root),
        &[
            (
                trellis::testing::NATIVE_WATCHER_ENV.to_owned(),
                "on".to_owned(),
            ),
            (name, value),
        ],
    );
    let plan =
        availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "restricted", &[]))?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        PRODUCER,
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"], "imported", "{reply}");
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "a.ts",
        "export function first() { const s = AbortSignal.timeout(7); return { s, retries: 1 }; }\n",
    );
    // On a target the pin's delta mode does not name, the resident driver emits in full only
    // (#1558, #1575).
    let qualified = trellis::producer_pin::pinned_producer_by_id(PRODUCER)
        .is_some_and(|pin| trellis::producer_pin::delta_qualified(&pin));
    let (first, expected) = if qualified {
        ("resident: full (first use)", "resident: delta")
    } else {
        (
            "resident: full (not qualified)",
            "resident: full (not qualified)",
        )
    };
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], first, "{}", records[0]);

    edit(
        &checkout,
        "b.ts",
        "export function second() { const local = 3; const t = AbortSignal.timeout(local); return t; }\n",
    );
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], expected, "{}", records[1]);
    let line = format!("E2E-EVIDENCE producer=scip-typescript resident runs={expected}");
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_driver() {
    resident_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_driver_strict() {
    assert!(resident_runs(Availability::Required).is_some());
}

/// #1511: an Angular-style checkout's automatic runs. Its root references an app and a spec
/// project, so the resident driver, which serves one program, does not serve it: each
/// automatic run uses the batch command, says why, and covers every app and spec file.
fn multi_project_runs(availability: Availability) -> Option<String> {
    let fixture = repo().join("tests/fixtures/typescript-angular");
    let (name, value) = support::auto_intervals(50, 0, 200);
    let checkout = support::start_checkout(
        |root| real::copy_tree(&fixture, root),
        &[
            (
                trellis::testing::NATIVE_WATCHER_ENV.to_owned(),
                "on".to_owned(),
            ),
            (name, value),
        ],
    );
    let plan =
        availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "restricted", &[]))?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        PRODUCER,
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"], "imported", "{reply}");
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "src/app/hero.service.ts",
        "export interface Hero { id: number; name: string }\nexport class HeroService {\n  list(): Hero[] {\n    return [];\n  }\n}\n",
    );
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0]["resident"], "resident: project references unsupported",
        "{}",
        records[0]
    );
    assert_eq!(records[0]["coverage"]["documents"], 6, "{}", records[0]);
    assert_eq!(
        records[0]["coverage"]["warning"],
        Value::Null,
        "{}",
        records[0]
    );
    let line = "E2E-EVIDENCE producer=scip-typescript resident=projectReferences fallback=batch documents=6".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn multi_project_checkouts_fall_back_to_the_batch_command() {
    multi_project_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn multi_project_checkouts_fall_back_to_the_batch_command_strict() {
    assert!(multi_project_runs(Availability::Required).is_some());
}
