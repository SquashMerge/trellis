use super::process_info;
use super::state::{
    BuildDataKept, BuildDataStage, BuildDataStep, DaemonIdentity, MAX_APPROVAL_BYTES, PickupConfig,
    PickupEntry, RETAINED_RUNS, ResidentRecord, RunOrigin, RunRecord, RunState, StateDir,
    StateLocation, no_build_data_fault,
};
use super::{GroupStatus, ProcessIdentity, TrustProfile};
use crate::store::topology::{TopologyRoots, WorkspaceIdentity};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
};
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    roots: TopologyRoots,
    identity: WorkspaceIdentity,
    workspace: PathBuf,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("work");
    fs::create_dir(&workspace).unwrap();
    let roots =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let identity = WorkspaceIdentity::discover(Some(&workspace), &workspace).unwrap();
    Fixture {
        _temp: temp,
        roots,
        identity,
        workspace,
    }
}

fn state(fixture: &Fixture) -> StateDir {
    StateDir::open(&fixture.roots, &fixture.identity).unwrap()
}

fn run_id(n: u32) -> String {
    format!("{n:032x}")
}

fn other_daemon() -> DaemonIdentity {
    DaemonIdentity {
        pid: 1,
        start_time: 0,
    }
}

fn record(n: u32, state: RunState, daemon: DaemonIdentity) -> RunRecord {
    RunRecord {
        version: 1,
        run_id: run_id(n),
        producer: "scip-typescript".into(),
        trust_profile: TrustProfile::Restricted,
        plan_sha256: "0".repeat(64),
        source_revision: "revision".into(),
        state,
        outcome: None,
        error_code: None,
        daemon,
        process: None,
        request_id: None,
        created_at: u64::from(n),
        finished_at: None,
        diagnostics: None,
        group_status: None,
        failure: None,
        origin: RunOrigin::Manual,
        settings_sha256: None,
        resident: None,
        coverage: None,
        package_projects: None,
        build_output_omitted: None,
        build_scripts_without_output: None,
        build_scripts_scan: None,
        nested_roots: None,
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

fn populate(dir: &Path, names: &[&str]) {
    for name in names {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(dir.join(name).join("file"), b"x").unwrap();
    }
}

#[test]
fn run_dir_is_private_and_outside_workspace() {
    let fixture = fixture();
    let state = state(&fixture);
    let dir = state.create_run_dir(&run_id(1)).unwrap();
    assert!(!dir.starts_with(&fixture.workspace));
    assert_eq!(
        dir,
        fixture
            .roots
            .producer_state_dir(&fixture.identity)
            .join("runs")
            .join(run_id(1))
    );
    for level in [
        fixture.roots.cache.join("producers"),
        state.path().to_owned(),
        state.path().join("runs"),
        dir,
    ] {
        assert_eq!(mode(&level), 0o700, "{}", level.display());
    }
    assert!(state.run_dir("../escape").is_err());
    assert!(state.run_dir("ABCDEF").is_err());
    assert!(state.pickup_dir(&"G".repeat(32)).is_err());
}

#[test]
fn rejects_symlinked_or_foreign_state_dir() {
    let fixture = fixture();
    let state = state(&fixture);
    state.create_run_dir(&run_id(1)).unwrap();
    let path = state.path().to_owned();

    // Another user's or group-accessible state is not private.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
    let error = StateDir::open(&fixture.roots, &fixture.identity).unwrap_err();
    assert!(
        error.to_string().contains("unsafe producer state"),
        "{error}"
    );
    assert!(state.create_run_dir(&run_id(2)).is_err());
    assert!(StateDir::existing(&fixture.roots, &fixture.identity).is_err());
    assert_eq!(
        mode(&path),
        0o750,
        "unsafe state is refused, never repaired"
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();

    // A symlink in place of the state directory, or of a level below it.
    let elsewhere = fixture.workspace.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir_all(&path).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    let error = StateDir::open(&fixture.roots, &fixture.identity).unwrap_err();
    assert!(
        error.to_string().contains("unsafe producer state"),
        "{error}"
    );
    fs::remove_file(&path).unwrap();

    let state = StateDir::open(&fixture.roots, &fixture.identity).unwrap();
    std::os::unix::fs::symlink(&elsewhere, state.path().join("runs")).unwrap();
    assert!(state.create_run_dir(&run_id(3)).is_err());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn run_record_round_trips_and_corrupt_record_is_typed() {
    let fixture = fixture();
    let state = state(&fixture);
    state.create_run_dir(&run_id(1)).unwrap();
    assert_eq!(state.read_run_record(&run_id(1)).unwrap(), None);
    let written = record(1, RunState::Running, DaemonIdentity::current());
    state.write_run_record(&written).unwrap();
    assert_eq!(state.read_run_record(&run_id(1)).unwrap(), Some(written));
    let path = state.run_dir(&run_id(1)).unwrap().join("run.json");
    assert_eq!(mode(&path), 0o600);
    fs::write(&path, br#"{"version":1,"unknown":true}"#).unwrap();
    let error = state.read_run_record(&run_id(1)).unwrap_err();
    assert!(error.to_string().starts_with("producer_state_corrupt"));
    assert!(state.runs().unwrap().is_empty());
}

#[test]
fn producer_phase_end_strips_work_dirs() {
    let fixture = fixture();
    let state = state(&fixture);
    let dir = state.create_run_dir(&run_id(1)).unwrap();
    state
        .write_run_record(&record(1, RunState::Running, DaemonIdentity::current()))
        .unwrap();
    populate(
        &dir,
        &[
            "worktree",
            "bin",
            "home",
            "tmp",
            "target",
            "producer-config",
            "logs",
            "out",
            "batch",
        ],
    );
    state.end_producer_phase(&run_id(1)).unwrap();
    for gone in [
        "worktree",
        "bin",
        "home",
        "tmp",
        "target",
        "producer-config",
        "logs",
    ] {
        assert!(!dir.join(gone).exists(), "{gone}");
    }
    assert!(dir.join("out/file").exists());
    assert!(dir.join("batch/file").exists());
    assert!(dir.join("run.json").exists());
    state.end_producer_phase(&run_id(1)).unwrap();
}

#[test]
fn terminal_run_strips_to_record() {
    let fixture = fixture();
    let state = state(&fixture);
    let dir = state.create_run_dir(&run_id(1)).unwrap();
    state
        .write_run_record(&record(1, RunState::Done, DaemonIdentity::current()))
        .unwrap();
    populate(&dir, &["worktree", "logs", "out", "batch"]);
    state.strip_to_record(&run_id(1)).unwrap();
    let left: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["run.json"]);
}

/// #1510: the copy of an artifact without its build output documents takes the snapshot slot,
/// so a terminal run strips it with the producer's own output (T09).
#[test]
fn a_filtered_artifact_is_stripped_with_the_run() {
    let fixture = fixture();
    let state = state(&fixture);
    let dir = state.create_run_dir(&run_id(1)).unwrap();
    state
        .write_run_record(&record(1, RunState::Failed, DaemonIdentity::current()))
        .unwrap();
    let (slot, _) = super::batch::SNAPSHOT_PATH.split_once('/').unwrap();
    populate(&dir, &["out", slot, "batch"]);
    state.strip_to_record(&run_id(1)).unwrap();
    let left: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["run.json"]);
}

#[test]
fn retains_ten_newest_run_records() {
    let fixture = fixture();
    let state = state(&fixture);
    for n in 1..=(RETAINED_RUNS as u32 + 3) {
        state.create_run_dir(&run_id(n)).unwrap();
        state
            .write_run_record(&record(n, RunState::Done, DaemonIdentity::current()))
            .unwrap();
    }
    // A live run is never pruned, whatever its age.
    state.create_run_dir(&run_id(100)).unwrap();
    let mut live = record(100, RunState::Running, DaemonIdentity::current());
    live.created_at = 0;
    state.write_run_record(&live).unwrap();
    state.prune_runs(&BTreeSet::new()).unwrap();
    let kept: BTreeSet<String> = state
        .runs()
        .unwrap()
        .into_iter()
        .map(|r| r.run_id)
        .collect();
    let expected: BTreeSet<String> = (4..=13).chain([100]).map(run_id).collect();
    assert_eq!(kept, expected);
    for n in 1..=3 {
        assert!(!state.run_dir(&run_id(n)).unwrap().exists());
    }
}

#[test]
fn pickups_do_not_consume_run_retention() {
    let fixture = fixture();
    let state = state(&fixture);
    for n in 1..=RETAINED_RUNS as u32 {
        state.create_run_dir(&run_id(n)).unwrap();
        state
            .write_run_record(&record(n, RunState::Done, DaemonIdentity::current()))
            .unwrap();
    }
    for n in 1000..1020 {
        let dir = state.create_pickup_dir(&run_id(n)).unwrap();
        populate(&dir, &["out", "batch"]);
    }
    state.prune_runs(&BTreeSet::new()).unwrap();
    assert_eq!(state.runs().unwrap().len(), RETAINED_RUNS);
    state.remove_pickup_dir(&run_id(1000)).unwrap();
    assert!(!state.pickup_dir(&run_id(1000)).unwrap().exists());
    assert!(state.pickup_dir(&run_id(1001)).unwrap().exists());
}

#[test]
fn pickup_config_round_trips_and_clears() {
    let fixture = fixture();
    let state = state(&fixture);
    assert_eq!(state.read_pickup_config().unwrap(), None);
    let config = PickupConfig {
        version: 1,
        entries: vec![PickupEntry {
            producer: "scip-typescript".into(),
            artifact: "/tmp/index.scip".into(),
            last_imported: None,
        }],
    };
    state.write_pickup_config(&config).unwrap();
    assert_eq!(state.read_pickup_config().unwrap(), Some(config));
    state.clear_pickup_config().unwrap();
    assert_eq!(state.read_pickup_config().unwrap(), None);
    fs::write(state.path().join("pickup.json"), b"[]").unwrap();
    let error = state.read_pickup_config().unwrap_err();
    assert!(error.to_string().starts_with("producer_state_corrupt"));
}

/// A shell that leads its own group and sleeps, standing in for a producer
/// orphaned by a crashed daemon.
fn orphan_group() -> Child {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "sleep 60 & wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    command.spawn().unwrap()
}

fn abandoned_run(state: &StateDir, n: u32, child: &Child, start_offset: u64) {
    state.create_run_dir(&run_id(n)).unwrap();
    let mut running = record(n, RunState::Running, other_daemon());
    let pgid = child.id() as i32;
    running.process = Some(ProcessIdentity {
        pgid,
        leader_start_time: process_info::start_time(pgid).unwrap() + start_offset,
    });
    state.write_run_record(&running).unwrap();
    populate(&state.run_dir(&run_id(n)).unwrap(), &["worktree", "out"]);
}

fn kill_group(mut child: Child) {
    unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
    let _ = child.wait();
}

/// Owner ruling 2026-11-02 (#624): recovery has only a recorded PID and start time, which
/// cannot atomically prove the group is still the run's, so it never signals it. Even a
/// leader that still has the recorded start time is left running; termination is
/// unestablished and membership unknown.
#[test]
fn sweep_never_signals_a_recorded_group_and_reports_it_unknown() {
    let fixture = fixture();
    let state = state(&fixture);
    for (n, offset) in [(1, 0), (2, 1)] {
        let mut child = orphan_group();
        abandoned_run(&state, n, &child, offset);
        let pid = child.id() as i32;
        let report = state
            .sweep(&DaemonIdentity::current(), &BTreeSet::new())
            .unwrap();
        assert_eq!(report.unestablished_groups, [pid]);
        assert_eq!(report.abandoned_runs, [run_id(n)]);
        // The leader is this test's child: a signalled leader would have exited (and a
        // zombie still counts as a group member, so a group probe could not tell).
        assert!(
            child.try_wait().unwrap().is_none(),
            "recovery never signals a recorded group"
        );
        let after = state.read_run_record(&run_id(n)).unwrap().unwrap();
        assert_eq!(after.state, RunState::Failed);
        assert_eq!(after.outcome.as_deref(), Some("abandoned"));
        assert_eq!(
            after.error_code.as_deref(),
            Some("abandoned: producer termination unestablished")
        );
        assert_eq!(after.group_status, Some(GroupStatus::Unknown));
        assert!(after.finished_at.is_some());
        let dir = state.run_dir(&run_id(n)).unwrap();
        assert!(!dir.join("worktree").exists());
        assert!(!dir.join("out").exists());
        kill_group(child);
    }
}

/// A recorded group ID with no process at all is proven gone, so the run is plainly
/// abandoned with an empty group; one whose producer phase had ended keeps what its owner
/// established.
#[test]
fn sweep_records_a_vanished_group_empty_and_keeps_an_established_status() {
    let fixture = fixture();
    let state = state(&fixture);
    // This case needs a group whose every member can be reaped by this test.
    // The shell fixture has a background child that can outlive its leader's wait.
    let child = Command::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    abandoned_run(&state, 1, &child, 0);
    kill_group(child);
    state.create_run_dir(&run_id(2)).unwrap();
    let mut importing = record(2, RunState::Importing, other_daemon());
    importing.process = Some(ProcessIdentity {
        pgid: i32::MAX,
        leader_start_time: 1,
    });
    importing.group_status = Some(GroupStatus::Unknown);
    state.write_run_record(&importing).unwrap();
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert_eq!(report.unestablished_groups, [i32::MAX]);
    let vanished = state.read_run_record(&run_id(1)).unwrap().unwrap();
    assert_eq!(vanished.error_code.as_deref(), Some("abandoned"));
    assert_eq!(vanished.group_status, Some(GroupStatus::Empty));
    let established = state.read_run_record(&run_id(2)).unwrap().unwrap();
    assert_eq!(established.group_status, Some(GroupStatus::Unknown));
    assert_eq!(
        established.error_code.as_deref(),
        Some("abandoned: producer termination unestablished")
    );
}

#[test]
fn sweep_ignores_runs_this_daemon_owns() {
    let fixture = fixture();
    let state = state(&fixture);
    state.create_run_dir(&run_id(2)).unwrap();
    state
        .write_run_record(&record(2, RunState::Running, DaemonIdentity::current()))
        .unwrap();
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert!(report.abandoned_runs.is_empty());
    assert_eq!(
        state.read_run_record(&run_id(2)).unwrap().unwrap().state,
        RunState::Running
    );
}

/// A run directory appears only with its first record (#1239). A sweep by the run's own
/// daemon (its activation, on another thread) while the run is paused between creating its
/// directory and writing that record leaves the run alone, and the record lands.
#[test]
fn a_sweep_during_run_creation_spares_the_live_run() {
    let fixture = fixture();
    let state = state(&fixture);
    let (paused_tx, paused_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel::<()>();
    let creator = state.clone();
    let run = std::thread::spawn(move || {
        let record = record(1, RunState::Materializing, DaemonIdentity::current());
        creator.create_run_with_hook(&record, || {
            paused_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
        })
    });
    paused_rx.recv().unwrap();
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    resume_tx.send(()).unwrap();
    let dir = run.join().unwrap().unwrap();
    assert_eq!(dir, state.run_dir(&run_id(1)).unwrap());
    assert!(report.abandoned_runs.is_empty());
    assert_eq!(
        state.read_run_record(&run_id(1)).unwrap().unwrap().state,
        RunState::Materializing
    );
    let names: Vec<_> = fs::read_dir(state.path().join("runs"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, [run_id(1).as_str()], "no staging name is left");
}

/// What a crashed daemon left while creating a run, before or after its first record was
/// written into the staging directory, is removed by the next daemon's sweep, as is a run
/// directory with no record.
#[test]
fn sweep_removes_partial_run_dirs_a_crashed_daemon_left() {
    let fixture = fixture();
    let state = state(&fixture);
    let bare = state.create_run_dir(&run_id(3)).unwrap();
    let runs = state.path().join("runs");
    let empty_stage = runs.join(format!(".stage-1-0-{}", run_id(1)));
    let recorded_stage = runs.join(format!(".stage-1-0-{}", run_id(2)));
    for stage in [&empty_stage, &recorded_stage] {
        fs::create_dir(stage).unwrap();
    }
    populate(&recorded_stage, &["worktree"]);
    fs::write(
        recorded_stage.join("run.json"),
        serde_json::to_vec(&record(2, RunState::Materializing, other_daemon())).unwrap(),
    )
    .unwrap();
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert!(report.abandoned_runs.is_empty());
    assert!(!empty_stage.exists());
    assert!(!recorded_stage.exists());
    assert!(!bare.exists());
    assert_eq!(fs::read_dir(&runs).unwrap().count(), 0);
}

/// The inputs of a queued import, the frozen snapshot included, survive an abandoned run
/// whose group is unknown (owner ruling 2026-11-02).
#[test]
fn sweep_keeps_dirs_in_keep_set() {
    let fixture = fixture();
    let state = state(&fixture);
    let child = orphan_group();
    abandoned_run(&state, 1, &child, 1);
    populate(&state.run_dir(&run_id(1)).unwrap(), &["batch", "snapshot"]);
    let keep = BTreeSet::from([fs::canonicalize(state.run_dir(&run_id(1)).unwrap()).unwrap()]);
    state.sweep(&DaemonIdentity::current(), &keep).unwrap();
    let dir = state.run_dir(&run_id(1)).unwrap();
    assert!(dir.join("out/file").exists());
    assert!(dir.join("batch/file").exists());
    assert!(dir.join("snapshot/file").exists());
    assert!(!dir.join("worktree").exists(), "phase directories still go");
    assert_eq!(
        state.read_run_record(&run_id(1)).unwrap().unwrap().state,
        RunState::Failed
    );
    kill_group(child);

    // Once no request names the directory, the next sweep strips what was kept.
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert!(report.abandoned_runs.is_empty());
    assert!(dir.join("run.json").exists());
    assert!(!dir.join("out").exists() && !dir.join("batch").exists());
    assert!(!dir.join("snapshot").exists());
}

#[test]
fn sweep_removes_corrupt_records_but_keeps_unreadable_ones() {
    let fixture = fixture();
    let state = state(&fixture);
    for n in [1, 2] {
        state.create_run_dir(&run_id(n)).unwrap();
    }
    let corrupt = state.run_dir(&run_id(1)).unwrap();
    fs::write(corrupt.join("run.json"), br#"{"unknown":true}"#).unwrap();
    // A directory where the record belongs fails to read for a non-corrupt reason.
    let unreadable = state.run_dir(&run_id(2)).unwrap();
    fs::create_dir(unreadable.join("run.json")).unwrap();
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert!(!corrupt.exists());
    assert!(unreadable.join("run.json").is_dir());
    assert_eq!(report.unreadable_runs, [run_id(2)]);
    assert!(report.abandoned_runs.is_empty());
}

#[test]
fn sweep_removes_unreferenced_pickup_dirs() {
    let fixture = fixture();
    let state = state(&fixture);
    for n in [1, 2] {
        populate(&state.create_pickup_dir(&run_id(n)).unwrap(), &["out"]);
    }
    let keep = BTreeSet::from([state.pickup_dir(&run_id(2)).unwrap()]);
    let report = state.sweep(&DaemonIdentity::current(), &keep).unwrap();
    assert_eq!(report.removed_pickups, [run_id(1)]);
    assert!(!state.pickup_dir(&run_id(1)).unwrap().exists());
    assert!(
        state
            .pickup_dir(&run_id(2))
            .unwrap()
            .join("out/file")
            .exists()
    );
}

/// Retention never deletes the inputs of a run whose generated import is still pending: an
/// old importing run whose wait was lost, ten newer terminal runs and a restart sweep. Once
/// the request settles, the next sweep reclaims it.
#[test]
fn retention_keeps_a_pending_run_until_its_request_settles() {
    let fixture = fixture();
    let state = state(&fixture);
    state.create_run_dir(&run_id(1)).unwrap();
    let mut importing = record(1, RunState::Importing, other_daemon());
    importing.request_id = Some("request".into());
    state.write_run_record(&importing).unwrap();
    let pending = state.run_dir(&run_id(1)).unwrap();
    populate(&pending, &["out", "batch"]);
    for n in 2..=(RETAINED_RUNS as u32 + 1) {
        state.create_run_dir(&run_id(n)).unwrap();
        let mut failed = record(n, RunState::Failed, DaemonIdentity::current());
        failed.outcome = Some("producer_failed".into());
        state.write_run_record(&failed).unwrap();
    }
    let keep = BTreeSet::from([fs::canonicalize(&pending).unwrap()]);

    // The restart sweep makes the old record terminal but keeps its inputs.
    let report = state.sweep(&DaemonIdentity::current(), &keep).unwrap();
    assert_eq!(report.abandoned_runs, [run_id(1)]);
    assert!(pending.join("out/file").exists() && pending.join("batch/file").exists());
    // So does the retention pass at another run's completion.
    state.prune_runs(&keep).unwrap();
    assert!(pending.join("out/file").exists() && pending.join("batch/file").exists());
    assert_eq!(state.runs().unwrap().len(), RETAINED_RUNS + 1);

    // Settled: no request names the directory, and the oldest record goes with its inputs.
    state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert!(!pending.exists());
    let kept: BTreeSet<String> = state
        .runs()
        .unwrap()
        .into_iter()
        .map(|r| r.run_id)
        .collect();
    let expected: BTreeSet<String> = (2..=(RETAINED_RUNS as u32 + 1)).map(run_id).collect();
    assert_eq!(kept, expected);
}

/// A terminal record means the sweep is done with the directory: the strip comes first, so a
/// strip that fails leaves the record non-terminal. A stripped directory under a non-terminal
/// record, as a crash between the two leaves it, is abandoned by the next sweep.
#[test]
fn sweep_publishes_the_abandoned_record_only_after_the_strip() {
    if unsafe { libc::geteuid() } == 0 {
        // Permission bits do not stop root from removing the locked directory.
        return;
    }
    let fixture = fixture();
    let state = state(&fixture);
    state.create_run_dir(&run_id(1)).unwrap();
    state
        .write_run_record(&record(1, RunState::Importing, other_daemon()))
        .unwrap();
    let dir = state.run_dir(&run_id(1)).unwrap();
    populate(&dir, &["out", "batch"]);
    let locked = dir.join("out").join("locked");
    populate(&locked, &["inner"]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();

    let swept = state.sweep(&DaemonIdentity::current(), &BTreeSet::new());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        swept.is_err(),
        "the strip must fail on the locked directory"
    );
    assert_eq!(
        state.read_run_record(&run_id(1)).unwrap().unwrap().state,
        RunState::Importing,
        "no terminal record before the directory is stripped"
    );

    // The crash shape: stripped contents under a non-terminal record.
    fs::remove_dir_all(dir.join("out")).unwrap();
    fs::remove_dir_all(dir.join("batch")).unwrap();
    let report = state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert_eq!(report.abandoned_runs, [run_id(1)]);
    let after = state.read_run_record(&run_id(1)).unwrap().unwrap();
    assert_eq!(after.state, RunState::Failed);
    assert_eq!(after.outcome.as_deref(), Some("abandoned"));
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["run.json"]);
}

#[test]
fn origin_round_trips_and_a_record_without_it_reads_as_manual() {
    let fixture = fixture();
    let state = state(&fixture);
    state.create_run_dir(&run_id(1)).unwrap();
    let mut auto = record(1, RunState::Done, DaemonIdentity::current());
    auto.origin = RunOrigin::Auto;
    state.write_run_record(&auto).unwrap();
    let path = state.run_dir(&run_id(1)).unwrap().join("run.json");
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["origin"], "auto");
    assert_eq!(state.read_run_record(&run_id(1)).unwrap(), Some(auto));

    // A record written before #660 has no `origin`, and still passes the closed parse.
    let mut old = json;
    old.as_object_mut().unwrap().remove("origin");
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    let read = state.read_run_record(&run_id(1)).unwrap().unwrap();
    assert_eq!(read.origin, RunOrigin::Manual);
}

/// The sweep and run retention scan `runs/` and `pickups/`: an approval is neither.
#[test]
fn approvals_are_untouched_by_the_sweep_and_by_prune_runs() {
    let fixture = fixture();
    let state = state(&fixture);
    state
        .write_approval_bytes("rust-analyzer", b"approved")
        .unwrap();
    for n in 1..=(RETAINED_RUNS as u32 + 3) {
        state.create_run_dir(&run_id(n)).unwrap();
        state
            .write_run_record(&record(n, RunState::Done, DaemonIdentity::current()))
            .unwrap();
    }
    state.create_run_dir(&run_id(100)).unwrap();
    state
        .write_run_record(&record(100, RunState::Running, other_daemon()))
        .unwrap();
    state.prune_runs(&BTreeSet::new()).unwrap();
    state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert_eq!(
        state.read_approval_bytes("rust-analyzer").unwrap(),
        Some(b"approved".to_vec())
    );
}

#[test]
fn approval_bytes_are_private_bounded_and_named_safely() {
    let fixture = fixture();
    let state = state(&fixture);
    assert_eq!(state.read_approval_bytes("rust-analyzer").unwrap(), None);
    assert!(!state.path().join("approvals").exists());
    state.write_approval_bytes("rust-analyzer", b"{}").unwrap();
    let dir = state.path().join("approvals");
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("rust-analyzer.json")), 0o600);
    assert_eq!(state.read_approval_bytes("scip-java").unwrap(), None);

    for name in ["", "../x", "Rust", "a/b", &"a".repeat(65)] {
        assert!(state.approval_path(name).is_err(), "{name:?}");
        assert!(state.write_approval_bytes(name, b"x").is_err(), "{name:?}");
        assert!(state.read_approval_bytes(name).is_err(), "{name:?}");
    }

    fs::write(dir.join("rust-analyzer.json"), vec![b'x'; 64 * 1024]).unwrap();
    assert!(
        state
            .read_approval_bytes("rust-analyzer")
            .unwrap()
            .is_some()
    );
    fs::write(dir.join("rust-analyzer.json"), vec![b'x'; 64 * 1024 + 1]).unwrap();
    assert!(state.read_approval_bytes("rust-analyzer").is_err());

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(state.read_approval_bytes("rust-analyzer").is_err());
    assert!(state.write_approval_bytes("rust-analyzer", b"x").is_err());
}

const RA: &str = "rust-analyzer";

fn key(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// A run directory holding a producer-written `target/` with one file of `bytes` bytes.
fn run_with_target(state: &StateDir, n: u32, bytes: usize) -> PathBuf {
    let dir = state.create_run_dir(&run_id(n)).unwrap();
    let target = dir.join("target");
    fs::create_dir_all(target.join("debug/build")).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(target.join("debug/build/output"), vec![b'x'; bytes]).unwrap();
    fs::write(target.join("run"), run_id(n)).unwrap();
    target
}

fn kept_slots(state: &StateDir) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(state.path().join("build-data"))
        .map(|dir| {
            dir.map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// #1414: a kept target directory is private, named by its key, and the next run of the same
/// key takes it as its own `target/`, with what the earlier run wrote.
#[test]
fn build_data_is_kept_and_taken_by_the_next_run_of_its_key() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    assert_eq!(
        state
            .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
            .unwrap(),
        BuildDataKept::Kept
    );
    assert!(!first.exists());
    assert_eq!(kept_slots(&state), [format!("{RA}-{}", key(1))]);
    let slot = state
        .path()
        .join("build-data")
        .join(format!("{RA}-{}", key(1)));
    assert_eq!(mode(&state.path().join("build-data")), 0o700);
    assert_eq!(mode(&slot), 0o700);

    let second = state.create_run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        state
            .take_build_data(RA, &key(1), &second, &no_build_data_fault)
            .unwrap()
    );
    assert_eq!(fs::read_to_string(second.join("run")).unwrap(), run_id(1));
    assert!(
        kept_slots(&state).is_empty(),
        "the run owns it while it runs"
    );
}

/// A changed key (toolchain, features or pin) never reuses another key's directory: the run
/// is cold and the stale directory is removed.
#[test]
fn a_changed_key_starts_cold_and_drops_the_stale_directory() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    // Another producer's directory is not this producer's to drop.
    let other = run_with_target(&state, 3, 10);
    state
        .keep_build_data("scip-java", &key(1), &other, 1024, &no_build_data_fault)
        .unwrap();

    let second = state.create_run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(2), &second, &no_build_data_fault)
            .unwrap()
    );
    assert!(!second.exists());
    assert_eq!(kept_slots(&state), [format!("scip-java-{}", key(1))]);

    // Keeping under the new key replaces whatever this producer kept before.
    let third = run_with_target(&state, 4, 10);
    state
        .keep_build_data(RA, &key(1), &third, 1024, &no_build_data_fault)
        .unwrap();
    let fourth = run_with_target(&state, 5, 10);
    state
        .keep_build_data(RA, &key(2), &fourth, 1024, &no_build_data_fault)
        .unwrap();
    assert_eq!(
        kept_slots(&state),
        [format!("{RA}-{}", key(2)), format!("scip-java-{}", key(1))]
    );
}

/// Nothing is kept unless a run keeps it, so a run that crashes holding the directory leaves
/// it in its run directory: the sweep removes it there, and the next run is cold.
#[test]
fn a_crashed_run_leaves_no_build_data_and_the_next_run_is_cold() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    // A run of another daemon takes it, writes into it and crashes.
    state.create_run_dir(&run_id(2)).unwrap();
    let mut running = record(2, RunState::Running, other_daemon());
    running.producer = RA.into();
    state.write_run_record(&running).unwrap();
    let taken = state.run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        state
            .take_build_data(RA, &key(1), &taken, &no_build_data_fault)
            .unwrap()
    );
    fs::write(taken.join("half-written"), b"x").unwrap();

    state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert!(
        !taken.exists(),
        "the sweep strips the abandoned run's target"
    );
    let third = state.create_run_dir(&run_id(3)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(1), &third, &no_build_data_fault)
            .unwrap()
    );
}

/// A directory over the bound is not kept; it stays for the run's phase cleanup.
#[test]
fn build_data_over_the_size_bound_is_not_kept() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    let second = run_with_target(&state, 2, 2000);
    assert_eq!(
        state
            .keep_build_data(RA, &key(1), &second, 1024, &no_build_data_fault)
            .unwrap(),
        BuildDataKept::TooLarge
    );
    assert!(second.exists());
    state.end_producer_phase(&run_id(2)).unwrap();
    assert!(!second.exists());
    assert_eq!(
        kept_slots(&state),
        [format!("{RA}-{}", key(1))],
        "an oversized run leaves the earlier directory alone"
    );
    // A symbolic link is not followed into what it names, and is not counted.
    let third = run_with_target(&state, 3, 10);
    std::os::unix::fs::symlink(&fixture.workspace, third.join("link")).unwrap();
    fs::write(fixture.workspace.join("big"), vec![b'x'; 4096]).unwrap();
    assert_eq!(
        state
            .keep_build_data(RA, &key(1), &third, 1024, &no_build_data_fault)
            .unwrap(),
        BuildDataKept::Kept
    );
    // A run that left no target directory keeps nothing.
    let none = state.create_run_dir(&run_id(4)).unwrap().join("target");
    assert_eq!(
        state
            .keep_build_data(RA, &key(1), &none, 1024, &no_build_data_fault)
            .unwrap(),
        BuildDataKept::Absent
    );
}

/// The sweep and run retention scan `runs/` and `pickups/`: kept build data is neither.
#[test]
fn build_data_is_untouched_by_the_sweep_and_by_prune_runs() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    for n in 2..=(RETAINED_RUNS as u32 + 3) {
        state.create_run_dir(&run_id(n)).unwrap();
        state
            .write_run_record(&record(n, RunState::Done, DaemonIdentity::current()))
            .unwrap();
    }
    state.prune_runs(&BTreeSet::new()).unwrap();
    state
        .sweep(&DaemonIdentity::current(), &BTreeSet::new())
        .unwrap();
    assert_eq!(kept_slots(&state), [format!("{RA}-{}", key(1))]);
}

/// Unsafe build-data state is refused, never repaired; a malformed key is refused.
#[test]
fn unsafe_build_data_state_is_refused() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    let dir = state.path().join("build-data");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let second = state.create_run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        state
            .take_build_data(RA, &key(1), &second, &no_build_data_fault)
            .is_err()
    );
    assert_eq!(mode(&dir), 0o755);
    assert_eq!(kept_slots(&state), [format!("{RA}-{}", key(1))]);
    for bad in ["", "AB", &"g".repeat(64), &"a".repeat(63)] {
        assert!(
            state
                .take_build_data(RA, bad, &second, &no_build_data_fault)
                .is_err(),
            "{bad:?}"
        );
    }
    assert!(
        state
            .take_build_data("../x", &key(1), &second, &no_build_data_fault)
            .is_err()
    );
}

/// An unsafe kept directory itself, of this key or another, is refused by the take and by the
/// keep: nothing is used, removed or repaired, and the run stays cold.
#[test]
fn an_unsafe_kept_directory_is_refused_not_removed() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    let slot = state
        .path()
        .join("build-data")
        .join(format!("{RA}-{}", key(1)));
    fs::set_permissions(&slot, fs::Permissions::from_mode(0o755)).unwrap();
    for wanted in [key(1), key(2)] {
        let into = state.create_run_dir(&run_id(2)).unwrap().join("target");
        assert!(
            state
                .take_build_data(RA, &wanted, &into, &no_build_data_fault)
                .is_err()
        );
        assert!(!into.exists());
    }
    let second = run_with_target(&state, 3, 10);
    assert!(
        state
            .keep_build_data(RA, &key(2), &second, 1024, &no_build_data_fault)
            .is_err()
    );
    assert_eq!(mode(&slot), 0o755);
    assert_eq!(fs::read_to_string(slot.join("run")).unwrap(), run_id(1));
    assert_eq!(kept_slots(&state), [format!("{RA}-{}", key(1))]);
}

fn fail(at: BuildDataStep) -> impl Fn(BuildDataStep) -> std::io::Result<()> {
    move |step| {
        if step == at {
            Err(std::io::Error::other("injected"))
        } else {
            Ok(())
        }
    }
}

/// A take whose marker removal cannot be synced does not move the directory: the run gets no
/// `target/` and is cold, and the directory, no longer marked, is never taken afterwards.
#[test]
fn a_failed_take_sync_moves_nothing_and_leaves_nothing_reusable() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    state
        .keep_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap();
    let second = state.create_run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        state
            .take_build_data(RA, &key(1), &second, &fail(BuildDataStep::TakeSync))
            .is_err()
    );
    assert!(
        !second.exists(),
        "the run never gets the uncertain directory"
    );
    let third = state.create_run_dir(&run_id(3)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(1), &third, &no_build_data_fault)
            .unwrap()
    );
    assert!(!third.exists());
    assert!(
        kept_slots(&state).is_empty(),
        "the unmarked directory is discarded"
    );
}

/// A keep whose marker cannot be synced leaves nothing under the kept name.
#[test]
fn a_failed_keep_sync_leaves_nothing_reusable() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    assert!(
        state
            .keep_build_data(RA, &key(1), &first, 1024, &fail(BuildDataStep::KeepSync))
            .is_err()
    );
    assert!(kept_slots(&state).is_empty());
    let second = state.create_run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(1), &second, &no_build_data_fault)
            .unwrap()
    );
}

/// A stage that is not committed (the run was cancelled, or failed between the two) is
/// discarded when dropped; one that a crash abandons stays unmarked and is never taken.
#[test]
fn an_uncommitted_stage_is_never_reusable() {
    let fixture = fixture();
    let state = state(&fixture);
    let first = run_with_target(&state, 1, 10);
    let BuildDataStage::Staged(staged) = state
        .stage_build_data(RA, &key(1), &first, 1024, &no_build_data_fault)
        .unwrap()
    else {
        panic!("staged");
    };
    assert_eq!(kept_slots(&state), [format!("{RA}-{}", key(1))]);
    drop(staged);
    assert!(kept_slots(&state).is_empty());

    let second = run_with_target(&state, 2, 10);
    let BuildDataStage::Staged(staged) = state
        .stage_build_data(RA, &key(1), &second, 1024, &no_build_data_fault)
        .unwrap()
    else {
        panic!("staged");
    };
    std::mem::forget(staged);
    let third = state.create_run_dir(&run_id(3)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(1), &third, &no_build_data_fault)
            .unwrap()
    );
    assert!(kept_slots(&state).is_empty());

    // A marker the producer wrote into its own target does not make it reusable.
    let fourth = run_with_target(&state, 4, 10);
    fs::write(fourth.join(".trellis-kept"), b"").unwrap();
    let BuildDataStage::Staged(staged) = state
        .stage_build_data(RA, &key(1), &fourth, 1024, &no_build_data_fault)
        .unwrap()
    else {
        panic!("staged");
    };
    std::mem::forget(staged);
    let fifth = state.create_run_dir(&run_id(5)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(1), &fifth, &no_build_data_fault)
            .unwrap()
    );
}

/// A marker the producer wrote into its own target is removed, and that removal synced, before
/// anything else of the stage: before the walk syncs the contents and before the rename. The
/// staged directory never holds an inherited marker.
#[test]
fn an_inherited_marker_is_removed_durably_before_the_walk_and_the_rename() {
    let fixture = fixture();
    let state = state(&fixture);
    let target = run_with_target(&state, 1, 10);
    fs::write(target.join(".trellis-kept"), b"").unwrap();
    let slot = state
        .path()
        .join("build-data")
        .join(format!("{RA}-{}", key(1)));
    let steps = std::cell::RefCell::new(Vec::new());
    let observe = |step: BuildDataStep| {
        if step == BuildDataStep::StageSync {
            assert!(
                !target.join(".trellis-kept").exists(),
                "removed before its sync"
            );
            assert!(
                target.exists() && !slot.exists(),
                "synced before the rename"
            );
        }
        steps.borrow_mut().push(step);
        Ok(())
    };
    let BuildDataStage::Staged(mut staged) = state
        .stage_build_data(RA, &key(1), &target, 1024, &observe)
        .unwrap()
    else {
        panic!("staged");
    };
    assert!(
        !slot.join(".trellis-kept").exists(),
        "the stage is unmarked"
    );
    staged.commit(&observe).unwrap();
    assert_eq!(
        *steps.borrow(),
        [BuildDataStep::StageSync, BuildDataStep::KeepSync]
    );
    assert!(
        slot.join(".trellis-kept").exists(),
        "only the owner's commit marks it"
    );
}

/// If the removal of an inherited marker cannot be synced, nothing is staged: the directory
/// stays in the run for phase cleanup, and no kept name exists to take.
#[test]
fn a_failed_stage_sync_stages_nothing() {
    let fixture = fixture();
    let state = state(&fixture);
    let target = run_with_target(&state, 1, 10);
    fs::write(target.join(".trellis-kept"), b"").unwrap();
    assert!(
        state
            .stage_build_data(RA, &key(1), &target, 1024, &fail(BuildDataStep::StageSync))
            .is_err()
    );
    assert!(target.exists());
    assert!(!target.join(".trellis-kept").exists());
    assert!(kept_slots(&state).is_empty());
    state.end_producer_phase(&run_id(1)).unwrap();
    let next = state.create_run_dir(&run_id(2)).unwrap().join("target");
    assert!(
        !state
            .take_build_data(RA, &key(1), &next, &no_build_data_fault)
            .unwrap()
    );
}

/// Resident server directories (#1420): private at every level, listed with their record, and
/// names that are not a producer slug and a server ID are refused or skipped.
#[test]
fn resident_dirs_are_private_listed_and_removed() {
    let fixture = fixture();
    let state = state(&fixture);
    assert!(state.resident_dirs().unwrap().is_empty());
    let id = run_id(7);
    let dir = state.create_resident_dir("trellis-stub", &id).unwrap();
    assert_eq!(dir, state.path().join("resident/trellis-stub").join(&id));
    for level in [
        state.path().join("resident"),
        state.path().join("resident/trellis-stub"),
        dir.clone(),
    ] {
        assert_eq!(mode(&level), 0o700, "{}", level.display());
    }
    state
        .write_resident_record("trellis-stub", &id, b"{\"a\":1}")
        .unwrap();
    assert_eq!(mode(&dir.join("server.json")), 0o600);
    let bare = run_id(8);
    state.create_resident_dir("trellis-stub", &bare).unwrap();
    fs::create_dir_all(state.path().join("resident/trellis-stub/not-an-id")).unwrap();
    let unreadable = run_id(9);
    let unreadable_dir = state
        .create_resident_dir("trellis-stub", &unreadable)
        .unwrap();
    fs::create_dir(unreadable_dir.join("server.json")).unwrap();
    let oversized = run_id(10);
    let oversized_dir = state
        .create_resident_dir("trellis-stub", &oversized)
        .unwrap();
    fs::write(
        oversized_dir.join("server.json"),
        vec![b' '; MAX_APPROVAL_BYTES as usize + 1],
    )
    .unwrap();
    assert_eq!(
        state.resident_dirs().unwrap(),
        vec![
            (
                "trellis-stub".to_owned(),
                id.clone(),
                ResidentRecord::Present(b"{\"a\":1}".to_vec())
            ),
            (
                "trellis-stub".to_owned(),
                bare.clone(),
                ResidentRecord::Absent
            ),
            (
                "trellis-stub".to_owned(),
                unreadable.clone(),
                ResidentRecord::Unreadable
            ),
            (
                "trellis-stub".to_owned(),
                oversized.clone(),
                ResidentRecord::Unreadable
            ),
        ]
    );
    assert!(state.create_resident_dir("../x", &id).is_err());
    assert!(state.create_resident_dir("trellis-stub", "x").is_err());

    state.remove_resident_dir("trellis-stub", &id).unwrap();
    assert!(!dir.exists());
    assert!(
        !fixture.workspace.join("resident").exists(),
        "never in the workspace"
    );
}

/// The detached location a resident owner keeps (#1420) opens the same private directory as
/// the identity-bound constructors, without holding the identity.
#[test]
fn state_location_opens_the_same_directory_without_the_identity() {
    let fixture = fixture();
    let location = StateLocation::new(&fixture.roots, &fixture.identity);
    assert!(location.existing().unwrap().is_none());
    let opened = location.open().unwrap();
    assert_eq!(opened.path(), state(&fixture).path());
    assert_eq!(mode(opened.path()), 0o700);
    assert_eq!(location.existing().unwrap().unwrap().path(), opened.path());
}

use std::os::unix::fs::{DirBuilderExt, symlink};

/// Lay out `<external>/trellis-stub/<id>/` with a sentinel and no `server.json`, which a
/// sweep that followed the link would take for a removable leftover. Returns the sentinel.
fn external_resident(external: &Path, id: &str) -> PathBuf {
    let server = external.join("trellis-stub").join(id);
    fs::create_dir_all(&server).unwrap();
    let sentinel = server.join("sentinel");
    fs::write(&sentinel, "external").unwrap();
    sentinel
}

fn assert_unsafe(result: anyhow::Result<impl std::fmt::Debug>) {
    let error = result.expect_err("unsafe producer state must be refused");
    assert!(
        error.to_string().contains("unsafe producer state"),
        "{error:#}"
    );
}

/// A symlinked `resident/` or `resident/<producer>/` level is refused by listing, record
/// writes, creation and removal, and nothing behind it is read or removed (T02, #1420).
#[test]
fn symlinked_resident_levels_are_refused_and_external_state_untouched() {
    for level in ["resident", "producer"] {
        let fixture = fixture();
        let state = state(&fixture);
        let external = tempfile::tempdir().unwrap();
        let id = run_id(3);
        let sentinel = external_resident(external.path(), &id);
        match level {
            "resident" => symlink(external.path(), state.path().join("resident")),
            _ => {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(state.path().join("resident"))
                    .unwrap();
                symlink(
                    external.path().join("trellis-stub"),
                    state.path().join("resident/trellis-stub"),
                )
            }
        }
        .unwrap();

        assert_unsafe(state.resident_dirs());
        assert_unsafe(state.write_resident_record("trellis-stub", &id, b"{}"));
        assert_unsafe(state.remove_resident_dir("trellis-stub", &id));
        assert_unsafe(state.create_resident_dir("trellis-stub", &run_id(4)));
        assert_eq!(
            fs::read_to_string(&sentinel).unwrap(),
            "external",
            "{level}"
        );
        assert!(!sentinel.with_file_name("server.json").exists(), "{level}");
        assert_eq!(
            fs::read_dir(external.path().join("trellis-stub"))
                .unwrap()
                .count(),
            1,
            "{level}: nothing created behind the link"
        );
    }
}

/// A server directory that is itself a symlink is refused too.
#[test]
fn a_symlinked_resident_server_directory_is_refused() {
    let fixture = fixture();
    let state = state(&fixture);
    let external = tempfile::tempdir().unwrap();
    let id = run_id(5);
    let sentinel = external_resident(external.path(), &id);
    state
        .create_resident_dir("trellis-stub", &run_id(6))
        .unwrap();
    symlink(
        external.path().join("trellis-stub").join(&id),
        state.path().join("resident/trellis-stub").join(&id),
    )
    .unwrap();
    assert_unsafe(state.resident_dirs());
    assert_unsafe(state.write_resident_record("trellis-stub", &id, b"{}"));
    assert_unsafe(state.remove_resident_dir("trellis-stub", &id));
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "external");
}

/// #1511: a TypeScript run under a quarter of the checkout's JavaScript and TypeScript sources
/// warns, naming the config it used; at a quarter or above, or with no sources, it does not.
#[test]
fn coverage_warns_under_a_quarter_of_the_sources() {
    use crate::producer_records::Coverage;
    let low = Coverage::of(3, 1766, "tsconfig.json, with no project references");
    assert_eq!((low.documents, low.sources), (3, 1766));
    let warning = low.warning.unwrap();
    assert!(warning.starts_with("low coverage: "), "{warning}");
    assert!(
        warning.contains("cover 3 of the checkout's 1766"),
        "{warning}"
    );
    assert!(
        warning.contains("tsconfig.json, with no project references"),
        "{warning}"
    );
    assert!(Coverage::of(24, 100, "c").warning.is_some());
    assert!(Coverage::of(25, 100, "c").warning.is_none());
    assert!(Coverage::of(100, 100, "c").warning.is_none());
    assert!(Coverage::of(0, 0, "c").warning.is_none());
}

/// #1511: `run.json` keeps the coverage, and a record written before it reads none.
#[test]
fn run_record_coverage_round_trips_and_defaults_to_none() {
    let mut imported = record(1, RunState::Done, other_daemon());
    imported.coverage = Some(crate::producer_records::Coverage::of(1, 6, "c"));
    let json = serde_json::to_value(&imported).unwrap();
    assert_eq!(json["coverage"]["documents"], 1);
    assert_eq!(
        serde_json::from_value::<RunRecord>(json.clone()).unwrap(),
        imported
    );
    let mut old = json;
    old.as_object_mut().unwrap().remove("coverage");
    assert_eq!(
        serde_json::from_value::<RunRecord>(old).unwrap().coverage,
        None
    );
}

/// #1511: doctor reports the warning of each producer's newest imported run, and a newer run
/// that did not import does not hide it.
#[test]
fn doctor_reports_the_newest_imported_runs_coverage_warning() {
    use super::detect::{Declared, Environment};
    use super::doctor;
    let declared = Declared::new(&Environment {
        path: "/nonexistent-trellis-doctor".into(),
        home: "/nonexistent-home".into(),
        ..Environment::default()
    })
    .unwrap();
    let mut report = doctor::report(Ok(None), Ok(&declared), &|_| None);
    let mut warned = record(1, RunState::Done, other_daemon());
    warned.outcome = Some("imported".into());
    warned.coverage = Some(crate::producer_records::Coverage::of(1, 6, "tsconfig.json"));
    let mut failed = record(2, RunState::Failed, other_daemon());
    failed.outcome = Some("producer_failed".into());
    // Newest first, as `StateDir::runs` returns them.
    doctor::add_coverage(&mut report, &[failed, warned.clone()]);
    let entry = |report: &doctor::Report, name: &str| {
        report
            .producers
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
            .clone()
    };
    let warning = warned.coverage.unwrap().warning.unwrap();
    assert_eq!(
        entry(&report, "scip-typescript")
            .coverage_warning
            .as_deref(),
        Some(warning.as_str())
    );
    assert_eq!(entry(&report, "rust-analyzer").coverage_warning, None);
    let text = doctor::render_producer(&entry(&report, "scip-typescript"));
    assert!(text.contains(&format!("  warning: {warning}")), "{text}");
    // A newer imported run that covers enough clears it.
    let mut covered = record(3, RunState::Done, other_daemon());
    covered.outcome = Some("imported".into());
    covered.coverage = Some(crate::producer_records::Coverage::of(6, 6, "tsconfig.json"));
    doctor::add_coverage(&mut report, &[covered]);
    assert_eq!(entry(&report, "scip-typescript").coverage_warning, None);
}
