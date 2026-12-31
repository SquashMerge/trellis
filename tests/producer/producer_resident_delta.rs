//! Resident runs end to end (#1417) against the test stub's driver mode, which speaks the
//! resident scip-typescript driver's NDJSON protocol. An automatic run of an opted-in producer
//! leases its server: the first use is a full emission, a later one a delta on the selected
//! base, a refused or failed use falls back to the batch command, and a cancel mid-use stops the
//! server without counting a failure. The runs are ordered by hook points, never by sleeping.
#![cfg(feature = "test-support")]
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

use crate::producer_auto::{approve, auto_records, restart};
use crate::producer_exec::lowered;
use crate::producer_run::{STUB, World};
use crate::semantic_batch_support::{BatchFixture, DocSpec, edit_scip};
use crate::support;

pub(crate) const USE: &str = "use.sock";
pub(crate) const PRESLOT: &str = "preslot.sock";
/// After a use produced its artifact, before the batch is written and published.
pub(crate) const USED: &str = "used.sock";
/// The automatic owner, just before it supersedes a run for a newer head.
const PRESUPERSEDE: &str = "presupersede.sock";
/// A cold start's prepare, before it reads the run's revision: no server is started yet.
const PREPARE: &str = "prepare.sock";
/// The stopping daemon, once its stop command has reached every checkout runtime.
const STOP: &str = "stop.sock";
/// Quiet, minimum interval and backstop, in milliseconds.
pub(crate) const FAST: (u64, u64, u64) = (50, 0, 200);

fn world(hooks: &[&'static str]) -> World {
    world_with(hooks, &[])
}

/// `world` with `faults` set in the daemon's environment.
fn world_with(hooks: &[&'static str], faults: &[&str]) -> World {
    let faults: Vec<(&str, &str)> = faults.iter().map(|fault| (*fault, "1")).collect();
    world_env(hooks, &faults)
}

/// `world` with `extra` in the daemon's environment.
fn world_env(hooks: &[&'static str], extra: &[(&str, &str)]) -> World {
    let hooks: Vec<(&str, &str)> = hooks
        .iter()
        .map(|hook| match *hook {
            USE => ("TRELLIS_TEST_PRODUCER_RESIDENT_USE_SOCKET", USE),
            USED => ("TRELLIS_TEST_PRODUCER_RESIDENT_USED_SOCKET", USED),
            PRESUPERSEDE => ("TRELLIS_TEST_AUTORUN_PRESUPERSEDE_SOCKET", PRESUPERSEDE),
            PREPARE => ("TRELLIS_TEST_PRODUCER_RESIDENT_PREPARE_SOCKET", PREPARE),
            STOP => ("TRELLIS_TEST_DAEMON_STOP_SOCKET", STOP),
            _ => ("TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET", PRESLOT),
        })
        .collect();
    let (name, value) = support::auto_intervals(FAST.0, FAST.1, FAST.2);
    let mut env = vec![
        (trellis::testing::NATIVE_WATCHER_ENV, "on"),
        (name.as_str(), value.as_str()),
    ];
    env.extend_from_slice(extra);
    World::with_env(&hooks, &env)
}

pub(crate) fn log(world: &World) -> PathBuf {
    world.stub_dir.path().join("driver.log")
}

/// The stub's mode: the batch command emits `emit`, the driver behaves as `driver`.
pub(crate) fn mode(world: &World, emit: Option<PathBuf>, mut driver: Value) {
    driver["log"] = json!(log(world));
    let mut mode = json!({"driver": driver});
    if let Some(emit) = emit {
        mode["emit"] = json!(emit);
    }
    world.mode(mode);
}

/// Every request the driver received, in order.
pub(crate) fn requests(world: &World) -> Vec<Value> {
    fs::read_to_string(log(world))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

pub(crate) fn rearm(world: &World, hook: &str) {
    let socket = world.hook(hook);
    let _ = fs::remove_file(&socket);
    let _ = fs::remove_file(socket.with_extension("ready"));
}

/// Edit `path` and wait until the daemon's watcher publishes the new head.
pub(crate) fn edit(world: &World, path: &str, text: &str) {
    let before = world.status()["head"]["sourceRevision"].clone();
    fs::write(world.checkout.root.join(path), text).unwrap();
    trellis::testing::wait_until("head moved", || {
        world.status()["head"]["sourceRevision"] != before
    });
}

/// The automatic run records once `count` have ended.
pub(crate) fn ended(world: &World, count: usize) -> Vec<Value> {
    let mut seen = Vec::new();
    trellis::testing::wait_until(&format!("{count} automatic runs ended"), || {
        seen = auto_records(world)
            .into_iter()
            .filter(|record| record["finishedAt"].is_u64())
            .collect();
        seen.len() >= count
    });
    seen
}

/// `resident` of the stub in `producer status`.
pub(crate) fn resident(world: &World) -> Value {
    support::producer_status(&world.checkout)["producers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == STUB)
        .unwrap()["resident"]
        .clone()
}

/// The selection of the stub at the head: `(batch_id, base_batch_id, deltas_on_base)`.
pub(crate) fn head_selection(world: &World) -> (i64, Option<i64>, i64) {
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    db.query_row(
        "SELECT s.batch_id,s.base_batch_id,s.deltas_on_base FROM semantic_revision_raw_selections s \
         JOIN index_metadata m ON m.singleton=1 \
         WHERE s.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision AND s.producer_id=?1",
        [STUB],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

/// The runtime names of the descriptor the selection's base batch was admitted with.
pub(crate) fn base_runtime(world: &World) -> Vec<String> {
    let (batch, base, _) = head_selection(world);
    generation(world, base.unwrap_or(batch))["runtime"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The fallback the selected batch records (#1840), or null.
pub(crate) fn recorded_fallback(world: &World) -> Value {
    generation(world, head_selection(world).0)["residentFallback"].clone()
}

/// The `generation` of batch `batch`'s descriptor.
fn generation(world: &World, batch: i64) -> Value {
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let bytes: Vec<u8> = db
        .query_row(
            "SELECT descriptor_bytes FROM semantic_raw_batches WHERE batch_id=?1",
            [batch],
            |row| row.get(0),
        )
        .unwrap();
    let descriptor: Value = serde_json::from_slice(&bytes).unwrap();
    descriptor["generation"].clone()
}

/// A delta artifact for the published head that re-emits only `path`.
pub(crate) fn delta_artifact(world: &World, path: &str) -> PathBuf {
    let fixture = BatchFixture::from_published(&world.index_db(), &world.checkout.root).synthetic();
    let doc = DocSpec::new(path)
        .occurrence(&[0, 9, 15], &[], "pkg edited.", 1)
        .symbol("pkg edited.", 17, &[]);
    let artifact = edit_scip(&fixture.scip_bytes("javascript", &[doc]), |index| {
        index.metadata.as_mut().unwrap().project_root = String::new();
    });
    let file = world.stub_dir.path().join("delta.scip");
    fs::write(&file, artifact).unwrap();
    file
}

/// Opt in, with the driver's first behavior, and approve with one manual run.
fn opted_in(world: &World) {
    // The manual run passes every hook point the daemon holds; arm them again for the
    // automatic runs.
    approve(world, &[PRESLOT, USE, USED]);
    mode(world, None, json!({}));
    support::enable_auto(&world.checkout.root, STUB, "resident = true");
}

#[test]
fn the_first_use_is_full_and_the_next_a_delta_on_the_resident_base() {
    let world = world(&[USE]);
    opted_in(&world);

    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(USE);
    let full = world.artifact(|_| {});
    mode(&world, None, json!({"full": {"emit": full}}));
    world.release_hook(USE);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");
    // An automatic run started the server, and only automatic runs use it (#2102).
    let server = resident(&world)["processId"].as_i64().unwrap() as i32;
    let own = trellis::process_info::niceness(0);
    assert_eq!(trellis::process_info::niceness(server), lowered(own));
    assert_eq!(head_selection(&world).1, None);
    // The resident emitter's identity: its driver entry is in the base's runtime.
    assert_eq!(base_runtime(&world), ["trellis-scip-typescript-driver"]);
    let (base, _, _) = head_selection(&world);

    rearm(&world, USE);
    let path = "javascript/u00001.js";
    edit(&world, path, "function edited() { g(); }\n");
    world.wait_hook(USE);
    let artifact = delta_artifact(&world, path);
    mode(
        &world,
        None,
        json!({"delta": {"emit": artifact, "reemitted": [path]}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: delta");
    let (delta, delta_base, deltas) = head_selection(&world);
    assert_ne!(delta, base);
    assert_eq!((delta_base, deltas), (Some(base), 1));

    let requests = requests(&world);
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0]["op"], "full");
    assert_eq!(requests[1]["op"], "delta");
    assert_eq!(requests[1]["changed"], json!([path]));
    assert_eq!(requests[1]["from"], requests[0]["revision"]);
    assert_eq!(requests[1]["base"], requests[0]["revision"]);
    // One server served both uses.
    assert_eq!(resident(&world)["consecutiveFailures"], 0);
    assert_eq!(resident(&world)["state"], "ready");
}

/// #1575: in a build that does not qualify scip-typescript's delta mode, the resident driver
/// still serves every automatic run, in full only. The qualified counterpart is
/// `the_first_use_is_full_and_the_next_a_delta_on_the_resident_base`.
#[test]
fn an_unqualified_build_runs_resident_full_emissions_only() {
    let world = world_env(&[USE], &[("TRELLIS_TEST_RESIDENT_DRIVER", "unqualified")]);
    opted_in(&world);

    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(USE);
    mode(
        &world,
        None,
        json!({"full": {"emit": world.artifact(|_| {})}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (not qualified)");
    let (first, _, _) = head_selection(&world);

    rearm(&world, USE);
    edit(
        &world,
        "javascript/u00001.js",
        "function edited() { g(); }\n",
    );
    world.wait_hook(USE);
    let full = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("second".into());
    });
    mode(&world, None, json!({"full": {"emit": full}}));
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full (not qualified)");

    // No delta was asked for, and none was admitted: the head selects a new full batch.
    let ops: Vec<Value> = requests(&world).iter().map(|r| r["op"].clone()).collect();
    assert_eq!(ops, [json!("full"), json!("full")]);
    let (second, base, deltas) = head_selection(&world);
    assert_ne!(second, first);
    assert_eq!((base, deltas), (None, 0));
    // The resident driver emitted it, and one server served both uses.
    assert_eq!(base_runtime(&world), ["trellis-scip-typescript-driver"]);
    assert_eq!(resident(&world)["state"], "ready");
}

/// #1558: in a build that does not qualify scip-java's delta mode, an automatic run of its
/// resident row keeps the batch command and starts no server.
#[test]
fn an_unqualified_build_keeps_the_java_rows_batch_command() {
    let world = world_env(&[], &[("TRELLIS_TEST_RESIDENT_DRIVER", "java")]);
    approve(&world, &[]);
    world.emitting_variant(1);
    support::enable_auto(&world.checkout.root, STUB, "resident = true");
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: not qualified");
    // The batch command's batch: no driver entry, and the driver was never asked anything.
    assert!(base_runtime(&world).is_empty());
    assert!(requests(&world).is_empty());
    assert_ne!(resident(&world)["state"], "ready");
}

#[test]
fn a_state_mismatch_makes_the_same_use_full() {
    let world = world(&[USE]);
    opted_in(&world);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(USE);
    mode(
        &world,
        None,
        json!({"full": {"emit": world.artifact(|_| {})}}),
    );
    world.release_hook(USE);
    assert_eq!(ended(&world, 1)[0]["outcome"], "imported");

    rearm(&world, USE);
    edit(
        &world,
        "javascript/u00001.js",
        "function edited() { g(); }\n",
    );
    world.wait_hook(USE);
    let marker = world.stub_dir.path().join("mismatch");
    let full = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("second".into());
    });
    mode(
        &world,
        None,
        json!({"mismatchOnce": marker, "full": {"emit": full}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full");
    let ops: Vec<Value> = requests(&world).iter().map(|r| r["op"].clone()).collect();
    assert_eq!(ops, [json!("full"), json!("delta"), json!("full")]);
    assert_eq!(head_selection(&world).1, None);
}

#[test]
fn a_refused_start_falls_back_to_the_batch_command() {
    let world = world(&[PRESLOT]);
    opted_in(&world);
    // A ready line from another driver: the handshake fails, so the server never starts.
    mode(
        &world,
        None,
        json!({"ready": {"v": 1, "type": "ready", "driverSha256": "0".repeat(64), "scipTypescript": "1", "typescript": "stub", "node": "stub"}}),
    );
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(PRESLOT);
    mode(
        &world,
        Some(world.artifact(|_| {})),
        json!({"ready": {"v": 1, "type": "ready", "driverSha256": "0".repeat(64), "scipTypescript": "1", "typescript": "stub", "node": "stub"}}),
    );
    world.release_hook(PRESLOT);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0]["resident"],
        "resident: start failed (start failed: handshake)"
    );
    // The batch command's batch: no driver entry, and no fallback, since scip-typescript's
    // server records nothing its batch command doesn't (#1840).
    assert!(base_runtime(&world).is_empty());
    assert_eq!(recorded_fallback(&world), Value::Null);
    trellis::testing::wait_until("the failure is counted", || {
        resident(&world)["consecutiveFailures"] == 1
    });
    assert!(requests(&world).is_empty());
}

/// #2001, with the production times: after a run the server couldn't serve, the next one waits
/// 120 s from that run's start, before and after a restart.
#[test]
fn a_fallback_makes_the_next_run_wait_as_without_the_server() {
    let world = World::with_env(&[], &[(trellis::testing::NATIVE_WATCHER_ENV, "on")]);
    opted_in(&world);
    // Neither the server nor the batch command works; only the recorded reason matters here.
    mode(
        &world,
        None,
        json!({"ready": {"v": 1, "type": "ready", "driverSha256": "0".repeat(64), "scipTypescript": "1", "typescript": "stub", "node": "stub"}}),
    );
    // The new owner reads the configuration when it starts, not at its 60 s backstop.
    restart(&world);
    let earliest = earliest_after_fallback();
    edit(&world, "javascript/u00000.js", "function a() {}\n");
    let records = ended(&world, 1);
    assert_eq!(
        records[0]["resident"],
        "resident: start failed (start failed: handshake)"
    );
    edit(&world, "javascript/u00000.js", "function b() {}\n");
    assert_waits_until(&world.checkout, STUB, earliest);
    restart(&world);
    assert_waits_until(&world.checkout, STUB, earliest);
}

/// #2001: Trellis stops while a run waits for a server that isn't ready yet. No batch command
/// ran in its place, so the run records no fallback.
#[test]
fn a_stop_while_a_run_waits_for_its_server_records_no_fallback() {
    let world = world(&[STOP]);
    let stop_hook = std::os::unix::net::UnixListener::bind(world.hook(STOP)).unwrap();
    opted_in(&world);
    mode(&world, None, json!({"ready": "skip"}));
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    trellis::testing::wait_until("the server is starting", || {
        resident(&world)["processId"].is_u64()
    });
    let stop = support::stop_reaching_runtimes(&world.checkout.home, &stop_hook);
    let stopped = support::output_within_backstop(stop, "daemon stop");
    crate::child::assert_cli_success(&stopped, "daemon stop");
    let records = auto_records(&world);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["outcome"], "root_changed", "{}", records[0]);
    assert_eq!(records[0]["resident"], Value::Null, "{}", records[0]);
}

/// The earliest second start when an edit made now starts a run that falls back (#2001): that
/// run starts after 2 s of quiet, and the next one 120 s later. The run's `createdAt` is no such
/// bound: the record is written after the start is decided.
pub(crate) fn earliest_after_fallback() -> u64 {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap();
    now.as_millis() as u64 + 122_000
}

/// The next automatic run of `producer` is scheduled no earlier than `earliest`.
pub(crate) fn assert_waits_until(checkout: &support::Checkout, producer: &str, earliest: u64) {
    let mut seen = Value::Null;
    trellis::testing::wait_until("the next run is scheduled", || {
        seen = support::auto_run(checkout, producer);
        seen["state"] == "scheduled"
    });
    let next = seen["nextEarliestStart"].as_u64().unwrap();
    assert!(next >= earliest, "{next} before {earliest}: {seen}");
}

#[test]
fn a_failed_use_falls_back_and_counts_a_server_failure() {
    let world = world(&[PRESLOT]);
    opted_in(&world);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(PRESLOT);
    mode(
        &world,
        Some(world.artifact(|_| {})),
        json!({"error": "boom"}),
    );
    world.release_hook(PRESLOT);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0]["resident"],
        "resident: failed (driver error (boom))"
    );
    assert!(base_runtime(&world).is_empty());
    trellis::testing::wait_until("the failure is counted", || {
        resident(&world)["consecutiveFailures"] == 1
    });
    assert_eq!(requests(&world).len(), 1);
}

/// (b) An owner-initiated supersession: a newer head arrives while the use is in flight, the
/// owner cancels the run, and the run ends `cancelled: superseded` with no fallback; the server
/// is discarded, not as a failure.
#[test]
fn a_supersession_mid_use_cancels_the_run_and_discards_the_server() {
    let world = world(&[]);
    opted_in(&world);
    let hung = world.stub_dir.path().join("hung");
    mode(&world, None, json!({"hang": hung}));
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    trellis::testing::wait_until("the driver received its request", || hung.exists());
    // A newer head supersedes the automatic run while its use is in flight; the next run's use
    // hangs too, so nothing else ends a server meanwhile.
    mode(
        &world,
        None,
        json!({"hang": world.stub_dir.path().join("hung-again")}),
    );
    edit(
        &world,
        "javascript/u00001.js",
        "function second() { g(); }\n",
    );
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "cancelled", "{}", records[0]);
    assert_eq!(records[0]["errorCode"], "cancelled: superseded");
    let mut status = Value::Null;
    trellis::testing::wait_until("the server stopped", || {
        status = resident(&world);
        status["lastExit"]["reason"] == "stopped: use cancelled"
    });
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
}

/// A handoff that fails after its staging directory exists, or after the artifact became the
/// run's `out/`, leaves a fresh `out/` for the batch command: the fallback runs and imports.
fn a_failed_handoff_falls_back(fault: &str) {
    let world = world_with(&[PRESLOT], &[fault]);
    opted_in(&world);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(PRESLOT);
    let artifact = world.artifact(|_| {});
    mode(
        &world,
        Some(artifact.clone()),
        json!({"full": {"emit": artifact}}),
    );
    world.release_hook(PRESLOT);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0]["resident"],
        format!("resident: failed (injected {fault})")
    );
    // The driver served the use, and the batch command's batch is what imported.
    assert_eq!(requests(&world).len(), 1);
    assert!(base_runtime(&world).is_empty());
}

#[test]
fn a_handoff_that_fails_after_staging_falls_back_to_the_batch_command() {
    a_failed_handoff_falls_back("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_STAGED");
}

#[test]
fn a_handoff_that_fails_after_the_artifact_moved_falls_back_to_the_batch_command() {
    a_failed_handoff_falls_back("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_HANDED_OFF");
}

/// A run that fails on its own state while it holds the server, here a head that moved before
/// the worktree sync, ends with that typed failure and no fallback; the server is discarded,
/// not as a failure.
#[test]
fn a_typed_run_failure_mid_use_discards_the_server_without_a_fallback() {
    let world = world_with(&[], &["TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_SYNC"]);
    opted_in(&world);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "stale_basis", "{}", records[0]);
    assert_eq!(
        records[0]["errorCode"],
        "stale_basis: injected TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_SYNC"
    );
    assert_eq!(records[0]["resident"], Value::Null);
    assert!(requests(&world).is_empty());
    let mut status = Value::Null;
    trellis::testing::wait_until("the server was discarded", || {
        status = resident(&world);
        status["lastExit"]["reason"] == "stopped: run failed (stale_basis)"
    });
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
}

/// (a) A head move the run itself detects at its publish boundary: the use completed, the head
/// moves before the batch is written, and the owner has not superseded the run yet. The run ends
/// `stale_basis` with no fallback, and the server, whose emission never published, is discarded
/// rather than kept, not as a failure.
#[test]
fn a_head_move_at_the_publish_boundary_is_a_typed_failure_that_discards_the_server() {
    let world = world(&[USE, USED, PRESUPERSEDE]);
    opted_in(&world);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(USE);
    mode(
        &world,
        None,
        json!({"full": {"emit": world.artifact(|_| {})}}),
    );
    world.release_hook(USE);
    world.wait_hook(USED);
    // The newer head is published; the owner stops just before it would supersede the run.
    edit(
        &world,
        "javascript/u00001.js",
        "function second() { g(); }\n",
    );
    world.wait_hook(PRESUPERSEDE);
    world.release_hook(USED);
    let records = ended(&world, 1);
    // The next run's use hangs, so nothing else ends a server meanwhile.
    mode(
        &world,
        None,
        json!({"hang": world.stub_dir.path().join("hung")}),
    );
    world.release_hook(PRESUPERSEDE);
    assert_eq!(records[0]["outcome"], "stale_basis", "{}", records[0]);
    assert_eq!(
        records[0]["errorCode"],
        "stale_basis: head revision changed"
    );
    assert_eq!(records[0]["resident"], "resident: full (first use)");
    // No batch-command fallback ran.
    assert_eq!(requests(&world).len(), 1);
    let mut status = Value::Null;
    trellis::testing::wait_until("the server was discarded", || {
        status = resident(&world);
        status["lastExit"]["reason"] == "stopped: run failed (stale_basis)"
    });
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
}

/// The reply won and the use completed, but the publish boundary found a busy store: the server
/// is not kept for a basis that never published. It is discarded, not as a failure, and the run
/// ends with the typed failure and no fallback.
#[test]
fn a_typed_publish_failure_after_a_completed_use_discards_the_server() {
    let world = world_with(&[USE], &["TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PUBLISH"]);
    opted_in(&world);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(USE);
    mode(
        &world,
        None,
        json!({"full": {"emit": world.artifact(|_| {})}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 1);
    assert_eq!(
        records[0]["errorCode"],
        "storage_busy: injected TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PUBLISH",
        "{}",
        records[0]
    );
    // No batch-command fallback: the stub's batch mode emits nothing here, and only driver
    // requests were made.
    assert!(!requests(&world).is_empty());
    let mut status = Value::Null;
    trellis::testing::wait_until("the server was discarded", || {
        status = resident(&world);
        status["lastExit"]["reason"] == "stopped: run failed (storage_busy)"
    });
    // Storage contention holds the producer for a retry; each retry fails the same way, so the
    // reason stays and no failure is ever counted.
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
}

/// No server was started, so nothing is charged to one: the stop is recorded with the run's
/// class, and there is no failure and no back-off.
fn assert_no_server_failure(world: &World, class: &str) {
    let mut status = Value::Null;
    trellis::testing::wait_until("the abandoned start is recorded", || {
        status = resident(world);
        status["lastExit"]["reason"] == format!("stopped: run failed ({class})")
    });
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    assert_eq!(status["nextStartAt"], Value::Null, "{status}");
    assert_ne!(status["state"], "backoff", "{status}");
}

/// A cold start (no server yet) whose run finds the head moved while it prepares the server's
/// worktree: the owner is held just before it would supersede the run, so the run detects the
/// move itself. The run ends `stale_basis` with no fallback, and no failure or back-off is
/// charged to the server that never started.
#[test]
fn a_head_move_during_a_cold_prepare_is_the_runs_typed_failure() {
    let world = world(&[PREPARE, PRESUPERSEDE]);
    opted_in(&world);
    mode(&world, Some(world.artifact(|_| {})), json!({}));
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    world.wait_hook(PREPARE);
    edit(
        &world,
        "javascript/u00001.js",
        "function second() { g(); }\n",
    );
    world.wait_hook(PRESUPERSEDE);
    // The next run's use hangs, so nothing else ends a server meanwhile.
    mode(
        &world,
        None,
        json!({"hang": world.stub_dir.path().join("hung")}),
    );
    world.release_hook(PREPARE);
    let records = ended(&world, 1);
    world.release_hook(PRESUPERSEDE);
    assert_eq!(records[0]["outcome"], "stale_basis", "{}", records[0]);
    assert_eq!(
        records[0]["errorCode"],
        "stale_basis: head revision changed"
    );
    assert_eq!(
        records[0]["resident"],
        Value::Null,
        "no fallback note: {}",
        records[0]
    );
    // Neither the driver nor the batch command ran for it.
    assert!(requests(&world).is_empty());
    assert_no_server_failure(&world, "stale_basis");
}

/// A cold start whose prepare meets a busy store: the run ends with that typed error and no
/// fallback, and no failure or back-off is charged to a server.
#[test]
fn a_busy_store_during_a_cold_prepare_is_the_runs_typed_failure() {
    let world = world_with(&[], &["TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PREPARE"]);
    opted_in(&world);
    mode(&world, Some(world.artifact(|_| {})), json!({}));
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    let records = ended(&world, 1);
    assert_eq!(
        records[0]["errorCode"],
        "storage_busy: injected TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PREPARE",
        "{}",
        records[0]
    );
    assert_eq!(
        records[0]["resident"],
        Value::Null,
        "no fallback note: {}",
        records[0]
    );
    assert!(requests(&world).is_empty());
    assert_no_server_failure(&world, "storage_busy");
}
