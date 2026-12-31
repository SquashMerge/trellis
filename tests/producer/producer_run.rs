//! `trellis producer run` end to end with the test stub as the producer: an explicit,
//! plan-hash-bound run generates in its private directory from the controlled worktree and
//! publishes through the generated import; its bounds, cancel, crash diagnostics, basis check,
//! retirement and cleanup are observable from the CLI, `run.json` and the run directory.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Output, Stdio},
};
use tempfile::TempDir;

use crate::support;
use support::{
    Checkout, cache_dir, start_checkout, state_dir, stub_env, workspace_tree_digest, write_mode,
};

use crate::semantic_batch_support;
use semantic_batch_support::{BatchFixture, edit_scip, uniform_workspace};

pub(crate) const STUB: &str = "trellis-synthetic-scip";

fn workspace(root: &Path) {
    uniform_workspace(root, &["javascript"], 3);
}

pub(crate) struct World {
    pub(crate) checkout: Checkout,
    pub(crate) stub_dir: TempDir,
    pub(crate) marker: PathBuf,
    /// The environment the daemon was started with, so a restarted one is armed the same way.
    pub(crate) env: Vec<(String, String)>,
}

impl World {
    pub(crate) fn new() -> Self {
        Self::with(&[])
    }

    /// `hooks` maps hook environment variables to socket file names inside the stub
    /// directory. The stub's mode starts empty and is set per test with `mode`. The daemon
    /// shortens the termination grace so a stopped group is gone quickly.
    pub(crate) fn with(hooks: &[(&str, &str)]) -> Self {
        Self::with_env(hooks, &[])
    }

    /// Like `with`, and `extra` is also set in the daemon's own environment, the process that
    /// launches the producer.
    pub(crate) fn with_env(hooks: &[(&str, &str)], extra: &[(&str, &str)]) -> Self {
        Self::build(hooks, extra, workspace)
    }

    /// Like `with_env`, for a checkout that is a Git checkout from the start (the MCP server
    /// serves only those), so no `.git` appears under a running daemon.
    pub(crate) fn with_git(hooks: &[(&str, &str)], extra: &[(&str, &str)]) -> Self {
        Self::build(hooks, extra, |root| {
            workspace(root);
            fs::create_dir_all(root.join(".git")).unwrap();
        })
    }

    /// Like `with_env`, for a checkout that `setup` writes.
    pub(crate) fn with_setup(
        hooks: &[(&str, &str)],
        extra: &[(&str, &str)],
        setup: impl FnOnce(&Path),
    ) -> Self {
        Self::build(hooks, extra, setup)
    }

    fn build(hooks: &[(&str, &str)], extra: &[(&str, &str)], setup: impl FnOnce(&Path)) -> Self {
        let stub_dir = tempfile::Builder::new()
            .prefix("producer-stub-")
            .tempdir_in("/tmp")
            .unwrap();
        let marker = stub_dir.path().join("stub.marker");
        let mut env = stub_env(stub_dir.path(), &json!({"marker": marker}));
        env.push((
            "TRELLIS_TEST_PRODUCER_LIMITS".to_owned(),
            json!({"graceMs": 100}).to_string(),
        ));
        for (variable, name) in hooks {
            env.push((
                (*variable).to_owned(),
                stub_dir.path().join(name).display().to_string(),
            ));
        }
        env.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        let checkout = start_checkout(setup, &env);
        Self {
            checkout,
            stub_dir,
            marker,
            env,
        }
    }

    pub(crate) fn index_db(&self) -> PathBuf {
        use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
        let roots = TopologyRoots::isolated_for_tests(
            cache_dir(&self.checkout.home),
            support::data_dir(&self.checkout.home),
        );
        let identity =
            WorkspaceIdentity::discover(Some(&self.checkout.root), &self.checkout.root).unwrap();
        roots.index_db(&identity)
    }

    /// A valid synthetic artifact over the javascript documents, bound to the run worktree.
    pub(crate) fn artifact(&self, edit: impl FnOnce(&mut scip::types::Index)) -> PathBuf {
        let mut fixture =
            BatchFixture::from_published(&self.index_db(), &self.checkout.root).synthetic();
        let docs = fixture.paths("javascript");
        fixture.artifact("javascript", docs.clone());
        let bytes = edit_scip(&fixture.scip_bytes("javascript", &docs), |index| {
            index.metadata.as_mut().unwrap().project_root = String::new();
            edit(index);
        });
        let path = self.stub_dir.path().join("index.scip");
        fs::write(&path, bytes).unwrap();
        path
    }

    /// An artifact the shallow batch scan accepts but admission refuses: its tool version is
    /// not the pin's.
    pub(crate) fn unpinned_artifact(&self) -> PathBuf {
        self.artifact(|index| {
            index
                .metadata
                .as_mut()
                .unwrap()
                .tool_info
                .as_mut()
                .unwrap()
                .version = "0.0.0-not-the-pin".into();
        })
    }

    /// The stub's behavior: it records its argv, then does `extra`.
    pub(crate) fn mode(&self, extra: Value) {
        let mut mode = json!({"marker": self.marker});
        mode.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        write_mode(self.stub_dir.path(), "mode.json", &mode);
    }

    /// Set one more key of the stub's current mode.
    pub(crate) fn extend_mode(&self, key: &str, value: Value) {
        let path = self.stub_dir.path().join("mode.json");
        let mut mode: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        mode[key] = value;
        write_mode(self.stub_dir.path(), "mode.json", &mode);
    }

    /// A stub that emits a valid artifact and exits.
    pub(crate) fn emitting(&self) {
        self.emitting_variant(0);
    }

    /// Like `emitting`, with bytes that differ per `variant`: the same artifact cannot be
    /// imported twice.
    pub(crate) fn emitting_variant(&self, variant: u32) {
        let artifact = self.artifact(|index| {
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
        self.mode(json!({"emit": artifact}));
    }

    pub(crate) fn hook(&self, name: &str) -> PathBuf {
        self.stub_dir.path().join(name)
    }

    pub(crate) fn producer(&self, verb: &str, extra: &[&str]) -> Output {
        self.command(verb, extra).output().unwrap()
    }

    pub(crate) fn command(&self, verb: &str, extra: &[&str]) -> std::process::Command {
        let mut command = self.checkout.cli();
        command
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .args(["producer", verb, "--workspace"])
            .arg(&self.checkout.root)
            .args(extra);
        command
    }

    pub(crate) fn plan(&self, extra: &[&str]) -> Value {
        let mut args = vec!["--producer", STUB];
        args.extend_from_slice(extra);
        let output = self.producer("plan", &args);
        crate::child::cli_json_with(
            &output,
            "producer plan",
            Some(&self.checkout.daemon_stderr()),
        )
    }

    /// The `producer run` arguments for the plan of `extra`.
    pub(crate) fn run_args(&self, extra: &[&str]) -> Vec<String> {
        let plan = self.plan(extra);
        let mut args = vec!["--producer".to_owned(), STUB.to_owned()];
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        args.extend([
            "--plan-sha256".to_owned(),
            plan["planSha256"].as_str().unwrap().to_owned(),
        ]);
        args
    }

    pub(crate) fn spawn_run(&self, extra: &[&str]) -> Child {
        let args = self.run_args(extra);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.command("run", &args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    pub(crate) fn run(&self, extra: &[&str]) -> Output {
        self.spawn_run(extra).wait_with_output().unwrap()
    }

    pub(crate) fn status(&self) -> Value {
        let output = self.producer("status", &[]);
        crate::child::cli_json_with(
            &output,
            "producer status",
            Some(&self.checkout.daemon_stderr()),
        )
    }

    pub(crate) fn stub_entry(&self) -> Value {
        self.status()["producers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == STUB)
            .unwrap()
            .clone()
    }

    pub(crate) fn runs_dir(&self) -> PathBuf {
        state_dir(&self.checkout).join("runs")
    }

    pub(crate) fn run_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = fs::read_dir(self.runs_dir())
            .map(|dir| {
                dir.map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }

    pub(crate) fn record(&self, run_id: &str) -> Value {
        serde_json::from_slice(&fs::read(self.runs_dir().join(run_id).join("run.json")).unwrap())
            .unwrap()
    }

    /// Wait for a hook socket to be announced, hold the run there, and release it later.
    pub(crate) fn wait_hook(&self, name: &str) {
        let ready = self.hook(name).with_extension("ready");
        trellis::testing::wait_until("hook announced", || ready.exists());
    }

    pub(crate) fn release_hook(&self, name: &str) {
        UnixStream::connect(self.hook(name)).unwrap();
    }

    pub(crate) fn active_run(&self) -> Value {
        let mut active = Value::Null;
        trellis::testing::wait_until("active run", || {
            active = self.status()["activeRun"].clone();
            !active.is_null()
        });
        active
    }
}

pub(crate) fn reply(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON on stdout; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

pub(crate) fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub(crate) fn marker_lines(world: &World) -> usize {
    fs::read_to_string(&world.marker).map_or(0, |text| text.lines().count())
}

fn only_record_remains(dir: &Path) -> bool {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names == ["run.json"]
}

#[test]
fn explicit_run_imports_stub_artifact() {
    let world = World::new();
    world.emitting();
    // Planning and status execute nothing.
    let args = world.run_args(&[]);
    world.status();
    assert_eq!(marker_lines(&world), 0);
    assert!(world.run_ids().is_empty());

    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = world.producer("run", &args);
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["state"], "done");
    assert_eq!(reply["outcome"], "imported");
    assert_eq!(reply["errorCode"], Value::Null);
    assert_eq!(reply["producer"], STUB);
    assert_eq!(reply["import"]["requestId"].as_str().unwrap().len(), 36);
    assert!(reply["import"]["publishedRevision"].is_object());
    assert!(reply["import"]["report"].is_object());
    assert_eq!(reply["diagnostics"]["exit"]["code"], 0);
    // An ordinary exit is proven empty on every platform, so no snapshot preflight runs.
    assert_eq!(reply["diagnostics"]["groupStatus"], "empty");
    assert_eq!(reply["origin"], "manual");

    assert_eq!(marker_lines(&world), 1, "the stub ran exactly once");
    assert_eq!(world.run_ids(), [reply["runId"].as_str().unwrap()]);
    let record = world.record(reply["runId"].as_str().unwrap());
    assert_eq!(record["state"], "done");
    assert_eq!(record["outcome"], "imported");
    assert_eq!(record["requestId"], reply["import"]["requestId"]);
    assert_eq!(record["origin"], "manual");
    assert_eq!(world.stub_entry()["lastRun"]["origin"], "manual");
    // A run that imported has a null failure summary everywhere (#967).
    let last = world.stub_entry()["lastRun"].clone();
    for (place, value) in [("reply", &reply), ("record", &record), ("lastRun", &last)] {
        assert_eq!(value.get("failure"), Some(&Value::Null), "{place}: {value}");
    }
}

#[test]
fn run_refuses_mismatched_plan_hash() {
    let world = World::new();
    world.emitting();
    let output = world.producer(
        "run",
        &["--producer", STUB, "--plan-sha256", &"0".repeat(64)],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("plan_changed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(marker_lines(&world), 0, "a refused run starts nothing");
    assert!(world.run_ids().is_empty());

    // A plan inspected under other bounds is not the plan of this run.
    let inspected = world.plan(&["--timeout-secs", "60"]);
    let output = world.producer(
        "run",
        &[
            "--producer",
            STUB,
            "--plan-sha256",
            inspected["planSha256"].as_str().unwrap(),
        ],
    );
    assert!(
        stderr(&output).contains("plan_changed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(marker_lines(&world), 0);
}

#[test]
fn run_times_out_and_reports() {
    let world = World::new();
    let pids = world.hook("tree.pids");
    world.mode(json!({"tree": pids, "sleep": true}));
    let output = world.run(&["--timeout-secs", "1"]);
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed");
    assert_eq!(reply["outcome"], "timed_out");
    assert_eq!(reply["errorCode"], "timed_out");
    assert!(stderr(&output).contains("timed_out"), "{}", stderr(&output));
    assert!(reply["diagnostics"]["durationMs"].as_u64().unwrap() >= 1000);
    assert_ne!(reply["diagnostics"]["groupStatus"], "survived");
    let record = world.record(reply["runId"].as_str().unwrap());
    assert_eq!(record["outcome"], "timed_out");
    assert_ne!(record["diagnostics"]["groupStatus"], "survived");
    assert_descendants_gone(&pids);
}

fn assert_descendants_gone(pids: &Path) {
    let text = fs::read_to_string(pids).unwrap();
    assert_eq!(text.lines().count(), 3);
    for pid in text.lines() {
        let pid: i32 = pid.parse().unwrap();
        trellis::testing::wait_until("descendant gone", || {
            !trellis::testing::process_running(pid)
        });
    }
}

#[test]
fn cancel_command_terminates_tree() {
    let world = World::with(&[("TRELLIS_TEST_PRODUCER_SPAWNED_SOCKET", "spawned.sock")]);
    let pids = world.hook("tree.pids");
    world.mode(json!({"tree": pids, "sleep": true}));
    let child = world.spawn_run(&[]);
    world.wait_hook("spawned.sock");
    let active = world.active_run();
    assert_eq!(active["producer"], STUB);
    assert_eq!(active["state"], "running");
    assert!(active["process"]["pgid"].is_i64());
    // The monitor is held at the hook while the stub runs: wait for its whole tree.
    trellis::testing::wait_until("descendants started", || {
        fs::read_to_string(&pids).is_ok_and(|text| text.lines().count() == 3)
    });
    let run_id = active["runId"].as_str().unwrap().to_owned();
    let output = world.producer("cancel", &["--run", &run_id]);
    assert!(output.status.success(), "{}", stderr(&output));
    world.release_hook("spawned.sock");

    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["runId"], run_id);
    assert_eq!(reply["state"], "cancelled");
    assert_eq!(reply["outcome"], "cancelled");
    assert_descendants_gone(&pids);
    assert!(world.status()["activeRun"].is_null());
    assert_eq!(world.record(&run_id)["state"], "cancelled");

    let unknown = world.producer("cancel", &["--run", &"1".repeat(32)]);
    assert!(
        stderr(&unknown).contains("not_found"),
        "{}",
        stderr(&unknown)
    );
    let finished = world.producer("cancel", &["--run", &run_id]);
    assert!(
        stderr(&finished).contains("not_cancellable"),
        "{}",
        stderr(&finished)
    );
}

#[test]
fn cancel_after_enqueue_is_not_cancellable() {
    let world = World::with(&[("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET", "enqueued.sock")]);
    world.emitting();
    let child = world.spawn_run(&[]);
    world.wait_hook("enqueued.sock");
    let active = world.active_run();
    assert_eq!(active["state"], "importing");
    let request_id = active["requestId"].as_str().unwrap().to_owned();
    let output = world.producer("cancel", &["--run", active["runId"].as_str().unwrap()]);
    assert!(!output.status.success());
    let message = stderr(&output);
    assert!(message.contains("not_cancellable"), "{message}");
    assert!(message.contains(&request_id), "{message}");
    world.release_hook("enqueued.sock");

    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "imported");
    assert_eq!(reply["import"]["requestId"], request_id);
}

#[test]
fn crash_diagnostics_in_run_record() {
    let world = World::new();
    world.mode(json!({"stderr": 3, "abort": true}));
    let output = world.run(&[]);
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed");
    assert_eq!(reply["outcome"], "producer_failed");
    let run_id = reply["runId"].as_str().unwrap();
    for diagnostics in [&reply["diagnostics"], &world.record(run_id)["diagnostics"]] {
        assert_eq!(diagnostics["exit"]["signalName"], "SIGABRT");
        assert_eq!(diagnostics["exit"]["code"], Value::Null);
        assert!(
            diagnostics["stderrTail"]
                .as_str()
                .unwrap()
                .contains("stub stderr line 2")
        );
        assert_eq!(diagnostics["memoryEnforcement"], "sampled");
    }

    world.mode(json!({"stderr": 1, "exit": 3}));
    let reply = reply_of(&world.run(&[]));
    assert_eq!(reply["outcome"], "producer_failed");
    assert_eq!(reply["diagnostics"]["exit"]["code"], 3);

    world.mode(json!({}));
    let reply = reply_of(&world.run(&[]));
    assert_eq!(reply["outcome"], "producer_output_missing");
}

/// V8's last GC line in a heap-limit abort (#957).
const V8_LAST_GC: &str = "[4242:0x7f8]   143012 ms: Mark-Compact 4055.8 (4130.1) -> 4046.6 (4131.6) MB, 1520.3 / 0.0 ms  (average mu = 0.112) allocation failure; scavenge might not succeed";
/// V8's fatal line in a heap-limit abort (#957).
const V8_FATAL: &str =
    "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory";

/// V8's fatal heap-limit abort as a Node producer printed it (#957): the last GCs, the fatal line,
/// then a native stack longer than the kept lines (#975).
fn v8_oom() -> String {
    let mut text = format!(
        "\n<--- Last few GCs --->\n\n[4242:0x7f8]   141490 ms: Scavenge 4050.1 (4126.3) -> 4049.2 (4130.1) MB, 8.1 / 0.0 ms  (average mu = 0.115) allocation failure;\n{V8_LAST_GC}\n\n<--- JS stacktrace --->\n\n{V8_FATAL}\n----- Native stack trace -----\n\n"
    );
    for frame in 1..=14 {
        text.push_str(&format!(
            "{frame:2}: 0x{:x} v8::internal::Execution::Call(v8::internal::Isolate*) [/usr/local/bin/node]\n",
            0x1049_75dd0_u64 + frame
        ));
    }
    text
}

/// A producer that aborts with V8's heap-limit stderr is `node_heap_exhausted`, and the reply,
/// the record, `lastRun` and the CLI's stderr say why (#967, owner ruling 2026-11-12). Its
/// stderr lines are the last GC line and the fatal line, never the native stack (#975).
#[test]
fn v8_heap_abort_is_reported_as_node_heap_exhausted() {
    let world = World::new();
    world.mode(json!({"stderrText": v8_oom(), "abort": true}));
    let output = world.run(&[]);
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["outcome"], "producer_failed");
    assert_eq!(reply["errorCode"], "producer_failed: node_heap_exhausted");
    let run_id = reply["runId"].as_str().unwrap();
    let record = world.record(run_id);
    assert_eq!(record["errorCode"], "producer_failed: node_heap_exhausted");
    let last = world.stub_entry()["lastRun"].clone();
    for failure in [&reply["failure"], &record["failure"], &last["failure"]] {
        assert_eq!(failure["reason"], "node_heap_exhausted", "{failure}");
        assert_eq!(failure["exit"], "signal SIGABRT");
        assert_eq!(
            failure["peakRssBytes"],
            reply["diagnostics"]["peakRssBytes"]
        );
        assert_eq!(failure["stderrLines"], json!([V8_LAST_GC, V8_FATAL]));
    }
    let status = world.producer("status", &["--run", run_id]);
    let status = crate::child::cli_json_with(&status, "producer status --run", None);
    assert_eq!(status["run"]["failure"], reply["failure"]);
    let text = stderr(&output);
    let summary: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("producer run failed:"))
        .collect();
    assert_eq!(summary.len(), 1, "{text}");
    assert!(
        summary[0].starts_with(
            "producer run failed: producer_failed: node_heap_exhausted (signal SIGABRT, peak RSS "
        ),
        "{}",
        summary[0]
    );
    assert!(summary[0].ends_with("raise --memory-mib"), "{}", summary[0]);
}

/// Any other failure has a summary with a null reason: the last ten non-empty stderr lines,
/// each at most 512 bytes (#967).
#[test]
fn other_failures_have_a_summary_without_a_reason() {
    let world = World::new();
    let long = "é".repeat(400);
    let mut text = String::from("JavaScript heap out of memory\n");
    for line in 0..11 {
        text.push_str(&format!("plain line {line}\n\n"));
    }
    text.push_str(&long);
    text.push('\n');
    world.mode(json!({"stderrText": text, "exit": 3}));
    let output = world.run(&[]);
    let reply = reply(&output);
    // The V8 text without an abort is not a heap exhaustion.
    assert_eq!(reply["errorCode"], "producer_failed");
    let failure = &reply["failure"];
    assert_eq!(failure["reason"], Value::Null);
    assert_eq!(failure["exit"], "code 3");
    let lines: Vec<&str> = failure["stderrLines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[0], "plain line 2");
    assert_eq!(lines[8], "plain line 10");
    assert_eq!(lines[9], "é".repeat(256));
    assert_eq!(failure["stdoutLines"], json!([]), "{failure}");
    assert_eq!(
        world.record(reply["runId"].as_str().unwrap())["failure"],
        *failure
    );
    let text = stderr(&output);
    let summary: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("producer run failed:"))
        .collect();
    assert_eq!(summary.len(), 1, "{text}");
    assert!(summary[0].starts_with("producer run failed: producer_failed (code 3, peak RSS "));
    assert!(!summary[0].contains("--memory-mib"));
}

/// A build tool that prints its failure on stdout, with nothing on stderr, as Maven prints a
/// failed compiler's error (#1755): `stdoutLines` holds the last ten non-empty stdout lines,
/// each at most 512 bytes, beside the empty `stderrLines`, in the reply, the record, `lastRun`
/// and `status --run`.
#[test]
fn a_stdout_only_failure_has_its_stdout_lines() {
    let world = World::new();
    let long = "é".repeat(400);
    let mut text = String::new();
    for line in 0..11 {
        text.push_str(&format!("[INFO] line {line}\n\n"));
    }
    text.push_str("[ERROR] custom-javac.sh: line 38: LAUNCHER_ARGS[@]: unbound variable\n");
    text.push_str(&long);
    text.push('\n');
    world.mode(json!({"stdoutText": text, "exit": 1}));
    let output = world.run(&[]);
    let reply = reply(&output);
    assert_eq!(reply["errorCode"], "producer_failed");
    let failure = &reply["failure"];
    assert_eq!(failure["stderrLines"], json!([]), "{failure}");
    let lines: Vec<&str> = failure["stdoutLines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 10, "{failure}");
    assert_eq!(lines[0], "[INFO] line 3");
    assert_eq!(
        lines[8],
        "[ERROR] custom-javac.sh: line 38: LAUNCHER_ARGS[@]: unbound variable"
    );
    assert_eq!(lines[9], "é".repeat(256));
    let run_id = reply["runId"].as_str().unwrap();
    assert_eq!(world.record(run_id)["failure"], *failure);
    assert_eq!(world.stub_entry()["lastRun"]["failure"], *failure);
    let status = world.producer("status", &["--run", run_id]);
    let status = crate::child::cli_json_with(&status, "producer status --run", None);
    assert_eq!(status["run"]["failure"], *failure);
}

fn reply_of(output: &Output) -> Value {
    reply(output)
}

#[test]
fn basis_change_during_run_rejects_result() {
    // The edit under the run reaches the daemon through real OS watcher delivery.
    let world = World::with_env(
        &[("TRELLIS_TEST_PRODUCER_EXITED_SOCKET", "exited.sock")],
        &[(trellis::testing::NATIVE_WATCHER_ENV, "on")],
    );
    world.emitting();
    let before = world.status()["head"]["sourceRevision"].clone();
    let child = world.spawn_run(&[]);
    world.wait_hook("exited.sock");
    fs::write(
        world.checkout.root.join("javascript/u00000.js"),
        "function changed() { g(); }\n",
    )
    .unwrap();
    trellis::testing::wait_until("head moved", || {
        world.status()["head"]["sourceRevision"] != before
    });
    world.release_hook("exited.sock");

    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed");
    assert_eq!(reply["outcome"], "stale_basis");
    assert!(
        reply["errorCode"]
            .as_str()
            .unwrap()
            .starts_with("stale_basis"),
        "{reply}"
    );
    assert_eq!(reply["import"], Value::Null, "nothing was submitted");
    assert!(stderr(&output).contains("stale_basis"));
    // The rejected run publishes nothing: no revision carries its batch.
    assert_eq!(world.stub_entry()["mode"], "importedOnly");
}

#[test]
fn env_canaries_absent_in_daemon_launched_producer() {
    let canaries = [
        "NODE_OPTIONS",
        "JAVA_TOOL_OPTIONS",
        "RUSTC_WRAPPER",
        "PYTHONPATH",
        "AWS_SECRET_ACCESS_KEY",
        "GITHUB_TOKEN",
        "SSH_AUTH_SOCK",
        "TRELLIS_TEST_PRODUCER_STUB",
    ];
    // The daemon launches the producer, so its own environment carries the canaries.
    let daemon_canaries: Vec<(&str, &str)> = canaries
        .iter()
        .filter(|name| **name != "TRELLIS_TEST_PRODUCER_STUB")
        .map(|name| (*name, "canary"))
        .collect();
    let world = World::with_env(&[], &daemon_canaries);
    let dump = world.hook("env.json");
    let artifact = world.artifact(|_| {});
    world.mode(json!({"emit": artifact, "envdump": dump}));
    let args = world.run_args(&[]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut command = world.command("run", &args);
    for name in canaries {
        command.env(name, "canary");
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let dumped: Value = serde_json::from_slice(&fs::read(&dump).unwrap()).unwrap();
    let env = dumped["env"].as_object().unwrap();
    for name in canaries {
        assert!(!env.contains_key(name), "{name} reached the producer");
    }
    assert!(env.keys().all(|key| !key.starts_with("TRELLIS_")));
    // The run's own directory is its HOME, and the worktree its cwd.
    let run_dir = fs::canonicalize(world.runs_dir()).unwrap();
    let cwd = dumped["cwd"].as_str().unwrap();
    assert!(
        cwd.starts_with(run_dir.to_str().unwrap()) && cwd.ends_with("/worktree"),
        "{cwd}"
    );
    assert!(env["HOME"].as_str().unwrap().ends_with("/home"));
}

#[test]
fn workspace_unmodified_by_run() {
    let world = World::new();
    world.emitting();
    let before = workspace_tree_digest(&world.checkout.root);
    let output = world.run(&[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(workspace_tree_digest(&world.checkout.root), before);
    // The producer saw the retained bytes in its own worktree, not the workspace.
    let mode = json!({"envdump": world.hook("cwd.json")});
    world.mode(mode);
    let _ = world.run(&[]);
    let dumped: Value = serde_json::from_slice(&fs::read(world.hook("cwd.json")).unwrap()).unwrap();
    assert!(
        !dumped["cwd"]
            .as_str()
            .unwrap()
            .starts_with(world.checkout.root.to_str().unwrap())
    );
    assert_eq!(workspace_tree_digest(&world.checkout.root), before);
}

#[test]
fn retirement_cancels_active_run() {
    // The root replacement reaches the daemon through real OS watcher delivery.
    let world = World::with_env(
        &[("TRELLIS_TEST_PRODUCER_SPAWNED_SOCKET", "spawned.sock")],
        &[(trellis::testing::NATIVE_WATCHER_ENV, "on")],
    );
    let pids = world.hook("tree.pids");
    world.mode(json!({"tree": pids, "sleep": true}));
    let child = world.spawn_run(&[]);
    world.wait_hook("spawned.sock");
    trellis::testing::wait_until("descendants started", || {
        fs::read_to_string(&pids).is_ok_and(|text| text.lines().count() == 3)
    });
    // The captured root is replaced under the active run.
    let root = world.checkout.root.clone();
    fs::rename(&root, world.checkout.temp.path().join("old-checkout")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.js"), "function g(){}\n").unwrap();
    let nudge = world
        .checkout
        .cli()
        .args(["status", "--workspace"])
        .arg(&root)
        .output()
        .unwrap();
    let _ = nudge;
    world.release_hook("spawned.sock");

    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed", "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "root_changed");
    assert!(
        reply["errorCode"]
            .as_str()
            .unwrap()
            .starts_with("root_changed")
    );
    assert_descendants_gone(&pids);
}

#[test]
fn run_dir_cleaned_and_record_retained() {
    let world = World::new();
    world.emitting();
    let first = reply_of(&world.run(&[]));
    world.emitting_variant(1);
    let second = reply_of(&world.run(&["--trust", "trusted"]));
    assert_eq!(world.run_ids().len(), 2);
    let first_id = first["runId"].as_str().unwrap();
    let second_id = second["runId"].as_str().unwrap();
    assert!(only_record_remains(&world.runs_dir().join(first_id)));
    assert_eq!(
        entries(&world.runs_dir().join(second_id)),
        ["batch", "out", "run.json"]
    );
    for id in [first_id, second_id] {
        assert_eq!(world.record(id)["outcome"], "imported");
    }

    // A failed producer is cleaned by phase too, and its record is kept.
    world.mode(json!({"exit": 1}));
    let failed = reply_of(&world.run(&[]));
    let id = failed["runId"].as_str().unwrap();
    assert!(only_record_remains(&world.runs_dir().join(id)));
    assert_eq!(world.run_ids().len(), 3);
    assert_eq!(
        entries(&world.runs_dir().join(second_id)),
        ["batch", "out", "run.json"]
    );
}

#[test]
fn status_reports_restricted_and_trusted_modes() {
    let world = World::new();
    world.emitting();
    let entry = world.stub_entry();
    assert_eq!(entry["mode"], "importedOnly");
    assert_eq!(entry["lastRun"], Value::Null);
    assert!(world.status()["activeRun"].is_null());

    let restricted = reply_of(&world.run(&[]));
    let entry = world.stub_entry();
    assert_eq!(entry["mode"], "restricted");
    assert_eq!(entry["lastRun"]["runId"], restricted["runId"]);
    assert_eq!(entry["lastRun"]["outcome"], "imported");

    world.emitting_variant(1);
    let trusted = reply_of(&world.run(&["--trust", "trusted"]));
    let entry = world.stub_entry();
    assert_eq!(entry["mode"], "trusted");
    assert_eq!(entry["lastRun"]["runId"], trusted["runId"]);
    assert_eq!(entry["lastRun"]["trustProfile"], "trusted");
    let other = world.status()["producers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "scip-java")
        .unwrap()
        .clone();
    assert_eq!(other["mode"], "importedOnly");
    assert_eq!(other["lastRun"], Value::Null);

    // One run by ID.
    let id = restricted["runId"].as_str().unwrap();
    let output = world.producer("status", &["--run", id]);
    assert!(output.status.success(), "{}", stderr(&output));
    let one = reply_of(&output);
    assert_eq!(one["run"]["runId"], id);
    assert_eq!(one["run"]["trustProfile"], "restricted");
    let missing = world.producer("status", &["--run", &"2".repeat(32)]);
    assert!(
        stderr(&missing).contains("not_found"),
        "{}",
        stderr(&missing)
    );
}

#[test]
fn run_reply_carries_typed_import_error() {
    let world = World::with_env(&[], &[("TRELLIS_TEST_PRODUCER_GROUP_EMPTY", "1")]);
    let artifact = world.unpinned_artifact();
    world.mode(json!({"emit": artifact}));
    let output = world.run(&[]);
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed");
    assert_eq!(reply["outcome"], "import_failed");
    assert_eq!(reply["diagnostics"]["groupStatus"], "empty");
    let code = reply["errorCode"].as_str().unwrap();
    assert!(code.starts_with("invalid_artifact"), "{code}");
    assert!(stderr(&output).contains(code), "{}", stderr(&output));
    assert_eq!(reply["import"]["publishedRevision"], Value::Null);
    let run_id = reply["runId"].as_str().unwrap();
    assert_eq!(world.record(run_id)["errorCode"], code);
    assert_eq!(world.stub_entry()["lastRun"]["errorCode"], code);
    assert!(only_record_remains(&world.runs_dir().join(run_id)));
}

/// A producer that succeeded, with output over an import limit (#1747): the error says so, and
/// what still works. The `producer run failed:` line keeps its form.
#[test]
fn an_output_over_an_import_limit_says_what_that_means() {
    let limits = r#"{"relationships_per_artifact":0}"#;
    let world = World::with_env(&[], &[("TRELLIS_TEST_SEMANTIC_LIMITS", limits)]);
    let artifact = world.artifact(|index| {
        let symbol = &mut index.documents[0].symbols[0];
        let relationship = scip::types::Relationship {
            symbol: symbol.symbol.clone(),
            is_implementation: true,
            ..Default::default()
        };
        symbol.relationships.push(relationship);
    });
    world.mode(json!({"emit": artifact}));
    let output = world.run(&[]);
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["errorCode"], "limit_exceeded: relationships");
    assert_eq!(reply["failure"]["exit"], "code 0");
    let text = stderr(&output);
    let line = text
        .lines()
        .find(|line| line.starts_with("producer run failed:"))
        .unwrap();
    assert!(line.ends_with(" MiB)"), "{line}");
    let note = format!(
        "limit_exceeded: relationships: producer run failed. {STUB} finished, but its output is \
         over one of Trellis's limits: relationships. This run stored no type checker evidence."
    );
    assert!(text.contains(&note), "{text}");

    // A producer that failed itself gets no such note.
    world.mode(json!({"exit": 3}));
    assert!(!stderr(&world.run(&[])).contains("over one of Trellis's limits"));
}

/// With the group not proven empty, the same artifact is refused by the snapshot preflight's
/// full admission before anything is queued, with the code the import would report (#624).
#[test]
fn unknown_group_refuses_a_snapshot_that_fails_full_admission_before_enqueue() {
    let world = World::with_env(&[], &[("TRELLIS_TEST_PRODUCER_GROUP_UNKNOWN", "1")]);
    let artifact = world.unpinned_artifact();
    world.mode(json!({"emit": artifact}));
    let before = index_revision(&world);
    let output = world.run(&[]);
    assert!(!output.status.success());
    let reply = reply(&output);
    assert_eq!(reply["state"], "failed");
    assert_eq!(reply["outcome"], "producer_output_invalid", "{reply}");
    let code = reply["errorCode"].as_str().unwrap();
    assert!(code.starts_with("invalid_artifact"), "{code}");
    assert_eq!(reply["import"], Value::Null, "nothing was queued");
    assert_eq!(reply["diagnostics"]["groupStatus"], "unknown");
    let run_id = reply["runId"].as_str().unwrap();
    let record = world.record(run_id);
    assert_eq!(record["requestId"], Value::Null);
    assert_eq!(record["groupStatus"], "unknown");
    assert_eq!(world.stub_entry()["lastRun"]["groupStatus"], "unknown");
    assert!(only_record_remains(&world.runs_dir().join(run_id)));
    assert_eq!(index_revision(&world), before);
    assert!(
        stage_residue(&world).is_empty(),
        "the failed preflight's stage is gone"
    );
}

/// A full decode alone is not enough: a document the artifact names but that is not in the
/// retained inventory is refused, so every requested document has a validated disposition.
#[test]
fn unknown_group_refuses_a_snapshot_with_an_unlisted_document() {
    let world = World::with_env(&[], &[("TRELLIS_TEST_PRODUCER_GROUP_UNKNOWN", "1")]);
    let artifact = world.artifact(|index| {
        let mut extra = index.documents[0].clone();
        extra.relative_path = "not-in-the-inventory.js".into();
        index.documents.push(extra);
    });
    world.mode(json!({"emit": artifact}));
    let reply = reply(&world.run(&[]));
    assert_eq!(reply["outcome"], "producer_output_invalid", "{reply}");
    assert_eq!(reply["import"], Value::Null);
}

/// Whether a semantic stage directory (an import's or a preflight's) is left in the index
/// directory.
fn stage_residue(world: &World) -> Vec<String> {
    entries(world.index_db().parent().unwrap())
        .into_iter()
        .filter(|name| name.starts_with("semantic-stage-"))
        .collect()
}

/// A cancel that lands while the snapshot preflight runs ends the run `cancelled` with
/// nothing queued and no stage left behind.
#[test]
fn cancel_during_the_snapshot_preflight_queues_nothing() {
    let world = World::with_env(
        &[("TRELLIS_TEST_PRODUCER_PREFLIGHT_SOCKET", "preflight.sock")],
        &[("TRELLIS_TEST_PRODUCER_GROUP_UNKNOWN", "1")],
    );
    world.emitting();
    let before = index_revision(&world);
    let child = world.spawn_run(&[]);
    world.wait_hook("preflight.sock");
    let active = world.active_run();
    assert_eq!(active["state"], "writingBatch");
    assert_eq!(active["groupStatus"], "unknown");
    let output = world.producer("cancel", &["--run", active["runId"].as_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    world.release_hook("preflight.sock");

    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert_eq!(reply["state"], "cancelled", "{reply}");
    assert_eq!(reply["import"], Value::Null);
    assert_eq!(
        world.record(reply["runId"].as_str().unwrap())["requestId"],
        Value::Null
    );
    assert!(stage_residue(&world).is_empty());
    assert_eq!(index_revision(&world), before);
}

/// The group was not proven empty, so a process left in it may rewrite `out/index.scip`
/// after the batch was written. The queued import reads the frozen snapshot instead and
/// publishes the bytes the run validated (#624).
#[test]
fn unknown_group_imports_the_frozen_snapshot_despite_a_later_rewrite() {
    let world = World::with_env(
        &[("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET", "enqueued.sock")],
        &[("TRELLIS_TEST_PRODUCER_GROUP_UNKNOWN", "1")],
    );
    world.emitting();
    let child = world.spawn_run(&[]);
    world.wait_hook("enqueued.sock");
    let active = world.active_run();
    assert_eq!(active["state"], "importing");
    assert_eq!(active["groupStatus"], "unknown");
    let dir = world.runs_dir().join(active["runId"].as_str().unwrap());
    let emitted = fs::read(dir.join("out/index.scip")).unwrap();
    assert_eq!(fs::read(dir.join("snapshot/index.scip")).unwrap(), emitted);
    // A surviving producer rewrites its output after the snapshot was frozen.
    fs::write(
        dir.join("out/index.scip"),
        b"rewritten by a surviving producer",
    )
    .unwrap();
    world.release_hook("enqueued.sock");

    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "imported");
    assert_eq!(reply["diagnostics"]["groupStatus"], "unknown");
    let record = world.record(reply["runId"].as_str().unwrap());
    assert_eq!(record["groupStatus"], "unknown");
    assert_eq!(record["diagnostics"]["groupStatus"], "unknown");
    assert_eq!(world.stub_entry()["lastRun"]["groupStatus"], "unknown");
    assert_eq!(entries(&dir), import_inputs(&record));
    assert_eq!(fs::read(dir.join("snapshot/index.scip")).unwrap(), emitted);
    assert!(stage_residue(&world).is_empty());
}

pub(crate) fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// What a queued generated import reads from its run directory: the producer's `out/`, or,
/// when the group was not proven empty, also the frozen `snapshot/` its batch names (#624).
pub(crate) fn import_inputs(record: &Value) -> Vec<&'static str> {
    match record["groupStatus"].as_str() {
        Some("empty") => vec!["batch", "out", "run.json"],
        Some("unknown" | "survived") => vec!["batch", "out", "run.json", "snapshot"],
        other => panic!("group status {other:?}"),
    }
}

fn index_revision(world: &World) -> u64 {
    world.status()["head"]["indexRevision"].as_u64().unwrap()
}

/// A run record another daemon left unfinished, with leftovers in its directory.
fn plant_foreign_run(world: &World, id: &str) -> PathBuf {
    let dir = world.runs_dir().join(id);
    for name in ["worktree", "out", "batch"] {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(dir.join(name).join("file"), b"x").unwrap();
    }
    let record = json!({
        "version": 1,
        "runId": id,
        "producer": STUB,
        "trustProfile": "restricted",
        "planSha256": "0".repeat(64),
        "sourceRevision": "revision",
        "state": "importing",
        "outcome": null,
        "errorCode": null,
        "daemon": {"pid": 1, "startTime": 0},
        "process": null,
        "requestId": null,
        "createdAt": 1,
        "finishedAt": null,
        "diagnostics": null,
    });
    fs::write(dir.join("run.json"), record.to_string()).unwrap();
    dir
}

/// A run record another daemon left unfinished, as an automatic run created at `created_at`.
fn plant_foreign_auto_run(world: &World, id: &str, created_at: u64) -> PathBuf {
    let dir = plant_foreign_run(world, id);
    let path = dir.join("run.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["origin"] = json!("auto");
    record["createdAt"] = json!(created_at);
    fs::write(&path, record.to_string()).unwrap();
    dir
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn assert_abandoned_and_stripped(world: &World, id: &str) {
    let record = world.record(id);
    assert_eq!(record["state"], "failed");
    assert_eq!(record["outcome"], "abandoned");
    assert_eq!(record["errorCode"], "abandoned");
    assert!(only_record_remains(&world.runs_dir().join(id)));
}

#[test]
fn root_loss_before_the_run_takes_its_slot_cancels_it() {
    let world = World::with(&[("TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET", "preslot.sock")]);
    world.emitting();
    let child = world.spawn_run(&[]);
    world.wait_hook("preslot.sock");
    // The captured root is replaced while the run is admitted but has no slot yet.
    let root = world.checkout.root.clone();
    fs::rename(&root, world.checkout.temp.path().join("old-checkout")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.js"), "function g(){}\n").unwrap();
    let _ = world
        .checkout
        .cli()
        .args(["status", "--workspace"])
        .arg(&root)
        .output()
        .unwrap();
    world.release_hook("preslot.sock");

    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert_eq!(
        reply["outcome"],
        "root_changed",
        "{reply} {}",
        stderr(&output)
    );
    assert_eq!(reply["state"], "failed");
    assert_eq!(marker_lines(&world), 0, "no producer was started");
    assert_eq!(reply["import"], Value::Null);
}

#[test]
fn import_inputs_survive_until_the_request_is_terminal() {
    let world = World::with(&[("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET", "enqueued.sock")]);
    world.emitting();
    let child = world.spawn_run(&[]);
    world.wait_hook("enqueued.sock");
    let active = world.active_run();
    let dir = world.runs_dir().join(active["runId"].as_str().unwrap());
    // The producer phase is over; only the import's inputs and the record remain.
    let record = world.record(active["runId"].as_str().unwrap());
    assert_eq!(entries(&dir), import_inputs(&record));
    assert_eq!(record["state"], "importing");
    assert_eq!(active["groupStatus"], record["groupStatus"]);
    world.release_hook("enqueued.sock");
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(entries(&dir), ["batch", "out", "run.json"]);
}

#[test]
fn unwritable_importing_record_does_not_fail_the_accepted_import() {
    let world = World::with(&[
        ("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET", "enqueued.sock"),
        ("TRELLIS_TEST_PRODUCER_FAIL_IMPORTING_RECORD", "unused"),
    ]);
    world.emitting();
    let child = world.spawn_run(&[]);
    world.wait_hook("enqueued.sock");
    let active = world.active_run();
    let run_id = active["runId"].as_str().unwrap().to_owned();
    let dir = world.runs_dir().join(&run_id);
    assert_eq!(entries(&dir), import_inputs(&world.record(&run_id)));
    assert_eq!(world.record(&run_id)["state"], "writingBatch");
    world.release_hook("enqueued.sock");

    let output = child.wait_with_output().unwrap();
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "imported");
    let record = world.record(&run_id);
    assert_eq!(record["state"], "done");
    assert_eq!(record["requestId"], reply["import"]["requestId"]);
    assert_eq!(entries(&dir), ["batch", "out", "run.json"]);
}

#[test]
fn lost_import_wait_keeps_inputs_and_an_importing_record() {
    let world = World::with(&[
        ("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET", "enqueued.sock"),
        ("TRELLIS_TEST_PRODUCER_FAIL_WAIT", "unused"),
    ]);
    world.emitting();
    let before = index_revision(&world);
    let child = world.spawn_run(&[]);
    world.wait_hook("enqueued.sock");
    let active = world.active_run();
    let run_id = active["runId"].as_str().unwrap().to_owned();
    let request_id = active["requestId"].as_str().unwrap().to_owned();
    // The accepted import publishes whatever the run's wait does.
    trellis::testing::wait_until("import published", || index_revision(&world) != before);
    world.release_hook("enqueued.sock");

    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("storage_busy"),
        "{}",
        stderr(&output)
    );
    let dir = world.runs_dir().join(&run_id);
    let record = world.record(&run_id);
    assert_eq!(entries(&dir), import_inputs(&record));
    assert_eq!(record["state"], "importing");
    assert_eq!(record["requestId"], request_id);
    assert_eq!(record["outcome"], Value::Null);
    assert!(world.status()["activeRun"].is_null());
}

#[test]
fn sweep_before_a_run_abandons_another_daemons_unfinished_run() {
    let world = World::new();
    world.emitting();
    let first = reply_of(&world.run(&[]));
    assert_eq!(first["outcome"], "imported");
    let foreign = run_id_text(7);
    plant_foreign_run(&world, &foreign);

    world.emitting_variant(1);
    let second = reply_of(&world.run(&[]));
    assert_eq!(second["outcome"], "imported");
    assert_abandoned_and_stripped(&world, &foreign);
}

#[test]
fn daemon_restart_sweep_abandons_another_daemons_unfinished_run() {
    let world = World::new();
    world.emitting();
    let first = reply_of(&world.run(&[]));
    assert_eq!(first["outcome"], "imported");
    support::stop_daemon(&world.checkout.home);
    let foreign = run_id_text(8);
    plant_foreign_run(&world, &foreign);

    // Any command starts a daemon, whose serving session sweeps before it serves.
    let output = world.producer("status", &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    trellis::testing::wait_until("restart sweep", || {
        world.record(&foreign)["state"] == "failed"
    });
    assert_abandoned_and_stripped(&world, &foreign);
}

fn run_id_text(n: u32) -> String {
    format!("{n:032x}")
}

/// #629: the enqueue's COMMIT lands but its acknowledgement is lost. The run settles the
/// error against the request ID it chose, so it imports through that one accepted request
/// instead of failing while the request still reads its inputs.
#[test]
fn enqueue_error_after_commit_imports_through_the_accepted_request() {
    let world = World::with(&[("TRELLIS_TEST_PRODUCER_FAIL_AFTER_ENQUEUE_COMMIT", "unused")]);
    world.emitting();
    let before = support::request_rows(&world.checkout).len();
    let output = world.run(&[]);
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "imported");
    let rows = support::request_rows(&world.checkout);
    assert_eq!(
        rows.len(),
        before + 1,
        "one request, never a second: {rows:?}"
    );
    let (id, state, _) = &rows[before];
    assert_eq!(state, "done", "{rows:?}");
    assert_eq!(reply["import"]["requestId"], id.as_str());
    let record = world.record(reply["runId"].as_str().unwrap());
    assert_eq!(record["state"], "done");
    assert_eq!(record["requestId"], id.as_str());
}

/// #629: when the queue cannot be re-read after the enqueue error, acceptance is unknown.
/// The run treats its chosen ID as an accepted request it can no longer observe: it fails
/// with `storage_busy`, its record stays `importing` naming that ID with its inputs kept,
/// and the request it names still settles.
#[test]
fn unknown_acceptance_keeps_an_importing_record_naming_the_request() {
    let world = World::with(&[
        ("TRELLIS_TEST_PRODUCER_FAIL_AFTER_ENQUEUE_COMMIT", "unused"),
        ("TRELLIS_TEST_PRODUCER_FAIL_ACCEPTANCE_READ", "unused"),
    ]);
    world.emitting();
    let before = support::request_rows(&world.checkout).len();
    let output = world.run(&[]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("storage_busy"),
        "{}",
        stderr(&output)
    );
    let run_id = world.run_ids().pop().unwrap();
    let record = world.record(&run_id);
    assert_eq!(record["state"], "importing");
    assert_eq!(record["outcome"], Value::Null);
    let rows = support::request_rows(&world.checkout);
    assert_eq!(rows.len(), before + 1, "{rows:?}");
    assert_eq!(record["requestId"], rows[before].0.as_str());
    assert_eq!(
        entries(&world.runs_dir().join(&run_id)),
        import_inputs(&record)
    );
    assert!(world.status()["activeRun"].is_null());
    trellis::testing::wait_until("the accepted request to settle", || {
        support::request_rows(&world.checkout)[before].1 == "done"
    });
}

const HOUR_MS: u64 = 3_600_000;

/// A daemon that crashed mid-run left an automatic run behind. The restarted daemon's sweep
/// abandons it, which is not a failure, but it counts as the last automatic start: a crash can
/// repeat a run at most once per minimum interval.
#[test]
fn crash_abandoned_auto_run_waits_min_interval() {
    use crate::producer_auto::{approve, auto_records, auto_world, edit_head, enable, wait_auto};
    let world = auto_world(&[], (50, HOUR_MS, 200));
    approve(&world, &[]);
    edit_head(&world, 1);
    support::stop_daemon(&world.checkout.home);
    let created = now_ms();
    let foreign = run_id_text(9);
    plant_foreign_auto_run(&world, &foreign, created);
    enable(&world);

    let output = world.producer("status", &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    trellis::testing::wait_until("restart sweep", || {
        world.record(&foreign)["state"] == "failed"
    });
    assert_abandoned_and_stripped(&world, &foreign);
    let state = wait_auto(&world, "scheduled");
    assert_eq!(
        state["nextEarliestStart"].as_u64().unwrap(),
        created + HOUR_MS
    );
    assert_eq!(auto_records(&world).len(), 1, "only the abandoned run");
    assert_eq!(world.run_ids().len(), 2, "no new run record");
}

#[test]
fn crash_abandoned_auto_run_restarts_after_min_interval() {
    use crate::producer_auto::{approve, auto_records, auto_world, edit_head, enable};
    let world = auto_world(&[], (50, HOUR_MS, 200));
    approve(&world, &[]);
    edit_head(&world, 1);
    world.emitting_variant(1);
    support::stop_daemon(&world.checkout.home);
    let foreign = run_id_text(10);
    plant_foreign_auto_run(&world, &foreign, now_ms() - 2 * HOUR_MS);
    enable(&world);

    let output = world.producer("status", &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    trellis::testing::wait_until("the new automatic run imports", || {
        auto_records(&world)
            .iter()
            .any(|run| run["runId"] != foreign.as_str() && run["state"] == "done")
    });
    assert_abandoned_and_stripped(&world, &foreign);
    assert_eq!(auto_records(&world).len(), 2);
}

/// #1293: an explicit `daemon stop` while a CLI producer run's generated import is claimed.
/// The run's import wait ends on the stop command, so the stop returns and releases the lock
/// instead of joining a wait that the cancelled claim would never end. The request stays
/// `running` with the run's batch in place, and the next daemon completes it.
#[test]
fn a_stop_during_a_runs_claimed_import_leaves_its_request_for_the_next_daemon() {
    let world = World::with(&[
        (
            "TRELLIS_TEST_SEMANTIC_CRASH_AFTER_CLAIM_SOCKET",
            "claim.sock",
        ),
        ("TRELLIS_TEST_DAEMON_STOP_SOCKET", "stop.sock"),
    ]);
    let stop_hook = std::os::unix::net::UnixListener::bind(world.hook("stop.sock")).unwrap();
    world.emitting();
    let run = world.spawn_run(&[]);
    let claim = world.hook("claim.sock");
    trellis::testing::wait_until("the run's import claim", || claim.exists());
    let stop = support::stop_reaching_runtimes(&world.checkout.home, &stop_hook);
    drop(UnixStream::connect(&claim).unwrap());
    let stopped = support::output_within_backstop(stop, "daemon stop");
    crate::child::assert_cli_success(&stopped, "daemon stop");
    let output = run.wait_with_output().unwrap();
    // The stop ended this client's connection; the wait behind it ended on the stop.
    assert!(
        !output.status.success(),
        "the import cannot complete in a stopping daemon"
    );
    let (id, state, _) = support::request_rows(&world.checkout).pop().unwrap();
    assert_eq!(state, "running");

    crate::child::run_cli(
        world
            .checkout
            .cli()
            .args(["status", "--workspace"])
            .arg(&world.checkout.root),
        "status after the stop",
    );
    trellis::testing::wait_until("the next daemon completes the import", || {
        support::request_state(&world.checkout, &id).as_deref() == Some("done")
    });
}
