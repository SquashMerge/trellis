//! The resident scip-java driver's protocol (#1547), driven directly with test-support stand-ins
//! for Gradle and scip-java (`src/bin/stub/fake_java.rs`): no JDK, no network. The stand-in
//! aggregator adds a cross-document "overridden-by" line, as scip-java's adds inverse
//! relationships, so a delta must re-emit a document whose own source did not change.
#![cfg(feature = "test-support")]

use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use trellis::producer::java_driver::{DRIVER_SHA256, SUBCOMMAND};

const STUB: &str = env!("CARGO_BIN_EXE_trellis-producer-stub");

/// A zip archive (stored entries) after `prefix`, offsets relative to the archive's start.
fn zip(prefix: &[u8], entries: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut archive, mut central) = (Vec::new(), Vec::new());
    for (name, data) in entries {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let offset = archive.len() as u32;
        for (out, central_entry) in [(&mut archive, false), (&mut central, true)] {
            out.extend_from_slice(
                &if central_entry {
                    0x0201_4b50_u32
                } else {
                    0x0403_4b50
                }
                .to_le_bytes(),
            );
            if central_entry {
                out.extend_from_slice(&20_u16.to_le_bytes());
            }
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            if central_entry {
                // Comment length, disk, internal and external attributes.
                out.extend_from_slice(&[0; 10]);
                out.extend_from_slice(&offset.to_le_bytes());
            }
            out.extend_from_slice(name.as_bytes());
            if !central_entry {
                out.extend_from_slice(data);
            }
        }
    }
    let cd_offset = archive.len() as u32;
    archive.extend_from_slice(&central);
    archive.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    archive.extend_from_slice(&[0; 4]);
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(central.len() as u32).to_le_bytes());
    archive.extend_from_slice(&cd_offset.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());
    let mut out = prefix.to_vec();
    out.extend_from_slice(&archive);
    out
}

fn executable(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The documents of a SCIP index, as `(path, text)` in index order.
fn documents(bytes: &[u8]) -> Vec<(String, String)> {
    fn read_varint(bytes: &[u8], at: &mut usize) -> u64 {
        let (mut value, mut shift) = (0, 0);
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return value;
            }
            shift += 7;
        }
    }
    fn fields(bytes: &[u8]) -> Vec<(u64, &[u8])> {
        let (mut at, mut out) = (0, Vec::new());
        while at < bytes.len() {
            let key = read_varint(bytes, &mut at);
            assert_eq!(
                key & 7,
                2,
                "the stand-in writes only length-delimited fields"
            );
            let len = read_varint(bytes, &mut at) as usize;
            out.push((key >> 3, &bytes[at..at + len]));
            at += len;
        }
        out
    }
    fields(bytes)
        .into_iter()
        .filter(|(number, _)| *number == 2)
        .map(|(_, document)| {
            let fields = fields(document);
            let text = |n| {
                fields
                    .iter()
                    .find(|(number, _)| *number == n)
                    .map(|(_, bytes)| String::from_utf8(bytes.to_vec()).unwrap())
                    .unwrap_or_default()
            };
            (text(1), text(5))
        })
        .collect()
}

struct Driver {
    checkout: PathBuf,
    server: PathBuf,
    gradle_log: PathBuf,
    child: Child,
    input: ChildStdin,
    replies: mpsc::Receiver<String>,
    /// Dropped after `input`, so the driver has seen end of input and stopped its daemons.
    _temp: Scratch,
}

/// The driver's scratch directory, removed only once the driver has exited: at end of input it
/// stops its daemons, and one it has not enrolled yet is found in the registry this directory
/// holds. Removed first, a test's daemon could outlive it.
struct Scratch {
    dir: tempfile::TempDir,
    driver: i32,
}

impl Scratch {
    fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
        while std::time::Instant::now() < deadline {
            let mut status = 0;
            // SAFETY: the driver is this test's child; once a test has reaped it, waitpid
            // fails with ECHILD.
            if unsafe { libc::waitpid(self.driver, &raw mut status, libc::WNOHANG) } != 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Driver {
    fn start(exclude: &[&str]) -> (Self, Value) {
        Self::start_with(exclude, &[])
    }

    /// The driver with `env` added; its stderr goes to `<temp>/driver.stderr`.
    fn start_with(exclude: &[&str], env: &[(&str, &str)]) -> (Self, Value) {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("checkout");
        let server = temp.path().join("server");
        for dir in [
            checkout.join("src"),
            checkout.join(".fake"),
            server.join("out"),
            server.join("tmp"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(checkout.join("src/A.java"), "class A {}\n").unwrap();
        fs::write(checkout.join("src/B.java"), "class B {}\n").unwrap();
        fs::write(checkout.join("src/Shape.java"), "interface Shape {}\n").unwrap();
        let gradlew = checkout.join("gradlew");
        executable(
            &gradlew,
            format!("#!/bin/sh\nexec '{STUB}' --fake-gradle \"$@\"\n").as_bytes(),
        );
        let launcher = temp.path().join("scip-java");
        executable(
            &launcher,
            &zip(
                format!("#!/bin/sh\nexec '{STUB}' --fake-scip-java \"$@\"\n").as_bytes(),
                &[
                    ("gradle-plugin.jar", b"gradle plugin"),
                    ("scip-plugin.jar", b"javac plugin"),
                ],
            ),
        );
        let gradle_log = temp.path().join("gradle.jsonl");
        let mut command = Command::new(env!("CARGO_BIN_EXE_trellis"));
        command
            .arg(SUBCOMMAND)
            .args(["--driver-sha256", DRIVER_SHA256, "--launcher"])
            .arg(&launcher)
            .arg("--build")
            .arg(&gradlew)
            .arg("--server")
            .arg(&server)
            .args(["--memory-bytes", &(1_u64 << 40).to_string()])
            .current_dir(&checkout)
            .env("TRELLIS_FAKE_GRADLE_LOG", &gradle_log)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(temp.path().join("driver.stderr")).unwrap());
        command.envs(env.iter().copied());
        for task in exclude {
            command.args(["--exclude-task", task]);
        }
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output: ChildStdout = child.stdout.take().unwrap();
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let Ok(line) = line else { return };
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        let driver_pid = child.id() as i32;
        let mut driver = Self {
            _temp: Scratch {
                dir: temp,
                driver: driver_pid,
            },
            checkout,
            server,
            gradle_log,
            child,
            input,
            replies,
        };
        let ready = driver.reply(trellis::testing::HANG_BACKSTOP);
        (driver, ready)
    }

    fn reply(&mut self, within: Duration) -> Value {
        let line = self.replies.recv_timeout(within).expect("a reply in time");
        serde_json::from_str(&line).unwrap()
    }

    fn send(&mut self, value: &Value) {
        writeln!(self.input, "{value}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(&mut self, id: &str, revision: &str, op: Value, step: [&[&str]; 3]) -> Value {
        let mut request = json!({
            "v": 1, "id": id, "revision": revision, "projectRoot": "file:///checkout",
            "output": format!("out/{id}.scip"),
            "changed": step[0], "added": step[1], "deleted": step[2], "others": [],
        });
        for (key, value) in op.as_object().unwrap() {
            request[key] = value.clone();
        }
        self.send(&request);
        self.reply(trellis::testing::HANG_BACKSTOP)
    }

    fn full(&mut self, id: &str, revision: &str) -> Value {
        self.request(id, revision, json!({"op": "full"}), [&[], &[], &[]])
    }

    fn delta(&mut self, id: &str, revision: &str, from: &str, step: [&[&str]; 3]) -> Value {
        self.request(
            id,
            revision,
            json!({"op": "delta", "from": from, "base": "r1"}),
            step,
        )
    }

    fn output(&self, id: &str) -> Vec<(String, String)> {
        documents(&fs::read(self.server.join(format!("out/{id}.scip"))).unwrap())
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.checkout.join(path), text).unwrap();
    }

    fn marker(&self, name: &str, on: bool) {
        let path = self.checkout.join(".fake").join(name);
        if on {
            fs::write(path, "").unwrap();
        } else {
            let _ = fs::remove_file(path);
        }
    }

    fn builds(&self) -> Vec<Vec<String>> {
        fs::read_to_string(&self.gradle_log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .map(|value| serde_json::from_value(value["argv"].clone()).unwrap())
            .collect()
    }
}

fn paths(value: &Value) -> BTreeSet<String> {
    serde_json::from_value(value.clone()).unwrap()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn a_full_then_deltas_that_cover_cross_document_changes() {
    let (mut driver, ready) = Driver::start(&["bootBuildInfo"]);
    assert_eq!(
        ready,
        json!({"v": 1, "type": "ready", "driverSha256": DRIVER_SHA256, "scipJava": "0.0.0-SNAPSHOT"})
    );

    let full = driver.full("f1", "r1");
    assert_eq!(full["type"], "done", "{full}");
    assert_eq!(full["mode"], "full");
    assert_eq!(full["reason"], Value::Null);
    let documents = driver.output("f1");
    assert_eq!(
        documents
            .iter()
            .map(|(p, _)| p.as_str())
            .collect::<Vec<_>>(),
        ["src/A.java", "src/B.java", "src/Shape.java"]
    );
    // A full is a clean build that writes dependencies.txt again, with the exclusions, on the
    // server's own daemon registry, without the build cache or the configuration cache.
    let build = &driver.builds()[0];
    for expected in [
        "--daemon",
        "--no-build-cache",
        "--no-configuration-cache",
        "--info",
        "clean",
        "scipPrintDependencies",
        "scipCompileAll",
    ] {
        assert!(
            build.iter().any(|arg| arg == expected),
            "{expected}: {build:?}"
        );
    }
    let exclude = build.iter().position(|arg| arg == "-x").unwrap();
    assert_eq!(build[exclude + 1], "bootBuildInfo");
    assert!(
        build
            .iter()
            .any(|arg| arg.starts_with("-Dorg.gradle.daemon.registry.base=")
                && arg.ends_with("server/gradle/daemon")),
        "{build:?}"
    );

    // A's edit makes it override Shape: Shape's aggregated document changes too, though its
    // own source did not, so the delta re-emits it.
    driver.write(
        "src/A.java",
        "class A implements Shape {}\noverrides src/Shape.java\n",
    );
    let delta = driver.delta("d2", "r2", "r1", [&["src/A.java"], &[], &[]]);
    assert_eq!(delta["mode"], "delta", "{delta}");
    assert_eq!(delta["scipJava"], "0.0.0-SNAPSHOT");
    assert_eq!(
        paths(&delta["reemitted"]),
        set(&["src/A.java", "src/Shape.java"])
    );
    assert_eq!(
        paths(&delta["emitted"]),
        set(&["src/A.java", "src/Shape.java"])
    );
    let documents = driver.output("d2");
    assert_eq!(documents.len(), 2);
    assert!(
        documents[1].1.contains("overridden-by src/A.java"),
        "{documents:?}"
    );
    // A delta build never cleans and never rewrites dependencies.txt.
    let build = driver.builds().pop().unwrap();
    assert!(
        !build
            .iter()
            .any(|arg| arg == "clean" || arg == "scipPrintDependencies")
    );

    // Another revision than the driver's: it asks for a full emission.
    let mismatch = driver.delta("d3", "r3", "r9", [&[], &[], &[]]);
    assert_eq!(mismatch["type"], "stateMismatch");

    // The revert: Shape's output is the base's again, so only A, touched since the base, is
    // re-emitted (inheriting Shape from the base is exact again).
    driver.write("src/A.java", "class A {}\n");
    let delta = driver.delta("d3", "r3", "r2", [&["src/A.java"], &[], &[]]);
    assert_eq!(paths(&delta["reemitted"]), set(&["src/A.java"]), "{delta}");

    // A deleted source's shard is removed: its document is neither emitted nor re-emitted.
    fs::remove_file(driver.checkout.join("src/B.java")).unwrap();
    driver.write("src/C.java", "class C {}\n");
    let delta = driver.delta("d4", "r4", "r3", [&[], &["src/C.java"], &["src/B.java"]]);
    assert_eq!(
        paths(&delta["reemitted"]),
        set(&["src/A.java", "src/C.java"]),
        "{delta}"
    );
    assert!(
        !driver
            .server
            .join("targetroot/META-INF/scip/src/B.java.scip")
            .exists()
    );

    // Gradle's full recompilation is reported as a full emission naming the task, and that
    // emission is the driver's new base.
    driver.marker("full-recompile", true);
    let escalated = driver.delta("d5", "r5", "r4", [&[], &[], &[]]);
    assert_eq!(escalated["mode"], "full", "{escalated}");
    assert_eq!(escalated["reason"], "full recompile of :compileJava");
    assert_eq!(driver.output("d5").len(), 3);
    driver.marker("full-recompile", false);

    // Another base than the driver's last full: escalated.
    let unknown = driver.request(
        "d6",
        "r6",
        json!({"op": "delta", "from": "r5", "base": "r1"}),
        [&[], &[], &[]],
    );
    assert_eq!(unknown["reason"], "unknown base", "{unknown}");

    // The builds ran on one daemon, which Gradle detached from the driver's group.
    let pid_file = driver.server.join("gradle/daemon/fake-daemon.pid");
    let daemon: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(trellis::producer::process_info::start_time(daemon).is_some());
    // End of input: the driver stops its Gradle daemon and exits 0.
    let Driver {
        mut child, input, ..
    } = driver;
    drop(input);
    assert!(child.wait().unwrap().success());
    trellis::testing::wait_until("the daemon stopped", || {
        trellis::producer::process_info::start_time(daemon).is_none()
    });
}

#[test]
fn a_stopped_server_stops_its_daemon() {
    let (mut driver, _) = Driver::start(&[]);
    assert_eq!(driver.full("f1", "r1")["mode"], "full");
    let pid_file = driver.server.join("gradle/daemon/fake-daemon.pid");
    let daemon: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The owner's stop: SIGTERM to the server's group, which does not hold the daemon.
    // SAFETY: the driver is this test's child, not yet reaped.
    unsafe {
        libc::kill(driver.child.id() as i32, libc::SIGTERM);
    }
    let status = driver.child.wait().unwrap();
    assert!(!status.success());
    trellis::testing::wait_until("the daemon stopped", || {
        trellis::producer::process_info::start_time(daemon).is_none()
    });
}

/// The daemon a build starts is the driver's while that build still runs: a stop during the
/// first build, held at the point the daemon exists, stops it (Prime2 review of #1548).
#[test]
fn a_daemon_is_owned_while_its_first_build_runs() {
    let (mut driver, _) = Driver::start(&[]);
    driver.marker("hang", true);
    driver.send(&json!({
        "v": 1, "id": "f1", "revision": "r1", "projectRoot": "file:///checkout",
        "output": "out/f1.scip", "op": "full", "changed": [], "added": [], "deleted": [],
        "others": [],
    }));
    // The hook: the stand-in client has started its daemon and holds the build.
    let pid_file = driver.server.join("gradle/daemon/fake-daemon.pid");
    let mut daemon = 0_i32;
    trellis::testing::wait_until("the build's daemon started", || {
        daemon = fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0);
        daemon > 0
    });
    // SAFETY: the driver is this test's child, not yet reaped.
    unsafe {
        libc::kill(driver.child.id() as i32, libc::SIGTERM);
    }
    assert!(!driver.child.wait().unwrap().success());
    trellis::testing::wait_until("the daemon stopped", || {
        trellis::producer::process_info::start_time(daemon).is_none()
    });
}

#[test]
fn the_daemons_and_the_group_are_held_to_the_memory_bound() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_trellis"))
        .arg(SUBCOMMAND)
        .args([
            "--driver-sha256",
            DRIVER_SHA256,
            "--launcher",
            "/nonexistent",
        ])
        .args(["--build", "/nonexistent", "--server"])
        .arg(temp.path())
        .args(["--memory-bytes", "1"])
        .current_dir(temp.path())
        .stdin(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("limit_exceeded: producer memory"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_failed_build_keeps_the_driver_without_an_emission() {
    let (mut driver, _) = Driver::start(&[]);
    assert_eq!(driver.full("f1", "r1")["mode"], "full");
    driver.marker("fail", true);
    driver.write("src/A.java", "class A { broken\n");
    let failed = driver.delta("d2", "r2", "r1", [&["src/A.java"], &[], &[]]);
    assert_eq!(failed["type"], "buildFailed", "{failed}");
    assert_eq!(failed["reason"], "build failed");
    assert!(
        failed["tail"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line == "Compilation failed; see the compiler error output."),
        "{failed}"
    );
    // The driver holds no emission now: a delta from any revision asks for a full one.
    driver.marker("fail", false);
    let mismatch = driver.delta("d3", "r3", "r2", [&[], &[], &[]]);
    assert_eq!(mismatch["type"], "stateMismatch", "{mismatch}");
    // Another build holding the checkout's Gradle locks is `build_tool_busy`.
    driver.marker("busy", true);
    let busy = driver.full("f4", "r4");
    assert_eq!(busy["reason"], "build_tool_busy", "{busy}");
    driver.marker("busy", false);
    assert_eq!(driver.full("f5", "r5")["mode"], "full");
}

#[test]
fn a_cancel_interrupts_the_build_and_is_answered_in_time() {
    let (mut driver, _) = Driver::start(&[]);
    driver.marker("hang", true);
    driver.send(&json!({
        "v": 1, "id": "f1", "revision": "r1", "projectRoot": "file:///checkout",
        "output": "out/f1.scip", "op": "full", "changed": [], "added": [], "deleted": [],
        "others": [],
    }));
    // A stale cancel of another request changes nothing.
    driver.send(&json!({"v": 1, "op": "cancel", "id": "other"}));
    driver.send(&json!({"v": 1, "op": "cancel", "id": "f1"}));
    // The driver interrupts the build at once; Trellis's own 2 s grace (#1419 A2) is not a test
    // bound, so the wait is the hang backstop.
    let cancelled = driver.reply(trellis::testing::HANG_BACKSTOP);
    assert_eq!(
        cancelled,
        json!({"v": 1, "id": "f1", "type": "cancelled", "revision": null})
    );
    // The driver serves the next request.
    driver.marker("hang", false);
    assert_eq!(driver.full("f2", "r2")["mode"], "full");
}

#[test]
fn a_driver_of_another_hash_never_gets_ready() {
    let output = Command::new(env!("CARGO_BIN_EXE_trellis"))
        .arg(SUBCOMMAND)
        .args([
            "--driver-sha256",
            &"0".repeat(64),
            "--launcher",
            "/nonexistent",
            "--build",
            "/nonexistent",
            "--server",
            "/nonexistent",
            "--memory-bytes",
            "1099511627776",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("driver hash mismatch"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_excluded_task_must_be_a_task_name() {
    let output = Command::new(env!("CARGO_BIN_EXE_trellis"))
        .arg(SUBCOMMAND)
        .args([
            "--driver-sha256",
            DRIVER_SHA256,
            "--launcher",
            "/nonexistent",
            "--build",
            "/nonexistent",
            "--server",
            "/nonexistent",
            "--memory-bytes",
            "1099511627776",
            "--exclude-task=--offline",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid excluded task"));
}

/// A stop right after the driver reaped its build never signals that PID again: the child slot is
/// cleared in the same critical section as the reap (Prime2 re-review of #1548).
#[test]
fn a_stop_after_a_reap_signals_no_child() {
    let hook = tempfile::tempdir().unwrap();
    let reaped = hook.path().join("reaped");
    let reaped_text = reaped.to_str().unwrap().to_owned();
    let (mut driver, _) =
        Driver::start_with(&[], &[("TRELLIS_TEST_JAVA_DRIVER_REAPED", &reaped_text)]);
    driver.send(&json!({
        "v": 1, "id": "f1", "revision": "r1", "projectRoot": "file:///checkout",
        "output": "out/f1.scip", "op": "full", "changed": [], "added": [], "deleted": [],
        "others": [],
    }));
    trellis::testing::wait_until("the build was reaped", || reaped.exists());
    // SAFETY: the driver is this test's child, not yet reaped.
    unsafe {
        libc::kill(driver.child.id() as i32, libc::SIGTERM);
    }
    assert!(!driver.child.wait().unwrap().success());
    let stderr = fs::read_to_string(driver._temp.path().join("driver.stderr")).unwrap();
    assert!(
        !stderr.contains("stopping the build in flight"),
        "a reaped child was signalled: {stderr}"
    );
}

/// An aggregate over the artifact bound is the typed limit, not a driver error, and the refused
/// aggregate is not kept: retries on the same server leave nothing in `tmp/` (Prime2, #1548).
#[test]
fn an_aggregate_over_the_artifact_bound_is_the_typed_limit() {
    let (mut driver, _) = Driver::start_with(
        &[],
        &[("TRELLIS_TEST_PRODUCER_LIMITS", r#"{"artifactBytes": 16}"#)],
    );
    for id in ["f1", "f2"] {
        let reply = driver.full(id, "r1");
        assert_eq!(
            reply,
            json!({"v": 1, "id": id, "type": "limitExceeded", "limit": "producer artifact bytes"})
        );
        assert!(!driver.server.join(format!("out/{id}.scip")).exists());
        let scratch: Vec<_> = fs::read_dir(driver.server.join("tmp"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert!(scratch.is_empty(), "{id}: {scratch:?}");
    }
}

/// A stop that has begun keeps a pending build from starting: the build is held just before its
/// spawn, the stop is held once it owns the child slot, and the build is released into it. The
/// driver exits without having run Gradle (Prime2, #1548).
#[test]
fn a_stop_keeps_a_pending_build_from_starting() {
    let hold = tempfile::tempdir().unwrap();
    let at = |point: &str| hold.path().join(point);
    let dir = hold.path().to_str().unwrap().to_owned();
    let (mut driver, _) = Driver::start_with(&[], &[("TRELLIS_TEST_JAVA_DRIVER_HOLD", &dir)]);
    driver.send(&json!({
        "v": 1, "id": "f1", "revision": "r1", "projectRoot": "file:///checkout",
        "output": "out/f1.scip", "op": "full", "changed": [], "added": [], "deleted": [],
        "others": [],
    }));
    trellis::testing::wait_until("the build is about to spawn", || at("spawn").exists());
    // SAFETY: the driver is this test's child, not yet reaped.
    unsafe {
        libc::kill(driver.child.id() as i32, libc::SIGTERM);
    }
    trellis::testing::wait_until("the stop holds the child slot", || at("stopping").exists());
    fs::write(at("spawn.go"), "").unwrap();
    trellis::testing::wait_until("the build reached its spawn", || at("spawning").exists());
    fs::write(at("stopping.go"), "").unwrap();
    assert!(!driver.child.wait().unwrap().success());
    assert!(driver.builds().is_empty(), "{:?}", driver.builds());
}

/// A descendant that keeps the build's output open after the build exits does not hold the
/// request, and the use's readers are gone before the next use writes the same log.
#[test]
fn a_lingering_descendant_does_not_outlive_its_use() {
    let (mut driver, _) = Driver::start(&[]);
    driver.marker("linger", true);
    assert_eq!(driver.full("f1", "r1")["mode"], "full");
    let lingering: i32 = fs::read_to_string(driver.checkout.join(".fake/linger.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    driver.marker("linger", false);
    driver.write("src/A.java", "class A { int x; }\n");
    let delta = driver.delta("d2", "r2", "r1", [&["src/A.java"], &[], &[]]);
    assert_eq!(delta["mode"], "delta", "{delta}");
    // The second use's log holds its own build's output only.
    let log = fs::read_to_string(driver.server.join("gradle/build.log")).unwrap();
    assert_eq!(log.matches("BUILD SUCCESSFUL").count(), 1, "{log}");
    // SAFETY: the stand-in's own sleeping descendant, named by its PID file.
    unsafe {
        libc::kill(lingering, libc::SIGKILL);
    }
}
