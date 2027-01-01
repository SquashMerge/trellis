//! Automatic producer re-runs (#660) that need the worker held at a chosen point, so they run
//! in-process: a checkout burst is one trigger, and an edit that lands while a run is importing
//! ends it as `stale_basis` instead of publishing a stale batch.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{fs, os::unix::net::UnixStream, path::PathBuf, sync::Arc, thread::JoinHandle};
use tempfile::TempDir;
use trellis::{
    daemon::registry::{CheckoutRegistry, CheckoutRuntime},
    indexer::IndexOptions,
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

use crate::semantic_batch_support::{BatchFixture, edit_scip, uniform_workspace};
use crate::support;

const STUB: &str = "trellis-synthetic-scip";
const PRESLOT: (&str, &str) = ("TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET", "preslot.sock");
const SPAWNED: (&str, &str) = ("TRELLIS_TEST_PRODUCER_SPAWNED_SOCKET", "spawned.sock");
const EXITED: (&str, &str) = ("TRELLIS_TEST_PRODUCER_EXITED_SOCKET", "exited.sock");
const ENQUEUED: (&str, &str) = ("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET", "enqueued.sock");
const CLAIMED: (&str, &str) = (
    "TRELLIS_TEST_SEMANTIC_CRASH_AFTER_CLAIM_SOCKET",
    "claimed.sock",
);
const SUPERSEDE: (&str, &str) = ("TRELLIS_TEST_AUTORUN_SUPERSEDE_SOCKET", "supersede.sock");

/// One in-process checkout with the stub registered as the test producer.
struct Auto {
    _base: TempDir,
    stub_dir: TempDir,
    root: PathBuf,
    topology: TopologyRoots,
    identity: WorkspaceIdentity,
    /// Shared with an MCP session (`Auto::mcp`), as the daemon shares it.
    registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    key: String,
    runtime: Arc<CheckoutRuntime>,
}

/// Set only in the child test process that carries one test's environment.
const CHILD: &str = "TRELLIS_TEST_DAEMON_AUTO_RUN_CHILD";

/// These tests arm the stub, the intervals and the hook sockets through process environment, which
/// the daemon's threads read, so they must not share a process with other tests (#869). The
/// parent run re-executes this test binary for the one test, with the marker set only on the
/// child, and returns `false`; the child returns `true` and runs the body.
fn in_own_process(test: &str) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let path = format!("daemon_auto_run::{test}");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &path, "--test-threads=1", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{test} child: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

fn set_env(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: only the child process of `in_own_process` gets here, and it runs this one test.
    unsafe { std::env::set_var(name, value) };
}

impl Auto {
    /// An indexed checkout whose owner uses `intervals` (quiet, minimum interval, backstop).
    fn start(intervals: (u64, u64, u64)) -> Self {
        let base = tempfile::tempdir().unwrap();
        let stub_dir = tempfile::Builder::new()
            .prefix("auto-run-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = base.path().join("work");
        fs::create_dir(&root).unwrap();
        uniform_workspace(&root, &["javascript"], 3);
        let root = fs::canonicalize(root).unwrap();
        let mode = support::write_mode(stub_dir.path(), "mode.json", &json!({}));
        set_env("TRELLIS_TEST_PRODUCER_STUB", support::stub_path());
        set_env(
            "TRELLIS_TEST_PRODUCER_STUB_ARGS",
            json!(["--mode-file", mode]).to_string(),
        );
        set_env(
            "TRELLIS_TEST_PRODUCER_LIMITS",
            json!({"graceMs": 100}).to_string(),
        );
        let (name, value) = support::auto_intervals(intervals.0, intervals.1, intervals.2);
        set_env(&name, value);
        // No probe file is ever written: the gates read unknown, whatever the host does.
        set_env(
            support::AUTORUN_PROBES_ENV,
            support::probes_file(stub_dir.path()),
        );

        let identity = WorkspaceIdentity::discover(Some(&root), &root)
            .unwrap()
            .attach_marker()
            .unwrap();
        let key = identity.root_key.clone();
        let activation_key = key.clone();
        let topology =
            TopologyRoots::isolated_for_tests(base.path().join("cache"), base.path().join("data"));
        let mut registry = CheckoutRegistry::with_roots(topology.clone());
        registry.attach_launch(1, &identity).unwrap();
        let runtime = registry.activate(&activation_key).unwrap();
        let auto = Self {
            _base: base,
            stub_dir,
            root,
            topology,
            identity,
            registry: Arc::new(tokio::sync::Mutex::new(registry)),
            key,
            runtime,
        };
        auto.settle();
        auto
    }

    fn settle(&self) -> Value {
        let pin = self
            .runtime
            .await_settled_for_tests(None)
            .unwrap_or_else(|error| panic!("the checkout did not settle: {error}"));
        serde_json::to_value(pin).unwrap()
    }

    fn payload(&self) -> Value {
        json!({
            "version": 1,
            "producer": STUB,
            "trustProfile": "restricted",
            "limits": {"timeoutSecs": 1800, "memoryMiB": 8192},
            "executable": null,
            "environment": {"PATH": "/usr/bin:/bin", "HOME": self.root.parent().unwrap()},
        })
    }

    /// A manual run on its own thread: plan, then run the plan it was shown.
    fn manual_run(&self) -> JoinHandle<anyhow::Result<Value>> {
        let (runtime, mut request) = (self.runtime.clone(), self.payload());
        std::thread::spawn(move || {
            let plan = runtime.cli_producer_plan(&request)?;
            request["planSha256"] = plan["planSha256"].clone();
            runtime.cli_producer_run(&request)
        })
    }

    fn approve(&self, variant: u32) {
        self.emit(variant);
        let run = self.manual_run().join().unwrap().unwrap();
        assert_eq!(run["outcome"], "imported", "{run}");
    }

    /// The stub emits a valid artifact over the published documents, different per `variant`.
    fn emit(&self, variant: u32) {
        let mut fixture =
            BatchFixture::from_published(&self.topology.index_db(&self.identity), &self.root)
                .synthetic();
        let docs = fixture.paths("javascript");
        fixture.artifact("javascript", docs.clone());
        let bytes = edit_scip(&fixture.scip_bytes("javascript", &docs), |index| {
            let info = index.metadata.as_mut().unwrap();
            info.project_root = String::new();
            info.tool_info
                .as_mut()
                .unwrap()
                .arguments
                .push(format!("variant-{variant}"));
        });
        let artifact = self.stub_dir.path().join(format!("index-{variant}.scip"));
        fs::write(&artifact, bytes).unwrap();
        support::write_mode(
            self.stub_dir.path(),
            "mode.json",
            &json!({"emit": artifact}),
        );
    }

    fn hold(&self, hooks: &[(&str, &str)]) {
        for (variable, name) in hooks {
            set_env(variable, self.stub_dir.path().join(name));
        }
    }

    fn hook(&self, hook: (&str, &str)) -> PathBuf {
        self.stub_dir.path().join(hook.1)
    }

    fn wait_hook(&self, hook: (&str, &str)) {
        let ready = self.hook(hook).with_extension("ready");
        trellis::testing::wait_until("hook announced", || ready.exists());
    }

    fn release_hook(&self, hook: (&str, &str)) {
        UnixStream::connect(self.hook(hook)).unwrap();
    }

    fn enable(&self) {
        support::enable_auto(&self.root, STUB, "");
    }

    fn write_javascript(&self, document: usize, body: &str) {
        fs::write(
            self.root.join(format!("javascript/u{document:05}.js")),
            body,
        )
        .unwrap();
    }

    /// An index request on its own thread: it is accepted at once and completes with the worker.
    fn index(&self) -> JoinHandle<anyhow::Result<Value>> {
        let (runtime, root) = (self.runtime.clone(), self.root.clone());
        std::thread::spawn(move || runtime.cli_index(&IndexOptions::new(root)))
    }

    /// What the head's selected raw batches are: `(producer, batch, captured revision)`.
    fn selected_batches(&self) -> Vec<(String, i64, String)> {
        let store = trellis::testing::retry_admission(|| {
            let identity =
                WorkspaceIdentity::discover(Some(&self.root), &self.root)?.attach_marker()?;
            Store::open(self.topology.clone(), identity)
        });
        let pin = store.index_baseline().unwrap();
        store
            .selected_raw_inputs_at(pin)
            .unwrap()
            .into_iter()
            .map(|batch| (batch.producer_id, batch.batch_id, batch.captured_revision))
            .collect()
    }

    fn accepted_requests(&self) -> usize {
        let Ok(db) = rusqlite::Connection::open_with_flags(
            self.topology.requests_db(&self.identity),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) else {
            return 0;
        };
        db.query_row("SELECT count(*) FROM requests", [], |row| {
            row.get::<_, i64>(0)
        })
        .map_or(0, |count| count as usize)
    }

    /// The error of the newest request, once it has ended with one.
    fn last_request_error(&self) -> Option<String> {
        let db = rusqlite::Connection::open_with_flags(
            self.topology.requests_db(&self.identity),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        db.query_row(
            "SELECT error_code FROM requests ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok()?
    }

    /// The checkout has no client: it releases once nothing keeps it active.
    fn try_release(&mut self) -> bool {
        let mut registry = self.registry.try_lock().unwrap();
        registry.disconnect(1);
        registry.release(&self.key).unwrap()
    }

    fn auto_state(&self) -> Value {
        self.stub_entry()["autoRun"]["state"].clone()
    }

    fn status(&self) -> Value {
        self.runtime
            .cli_producer_status(&json!({
                "version": 1,
                "environment": {"PATH": "/usr/bin:/bin", "HOME": self.root.parent().unwrap()},
            }))
            .unwrap()
    }

    fn head(&self) -> Value {
        self.status()["head"]["sourceRevision"].clone()
    }

    fn stub_entry(&self) -> Value {
        self.status()["producers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == STUB)
            .unwrap()
            .clone()
    }

    fn runs_dir(&self) -> PathBuf {
        self.topology
            .producer_state_dir(&self.identity)
            .join("runs")
    }

    fn auto_records(&self) -> Vec<Value> {
        let mut records: Vec<Value> = fs::read_dir(self.runs_dir())
            .map(|dir| {
                dir.filter_map(|entry| fs::read(entry.ok()?.path().join("run.json")).ok())
                    .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .filter(|record| record["origin"] == "auto")
                    .collect()
            })
            .unwrap_or_default();
        records.sort_by_key(|record| record["createdAt"].as_u64());
        records
    }

    fn wait_auto(&self, what: &str, ready: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        trellis::testing::wait_until(what, || {
            seen = self.auto_records();
            ready(&seen)
        });
        seen
    }
}

/// A checkout switch that rewrites hundreds of files, and three index requests that land with
/// it, publish several heads while the worker is held. The owner waits for the queue to drain
/// and the head to be quiet, and starts one run, at the final head.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkout_burst_is_one_trigger() {
    if !in_own_process("checkout_burst_is_one_trigger") {
        return;
    }
    let auto = Auto::start((200, 0, 200));
    auto.approve(0);
    auto.hold(&[PRESLOT]);
    auto.enable();

    let scheduler = auto.runtime.browser_scheduler().unwrap();
    let held = scheduler.hold_worker_for_tests();
    let before = auto.accepted_requests();
    fs::create_dir(auto.root.join("burst")).unwrap();
    let mut indexes = Vec::new();
    for round in 0..3 {
        for file in 0..400 {
            if round == 0 || file % 100 == 0 {
                fs::write(
                    auto.root.join(format!("burst/b{file:03}.js")),
                    format!("function burst{file}_{round}() {{}}\n"),
                )
                .unwrap();
            }
        }
        indexes.push(auto.index());
    }
    trellis::testing::wait_until("three accepted requests", || {
        auto.accepted_requests() == before + 3
    });
    drop(held);
    for index in indexes {
        index.join().unwrap().unwrap();
    }

    // The run waits at its slot, after its plan check, at the final head.
    auto.wait_hook(PRESLOT);
    auto.settle();
    auto.emit(1);
    auto.release_hook(PRESLOT);
    let runs = auto.wait_auto("the automatic run", |runs| {
        runs.iter().any(|run| run["state"] == "done")
    });
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["outcome"], "imported");
    assert_eq!(runs[0]["sourceRevision"], auto.head());
    // Nothing else is due, so a later settled head has still seen exactly one run.
    auto.settle();
    assert_eq!(auto.auto_records().len(), 1);
}

/// An edit published while an automatic run's import is queued cannot stop the run any more: the
/// import's strict basis check ends it, nothing partial is published, and the next run at the new
/// head imports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edit_during_importing_ends_stale_basis() {
    if !in_own_process("edit_during_importing_ends_stale_basis") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    auto.write_javascript(0, "function edited1() { g(); }\n");
    auto.index().join().unwrap().unwrap();
    auto.settle();
    auto.emit(1);
    let before = auto.selected_batches();
    assert!(!before.is_empty());
    auto.hold(&[EXITED, ENQUEUED, SUPERSEDE]);
    auto.enable();

    // The producer has exited and the import is not yet queued.
    auto.wait_hook(EXITED);
    // The run that follows waits at its slot, so the stale run's effect can be read first.
    auto.hold(&[PRESLOT]);
    let scheduler = auto.runtime.browser_scheduler().unwrap();
    let held = scheduler.hold_worker_for_tests();
    auto.write_javascript(0, "function edited2() { g(); }\n");
    let requests = auto.accepted_requests();
    let index = auto.index();
    trellis::testing::wait_until("the edit's index request", || {
        auto.accepted_requests() == requests + 1
    });
    // Its import joins the queue behind the edit and pauses once it is accepted.
    auto.release_hook(EXITED);
    auto.wait_hook(ENQUEUED);
    assert_eq!(auto.status()["activeRun"]["origin"], "auto");
    drop(held);

    // The worker publishes the edit; the owner asks the run to stop and is told it cannot.
    auto.wait_hook(SUPERSEDE);
    index.join().unwrap().unwrap();
    auto.settle();
    auto.emit(2);
    auto.release_hook(SUPERSEDE);
    auto.release_hook(ENQUEUED);

    let runs = auto.wait_auto("the stale run", |runs| {
        runs.first().is_some_and(|run| run["state"] == "failed")
    });
    let stale = &runs[0];
    assert_eq!(stale["outcome"], "stale_basis");
    let code = stale["errorCode"].as_str().unwrap();
    assert!(code.starts_with("stale_basis"), "{code}");
    assert!(code.contains("head revision changed"), "{code}");
    // Nothing partial was published: the producer's selected batch is the one it had before.
    auto.wait_hook(PRESLOT);
    assert_eq!(auto.selected_batches(), before);

    // The next run, at the new head, imports and replaces it.
    auto.release_hook(PRESLOT);
    let runs = auto.wait_auto("the next run", |runs| {
        runs.len() == 2 && runs[1]["state"] == "done"
    });
    assert_eq!(runs[1]["outcome"], "imported");
    assert_ne!(runs[1]["sourceRevision"], stale["sourceRevision"]);
    assert_ne!(auto.selected_batches(), before);
}

/// Undoing the edit that ended an automatic run's import brings the head back to the run's own
/// revision. The run is lost, and the next one is planned there as usual (#2092).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undone_edit_after_stale_basis_plans_a_new_run() {
    if !in_own_process("undone_edit_after_stale_basis_plans_a_new_run") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    let edited = "function edited1() { g(); }\n";
    auto.write_javascript(0, edited);
    auto.index().join().unwrap().unwrap();
    auto.settle();
    auto.emit(1);
    let captured = auto.head();
    let before = auto.selected_batches();
    auto.hold(&[EXITED, ENQUEUED]);
    auto.enable();

    // As above: the edit is queued ahead of the import, which joins the queue behind it.
    auto.wait_hook(EXITED);
    let scheduler = auto.runtime.browser_scheduler().unwrap();
    let held = scheduler.hold_worker_for_tests();
    auto.write_javascript(0, "function edited2() { g(); }\n");
    let requests = auto.accepted_requests();
    let index = auto.index();
    trellis::testing::wait_until("the edit's index request", || {
        auto.accepted_requests() == requests + 1
    });
    auto.release_hook(EXITED);
    auto.wait_hook(ENQUEUED);
    drop(held);
    index.join().unwrap().unwrap();
    trellis::testing::wait_until("the import to end stale", || {
        auto.last_request_error().as_deref() == Some("stale_basis: head revision changed")
    });

    // The edit is undone before the run itself has ended, so no run starts in between.
    auto.write_javascript(0, edited);
    auto.index().join().unwrap().unwrap();
    auto.settle();
    assert_eq!(auto.head(), captured);
    assert_eq!(auto.selected_batches(), before);
    auto.release_hook(ENQUEUED);

    let runs = auto.wait_auto("the next run", |runs| {
        runs.len() == 2 && runs[1]["state"] == "done"
    });
    assert_eq!(runs[0]["outcome"], "stale_basis");
    assert_eq!(runs[0]["sourceRevision"], captured);
    assert_eq!(runs[1]["outcome"], "imported");
    assert_eq!(runs[1]["sourceRevision"], captured);
    assert_ne!(auto.selected_batches(), before);
}

/// Runs an automatic run's import at a head that an edit has moved, undoes the edit with
/// `undo` before the import looks at the head, and asserts that the import still publishes
/// (#2092): it ends only once every accepted edit is taken in, and the undone one brings its
/// revision back. An import whose edit isn't undone by then ends before it is read (#2176).
/// `undo` gets the edited file and its former text.
fn import_survives_an_undone_edit(undo: impl FnOnce(&Auto, PathBuf, &'static str)) {
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    let edited = "function edited1() { g(); }\n";
    auto.write_javascript(0, edited);
    auto.index().join().unwrap().unwrap();
    auto.settle();
    auto.emit(1);
    let captured = auto.head();
    let before = auto.selected_batches();
    auto.hold(&[EXITED, ENQUEUED, CLAIMED]);
    auto.enable();

    // The edit is queued ahead of the import, so it is published before the import starts.
    auto.wait_hook(EXITED);
    let scheduler = auto.runtime.browser_scheduler().unwrap();
    let held = scheduler.hold_worker_for_tests();
    auto.write_javascript(0, "function edited2() { g(); }\n");
    let requests = auto.accepted_requests();
    let index = auto.index();
    trellis::testing::wait_until("the edit's index request", || {
        auto.accepted_requests() == requests + 1
    });
    auto.release_hook(EXITED);
    auto.wait_hook(ENQUEUED);
    drop(held);
    index.join().unwrap().unwrap();
    // This hook has no `.ready` marker. Its `.done` marker lets a later claim pass.
    let claimed = auto.hook(CLAIMED);
    trellis::testing::wait_until("the import's claim", || claimed.exists());
    assert_ne!(auto.head(), captured);
    undo(&auto, auto.root.join("javascript/u00000.js"), edited);
    fs::write(claimed.with_extension("done"), []).unwrap();
    auto.release_hook(CLAIMED);
    auto.release_hook(ENQUEUED);

    let runs = auto.wait_auto("the run", |runs| {
        runs.first()
            .is_some_and(|run| run["finishedAt"].is_number())
    });
    assert_eq!(runs[0]["outcome"], "imported", "{runs:?}");
    assert_eq!(runs[0]["sourceRevision"], captured);
    assert_eq!(auto.head(), captured);
    assert_ne!(auto.selected_batches(), before);
}

fn modified(path: PathBuf) -> notify::Event {
    notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Any)).add_path(path)
}

/// The watcher has accepted the undone edit before the import looks at the head.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undone_edit_waiting_at_the_basis_check_keeps_the_import() {
    if !in_own_process("undone_edit_waiting_at_the_basis_check_keeps_the_import") {
        return;
    }
    import_survives_an_undone_edit(|auto, path, text| {
        fs::write(&path, text).unwrap();
        let scheduler = auto.runtime.browser_scheduler().unwrap();
        assert!(scheduler.submit_watch_event_for_tests(Ok(modified(path))));
    });
}

/// The undone edit arrives after the capture of the import's drain and before that drain
/// acknowledges, so it is too late for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undone_edit_arriving_during_the_drain_keeps_the_import() {
    if !in_own_process("undone_edit_arriving_during_the_drain_keeps_the_import") {
        return;
    }
    import_survives_an_undone_edit(|auto, path, text| {
        let scheduler = auto.runtime.browser_scheduler().unwrap();
        assert!(
            scheduler.set_before_watch_ack_hook_for_tests(move |submit| {
                fs::write(&path, text).unwrap();
                submit(modified(path));
            })
        );
    });
}

/// A schedule that is only waiting out its quiet period holds no lease, so the idle checkout
/// retires, and its owner goes with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_schedule_does_not_hold_retirement() {
    if !in_own_process("idle_schedule_does_not_hold_retirement") {
        return;
    }
    let mut auto = Auto::start((3_600_000, 0, 200));
    auto.approve(0);
    auto.write_javascript(0, "function edited() { g(); }\n");
    auto.index().join().unwrap().unwrap();
    auto.settle();
    auto.enable();
    trellis::testing::wait_until("the schedule", || auto.auto_state() == "scheduled");

    trellis::testing::wait_until("the idle checkout to release", || auto.try_release());
    assert!(!auto.runtime.has_active_resources());
    assert!(auto.auto_records().is_empty());
}

/// A run holds a lease for as long as it is active: the checkout is not idle, and releases only
/// after the run is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_auto_run_holds_retirement() {
    if !in_own_process("active_auto_run_holds_retirement") {
        return;
    }
    let mut auto = Auto::start((50, 0, 200));
    auto.approve(0);
    auto.write_javascript(0, "function edited() { g(); }\n");
    auto.index().join().unwrap().unwrap();
    auto.settle();
    support::write_mode(auto.stub_dir.path(), "mode.json", &json!({"sleep": true}));
    auto.hold(&[SPAWNED]);
    auto.enable();
    auto.wait_hook(SPAWNED);
    let run_id = auto.status()["activeRun"]["runId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(auto.status()["activeRun"]["origin"], "auto");

    assert!(!auto.try_release(), "an active run keeps the checkout");
    assert!(auto.runtime.has_active_resources());

    auto.release_hook(SPAWNED);
    auto.runtime
        .cli_producer_cancel(&json!({"version": 1, "runId": run_id}))
        .unwrap();
    trellis::testing::wait_until("the checkout to release after the run", || {
        auto.try_release()
    });
    assert!(!auto.runtime.has_active_resources());
}

/// One in-process MCP session over the fixture's registry, as the daemon serves a client.
struct Mcp {
    client: UnixStream,
    reader: std::io::BufReader<UnixStream>,
    session: Option<JoinHandle<std::io::Result<()>>>,
    next_id: i64,
}

impl Mcp {
    fn start(auto: &Auto) -> Self {
        Self::start_hooked(auto, Default::default())
    }

    fn start_hooked(auto: &Auto, hooks: trellis::mcp::TransportHooksForTests) -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
            .unwrap();
        let identity = WorkspaceIdentity::discover(Some(&auto.root), &auto.root)
            .unwrap()
            .attach_marker()
            .unwrap();
        let workspace = trellis::mcp::OpenedWorkspace::new(identity)
            .with_call_workers_for_tests(Default::default())
            .with_transport_hooks_for_tests(hooks);
        let (registry, handle) = (auto.registry.clone(), tokio::runtime::Handle::current());
        let session = std::thread::spawn(move || {
            trellis::mcp::run_socket(workspace, server, registry, 1, handle)
        });
        let reader = std::io::BufReader::new(client.try_clone().unwrap());
        Self {
            client,
            reader,
            session: Some(session),
            next_id: 0,
        }
    }

    /// One tool call's structured envelope.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        use std::io::{BufRead, Write};
        self.next_id += 1;
        let request = json!({"jsonrpc":"2.0","id":self.next_id,"method":"tools/call","params":{
            "name":name,"arguments":arguments,"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}}}});
        writeln!(self.client, "{request}").unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.next_id, "{reply}");
        reply["result"]["structuredContent"].clone()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.client.shutdown(std::net::Shutdown::Both);
        if let Some(session) = self.session.take() {
            let _ = session.join();
        }
    }
}

/// The index revision an answer was read at.
fn revision(envelope: &Value) -> &Value {
    let basis = envelope.get("basis").unwrap_or(&envelope["evidenceBasis"]);
    &basis["indexRevision"]
}

/// The read surface the issue names, against the fixture's one edited function.
fn read_surface(mcp: &mut Mcp, target: &str) -> Vec<(&'static str, Value)> {
    let mut explore = |target: &str, kind: &str, aspect: &str| {
        mcp.call(
            "trellis_explore",
            json!({"schemaVersion":1,"target":target,"kind":kind,"aspects":[aspect]}),
        )
    };
    let mut answers = vec![
        ("workspace", explore(".", "workspace", "declaration")),
        ("declaration", explore(target, "symbol", "declaration")),
        ("callees", explore(target, "symbol", "callees")),
    ];
    answers.push((
        "search",
        mcp.call(
            "trellis_search",
            json!({"schemaVersion":1,"query":"edited","match":"name"}),
        ),
    ));
    answers
}

/// MCP reads keep answering while an automatic run runs its producer and while its import
/// publishes (#905, #995). During the producer phase they answer from the prior validated head.
/// While the import's publishing transaction is open, its rows pre-written and its COMMIT held,
/// they still answer from the prior head: the import no longer holds readers out for the whole
/// publication. After COMMIT they answer from the new head.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reads_answer_while_an_auto_run_runs_and_imports() {
    if !in_own_process("reads_answer_while_an_auto_run_runs_and_imports") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    auto.write_javascript(0, "function edited() { g(); }\nfunction g() {}\n");
    auto.index().join().unwrap().unwrap();
    let prior = auto.settle();
    auto.emit(1);
    let mut mcp = Mcp::start(&auto);
    let found = mcp.call(
        "trellis_search",
        json!({"schemaVersion":1,"query":"edited","match":"name"}),
    );
    let lookup = found["data"]["hits"][0]["target"]
        .as_str()
        .unwrap_or_else(|| panic!("{found}"))
        .to_owned();

    // The producer has started.
    auto.hold(&[SPAWNED]);
    auto.enable();
    auto.wait_hook(SPAWNED);
    assert_eq!(auto.status()["activeRun"]["origin"], "auto");
    for (tool, envelope) in read_surface(&mut mcp, &lookup) {
        assert!(envelope.get("error").is_none(), "{tool}: {envelope}");
        assert_eq!(
            revision(&envelope),
            &prior["indexRevision"],
            "{tool}: {envelope}"
        );
    }

    // Its import has pre-written its rows and waits before the publishing COMMIT.
    let pause = auto.stub_dir.path().join("commit.sock");
    set_env("TRELLIS_TEST_SEMANTIC_PAUSE_BEFORE_COMMIT_SOCKET", &pause);
    auto.release_hook(SPAWNED);
    let ready = pause.with_extension("ready");
    trellis::testing::wait_until("the publication paused before COMMIT", || ready.exists());
    let mut held = None;
    for (tool, envelope) in read_surface(&mut mcp, &lookup) {
        assert!(envelope.get("error").is_none(), "{tool}: {envelope}");
        let revision = revision(&envelope).clone();
        assert_eq!(*held.get_or_insert(revision.clone()), revision, "{tool}");
    }

    UnixStream::connect(&pause).unwrap();
    let runs = auto.wait_auto("the automatic run", |runs| {
        runs.iter().any(|run| run["state"] == "done")
    });
    assert_eq!(runs[0]["outcome"], "imported");
    let published = auto.settle();
    assert_ne!(published, prior);
    // Reads during the held COMMIT answered the head the import then published over.
    assert_eq!(
        published["indexRevision"].as_u64().unwrap(),
        held.unwrap().as_u64().unwrap() + 1
    );
    for (tool, envelope) in read_surface(&mut mcp, &lookup) {
        assert!(envelope.get("error").is_none(), "{tool}: {envelope}");
        assert_eq!(
            revision(&envelope),
            &published["indexRevision"],
            "{tool}: {envelope}"
        );
    }
}

// --- MCP events (#1456) ---

/// A request's protocol `_meta`; `declared` adds the Events extension to its capabilities.
fn meta(declared: bool) -> Value {
    let extensions = if declared {
        json!({"io.modelcontextprotocol/events":{}})
    } else {
        json!({})
    };
    json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{"extensions":extensions}})
}

impl Mcp {
    /// Send a request under the next ID and return that ID.
    fn request(&mut self, method: &str, mut params: Value, declared: bool) -> i64 {
        use std::io::Write;
        self.next_id += 1;
        params["_meta"] = meta(declared);
        let request = json!({"jsonrpc":"2.0","id":self.next_id,"method":method,"params":params});
        writeln!(self.client, "{request}").unwrap();
        self.next_id
    }

    fn cancel(&mut self, id: i64) {
        use std::io::Write;
        let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled",
            "params":{"requestId":id}});
        writeln!(self.client, "{cancel}").unwrap();
    }

    /// The next line the session wrote.
    fn next(&mut self) -> Value {
        use std::io::BufRead;
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not one JSON line: {line:?}"))
    }

    /// Open a stream of `name` and return its ID once the session confirmed it.
    fn subscribe(&mut self, name: &str) -> i64 {
        let id = self.request("events/stream", json!({"name":name}), true);
        let active = self.next();
        assert_eq!(active["method"], "notifications/events/active", "{active}");
        assert_eq!(
            active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
            id
        );
        assert_eq!(active["params"]["cursor"], Value::Null);
        assert_eq!(active["params"]["heartbeatMs"], 30_000);
        id
    }

    /// The next event on stream `id`.
    fn event(&mut self, id: i64) -> Value {
        let event = self.next();
        assert_eq!(event["method"], "notifications/events/event", "{event}");
        assert_eq!(
            event["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
            id
        );
        assert_eq!(event["params"]["cursor"], Value::Null);
        event["params"].clone()
    }

    /// Nothing was written before a call's own reply: no event is pending.
    fn quiet(&mut self) {
        let reply = self.call(
            "trellis_explore",
            json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["declaration"]}),
        );
        assert!(reply.get("error").is_none(), "{reply}");
    }
}

impl Auto {
    fn hub(&self) -> Arc<trellis::mcp::events::EventHub> {
        self.runtime
            .event_hub_for_tests()
            .expect("the runtime's event owner started")
    }

    /// The read state of the fixture's one language, as the event owner last published it.
    fn javascript_state(&self) -> Option<&'static str> {
        self.hub()
            .language_states_for_tests()
            .map(|states| states[3])
    }

    /// An edit to document 0, indexed and settled: a new native head.
    fn edit(&self, body: &str) -> Value {
        self.write_javascript(0, body);
        self.index().join().unwrap().unwrap();
        self.settle()
    }
}

/// #1456: an import that makes a language's evidence fresh again is pushed once to a stream of
/// `evidence.fresh`; the state at subscribe time is not an event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evidence_fresh_is_pushed_once_when_an_import_makes_evidence_fresh() {
    if !in_own_process("evidence_fresh_is_pushed_once_when_an_import_makes_evidence_fresh") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    let mut mcp = Mcp::start(&auto);
    let stream = mcp.subscribe("evidence.fresh");
    trellis::testing::wait_until("the owner read the fresh evidence", || {
        auto.javascript_state() == Some("fresh")
    });
    // An edit leaves the evidence on an older basis; the owner observes it.
    auto.edit("function edited() { g(); }\nfunction g() {}\n");
    trellis::testing::wait_until("the owner read the older basis", || {
        auto.javascript_state()
            .is_some_and(|state| state != "fresh")
    });
    // A producer import at the new head makes it fresh again.
    auto.approve(1);
    let event = mcp.event(stream);
    assert_eq!(event["name"], "evidence.fresh", "{event}");
    let data = &event["data"];
    assert_eq!(data["language"], "javascript", "{event}");
    assert_eq!(data["producerId"], STUB);
    assert!(
        ["possiblyStale", "catchingUp", "needsReimport"]
            .contains(&data["previous"].as_str().unwrap()),
        "{event}"
    );
    assert_eq!(data["workspace"], auto.root.to_str().unwrap());
    let head = auto.settle();
    assert_eq!(data["basis"], head, "{event}");
    assert_eq!(
        event["eventId"],
        format!(
            "fresh:{}:{}:javascript",
            head["indexGeneration"].as_str().unwrap(),
            head["indexRevision"]
        )
    );
    mcp.quiet();
}

/// #1456: a producer's automatic re-run state needing the owner is pushed per episode:
/// `needsApproval` once it is enabled without an approval, then `invalidConfig` for a file
/// that no longer parses. Neither starts anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attention_is_pushed_for_needs_approval_and_invalid_config() {
    if !in_own_process("attention_is_pushed_for_needs_approval_and_invalid_config") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    let requests = auto.accepted_requests();
    let mut mcp = Mcp::start(&auto);
    let stream = mcp.subscribe("producer.attention_needed");
    trellis::testing::wait_until("the owner read the statuses", || {
        auto.hub()
            .observed(trellis::mcp::events::Kind::AttentionNeeded)
    });
    // The owner re-reads the file at the next pin change.
    auto.enable();
    auto.edit("function a() {}\n");
    let event = mcp.event(stream);
    assert_eq!(event["name"], "producer.attention_needed", "{event}");
    let data = &event["data"];
    assert_eq!(data["producer"], STUB, "{event}");
    assert_eq!(data["state"], "needsApproval", "{event}");
    assert_eq!(data["reason"], "no approval record", "{event}");
    assert_eq!(auto.auto_state(), "needsApproval");

    support::write_producers_toml(&auto.root, "[auto.");
    auto.edit("function b() {}\n");
    let event = mcp.event(stream);
    let data = &event["data"];
    assert_eq!(data["state"], "invalidConfig", "{event}");
    assert_eq!(data["producer"], Value::Null, "{event}");
    assert_eq!(data["reason"], "producers.toml syntax error", "{event}");
    mcp.quiet();
    // Read-only: no run started, and only the fixture's own index requests were accepted.
    assert!(auto.auto_records().is_empty());
    assert_eq!(auto.accepted_requests(), requests + 2);
}

/// #1456: a published revision that adds a deviation, then one that fixes it, each push one
/// `rules.deviations_changed` with the change counted under its rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deviations_are_pushed_as_they_are_introduced_and_fixed() {
    if !in_own_process("deviations_are_pushed_as_they_are_introduced_and_fixed") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    fs::create_dir_all(auto.root.join(".trellis")).unwrap();
    fs::write(
        auto.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"javascript/u00000.js\"]\n\
         [layers.lib]\norder = 2\npaths = [\"javascript/u00001.js\"]\n",
    )
    .unwrap();
    auto.edit("export function u00000() { g(); }\n");
    let mut mcp = Mcp::start(&auto);
    let stream = mcp.subscribe("rules.deviations_changed");
    trellis::testing::wait_until("the owner read the deviations", || {
        auto.hub()
            .observed(trellis::mcp::events::Kind::DeviationsChanged)
    });
    // The lower layer now imports the higher one: upward, so it deviates.
    auto.write_javascript(1, "import { u00000 } from './u00000.js';\nu00000();\n");
    auto.index().join().unwrap().unwrap();
    let introduced = auto.settle();
    let event = mcp.event(stream);
    let data = &event["data"];
    assert_eq!(event["name"], "rules.deviations_changed", "{event}");
    assert_eq!(data["newCount"], 1, "{event}");
    assert_eq!(data["fixedCount"], 0, "{event}");
    assert_eq!(data["complete"], true);
    assert_eq!(data["coalesced"], 1);
    assert_eq!(data["basis"], introduced);
    assert_eq!(
        data["repositoryData"]["byRule"],
        json!([{"ruleId":"$layers","new":1,"fixed":0}])
    );
    let deviating = data["deviating"].as_u64().unwrap();
    assert!(deviating >= 1);

    auto.write_javascript(1, "function u00001() { g(); }\n");
    auto.index().join().unwrap().unwrap();
    auto.settle();
    let event = mcp.event(stream);
    let data = &event["data"];
    assert_eq!(data["newCount"], 0, "{event}");
    assert_eq!(data["fixedCount"], 1, "{event}");
    assert_eq!(data["fromBasis"], introduced);
    assert_eq!(data["deviating"], deviating - 1);
    mcp.quiet();
}

/// #1456: a session that opens no stream sees no events and makes the owner read nothing; a
/// stream without the client's declaration is refused, and the list is served.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_stream_nothing_is_read_or_pushed() {
    if !in_own_process("without_a_stream_nothing_is_read_or_pushed") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    let mut mcp = Mcp::start(&auto);
    auto.edit("function edited() { g(); }\nfunction g() {}\n");
    auto.approve(1);
    mcp.quiet();
    assert_eq!(auto.runtime.event_readings_for_tests(), 0);

    let id = mcp.request("events/stream", json!({"name":"evidence.fresh"}), false);
    let refused = mcp.next();
    assert_eq!(refused["id"], id);
    assert_eq!(refused["error"]["code"], -32021, "{refused}");
    let id = mcp.request("events/list", json!({}), false);
    let list = mcp.next();
    assert_eq!(list["id"], id);
    assert_eq!(
        list["result"]["events"].as_array().unwrap().len(),
        3,
        "{list}"
    );
    assert_eq!(auto.runtime.event_readings_for_tests(), 0);
    assert_eq!(auto.hub().subscribers_for_tests(), 0);
}

/// #1456: streams are limited to eight per connection, and a cancelled stream unsubscribes
/// and gets nothing more, even an event it would otherwise have had.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_streams_unsubscribe_and_a_ninth_is_refused() {
    if !in_own_process("cancelled_streams_unsubscribe_and_a_ninth_is_refused") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    let mut mcp = Mcp::start(&auto);
    let streams: Vec<i64> = (0..8).map(|_| mcp.subscribe("evidence.fresh")).collect();
    let ninth = mcp.request("events/stream", json!({"name":"evidence.fresh"}), true);
    let refused = mcp.next();
    assert_eq!(refused["id"], ninth);
    assert_eq!(refused["error"]["code"], -32025, "{refused}");
    assert_eq!(
        refused["error"]["data"],
        json!({"limit":"subscriptions","max":8})
    );
    let hub = auto.hub();
    assert_eq!(hub.subscribers_for_tests(), 8);
    trellis::testing::wait_until("the owner read the fresh evidence", || {
        auto.javascript_state() == Some("fresh")
    });
    for stream in streams {
        mcp.cancel(stream);
    }
    trellis::testing::wait_until("every stream unsubscribed", || {
        hub.subscribers_for_tests() == 0
    });
    assert_eq!(hub.language_states_for_tests(), None, "left unobserved");
    auto.edit("function edited() { g(); }\nfunction g() {}\n");
    auto.approve(1);
    mcp.quiet();
}

/// An unmarked checkout beside the fixture's: a Git directory Trellis never wrote to.
fn unmarked_checkout(auto: &Auto) -> PathBuf {
    let other = auto._base.path().join("other");
    fs::create_dir_all(other.join(".git")).unwrap();
    fs::canonicalize(other).unwrap()
}

/// Nothing marks or attaches `root`: no marker, and no registry entry.
fn assert_untouched(auto: &Auto, root: &std::path::Path) {
    assert!(
        !root.join(".git/trellis").exists(),
        "a subscription wrote a marker"
    );
    let registry = auto.registry.try_lock().unwrap();
    assert!(
        registry
            .known_roots()
            .iter()
            .all(|(_, known)| known != root),
        "a subscription attached the checkout"
    );
}

/// #1456: a stream that names another checkout registers interest only. It writes no marker
/// and attaches nothing, whether it opens or is cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explicit_workspace_stream_writes_and_attaches_nothing() {
    if !in_own_process("an_explicit_workspace_stream_writes_and_attaches_nothing") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    let other = unmarked_checkout(&auto);
    let mut mcp = Mcp::start(&auto);
    let id = mcp.request(
        "events/stream",
        json!({"name":"evidence.fresh","arguments":{"workspace":other}}),
        true,
    );
    let active = mcp.next();
    assert_eq!(active["method"], "notifications/events/active", "{active}");
    assert_eq!(
        active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        id
    );
    assert_untouched(&auto, &other);
    let key = WorkspaceIdentity::discover_unattached(Some(&other), &other)
        .unwrap()
        .root_key;
    let hubs = || auto.registry.try_lock().unwrap().event_hubs_for_tests();
    assert!(hubs().contains(&key), "the open stream holds its hub");
    let requests = auto.accepted_requests();
    mcp.cancel(id);
    mcp.quiet();
    assert_untouched(&auto, &other);
    assert_eq!(auto.accepted_requests(), requests);
    // Its last subscription gone and no runtime holding it, the hub is not kept.
    assert!(!hubs().contains(&key), "a hub outlived its interest");
    assert!(
        hubs().contains(&auto.key),
        "the active checkout's runtime keeps its hub"
    );
}

/// #1456: a stream cancelled while its registration is between resolving and subscribing
/// never subscribes and never asks the checkout's owner for a reading.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_cancelled_before_its_interest_is_inserted_never_subscribes() {
    if !in_own_process("a_stream_cancelled_before_its_interest_is_inserted_never_subscribes") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    let gate = Arc::new((
        std::sync::Mutex::new((0usize, false, 0usize)),
        std::sync::Condvar::new(),
    ));
    let (entered, reported) = (gate.clone(), gate.clone());
    let hooks = trellis::mcp::TransportHooksForTests {
        // The registration has resolved and found the hub; it waits here, just before the
        // point where interest would be inserted.
        subscription_registering: Some(Arc::new(move || {
            let (state, changed) = &*entered;
            let mut state = state.lock().unwrap();
            state.0 += 1;
            changed.notify_all();
            while !state.1 {
                state = changed.wait(state).unwrap();
            }
        })),
        subscription_reported: Some(Arc::new(move || {
            let (state, changed) = &*reported;
            state.lock().unwrap().2 += 1;
            changed.notify_all();
        })),
        ..Default::default()
    };
    let wait = |what: &str, done: &dyn Fn(&(usize, bool, usize)) -> bool| {
        let (state, changed) = &*gate;
        let state = state.lock().unwrap();
        let (state, timeout) = changed
            .wait_timeout_while(state, trellis::testing::HANG_BACKSTOP, |state| !done(state))
            .unwrap();
        drop(state);
        assert!(!timeout.timed_out(), "{what} never happened");
    };
    let mut mcp = Mcp::start_hooked(&auto, hooks);
    let id = mcp.request("events/stream", json!({"name":"evidence.fresh"}), true);
    wait("the registration resolved", &|state| state.0 == 1);
    // The cancel is settled: a later call's answer proves the session handled it.
    mcp.cancel(id);
    mcp.quiet();
    {
        let (state, changed) = &*gate;
        state.lock().unwrap().1 = true;
        changed.notify_all();
    }
    wait("the worker reported", &|state| state.2 == 1);
    // Its report is taken in before this call is decided.
    mcp.quiet();
    assert_eq!(auto.hub().subscribers_for_tests(), 0);
    assert_eq!(
        auto.runtime.event_readings_for_tests(),
        0,
        "the owner was asked for a reading"
    );
}

/// #1456: cancelled registrations keep their slots until their workers exit, so eight held
/// registrations refuse a ninth stream; once released they register nothing, and the slots
/// are free again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_registrations_hold_their_slots_until_their_workers_exit() {
    if !in_own_process("cancelled_registrations_hold_their_slots_until_their_workers_exit") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    let other = unmarked_checkout(&auto);
    let gate = Arc::new((
        std::sync::Mutex::new((0usize, false, 0usize)),
        std::sync::Condvar::new(),
    ));
    let (entered, reported) = (gate.clone(), gate.clone());
    let hooks = trellis::mcp::TransportHooksForTests {
        // Each registration worker waits here, inside its registration, until released.
        subscription_registering: Some(Arc::new(move || {
            let (state, changed) = &*entered;
            let mut state = state.lock().unwrap();
            state.0 += 1;
            changed.notify_all();
            while !state.1 {
                state = changed.wait(state).unwrap();
            }
        })),
        subscription_reported: Some(Arc::new(move || {
            let (state, changed) = &*reported;
            state.lock().unwrap().2 += 1;
            changed.notify_all();
        })),
        ..Default::default()
    };
    let wait = |what: &str, done: &dyn Fn(&(usize, bool, usize)) -> bool| {
        let (state, changed) = &*gate;
        let state = state.lock().unwrap();
        let (state, timeout) = changed
            .wait_timeout_while(state, trellis::testing::HANG_BACKSTOP, |state| !done(state))
            .unwrap();
        drop(state);
        assert!(!timeout.timed_out(), "{what} never happened");
    };
    let mut mcp = Mcp::start_hooked(&auto, hooks);
    let arguments = json!({"name":"evidence.fresh","arguments":{"workspace":other}});
    let held: Vec<i64> = (0..8)
        .map(|_| mcp.request("events/stream", arguments.clone(), true))
        .collect();
    wait("eight registrations held", &|state| state.0 == 8);
    for id in &held {
        mcp.cancel(*id);
    }
    // Cancelled, but their workers still run: the bound holds.
    let ninth = mcp.request("events/stream", arguments.clone(), true);
    let refused = mcp.next();
    assert_eq!(refused["id"], ninth);
    assert_eq!(refused["error"]["code"], -32025, "{refused}");
    {
        let (state, changed) = &*gate;
        state.lock().unwrap().1 = true;
        changed.notify_all();
    }
    wait("eight workers reported", &|state| state.2 == 8);
    // Their reports are taken in before this call is decided.
    mcp.quiet();
    // Nothing late: no stream, no interest, no hub, no marker, no attachment.
    let key = WorkspaceIdentity::discover_unattached(Some(&other), &other)
        .unwrap()
        .root_key;
    assert!(
        !auto
            .registry
            .try_lock()
            .unwrap()
            .event_hubs_for_tests()
            .contains(&key),
        "cancelled registrations left a hub"
    );
    let hub = auto.registry.try_lock().unwrap().event_hub(&key);
    assert_eq!(hub.subscribers_for_tests(), 0);
    assert_untouched(&auto, &other);
    // The slots are free again.
    let id = mcp.request("events/stream", arguments, true);
    let active = mcp.next();
    assert_eq!(active["method"], "notifications/events/active", "{active}");
    assert_eq!(
        active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        id
    );
    assert_eq!(hub.subscribers_for_tests(), 1);
}

/// A gate a test opens: the owner's next passes stop at it after sampling interest.
struct ReadGate {
    state: Arc<(std::sync::Mutex<(usize, bool)>, std::sync::Condvar)>,
}

impl ReadGate {
    /// Arm `auto`'s event owner: each pass with interest waits here until `release`.
    fn arm(auto: &Auto) -> Self {
        let state = Arc::new((std::sync::Mutex::new((0, false)), std::sync::Condvar::new()));
        let held = state.clone();
        auto.runtime
            .set_event_read_hook_for_tests(Some(Arc::new(move || {
                let (state, changed) = &*held;
                let mut state = state.lock().unwrap();
                state.0 += 1;
                changed.notify_all();
                while !state.1 {
                    state = changed.wait(state).unwrap();
                }
            })));
        Self { state }
    }

    /// Wait until a pass is held, sampled and not yet read.
    fn held(&self) {
        let (state, changed) = &*self.state;
        let state = state.lock().unwrap();
        let (state, timeout) = changed
            .wait_timeout_while(state, trellis::testing::HANG_BACKSTOP, |state| state.0 == 0)
            .unwrap();
        drop(state);
        assert!(!timeout.timed_out(), "no pass was held");
    }

    /// Disarm the hook, then let the held pass go on.
    fn release(self, auto: &Auto) {
        auto.runtime.set_event_read_hook_for_tests(None);
        let (state, changed) = &*self.state;
        state.lock().unwrap().1 = true;
        changed.notify_all();
    }
}

/// #1456 (qualifier d4c30098): a pass that sampled interest, then was held while the last
/// stream was cancelled, commits nothing when it resumes: the kind stays unobserved. Held
/// again while a new stream replaced the cancelled one, its reading is refused too, and the
/// new stream starts from a reading of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_reading_is_not_committed_after_the_last_stream_is_cancelled() {
    if !in_own_process("a_held_reading_is_not_committed_after_the_last_stream_is_cancelled") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    auto.approve(0);
    let mut mcp = Mcp::start(&auto);
    let hub = auto.hub();
    let stream = mcp.subscribe("evidence.fresh");
    trellis::testing::wait_until("the owner read the fresh evidence", || {
        auto.javascript_state() == Some("fresh")
    });

    // Cancelled while held.
    let gate = ReadGate::arm(&auto);
    auto.edit("function edited() { g(); }\nfunction g() {}\n");
    gate.held();
    let paused_at = auto.runtime.event_readings_for_tests();
    mcp.cancel(stream);
    mcp.quiet();
    assert_eq!(hub.subscribers_for_tests(), 0);
    assert_eq!(hub.language_states_for_tests(), None);
    let refused = hub.refused_for_tests();
    gate.release(&auto);
    trellis::testing::wait_until("the held pass finished", || {
        auto.runtime.event_readings_for_tests() > paused_at
    });
    assert_eq!(
        hub.refused_for_tests(),
        refused + 1,
        "the held reading was not refused"
    );
    assert_eq!(
        hub.language_states_for_tests(),
        None,
        "a late reading restored an unobserved kind"
    );

    // Replaced while held: a new stream opens before the held pass resumes.
    let stream = mcp.subscribe("evidence.fresh");
    trellis::testing::wait_until("the new stream's own reading", || {
        auto.javascript_state().is_some()
    });
    let gate = ReadGate::arm(&auto);
    auto.edit("function edited() { h(); }\nfunction h() {}\n");
    gate.held();
    let paused_at = auto.runtime.event_readings_for_tests();
    mcp.cancel(stream);
    mcp.subscribe("evidence.fresh");
    let refused = hub.refused_for_tests();
    gate.release(&auto);
    trellis::testing::wait_until("the held pass finished", || {
        auto.runtime.event_readings_for_tests() > paused_at
    });
    assert_eq!(
        hub.refused_for_tests(),
        refused + 1,
        "the held reading was not refused"
    );
    trellis::testing::wait_until("the replacement's own reading", || {
        auto.javascript_state().is_some()
    });
    assert_eq!(hub.subscribers_for_tests(), 1);
    // The replacement's baseline is its own reading: nothing is owed to it.
    mcp.quiet();
}

// --- Hook sessions: events for clients without MCP Events (#1463) ---

impl Auto {
    /// One `trellis events pending` poll of `session` on this checkout, as the daemon serves it.
    async fn poll(&self, session: &str) -> trellis::mcp::event_prompt::Poll {
        self.registry
            .lock()
            .await
            .hook_events_pending(session, &self.identity)
    }

    /// Poll until every kind has been read since `session` registered; nothing is pending.
    async fn poll_until_ready(&self, session: &str) {
        let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let poll = self.poll(session).await;
            assert!(poll.events.is_empty(), "{:?}", poll.events);
            if poll.ready {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "the owner never read");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Poll until something is pending, and return it.
    async fn poll_until_events(&self, session: &str) -> Vec<Value> {
        let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let poll = self.poll(session).await;
            if !poll.events.is_empty() {
                return poll.events;
            }
            assert!(std::time::Instant::now() < deadline, "no event arrived");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}

/// #1463: a hook session gets a producer's attention episode once, at the poll after the owner
/// read it, and its poll starts nothing: no run, no request, no approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_session_gets_attention_once_and_starts_nothing() {
    if !in_own_process("a_hook_session_gets_attention_once_and_starts_nothing") {
        return;
    }
    let auto = Auto::start((50, 0, 200));
    let requests = auto.accepted_requests();
    let first = auto.poll("session-a").await;
    assert!(first.registered && first.events.is_empty());
    assert_eq!(auto.hub().subscribers_for_tests(), 3, "one per kind");
    auto.poll_until_ready("session-a").await;
    auto.enable();
    auto.edit("function a() {}\n");
    let events = auto.poll_until_events("session-a").await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["name"], "producer.attention_needed");
    assert_eq!(events[0]["data"]["state"], "needsApproval");
    let printed = trellis::mcp::event_prompt::render(&events);
    let message = printed[0]["message"].as_str().unwrap();
    assert!(message.contains("need the owner's approval"), "{message}");
    assert!(!message.contains(STUB), "{message}");
    assert!(
        auto.poll("session-a").await.events.is_empty(),
        "delivered once"
    );
    assert_eq!(auto.auto_state(), "needsApproval");
    assert!(auto.auto_records().is_empty(), "a poll started a run");
    assert_eq!(
        auto.accepted_requests(),
        requests + 1,
        "only the edit's index"
    );
}

/// #1463: a session registers interest only: polling a checkout that no runtime serves
/// activates and attaches nothing. Sessions are kept per client and checkout, and the
/// daemon's lifecycle owner drops one an hour after its last poll, with its interest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_sessions_register_interest_only_and_expire_at_the_lifecycle_tick() {
    if !in_own_process("hook_sessions_register_interest_only_and_expire_at_the_lifecycle_tick") {
        return;
    }
    use trellis::mcp::event_prompt::SESSION_IDLE;
    let auto = Auto::start((50, 0, 200));
    let other_root = unmarked_checkout(&auto);
    let other = WorkspaceIdentity::discover_unattached(Some(&other_root), &other_root).unwrap();
    let start = std::time::Instant::now();
    let mut registry = auto.registry.lock().await;
    registry.set_clock_override_for_tests(start);
    assert!(registry.hook_events_pending("s", &auto.identity).registered);
    assert!(registry.hook_events_pending("s", &other).registered);
    assert!(!registry.hook_events_pending("s", &other).registered);
    assert_eq!(registry.hook_sessions_for_tests(), 2);
    assert!(
        registry.runtime(&other.root_key).is_none(),
        "a poll activated"
    );
    assert!(registry.event_hubs_for_tests().contains(&other.root_key));
    drop(registry);
    assert_untouched(&auto, &other_root);

    // Thirty minutes on, the launch checkout's session polls again; the other does not.
    let later = start + std::time::Duration::from_secs(30 * 60);
    let tick = |at: std::time::Instant| {
        let registry = auto.registry.clone();
        async move {
            let mut registry = registry.lock().await;
            registry.set_clock_override_for_tests(at);
            registry.advance(at).unwrap();
            registry.hook_sessions_for_tests()
        }
    };
    tick(later).await;
    auto.registry
        .lock()
        .await
        .hook_events_pending("s", &auto.identity);
    assert_eq!(tick(start + SESSION_IDLE).await, 1, "the idle one expired");
    assert!(
        !auto
            .registry
            .lock()
            .await
            .event_hubs_for_tests()
            .contains(&other.root_key),
        "its interest outlived it"
    );
    assert_eq!(auto.hub().subscribers_for_tests(), 3);
    // Polled past its expiry before any tick swept it, a session registers again at once.
    let expired = later + SESSION_IDLE;
    let mut registry = auto.registry.lock().await;
    registry.set_clock_override_for_tests(expired);
    let again = registry.hook_events_pending("s", &auto.identity);
    assert!(again.registered && again.events.is_empty());
    drop(registry);
    assert_eq!(auto.hub().subscribers_for_tests(), 3);
    assert_eq!(tick(expired + SESSION_IDLE).await, 0);
    assert_eq!(auto.hub().subscribers_for_tests(), 0);
}
