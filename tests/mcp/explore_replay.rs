#![cfg(feature = "test-support")]
//! Manual #1377 size replay, using the same published head across builds.
use crate::mcp_protocol::modern;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};
use trellis::daemon::registry::CheckoutRegistry;
use trellis::mcp::{OpenedWorkspace, catalog::ToolSet};
use trellis::store::{
    Store,
    topology::{TopologyRoots, WorkspaceIdentity},
};

#[derive(Deserialize)]
struct Replay {
    workspace: PathBuf,
    seed: PathBuf,
    state: PathBuf,
    runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    output: PathBuf,
    detail: Option<String>,
    /// Serve the calls as to a `--text-results` client (#1852).
    #[serde(default)]
    text_results: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "manual benchmark; see tests/fixtures/explore-replay/README.md"]
async fn explore_replay_hard_trace() {
    let config: Replay = serde_json::from_reader(
        File::open("target/explore-replay.json").expect("replay configuration"),
    )
    .unwrap();
    let identity = WorkspaceIdentity::discover(Some(&config.workspace), &config.workspace)
        .unwrap()
        .attach_marker()
        .unwrap();
    let seed =
        TopologyRoots::isolated_for_tests(config.seed.join("cache"), config.seed.join("data"));
    if !seed.index_db(&identity).exists() {
        publish_seed(&config.seed, &identity);
    }
    // Start each binary from its own copy of the same inactive seed, never a live DB.
    let seed_path = config.seed.canonicalize().unwrap();
    let state_parent = config.state.parent().unwrap().canonicalize().unwrap();
    assert!(!state_parent.starts_with(&seed_path));
    copy_seed(&config.seed, &config.state);
    let roots =
        TopologyRoots::isolated_for_tests(config.state.join("cache"), config.state.join("data"));
    let session = 1584;
    let mut registry = CheckoutRegistry::with_roots(roots);
    registry.attach_launch(session, &identity).unwrap();
    // Serve the valid prior head in both builds. Startup can otherwise publish
    // a new revision without changing the checkout. The sender releases the
    // worker after replay, including when a benchmark assertion unwinds.
    let (release, held) = mpsc::channel::<()>();
    let (entered, startup) = mpsc::channel();
    let held = Mutex::new(held);
    registry.set_next_startup_hook_for_tests(Arc::new(move || {
        entered.send(()).unwrap();
        let _ = held.lock().unwrap().recv();
    }));
    let runtime = registry.activate(&identity.root_key).unwrap();
    startup
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let (evidence, catching_up) = runtime.evidence_response().unwrap();
    assert!(catching_up);
    let pin = evidence.status().unwrap().revision;
    evidence.finish(()).unwrap();
    drop(evidence);
    let scheduler = runtime.browser_scheduler().unwrap();
    scheduler.architecture_hint();
    tokio::task::spawn_blocking(move || {
        scheduler.await_architecture_idle_for_tests();
        assert!(scheduler.architecture_core_for_tests(pin).is_some());
    })
    .await
    .unwrap();
    let registry = Arc::new(tokio::sync::Mutex::new(registry));

    assert!(!config.runs.is_empty());
    for run in config.runs {
        let selected = WorkspaceIdentity::discover(Some(&identity.root), &identity.root)
            .unwrap()
            .attach_marker()
            .unwrap();
        replay(&run, selected, registry.clone(), session, pin);
        let (evidence, _) = runtime.evidence_response().unwrap();
        assert_eq!(evidence.status().unwrap().revision, pin);
        evidence.finish(()).unwrap();
    }
    drop(release);
}

fn publish_seed(state: &Path, identity: &WorkspaceIdentity) {
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state, &identity.root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(identity.root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
        .publish_native(
            &graph,
            &capture,
            &native,
            &writer,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
}

fn copy_seed(source: &Path, destination: &Path) {
    fs::create_dir(destination).expect("replay state directory must be new");
    fs::set_permissions(destination, fs::metadata(source).unwrap().permissions()).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = destination.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_seed(&entry.path(), &target);
        } else {
            assert!(kind.is_file(), "unexpected seed entry: {:?}", entry.path());
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn replay(
    run: &Run,
    identity: WorkspaceIdentity,
    registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    session: u64,
    pin: trellis::model::IndexPin,
) {
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let opened = OpenedWorkspace::new(identity)
        .with_tool_set(ToolSet::Explore)
        .with_text_results(run.text_results)
        .with_call_workers_for_tests(Default::default());
    let handle = tokio::runtime::Handle::current();
    let thread = std::thread::spawn(move || {
        trellis::mcp::run_socket(opened, server, registry, session, handle)
    });

    let fixture: Value = serde_json::from_str(include_str!(
        "../fixtures/explore-replay/hard-20261210-explore-calls.json"
    ))
    .unwrap();
    let calls = fixture["calls"].as_array().unwrap();
    let mut output = BufWriter::new(File::create(&run.output).unwrap());
    let (mut bytes, mut maximum) = (0, 0);
    let mut failures = BTreeMap::<String, usize>::new();
    for (index, call) in calls.iter().enumerate() {
        let mut args = call["args"].clone();
        if let Some(detail) = &run.detail {
            args["detail"] = json!(detail);
        }
        let id = json!(index + 1);
        let request = modern(
            id.clone(),
            "tools/call",
            json!({"name":"trellis_explore","arguments":args}),
        );
        writeln!(client, "{request}").unwrap();
        let mut line = String::new();
        let len = reader.read_line(&mut line).unwrap();
        assert!(len <= 65_536 && line.ends_with('\n'), "call {id}");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id);
        let answer = &reply["result"]["structuredContent"];
        assert!(answer.is_object(), "call {id}: {reply}");
        let summary = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(summary.len() <= 512);
        if let Some(error) = answer.get("error") {
            let code = error["code"].as_str().unwrap();
            *failures.entry(code.to_owned()).or_default() += 1;
        } else {
            assert_eq!(answer["catchingUp"], true);
            assert_eq!(answer["basis"]["indexRevision"], pin.index_revision);
            assert_eq!(
                answer["basis"]["indexGeneration"],
                pin.index_generation.to_string()
            );
        }
        output.write_all(line.as_bytes()).unwrap();
        bytes += len;
        maximum = maximum.max(len);
    }
    output.flush().unwrap();
    client.shutdown(std::net::Shutdown::Both).unwrap();
    drop(reader);
    thread.join().unwrap().unwrap();
    println!(
        "detail={:?}, basis={pin:?}, calls={}, failures={failures:?}, bytes={bytes}, mean={:.2}, max={maximum}",
        run.detail,
        calls.len(),
        bytes as f64 / calls.len() as f64
    );
}
