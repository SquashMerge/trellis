//! #1414: a producer's build-data target directory (rust-analyzer's build scripts and proc
//! macros) is kept for the next run of the same checkout and key. The test stub stands in for
//! rust-analyzer: with `TRELLIS_TEST_PRODUCER_BUILD_DATA=1` it gets `CARGO_TARGET_DIR` and
//! reports how many runs its `target/` has seen.
#![cfg(feature = "test-support")]
use crate::producer_run::{World, entries, reply, stderr};
use crate::support::{self, state_dir};
use serde_json::{Value, json};
use std::fs;

fn world() -> World {
    world_with(&[], &[])
}

/// A world whose daemon also has `hooks` (socket file names) and `extra` in its environment.
fn world_with(hooks: &[(&str, &str)], extra: &[(&str, &str)]) -> World {
    let mut env = vec![("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")];
    env.extend_from_slice(extra);
    World::with_env(hooks, &env)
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

/// A take whose marker removal cannot be synced hands the run no directory: every run is cold,
/// none uses the uncertain move, and each still imports.
#[test]
fn a_failed_take_sync_never_runs_on_the_moved_directory() {
    let world = world_with(
        &[],
        &[("TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_TAKE_SYNC", "1")],
    );
    for variant in 0..3 {
        stub(&world, variant, json!({}));
        let (reply, seen) = run(&world, &[]);
        assert_eq!(reply["outcome"], "imported", "{reply}");
        assert_eq!(seen, 1, "run {variant} is cold");
    }
}

/// A keep whose marker cannot be synced leaves nothing reusable: the next run is cold.
#[test]
fn a_failed_keep_sync_leaves_no_kept_directory() {
    let world = world_with(
        &[],
        &[("TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_KEEP_SYNC", "1")],
    );
    for variant in 0..2 {
        stub(&world, variant, json!({}));
        let (reply, seen) = run(&world, &[]);
        assert_eq!(reply["outcome"], "imported", "{reply}");
        assert_eq!(seen, 1, "run {variant} is cold");
        assert!(kept(&world).is_empty(), "{:?}", kept(&world));
    }
}

/// A cancel that lands while the keep is pending (#1445) does not stop it: the stage still
/// commits, the run ends cancelled, and the next run is warm.
#[test]
fn a_cancel_during_the_keep_still_commits() {
    let world = world_with(
        &[("TRELLIS_TEST_PRODUCER_BUILD_DATA_KEEP_SOCKET", "keep.sock")],
        &[],
    );
    assert_eq!(cancel_at_the_keep(&world)["outcome"], "cancelled");
    assert_eq!(kept(&world).len(), 1, "committed despite the cancel");
    stub(&world, 1, json!({}));
    let (next, seen) = run(&world, &[]);
    assert_eq!(next["outcome"], "imported", "{next}");
    assert_eq!(seen, 2, "the next run is warm");
}

/// A cancel during the keep keeps the directory only through a successful commit: when the
/// commit's sync fails, nothing is kept and the next run is cold.
#[test]
fn a_cancel_during_a_failing_keep_keeps_nothing() {
    let world = world_with(
        &[("TRELLIS_TEST_PRODUCER_BUILD_DATA_KEEP_SOCKET", "keep.sock")],
        &[("TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_KEEP_SYNC", "1")],
    );
    assert_eq!(cancel_at_the_keep(&world)["outcome"], "cancelled");
    assert!(kept(&world).is_empty(), "{:?}", kept(&world));
    stub(&world, 1, json!({}));
    assert_eq!(run(&world, &[]).1, 1, "the next run is cold");
}

/// Run the stub, hold it at the keep, cancel it there and release it; the run's reply.
fn cancel_at_the_keep(world: &World) -> Value {
    stub(world, 0, json!({}));
    let _ = fs::remove_file(report_path(world));
    let child = world.spawn_run(&[]);
    world.wait_hook("keep.sock");
    let run_id = world.active_run()["runId"].as_str().unwrap().to_owned();
    let output = world.producer("cancel", &["--run", &run_id]);
    assert!(output.status.success(), "{}", stderr(&output));
    world.release_hook("keep.sock");
    reply(&child.wait_with_output().unwrap())
}

/// Start a stub that records its run in its target and then sleeps, and cancel it while it
/// runs; the run's reply.
fn cancel_while_running(world: &World, variant: u32) -> Value {
    stub(world, variant, json!({"sleep": true}));
    let _ = fs::remove_file(report_path(world));
    let child = world.spawn_run(&[]);
    trellis::testing::wait_until("the stub to record its run", || report_path(world).exists());
    let run_id = world.active_run()["runId"].as_str().unwrap().to_owned();
    let output = world.producer("cancel", &["--run", &run_id]);
    assert!(output.status.success(), "{}", stderr(&output));
    reply(&child.wait_with_output().unwrap())
}

/// #1445: a run cancelled while its producer runs keeps its build data when its group is proven
/// empty: Cargo rebuilds whatever the interrupted build left unfinished. The next run is warm.
#[test]
fn a_cancelled_run_with_an_empty_group_keeps_its_build_data() {
    let world = world();
    stub(&world, 0, json!({}));
    assert_eq!(run(&world, &[]).1, 1);
    let cancelled = cancel_while_running(&world, 1);
    assert_eq!(cancelled["outcome"], "cancelled", "{cancelled}");
    assert_eq!(
        cancelled["diagnostics"]["groupStatus"], "empty",
        "{cancelled}"
    );
    assert_eq!(kept(&world).len(), 1, "kept after the cancel");
    stub(&world, 2, json!({}));
    let (next, seen) = run(&world, &[]);
    assert_eq!(next["outcome"], "imported", "{next}");
    assert_eq!(seen, 3, "the next run takes the cancelled run's target");
}

/// Replace the daemon with one started with the world's environment and `extra`, and wait until
/// its startup reconciliation has committed.
fn restart(world: &World, extra: &[(&str, &str)]) {
    support::stop_daemon(&world.checkout.home);
    let mut command = world.checkout.cli();
    command.envs(world.env.iter().map(|(name, value)| (name, value)));
    command.envs(extra.iter().copied());
    crate::child::settled(command, &world.checkout.root, None);
}

/// A cancelled run whose group is not proven empty may still have a process writing to its
/// target. A clean run keeps a directory first; the cancelled run, under a daemon that reports
/// its group `unknown`, takes that directory and discards it rather than keeping or refreshing
/// it, so the next run is cold.
#[test]
fn a_cancelled_run_with_an_unproven_group_discards_its_build_data() {
    let world = world();
    stub(&world, 0, json!({}));
    assert_eq!(run(&world, &[]).1, 1);
    let slots = kept(&world);
    assert_eq!(slots.len(), 1, "{slots:?}");

    // Only the cancelled run's daemon reports its group unknown.
    restart(&world, &[("TRELLIS_TEST_PRODUCER_GROUP_UNKNOWN", "1")]);
    let cancelled = cancel_while_running(&world, 1);
    assert_eq!(cancelled["outcome"], "cancelled", "{cancelled}");
    assert_eq!(
        cancelled["diagnostics"]["groupStatus"], "unknown",
        "{cancelled}"
    );
    assert_eq!(
        fs::read_to_string(report_path(&world)).unwrap(),
        "2",
        "the cancelled run took the kept directory"
    );
    assert!(kept(&world).is_empty(), "{:?}", kept(&world));

    restart(&world, &[]);
    stub(&world, 2, json!({}));
    let (next, seen) = run(&world, &[]);
    assert_eq!(next["outcome"], "imported", "{next}");
    assert_eq!(seen, 1, "the next run is cold");
}

/// A cancel that lands after the keep committed (here at the hold point after the producer
/// phase, which follows the commit) still ends the run cancelled, but the build data was
/// complete when it was kept: it stays reusable, and the next run is warm.
#[test]
fn a_cancel_after_the_keep_commit_keeps_the_build_data() {
    let world = world_with(
        &[("TRELLIS_TEST_PRODUCER_EXITED_SOCKET", "exited.sock")],
        &[],
    );
    stub(&world, 0, json!({}));
    let _ = fs::remove_file(report_path(&world));
    let child = world.spawn_run(&[]);
    world.wait_hook("exited.sock");
    let slots = kept(&world);
    assert_eq!(slots.len(), 1, "committed before the hold: {slots:?}");
    let run_id = world.active_run()["runId"].as_str().unwrap().to_owned();
    let output = world.producer("cancel", &["--run", &run_id]);
    assert!(output.status.success(), "{}", stderr(&output));
    world.release_hook("exited.sock");
    let reply = reply(&child.wait_with_output().unwrap());
    assert_eq!(reply["outcome"], "cancelled", "{reply}");
    assert_eq!(kept(&world), slots, "the committed directory stays");

    stub(&world, 1, json!({}));
    let (next, seen) = run(&world, &[]);
    assert_eq!(next["outcome"], "imported", "{next}");
    assert_eq!(seen, 2, "the next run is warm");
}
