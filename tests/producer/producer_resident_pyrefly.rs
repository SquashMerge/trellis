//! Pyrefly's resident runs (#1508) end to end, against the test stub's Pyrefly driver mode
//! (`TRELLIS_TEST_RESIDENT_DRIVER=pyrefly`). The machinery is rust-analyzer's (#1419); these
//! tests pin what is Pyrefly's: its ready line and replies, its driver's runtime entry, its
//! echoed hashes, a `reload` reply restarting the server, an in-band cancel it acknowledges
//! keeping the server, and without a qualified driver the batch command. The runs are ordered by
//! hook points and file markers, never by sleeping.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};

use crate::producer_auto::approve;
use crate::producer_resident_delta::{
    USE, base_runtime, delta_artifact, edit, ended, head_selection, mode, rearm, recorded_fallback,
    requests, resident,
};
use crate::producer_resident_rust::{delta_artifact_of, first_full_use, native_world, opted_in};
use crate::producer_run::{STUB, World};
use crate::support;

const DRIVER: &str = "TRELLIS_TEST_PYREFLY_DRIVER";

fn world(hooks: &[&'static str], extra: &[(&str, &str)]) -> World {
    native_world("pyrefly", DRIVER, hooks, extra)
}

#[test]
fn pyreflys_server_emits_a_full_first_and_then_a_delta_on_its_base() {
    let world = world(&[USE], &[]);
    opted_in(&world);
    first_full_use(&world);
    // The resident emitter's identity: Pyrefly's driver entry is in the base's runtime.
    assert_eq!(base_runtime(&world), ["trellis-pyrefly-driver"]);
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
    let (_, delta_base, deltas) = head_selection(&world);
    assert_eq!((delta_base, deltas), (Some(base), 1));
    let requests = requests(&world);
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[1]["op"], "delta");
    assert_eq!(requests[1]["changed"], json!([path]));
    assert_eq!(requests[1].get("typescript"), None);
    assert_eq!(resident(&world)["consecutiveFailures"], 0);
}

#[test]
fn a_wrong_echo_from_pyrefly_fails_the_use_and_the_batch_command_runs() {
    let world = world(&[USE], &[]);
    opted_in(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let path = "javascript/u00001.js";
    edit(&world, path, "function edited() { g(); }\n");
    world.wait_hook(USE);
    let artifact = delta_artifact(&world, path);
    let fallback = world.artifact(|index| {
        let tool = index.metadata.as_mut().unwrap().tool_info.as_mut().unwrap();
        tool.arguments.push("fallback".into());
    });
    mode(
        &world,
        Some(fallback),
        json!({"badEcho": true, "delta": {"emit": artifact, "reemitted": [path]}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(
        records[1]["resident"],
        "resident: failed (analysed text differs from the captured revision)"
    );
    // Only rust-analyzer's server records what its batch command doesn't (#1840).
    assert_eq!(recorded_fallback(&world), Value::Null);
    let mut status = Value::Null;
    trellis::testing::wait_until("the server failed", || {
        status = resident(&world);
        status["consecutiveFailures"] == 1
    });
}

/// A step that changes what a check reads only at its start (a config, installed packages, a
/// document added or deleted) answers `reload`: the run starts a new server, not as a failure,
/// whose first use is a full emission.
#[test]
fn a_reload_reply_from_pyrefly_starts_a_new_server() {
    let world = world(&[USE], &[]);
    opted_in(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let full = world.artifact(|index| {
        let tool = index.metadata.as_mut().unwrap().tool_info.as_mut().unwrap();
        tool.arguments.push("reloaded".into());
    });
    mode(
        &world,
        None,
        json!({"reloadOnce": world.stub_dir.path().join("reloaded"), "full": {"emit": full}}),
    );
    edit(
        &world,
        "javascript/u00001.js",
        "function edited() { g(); }\n",
    );
    world.wait_hook(USE);
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full (inputs changed)");
    let status = resident(&world);
    assert_eq!(
        status["lastExit"]["reason"], "stopped: inputs changed",
        "{status}"
    );
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
}

#[test]
fn an_acknowledged_cancel_keeps_pyreflys_server_with_its_step_pending() {
    let world = world(&[USE], &[]);
    opted_in(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let hung = world.stub_dir.path().join("hung");
    mode(&world, None, json!({"hangUntilCancel": hung}));
    edit(
        &world,
        "javascript/u00001.js",
        "function second() { g(); }\n",
    );
    world.wait_hook(USE);
    world.release_hook(USE);
    rearm(&world, USE);
    trellis::testing::wait_until("the driver received its request", || hung.exists());
    let path = "javascript/u00002.js";
    edit(&world, path, "function third() { g(); }\n");
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "cancelled", "{}", records[1]);

    // The same server serves the next run with a delta from the cancelled revision, whose
    // documents since the base include the cancelled step's.
    world.wait_hook(USE);
    let both = ["javascript/u00001.js", path];
    let artifact = delta_artifact_of(&world, &both);
    mode(
        &world,
        None,
        json!({"delta": {"emit": artifact, "reemitted": both}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert_eq!(records[2]["resident"], "resident: delta");
    let requests = requests(&world);
    let uses: Vec<&Value> = requests.iter().filter(|r| r["op"] != "cancel").collect();
    assert_eq!(uses.len(), 3, "{requests:?}");
    // The cancel named its request.
    let cancel = requests
        .iter()
        .find(|r| r["op"] == "cancel")
        .expect("a cancel");
    assert_eq!(cancel["id"], uses[1]["id"]);
    assert_eq!(uses[2]["from"], uses[1]["revision"]);
    let status = resident(&world);
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    assert_eq!(status["state"], "ready", "{status}");
}

#[test]
fn without_a_qualified_driver_pyrefly_keeps_its_batch_command() {
    let world = world(&[], &[(DRIVER, "/nonexistent/trellis-pyrefly-driver")]);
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
    assert_eq!(records[0]["resident"], "resident: no driver");
    assert!(requests(&world).is_empty());
}

/// A root pytest config is captured, reaches the server's worktree as one of its inputs, and
/// restarts the server (#1521 review): the SCIP writer reads it once, to mark test code. Before
/// #1508 it was neither captured nor retained, so no run saw it.
#[test]
fn a_new_pytest_config_reaches_the_server_and_restarts_it() {
    let world = world(&[USE], &[]);
    opted_in(&world);
    first_full_use(&world);

    rearm(&world, USE);
    edit(&world, "pytest.ini", "[pytest]\npython_files = *.js\n");
    world.wait_hook(USE);
    let full = world.artifact(|index| {
        let tool = index.metadata.as_mut().unwrap().tool_info.as_mut().unwrap();
        tool.arguments.push("restarted".into());
    });
    mode(&world, None, json!({"full": {"emit": full}}));
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full (inputs changed)");
    let status = resident(&world);
    assert_eq!(
        status["lastExit"]["reason"], "stopped: inputs changed",
        "{status}"
    );
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    // The new server's worktree holds it.
    let servers = support::state_dir(&world.checkout).join("resident");
    let found = walk_for(&servers, "pytest.ini");
    assert!(
        found
            .iter()
            .any(|path| path.ends_with("worktree/pytest.ini")),
        "{found:?}"
    );
}

/// Every file named `name` below `dir`.
fn walk_for(dir: &std::path::Path, name: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk_for(&path, name));
        } else if path.file_name().is_some_and(|file| file == name) {
            found.push(path);
        }
    }
    found
}
