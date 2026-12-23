//! rust-analyzer's resident runs (#1419) end to end, against the test stub's rust-analyzer
//! driver mode (`TRELLIS_TEST_RESIDENT_DRIVER=rust`): its echoed hashes are checked against the
//! captured revision, an in-band cancel it acknowledges keeps the server (A2), a change of the
//! server's inputs restarts it (Q7), the server takes and keeps the build data (A5), and without
//! a qualified driver the run keeps its batch command. The runs are ordered by hook points and
//! file markers, never by sleeping.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::fs;

use crate::producer_auto::{
    Mcp, approve, approve_variant, auto_records, auto_state, declaration_semantic_status,
    pending_status, records, wait_auto,
};
use crate::producer_resident_delta::{
    FAST, PRESLOT, USE, USED, base_runtime, delta_artifact, edit, ended, head_selection, mode,
    rearm, recorded_fallback, requests, resident,
};
use crate::producer_run::{STUB, World, reply};
use crate::support::{self, state_dir};

/// A daemon whose stub speaks rust-analyzer's driver protocol, with `hooks` armed and `extra`
/// in its environment. The stub binary itself stands in for the installed driver binary.
fn world(hooks: &[&'static str], extra: &[(&str, &str)]) -> World {
    native_world("rust", "TRELLIS_TEST_RA_DRIVER", hooks, extra)
}

/// A daemon whose stub speaks the native driver protocol `kind` names
/// (`TRELLIS_TEST_RESIDENT_DRIVER`), with the stub binary as the driver `variable` names, unless
/// `extra` names another. It is a Git checkout, so the MCP server serves it.
pub(crate) fn native_world(
    kind: &str,
    variable: &str,
    hooks: &[&'static str],
    extra: &[(&str, &str)],
) -> World {
    let hooks: Vec<(&str, &str)> = hooks
        .iter()
        .map(|hook| match *hook {
            USE => ("TRELLIS_TEST_PRODUCER_RESIDENT_USE_SOCKET", USE),
            USED => ("TRELLIS_TEST_PRODUCER_RESIDENT_USED_SOCKET", USED),
            _ => ("TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET", PRESLOT),
        })
        .collect();
    let (name, value) = support::auto_intervals(FAST.0, FAST.1, FAST.2);
    let driver = support::stub_path().display().to_string();
    let mut env = vec![
        (trellis::testing::NATIVE_WATCHER_ENV, "on"),
        (name.as_str(), value.as_str()),
        ("TRELLIS_TEST_RESIDENT_DRIVER", kind),
    ];
    if !extra.iter().any(|(name, _)| *name == variable) {
        env.push((variable, driver.as_str()));
    }
    env.extend_from_slice(extra);
    World::with_git(&hooks, &env)
}

/// A delta artifact for the published head that re-emits `paths`.
pub(crate) fn delta_artifact_of(world: &World, paths: &[&str]) -> std::path::PathBuf {
    use crate::semantic_batch_support::{BatchFixture, DocSpec, edit_scip};
    let fixture = BatchFixture::from_published(&world.index_db(), &world.checkout.root).synthetic();
    let docs: Vec<DocSpec> = paths
        .iter()
        .enumerate()
        .map(|(at, path)| {
            let symbol = format!("pkg edited{at}.");
            DocSpec::new(path)
                .occurrence(&[0, 9, 15], &[], &symbol, 1)
                .symbol(&symbol, 17, &[])
        })
        .collect();
    let artifact = edit_scip(&fixture.scip_bytes("javascript", &docs), |index| {
        index.metadata.as_mut().unwrap().project_root = String::new();
    });
    let file = world.stub_dir.path().join("delta-both.scip");
    fs::write(&file, artifact).unwrap();
    file
}

/// Approve with one manual run. The opt-in follows the first edit: opted in before it, that
/// run's own import is due a resident run (#1834).
pub(crate) fn approved(world: &World) {
    approve(world, &[PRESLOT, USE, USED]);
    mode(world, None, json!({}));
}

fn opt_in(world: &World) {
    support::enable_auto(&world.checkout.root, STUB, "resident = true");
}

/// Opted in after an edit: its first use, which emits a full artifact, ended.
pub(crate) fn first_full_use(world: &World) -> Value {
    edit(world, "javascript/u00000.js", "function first() { g(); }\n");
    opt_in(world);
    world.wait_hook(USE);
    let full = world.artifact(|_| {});
    mode(world, None, json!({"full": {"emit": full}}));
    world.release_hook(USE);
    let records = ended(world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");
    records[0].clone()
}

#[test]
fn rust_analyzers_server_emits_a_full_first_and_then_a_delta_on_its_base() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);
    // The resident emitter's identity: rust-analyzer's driver entry is in the base's runtime.
    assert_eq!(base_runtime(&world), ["trellis-rust-analyzer-driver"]);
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
    // A full request carries the step's documents too; rust-analyzer's delta names no
    // TypeScript.
    assert_eq!(requests[0]["op"], "full");
    assert!(requests[0]["changed"].is_array(), "{}", requests[0]);
    assert_eq!(requests[1]["op"], "delta");
    assert_eq!(requests[1]["changed"], json!([path]));
    assert_eq!(requests[1].get("typescript"), None);
    assert_eq!(resident(&world)["consecutiveFailures"], 0);
}

#[test]
fn an_echoed_text_that_is_not_the_captured_revisions_fails_the_use() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let path = "javascript/u00001.js";
    edit(&world, path, "function edited() { g(); }\n");
    world.wait_hook(USE);
    let artifact = delta_artifact(&world, path);
    // The batch command emits a valid artifact for the fallback.
    let fallback = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("fallback".into());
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
    assert_eq!(recorded_fallback(&world), "useFailed");
    let mut status = Value::Null;
    trellis::testing::wait_until("the server failed", || {
        status = resident(&world);
        status["consecutiveFailures"] == 1
    });
}

/// An artifact whose documents the driver did not all echo is refused like a wrong echo: no
/// field at all, or a document of the artifact left out (#1419 review).
fn an_unechoed_artifact_fails_the_use(driver: Value) {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let path = "javascript/u00001.js";
    edit(&world, path, "function edited() { g(); }\n");
    world.wait_hook(USE);
    let artifact = delta_artifact(&world, path);
    let fallback = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("fallback".into());
    });
    let mut driver = driver;
    driver["delta"] = json!({"emit": artifact, "reemitted": [path]});
    mode(&world, Some(fallback), driver);
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    let note = records[1]["resident"].as_str().unwrap();
    assert!(
        note == "resident: failed (no analysed-text echo)"
            || note == "resident: failed (emitted document without an echo)",
        "{note}"
    );
    trellis::testing::wait_until("the server failed", || {
        resident(&world)["consecutiveFailures"] == 1
    });
}

#[test]
fn a_reply_without_an_echo_fails_the_use() {
    an_unechoed_artifact_fails_the_use(json!({"noEcho": true}));
}

#[test]
fn an_emitted_document_without_its_echo_fails_the_use() {
    an_unechoed_artifact_fails_the_use(json!({"missingEcho": "javascript/u00001.js"}));
}

/// A captured document of another language, which a build script may read, reaches the driver
/// through the daemon: the request lists it in `others` (#1419 review). The driver decides
/// whether it is a build input.
#[test]
fn a_captured_document_of_another_language_reaches_the_driver() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    // A Python document is not the stub's language: its change alone is not due.
    edit(&world, "names.py", "NAMES = [\"one\"]\n");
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
    let requests = requests(&world);
    assert_eq!(requests[1]["changed"], json!([path]), "{}", requests[1]);
    assert_eq!(
        requests[1]["others"],
        json!(["names.py"]),
        "{}",
        requests[1]
    );
}

/// A driver that asks for a new server (a build-script or proc-macro input changed) is stopped,
/// not as a failure, and the run's use goes to a new server.
#[test]
fn a_reload_reply_starts_a_new_server() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let full = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("reloaded".into());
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

/// A run cancelled after its sync rewrote the worktree but before its request reached the
/// driver leaves the worktree ahead of `worktree.json` and of the driver: the server is
/// discarded, not as a failure, and the next run starts a new one on the reverted tree.
#[test]
fn a_cancel_before_the_request_after_a_sync_discards_the_server() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let edited = "javascript/u00001.js";
    let original = fs::read_to_string(world.checkout.root.join(edited)).unwrap();
    edit(&world, edited, "function edited() { g(); }\n");
    world.wait_hook(USE);
    // The run is past its sync, blocked before it sends the request: cancel it there.
    let run_id = world.status()["activeRun"]["runId"]
        .as_str()
        .unwrap()
        .to_owned();
    let output = world.producer("cancel", &["--run", &run_id]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    world.release_hook(USE);
    rearm(&world, USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "cancelled", "{}", records[1]);
    let mut status = Value::Null;
    trellis::testing::wait_until("the server was discarded", || {
        status = resident(&world);
        status["lastExit"]["reason"] == "stopped: use cancelled"
    });
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    assert!(requests(&world).len() == 1, "nothing reached the driver");

    // The edit is reverted and another made: a new server serves them, from a worktree
    // written from scratch.
    let full = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("after-revert".into());
    });
    mode(&world, None, json!({"full": {"emit": full}}));
    edit(&world, edited, &original);
    // The revert alone is the selected base's revision, which is not due: move on from it.
    edit(
        &world,
        "javascript/u00002.js",
        "function third() { g(); }\n",
    );
    world.wait_hook(USE);
    world.release_hook(USE);
    let records = ended(&world, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert_eq!(records[2]["resident"], "resident: full (first use)");
}

#[test]
fn an_acknowledged_cancel_keeps_the_server_at_the_cancelled_revision() {
    let world = world(&[USE], &[]);
    approved(&world);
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
    // A newer head supersedes the run; the driver acknowledges the in-band cancel.
    let path = "javascript/u00002.js";
    edit(&world, path, "function third() { g(); }\n");
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "cancelled", "{}", records[1]);
    assert_eq!(records[1]["errorCode"], "cancelled: superseded");

    // The same server serves the next run, with a delta from the cancelled revision. Its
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
    assert_eq!(uses[2]["from"], uses[1]["revision"]);
    let status = resident(&world);
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
    assert_eq!(status["state"], "ready", "{status}");
    assert!(status["lastExit"].is_null(), "{status}");
}

#[test]
fn an_unacknowledged_cancel_stops_the_server_after_the_grace() {
    let world = world(&[], &[]);
    approved(&world);
    let hung = world.stub_dir.path().join("hung");
    // `hang` ignores the in-band cancel.
    mode(&world, None, json!({"hang": hung}));
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    opt_in(&world);
    trellis::testing::wait_until("the driver received its request", || hung.exists());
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
    let mut status = Value::Null;
    trellis::testing::wait_until("the server stopped", || {
        status = resident(&world);
        status["lastExit"]["reason"] == "stopped: use cancelled"
    });
    assert_eq!(status["consecutiveFailures"], 0, "{status}");
}

#[test]
fn a_change_of_the_servers_inputs_restarts_it() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    // A manifest is one of the server's inputs: the next use starts a new server.
    edit(&world, "package.json", "{\"name\": \"edited\"}\n");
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
            .push("restarted".into());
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
    assert_eq!(status["state"], "ready", "{status}");
}

#[test]
fn a_server_takes_the_kept_build_data_and_keeps_it_at_a_clean_stop() {
    let world = world(&[], &[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")]);
    approve(&world, &[]);
    let report = world.hook("build-data.report");
    let runs = || {
        fs::read_to_string(&report)
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap()
    };
    let batch = |variant: &str| {
        let artifact = world.artifact(|index| {
            index
                .metadata
                .as_mut()
                .unwrap()
                .tool_info
                .as_mut()
                .unwrap()
                .arguments
                .push(variant.into());
        });
        world.mode(json!({"emit": artifact, "buildData": report, "driver": {"buildData": report}}));
    };
    // A batch run keeps its target directory.
    batch("kept-by-a-run");
    let run = reply(&world.run(&[]));
    assert_eq!(run["outcome"], "imported", "{run}");
    assert_eq!(runs(), 1);

    // The server starts on it.
    let full = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("resident".into());
    });
    world.mode(json!({"driver": {"buildData": report, "full": {"emit": full}}}));
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    opt_in(&world);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(runs(), 2, "the server started on the kept build data");

    // A clean stop keeps it again, for the next batch run.
    support::enable_auto(&world.checkout.root, STUB, "resident = false");
    trellis::testing::wait_until("the server stopped", || {
        resident(&world)["lastExit"]["reason"] == "stopped: not retained"
    });
    let kept = state_dir(&world.checkout).join("build-data");
    assert!(kept.exists());
    batch("after-the-server");
    let run = reply(&world.run(&[]));
    assert_eq!(run["outcome"], "imported", "{run}");
    assert_eq!(runs(), 3, "the batch run reused the server's build data");
}

/// A build script the server ran without recording its output (it failed) makes its whole
/// package a build input, so the run record names it (#1651); one that recorded its output, and
/// a server whose scripts all did, are not named.
#[test]
fn a_build_script_that_recorded_no_output_is_named_in_the_run_record() {
    let world = world(&[], &[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")]);
    approve(&world, &[]);
    let full = world.artifact(|_| {});
    mode(
        &world,
        None,
        json!({
            "buildScripts": {
                "app-0123456789abcdef": true,
                "my-gen-89abcdef01234567": false,
                "my-gen-fedcba9876543210": false,
            },
            "full": {"emit": full},
        }),
    );
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    opt_in(&world);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");
    assert_eq!(records[0]["buildScriptsWithoutOutput"], json!(["my-gen"]));
}

/// A scan that cannot finish, here because more packages recorded no output than a note
/// holds, withholds the note and says so (#1651): it is never read as a clean result.
#[test]
fn an_incomplete_build_script_scan_is_recorded_as_incomplete() {
    let world = world(&[], &[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")]);
    approve(&world, &[]);
    let full = world.artifact(|_| {});
    let scripts: serde_json::Map<String, Value> = (0
        ..=trellis::producer::resident_use::BUILD_SCAN_MAX_NAMES)
        .map(|at| (format!("p{at}-0123456789abcdef"), json!(false)))
        .collect();
    mode(
        &world,
        None,
        json!({"buildScripts": scripts, "full": {"emit": full}}),
    );
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    opt_in(&world);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0]["buildScriptsScan"], "incomplete",
        "{}",
        records[0]
    );
    assert_eq!(
        records[0].get("buildScriptsWithoutOutput"),
        None,
        "{}",
        records[0]
    );
}

#[test]
fn build_scripts_that_recorded_their_output_are_not_named() {
    let world = world(&[], &[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")]);
    approve(&world, &[]);
    let full = world.artifact(|_| {});
    mode(
        &world,
        None,
        json!({
            // A stale failed run beside a recorded one: the driver reads the recorded output.
            "buildScripts": {"gen-0123456789abcdef": true, "gen-89abcdef01234567": false},
            "full": {"emit": full},
        }),
    );
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    opt_in(&world);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0].get("buildScriptsWithoutOutput"),
        None,
        "{}",
        records[0]
    );
}

#[test]
fn without_a_qualified_driver_rust_analyzer_keeps_its_batch_command() {
    let install = tempfile::tempdir().unwrap();
    let driver = install.path().join("trellis-rust-analyzer-driver");
    let world = world(
        &[USE],
        &[("TRELLIS_TEST_RA_DRIVER", driver.to_str().unwrap())],
    );
    approve(&world, &[]);
    world.emitting_variant(1);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    opt_in(&world);
    let records = ended(&world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: no driver");
    assert!(requests(&world).is_empty());
    let mut mcp = Mcp::initialized(&world);
    assert_eq!(
        settled_status(&mut mcp, "first"),
        fallback_status("has no usable driver")
    );
    assert_eq!(recorded_fallback(&world), "noDriver");

    // Once a run uses the server, there is nothing to report (#1840).
    fs::copy(support::stub_path(), &driver).unwrap();
    edit(
        &world,
        "javascript/u00000.js",
        "function second() { g(); }\n",
    );
    world.wait_hook(USE);
    let full = world.artifact(|_| {});
    mode(&world, None, json!({"full": {"emit": full}}));
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full (first use)");
    assert_eq!(settled_status(&mut mcp, "second"), json!([]));
    assert_eq!(recorded_fallback(&world), Value::Null);

    // Nor with `resident = false`: a batch run is what was asked for.
    support::enable_auto(&world.checkout.root, STUB, "resident = false");
    world.emitting_variant(2);
    edit(
        &world,
        "javascript/u00000.js",
        "function third() { g(); }\n",
    );
    let records = ended(&world, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert_eq!(settled_status(&mut mcp, "third"), json!([]));
}

/// `semanticStatus` of a declaration answer about `query`, once no semantic work is pending.
fn settled_status(mcp: &mut Mcp, query: &str) -> Value {
    let mut status = Value::Null;
    trellis::testing::wait_until("semantic catch-up published", || {
        status = declaration_semantic_status(mcp, query);
        !status
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["state"] == "catchingUp" || item["state"] == "needsReimport")
    });
    status
}

fn fallback_status(cause: &str) -> Value {
    pending_status(
        "residentFallback",
        &format!(
            "calls and references written by macros may be missing: rust-analyzer's resident server {cause}"
        ),
    )
}

/// #1840: the run that follows a manual import (#1834) has its server stopped at the memory
/// bound that import approved. The run names the bound and the option that raises it, publishes
/// its batch command's output, and the answers say what that output lacks. It is not started
/// again for the same import, before or after a restart.
#[test]
fn a_follow_up_whose_server_passes_its_memory_bound_says_so_and_is_not_repeated() {
    let world = world(&[], &[]);
    edit(
        &world,
        "javascript/u00000.js",
        "function first() { g(); }\n",
    );
    approve_variant(&world, &[], 0, &["--memory-mib", "256"]);
    let mut mcp = Mcp::initialized(&world);
    assert_eq!(settled_status(&mut mcp, "first"), json!([]));
    let hung = world.stub_dir.path().join("hung");
    mode(
        &world,
        Some(world.artifact(|_| {})),
        json!({"alloc": 400, "hang": hung}),
    );
    opt_in(&world);
    let runs = ended(&world, 1);
    assert_eq!(runs[0]["outcome"], "imported", "{}", runs[0]);
    assert_eq!(
        runs[0]["resident"],
        "resident: failed (limit_exceeded: producer memory over 256 MiB; raise it with --memory-mib on a manual run)"
    );
    idle_after(&world, &runs[0]);
    assert_eq!(recorded_fallback(&world), "memoryLimit");
    assert_eq!(
        settled_status(&mut mcp, "first"),
        fallback_status("stopped (memory limit)")
    );
    drop(mcp);
    restart(&world);
    only_the_edits_run_follows(&world, 2);
}

/// The sidecar each selected capture of the stub stores (#1690 B3): its SHA-256 and length,
/// by capture, newest last.
fn stored_expansions(world: &World) -> Vec<(Option<String>, Option<i64>)> {
    use rusqlite::{Connection, OpenFlags};
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    db.prepare(
        "SELECT expansions_sha256,length(expansions_bytes) FROM semantic_raw_captures \
         WHERE producer_id=?1 ORDER BY capture_id",
    )
    .unwrap()
    .query_map([STUB], |row| Ok((row.get(0)?, row.get(1)?)))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

/// rust-analyzer's protocol 2 (#1690): every request names its sidecar, the run validates the
/// one the driver wrote, the batch pairs it with the artifact, admission validates it again and
/// the capture keeps it; a delta on that base carries one too.
#[test]
fn a_resident_rust_batch_carries_and_stores_its_expansion_sidecar() {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);
    // The approval's manual run ran the batch command: no sidecar. The resident use's has one.
    let stored = stored_expansions(&world);
    assert_eq!(stored.len(), 2, "{stored:?}");
    assert_eq!(stored[0], (None, None));
    assert!(stored[1].0.as_ref().is_some_and(|sha| sha.len() == 64));
    assert!(stored[1].1.is_some_and(|length| length > 0));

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
    let stored = stored_expansions(&world);
    assert_eq!(stored.len(), 3, "{stored:?}");
    assert!(stored[2].0.is_some());
    let requests = requests(&world);
    for request in &requests {
        assert_eq!(request["v"], 2, "{request}");
        assert_eq!(
            request["expansions"],
            format!("out/{}.rax.json", request["id"].as_str().unwrap()),
        );
    }
}

/// A sidecar the reader refuses before acceptance sends the run to its batch command once
/// (#1690 B2): the server is failed, and the batch the command wrote publishes phase-1
/// evidence, with no sidecar.
fn a_refused_sidecar_falls_back_once(bad: &str, detail: &str) {
    let world = world(&[USE], &[]);
    approved(&world);
    first_full_use(&world);

    rearm(&world, USE);
    let path = "javascript/u00001.js";
    edit(&world, path, "function edited() { g(); }\n");
    world.wait_hook(USE);
    let artifact = delta_artifact(&world, path);
    let fallback = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push("fallback".into());
    });
    mode(
        &world,
        Some(fallback),
        json!({"badExpansions": bad, "delta": {"emit": artifact, "reemitted": [path]}}),
    );
    world.release_hook(USE);
    let records = ended(&world, 2);
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(
        records[1]["resident"],
        format!("resident: extensions invalid ({detail})")
    );
    trellis::testing::wait_until("the server failed", || {
        resident(&world)["consecutiveFailures"] == 1
    });
    // The run's own batch command published phase-1 evidence: no sidecar.
    let stored = stored_expansions(&world);
    assert_eq!(stored.last().unwrap(), &(None, None), "{stored:?}");
    // Only the one refused request reached the server.
    assert_eq!(requests(&world).len(), 2);
}

#[test]
fn a_missing_sidecar_falls_back_once() {
    a_refused_sidecar_falls_back_once("missing", "unreadable");
}

#[test]
fn a_sidecar_that_differs_from_its_echo_falls_back_once() {
    a_refused_sidecar_falls_back_once("echo", "echo mismatch");
}

#[test]
fn a_sidecar_without_an_entry_for_each_document_falls_back_once() {
    a_refused_sidecar_falls_back_once("entry", "document coverage");
}

#[test]
fn a_sidecar_for_another_text_falls_back_once() {
    a_refused_sidecar_falls_back_once("hash", "document hash");
}

#[test]
fn a_done_reply_without_its_echo_falls_back_once() {
    a_refused_sidecar_falls_back_once("noEcho", "no echo");
}

// --- an import a manual run made (#1834) ---

/// Whether the stub's selected batch at the head carries the expansion sidecar, which only a
/// resident run writes: the calls macros write come from it.
fn selection_has_sidecar(world: &World) -> bool {
    let (batch, _, _) = head_selection(world);
    let db = rusqlite::Connection::open_with_flags(
        world.index_db(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM semantic_raw_captures \
         WHERE batch_id=?1 AND expansions_sha256 IS NOT NULL)",
        [batch],
        |row| row.get(0),
    )
    .unwrap()
}

/// A full artifact for the published head in its own file, whose bytes `name` makes distinct. A
/// real producer's name their run's worktree, and no two batches capture the same bytes.
fn full_artifact(world: &World, name: &str) -> std::path::PathBuf {
    let artifact = world.artifact(|index| {
        let tool = index.metadata.as_mut().unwrap().tool_info.as_mut().unwrap();
        tool.arguments.push(name.into());
    });
    let file = world.stub_dir.path().join(format!("{name}.scip"));
    fs::copy(artifact, &file).unwrap();
    file
}

/// The owner idle at a head whose newest automatic run is `record`.
fn idle_after(world: &World, record: &Value) {
    trellis::testing::wait_until("autoRun idle after the run", || {
        let state = auto_state(world);
        state["state"] == "idle" && state["lastRunId"] == record["runId"]
    });
}

fn restart(world: &World) {
    support::stop_daemon(&world.checkout.home);
    assert!(world.producer("status", &[]).status.success());
}

/// Ends the test's automatic runs with one that an edit makes due. Every run started before it
/// has a record by then, so `count` records in all prove that none was started besides.
fn only_the_edits_run_follows(world: &World, count: usize) {
    let path = "javascript/u00002.js";
    edit(world, path, "function last() { g(); }\n");
    let head = world.status()["head"]["sourceRevision"].clone();
    trellis::testing::wait_until("the edit's run ended", || {
        auto_records(world)
            .iter()
            .any(|run| run["sourceRevision"] == head && run["finishedAt"].is_u64())
    });
    assert_eq!(
        auto_records(world).len(),
        count,
        "{:?}",
        auto_records(world)
    );
}

/// The issue's table (#1834): a manual import is followed by one resident run with no edit,
/// a later edit keeps its evidence, and a second manual import is followed by one more.
#[test]
fn a_manual_import_is_followed_by_one_resident_run_without_an_edit() {
    let world = world(&[USE], &[]);
    approved(&world);
    assert!(!selection_has_sidecar(&world));
    let first = full_artifact(&world, "first");
    mode(&world, None, json!({"full": {"emit": first}}));
    opt_in(&world);
    world.wait_hook(USE);
    world.release_hook(USE);
    let runs = ended(&world, 1);
    assert_eq!(runs[0]["outcome"], "imported", "{}", runs[0]);
    assert_eq!(runs[0]["resident"], "resident: full (first use)");
    assert!(selection_has_sidecar(&world));
    idle_after(&world, &runs[0]);

    rearm(&world, USE);
    let path = "javascript/u00001.js";
    edit(&world, path, "function edited() { g(); }\n");
    world.wait_hook(USE);
    let delta = delta_artifact(&world, path);
    let batch = full_artifact(&world, "batch");
    let full = full_artifact(&world, "full");
    mode(
        &world,
        Some(batch),
        json!({"full": {"emit": full}, "delta": {"emit": delta, "reemitted": [path]}}),
    );
    world.release_hook(USE);
    let runs = ended(&world, 2);
    assert_eq!(runs[1]["resident"], "resident: delta", "{}", runs[1]);
    assert!(selection_has_sidecar(&world));
    idle_after(&world, &runs[1]);

    // A manual run at that head drops the evidence, and one resident run restores it.
    rearm(&world, USE);
    let manual = reply(&world.run(&[]));
    assert_eq!(manual["outcome"], "imported", "{manual}");
    world.wait_hook(USE);
    assert!(!selection_has_sidecar(&world));
    world.release_hook(USE);
    let runs = ended(&world, 3);
    assert_eq!(runs[2]["outcome"], "imported", "{}", runs[2]);
    assert_eq!(runs[2]["sourceRevision"], manual["sourceRevision"]);
    assert!(selection_has_sidecar(&world));
    idle_after(&world, &runs[2]);
    assert_eq!(auto_records(&world).len(), 3);

    // Nothing is due after a restart either.
    restart(&world);
    only_the_edits_run_follows(&world, 4);
}

/// The follow-up's use fails and its run imports the batch command's output, which adds
/// nothing to the manual run's: it is not started again at that head, before or after a
/// restart.
#[test]
fn a_follow_up_that_falls_back_to_the_batch_command_is_not_repeated() {
    let world = world(&[], &[]);
    approved(&world);
    mode(
        &world,
        Some(world.artifact(|_| {})),
        json!({"error": "boom"}),
    );
    opt_in(&world);
    let runs = ended(&world, 1);
    assert_eq!(runs[0]["outcome"], "imported", "{}", runs[0]);
    let note = runs[0]["resident"].as_str().unwrap();
    assert!(note.starts_with("resident: failed ("), "{note}");
    assert!(!selection_has_sidecar(&world));
    idle_after(&world, &runs[0]);
    restart(&world);
    only_the_edits_run_follows(&world, 2);
}

/// Without a driver a follow-up would add nothing, so a manual import is not due one, before
/// or after a restart. Once the driver is there it is.
#[test]
fn a_manual_import_waits_for_a_driver() {
    let folder = tempfile::tempdir().unwrap();
    let driver = folder.path().join("trellis-rust-analyzer-driver");
    let world = world(&[], &[("TRELLIS_TEST_RA_DRIVER", driver.to_str().unwrap())]);
    approved(&world);
    let full = world.artifact(|_| {});
    mode(&world, Some(full.clone()), json!({"full": {"emit": full}}));
    opt_in(&world);
    // The first pass that reads the opt-in reads the head too, so `idle` is its decision.
    assert_eq!(wait_auto(&world, "idle")["enabled"], true);
    restart(&world);
    assert_eq!(wait_auto(&world, "idle")["enabled"], true);
    assert!(auto_records(&world).is_empty());

    let staged = folder.path().join("staged");
    fs::copy(support::stub_path(), &staged).unwrap();
    fs::rename(&staged, &driver).unwrap();
    let runs = ended(&world, 1);
    assert_eq!(runs[0]["outcome"], "imported", "{}", runs[0]);
    assert_eq!(runs[0]["resident"], "resident: full (first use)");
    assert!(selection_has_sidecar(&world));
    idle_after(&world, &runs[0]);
    only_the_edits_run_follows(&world, 2);
}

/// A manual run that used other settings than an automatic run would, such as
/// `--cargo-features`, is not replaced without an edit. The stub takes no settings, so its
/// record is given another settings digest. Nor is one whose trust profile the approval does
/// not hold: a crash after its import left an older approval.
#[test]
fn a_manual_import_an_automatic_run_would_not_repeat_is_kept_until_an_edit() {
    kept_until_an_edit("settingsSha256", &"b".repeat(64));
    kept_until_an_edit("trustProfile", "trusted");
}

fn kept_until_an_edit(field: &str, value: &str) {
    let world = world(&[], &[]);
    approve(&world, &[]);
    world.emitting_variant(1);
    let run = records(&world).remove(0);
    assert_ne!(run[field], value);
    let path = world
        .runs_dir()
        .join(run["runId"].as_str().unwrap())
        .join("run.json");
    let mut record = run.clone();
    record[field] = json!(value);
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    opt_in(&world);
    // The first pass that reads the opt-in reads the head too, so `idle` is its decision.
    assert_eq!(wait_auto(&world, "idle")["enabled"], true);
    assert!(auto_records(&world).is_empty());
    only_the_edits_run_follows(&world, 1);
}

/// With the resident server off, or for a producer whose resident run writes only what its
/// batch command does, a manual import is not due a run.
#[test]
fn a_manual_import_is_not_followed_where_a_resident_run_adds_nothing() {
    let off = world(&[], &[]);
    approve(&off, &[]);
    off.emitting_variant(1);
    support::enable_auto(&off.checkout.root, STUB, "");
    let pyrefly = native_world("pyrefly", "TRELLIS_TEST_PYREFLY_DRIVER", &[], &[]);
    approve(&pyrefly, &[]);
    pyrefly.emitting_variant(1);
    opt_in(&pyrefly);
    for world in [&off, &pyrefly] {
        assert_eq!(wait_auto(world, "idle")["enabled"], true);
        only_the_edits_run_follows(world, 1);
    }
}

/// A follow-up that fails is reported by `producer status`, before and after a restart, and is
/// not retried at that head. The manual import is current, so no answer calls it in need of
/// re-import, and a manual repair run is not followed by another attempt.
#[test]
fn a_failed_follow_up_is_reported_without_a_re_import_label() {
    let (name, value) = support::auto_intervals(FAST.0, FAST.1, FAST.2);
    let driver = support::stub_path().display().to_string();
    let world = World::with_git(
        &[("TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET", PRESLOT)],
        &[
            (trellis::testing::NATIVE_WATCHER_ENV, "on"),
            (name.as_str(), value.as_str()),
            ("TRELLIS_TEST_RESIDENT_DRIVER", "rust"),
            ("TRELLIS_TEST_RA_DRIVER", driver.as_str()),
        ],
    );
    edit(
        &world,
        "javascript/u00000.js",
        "function edited1() { g(); }\n",
    );
    approve(&world, &[PRESLOT]);
    let mut mcp = Mcp::initialized(&world);
    world.mode(json!({"stderr": 1, "exit": 1, "driver": {"error": "boom"}}));
    opt_in(&world);
    world.wait_hook(PRESLOT);
    assert_eq!(
        declaration_semantic_status(&mut mcp, "edited1")[0]["state"],
        "catchingUp"
    );
    world.release_hook(PRESLOT);
    let failed = wait_auto(&world, "failed");
    assert_eq!(failed["reason"], "automatic re-run failed: producer_failed");
    let runs = auto_records(&world);
    assert_eq!(failed["lastRunId"], runs[0]["runId"]);
    assert_eq!(declaration_semantic_status(&mut mcp, "edited1"), json!([]));
    drop(mcp);

    restart(&world);
    assert_eq!(wait_auto(&world, "failed")["reason"], failed["reason"]);
    world.emitting_variant(1);
    let repair = reply(&world.run(&[]));
    assert_eq!(repair["outcome"], "imported", "{repair}");
    assert_eq!(wait_auto(&world, "failed")["reason"], failed["reason"]);
    let mut mcp = Mcp::initialized(&world);
    assert_eq!(declaration_semantic_status(&mut mcp, "edited1"), json!([]));
    assert_eq!(auto_records(&world).len(), 1);
}
