//! Process control of `spawn_resident` (#1420): a resident server's pipes, its exit at end of
//! input, its sampled resident set and the whole-group stop, against the test stub.
#![cfg(feature = "test-support")]
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    process::{ChildStdin, ChildStdout},
    time::{Duration, Instant},
};
use trellis::process_info;
use trellis::producer::GroupStatus;
use trellis::producer::exec::{Limits, Priority, ProducerSpec, ResidentProcess, spawn_resident};

use crate::support::{stub_path, write_mode};

/// A hang backstop only (owner ruling: test bounds are not speed gates).
const BACKSTOP: Duration = Duration::from_secs(60);

fn start(dir: &tempfile::TempDir) -> ResidentProcess {
    let mode = write_mode(dir.path(), "mode.json", &json!({"resident": true}));
    fs::create_dir_all(dir.path().join("worktree")).unwrap();
    fs::create_dir_all(dir.path().join("logs")).unwrap();
    let spec = ProducerSpec {
        argv: vec![stub_path().into(), "--mode-file".into(), mode.into()],
        cwd: dir.path().join("worktree"),
        env: BTreeMap::new(),
        artifact: dir.path().join("out"),
        log_dir: Some(dir.path().join("logs")),
        priority: Priority::Low,
    };
    let limits = Limits {
        grace: Duration::from_millis(200),
        ..Limits::default()
    };
    spawn_resident(&spec, &limits).unwrap()
}

fn call(stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, line: &str) -> String {
    writeln!(stdin, "{line}").unwrap();
    stdin.flush().unwrap();
    let mut reply = String::new();
    stdout.read_line(&mut reply).unwrap();
    reply.trim().to_owned()
}

fn wait_exit(process: &mut ResidentProcess) {
    let deadline = Instant::now() + BACKSTOP;
    while !process.exited() {
        assert!(Instant::now() < deadline, "the server did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_resident_server_answers_on_its_pipes_and_exits_at_end_of_input() {
    let dir = tempfile::tempdir().unwrap();
    let mut process = start(&dir);
    let (mut stdin, stdout) = process.take_io().unwrap();
    assert!(process.take_io().is_none(), "the pipes are handed out once");
    let mut stdout = BufReader::new(stdout);
    assert_eq!(call(&mut stdin, &mut stdout, "ping"), "pong");
    assert!(!process.exited());

    // A daemon that goes away closes the server's stdin; a resident row exits then.
    drop(stdin);
    wait_exit(&mut process);
    let pgid = process.identity().pgid;
    let stopped = process.stop();
    assert_eq!(stopped.exit.code, Some(0));
    assert_eq!(stopped.group_status, GroupStatus::Empty);
    assert!(!process_info::group_exists(pgid));
}

#[test]
fn a_resident_server_is_sampled_and_stopped_as_a_group() {
    let dir = tempfile::tempdir().unwrap();
    let mut process = start(&dir);
    let pgid = process.identity().pgid;
    assert_eq!(process.identity().pgid, pgid);
    let (mut stdin, stdout) = process.take_io().unwrap();
    let mut stdout = BufReader::new(stdout);
    let before = process.resident_bytes();
    assert_eq!(call(&mut stdin, &mut stdout, "alloc 64"), "ok");
    let after = process.resident_bytes();
    assert!(
        after >= before + 32 * 1024 * 1024,
        "resident set {before} -> {after}"
    );

    // The owner keeps the pipes while it stops a live server: the stop still ends the group.
    let stopped = process.stop();
    assert_eq!(stopped.group_status, GroupStatus::Empty);
    assert!(!process_info::group_exists(pgid));
    drop((stdin, stdout));
}
