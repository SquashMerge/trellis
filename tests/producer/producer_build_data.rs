//! #1414: a producer's build-data target directory (rust-analyzer's build scripts and proc
//! macros) is kept for the next run of the same checkout and key. The test stub stands in for
//! rust-analyzer: with `TRELLIS_TEST_PRODUCER_BUILD_DATA=1` it gets `CARGO_TARGET_DIR` and
//! reports how many runs its `target/` has seen.
#![cfg(feature = "test-support")]
use crate::producer_run::{World, entries, reply};
use crate::support::state_dir;
use serde_json::{Value, json};
use std::fs;

fn world() -> World {
    World::with_env(&[], &[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")])
}

/// Set the stub to emit a valid artifact (its bytes differ per `variant`) and report the runs
/// its target directory has seen, with `extra` applied last.
fn stub(world: &World, variant: u32, extra: Value) {
    let artifact = world.artifact(|index| {
        index
            .metadata
            .as_mut()
            .unwrap()
            .tool_info
            .as_mut()
            .unwrap()
            .arguments
            .push(format!("variant-{variant}"));
    });
    let mut mode = json!({"emit": artifact, "buildData": report_path(world)});
    mode.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    world.mode(mode);
}

fn report_path(world: &World) -> std::path::PathBuf {
    world.hook("build-data.report")
}

/// Run and return the reply and the number of runs the producer's target directory has seen.
fn run(world: &World, extra: &[&str]) -> (Value, u32) {
    let _ = fs::remove_file(report_path(world));
    let reply = reply(&world.run(extra));
    let seen = fs::read_to_string(report_path(world))
        .map(|text| text.parse().unwrap())
        .unwrap_or(0);
    (reply, seen)
}

fn kept(world: &World) -> Vec<String> {
    let dir = state_dir(&world.checkout).join("build-data");
    if !dir.exists() {
        return Vec::new();
    }
    entries(&dir)
}

#[test]
fn a_second_run_reuses_the_kept_build_data() {
    let world = world();
    stub(&world, 0, json!({}));
    let (first, seen) = run(&world, &[]);
    assert_eq!(first["outcome"], "imported", "{first}");
    assert_eq!(seen, 1, "the first run is cold");
    let slots = kept(&world);
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert!(slots[0].starts_with("trellis-synthetic-scip-"), "{slots:?}");
    let first_dir = world.runs_dir().join(first["runId"].as_str().unwrap());
    assert!(!first_dir.join("target").exists());

    stub(&world, 1, json!({}));
    let (second, seen) = run(&world, &[]);
    assert_eq!(second["outcome"], "imported", "{second}");
    assert_eq!(seen, 2, "the second run reuses the first run's target");
    assert_eq!(kept(&world), slots, "the same key keeps the same name");
}

/// A producer that fails or times out leaves its target directory in doubt: it is discarded,
/// and the next run is cold.
#[test]
fn a_failed_or_timed_out_run_discards_build_data() {
    let world = world();
    stub(&world, 0, json!({}));
    assert_eq!(run(&world, &[]).1, 1);

    stub(&world, 1, json!({"exit": 1}));
    let (failed, seen) = run(&world, &[]);
    assert_eq!(failed["outcome"], "producer_failed", "{failed}");
    assert_eq!(seen, 2, "the failed run had taken the kept target");
    assert!(kept(&world).is_empty(), "{:?}", kept(&world));

    stub(&world, 1, json!({}));
    assert_eq!(run(&world, &[]).1, 1, "cold after a failure");

    stub(&world, 2, json!({"sleep": true}));
    let (timed_out, _) = run(&world, &["--timeout-secs", "1"]);
    assert_eq!(timed_out["outcome"], "timed_out", "{timed_out}");
    assert!(kept(&world).is_empty(), "{:?}", kept(&world));
    stub(&world, 2, json!({}));
    assert_eq!(run(&world, &[]).1, 1, "cold after a timeout");
}

/// The key covers the trust profile, as it does the toolchain, features and pin: a run under
/// another key starts cold and replaces the kept directory.
#[test]
fn a_changed_key_starts_cold() {
    let world = world();
    stub(&world, 0, json!({}));
    assert_eq!(run(&world, &[]).1, 1);
    let restricted = kept(&world);

    stub(&world, 1, json!({}));
    let (trusted, seen) = run(&world, &["--trust", "trusted"]);
    assert_eq!(trusted["outcome"], "imported", "{trusted}");
    assert_eq!(seen, 1, "another key starts cold");
    let slots = kept(&world);
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert_ne!(slots, restricted);

    stub(&world, 2, json!({}));
    assert_eq!(run(&world, &["--trust", "trusted"]).1, 2);
}
