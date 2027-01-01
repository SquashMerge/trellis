use super::BatchLimits;
use crate::scip_raw::{
    CapturedClaim, CapturedScipFactV1, ClaimSink, ScipCaptureError, UnitDocument,
};
use crate::store::staging::{
    REPEATED_CLAIM, Stage, StageClaimSink, build_claim_indexes, build_output_indexes,
    lookup_assigned, remove_abandoned_semantic_stages, stage_dir_name,
};
use rusqlite::params;

fn seeded(parent: &std::path::Path, incarnation: &str) -> Stage {
    seed(Stage::create(parent, "request", incarnation).unwrap())
}

/// A stage whose claim and output indexes come after the rows (#2093).
fn seeded_for_load(parent: &std::path::Path, incarnation: &str) -> Stage {
    seed(Stage::create_for_load(parent, "request", incarnation).unwrap())
}

fn seed(mut stage: Stage) -> Stage {
    let conn = stage.conn().unwrap();
    conn.execute_batch(
        "INSERT INTO sources VALUES(0,'java','a.java','h',1),(1,'java','b.java','h',1);
         INSERT INTO coverage(source_ord,artifact,exclusion) VALUES(0,0,NULL),(1,NULL,'failed');
         INSERT INTO artifacts(ordinal,path,languages,sha256,byte_length) VALUES(0,'p','[\"java\"]','s',1);",
    )
    .unwrap();
    stage
}

fn claim(bytes: &[u8], digest: &str, proof: &str) -> CapturedClaim {
    CapturedClaim {
        envelope: CapturedScipFactV1 {
            format_version: 1,
            record_kind: "occurrence".into(),
            relative_path: "a.java".into(),
            position_encoding: 1,
            raw: serde_json::json!({}),
            cargo_target: None,
        },
        canonical_bytes: bytes.to_vec(),
        fact_digest: digest.into(),
        captured_proof_id: proof.into(),
        language: "java".into(),
        artifact_hash: "s".into(),
    }
}

fn unit(path: &str) -> UnitDocument<'_> {
    UnitDocument {
        path,
        language: "java",
        wire_digest: "w",
        cap: None,
    }
}

#[test]
fn stage_names_are_validated() {
    assert_eq!(
        stage_dir_name("r-1", "c-2").unwrap(),
        "semantic-stage-r-1-c-2"
    );
    for bad in ["", "a/b", "..", "a b", &"x".repeat(65)] {
        let error = stage_dir_name(bad, "c").unwrap_err();
        assert_eq!(error.to_string(), "index_failed: stage name");
    }
}

#[test]
fn stage_cleanup_removes_only_its_own_directory() {
    let parent = tempfile::tempdir().unwrap();
    let other = parent.path().join("semantic-stage-other-run");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("keep"), b"x").unwrap();
    let unrelated = parent.path().join("native-spool-1");
    std::fs::create_dir(&unrelated).unwrap();
    let stage = seeded(parent.path(), "mine");
    let dir = stage.dir().to_owned();
    assert!(dir.join("stage.db").exists());
    drop(stage);
    assert!(!dir.exists());
    assert!(other.join("keep").exists());
    assert!(unrelated.exists());
}

#[test]
fn startup_sweep_removes_abandoned_stages() {
    let parent = tempfile::tempdir().unwrap();
    for name in ["semantic-stage-a-1", "semantic-stage-b-2"] {
        let dir = parent.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("stage.db"), b"x").unwrap();
    }
    std::fs::write(parent.path().join("semantic-stage-file"), b"x").unwrap();
    std::fs::write(parent.path().join("index.db"), b"x").unwrap();
    assert_eq!(remove_abandoned_semantic_stages(parent.path()), 3);
    let left: Vec<_> = std::fs::read_dir(parent.path())
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].file_name(), "index.db");
    assert_eq!(
        remove_abandoned_semantic_stages(&parent.path().join("missing")),
        0
    );
}

#[test]
fn stage_connection_reopens_after_release() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "reopen");
    stage.release_connection();
    assert!(!stage.has_connection());
    let conn = stage.conn().unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
    let cache: i64 = conn
        .pragma_query_value(None, "cache_size", |r| r.get(0))
        .unwrap();
    assert_eq!(cache, -(super::limits::STAGE_CACHE_KIB as i64));
    let temp_store: i64 = conn
        .pragma_query_value(None, "temp_store", |r| r.get(0))
        .unwrap();
    assert_eq!(temp_store, 1, "temp_store=FILE");
}

#[test]
fn staged_cursor_queries_use_indexes_without_temp_sort() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "plan");
    let conn = stage.conn().unwrap();
    for sql in [
        "SELECT canonical_bytes FROM claims ORDER BY source_ord, canonical_bytes",
        "SELECT canonical_bytes FROM claims WHERE source_ord=1 ORDER BY canonical_bytes",
        "SELECT claim_id FROM claims WHERE proof_id='p'",
        "SELECT ord FROM sources ORDER BY ord",
        "SELECT source_ord FROM coverage WHERE artifact=0 ORDER BY source_ord",
        "SELECT s.ord FROM sources s JOIN coverage c ON c.source_ord=s.ord WHERE s.language='java' AND s.path='a' AND c.artifact=0",
        "SELECT s.ord FROM sources s JOIN coverage c ON c.source_ord=s.ord WHERE s.path='a' AND c.artifact=0 LIMIT 2",
    ] {
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter().all(|step| !step.contains("TEMP B-TREE")),
            "{sql}: {plan:?}"
        );
        if sql.contains("s.path='a' AND c.artifact=0 LIMIT 2") {
            assert!(
                plan.iter().all(|step| !step.starts_with("SCAN s")),
                "the per-document lookup must not scan every source: {plan:?}"
            );
        }
    }
}

#[test]
fn claim_sink_dedups_and_types_collisions_and_duplicate_documents() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "sink");
    let budget = stage.budget(&BatchLimits::PRODUCTION);
    let conn = stage.conn().unwrap();
    let mut sink = StageClaimSink::new(conn, &budget, 0);
    sink.begin_document(&unit("a.java")).unwrap();
    sink.claim(claim(b"one", "d1", "p1")).unwrap();
    sink.claim(claim(b"one", "d1", "p1")).unwrap();
    assert_eq!(
        sink.claim(claim(b"two", "d1", "p1")).unwrap_err(),
        ScipCaptureError::DigestCollision
    );
    sink.end_document().unwrap();
    assert_eq!(
        sink.begin_document(&unit("a.java")).unwrap_err(),
        ScipCaptureError::InvalidArtifact("duplicate document path".into())
    );
    let totals = sink.finish().unwrap();
    assert_eq!((totals.documents, totals.claims), (1, 1));
    let stored: i64 = conn
        .query_row("SELECT claims FROM artifacts WHERE ordinal=0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, 1);
}

#[test]
fn claim_sink_types_a_proof_id_clash_as_non_unique_proof() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "proof-clash");
    let budget = stage.budget(&BatchLimits::PRODUCTION);
    let conn = stage.conn().unwrap();
    let mut sink = StageClaimSink::new(conn, &budget, 0);
    sink.begin_document(&unit("a.java")).unwrap();
    sink.claim(claim(b"one", "d1", "p1")).unwrap();
    assert_eq!(
        sink.claim(claim(b"other", "d2", "p1")).unwrap_err(),
        ScipCaptureError::NonUniqueProof,
        "a different claim under an existing proof ID is not a digest collision"
    );
}

fn index_names(conn: &rusqlite::Connection) -> Vec<String> {
    conn.prepare("SELECT name FROM sqlite_schema WHERE type='index' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Stages `claims` of one document in a stage made for loading, then builds its claim indexes.
fn load_then_index(stage: &mut Stage, claims: Vec<CapturedClaim>) -> anyhow::Result<u64> {
    let budget = stage.budget(&BatchLimits::PRODUCTION);
    let conn = stage.conn().unwrap();
    let mut sink = StageClaimSink::new(conn, &budget, 0);
    sink.begin_document(&unit("a.java")).unwrap();
    for claim in claims {
        sink.claim(claim).unwrap();
    }
    sink.end_document().unwrap();
    let staged = sink.finish().unwrap().claims;
    build_claim_indexes(conn, &mut || Ok(()))?;
    Ok(staged)
}

#[test]
fn late_claim_indexes_keep_repeats_single_and_give_the_stage_every_index() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded_for_load(parent.path(), "late");
    let staged = load_then_index(
        &mut stage,
        vec![
            claim(b"one", "d1", "p1"),
            claim(b"two", "d2", "p2"),
            claim(b"one", "d1", "p1"),
        ],
    )
    .unwrap();
    assert_eq!(staged, 2);
    let conn = stage.conn().unwrap();
    let stored: i64 = conn
        .query_row("SELECT COUNT(*) FROM claims", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored, 2);
    build_output_indexes(conn, &mut || Ok(())).unwrap();
    // A second join of the same stage finds them there.
    build_output_indexes(conn, &mut || Ok(())).unwrap();
    let mut ordinary = seeded(parent.path(), "ordinary");
    assert_eq!(index_names(conn), index_names(ordinary.conn().unwrap()));
}

#[test]
fn late_claim_indexes_type_a_digest_collision_and_a_proof_clash_as_the_insert_does() {
    let parent = tempfile::tempdir().unwrap();
    for (incarnation, second, expected) in [
        (
            "digest",
            // The digest is part of the proof ID, so both are the same.
            claim(b"two", "d1", "p1"),
            ScipCaptureError::DigestCollision,
        ),
        (
            "proof",
            claim(b"two", "d2", "p1"),
            ScipCaptureError::NonUniqueProof,
        ),
    ] {
        let first = claim(b"one", "d1", "p1");
        let mut ordinary = seeded(parent.path(), &format!("{incarnation}-first"));
        let budget = ordinary.budget(&BatchLimits::PRODUCTION);
        let mut sink = StageClaimSink::new(ordinary.conn().unwrap(), &budget, 0);
        sink.begin_document(&unit("a.java")).unwrap();
        sink.claim(first.clone()).unwrap();
        assert_eq!(sink.claim(second.clone()).unwrap_err(), expected);
        let mut late = seeded_for_load(parent.path(), &format!("{incarnation}-late"));
        let error = load_then_index(&mut late, vec![first, second]).unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&expected), "{error:#}");
    }
}

#[test]
fn late_output_indexes_report_a_duplicate_as_the_insert_does() {
    let parent = tempfile::tempdir().unwrap();
    for (table, rows) in [
        (
            "out_provenance",
            [
                "INSERT INTO out_provenance VALUES(0,0,1,0,x'01')",
                "INSERT INTO out_provenance VALUES(1,0,2,0,x'01')",
            ],
        ),
        (
            "out_references",
            [
                "INSERT INTO out_references VALUES(0,0,'r',x'01','{}')",
                "INSERT INTO out_references VALUES(1,0,'r',x'02','{}')",
            ],
        ),
    ] {
        let mut ordinary = seeded(parent.path(), &format!("{}-first", &table[4..]));
        let conn = ordinary.conn().unwrap();
        conn.execute(rows[0], []).unwrap();
        let inserted = anyhow::Error::new(conn.execute(rows[1], []).unwrap_err());
        let mut late = seeded_for_load(parent.path(), &format!("{}-late", &table[4..]));
        let conn = late.conn().unwrap();
        for row in rows {
            conn.execute(row, []).unwrap();
        }
        let built = build_output_indexes(conn, &mut || Ok(())).unwrap_err();
        assert_eq!(format!("{built:#}"), format!("{inserted:#}"), "{table}");
    }
}

/// A full disk, a cancellation or a limit while the indexes are built ends the operation with
/// that error, and a crash then leaves what any crash leaves: a directory the sweep removes.
#[test]
fn a_failed_or_crashed_late_index_build_discards_the_stage() {
    let parent = tempfile::tempdir().unwrap();
    let rows = || (0..200).map(|n| claim(&[n; 64], &format!("d{n}"), &format!("p{n}")));
    let staged = |incarnation: &str| {
        let mut stage = seeded_for_load(parent.path(), incarnation);
        let budget = stage.budget(&BatchLimits::PRODUCTION);
        let mut sink = StageClaimSink::new(stage.conn().unwrap(), &budget, 0);
        sink.begin_document(&unit("a.java")).unwrap();
        rows().for_each(|row| sink.claim(row).unwrap());
        sink.end_document().unwrap();
        sink.finish().unwrap();
        stage
    };
    let mut stage = staged("full-disk");
    let dir = stage.dir().to_owned();
    let conn = stage.conn().unwrap();
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    conn.query_row(&format!("PRAGMA max_page_count={pages}"), [], |_| Ok(()))
        .unwrap();
    let error = build_claim_indexes(conn, &mut || Ok(())).unwrap_err();
    let error = crate::store::typed_storage_full(error);
    assert!(error.is::<crate::store::StorageFull>(), "{error:#}");
    drop(stage);
    assert!(!dir.exists());

    // The check runs before each of the three indexes and once after them.
    for stop in 1..=4 {
        let mut stage = staged(&format!("stop-{stop}"));
        let mut calls = 0;
        let error = build_claim_indexes(stage.conn().unwrap(), &mut || {
            calls += 1;
            anyhow::ensure!(calls < stop, ScipCaptureError::Cancelled);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(calls, stop);
        assert_eq!(error.downcast_ref(), Some(&ScipCaptureError::Cancelled));
    }

    // So it does for the two output indexes.
    for stop in 1..=3 {
        let mut stage = staged(&format!("output-stop-{stop}"));
        let mut calls = 0;
        let error = build_output_indexes(stage.conn().unwrap(), &mut || {
            calls += 1;
            anyhow::ensure!(calls < stop, ScipCaptureError::Cancelled);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(calls, stop);
        assert_eq!(error.downcast_ref(), Some(&ScipCaptureError::Cancelled));
    }

    // A crash runs no destructor.
    let stage = staged("crash");
    let dir = stage.dir().to_owned();
    std::mem::forget(stage);
    assert!(dir.join("stage.db").exists());
    assert_eq!(remove_abandoned_semantic_stages(parent.path()), 1);
    assert!(!dir.exists());
}

#[test]
fn a_repeated_claim_is_looked_up_by_the_document_order_in_every_stage() {
    let parent = tempfile::tempdir().unwrap();
    for mut stage in [
        seeded(parent.path(), "first"),
        seeded_for_load(parent.path(), "late"),
    ] {
        let plan: Vec<String> = stage
            .conn()
            .unwrap()
            .prepare(&format!("EXPLAIN QUERY PLAN {REPEATED_CLAIM}"))
            .unwrap()
            .query_map(params![0, b"one", "d1"], |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter().all(|step| step.contains("claims_order")),
            "{plan:?}"
        );
    }
}

#[test]
fn claim_sink_types_a_full_disk_insert_as_storage_full() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "full-disk");
    let budget = stage.budget(&BatchLimits::PRODUCTION);
    let conn = stage.conn().unwrap();
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    conn.query_row(&format!("PRAGMA max_page_count={pages}"), [], |_| Ok(()))
        .unwrap();
    let mut sink = StageClaimSink::new(conn, &budget, 0);
    sink.begin_document(&unit("a.java")).unwrap();
    let big = vec![7u8; 1 << 20];
    let error = sink.claim(claim(&big, "d1", "p1")).unwrap_err();
    assert_eq!(
        error,
        ScipCaptureError::InvalidArtifact("stage storage".into())
    );
    let fault = crate::store::typed_storage_full(sink.take_fault().unwrap());
    assert!(fault.is::<crate::store::StorageFull>(), "{fault:#}");
    assert!(
        format!("{fault:#}").starts_with("storage_full: database or disk is full"),
        "{fault:#}"
    );
    let other = crate::store::typed_storage_full(anyhow::anyhow!("stage write"));
    assert!(!other.is::<crate::store::StorageFull>());
}

#[test]
fn only_documents_assigned_to_the_artifact_resolve() {
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "assign");
    let conn = stage.conn().unwrap();
    assert!(lookup_assigned(conn, 0, "a.java").unwrap().is_some());
    assert!(lookup_assigned(conn, 1, "a.java").unwrap().is_none());
    assert!(
        lookup_assigned(conn, 0, "b.java").unwrap().is_none(),
        "excluded"
    );
    assert!(lookup_assigned(conn, 0, "missing.java").unwrap().is_none());
    let _ = params![0];
}

#[test]
fn an_assigned_path_resolves_to_its_source_language_and_a_shared_path_is_ambiguous() {
    use crate::store::staging::StageLookupError;
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "language");
    let conn = stage.conn().unwrap();
    conn.execute_batch(
        "INSERT INTO sources VALUES(2,'javascript','src/a.js','hj',1),(3,'typescript','src/b.ts','ht',1),(4,'typescript','src/a.js','hx',1);
         INSERT INTO coverage(source_ord,artifact,exclusion) VALUES(2,0,NULL),(3,0,NULL);",
    )
    .unwrap();
    let ts = lookup_assigned(conn, 0, "src/b.ts").unwrap().unwrap();
    assert_eq!((ts.ord, ts.language.as_str()), (3, "typescript"));
    let js = lookup_assigned(conn, 0, "src/a.js").unwrap().unwrap();
    assert_eq!((js.ord, js.language.as_str()), (2, "javascript"));
    conn.execute(
        "INSERT INTO coverage(source_ord,artifact,exclusion) VALUES(4,0,NULL)",
        [],
    )
    .unwrap();
    assert!(matches!(
        lookup_assigned(conn, 0, "src/a.js"),
        Err(StageLookupError::Ambiguous)
    ));
}

/// Duplicate coverage rows are rejected by the row-order check, so a failing coverage insert is
/// a storage fault. It must surface as itself, not as `invalid_request: duplicate coverage row`.
#[cfg(feature = "test-support")]
#[test]
fn coverage_insert_storage_fault_propagates_typed() {
    use super::testing;
    use std::sync::{Arc, atomic::AtomicBool};
    const WIRE: &str = "122e0a087372632f412e6a73220a6a617661736372697074120b0a0300090a1202412318011a090a0241232811320166";
    let workspace = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(workspace.path()).unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/A.js"), "function f(){g();}\n").unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let options = crate::indexer::IndexOptions::new(root);
    let capture = crate::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let artifact = hex::decode(WIRE).unwrap();
    let (descriptor, pages) =
        testing::single_artifact_batch(&capture, "scip-typescript", "javascript", &artifact)
            .unwrap();
    let pages: Vec<&[u8]> = pages.iter().map(Vec::as_slice).collect();
    let admit = || {
        testing::admit_in_memory_from_capture(&capture, &descriptor, &pages, &[&artifact], &cancel)
    };
    assert_eq!(admit().unwrap().len(), 1, "the batch is admissible");
    testing::before_coverage_pass(|conn| {
        conn.execute_batch(
            "CREATE TRIGGER disk_full BEFORE INSERT ON coverage \
             BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END",
        )
        .unwrap();
    });
    match admit().unwrap_err() {
        ScipCaptureError::InvalidArtifact(cause) => {
            assert!(cause.contains("database or disk is full"), "{cause}");
        }
        other => panic!("the storage fault was reported as {other:?}"),
    }
}

#[test]
fn admitted_claims_record_the_symbol_presence_discovery_reads() {
    use crate::store::staging::{PRESENCE_DECLARED, PRESENCE_INFORMATION, claim_presence};
    let with = |kind: &str, raw: serde_json::Value| {
        let mut row = claim(b"{}", "d", "p");
        row.envelope.record_kind = kind.into();
        row.envelope.raw = raw;
        row
    };
    let cases = [
        (
            with("symbolInformation", serde_json::json!({"symbol": "pkg A#"})),
            (Some("pkg A#"), PRESENCE_INFORMATION),
        ),
        (with("symbolInformation", serde_json::json!({})), (None, 0)),
        (
            with(
                "occurrence",
                serde_json::json!({"symbol": "pkg A#", "symbolRoles": 1}),
            ),
            (Some("pkg A#"), PRESENCE_DECLARED),
        ),
        (
            with(
                "occurrence",
                serde_json::json!({"symbol": "pkg A#", "symbolRoles": 9}),
            ),
            (Some("pkg A#"), PRESENCE_DECLARED),
        ),
        (
            with(
                "occurrence",
                serde_json::json!({"symbol": "pkg A#", "symbolRoles": 8}),
            ),
            (None, 0),
        ),
        (
            with(
                "occurrence",
                serde_json::json!({"symbol": "", "symbolRoles": 1}),
            ),
            (None, 0),
        ),
        (
            with(
                "occurrence",
                serde_json::json!({"symbol": "pkg A#", "symbolRoles": "1"}),
            ),
            (None, 0),
        ),
        (
            with("relationship", serde_json::json!({"symbol": "pkg A#"})),
            (None, 0),
        ),
    ];
    for (row, expected) in &cases {
        assert_eq!(claim_presence(row), *expected, "{:?}", row.envelope.raw);
    }
    // The sink stores it with the claim.
    let parent = tempfile::tempdir().unwrap();
    let mut stage = seeded(parent.path(), "presence");
    let budget = stage.budget(&BatchLimits::PRODUCTION);
    let conn = stage.conn().unwrap();
    let mut sink = StageClaimSink::new(conn, &budget, 0);
    sink.begin_document(&unit("a.java")).unwrap();
    let mut first = cases[2].0.clone();
    first.fact_digest = "d1".into();
    first.captured_proof_id = "p1".into();
    let mut second = cases[4].0.clone();
    second.fact_digest = "d2".into();
    second.captured_proof_id = "p2".into();
    sink.claim(first).unwrap();
    sink.claim(second).unwrap();
    sink.end_document().unwrap();
    let stored: Vec<(Option<String>, i64)> = conn
        .prepare("SELECT symbol, presence FROM claims ORDER BY claim_id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        stored,
        [(Some("pkg A#".to_owned()), PRESENCE_DECLARED), (None, 0)]
    );
}
