use super::*;
use crate::store::MetricsDocumentStage;
use crate::store::selected_read_once_tests::published_store;
use std::sync::{Arc, mpsc};

/// Run one metrics revision with these overrides; return it and what it held.
fn metrics_with(
    store: &Store,
    workers: usize,
    fetch_bytes: u64,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> (Result<MetricsPayload>, MetricsFetchTrace) {
    METRICS_TEST_PLAN.set(Some(MetricsTestPlan {
        workers,
        fetch_bytes,
    }));
    METRICS_FETCH_TRACE.take();
    let result = store
        .evidence_response()
        .unwrap()
        .metrics_at(&MetricsOptions::default(), check);
    METRICS_TEST_PLAN.set(None);
    (result, METRICS_FETCH_TRACE.take())
}

/// Hold `held`'s work at its start until `other` reaches `stage`.
fn hold_until(store: &Store, held: &'static str, other: &'static str, stage: MetricsDocumentStage) {
    let (reached_tx, reached_rx) = mpsc::channel::<()>();
    let reached_rx = Mutex::new(reached_rx);
    store.set_metrics_document_hook(move |path, at| {
        if path == held && at == MetricsDocumentStage::Start {
            reached_rx
                .lock()
                .unwrap()
                .recv_timeout(crate::testing::HANG_BACKSTOP)
                .unwrap_or_else(|_| panic!("{other} reached {stage:?} while {held} was held"));
        } else if path == other && at == stage {
            let _ = reached_tx.send(());
        }
    });
}

#[test]
fn metrics_documents_are_computed_concurrently() {
    let (_state, _root, store) = published_store(3);
    hold_until(&store, "f0.js", "f1.js", MetricsDocumentStage::Start);
    let (payload, _) = metrics_with(&store, 3, u64::MAX, &mut || Ok(()));
    let payload = payload.unwrap();
    let files: Vec<&str> = payload.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["f0.js", "f1.js", "f2.js"]);
}

#[test]
fn a_check_failure_on_a_worker_is_the_typed_result() {
    let (_state, _root, store) = published_store(3);
    let expired = Arc::new(AtomicBool::new(false));
    let set = expired.clone();
    store.set_metrics_document_hook(move |path, at| {
        if path == "f1.js" && at == MetricsDocumentStage::Start {
            set.store(true, Ordering::Release);
        }
    });
    let (result, _) = metrics_with(&store, 3, u64::MAX, &mut || {
        if expired.load(Ordering::Acquire) {
            anyhow::bail!("deadline_exceeded");
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err().to_string(), "deadline_exceeded");
}

#[test]
fn a_document_over_the_read_ahead_budget_is_held_alone() {
    let (_state, _root, store) = published_store(6);
    // Every document is larger than the whole budget.
    let (payload, trace) = metrics_with(&store, 3, 1, &mut || Ok(()));
    assert_eq!(payload.unwrap().files.len(), 6);
    assert_eq!(trace.max_resident_documents, 1, "{trace:?}");
}

#[test]
fn read_ahead_counts_one_carried_document_at_a_chunk_boundary() {
    let (_state, _root, store) = published_store(12);
    let (_, unbounded) = metrics_with(&store, 3, u64::MAX, &mut || Ok(()));
    let largest = *unbounded.charges.iter().max().unwrap();
    // Each chunk fits one fixture document; fetching the next one crosses
    // its boundary while both pending and current chunks are still held.
    let budget = largest * 2;
    let (payload, trace) = metrics_with(&store, 3, budget, &mut || Ok(()));
    assert_eq!(payload.unwrap().files.len(), 12);
    let boundary = trace
        .boundaries
        .iter()
        .find(|&&(pending, current, carried)| pending > 0 && current > 0 && carried > 0)
        .expect("lookahead crosses a chunk boundary before pending acceptance");
    assert!(boundary.0 + boundary.1 <= budget, "{trace:?}");
    assert!(boundary.2 <= largest, "{trace:?}");
    assert!(
        boundary.0 + boundary.1 + boundary.2 > budget,
        "the carried document crosses the two-chunk budget: {trace:?}"
    );
    assert!(
        trace.max_resident_bytes >= boundary.0 + boundary.1 + boundary.2,
        "peak includes pending + current + carried: {trace:?}"
    );
    assert!(trace.max_resident_bytes <= budget + largest, "{trace:?}");
    assert!(trace.max_resident_documents >= 3, "{trace:?}");
}

fn ranked_with(
    store: &Store,
    workers: usize,
    fetch_bytes: u64,
    check: &mut (impl FnMut() -> Result<()> + Send),
) -> (
    Result<crate::metrics_ranked::RankedMetricsPayload>,
    MetricsFetchTrace,
) {
    use crate::metrics_ranked::{RankedMetric, RankedMetricsOptions};
    METRICS_TEST_PLAN.set(Some(MetricsTestPlan {
        workers,
        fetch_bytes,
    }));
    METRICS_FETCH_TRACE.take();
    let result = store
        .evidence_response()
        .unwrap()
        .ranked_metrics_at(&RankedMetricsOptions::new(RankedMetric::Cognitive), check);
    METRICS_TEST_PLAN.set(None);
    (result, METRICS_FETCH_TRACE.take())
}

#[test]
fn ranked_metrics_parallel_worker_equivalence_and_order() {
    let (_state, _root, store) = published_store(3);
    let (serial, _) = ranked_with(&store, 1, u64::MAX, &mut || Ok(()));
    hold_until(&store, "f0.js", "f1.js", MetricsDocumentStage::Start);
    let (parallel, _) = ranked_with(&store, 3, u64::MAX, &mut || Ok(()));
    assert_eq!(
        serde_json::to_value(serial.unwrap()).unwrap(),
        serde_json::to_value(parallel.unwrap()).unwrap()
    );
}

#[test]
fn ranked_metrics_worker_preserves_cancellation() {
    let (_state, _root, store) = published_store(3);
    let stopped = Arc::new(AtomicBool::new(false));
    let set = stopped.clone();
    store.set_metrics_document_hook(move |path, stage| {
        if path == "f1.js" && stage == MetricsDocumentStage::Start {
            set.store(true, Ordering::Release);
        }
    });
    let (result, _) = ranked_with(&store, 3, u64::MAX, &mut || {
        anyhow::ensure!(
            !stopped.load(Ordering::Acquire),
            "deadline_exceeded: ranked worker"
        );
        Ok(())
    });
    assert_eq!(
        result.unwrap_err().to_string(),
        "deadline_exceeded: ranked worker"
    );
}

#[test]
fn ranked_metrics_bounded_read_ahead() {
    let (_state, _root, store) = published_store(12);
    let (_, unbounded) = ranked_with(&store, 3, u64::MAX, &mut || Ok(()));
    let largest = *unbounded.charges.iter().max().unwrap();
    let budget = largest * 2;
    let (payload, trace) = ranked_with(&store, 3, budget, &mut || Ok(()));
    assert_eq!(payload.unwrap().eligible_count, 12);
    assert!(
        trace
            .boundaries
            .iter()
            .any(|&(pending, current, carried)| pending > 0 && current > 0 && carried > 0)
    );
    assert!(trace.max_resident_bytes <= budget + largest, "{trace:?}");
    let (payload, trace) = ranked_with(&store, 3, 1, &mut || Ok(()));
    assert_eq!(payload.unwrap().eligible_count, 12);
    assert_eq!(trace.max_resident_documents, 1);
}

#[test]
fn metrics_consumers_stop_at_first_manifest_failure() {
    for ranked in [false, true] {
        let (state, _root, store) = published_store(3);
        let index = std::fs::read_dir(state.path().join("cache/indexes"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.is_dir())
            .unwrap()
            .join("index.db");
        let db = rusqlite::Connection::open(index).unwrap();
        db.execute(
            "UPDATE document_versions SET source_bytes=zeroblob(byte_length) WHERE path IN ('f1.js','f2.js')",
            [],
        ).unwrap();
        drop(db);
        let started = Arc::new(Mutex::new(Vec::new()));
        let seen = started.clone();
        store.set_metrics_document_hook(move |path, stage| {
            if stage == MetricsDocumentStage::Start {
                seen.lock().unwrap().push(path.to_owned());
            }
        });
        let failure = if ranked {
            ranked_with(&store, 3, u64::MAX, &mut || Ok(()))
                .0
                .unwrap_err()
        } else {
            metrics_with(&store, 3, u64::MAX, &mut || Ok(()))
                .0
                .unwrap_err()
        };
        assert!(
            failure.to_string().contains("incompatible_index"),
            "{failure:#}"
        );
        assert_eq!(*started.lock().unwrap(), ["f0.js"]);
        assert_eq!(
            store.metrics_memo.lock().unwrap().len(),
            1,
            "only the preceding document was accepted"
        );
        assert!(store.recovery_pending_for_tests());
    }
}
