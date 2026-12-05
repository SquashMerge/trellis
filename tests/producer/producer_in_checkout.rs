//! #1528 (owner ruling A): a row that runs in the checkout itself, as trusted scip-java does,
//! gets no worktree. The run binds the captured revision before the producer starts and checks
//! the checkout against it after the producer exits: a checkout that differs gives the typed
//! `stale_basis` outcome and nothing is published. The test stub stands in for scip-java: with
//! `TRELLIS_TEST_PRODUCER_IN_CHECKOUT=1` its row runs in the checkout. The fixture daemons take
//! synthetic watcher ingress only (#720), so an edit here never moves the head: only the
//! binding check can see it.
#![cfg(feature = "test-support")]
use crate::producer_run::{World, marker_lines, reply, stderr};
use serde_json::{Value, json};
use std::fs;
use trellis::producer::run::{STALE_BEFORE, STALE_DURING};

const IN_CHECKOUT: (&str, &str) = ("TRELLIS_TEST_PRODUCER_IN_CHECKOUT", "1");
const SOURCE: &str = "javascript/u00000.js";

fn world(hooks: &[(&str, &str)]) -> World {
    World::with_env(hooks, &[IN_CHECKOUT])
}

/// The head the status reports: a published import moves it.
fn head(world: &World) -> Value {
    world.status()["head"].clone()
}

/// The run starts in the checkout, with the plan saying so and no worktree written, and its
/// artifact, which names the workspace as its project root, imports.
#[test]
fn a_run_in_the_checkout_starts_there_and_imports() {
    let world = world(&[]);
    let root = world.checkout.root.to_str().unwrap().to_owned();
    let dump = world.hook("env.json");
    let artifact = world.artifact(|index| {
        index.metadata.as_mut().unwrap().project_root = format!("file://{root}");
    });
    world.mode(json!({"emit": artifact, "envdump": dump}));
    let plan = world.plan(&[]);
    assert_eq!(plan["command"]["cwd"], root.as_str(), "{plan}");

    let output = world.run(&[]);
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "imported", "{reply}");
    let dumped: Value = serde_json::from_slice(&fs::read(&dump).unwrap()).unwrap();
    assert_eq!(dumped["cwd"], root.as_str());
    // HOME stays the run's own.
    let run_dir = world.runs_dir().join(reply["runId"].as_str().unwrap());
    let home = dumped["env"]["HOME"].as_str().unwrap();
    assert!(home.ends_with("/home"), "{home}");
    assert!(!run_dir.join("worktree").exists());
}

/// An edit to a captured source while the producer runs is `stale_basis`: the artifact the
/// producer wrote is never submitted, and the head does not move.
#[test]
fn an_edit_during_the_run_is_stale_and_publishes_nothing() {
    let world = world(&[("TRELLIS_TEST_PRODUCER_SPAWNED_SOCKET", "spawned.sock")]);
    world.emitting();
    let before = head(&world);
    let child = world.spawn_run(&[]);
    world.wait_hook("spawned.sock");
    fs::write(
        world.checkout.root.join(SOURCE),
        "function changed() { g(); }\n",
    )
    .unwrap();
    world.release_hook("spawned.sock");

    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed", "{reply}");
    assert_eq!(reply["outcome"], "stale_basis", "{reply}");
    assert_eq!(reply["errorCode"], STALE_DURING, "{reply}");
    assert_eq!(reply["import"], Value::Null, "nothing was submitted");
    // The producer did run to its end.
    assert_eq!(reply["diagnostics"]["exit"]["code"], 0, "{reply}");
    let record = world.record(reply["runId"].as_str().unwrap());
    assert_eq!(record["errorCode"], STALE_DURING);
    assert_eq!(record["requestId"], Value::Null);
    assert_eq!(head(&world), before, "a stale run published");
    assert_eq!(world.stub_entry()["mode"], "importedOnly");
    assert!(
        fs::read_to_string(world.checkout.daemon_stderr())
            .unwrap()
            .contains(&format!("{STALE_DURING} ({SOURCE})"))
    );
}

/// A checkout that already differs from the captured revision when the run starts (the watcher
/// has not published the edit yet) is `stale_basis` before the producer starts.
#[test]
fn a_checkout_ahead_of_its_capture_is_stale_before_the_producer_starts() {
    let world = world(&[]);
    world.emitting();
    let before = head(&world);
    let args = world.run_args(&[]);
    fs::remove_file(world.checkout.root.join(SOURCE)).unwrap();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = world.producer("run", &args);
    let reply = reply(&output);
    assert_eq!(reply["outcome"], "stale_basis", "{reply}");
    assert_eq!(reply["errorCode"], STALE_BEFORE, "{reply}");
    assert_eq!(marker_lines(&world), 0, "the producer started");
    assert_eq!(head(&world), before);
}

/// The binding is by content: a build that rewrites a source with the same bytes, and the
/// build's own output beside the sources, are not changes.
#[test]
fn rewriting_the_same_bytes_and_build_output_are_not_stale() {
    let world = world(&[("TRELLIS_TEST_PRODUCER_SPAWNED_SOCKET", "spawned.sock")]);
    world.emitting();
    let child = world.spawn_run(&[]);
    world.wait_hook("spawned.sock");
    let source = world.checkout.root.join(SOURCE);
    fs::write(&source, fs::read(&source).unwrap()).unwrap();
    fs::create_dir_all(world.checkout.root.join("build/classes")).unwrap();
    fs::write(
        world.checkout.root.join("build/classes/A.class"),
        b"\xca\xfe",
    )
    .unwrap();
    world.release_hook("spawned.sock");
    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert_eq!(reply["outcome"], "imported", "{reply} {}", stderr(&output));
}

/// Gradle's own text when the user's build holds a lock it waited for (#1528): the run is
/// `producer_failed: build_tool_busy`, with that reason in its failure summary.
#[test]
fn a_gradle_lock_held_by_another_build_is_build_tool_busy() {
    let world = world(&[]);
    world.mode(json!({
        "stderrText": "FAILURE: Build failed with an exception.\n\n* What went wrong:\nTimeout waiting to lock build output cleanup cache (/w/.gradle/buildOutputCleanup). It is currently in use by another Gradle instance.\nOwner PID: 4242\nOur PID: 4343\n",
        "exit": 1,
    }));
    let busy = reply(&world.run(&[]));
    assert_eq!(busy["outcome"], "producer_failed", "{busy}");
    assert_eq!(
        busy["errorCode"], "producer_failed: build_tool_busy",
        "{busy}"
    );
    assert_eq!(busy["failure"]["reason"], "build_tool_busy", "{busy}");
    // Any other failure keeps its plain code.
    world.mode(json!({"stderrText": "FAILURE: Build failed with an exception.\n", "exit": 1}));
    let other = reply(&world.run(&[]));
    assert_eq!(other["errorCode"], "producer_failed", "{other}");
    assert_eq!(other["failure"]["reason"], Value::Null, "{other}");
}
