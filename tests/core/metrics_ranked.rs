#![cfg(feature = "test-support")]
use std::{
    fs,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    metrics_ranked::{RankedMetric, RankedMetricsOptions},
    model::IndexPin,
    store::Store,
};

fn fixture(sources: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in sources {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let store =
        trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root.path()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.path().into()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let pin = store
        .publish_native(
            &graph,
            &capture,
            &native,
            &store.publication_for_tests().unwrap(),
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    (state, root, store, pin)
}

#[test]
fn metrics_ranked_threshold_counts_pages() {
    let (_state, _root, store, pin) = fixture(&[(
        "a.js",
        "function zero() {}\nfunction one(a) {}\nfunction two(a,b) {}\n",
    )]);
    let response = store.evidence_response().unwrap();
    let mut options = RankedMetricsOptions::new(RankedMetric::Parameters);
    options.min = Some(1);
    options.limit = 1;
    let first = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!(first.eligible_count, 3);
    assert_eq!(first.crossing_count, 2, "threshold includes equality");
    assert_eq!(first.declarations[0].value, 2);
    assert_eq!(first.page.next_offset, Some(1));
    options.offset = 1;
    assert!(options.validate().is_err(), "continuation requires a pin");
    options.pin = Some(pin);
    let second = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!(second.declarations[0].value, 1);
    assert_eq!(second.page.total, 2);
    assert_eq!(second.page.next_offset, None);
    options.offset = 2;
    assert!(
        response
            .ranked_metrics_at(&options, &mut || Ok(()))
            .unwrap()
            .declarations
            .is_empty()
    );
    options.offset = 3;
    assert!(
        response
            .ranked_metrics_at(&options, &mut || Ok(()))
            .unwrap_err()
            .to_string()
            .starts_with("range_too_large")
    );
    options.offset = 0;
    options.min = None;
    options.limit = 20;
    let all = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!(all.crossing_count, 3);
    assert_eq!(all.declarations.last().unwrap().value, 0);
    options.min = Some(99);
    let none = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!((none.eligible_count, none.crossing_count), (3, 0));
    assert_eq!(none.page.next_offset, None);
}

#[test]
fn metrics_ranked_scopes() {
    let (_state, _root, store, pin) = fixture(&[
        ("src/a.js", "function a() {}"),
        ("src/deep/b.js", "function b() {}"),
        ("src-sibling/c.js", "function c() {}"),
        ("zero/empty.js", "// empty"),
    ]);
    let response = store.evidence_response().unwrap();
    let mut options = RankedMetricsOptions::new(RankedMetric::Loc);
    options.pin = Some(pin);
    let all = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!(all.eligible_count, 3);
    assert_eq!(all.index_generation, pin.index_generation.to_string());
    assert_eq!(all.index_revision, pin.index_revision);
    options.scope = "directory".into();
    options.source_set_id = Some(all.declarations[0].source_set_id.clone());
    for (path, count) in [("", 3), ("src", 2), ("src/deep", 1), ("zero", 0)] {
        options.path = Some(path.into());
        let result = response
            .ranked_metrics_at(&options, &mut || Ok(()))
            .unwrap();
        assert_eq!(result.eligible_count, count, "{path}");
        assert_eq!(result.path.as_deref(), Some(path));
    }
    options.path = Some("missing".into());
    assert!(
        response
            .ranked_metrics_at(&options, &mut || Ok(()))
            .unwrap_err()
            .to_string()
            .starts_with("not_found")
    );
}

#[test]
fn metrics_ranked_scores_and_population() {
    use trellis::metrics_read::MetricsOptions;
    let (_state, _root, store, _) = fixture(&[
        (
            "a.js",
            "class C {\n constructor(x) { this.x = x; }\n method(x) {\n // physical line\n if (x) return x;\n return 0;\n }\n}\nfunction zero() {}\nconst callback = x => { if (x) return x; return 0; };\nconst value = 3;\n",
        ),
        (
            "roles.rs",
            "fn production() {}\n#[cfg(test)]\nmod tests { fn check(x: bool) { if x {} } }\n",
        ),
        (
            "Example.java",
            "class Example { Example(int x) {} int method() { return 0; } }",
        ),
        ("web/vendor/vendor.js", "function vendor() {}"),
        ("tests/fixtures/fixture.js", "function fixture() {}"),
    ]);
    let response = store.evidence_response().unwrap();
    let mut options = RankedMetricsOptions::new(RankedMetric::Cognitive);
    let population = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    let ordinary = response
        .metrics_at(&MetricsOptions::default(), &mut || Ok(()))
        .unwrap();
    assert_eq!(
        population.eligible_count as usize,
        ordinary
            .files
            .iter()
            .map(|file| file.declaration_count)
            .sum::<usize>()
    );
    for path in ["web/vendor/vendor.js", "tests/fixtures/fixture.js"] {
        assert!(population.declarations.iter().any(|row| row.path == path));
    }
    assert!(
        population
            .declarations
            .iter()
            .any(|row| row.kind == "constructor")
    );
    assert!(
        population
            .declarations
            .iter()
            .any(|row| row.kind == "method")
    );
    assert!(
        population
            .declarations
            .iter()
            .any(|row| row.kind == "anonymousFunction" && row.name.is_none())
    );
    assert!(
        population
            .declarations
            .iter()
            .all(|row| trellis::metrics::callable(&row.kind))
    );
    for metric in [
        RankedMetric::Cognitive,
        RankedMetric::Cyclomatic,
        RankedMetric::Loc,
        RankedMetric::Parameters,
    ] {
        options.metric = metric;
        let ranked = response
            .ranked_metrics_at(&options, &mut || Ok(()))
            .unwrap();
        for row in ranked.declarations {
            let ordinary = response
                .metrics_at(
                    &MetricsOptions {
                        scope: "file".into(),
                        source_set_id: Some(row.source_set_id.clone()),
                        language: Some(row.language.clone()),
                        path: Some(row.path.clone()),
                        ..Default::default()
                    },
                    &mut || Ok(()),
                )
                .unwrap();
            let measured = ordinary
                .declarations
                .iter()
                .find(|candidate| candidate.sid == row.sid)
                .unwrap();
            assert_eq!(
                measured.metrics[metric.as_str()].as_u64(),
                Some(row.value as u64)
            );
            assert_eq!(measured.range, row.range);
            assert_eq!(measured.role, row.role);
        }
    }
    let mut role_total = 0;
    for role in ["production", "test"] {
        options.role = role.into();
        let selected = response
            .ranked_metrics_at(&options, &mut || Ok(()))
            .unwrap();
        assert!(selected.eligible_count > 0);
        role_total += selected.eligible_count;
        assert!(
            selected
                .declarations
                .iter()
                .all(|row| serde_json::to_value(row.role).unwrap() == role)
        );
    }
    assert_eq!(role_total, population.eligible_count);
}

#[test]
fn metrics_ranked_ordering() {
    let (_state, _root, store, _) = fixture(&[
        ("b.js", "function b() {}"),
        ("a.js", "function a() {}\nfunction z() {}"),
    ]);
    let response = store.evidence_response().unwrap();
    for metric in [
        RankedMetric::Cognitive,
        RankedMetric::Cyclomatic,
        RankedMetric::Loc,
        RankedMetric::Parameters,
    ] {
        let result = response
            .ranked_metrics_at(&RankedMetricsOptions::new(metric), &mut || Ok(()))
            .unwrap();
        assert_eq!(
            result
                .declarations
                .iter()
                .map(|row| row.name.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["a", "z", "b"]
        );
    }
}

#[test]
fn metrics_ranked_partial_files() {
    let (_state, _root, store, _) = fixture(&[
        (
            "a.js",
            "function measured(x) { if (x) return 1; }\nfunction broken( {\n",
        ),
        ("b.js", "function clean() {}"),
    ]);
    let response = store.evidence_response().unwrap();
    let mut options = RankedMetricsOptions::new(RankedMetric::Cognitive);
    let all = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!(all.partial_files.len(), 1);
    assert_eq!(all.partial_files[0].path, "a.js");
    assert!(
        all.declarations
            .iter()
            .any(|row| row.name.as_deref() == Some("measured"))
    );
    options.min = Some(999);
    options.role = "test".into();
    let empty = response
        .ranked_metrics_at(&options, &mut || Ok(()))
        .unwrap();
    assert_eq!(empty.eligible_count, 0);
    assert_eq!(empty.partial_files, all.partial_files);
}

#[test]
fn metrics_ranked_corruption_is_atomic() {
    let (state, _root, store, _) =
        fixture(&[("a.js", "function a() {}"), ("b.js", "function b() {}")]);
    let index = fs::read_dir(state.path().join("cache/indexes"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap()
        .join("index.db");
    let db = rusqlite::Connection::open(index).unwrap();
    db.execute(
        "UPDATE document_versions SET source_bytes=zeroblob(byte_length) WHERE path='b.js'",
        [],
    )
    .unwrap();
    drop(db);
    let response = store.evidence_response().unwrap();
    let failure = response
        .ranked_metrics_at(
            &RankedMetricsOptions::new(RankedMetric::Loc),
            &mut || Ok(()),
        )
        .unwrap_err();
    assert!(
        failure.to_string().contains("incompatible_index"),
        "{failure:#}"
    );
    assert!(store.recovery_pending_for_tests());
}

#[test]
fn metrics_ranked_validation() {
    let valid = RankedMetricsOptions::new(RankedMetric::Loc);
    assert!(valid.validate().is_ok());
    for limit in [0, 51, u64::MAX] {
        let mut options = valid.clone();
        options.limit = limit;
        assert!(options.validate().is_err());
    }
    for scope in ["file", "declaration", "app", ""] {
        let mut options = valid.clone();
        options.scope = scope.into();
        assert!(options.validate().is_err());
    }
    for role in ["", "unknown"] {
        let mut options = valid.clone();
        options.role = role.into();
        assert!(options.validate().is_err());
    }
    let mut options = valid.clone();
    options.min = Some(trellis::metrics_ranked::MAX_UINT + 1);
    assert!(options.validate().is_err());
    options = valid.clone();
    options.offset = trellis::metrics_ranked::MAX_UINT + 1;
    assert!(options.validate().is_err());
    options = valid.clone();
    options.path = Some("src".into());
    assert!(options.validate().is_err());
    options = valid;
    options.app = Some(String::new());
    assert!(options.validate().is_err());
    assert!("other".parse::<RankedMetric>().is_err());
}

#[test]
fn metrics_ranked_prepared_equivalence() {
    let (_state, root, store, _) = fixture(&[
        ("a.js", "function a(x) { if (x) return 1; return 0; }"),
        ("b.js", "function b() {}"),
        ("c.js", "function c() {}"),
    ]);
    let base = store.architecture_build_for_tests(None, None).unwrap();
    fs::write(
        root.path().join("a.js"),
        "function a(x,y) { if (x) { if (y) return 2; } return 0; }",
    )
    .unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.path().into()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    store
        .publish_native(
            &graph,
            &capture,
            &native,
            &store.publication_for_tests().unwrap(),
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    let incremental = store
        .architecture_build_for_tests(Some(&base.core), None)
        .unwrap();
    assert!(format!("{:?}", incremental.path).starts_with("Incremental"));
    let full = store.architecture_build_for_tests(None, None).unwrap();
    let canonical = full.core.canonical().unwrap();
    assert_eq!(incremental.core.canonical().unwrap(), canonical);
    let response = store.evidence_response().unwrap();
    for metric in [
        RankedMetric::Cognitive,
        RankedMetric::Cyclomatic,
        RankedMetric::Loc,
        RankedMetric::Parameters,
    ] {
        let ranked = response
            .ranked_metrics_at(&RankedMetricsOptions::new(metric), &mut || Ok(()))
            .unwrap();
        let measured: Vec<_> = canonical["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|document| document[1].as_array().unwrap())
            .collect();
        assert_eq!(ranked.eligible_count as usize, measured.len());
        for row in ranked.declarations {
            let prepared = measured
                .iter()
                .find(|candidate| candidate["sid"] == row.sid)
                .unwrap();
            assert_eq!(
                prepared["metrics"][metric.as_str()].as_u64(),
                Some(row.value as u64)
            );
            assert_eq!(prepared["name"], serde_json::json!(row.name));
            assert_eq!(prepared["kind"], row.kind);
            assert_eq!(prepared["role"], serde_json::json!(row.role));
        }
    }
}
