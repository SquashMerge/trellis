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
    // The finished index started an architecture build. A unit that meets its read is deferred.
    state.await_architecture_idle_for_tests();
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

/// What a failed assertion reports: units that made progress, deferrals, and how many of those
/// met another connection's lock. `TRELLIS_INDEX_DIAGNOSTICS=1` also prints each deferral's reason.
fn seen(state: &DaemonState) -> String {
    let stats = state.maintenance_telemetry.lock().unwrap();
    format!(
        "units {}, deferred {}, busy {}",
        stats.successful_units, stats.preemptions, stats.busy_attempts
    )
}

#[test]
fn one_worker_iteration_releases_a_revision_in_several_units() {
    let (_tmp, store, state, _options) = with_a_due_revision();
    state.run_maintenance_units(None);
    assert_eq!(released(&store), 1, "{}", seen(&state));
    assert!(units(&state) > 1, "{}", seen(&state));
}

#[test]
fn a_due_catch_up_ends_the_run_after_the_unit_in_flight() {
    let (_tmp, store, state, _options) = with_a_due_revision();
    state.run_maintenance_units(Some(state.worker_now()));
    assert_eq!(
        (units(&state), released(&store)),
        (1, 0),
        "{}",
        seen(&state)
    );
}

#[test]
fn accepted_work_or_a_stop_ends_the_run() {
    let accept: [fn(&Store, &DaemonState, &IndexOptions); 4] = [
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
        |_, state, _| state.request_stop(),
    ];
    for (case, accept) in accept.into_iter().enumerate() {
        let (_tmp, store, state, options) = with_a_due_revision();
        assert_eq!(
            state.run_maintenance_unit(),
            crate::store::MaintenanceOutcome::Progress,
            "case {case}: {}",
            seen(&state)
        );
        // It arrives while the next unit starts.
        let (hooked, hooked_store) = (Arc::downgrade(&state), store.clone());
        *state.maintenance_hook.lock().unwrap() = Some(Box::new(move || {
            accept(&hooked_store, &hooked.upgrade().unwrap(), &options);
        }));
        state.run_maintenance_units(None);
        assert_eq!(
            (units(&state), released(&store)),
            (1, 0),
            "case {case}: {}",
            seen(&state)
        );
    }
}

/// A wait starts when retention became due, also if that happened during the turn, and a
/// deferral moves only the due time.
#[test]
fn the_wait_starts_when_retention_became_due() {
    let (_tmp, _store, state, _options) = serving_queue_watch_fixture();
    let now = Instant::now();
    *state.test_worker_now.lock().unwrap() = Some(now);
    let mut waiting = None;
    *state.retention_last_run.lock().unwrap() = Instant::now() + MAINTENANCE_MAX_WAIT;
    state.note_retention_due(&mut waiting);
    assert_eq!(waiting, None, "not due yet");
    let late = Duration::from_secs(180);
    *state.retention_last_run.lock().unwrap() = Instant::now() - MAINTENANCE_INTERVAL - late;
    state.note_retention_due(&mut waiting);
    let since = waiting.unwrap();
    assert!(now.duration_since(since) >= late);
    state.make_maintenance_due();
    state.note_retention_due(&mut waiting);
    assert_eq!(waiting, Some(since), "a later due time keeps the wait");
}

/// The hourly GC follows a retention unit. Its failure is reported, and the unit still counts.
#[test]
fn a_failed_gc_keeps_the_outcome_of_the_retention_unit() {
    use crate::store::MaintenanceOutcome;
    let (tmp, _store, state, _options) = with_a_due_revision();
    // A malformed schedule stamp fails every GC pass.
    std::fs::write(tmp.path().join("state/cache/gc-last-run"), "malformed").unwrap();
    let unit_with_gc = || {
        state.make_maintenance_due();
        *state.gc_last_check.lock().unwrap() = Instant::now() - Duration::from_secs(3600);
        *state.maintenance_error_limiter.lock().unwrap() = Default::default();
        let outcome = state.run_maintenance_unit();
        let reported = state.maintenance_error_limiter.lock().unwrap().last_notice;
        assert!(reported.is_some(), "the failed GC is reported");
        outcome
    };
    assert_eq!(
        unit_with_gc(),
        MaintenanceOutcome::Progress,
        "{}",
        seen(&state)
    );
    while state.run_maintenance_units(None) != MaintenanceOutcome::Idle {}
    assert_eq!(unit_with_gc(), MaintenanceOutcome::Idle, "{}", seen(&state));
}
