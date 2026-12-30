//! The real resident scip-typescript driver (#1417). The equality harness compares its deltas,
//! order-coupling probes included, with the CLI at the same revision; and a daemon's automatic
//! runs use a resident server, a full emission first and a delta after. Each test skips with
//! `SKIP producer_unavailable: <reason>` when scip-typescript is not provisioned (CI), and has a
//! strict `#[ignore]` variant that fails instead. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::producer_auto::{Mcp, explored};
use crate::producer_resident_delta::{assert_waits_until, earliest_after_fallback};
use crate::real::{self, Availability};
use crate::support;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const PRODUCER: &str = "scip-typescript";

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
            "ambient-modules={}:{}",
            fixtures.join("resident-ts/ambient-modules").display(),
            fixtures
                .join("resident-ts/ambient-modules-steps.json")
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

/// A daemon's automatic runs of real scip-typescript through its resident server. Without a root
/// config of its own (`generated`), another package's `declare module` never becomes a target
/// (#2058).
fn resident_runs(availability: Availability, generated: bool) -> Option<String> {
    let (fixture, edits) = if generated {
        (
            "ambient-modules",
            [
                (
                    "app/relative.ts",
                    "import { track } from './state/track';\nexport function relative() {\n  return track('again');\n}\n",
                ),
                (
                    "app/main.ts",
                    "import { track } from 'app/state/track';\nexport function start() {\n  return track('again');\n}\n",
                ),
            ],
        )
    } else {
        (
            "order-probe",
            [
                (
                    "a.ts",
                    "export function first() { const s = AbortSignal.timeout(7); return { s, retries: 1 }; }\n",
                ),
                (
                    "b.ts",
                    "export function second() { const local = 3; const t = AbortSignal.timeout(local); return t; }\n",
                ),
            ],
        )
    };
    let fixture = repo().join("tests/fixtures/resident-ts").join(fixture);
    let (name, value) = support::auto_intervals(50, 0, 200);
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&fixture, root);
            if generated {
                fs::create_dir(root.join(".git")).unwrap();
                // An npm workspace: a run with links is a batch run.
                fs::remove_file(root.join("yarn.lock")).unwrap();
                fs::remove_file(root.join(".yarnrc.yml")).unwrap();
            }
        },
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

    edit(&checkout, edits[0].0, edits[0].1);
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

    edit(&checkout, edits[1].0, edits[1].1);
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], expected, "{}", records[1]);
    if generated {
        let scratch = tempfile::tempdir().unwrap();
        let mut mcp = Mcp::handshake(Mcp::start_in(
            &checkout,
            &[],
            scratch.path().join("mcp.stderr"),
        ));
        for (caller, resolution) in [
            ("app/main.ts::start", None),
            ("app/relative.ts::relative", Some("app/state/track.ts")),
        ] {
            let answer = explored(&mut mcp, &json!(caller), "callees");
            let rows = answer["data"]["sections"][0]["rows"].as_array().unwrap();
            let call = rows
                .iter()
                .find(|row| row["row"]["calleeText"] == "track")
                .unwrap();
            let binding = &call["row"]["binding"];
            assert_eq!(
                (binding["resolution"] == "resolved").then(|| {
                    binding["declaredTarget"]["document"]["path"]
                        .as_str()
                        .unwrap()
                }),
                resolution,
                "{answer}"
            );
        }
    }
    let line = format!("E2E-EVIDENCE producer=scip-typescript resident runs={expected}");
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_driver() {
    resident_runs(Availability::SkipIfUnavailable, false);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_driver_strict() {
    assert!(resident_runs(Availability::Required, false).is_some());
}

#[test]
fn automatic_runs_of_a_generated_project_scope_ambient_modules() {
    resident_runs(Availability::SkipIfUnavailable, true);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_of_a_generated_project_scope_ambient_modules_strict() {
    assert!(resident_runs(Availability::Required, true).is_some());
}

/// #2063: scip-typescript writes half of a surrogate pair into documentation text. A full run and
/// a resident delta of such a file are imported.
fn half_surrogate_runs(availability: Availability) -> Option<()> {
    let fixture = repo().join("tests/fixtures/scip-typescript-half-surrogate/project");
    let (name, value) = support::auto_intervals(50, 0, 200);
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&fixture, root);
            for at in 0..12 {
                let text = format!("export const pad{at} = {at};\n");
                fs::write(root.join(format!("src/pad{at}.ts")), text).unwrap();
            }
        },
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
    let mut resident = Value::Null;
    for (at, text) in ["one\\uDE75", "two\\uDE75"].iter().enumerate() {
        let source = format!("export const half = '{text}';\n");
        edit(&checkout, "src/half.ts", &source);
        let records = ended(&checkout, at + 1);
        assert_eq!(records[at]["outcome"], "imported", "{}", records[at]);
        resident = records[at]["resident"].clone();
    }
    let qualified = trellis::producer_pin::pinned_producer_by_id(PRODUCER)
        .is_some_and(|pin| trellis::producer_pin::delta_qualified(&pin));
    if qualified {
        assert_eq!(resident, "resident: delta");
    }
    Some(())
}

#[test]
fn half_a_surrogate_pair_in_documentation_is_imported() {
    half_surrogate_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn half_a_surrogate_pair_in_documentation_is_imported_strict() {
    assert!(half_surrogate_runs(Availability::Required).is_some());
}

/// #1511: an Angular-style checkout's automatic runs. Its root references an app and a spec
/// project, so the resident driver, which serves one program, does not serve it: each
/// automatic run uses the batch command, says why, and covers every app and spec file.
fn multi_project_runs(availability: Availability) -> Option<String> {
    let fixture = repo().join("tests/fixtures/typescript-angular");
    // The production times, so the wait after the batch run shows (#2001). The owner reads the
    // configuration when it starts, not at its 60 s backstop.
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&fixture, root);
            support::enable_auto(root, PRODUCER, "resident = true");
        },
        &[(
            trellis::testing::NATIVE_WATCHER_ENV.to_owned(),
            "on".to_owned(),
        )],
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

    let earliest = earliest_after_fallback();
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
    edit(
        &checkout,
        "src/app/hero.service.ts",
        "export class HeroService {}\n",
    );
    assert_waits_until(&checkout, PRODUCER, earliest);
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
