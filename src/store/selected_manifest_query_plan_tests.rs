use super::*;

#[test]
fn selected_capture_and_reconcile_use_the_revision_index() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    for (label, sql) in [
        ("capture", SELECTED_CAPTURE_SNAPSHOT_SQL),
        ("reconcile", SELECTED_RECONCILE_FILES_SQL),
    ] {
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .any(|step| step.starts_with("SEARCH d USING INDEX ")
                    && step.contains("(revision_id=?)")),
            "{label} must use the selected manifest index: {plan:?}"
        );
        assert!(
            plan.iter().any(|step| step.starts_with("SCALAR SUBQUERY")),
            "{label} must be anchored to singleton-selected metadata: {plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.starts_with("SCAN d")),
            "{label} scanned historical manifests: {plan:?}"
        );
    }
}

/// Raw cleanup reaches a proof only through a capture no selection names, so a step over
/// retained batches reads none of their proofs (#567).
#[test]
fn raw_proof_release_starts_from_unselected_captures() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    let plan: Vec<String> = db
        .prepare(&format!("EXPLAIN QUERY PLAN {RAW_PROOF_RELEASE_SQL}"))
        .unwrap()
        .query_map([], |row| row.get(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let position = |prefix: &str| plan.iter().position(|step| step.starts_with(prefix));
    assert!(position("SCAN c").is_some(), "{plan:?}");
    assert!(position("SCAN p").is_none(), "{plan:?}");
    assert!(
        position("SEARCH s").unwrap() < position("SEARCH p").unwrap(),
        "the selection check must come before any proof is read: {plan:?}"
    );
}

/// A raw proof is released only once no provenance row derives from it, and the foreign key
/// makes SQLite look up the same pair for every deleted proof. Both are index probes, not a
/// scan of every retained revision's provenance per proof (#583).
#[test]
fn raw_proof_release_probes_provenance_by_index() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    let plan = |sql: &str| -> Vec<String> {
        db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let release = plan(RAW_PROOF_RELEASE_SQL);
    assert!(
        release.iter().any(|step| step.starts_with("SEARCH v USING ")
            && step.contains("INDEX semantic_provenance_derived (capture_id=? AND derived_from_provenance_id=?)")),
        "{release:?}"
    );
    assert!(
        !release.iter().any(|step| step.starts_with("SCAN v")),
        "{release:?}"
    );
    // The child lookup SQLite's foreign key check runs for each deleted raw proof.
    let child = plan(
        "SELECT 1 FROM semantic_provenance WHERE capture_id=1 AND derived_from_provenance_id='p'",
    );
    assert!(
        child.iter().any(|step| step.contains(
            "INDEX semantic_provenance_derived (capture_id=? AND derived_from_provenance_id=?)"
        )),
        "{child:?}"
    );
}

/// Cleanup deletes a bounded number of rows at a time. The rows must be found by key: a scan of
/// the table per chunk made one maintenance unit last minutes (#2047). Only the first step is
/// checked, the table deleted from; how each statement picks its rows is its own matter.
#[test]
fn chunked_deletes_find_their_rows_by_key() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    let mut statements: Vec<String> = Vec::new();
    for (table, filter) in semantic_payload::PAYLOAD_CHILDREN {
        statements.push(semantic_payload::payload_chunk_sql(table, filter));
        statements.push(semantic_payload::release_group_chunk_sql(table, filter));
    }
    for kind in ["class", "graph", "version"] {
        let (_, _, _, children, child_key, _) = release_candidate_kind(kind);
        for child in children {
            statements.push(native_child_chunk_sql(child, child_key));
        }
    }
    for table in RELEASE_BEFORE_MANIFEST
        .iter()
        .chain(&RELEASE_AFTER_PAYLOADS)
    {
        statements.push(revision_chunk_sql(table));
    }
    statements.extend(UNSELECTED_BATCH_RAW_SQL.map(String::from));
    statements.extend(
        [
            UNSELECTED_WITNESSES_OF_DOCUMENTS_SQL,
            UNSELECTED_WITNESS_DOCUMENTS_SQL,
            UNSELECTED_WITNESS_HEADERS_SQL,
            UNSELECTED_CAPTURES_SQL,
            UNSELECTED_EXCLUSIONS_SQL,
            UNSELECTED_INHERITED_SQL,
            UNSELECTED_BATCHES_SQL,
        ]
        .map(String::from),
    );
    statements.push(unselected_proofs_sql());
    let scans: Vec<String> = statements
        .iter()
        .filter_map(|sql| {
            let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            // Unbound parameters do not change the plan.
            let step: String = plan.raw_query().next().unwrap().unwrap().get(3).unwrap();
            (!step.starts_with("SEARCH ")).then(|| format!("{step}: {sql}"))
        })
        .collect();
    assert!(scans.is_empty(), "{scans:#?}");
}

#[test]
fn incomplete_current_schema_is_rejected() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    db.pragma_update(None, "user_version", DATABASE_SCHEMA_VERSION)
        .unwrap();
    validate_cache_shape(&db).unwrap();
    db.execute_batch("DROP INDEX native_revisions_header_cover")
        .unwrap();
    let failure = validate_cache_shape(&db).unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("incompatible_index: unknown cache object type, name or shape"),
        "{failure:#}"
    );
}

#[test]
fn per_file_manifest_lookup_uses_the_path_index() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    db.pragma_update(None, "user_version", DATABASE_SCHEMA_VERSION)
        .unwrap();
    validate_cache_shape(&db).unwrap();
    for sql in [
        "SELECT EXISTS(SELECT 1 FROM revision_documents WHERE revision_id=?2 AND path=?1)",
        "SELECT d.source_bytes FROM revision_documents m JOIN document_versions d
         ON d.vid=m.vid WHERE m.revision_id=?2 AND m.path=?1",
    ] {
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(["a.rs", "revision"], |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .any(|step| step.contains("revision_documents_path")
                    && step.contains("(revision_id=? AND path=?)")),
            "per-file lookup must not scan the revision's manifest: {plan:?}"
        );
    }
}

#[test]
fn header_and_changing_manifest_plan_avoid_wide_revision_scans() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    db.pragma_update(None, "user_version", DATABASE_SCHEMA_VERSION)
        .unwrap();
    validate_cache_shape(&db).unwrap();
    let header: Vec<String> = db
        .prepare(&format!("EXPLAIN QUERY PLAN {HEADER_SQL}"))
        .unwrap()
        .query_map(["source-set:v1:test"], |row| row.get(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        header
            .iter()
            .any(|step| step.contains("SCAN r USING COVERING INDEX native_revisions_header_cover")),
        "header check must not load retained JSON: {header:?}"
    );
    let changing = paired_manifest_query(PairedManifestScope::Changing);
    let plan: Vec<String> = db
        .prepare(&format!("EXPLAIN QUERY PLAN {changing}"))
        .unwrap()
        .query_map([], |row| row.get(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        plan.iter()
            .any(|step| step.starts_with("SEARCH r USING INDEX ") && step.contains("(id=?)")),
        "changing manifest must lookup each revision key: {plan:?}"
    );
    assert!(
        !plan.iter().any(|step| step.starts_with("SCAN r")),
        "changing manifest scanned all revision headers: {plan:?}"
    );
}

#[test]
fn first_publication_creates_epoch_and_attests_selected_producer() {
    use crate::index_coordinator::IndexJobCoordinator;
    use crate::model::IndexOptions;
    use std::{fs, sync::atomic::AtomicBool};

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("A.java"),
        "class A { int run() { return 1; } }\n",
    )
    .unwrap();
    let store = Store::open_for_tests(state.path(), work.path()).unwrap();
    let pin = IndexJobCoordinator::prepare(&store, None)
        .unwrap()
        .run(
            &IndexOptions::new(work.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
    let db = store.cache_write().unwrap();
    let epoch: (String, i64) = db
        .query_row(
            "SELECT index_generation,first_revision FROM native_binding_epoch WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(epoch, (pin.index_generation.to_string(), 1));
    let selected = ReadRevision::current(&db).unwrap();
    assert_eq!(selected.pin, pin);
    let derived = selected_producer_hash(&db, &selected).unwrap();
    let persisted: String = db
        .query_row(
            "SELECT producer_sha FROM revision_producer_bindings WHERE revision_id=?1",
            [&selected.key],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(derived, persisted);
}

#[test]
fn writer_session_serves_valid_prior_head_through_reconciliation() {
    use crate::index_coordinator::IndexJobCoordinator;
    use crate::model::IndexOptions;
    use std::{fs, sync::atomic::AtomicBool};

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("A.java"),
        "class A { int run() { return 1; } }\n",
    )
    .unwrap();
    let store = Store::open_for_tests(state.path(), work.path()).unwrap();
    let job = IndexJobCoordinator::prepare(&store, None).unwrap();
    let pin = job
        .run(
            &IndexOptions::new(work.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
    drop(store);
    let reopened = Store::open_for_tests(state.path(), work.path()).unwrap();
    let new_session = reopened.writer_session().unwrap();
    let selected = reopened.evidence_response_daemon_local().unwrap();
    let before_h = selected.status().unwrap();
    let pinned = selected.source_at("A.java", Some(pin)).unwrap().unwrap();
    let unpinned = selected.source_at("A.java", None).unwrap().unwrap();
    selected.finish(()).unwrap();
    drop(selected);
    assert!(
        reopened
            .verify_committed_writer_claim(&new_session)
            .is_err(),
        "a new local writer must reconcile before claiming requests"
    );
    assert_eq!(before_h.revision, pin);
    assert_eq!(pinned.0, pin);
    assert_eq!(unpinned.0, pin);

    fs::write(
        work.path().join("A.java"),
        "class A { int run() { return 2; } }\n",
    )
    .unwrap();
    let abort = Arc::new(AtomicBool::new(false));
    let signal = abort.clone();
    let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    reopened.set_publication_before_commit_hook_for_tests(move || {
        arrived_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        signal.store(true, Ordering::Release);
    });
    let h = IndexJobCoordinator::prepare_with_session(&reopened, Some(pin), new_session.clone())
        .unwrap();
    let options = IndexOptions::new(work.path().to_owned());
    let worker = std::thread::spawn(move || h.run(&options, &abort, |_| {}));
    arrived_rx
        .recv_timeout(crate::testing::HANG_BACKSTOP)
        .expect("reconciliation did not reach the writer-transaction barrier");
    let selected = reopened.evidence_response_daemon_local().unwrap();
    let during = selected.status().unwrap();
    let pinned_during = selected.source_at("A.java", Some(pin)).unwrap().unwrap();
    let unpinned_during = selected.source_at("A.java", None).unwrap().unwrap();
    selected.finish(()).unwrap();
    drop(selected);
    let premature_claim = reopened.verify_committed_writer_claim(&new_session);
    release_tx.send(()).unwrap();
    let failed = worker.join().unwrap().unwrap_err();
    assert!(failed.to_string().contains("cancelled"), "{failed:#}");
    assert_eq!(during.revision, pin);
    assert_eq!(pinned_during.0, pin);
    assert_eq!(unpinned_during.0, pin);
    assert!(
        premature_claim.is_err(),
        "a writer cannot claim before COMMIT"
    );
    let selected = reopened.evidence_response_daemon_local().unwrap();
    assert_eq!(selected.status().unwrap().revision, pin);
    assert_eq!(selected.source_at("A.java", None).unwrap().unwrap().0, pin);
    selected.finish(()).unwrap();
    drop(selected);
    assert!(
        reopened
            .verify_committed_writer_claim(&new_session)
            .is_err()
    );

    // A successful retry selects the new head and enables the local writer.
    let next = IndexJobCoordinator::prepare_with_session(&reopened, Some(pin), new_session.clone())
        .unwrap()
        .run(
            &IndexOptions::new(work.path().to_owned()),
            &Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
    assert!(next.index_revision > pin.index_revision);
    reopened
        .verify_committed_writer_claim(&new_session)
        .unwrap();
    assert_eq!(reopened.status().unwrap().revision, next);
    assert_eq!(
        reopened.source_at("A.java", Some(pin)).unwrap().unwrap().0,
        pin
    );
    assert_eq!(
        reopened.source_at("A.java", None).unwrap().unwrap().1.text,
        "class A { int run() { return 2; } }\n"
    );
}

#[test]
fn routine_publication_keeps_prior_pinned_and_unpinned_reads_available() {
    use crate::index_coordinator::IndexJobCoordinator;
    use crate::model::IndexOptions;
    use std::{fs, sync::atomic::AtomicBool};

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("A.java");
    let options = IndexOptions::new(work.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let store = Store::open_for_tests(state.path(), work.path()).unwrap();
    fs::write(&source, "class A { int run() { return 1; } }\n").unwrap();
    let first_job = IndexJobCoordinator::prepare(&store, None).unwrap();
    let session = first_job.session();
    let first = first_job.run(&options, &cancel, |_| {}).unwrap();
    fs::write(&source, "class A { int run() { return 2; } }\n").unwrap();
    let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    store.set_publication_before_commit_hook_for_tests(move || {
        arrived_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    let job =
        IndexJobCoordinator::prepare_with_session(&store, Some(first), session.clone()).unwrap();
    let publisher = std::thread::spawn(move || job.run(&options, &cancel, |_| {}));
    arrived_rx
        .recv_timeout(crate::testing::HANG_BACKSTOP)
        .expect("publication did not reach the writer-transaction barrier");
    let during_status = store.status();
    let during_pinned = store.source_at("A.java", Some(first));
    let during_unpinned = store.source_at("A.java", None);
    release_tx.send(()).unwrap();
    let next = publisher.join().unwrap().unwrap();
    assert_eq!(next.index_revision, first.index_revision + 1);
    assert_eq!(during_status.unwrap().revision, first);
    assert_eq!(during_pinned.unwrap().unwrap().0, first);
    assert_eq!(during_unpinned.unwrap().unwrap().0, first);
    assert_eq!(store.status().unwrap().revision, next);
    assert_eq!(
        store.source_at("A.java", Some(first)).unwrap().unwrap().0,
        first
    );
    // A failed publication must leave the last committed head available.
    fs::write(&source, "class A { int run() { return 3; } }\n").unwrap();
    let abort = Arc::new(AtomicBool::new(false));
    let signal = abort.clone();
    store.set_publication_before_commit_hook_for_tests(move || {
        signal.store(true, Ordering::Release);
    });
    let failure = IndexJobCoordinator::prepare_with_session(&store, Some(next), session.clone())
        .unwrap()
        .run(&IndexOptions::new(work.path().to_owned()), &abort, |_| {})
        .unwrap_err();
    assert!(failure.to_string().contains("cancelled"), "{failure:#}");
    assert_eq!(store.status().unwrap().revision, next);
    assert_eq!(store.source_at("A.java", None).unwrap().unwrap().0, next);
    assert_eq!(
        store.source_at("A.java", Some(first)).unwrap().unwrap().0,
        first
    );
}

#[test]
fn hot_pair_check_skips_stable_history_but_admission_checks_it() {
    use crate::index_coordinator::IndexJobCoordinator;
    use crate::model::IndexOptions;
    use std::{fs, sync::atomic::AtomicBool};

    let state = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("A.java");
    let options = IndexOptions::new(work.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let store = Store::open_for_tests(state.path(), work.path()).unwrap();
    fs::write(&source, "class A { int run() { return 1; } }\n").unwrap();
    let first_job = IndexJobCoordinator::prepare(&store, None).unwrap();
    let session = first_job.session();
    PAIRED_CHECK_COUNT.with(|count| count.set(0));
    let first = first_job.run(&options, &cancel, |_| {}).unwrap();
    let first_checks = PAIRED_CHECK_COUNT.with(|count| count.get());
    assert_eq!(
        first_checks, 2,
        "first publication validates selected and staged heads"
    );
    fs::write(&source, "class A { int run() { return 2; } }\n").unwrap();
    let second = IndexJobCoordinator::prepare_with_session(&store, Some(first), session.clone())
        .unwrap()
        .run(&options, &cancel, |_| {})
        .unwrap();
    // Each publication validates its selected prior head on the read snapshot
    // and the staged changing head in the writer transaction.
    assert_eq!(
        PAIRED_CHECK_COUNT.with(|count| count.get()),
        first_checks + 2
    );
    fs::write(&source, "class A { int run() { return 3; } }\n").unwrap();
    let third = IndexJobCoordinator::prepare_with_session(&store, Some(second), session)
        .unwrap()
        .run(&options, &cancel, |_| {})
        .unwrap();
    assert_eq!(
        PAIRED_CHECK_COUNT.with(|count| count.get()),
        first_checks + 4
    );
    assert_eq!(third.index_revision, first.index_revision + 2);
    let first_key = format!("pin:v1:{}:{}", first.index_generation, first.index_revision);
    let third_key = format!("pin:v1:{}:{}", third.index_generation, third.index_revision);
    let db = store.cache_write().unwrap();
    let original: String = db
        .query_row(
            "SELECT source_inventory FROM native_revisions WHERE id=?1",
            [&first_key],
            |row| row.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE native_revisions SET source_inventory='[]' WHERE id=?1",
        [&first_key],
    )
    .unwrap();
    validate_paired_metadata(&db, store.root_id(), PairedManifestScope::Changing).unwrap();
    assert!(
        validate_paired_metadata(&db, store.root_id(), PairedManifestScope::Full)
            .unwrap_err()
            .to_string()
            .contains("retained manifest/release mismatch")
    );
    db.execute(
        "UPDATE native_revisions SET source_inventory=?1 WHERE id=?2",
        rusqlite::params![original, first_key],
    )
    .unwrap();
    db.execute(
        "UPDATE native_revisions SET source_inventory='[]' WHERE id=?1",
        [&third_key],
    )
    .unwrap();
    assert!(
        validate_paired_metadata(&db, store.root_id(), PairedManifestScope::Changing)
            .unwrap_err()
            .to_string()
            .contains("retained manifest/release mismatch")
    );
}

#[test]
fn native_reference_reads_use_owner_ordered_primary_key() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    for sql in [
        "SELECT id,owner_syntax_id,ordinal,start_byte,end_byte,spelling,COALESCE(lookup_key,spelling) FROM native_version_references WHERE vid=1 ORDER BY owner_syntax_id,ordinal",
        "SELECT EXISTS(SELECT 1 FROM native_version_references WHERE vid=1 AND owner_syntax_id=X'00')",
    ] {
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .any(|step| step.contains("USING PRIMARY KEY") && step.contains("vid=?")),
            "reference reads must use the version/owner key: {plan:?}"
        );
        assert!(
            !plan.iter().any(|step| step.contains("TEMP B-TREE")
                || step.starts_with("SCAN native_version_references")),
            "reference reads must not sort or scan all versions: {plan:?}"
        );
    }
}

/// The steps of the plan for `sql`, with nulls for its `values` values.
fn plan_with_nulls(sql: &str, values: usize) -> Vec<String> {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let nulls = rusqlite::params_from_iter(vec![rusqlite::types::Null; values]);
    let steps = plan.query_map(nulls, |row| row.get(3)).unwrap();
    steps.map(Result::unwrap).collect()
}

/// Asserts that the steps that begin with `steps` are all there, in this order.
fn assert_order(plan: &[String], steps: &[&str]) {
    let at = |prefix: &&str| plan.iter().position(|step| step.starts_with(*prefix));
    let found: Vec<_> = steps.iter().map(at).collect();
    assert!(
        found.iter().all(Option::is_some) && found.is_sorted(),
        "{plan:#?}"
    );
}

/// The callers' search starts from the called name in each of its languages, not from the
/// documents: otherwise a common name took seconds instead of milliseconds in a large
/// repository (#2005). So does its check for calls of another language (#2160).
#[test]
fn incoming_calls_start_from_the_called_name() {
    let calls =
        "SEARCH c USING INDEX native_version_calls_incoming (language=? AND callee_lookup_key=?)";
    let ranked = plan_with_nulls(mcp_read::RANKED_INCOMING_CALLS, 9);
    assert_order(&ranked, &[calls, "SEARCH m"]);
    let mismatched = plan_with_nulls(mcp_read::MISMATCHED_CALL, 6);
    assert_order(
        &mismatched,
        &[
            "SEARCH c USING COVERING INDEX native_version_calls_incoming (language>?)",
            calls,
            "SEARCH m USING INDEX revision_documents_version (vid=? AND revision_id=?)",
        ],
    );
}

/// The calls of one document without a name key are read from their own index, in order (#2154).
#[test]
fn calls_without_a_name_start_from_their_document() {
    let plan = plan_with_nulls(unmeasured::CALLS_WITHOUT_A_NAME, 1);
    assert_eq!(
        plan,
        ["SEARCH native_version_calls USING INDEX native_version_calls_nameless (vid=?)"]
    );
}

/// The uses of a declaration start from its ID, and only the files with one are looked up (#2160).
#[test]
fn uses_start_from_the_used_declaration() {
    let plan = plan_with_nulls(&mcp_read::uses::places_sql(), 6);
    assert_order(
        &plan,
        &[
            "SEARCH semantic_references USING COVERING INDEX semantic_references_target",
            "SEARCH next USING COVERING INDEX semantic_references_target (declared_internal_syntax_id=? AND payload_id>?)",
            "SEARCH used USING INDEX semantic_coverage_payload (payload_id=?)",
            "SEARCH d USING INDEX sqlite_autoindex_revision_documents_1 (revision_id=? AND language=? AND path=?)",
            "SEARCH c USING INDEX sqlite_autoindex_semantic_coverage_1 (revision_id=? AND producer_id=? AND language=? AND path=?)",
            "SEARCH r USING INDEX semantic_references_target",
        ],
    );
}

/// Without a second language, calls of a common name in the searched one aren't read (#2160).
#[test]
fn a_common_name_costs_the_language_check_nothing() {
    let steps = |calls: u32| {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        // SQLite skips a join with an empty table, so there is one document.
        db.execute(
            "INSERT INTO revision_documents(revision_id,language,path,vid,gid,coverage_requested,
                 coverage_selected,coverage_state,ordinal,class_complete)
             VALUES('pin','rust','a.rs',1,1,1,1,'complete',0,1)",
            [],
        )
        .unwrap();
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO native_version_calls(vid,id,owner_syntax_id,ordinal,start_byte,end_byte,
                 language,callee_lookup_key)
             SELECT 1,CAST(i AS BLOB),x'00',i,0,1,'rust','new' FROM n",
            [calls],
        )
        .unwrap();
        let none = None::<&str>;
        let mut check = db.prepare(mcp_read::MISMATCHED_CALL).unwrap();
        let values = rusqlite::params!["pin", "rust", none, "new", none, none];
        let mismatched: bool = check.query_row(values, |row| row.get(0)).unwrap();
        assert!(!mismatched);
        check.get_status(rusqlite::StatementStatus::VmStep)
    };
    assert_eq!(steps(10), steps(1000));
}

/// The foreign keys whose children no index finds by the whole key, each after why that is cheap.
const KEYS_WITHOUT_AN_INDEX: &str = "\
# The parent is deleted only with the whole index, after its children.
native_source_set_dependencies(dependency_id) -> native_source_sets(id)
document_versions(producer_id,producer_version,language) -> native_producer_languages(producer_id,producer_version,language)
semantic_revision_producers(id,version) -> semantic_producers(id,version)
semantic_payloads(producer_id,producer_version,language) -> semantic_producer_languages(id,version,language)
semantic_coverage(producer_id,producer_version,language) -> semantic_producer_languages(id,version,language)
semantic_pending_target(revision_id) -> native_revisions(id)
semantic_pending_selections(base_captured_pin) -> native_revisions(id)
semantic_pending_selections(basis_pin) -> native_revisions(id)
semantic_pending_selections(captured_pin) -> native_revisions(id)
semantic_catchup_commits(target_revision_id) -> native_revisions(id)
# The child table has one small row for each type checker and each revision not yet removed.
# That can begin 15 minutes after a revision was replaced, so there are only a few.
semantic_pending_selections(base_batch_id) -> semantic_raw_batches(batch_id)
semantic_pending_selections(batch_id) -> semantic_raw_batches(batch_id)
# An index finds the rows of one file, payload or revision, and these are deleted before the
# parent.
graph_projections(vid,language) -> document_versions(vid,language)
classes(cid,gid) -> class_projections(cid,gid)
native_version_call_regions(vid,region_id) -> native_version_control_regions(vid,id)
semantic_coverage(revision_id,language,path) -> revision_documents(revision_id,language,path)
semantic_coverage(revision_id,producer_id,producer_version) -> semantic_revision_producers(revision_id,id,version)
semantic_provenance(payload_id,basis_id) -> semantic_basis(payload_id,basis_id)
semantic_symbols(payload_id,provenance_ordinal) -> semantic_provenance(payload_id,ordinal)
semantic_declaration_bindings(payload_id,provenance_ordinal) -> semantic_provenance(payload_id,ordinal)
semantic_references(payload_id,provenance_ordinal) -> semantic_provenance(payload_id,ordinal)
semantic_producer_references(payload_id,provenance_ordinal) -> semantic_provenance(payload_id,ordinal)
semantic_call_bindings(payload_id,provenance_ordinal) -> semantic_provenance(payload_id,ordinal)
semantic_type_relationships(payload_id,provenance_ordinal) -> semantic_provenance(payload_id,ordinal)
# An index finds the rows of the parent's file, and the parent is deleted only when there are
# none.
revision_documents(cid,gid) -> class_projections(cid,gid)
revision_documents(gid,vid) -> graph_projections(gid,vid)
revision_documents(vid,language,path) -> document_versions(vid,language,path)
";

/// SQLite looks up the children of every row it deletes. Without an index that has all columns
/// of the key, it reads more of the child table than the children, often all of it: each deleted
/// graph node read all classes (#2192).
#[test]
fn every_foreign_key_finds_its_children_by_index() {
    // SQLite compares as the parent's column does, and the query below as the child's. These are
    // the same if both have the same type and no column has a collation of its own.
    let schema = CACHE_SCHEMA_V71.to_ascii_uppercase();
    let mut words = schema.split_whitespace();
    while words.any(|word| word == "COLLATE") {
        let collation = words.next().unwrap();
        assert!(collation.starts_with("BINARY"), "{collation}");
    }
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V71).unwrap();
    let keys: Vec<(String, String, String, bool)> = db
        .prepare(
            "SELECT t.name,group_concat(f.\"from\" ORDER BY f.seq),
                 f.\"table\"||'('||group_concat(f.\"to\" ORDER BY f.seq)||')',
                 count(*)=sum((SELECT type FROM pragma_table_info(t.name) WHERE name=f.\"from\")
                     IS (SELECT type FROM pragma_table_info(f.\"table\") WHERE name=f.\"to\"))
             FROM sqlite_schema t, pragma_foreign_key_list(t.name) f
             WHERE t.type='table' GROUP BY t.name,f.id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(keys.len() > 100, "{}", keys.len());
    let mut scanned = BTreeSet::new();
    for (table, key, parent, same_types) in keys {
        assert!(same_types, "{table}({key}) -> {parent}");
        let by: Vec<String> = key.split(',').map(|column| format!("{column}=?")).collect();
        let sql = format!("SELECT 1 FROM {table} WHERE {}", by.join(" AND "));
        let plan = plan_with_nulls(&sql, by.len());
        // The step ends with the columns it searches by, as in `(gid=? AND id=?)`. SQLite calls
        // an INTEGER PRIMARY KEY `rowid`.
        let searched: BTreeSet<&str> = plan[0]
            .rsplit_once('(')
            .map(|(_, columns)| columns.trim_end_matches(')').split(" AND ").collect())
            .unwrap_or_default();
        if !searched.contains("rowid=?") && !by.iter().all(|by| searched.contains(by.as_str())) {
            scanned.insert(format!("{table}({key}) -> {parent}"));
        }
    }
    let expected = KEYS_WITHOUT_AN_INDEX.lines();
    let expected = expected.filter(|line| !line.starts_with('#'));
    assert_eq!(scanned, expected.map(str::to_owned).collect());
}

/// The SQLite steps of `delete`, which removes one row.
fn steps_to_delete(db: &Connection, delete: &str) -> i32 {
    let mut delete = db.prepare(delete).unwrap();
    assert_eq!(delete.execute([]).unwrap(), 1);
    delete.get_status(rusqlite::StatementStatus::VmStep)
}

/// Deleting a graph node costs the same with 10 other classes as with 1,000 (#2192).
#[test]
fn deleting_a_graph_node_reads_no_other_class() {
    let steps = |classes: u32| {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V71).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        // Half of the classes are in the node's own file.
        db.execute_batch(&format!(
            "INSERT INTO graph_nodes(gid,id,name,kind) VALUES(1,x'01','node','function');
             INSERT INTO graph_node_trigrams(rowid,name) SELECT rowid,name FROM graph_nodes;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{classes})
             INSERT INTO classes(cid,gid,id,name,qualified_name,path,payload)
             SELECT 1+i%2,1+i%2,CAST('c'||i AS BLOB),'C','C','c.rs','{{}}' FROM n;"
        ))
        .unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        steps_to_delete(&db, "DELETE FROM graph_nodes WHERE gid=1")
    };
    assert_eq!(steps(10), steps(1000));
}

/// Clean-up first lists what it will delete, and each of those rows is the child of what it
/// names. Deleting one of these costs the same with 10 others listed as with 1,000 (#2192).
#[test]
fn deleting_what_cleanup_lists_reads_no_other_row_of_the_list() {
    for (parent, key, list) in [
        (
            "document_versions",
            "vid",
            "native_release_candidate_versions",
        ),
        (
            "graph_projections",
            "gid",
            "native_release_candidate_graphs",
        ),
        (
            "class_projections",
            "cid",
            "native_release_candidate_classes",
        ),
        (
            "semantic_payloads",
            "payload_id",
            "semantic_release_candidate_payloads",
        ),
    ] {
        let steps = |others: u32| {
            let db = Connection::open_in_memory().unwrap();
            db.execute_batch(CACHE_SCHEMA_V71).unwrap();
            db.pragma_update(None, "foreign_keys", "OFF").unwrap();
            db.pragma_update(None, "ignore_check_constraints", "ON")
                .unwrap();
            // Only the key matters, so every other required column is 1.
            let columns: String = db
                .query_row(
                    "SELECT group_concat(name) FROM pragma_table_info(?1) WHERE \"notnull\" OR pk",
                    [parent],
                    |row| row.get(0),
                )
                .unwrap();
            let ones = vec!["1"; columns.split(',').count()].join(",");
            db.execute_batch(&format!(
                "INSERT INTO {parent}({columns}) VALUES({ones});
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<={others})
                 INSERT INTO {list} SELECT 'revision',i FROM n;"
            ))
            .unwrap();
            // As in clean-up, the row's own entry in the list goes later in the transaction.
            db.pragma_update(None, "foreign_keys", "ON").unwrap();
            db.execute_batch("BEGIN").unwrap();
            steps_to_delete(&db, &format!("DELETE FROM {parent} WHERE {key}=1"))
        };
        assert_eq!(steps(10), steps(1000), "{list}");
    }
}
