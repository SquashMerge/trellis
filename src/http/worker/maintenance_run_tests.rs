//! #2109: retention units follow one another within one worker iteration.
use super::*;
use crate::http::exceptional_recovery_tests::serving_queue_watch_fixture;
use crate::store::Store;

fn released(store: &Store) -> i64 {
    store
        .with_index_sql_for_tests(|db| {
            Ok(db.query_row(
                "SELECT count(*) FROM native_revision_supersessions WHERE state='released'",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap()
}

/// A checkout with one revision past its grace, whose release takes several units.
fn with_a_due_revision() -> (tempfile::TempDir, Store, Arc<DaemonState>, IndexOptions) {
    let (tmp, store, state, options) = serving_queue_watch_fixture();
    store.set_retention_clock_for_tests(1_000, 0);
    std::fs::write(options.workspace_root.join("a.js"), "function b() {}\n").unwrap();
    store.enqueue_request(&options, None).unwrap();
    state.worker_step().unwrap();
    state.worker_step().unwrap();
    store.set_retention_clock_for_tests(10_000, 9_000);
    // One chunk per unit.
    store.set_maintenance_unit_budget_for_tests(Duration::ZERO);
    state.next_wake();
    state.inbox.wait(Some(Instant::now()));
    state.make_maintenance_due();
    assert!(state.maintenance_ready());
    assert_eq!(released(&store), 0);
    (tmp, store, state, options)
}

fn units(state: &DaemonState) -> u64 {
    state.maintenance_telemetry.lock().unwrap().successful_units
}

#[test]
fn one_worker_iteration_releases_a_revision_in_several_units() {
    let (_tmp, store, state, _options) = with_a_due_revision();
    state.run_maintenance_units(None);
    assert_eq!(released(&store), 1);
    assert!(units(&state) > 1, "{}", units(&state));
}

#[test]
fn a_due_catch_up_ends_the_run_after_the_unit_in_flight() {
    let (_tmp, store, state, _options) = with_a_due_revision();
    state.run_maintenance_units(Some(state.worker_now()));
    assert_eq!((units(&state), released(&store)), (1, 0));
}

#[test]
fn a_stop_ends_the_run_after_the_unit_in_flight() {
    let (_tmp, store, state, _options) = with_a_due_revision();
    let hooked = Arc::downgrade(&state);
    *state.maintenance_hook.lock().unwrap() = Some(Box::new(move || {
        hooked.upgrade().unwrap().request_stop();
    }));
    state.run_maintenance_units(None);
    assert_eq!((units(&state), released(&store)), (1, 0));
}

#[test]
fn accepted_work_ends_the_run() {
    let accept: [fn(&Store, &DaemonState, &IndexOptions); 3] = [
        // A request, through a Store that wakes no worker.
        |store, _, options| {
            store.enqueue_request(options, None).unwrap();
        },
        // An edit.
        |_, state, options| {
            let guard = state.watcher_work.lock().unwrap();
            let watcher = &guard.as_ref().unwrap().1;
            state.publish_watch_status(watcher, options);
            watcher.submit_watch_event_for_tests(Ok(notify::Event::new(
                notify::EventKind::Modify(notify::event::ModifyKind::Any),
            )
            .add_path(options.workspace_root.join("a.js"))));
        },
        |_, state, _| state.inbox.wake(WakeSource::Request),
    ];
    for (case, accept) in accept.into_iter().enumerate() {
        let (_tmp, store, state, options) = with_a_due_revision();
        assert!(state.run_maintenance_unit());
        // It arrives while the next unit starts.
        let (hooked, hooked_store) = (Arc::downgrade(&state), store.clone());
        *state.maintenance_hook.lock().unwrap() = Some(Box::new(move || {
            accept(&hooked_store, &hooked.upgrade().unwrap(), &options);
        }));
        state.run_maintenance_units(None);
        assert_eq!((units(&state), released(&store)), (1, 0), "case {case}");
    }
}
