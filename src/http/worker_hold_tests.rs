//! #1486: the test-support worker hold covers a whole worker iteration.
use super::*;
use crate::daemon::registry::{CheckoutRegistry, CheckoutRuntime};
use crate::store::topology::{TopologyRoots, WorkspaceIdentity};
use std::sync::mpsc::{Receiver, sync_channel};

struct Checkout {
    _tmp: tempfile::TempDir,
    root: std::path::PathBuf,
    registry: CheckoutRegistry,
    identity: WorkspaceIdentity,
}

fn checkout() -> Checkout {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.js"), "function a() {}\n").unwrap();
    let roots = TopologyRoots::isolated_for_tests(
        tmp.path().join("state/cache"),
        tmp.path().join("state/data"),
    );
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let mut registry = CheckoutRegistry::with_roots(roots);
    registry.attach_launch(1, &identity).unwrap();
    Checkout {
        _tmp: tmp,
        root,
        registry,
        identity,
    }
}

async fn entered(rx: Receiver<()>, what: &str) {
    tokio::time::timeout(
        crate::testing::HANG_BACKSTOP,
        tokio::task::spawn_blocking(move || rx.recv()),
    )
    .await
    .unwrap_or_else(|_| panic!("{what} not reached"))
    .unwrap()
    .unwrap();
}

async fn ready(runtime: &Arc<CheckoutRuntime>) {
    runtime
        .settled_for_tests(None)
        .await
        .unwrap_or_else(|error| panic!("H did not finish: {error}"));
}

/// The readiness wait does not cover the retention pass that follows startup
/// reconciliation (#1389). A hold taken while that unit runs must wait for it:
/// a held worker writes nothing, so a test may publish under the hold.
#[tokio::test]
async fn the_hold_waits_for_the_retention_unit_in_flight() {
    let mut fixture = checkout();
    // Hold startup so the retention hook is installed before the release pass
    // that follows it can begin.
    let (startup_tx, startup_rx) = sync_channel(1);
    let (resume_startup_tx, resume_startup_rx) = sync_channel::<()>(1);
    let resume_startup_rx = Mutex::new(resume_startup_rx);
    fixture
        .registry
        .set_next_startup_hook_for_tests(Arc::new(move || {
            let _ = startup_tx.try_send(());
            let _ = resume_startup_rx.lock().unwrap().recv();
        }));
    let runtime = fixture
        .registry
        .activate(&fixture.identity.root_key)
        .unwrap();
    entered(startup_rx, "startup reconciliation hook").await;
    let state = runtime.browser_scheduler().unwrap();
    let (unit_tx, unit_rx) = sync_channel(1);
    let (resume_unit_tx, resume_unit_rx) = sync_channel::<()>(1);
    state.on_next_maintenance_unit_for_tests(move || {
        unit_tx.send(()).unwrap();
        let _ = resume_unit_rx.recv();
    });
    resume_startup_tx.send(()).unwrap();
    entered(unit_rx, "retention unit hook").await;
    ready(&runtime).await;

    // The worker is inside the retention unit, after its step has ended.
    assert!(
        matches!(
            state.worker_hold.try_write(),
            Err(std::sync::TryLockError::WouldBlock)
        ),
        "the worker hold was granted while a retention unit was running"
    );
    resume_unit_tx.send(()).unwrap();
    // Once that iteration ends, the hold is granted.
    let holder = state.clone();
    tokio::time::timeout(
        crate::testing::HANG_BACKSTOP,
        tokio::task::spawn_blocking(move || drop(holder.hold_worker_for_tests())),
    )
    .await
    .expect("the hold was not granted after the retention unit ended")
    .unwrap();
}

/// A test that panics while it holds the worker has already failed. Its
/// poisoned hold must not make every later worker iteration panic.
#[tokio::test]
async fn a_hold_poisoned_by_a_panicking_test_does_not_stop_the_worker() {
    let mut fixture = checkout();
    let runtime = fixture
        .registry
        .activate(&fixture.identity.root_key)
        .unwrap();
    ready(&runtime).await;
    let state = runtime.browser_scheduler().unwrap();
    let holder = state.clone();
    let panicked = std::thread::spawn(move || {
        let _held = holder.hold_worker_for_tests();
        panic!("a test failed while holding the worker");
    })
    .join();
    assert!(panicked.is_err());
    assert!(state.worker_hold.is_poisoned());

    // The worker still drains accepted FIFO work.
    let options = IndexOptions::new(fixture.root.clone());
    let indexer = runtime.clone();
    let done = tokio::time::timeout(
        crate::testing::HANG_BACKSTOP,
        tokio::task::spawn_blocking(move || indexer.cli_index(&options)),
    )
    .await
    .expect("the worker stopped after a poisoned hold")
    .unwrap()
    .unwrap();
    assert!(!done["publishedRevision"].is_null(), "{done}");
    // A later hold is still granted.
    let holder = state.clone();
    tokio::task::spawn_blocking(move || drop(holder.hold_worker_for_tests()))
        .await
        .unwrap();
}
