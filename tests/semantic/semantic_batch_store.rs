#![cfg(feature = "test-support")]
use crate::semantic_batch_support;

#[path = "proptest_retention.rs"]
mod proptest_retention;

use protobuf::Message;
use semantic_batch_support::{
    BatchFixture, DocSpec, edit_descriptor, edit_page, long_path_workspace, uniform_workspace,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    model::IndexPin,
    scip_raw::ScipCaptureError,
    semantic_batch::{
        AdmittedBatch, BatchCounters, BatchLimits, LookupBudget, StageInput, StageOwner,
        descriptor::Descriptor, limits, stage_batch, testing,
    },
    semantic_evidence::{Freshness, Resolution, SemanticPublication},
    semantic_import::{DestinationMutations, RejoinResult, join_staged},
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

/// Counts the bytes each thread requests and frees (layout sizes), so a test can compare the
/// join's live reservations with the Rust storage it really holds. SQLite and tree-sitter
/// allocate through the C allocator and are not counted, as the live budget excludes them.
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct Counting;

    thread_local! {
        static NET: Cell<i64> = const { Cell::new(0) };
        static PEAK: Cell<i64> = const { Cell::new(0) };
    }

    fn add(bytes: i64) {
        let _ = NET.try_with(|net| {
            let value = net.get() + bytes;
            net.set(value);
            let _ = PEAK.try_with(|peak| peak.set(peak.get().max(value)));
        });
    }

    // SAFETY: every call forwards to `System` with the caller's arguments unchanged.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            add(layout.size() as i64);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            add(-(layout.size() as i64));
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            add(layout.size() as i64);
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            add(new_size as i64 - layout.size() as i64);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static COUNTING: Counting = Counting;

    /// Runs `f`; returns its result and the most bytes this thread held at once during `f`,
    /// above what it held before.
    pub fn peak<R>(f: impl FnOnce() -> R) -> (R, u64) {
        let before = NET.with(Cell::get);
        PEAK.with(|peak| peak.set(before));
        let result = f();
        (
            result,
            u64::try_from(PEAK.with(Cell::get) - before).unwrap_or(0),
        )
    }
}

struct MemoryAdmission {
    pin: IndexPin,
    parsed: Descriptor,
    r1: trellis::native_evidence::Artifact,
    r1_sources: std::collections::BTreeMap<trellis::native_evidence::DocumentKey, Vec<u8>>,
    artifacts: Vec<Vec<u8>>,
    merged: trellis::scip_raw::CapturedScipInventory,
}

pub(crate) struct World {
    pub(crate) _state: tempfile::TempDir,
    pub(crate) _root: tempfile::TempDir,
    pub(crate) root: PathBuf,
    pub(crate) store: Store,
    pub(crate) index_dir: PathBuf,
    pub(crate) index_db: PathBuf,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) batches: std::cell::Cell<usize>,
}

pub(crate) fn world(populate: impl FnOnce(&Path)) -> World {
    world_with(populate, false)
}

/// `mcp` stages the virgin request queue before the first publication, as a daemon
/// would, so an MCP session can be served over this index.
pub(crate) fn world_with(populate: impl FnOnce(&Path), mcp: bool) -> World {
    let state = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    populate(&root);
    world_over(state, temp, root, mcp, |_| {})
}

/// A fresh index in a state directory of its own over the same checkout: the independent
/// reference for a history `world` ran. Its native revisions equal `world`'s while the
/// checkout is unchanged.
pub(crate) fn reference_world(world: &World) -> World {
    world_over(
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        world.root.clone(),
        false,
        |_| {},
    )
}

/// `_root` only keeps its directory alive; `root` is where the checkout lives.
fn world_over(
    state: tempfile::TempDir,
    temp: tempfile::TempDir,
    root: PathBuf,
    mcp: bool,
    edit_measured: impl FnOnce(&mut trellis::native_evidence::Artifact),
) -> World {
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), &root));
    if mcp {
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, mut native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    edit_measured(&mut native);
    let leader = store.publication_for_tests().unwrap();
    store
        .publish_native(
            &graph,
            &capture,
            &native,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    drop(leader);
    let identity = WorkspaceIdentity::discover(Some(&root), &root).unwrap();
    let roots =
        TopologyRoots::isolated_for_tests(state.path().join("cache"), state.path().join("data"));
    World {
        index_dir: roots.index_dir(&identity),
        index_db: roots.index_db(&identity),
        _state: state,
        _root: temp,
        root,
        store,
        cancel,
        batches: std::cell::Cell::new(0),
    }
}

impl World {
    /// S writes its work counts to `counts` (test support, on this store only).
    pub(crate) fn work_counts(&self, counts: &Path) {
        self.store.update_semantic_test_hooks_for_tests(|hooks| {
            hooks.work_counts_file = Some(counts.to_owned())
        });
    }

    /// Turns this store's in-S FULL oracle on or off.
    pub(crate) fn full_oracle(&self, on: bool) {
        self.store
            .update_semantic_test_hooks_for_tests(|hooks| hooks.full_oracle = on);
    }

    pub(crate) fn fixture(&self) -> BatchFixture {
        BatchFixture::from_published(&self.index_db, &self.root).synthetic()
    }

    pub(crate) fn batch_dir(&self) -> PathBuf {
        let number = self.batches.get();
        self.batches.set(number + 1);
        self.root.join(format!(".trellis-semantic-batch-{number}"))
    }

    pub(crate) fn write(&self, fixture: &BatchFixture) -> (PathBuf, String) {
        fixture.write(&self.batch_dir())
    }

    pub(crate) fn stage(
        &self,
        descriptor: &(PathBuf, String),
        limits: &BatchLimits,
        counters: &mut BatchCounters,
    ) -> anyhow::Result<AdmittedBatch> {
        stage_batch(
            &self.store,
            &StageInput::external(&self.root)?,
            StageOwner {
                request_id: "request-1",
                incarnation: "claim-1",
            },
            &descriptor.0,
            &descriptor.1,
            limits,
            counters,
            &self.cancel,
        )
    }

    pub(crate) fn admit(&self, descriptor: &(PathBuf, String)) -> anyhow::Result<AdmittedBatch> {
        self.stage(
            descriptor,
            &BatchLimits::PRODUCTION,
            &mut BatchCounters::default(),
        )
    }

    pub(crate) fn stage_dirs(&self) -> Vec<String> {
        fs::read_dir(&self.index_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("semantic-stage-"))
            .collect()
    }
}

fn detail(error: &anyhow::Error) -> String {
    match error.downcast_ref::<ScipCaptureError>() {
        Some(
            ScipCaptureError::InvalidAdmission(detail)
            | ScipCaptureError::InvalidArtifact(detail)
            | ScipCaptureError::LimitExceeded(detail),
        ) => detail.clone(),
        Some(other) => format!("{other:?}"),
        None => format!("{error:#}"),
    }
}

fn expect_err(result: anyhow::Result<AdmittedBatch>) -> anyhow::Error {
    match result {
        Ok(_) => panic!("admission unexpectedly succeeded"),
        Err(error) => error,
    }
}

fn two_languages(root: &Path) {
    uniform_workspace(root, &["java", "javascript"], 6);
}

fn full_fixture(world: &World) -> BatchFixture {
    let mut fixture = world.fixture().rows_per_page(4);
    for language in ["java", "javascript"] {
        let docs = fixture.paths(language);
        fixture.artifact(language, docs);
    }
    fixture
}

fn claim_count(batch: &mut AdmittedBatch) -> i64 {
    batch
        .stage_mut()
        .conn()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM claims", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn admission_stages_pages_sources_coverage_and_claims_then_cleans_up() {
    let world = world(two_languages);
    let descriptor = world.write(&full_fixture(&world));
    let mut counters = BatchCounters::default();
    let mut batch = world
        .stage(&descriptor, &BatchLimits::PRODUCTION, &mut counters)
        .unwrap();
    let stage_dir = batch.stage().dir().to_owned();
    assert_eq!(world.stage_dirs().len(), 1);
    assert!(stage_dir.join("artifact-0.scip").exists());
    let (sources, covered, claims, documents): (i64, i64, i64, i64) = {
        let conn = batch.stage_mut().conn().unwrap();
        (
            conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
                .unwrap(),
            conn.query_row(
                "SELECT COUNT(*) FROM coverage WHERE artifact IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            conn.query_row("SELECT COUNT(*) FROM claims", [], |r| r.get(0))
                .unwrap(),
            conn.query_row("SELECT COUNT(*) FROM documents", [], |r| r.get(0))
                .unwrap(),
        )
    };
    assert_eq!((sources, covered, documents), (12, 12, 12));
    assert_eq!(claims, 24, "one occurrence and one symbol per document");
    assert_eq!(counters.live_page_buffers_high_water, 1);
    assert_eq!(counters.live_unit_buffers_high_water, 1);
    assert_eq!(testing::whole_snapshot_reads(), 0);
    drop(batch);
    assert!(!stage_dir.exists());
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn failed_admission_removes_its_stage() {
    let world = world(two_languages);
    let mut fixture = full_fixture(&world);
    fixture.override_artifact_bytes(0, vec![]);
    let descriptor = world.write(&fixture);
    let error = expect_err(world.admit(&descriptor));
    assert_eq!(detail(&error), "missing artifact document");
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn memory_high_water_does_not_grow_with_document_count() {
    let run = |per_language: usize| {
        let world = world(|root| uniform_workspace(root, &["java", "javascript"], per_language));
        let mut fixture = world.fixture().rows_per_page(25);
        for language in ["java", "javascript"] {
            let docs = fixture.paths(language);
            fixture.artifact(language, docs);
        }
        let descriptor = world.write(&fixture);
        let mut counters = BatchCounters::default();
        let mut batch = world
            .stage(&descriptor, &BatchLimits::PRODUCTION, &mut counters)
            .unwrap();
        let claims = claim_count(&mut batch);
        (counters, claims, testing::whole_snapshot_reads())
    };
    let (small, small_claims, small_reads) = run(25);
    let (large, large_claims, large_reads) = run(100);
    assert_eq!(large_claims, 4 * small_claims);
    for (counters, reads) in [(&small, small_reads), (&large, large_reads)] {
        assert_eq!(counters.live_page_buffers_high_water, 1);
        assert_eq!(counters.live_unit_buffers_high_water, 1);
        assert_eq!(reads, 0);
    }
    assert_eq!(
        small.page_buffer_high_water_bytes,
        large.page_buffer_high_water_bytes
    );
    assert_eq!(
        small.unit_buffer_high_water_bytes,
        large.unit_buffer_high_water_bytes
    );
    assert_eq!(
        small.unit_reservation_high_water_bytes,
        large.unit_reservation_high_water_bytes
    );
}

type Edit = Box<dyn Fn(&mut Value)>;

fn descriptor_value(descriptor: &(PathBuf, String)) -> Value {
    serde_json::from_slice(&fs::read(&descriptor.0).unwrap()).unwrap()
}

#[test]
fn page_faults_fail_typed_through_production_admission() {
    let world = world(two_languages);
    let fixture = full_fixture(&world);
    let cases: Vec<(&str, Edit)> = vec![
        (
            "page ordinals",
            Box::new(|d| {
                let repeated = d["pages"][0].clone();
                d["pages"].as_array_mut().unwrap().insert(1, repeated);
            }),
        ),
        (
            "page ordinals",
            Box::new(|d| {
                d["pages"].as_array_mut().unwrap().remove(1);
            }),
        ),
        (
            "page order",
            Box::new(|d| {
                d["pages"].as_array_mut().unwrap().swap(0, 3);
            }),
        ),
        (
            "duplicate artifact",
            Box::new(|d| {
                let path = d["artifacts"][0]["relativePath"].clone();
                d["artifacts"][1]["relativePath"] = path;
            }),
        ),
        (
            "metadata binding",
            Box::new(|d| d["metadata"]["projectRoot"] = json!("file:///elsewhere")),
        ),
        (
            "producer profile pin",
            Box::new(|d| d["producer"]["version"] = json!("999")),
        ),
        (
            "invalid role path",
            Box::new(|d| d["pages"][0]["relativePath"] = json!("../outside.json")),
        ),
        (
            "selected role absent",
            Box::new(|d| d["pages"][0]["relativePath"] = json!("absent/page.json")),
        ),
    ];
    for (expected, edit) in cases {
        let written = world.write(&fixture);
        let descriptor = edit_descriptor(&written.0, edit);
        let error = expect_err(world.admit(&descriptor));
        assert_eq!(detail(&error), expected, "{error:#}");
        assert!(world.stage_dirs().is_empty());
    }
}

#[test]
fn unretained_revision_is_capture_unavailable() {
    let world = world(two_languages);
    let written = world.write(&full_fixture(&world));
    let descriptor = edit_descriptor(&written.0, |d| {
        d["sourceRevision"] = json!("not-a-retained-revision")
    });
    let error = expect_err(world.admit(&descriptor));
    assert!(
        error
            .to_string()
            .contains("capture_unavailable: captured revision not retained"),
        "{error:#}"
    );
}

#[test]
fn streamed_inventory_mismatch_with_retained_manifest_fails_typed() {
    let world = world(two_languages);
    let fixture = full_fixture(&world);
    let cases: [(&str, Edit); 2] = [
        (
            "captured source mismatch",
            Box::new(|page| page["rows"][0]["contentHash"] = json!("0".repeat(64))),
        ),
        (
            "missing captured source",
            Box::new(|page| page["rows"][0]["relativePath"] = json!("java/u00000.javb")),
        ),
    ];
    for (expected, edit) in cases {
        let written = world.write(&fixture);
        let descriptor = edit_page(&written.0, 0, &world.root, |page| edit(page));
        let error = expect_err(world.admit(&descriptor));
        assert_eq!(detail(&error), expected, "{error:#}");
    }
}

#[test]
fn source_and_coverage_row_faults_fail_typed() {
    let world = world(two_languages);
    let fixture = full_fixture(&world);
    // Pages 0..=2 hold sources (12 rows at 4 per page); pages 3..=5 hold coverage.
    let cases: [(usize, &str, Edit); 5] = [
        (
            0,
            "duplicate source path",
            Box::new(|page| {
                let first = page["rows"][0].clone();
                page["rows"][1] = first;
            }),
        ),
        (
            0,
            "unsorted source rows",
            Box::new(|page| page["rows"].as_array_mut().unwrap().swap(0, 1)),
        ),
        (
            3,
            "unsorted coverage rows",
            Box::new(|page| page["rows"].as_array_mut().unwrap().swap(0, 1)),
        ),
        (
            3,
            "coverage disposition",
            Box::new(|page| page["rows"][0]["exclusion"] = json!("failed")),
        ),
        (
            3,
            "unbound coverage path",
            Box::new(|page| page["rows"][0]["relativePath"] = json!("java/u00000.javb")),
        ),
    ];
    for (entry, expected, edit) in cases {
        let written = world.write(&fixture);
        let descriptor = edit_page(&written.0, entry, &world.root, |page| edit(page));
        let error = expect_err(world.admit(&descriptor));
        assert_eq!(detail(&error), expected, "{error:#}");
    }
}

#[test]
fn artifact_faults_fail_typed() {
    let world = world(two_languages);
    let mut fixture = full_fixture(&world);
    let docs = fixture.paths("java");
    // Bytes carry one document too many, one too few, and a repeat.
    let mut extra = docs.clone();
    extra.push(DocSpec::new("javascript/u00000.js"));
    let mut short = docs.clone();
    short.pop();
    let mut repeated = docs.clone();
    repeated.push(docs[0].clone());
    for (bytes, expected) in [
        (extra, "unlisted document"),
        (short, "missing artifact document"),
        (repeated, "duplicate document path"),
    ] {
        fixture.override_artifact_bytes(0, bytes);
        let error = expect_err(world.admit(&world.write(&fixture)));
        assert_eq!(detail(&error), expected, "{error:#}");
    }
    let written = world.write(&full_fixture(&world));
    let artifact = world.root.join(
        descriptor_value(&written)["artifacts"][0]["relativePath"]
            .as_str()
            .unwrap(),
    );
    let mut bytes = fs::read(&artifact).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&artifact, bytes).unwrap();
    let error = expect_err(world.admit(&written));
    assert_eq!(detail(&error), "artifact digest");
}

#[test]
fn page_artifact_and_staging_limits_are_typed() {
    let world = world(two_languages);
    let written = world.write(&full_fixture(&world));
    let cases = [
        (
            BatchLimits {
                page_rows: 2,
                ..BatchLimits::PRODUCTION
            },
            "page rows",
        ),
        (
            BatchLimits {
                pages: 2,
                ..BatchLimits::PRODUCTION
            },
            "pages",
        ),
        (
            BatchLimits {
                artifacts: 1,
                ..BatchLimits::PRODUCTION
            },
            "artifacts",
        ),
        (
            BatchLimits {
                artifact_bytes: 16,
                ..BatchLimits::PRODUCTION
            },
            "artifact bytes",
        ),
        (
            BatchLimits {
                source_documents: 5,
                ..BatchLimits::PRODUCTION
            },
            "source documents",
        ),
        (
            BatchLimits {
                staging_bytes: 1,
                ..BatchLimits::PRODUCTION
            },
            "staging bytes",
        ),
        (
            BatchLimits {
                disk_growth_bytes: 1,
                ..BatchLimits::PRODUCTION
            },
            "operation disk growth",
        ),
        (
            BatchLimits {
                unit_expansion_bytes: 8,
                ..BatchLimits::PRODUCTION
            },
            "unit expansion",
        ),
    ];
    for (limits, expected) in cases {
        let error = expect_err(world.stage(&written, &limits, &mut BatchCounters::default()));
        assert_eq!(detail(&error), expected, "{error:#}");
        assert!(world.stage_dirs().is_empty());
    }
}

/// The real cap, not a test override: the first byte past 256 MiB is refused typed before any
/// artifact byte is read, and the last byte within it is not.
#[test]
fn production_artifact_cap_refuses_one_byte_over_256_mib() {
    let world = world(two_languages);
    let written = world.write(&full_fixture(&world));
    let declare = |byte_length: u64| {
        edit_descriptor(&written.0, |descriptor| {
            let others: u64 = descriptor["artifacts"].as_array().unwrap()[1..]
                .iter()
                .map(|artifact| artifact["byteLength"].as_u64().unwrap())
                .sum();
            descriptor["artifacts"][0]["byteLength"] = json!(byte_length);
            descriptor["totals"]["artifactBytes"] = json!(byte_length + others);
        })
    };
    let cap = 256 * 1024 * 1024;
    assert_eq!(BatchLimits::PRODUCTION.artifact_bytes, cap);
    let error = expect_err(world.admit(&declare(cap + 1)));
    assert!(
        matches!(error.downcast_ref::<ScipCaptureError>(),
            Some(ScipCaptureError::LimitExceeded(name)) if name == "artifact bytes"),
        "{error:#}"
    );
    assert!(world.stage_dirs().is_empty());
    // At the cap the descriptor passes and only the actual bytes disagree with it.
    let error = expect_err(world.admit(&declare(cap)));
    assert_eq!(detail(&error), "artifact length", "{error:#}");
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn partial_coverage_stages_exclusions() {
    let world = world(two_languages);
    let mut fixture = world.fixture().rows_per_page(5);
    let java = fixture.paths("java");
    fixture.artifact("java", java);
    fixture.exclude("javascript", "javascript/u00001.js", "unsupported");
    let mut batch = world.admit(&world.write(&fixture)).unwrap();
    let excluded: Vec<String> = {
        let conn = batch.stage_mut().conn().unwrap();
        let mut statement = conn
            .prepare(
                "SELECT exclusion FROM coverage WHERE exclusion IS NOT NULL ORDER BY source_ord",
            )
            .unwrap();
        statement
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(excluded.len(), 6);
    assert!(excluded.contains(&"unsupported".to_string()));
    assert_eq!(batch.descriptor().totals.excluded_documents, 6);
}

#[test]
fn long_paths_stage_within_page_limits() {
    let world = world(|root| long_path_workspace(root, &["java", "rust"], 4, 120));
    let mut fixture = world.fixture().rows_per_page(3);
    for language in ["java", "rust"] {
        let docs = fixture.paths(language);
        fixture.artifact(language, docs);
    }
    let batch = world.admit(&world.write(&fixture)).unwrap();
    assert_eq!(batch.descriptor().totals.source_documents, 8);
}

#[test]
fn native_reader_streams_the_stored_inventory_in_order() {
    let world = world(two_languages);
    let pin = world.store.index_baseline().unwrap();
    let (artifact, _) = world.store.retained_native_snapshot_at(pin).unwrap();
    let streamed = world
        .store
        .with_native_reader(pin, |reader| {
            let mut stream = reader.inventory()?;
            let mut documents = vec![];
            while let Some(document) = stream.next_document()? {
                documents.push(document);
            }
            Ok(documents)
        })
        .unwrap();
    assert_eq!(streamed, artifact.revision.documents);
}

#[test]
fn cache_budget_fits_sixty_four_mebibytes() {
    let world = world(two_languages);
    let pin = world.store.index_baseline().unwrap();
    let reader_kib = world
        .store
        .with_native_reader(pin, |reader| reader.cache_size_kib())
        .unwrap();
    // The publication writer's own page cache, as the connection reports it just before commit.
    let descriptor = world.write(&full_fixture(&world));
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let mut caches = (0i64, 0i64);
    world
        .store
        .publish_semantic_batch_observing_for_tests(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &world.cancel,
            |db| {
                caches = (
                    db.pragma_query_value(None, "cache_size", |row| row.get(0))?,
                    db.pragma_query_value(Some("stage"), "cache_size", |row| row.get(0))?,
                );
                Ok(())
            },
        )
        .unwrap();
    let (writer_kib, attached_kib) = (-caches.0, -caches.1);
    assert_eq!(writer_kib as u64, limits::BATCH_WRITER_CACHE_KIB);
    assert_eq!(attached_kib as u64, limits::STAGE_ATTACH_CACHE_KIB);
    let kib = |bytes: u64| bytes / 1024;
    let total = limits::STAGE_CACHE_KIB
        + attached_kib as u64
        + kib(BatchLimits::PRODUCTION.document_cache_bytes)
        + kib(limits::IO_BUFFER_BYTES * limits::IO_BUFFERS)
        + reader_kib as u64
        + writer_kib as u64;
    assert!(
        total <= kib(BatchLimits::PRODUCTION.cache_bytes),
        "{total} KiB"
    );
}

impl World {
    pub(crate) fn republish(&self) {
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(self.root.clone()),
            self.store.root_id(),
            &self.cancel,
            |_| {},
        )
        .unwrap();
        let leader = self.store.publication_for_tests().unwrap();
        self.store
            .publish_native(
                &graph,
                &capture,
                &native,
                &leader,
                self.store.index_baseline().unwrap(),
                &self.cancel,
            )
            .unwrap();
        drop(leader);
        // Native N first, then the bounded semantic S the checkout worker would run.
        self.store
            .catch_up_semantic_for_tests(&self.cancel)
            .unwrap();
    }

    pub(crate) fn join_with(
        &self,
        descriptor: &(PathBuf, String),
        limits: &BatchLimits,
        mutations: DestinationMutations,
    ) -> anyhow::Result<(
        AdmittedBatch,
        trellis::semantic_batch::JoinedBatch,
        BatchCounters,
    )> {
        testing::stage_and_join_admitted(
            &self.store,
            &self.root,
            &descriptor.0,
            &descriptor.1,
            limits,
            mutations,
            &self.cancel,
        )
    }

    /// The whole-publication validator the memory path runs, over `publication`: it recomputes
    /// freshness independently and runs the three cross-row checks the staged join's closure
    /// queries do not repeat (contradictory resolved call targets, coverage observed roles).
    pub(crate) fn full_validation(
        &self,
        descriptor: &(PathBuf, String),
        mutations: DestinationMutations,
        publication: &SemanticPublication,
    ) -> anyhow::Result<()> {
        let MemoryAdmission {
            pin,
            parsed,
            r1,
            r1_sources,
            artifacts,
            merged,
        } = self.memory_admission(descriptor);
        let (toolchain, config, dependencies) =
            self.store.retained_native_components_at(pin).unwrap();
        let head = self.store.index_baseline().unwrap();
        let (mut destination, _) = self.store.retained_native_snapshot_at(head).unwrap();
        if r1.revision.id != destination.revision.id {
            mutations.apply(&mut destination.declarations, &mut destination.references);
        }
        let producer = parsed.check_producer().unwrap().producer();
        let captured = trellis::semantic_evidence::CapturedComponents {
            producer_executables: Default::default(),
            artifacts: artifacts
                .into_iter()
                .map(|bytes| {
                    (
                        (
                            producer.id.clone(),
                            trellis::native_ids::digest(b"", &bytes),
                        ),
                        bytes,
                    )
                })
                .collect(),
            sources: r1_sources,
            captured_revision: r1.revision.clone(),
            native_toolchain: toolchain.clone(),
            native_config: config.clone(),
            native_dependencies: dependencies.clone(),
            requested_producers: vec![producer],
            toolchain: trellis::native_ids::canonical(&toolchain),
            config: trellis::native_ids::canonical(&json!(config)),
            dependency: trellis::native_ids::canonical(&json!(dependencies)),
            native_extraction_components: Default::default(),
        };
        trellis::semantic_evidence::validate_evidence_profile_pinned_for_tests(
            publication,
            &destination,
            &captured,
            &merged,
        )
    }

    /// The batch decoded in memory: its descriptor, the captured native revision, the original
    /// artifact bytes and the merged inventory of every artifact.
    fn memory_admission(&self, descriptor: &(PathBuf, String)) -> MemoryAdmission {
        self.try_memory_admission(descriptor).unwrap()
    }

    fn try_memory_admission(
        &self,
        descriptor: &(PathBuf, String),
    ) -> Result<MemoryAdmission, ScipCaptureError> {
        self.try_memory_admission_with(descriptor, &BatchLimits::PRODUCTION)
    }

    fn try_memory_admission_with(
        &self,
        descriptor: &(PathBuf, String),
        limits: &BatchLimits,
    ) -> Result<MemoryAdmission, ScipCaptureError> {
        let bytes = fs::read(&descriptor.0).unwrap();
        let parsed = Descriptor::parse(&bytes).unwrap();
        let pin = self
            .store
            .retained_native_pin_for(&parsed.source_revision, &parsed.source_set.id)
            .unwrap();
        let (r1, r1_sources) = self.store.retained_native_snapshot_at(pin).unwrap();
        let pages: Vec<Vec<u8>> = parsed
            .pages
            .iter()
            .map(|page| fs::read(self.root.join(&page.relative_path)).unwrap())
            .collect();
        let artifacts: Vec<Vec<u8>> = parsed
            .artifacts
            .iter()
            .map(|artifact| fs::read(self.root.join(&artifact.relative_path)).unwrap())
            .collect();
        let page_refs: Vec<&[u8]> = pages.iter().map(Vec::as_slice).collect();
        let artifact_refs: Vec<&[u8]> = artifacts.iter().map(Vec::as_slice).collect();
        let inventories = testing::admit_in_memory_with_limits(
            &self.root,
            &r1,
            &r1_sources,
            &self.store.retained_native_components_at(pin).unwrap().1,
            &bytes,
            &page_refs,
            &artifact_refs,
            limits,
            &self.cancel,
        )?;
        let mut merged = inventories[0].clone();
        merged.claims = inventories
            .iter()
            .flat_map(|inventory| inventory.claims.clone())
            .collect();
        merged.claims.sort_by(|a, b| {
            (
                a.language.as_bytes(),
                a.envelope.relative_path.as_bytes(),
                &a.canonical_bytes,
            )
                .cmp(&(
                    b.language.as_bytes(),
                    b.envelope.relative_path.as_bytes(),
                    &b.canonical_bytes,
                ))
        });
        merged.artifact_hashes = inventories
            .iter()
            .flat_map(|inventory| inventory.artifact_hashes.clone())
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        merged.exclusions = inventories
            .iter()
            .flat_map(|inventory| inventory.exclusions.clone())
            .filter(|e| seen.insert((e.language.clone(), e.relative_path.clone())))
            .collect();
        merged.capped_documents = inventories
            .iter()
            .flat_map(|inventory| inventory.capped_documents.clone())
            .collect();
        Ok(MemoryAdmission {
            pin,
            parsed,
            r1,
            r1_sources,
            artifacts,
            merged,
        })
    }

    /// The publication the in-memory join builds from the same batch bytes.
    pub(crate) fn memory_publication(
        &self,
        descriptor: &(PathBuf, String),
        mutations: DestinationMutations,
    ) -> SemanticPublication {
        self.try_memory_publication(descriptor, mutations).unwrap()
    }

    pub(crate) fn try_memory_publication(
        &self,
        descriptor: &(PathBuf, String),
        mutations: DestinationMutations,
    ) -> anyhow::Result<SemanticPublication> {
        self.memory_rejoin(descriptor, mutations)
            .map(|result| result.publication)
    }

    pub(crate) fn memory_rejoin(
        &self,
        descriptor: &(PathBuf, String),
        mutations: DestinationMutations,
    ) -> anyhow::Result<trellis::semantic_import::RejoinResult> {
        self.memory_rejoin_with(descriptor, mutations, &BatchLimits::PRODUCTION)
    }

    pub(crate) fn memory_rejoin_with(
        &self,
        descriptor: &(PathBuf, String),
        mutations: DestinationMutations,
        limits: &BatchLimits,
    ) -> anyhow::Result<trellis::semantic_import::RejoinResult> {
        self.memory_rejoin_with_references(descriptor, mutations, limits, &Default::default())
            .map(|(result, _)| result)
    }

    fn memory_rejoin_with_references(
        &self,
        descriptor: &(PathBuf, String),
        mutations: DestinationMutations,
        limits: &BatchLimits,
        covered: &std::collections::BTreeSet<trellis::native_evidence::DocumentKey>,
    ) -> anyhow::Result<(
        RejoinResult,
        trellis::semantic_evidence::ProducerReferenceEvidence,
    )> {
        let MemoryAdmission {
            parsed,
            r1,
            r1_sources,
            merged,
            ..
        } = self.try_memory_admission_with(descriptor, limits)?;
        let head = self.store.index_baseline().unwrap();
        let (mut destination, destination_sources) =
            self.store.retained_native_snapshot_at(head).unwrap();
        if r1.revision.id != destination.revision.id {
            mutations.apply(&mut destination.declarations, &mut destination.references);
        }
        let producer = parsed.check_producer().unwrap().producer();
        let basis = r1
            .revision
            .documents
            .iter()
            .filter(|document| {
                producer.languages.iter().any(|language| {
                    serde_json::to_value(language).unwrap() == json!(document.key.language)
                })
            })
            .map(|document| {
                let artifact = parsed
                    .artifacts
                    .iter()
                    .find(|a| a.languages.contains(&document.key.language))
                    .unwrap_or(&parsed.artifacts[0]);
                (
                    document.key.clone(),
                    trellis::semantic_evidence::SemanticBasis {
                        producer_id: producer.id.clone(),
                        producer_version: producer.version.clone(),
                        producer_hash: producer.executable_hash.clone(),
                        artifact_hash: artifact.sha256.clone(),
                        language: serde_json::from_value(json!(document.key.language)).unwrap(),
                        source_set_id: document.key.source_set_id.clone(),
                        revision_id: r1.revision.id.clone(),
                        source_manifest_hash: merged.source_manifest_hash.clone(),
                        toolchain_hash: r1.revision.toolchain_hash.clone(),
                        config_hash: r1.revision.config_hash.clone(),
                        dependency_hash: r1.revision.dependency_hash.clone(),
                        lookup_dependencies: vec![],
                    },
                )
            })
            .collect();
        RejoinResult::with_reference_evidence_for_tests(
            &merged,
            &r1,
            &r1_sources,
            &destination,
            &destination_sources,
            producer,
            &basis,
            parsed.producer.position_encoding,
            covered,
        )
    }
}

/// The per-language claim tallies of a report, by language name.
fn report_tallies(report: &Value) -> std::collections::BTreeMap<String, [u64; 5]> {
    report["languages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let count = |name: &str| row[name].as_u64().unwrap();
            (
                row["language"].as_str().unwrap().to_owned(),
                [
                    count("requested"),
                    count("matched"),
                    count("skipped"),
                    count("ambiguous"),
                    count("unsupported"),
                ],
            )
        })
        .collect()
}

fn assert_same_publication(staged: &SemanticPublication, memory: &SemanticPublication, case: &str) {
    assert_eq!(staged.coverage, memory.coverage, "{case}: coverage");
    assert_eq!(staged.provenance, memory.provenance, "{case}: provenance");
    assert_eq!(staged.symbols, memory.symbols, "{case}: symbols");
    assert_eq!(
        staged.declaration_bindings, memory.declaration_bindings,
        "{case}: declaration bindings"
    );
    assert_eq!(staged.references, memory.references, "{case}: references");
    assert_eq!(
        staged.call_bindings, memory.call_bindings,
        "{case}: call bindings"
    );
    assert_eq!(
        staged.type_relationships, memory.type_relationships,
        "{case}: type relationships"
    );
}

/// Byte-offset `(line, column)` of every `needle` in `source`.
fn positions(source: &str, needle: &str) -> Vec<(i32, i32)> {
    source
        .match_indices(needle)
        .map(|(start, _)| {
            let prefix = &source[..start];
            let line = prefix.bytes().filter(|b| *b == b'\n').count() as i32;
            let column = prefix.rsplit('\n').next().unwrap().len() as i32;
            (line, column)
        })
        .collect()
}

fn calls_source(count: usize, separator: &str) -> String {
    format!(
        "function run(){{ /* \u{1F600} */{separator}{}{separator}}}",
        format!("f();{separator}").repeat(count)
    )
}

fn calls_doc(source: &str) -> DocSpec {
    let mut doc = DocSpec::new("A.js");
    for (line, column) in positions(source, "f()") {
        doc = doc.occurrence(
            &[line, column, column + 1],
            &[line, column, column + 3],
            "external pkg f.",
            0,
        );
    }
    doc
}

pub(crate) const DEFINITIONS_A: &str = "function run(){ target(); }\n";
pub(crate) const DEFINITIONS_B: &str = "function target(){ }\n";
const JAVA_TYPES: &str = "class B {}\nclass A extends B {}\n";

pub(crate) fn definitions_docs() -> (DocSpec, DocSpec) {
    (
        DocSpec::new("src/A.js")
            .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
            .occurrence(&[0, 16, 22], &[0, 16, 24], "pkg target.", 0)
            .symbol("pkg run.", 17, &[]),
        DocSpec::new("src/B.js")
            .occurrence(&[0, 9, 15], &[], "pkg target.", 1)
            .symbol("pkg target.", 17, &[]),
    )
}

fn java_doc() -> DocSpec {
    DocSpec::new("J.java")
        .occurrence(&[0, 6, 7], &[], "pkg B#", 1)
        .occurrence(&[1, 6, 7], &[], "pkg A#", 1)
        .occurrence(&[1, 16, 17], &[], "pkg B#", 0)
        .symbol("pkg B#", 7, &[])
        .symbol("pkg A#", 7, &["pkg B#"])
}

pub(crate) fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
}

fn one_artifact_per_language(world: &World, docs: Vec<(&str, Vec<DocSpec>)>) -> (PathBuf, String) {
    let mut fixture = world.fixture();
    for (language, specs) in docs {
        fixture.artifact(language, specs);
    }
    world.write(&fixture)
}

pub(crate) fn definitions_world() -> World {
    world(|root| {
        write_files(
            root,
            &[("src/A.js", DEFINITIONS_A), ("src/B.js", DEFINITIONS_B)],
        )
    })
}

/// #576: through staging, a use of a symbol defined only in a source Trellis didn't read stays
/// unresolved, never external, and both join stores agree. The readable control resolves it.
#[test]
fn a_symbol_defined_only_in_a_skipped_source_stays_unresolved_through_staging() {
    let definer = "function run() {}\n";
    for (bytes, skipped) in [
        (definer.as_bytes().to_vec(), false),
        ([definer.as_bytes(), b"// caf\xe9\n"].concat(), true),
    ] {
        let world = world(|root| {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/A.js"), &bytes).unwrap();
            fs::write(root.join("src/B.js"), "run();\n").unwrap();
        });
        let descriptor = one_artifact_per_language(
            &world,
            vec![(
                "javascript",
                vec![
                    DocSpec::new("src/A.js")
                        .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
                        .symbol("pkg run.", 17, &[]),
                    DocSpec::new("src/B.js").occurrence(&[0, 0, 3], &[], "pkg run.", 0),
                ],
            )],
        );
        let (mut admitted, _, _) = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let memory = world
            .memory_rejoin(&descriptor, DestinationMutations::default())
            .unwrap()
            .publication;
        assert_same_publication(&staged, &memory, "skipped definer");
        let uses: Vec<_> = staged
            .references
            .iter()
            .filter(|r| r.document.path == "src/B.js")
            .map(|r| r.resolution)
            .collect();
        assert!(!uses.is_empty());
        let expected = if skipped {
            Resolution::Unresolved
        } else {
            Resolution::Resolved
        };
        assert!(uses.iter().all(|r| *r == expected), "{skipped}: {uses:?}");
    }
}

#[test]
fn staged_and_memory_join_stores_produce_identical_publications() {
    let check = |world: &World, descriptor: &(PathBuf, String), mutations, case: &str| {
        let (mut admitted, sealed, _) = world
            .join_with(descriptor, &BatchLimits::PRODUCTION, mutations)
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let rejoined = world.memory_rejoin(descriptor, mutations).unwrap();
        let memory = rejoined.publication;
        assert_same_publication(&staged, &memory, case);
        assert_eq!(
            report_tallies(sealed.report()),
            report_tallies(&rejoined.report),
            "{case}: report tallies"
        );
        let full = world.full_validation(descriptor, mutations, &staged);
        let reference = world.full_validation(descriptor, mutations, &memory);
        assert_eq!(
            full.is_ok(),
            reference.is_ok(),
            "{case}: {full:?} {reference:?}"
        );
        (staged, memory)
    };
    for (separator, name) in [(" ", "single-line"), ("\r\n", "multi-line")] {
        let source = calls_source(24, separator);
        let world = world(|root| write_files(root, &[("A.js", &source)]));
        let descriptor =
            one_artifact_per_language(&world, vec![("javascript", vec![calls_doc(&source)])]);
        let (staged, _) = check(&world, &descriptor, DestinationMutations::default(), name);
        assert_eq!(staged.references.len(), 24, "{name}");
        assert_eq!(staged.call_bindings.len(), 24, "{name}");
    }
    let hooks = [
        DestinationMutations::default(),
        DestinationMutations {
            duplicate_b_target: true,
            ..Default::default()
        },
        DestinationMutations {
            duplicate_a_reference: true,
            ..Default::default()
        },
        DestinationMutations {
            missing_a_reference: true,
            ..Default::default()
        },
    ];
    let (a, b) = definitions_docs();
    for (changed, label) in [(false, "same revision"), (true, "changed destination")] {
        let world = definitions_world();
        let descriptor =
            one_artifact_per_language(&world, vec![("javascript", vec![a.clone(), b.clone()])]);
        if changed {
            write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
            world.republish();
        }
        for (index, hook) in hooks.iter().enumerate() {
            let case = format!("{label}, hook {index}");
            let (staged, _) = check(&world, &descriptor, *hook, &case);
            if index == 0 {
                assert!(
                    staged.references.iter().any(|r| r.spelling == "target"),
                    "{case}"
                );
                assert!(!staged.call_bindings.is_empty(), "{case}");
            }
            // `target()` is a plain call of a free function (#470): direct exactly while it
            // settles resolved, on both paths (`check` compared them), also under rejoin and
            // a destination that makes the target ambiguous.
            for binding in &staged.call_bindings {
                assert_eq!(
                    binding.dispatch == trellis::semantic_evidence::Dispatch::Direct,
                    binding.resolution == Resolution::Resolved,
                    "{case}: {binding:?}"
                );
            }
        }
    }
    let java_world = world(|root| write_files(root, &[("J.java", JAVA_TYPES)]));
    let descriptor = one_artifact_per_language(&java_world, vec![("java", vec![java_doc()])]);
    let (staged, _) = check(
        &java_world,
        &descriptor,
        DestinationMutations::default(),
        "java types",
    );
    assert_eq!(staged.type_relationships.len(), 1);
    // Dispatch shapes (#470) on both paths: `new` of a class by identifier and by dotted name
    // is constructor, a plain call of a free function is direct; a class called without `new`
    // and a member call of the same free function stay unknown.
    let source =
        "class W {}\nfunction m(o){ new W(); new o.W(); W(); h(); o.h(); }\nfunction h(){}\n";
    let world = world(|root| write_files(root, &[("D.js", source)]));
    let mut doc = DocSpec::new("D.js")
        .symbol("pkg W#", 7, &[])
        .symbol("pkg h().", 17, &[]);
    for (needle, nth, symbol, roles) in [
        ("W", 0, "pkg W#", 1),
        ("h", 2, "pkg h().", 1),
        ("W", 1, "pkg W#", 0),
        ("W", 2, "pkg W#", 0),
        ("W", 3, "pkg W#", 0),
        ("h", 0, "pkg h().", 0),
        ("h", 1, "pkg h().", 0),
    ] {
        doc = occ_at(doc, source, (needle, nth), None, symbol, roles);
    }
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![doc])]);
    let (staged, _) = check(
        &world,
        &descriptor,
        DestinationMutations::default(),
        "dispatch shapes",
    );
    let mut dispatches: Vec<_> = staged
        .call_bindings
        .iter()
        .map(|b| {
            assert_eq!(b.resolution, Resolution::Resolved);
            let range = &b.join.anchor.range;
            (range.start, &source[range.start - 2..range.end], b.dispatch)
        })
        .collect();
    dispatches.sort_by_key(|(start, _, _)| *start);
    use trellis::semantic_evidence::Dispatch::{Constructor, Direct, Unknown};
    assert_eq!(
        dispatches
            .into_iter()
            .map(|(_, text, dispatch)| (text, dispatch))
            .collect::<Vec<_>>(),
        [
            ("w W", Constructor),
            ("o.W", Constructor),
            ("; W", Unknown),
            ("; h", Direct),
            ("o.h", Unknown),
        ]
    );
}

/// Adds an occurrence of the `nth` `needle` in `source`. `enclosing` is the byte length of the
/// enclosing call expression starting at the same position.
fn occ_at(
    doc: DocSpec,
    source: &str,
    (needle, nth): (&str, usize),
    enclosing: Option<usize>,
    symbol: &str,
    roles: i32,
) -> DocSpec {
    let (line, column) = positions(source, needle)[nth];
    let width = needle.len() as i32;
    let enclosing = enclosing
        .map(|length| vec![line, column, column + length as i32])
        .unwrap_or_default();
    doc.occurrence(&[line, column, column + width], &enclosing, symbol, roles)
}

const OVERRIDE_JAVA: &str =
    "class Base { void f(int x) {} } class Child extends Base { void f(int x) {} }";

/// Base and Child with an overridden `f`, symbols named by `suffix`.
fn override_doc(path: &str, source: &str, suffix: &str) -> DocSpec {
    let base = format!("pkg Base{suffix}#");
    let child = format!("pkg Child{suffix}#");
    let base_f = format!("pkg Base{suffix}#f(I).");
    let child_f = format!("pkg Child{suffix}#f(I).");
    let mut doc = DocSpec::new(path);
    for (needle, nth, symbol, roles) in [
        (format!("Base{suffix}"), 0, &base, 1),
        (format!("Child{suffix}"), 0, &child, 1),
        (format!("Base{suffix}"), 1, &base, 8),
        ("f(int".to_owned(), 0, &base_f, 1),
        ("f(int".to_owned(), 1, &child_f, 1),
    ] {
        let width = if needle == "f(int" { 1 } else { needle.len() };
        let (line, column) = positions(source, &needle)[nth];
        doc = doc.occurrence(&[line, column, column + width as i32], &[], symbol, roles);
    }
    doc.symbol(&base, 7, &[])
        .symbol(&child, 7, &[&base])
        .symbol(&base_f, 26, &[])
        .symbol(&child_f, 26, &[&base_f])
}

struct Fixture {
    name: &'static str,
    files: Vec<(String, String)>,
    artifacts: Vec<(&'static str, Vec<DocSpec>)>,
}

/// The complexity fixtures of `src/semantic_import_complexity_tests.rs`, as batches: Java
/// override endpoints, a local method in another document, method multiplicity (several
/// documents and a duplicate native method), enum checks, nested invocation ranges and a
/// native gap that makes anchors unsupported.
fn complexity_fixtures() -> Vec<Fixture> {
    let mut fixtures = Vec::new();
    fixtures.push(Fixture {
        name: "java override endpoints",
        files: vec![("O.java".into(), OVERRIDE_JAVA.into())],
        artifacts: vec![("java", vec![override_doc("O.java", OVERRIDE_JAVA, "")])],
    });

    let other = "class Other { void f() {} }";
    let local_a = occ_at(
        DocSpec::new("A.java"),
        OVERRIDE_JAVA,
        ("f(int", 0),
        None,
        "local 7",
        1,
    );
    let local_a = occ_at(
        local_a,
        OVERRIDE_JAVA,
        ("f(int", 1),
        None,
        "pkg Child#f().",
        1,
    )
    .symbol("pkg Child#f().", 26, &["local 7"])
    .symbol("local 7", 26, &[]);
    let local_b = occ_at(
        DocSpec::new("B.java"),
        other,
        ("f()", 0),
        None,
        "local 7",
        1,
    )
    .symbol("local 7", 26, &[]);
    fixtures.push(Fixture {
        name: "local method in another document",
        files: vec![
            ("A.java".into(), OVERRIDE_JAVA.into()),
            ("B.java".into(), other.into()),
        ],
        artifacts: vec![("java", vec![local_a, local_b])],
    });

    // Java overrides whose target method lives in another document: the global method
    // summary, not the overriding document, supplies the target and its owner predicate.
    let child = "class Child extends Base { void f() {} }";
    let child_doc = |base_f: &str| {
        let doc = DocSpec::new("A.java");
        let doc = occ_at(doc, child, ("Child", 0), None, "pkg Child#", 1);
        let doc = occ_at(doc, child, ("Base", 0), None, "pkg Base#", 8);
        occ_at(doc, child, ("f", 0), None, "pkg Child#f().", 1)
            .symbol("pkg Child#", 7, &["pkg Base#"])
            .symbol("pkg Child#f().", 26, &[base_f])
    };
    let script_base = "class Base { f() {} }";
    let script_doc = occ_at(
        DocSpec::new("B.js"),
        script_base,
        ("Base", 0),
        None,
        "pkg Base#",
        1,
    );
    let script_doc = occ_at(script_doc, script_base, ("f", 0), None, "pkg Base#f().", 1)
        .symbol("pkg Base#", 7, &[])
        .symbol("pkg Base#f().", 26, &[]);
    fixtures.push(Fixture {
        name: "java override owner in another language",
        files: vec![
            ("A.java".into(), child.into()),
            ("B.js".into(), script_base.into()),
        ],
        artifacts: vec![
            ("java", vec![child_doc("pkg Base#f().")]),
            ("javascript", vec![script_doc]),
        ],
    });
    // The foreign method's owner type is named by a different symbol, so its owner predicate
    // fails and no override may be published. A lookup confined to the overriding document
    // would miss the method and publish one.
    let java_base = "class Base { void f() {} }";
    let mismatched = occ_at(
        DocSpec::new("B.java"),
        java_base,
        ("Base", 0),
        None,
        "pkg Other#",
        1,
    );
    let mismatched = occ_at(mismatched, java_base, ("f", 0), None, "pkg Base#f().", 1)
        .symbol("pkg Other#", 7, &[])
        .symbol("pkg Base#f().", 26, &[]);
    fixtures.push(Fixture {
        name: "foreign java method owner predicate fails",
        files: vec![
            ("A.java".into(), child.into()),
            ("B.java".into(), java_base.into()),
        ],
        artifacts: vec![("java", vec![child_doc("pkg Base#f()."), mismatched])],
    });

    let mut files = Vec::new();
    let mut docs = Vec::new();
    for ordinal in 0..3 {
        let source = OVERRIDE_JAVA
            .replace("Base", &format!("Base{ordinal}"))
            .replace("Child", &format!("Child{ordinal}"));
        let path = format!("M{ordinal}.java");
        docs.push(override_doc(&path, &source, &ordinal.to_string()));
        files.push((path, source));
    }
    let duplicate = "class Base9 { void f(int x) {} void f(int x) {} } class Child9 extends Base9 { void f(int x) {} }";
    let mut doc = DocSpec::new("D.java");
    for (needle, nth, symbol, roles) in [
        ("Base9", 0, "pkg Base9#", 1),
        ("Child9", 0, "pkg Child9#", 1),
        ("f(int", 0, "pkg Base9#f(I).", 1),
        ("f(int", 1, "pkg Base9#f(I).", 1),
        ("f(int", 2, "pkg Child9#f(I).", 1),
    ] {
        let (line, column) = positions(duplicate, needle)[nth];
        let width = if needle == "f(int" { 1 } else { needle.len() } as i32;
        doc = doc.occurrence(&[line, column, column + width], &[], symbol, roles);
    }
    docs.push(
        doc.symbol("pkg Base9#", 7, &[])
            .symbol("pkg Child9#", 7, &["pkg Base9#"])
            .symbol("pkg Base9#f(I).", 26, &[])
            .symbol("pkg Child9#f(I).", 26, &["pkg Base9#f(I)."]),
    );
    files.push(("D.java".into(), duplicate.into()));
    fixtures.push(Fixture {
        name: "method multiplicity and duplicate native method",
        files,
        artifacts: vec![("java", docs)],
    });

    let color = "enum Color { RED, GREEN }\nclass Use extends Color {}\n";
    let mut doc = DocSpec::new("E.java");
    for (needle, nth, symbol, roles) in [
        ("Color", 0, "pkg Color#", 1),
        ("RED", 0, "pkg Color#RED.", 1),
        ("Use", 0, "pkg Use#", 1),
        ("Color", 1, "pkg Color#", 8),
    ] {
        doc = occ_at(doc, color, (needle, nth), None, symbol, roles);
    }
    fixtures.push(Fixture {
        name: "enum checks",
        files: vec![("E.java".into(), color.into())],
        artifacts: vec![(
            "java",
            vec![
                doc.symbol("pkg Color#", 11, &[])
                    .symbol("pkg Color#RED.", 12, &[])
                    .symbol("pkg Use#", 7, &["pkg Color#"]),
            ],
        )],
    });

    let nested = "function f(){} function g(){} function h(){} function run(){ f(g(h())); }\n";
    let mut doc = DocSpec::new("N.js");
    for (needle, nth, symbol, roles, enclosing) in [
        ("f", 0, "pkg f.", 1, None),
        ("g", 0, "pkg g.", 1, None),
        ("h", 0, "pkg h.", 1, None),
        ("run", 0, "pkg run.", 1, None),
        ("f(g", 0, "pkg f.", 0, Some("f(g(h()))".len())),
        ("g(h", 0, "pkg g.", 0, Some("g(h())".len())),
        ("h()", 1, "pkg h.", 0, Some("h()".len())),
    ] {
        let (line, column) = positions(nested, needle)[nth];
        let width = if needle.len() > 1 && needle != "run" {
            1
        } else {
            needle.len()
        } as i32;
        let enclosing = enclosing
            .map(|length| vec![line, column, column + length as i32])
            .unwrap_or_default();
        doc = doc.occurrence(&[line, column, column + width], &enclosing, symbol, roles);
    }
    fixtures.push(Fixture {
        name: "nested invocation ranges",
        files: vec![("N.js".into(), nested.into())],
        artifacts: vec![(
            "javascript",
            vec![
                doc.symbol("pkg f.", 17, &[])
                    .symbol("pkg g.", 17, &[])
                    .symbol("pkg h.", 17, &[])
                    .symbol("pkg run.", 17, &[]),
            ],
        )],
    });

    let gap = "fn helper() {}\nfn run() { helper(); println!(\"{}\", helper()); }\n";
    let mut doc = DocSpec::new("G.rs");
    for (needle, nth, symbol, roles, enclosing) in [
        ("helper", 0, "pkg helper().", 1, None),
        ("run", 0, "pkg run().", 1, None),
        ("helper", 1, "pkg helper().", 0, Some("helper()".len())),
        ("helper", 2, "pkg helper().", 0, Some("helper()".len())),
    ] {
        doc = occ_at(doc, gap, (needle, nth), enclosing, symbol, roles);
    }
    fixtures.push(Fixture {
        name: "raw gap and unsupported family",
        files: vec![("G.rs".into(), gap.into())],
        artifacts: vec![(
            "rust",
            vec![
                doc.symbol("pkg helper().", 12, &[])
                    .symbol("pkg run().", 12, &[]),
            ],
        )],
    });
    fixtures
}

#[test]
fn staged_and_memory_join_stores_agree_on_every_complexity_fixture() {
    for fixture in complexity_fixtures() {
        for changed in [false, true] {
            let case = format!(
                "{}, {}",
                fixture.name,
                if changed {
                    "changed destination"
                } else {
                    "same revision"
                }
            );
            let world = world(|root| {
                let files: Vec<_> = fixture
                    .files
                    .iter()
                    .map(|(path, text)| (path.as_str(), text.as_str()))
                    .collect();
                write_files(root, &files)
            });
            let mut batch = world.fixture();
            for (language, docs) in &fixture.artifacts {
                batch.artifact(language, docs.clone());
            }
            let descriptor = world.write(&batch);
            if changed {
                write_files(&world.root, &[("Unrelated.js", "function other(){ }\n")]);
                world.republish();
            }
            let mutations = DestinationMutations::default();
            let codes = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
            let seen = codes.clone();
            // Captured diagnostics are document-local Common results; nothing persists them.
            testing::observe_document_common(move |side, _document, facts, _conn| {
                if side == 0 {
                    seen.borrow_mut()
                        .extend(facts.diagnostics.values().flatten().cloned());
                }
            });
            let joined = world.join_with(&descriptor, &BatchLimits::PRODUCTION, mutations);
            testing::clear_document_common_observer();
            let (mut admitted, sealed, _) =
                joined.unwrap_or_else(|error| panic!("{case}: {error:#}"));
            let staged = testing::staged_publication(&mut admitted).unwrap();
            let rejoined = world.memory_rejoin(&descriptor, mutations).unwrap();
            let memory = rejoined.publication;
            assert_same_publication(&staged, &memory, &case);
            // The per-document tallies sum to the whole-corpus oracle's report counts.
            assert_eq!(
                report_tallies(sealed.report()),
                report_tallies(&rejoined.report),
                "{case}: report tallies"
            );
            world
                .full_validation(&descriptor, mutations, &staged)
                .unwrap_or_else(|error| panic!("{case}: full validation: {error:#}"));
            if fixture.name.starts_with("local method") {
                assert!(staged.type_relationships.is_empty(), "{case}");
            } else {
                assert!(!staged.declaration_bindings.is_empty(), "{case}");
                assert!(!staged.references.is_empty(), "{case}");
            }
            if fixture.name.starts_with("method multiplicity") {
                for coverage in [&staged.coverage, &memory.coverage] {
                    let doc = coverage
                        .iter()
                        .find(|c| c.document_path == "D.java")
                        .unwrap();
                    assert_eq!(
                        doc.state,
                        trellis::semantic_evidence::CoverageState::Partial
                    );
                }
                assert!(
                    codes
                        .borrow()
                        .iter()
                        .any(|c| c == "unmeasurable_override_endpoint"),
                    "{case}: {:?}",
                    codes.borrow()
                );
            }
            if fixture.name.starts_with("java override") {
                assert!(
                    staged
                        .type_relationships
                        .iter()
                        .any(|r| r.kind == trellis::semantic_evidence::RelationshipKind::Overrides),
                    "{case}"
                );
            }
            let overrides: Vec<_> = staged
                .type_relationships
                .iter()
                .filter(|r| r.kind == trellis::semantic_evidence::RelationshipKind::Overrides)
                .collect();
            if fixture.name == "java override owner in another language" {
                assert_eq!(overrides.len(), 1, "{case}");
                assert!(
                    matches!(&overrides[0].target, trellis::semantic_evidence::Target::Internal { document, .. }
                        if document.path == "B.js" && document.language == "javascript"),
                    "{case}: {overrides:?}"
                );
            }
            if fixture.name == "foreign java method owner predicate fails" {
                assert!(overrides.is_empty(), "{case}: {overrides:?}");
            }
        }
    }
}

#[test]
fn batch_memory_high_water_is_one_unit_not_the_corpus() {
    // 50 rows per page keeps every page ordinal one digit at both sizes, so page lengths match.
    let run = |per_language: usize| {
        let world = world(|root| uniform_workspace(root, &["java", "javascript"], per_language));
        let mut fixture = world.fixture().rows_per_page(50);
        for language in ["java", "javascript"] {
            let docs = fixture.paths(language);
            fixture.artifact(language, docs);
        }
        let descriptor = world.write(&fixture);
        let mut limits = BatchLimits::PRODUCTION;
        limits.document_cache_bytes = 65_536;
        let (mut admitted, _, counters) = world
            .join_with(&descriptor, &limits, DestinationMutations::default())
            .unwrap();
        (
            counters,
            claim_count(&mut admitted),
            testing::whole_snapshot_reads(),
        )
    };
    let (small, small_claims, small_reads) = run(50);
    let (large, large_claims, large_reads) = run(200);
    assert_eq!(large_claims, 4 * small_claims);
    for (counters, reads) in [(&small, small_reads), (&large, large_reads)] {
        assert_eq!(counters.live_page_buffers_high_water, 1);
        assert_eq!(counters.live_unit_buffers_high_water, 1);
        assert_eq!(counters.active_document_groups_high_water, 1);
        assert!(counters.candidate_group_high_water <= 2);
        assert!(counters.document_cache_high_water_bytes <= 65_536);
        assert_eq!(reads, 0);
    }
    assert!(large.document_cache_high_water_bytes > 0);
    assert_eq!(
        small.page_buffer_high_water_bytes,
        large.page_buffer_high_water_bytes
    );
    assert_eq!(
        small.unit_buffer_high_water_bytes,
        large.unit_buffer_high_water_bytes
    );
    assert_eq!(
        small.unit_reservation_high_water_bytes,
        large.unit_reservation_high_water_bytes
    );
}

/// The unit-expansion budget bounds one document's working set plus the document cache, not
/// the batch: documents that each fit join even when their charges sum past the budget, while
/// one document that does not fit is still denied, typed.
#[test]
fn documents_that_each_fit_join_although_their_sum_exceeds_the_budget() {
    const DOCUMENTS: usize = 24;
    let source = calls_source(48, "\n");
    let path = |n: usize| format!("src/D{n:02}.js");
    let world = world(|root| {
        for n in 0..DOCUMENTS {
            write_files(root, &[(path(n).as_str(), source.as_str())]);
        }
    });
    let docs = |count: usize| {
        (0..count)
            .map(|n| {
                let mut doc = DocSpec::new(&path(n));
                for (line, column) in positions(&source, "f()") {
                    doc = doc.occurrence(
                        &[line, column, column + 1],
                        &[line, column, column + 3],
                        "external pkg f.",
                        0,
                    );
                }
                doc
            })
            .collect::<Vec<_>>()
    };
    let run = |count: usize, limits: &BatchLimits| {
        let descriptor = one_artifact_per_language(&world, vec![("javascript", docs(count))]);
        world
            .join_with(&descriptor, limits, DestinationMutations::default())
            .map(|(mut admitted, _, counters)| {
                (
                    testing::staged_publication(&mut admitted).unwrap(),
                    counters,
                )
            })
    };
    let (_, one) = run(1, &BatchLimits::PRODUCTION).unwrap();
    let peak = one.join_reservation_high_water_bytes;
    assert!(peak > 0);
    let (unbounded, many) = run(DOCUMENTS, &BatchLimits::PRODUCTION).unwrap();
    assert_eq!(unbounded.call_bindings.len(), 48 * DOCUMENTS);
    let mut limits = BatchLimits::PRODUCTION;
    limits.unit_expansion_bytes = 3 * peak;
    limits.document_cache_bytes = peak;
    // Under the production cache bound the cache alone kept more live charge than the bounded
    // budget allows: the bounded run fits only because its cache is held to its own bound.
    assert!(
        many.document_cache_high_water_bytes > limits.unit_expansion_bytes,
        "fixture too small: {} vs {}",
        many.document_cache_high_water_bytes,
        limits.unit_expansion_bytes
    );
    let (bounded, counters) = run(DOCUMENTS, &limits).unwrap();
    assert_same_publication(&bounded, &unbounded, "bounded budget");
    assert!(counters.join_reservation_high_water_bytes <= limits.unit_expansion_bytes);
    assert!(counters.document_cache_high_water_bytes <= limits.document_cache_bytes);
    // One document larger than the whole budget is still refused, typed.
    let mut tight = BatchLimits::PRODUCTION;
    tight.unit_expansion_bytes = peak / 2;
    let error = run(1, &tight)
        .map(|_| ())
        .expect_err("an oversized document is denied");
    assert!(matches!(error.downcast_ref::<ScipCaptureError>(),
        Some(ScipCaptureError::LimitExceeded(name)) if name == "unit expansion"));
}

/// One JavaScript document calling a function it declares `calls` times, once from each of
/// as many small functions, with its batch.
fn local_calls_world(calls: usize) -> (World, (PathBuf, String)) {
    let mut source = "function f(){}\n".to_owned();
    for n in 0..calls {
        source.push_str(&format!("function g{n}(){{ f(); }}\n"));
    }
    let world = world(|root| write_files(root, &[("src/A.js", source.as_str())]));
    let mut doc = DocSpec::new("src/A.js").occurrence(&[0, 9, 10], &[0, 0, 14], "pkg f.", 1);
    for (line, column) in positions(&source, "f();") {
        doc = doc.occurrence(
            &[line, column, column + 1],
            &[line, column, column + 3],
            "pkg f.",
            0,
        );
    }
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![doc])]);
    (world, descriptor)
}

/// The join's live reservations track the Rust storage it really holds (owner ruling
/// 2026-10-30, #394): the most this thread held at once during the join never exceeds the
/// charged high water by more than a fixed 256 KiB, which covers the join's own Rust working
/// state outside the budget's owners (SQL text, the row ledger, rusqlite's statement cache);
/// and the charge is at most 1.25x that real peak. The fixture is one large document, so its
/// owners dominate.
#[test]
fn live_reservations_track_the_joins_real_storage() {
    for calls in [500, 4_000] {
        let (world, descriptor) = local_calls_world(calls);
        let mut admitted = world.admit(&descriptor).unwrap();
        let limits = BatchLimits::PRODUCTION;
        let mut budget = LookupBudget::new(&limits);
        let mut counters = BatchCounters::default();
        let destination = world.store.index_baseline().unwrap();
        let (joined, real) = counting::peak(|| {
            join_staged(
                &mut admitted,
                &world.store,
                destination,
                &limits,
                &mut budget,
                &mut counters,
                DestinationMutations::default(),
                &world.cancel,
            )
        });
        joined.unwrap();
        let publication = testing::staged_publication(&mut admitted).unwrap();
        assert_eq!(publication.call_bindings.len(), calls);
        let charged = counters.join_reservation_high_water_bytes;
        assert!(
            real <= charged + 256 * 1024,
            "{calls} calls: real peak {real} above charged {charged}"
        );
        assert!(
            charged * 4 <= real * 5,
            "{calls} calls: charged {charged} vs real peak {real}"
        );
    }
}

fn split_definitions(world: &World, swap: bool) -> (PathBuf, String) {
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture();
    if swap {
        fixture.artifact("javascript", vec![b]);
        fixture.artifact("javascript", vec![a]);
    } else {
        fixture.artifact("javascript", vec![a]);
        fixture.artifact("javascript", vec![b]);
    }
    world.write(&fixture)
}

fn target_reference(publication: &SemanticPublication) -> trellis::semantic_evidence::Reference {
    publication
        .references
        .iter()
        .find(|r| r.spelling == "target")
        .cloned()
        .expect("target reference")
}

#[test]
fn cross_artifact_reference_resolves_internal_in_any_artifact_order() {
    let world = definitions_world();
    let mut targets = vec![];
    for swap in [false, true] {
        let descriptor = split_definitions(&world, swap);
        let seen = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        let observed = seen.clone();
        testing::observe_document_common(move |side, document, facts, _conn| {
            if document.path == "src/A.js" {
                let reference = facts
                    .references
                    .iter()
                    .find(|row| row.spelling == "target")
                    .unwrap();
                assert_eq!(reference.resolution, Resolution::Resolved);
                assert!(
                    matches!(&reference.declared_target, Some(trellis::semantic_evidence::Target::Internal { document, .. }) if document.path == "src/B.js")
                );
                observed.lock().unwrap().insert(side);
            }
        });
        let (mut admitted, _, _) = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        testing::clear_document_common_observer();
        assert_eq!(
            *seen.lock().unwrap(),
            std::collections::BTreeSet::from([0, 1])
        );
        let publication = testing::staged_publication(&mut admitted).unwrap();
        let reference = target_reference(&publication);
        assert_eq!(
            reference.resolution,
            trellis::semantic_evidence::Resolution::Resolved,
            "swap {swap}"
        );
        targets.push(reference.declared_target);
    }
    assert_eq!(targets[0], targets[1]);
    assert!(matches!(
        targets[0],
        Some(trellis::semantic_evidence::Target::Internal { .. })
    ));
}

#[test]
fn native_join_reservation_rejects_before_document_loading() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let mut admitted = world.admit(&descriptor).unwrap();
    let mut limits = BatchLimits::PRODUCTION;
    limits.unit_expansion_bytes = 1;
    let mut budget = LookupBudget::new(&limits);
    let mut counters = BatchCounters::default();
    testing::reset_native_document_loads();
    let error = join_staged(
        &mut admitted,
        &world.store,
        world.store.index_baseline().unwrap(),
        &limits,
        &mut budget,
        &mut counters,
        DestinationMutations::default(),
        &world.cancel,
    )
    .unwrap_err();
    assert!(matches!(error.downcast_ref::<ScipCaptureError>(),
        Some(ScipCaptureError::LimitExceeded(name)) if name == "unit expansion"));
    assert_eq!(testing::native_document_loads(), 0);
    let mut budget = LookupBudget::new(&BatchLimits::PRODUCTION);
    join_staged(
        &mut admitted,
        &world.store,
        world.store.index_baseline().unwrap(),
        &BatchLimits::PRODUCTION,
        &mut budget,
        &mut counters,
        DestinationMutations::default(),
        &world.cancel,
    )
    .unwrap();
    assert!(testing::native_document_loads() > 0);
    assert!(counters.join_reservation_high_water_bytes > 0);
    assert!(
        counters.join_reservation_high_water_bytes <= BatchLimits::PRODUCTION.unit_expansion_bytes
    );
}

#[test]
fn streaming_common_uses_only_final_eligible_presence() {
    for definitions in [false, true] {
        let world = definitions_world();
        let (a, _) = definitions_docs();
        let b = if definitions {
            DocSpec::new("src/B.js").occurrence(&[0, 9, 15], &[], "pkg target.", 1)
        } else {
            DocSpec::new("src/B.js").symbol("pkg target.", 17, &[])
        };
        let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
        write_files(
            &world.root,
            &[("src/B.js", "function target(){ return 1; }\n")],
        );
        world.republish();
        let seen = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        let observed = seen.clone();
        testing::observe_document_common(move |side, document, facts, conn| {
            if document.path != "src/A.js" {
                return;
            }
            // Presence is read from the admitted claims: all of them for the captured side,
            // those of eligible documents for the destination.
            let presence: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM claims c WHERE symbol='pkg target.' AND (?1=0 OR EXISTS \
                     (SELECT 1 FROM w_docs w WHERE w.source_ord=c.source_ord AND w.eligible=1 AND w.failed=0))",
                    [side],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(presence, if side == 0 { 1 } else { 0 });
            let reference = facts
                .references
                .iter()
                .find(|row| row.spelling == "target")
                .unwrap();
            assert_eq!(
                reference.resolution,
                if side == 0 {
                    Resolution::Unresolved
                } else {
                    Resolution::External
                }
            );
            observed.lock().unwrap().insert(side);
        });
        world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        testing::clear_document_common_observer();
        assert_eq!(
            *seen.lock().unwrap(),
            std::collections::BTreeSet::from([0, 1])
        );
    }
}

#[test]
fn streaming_exact_definition_authority_survives_incompatible_common_kind() {
    let world = world(|root| write_files(root, &[("J.java", "class A {}\n")]));
    let doc = DocSpec::new("J.java")
        .occurrence(&[0, 6, 7], &[], "pkg A#", 1)
        .symbol("pkg A#", 26, &[]);
    let descriptor = one_artifact_per_language(&world, vec![("java", vec![doc])]);
    let seen = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
    let observed = seen.clone();
    testing::observe_document_common(move |side, document, facts, conn| {
        if document.path != "J.java" {
            return;
        }
        // A shared pin keeps one side of global rows: side 1 reads side 0's eligible rows.
        let exact: i64 = conn.query_row(
            "SELECT COUNT(*) FROM g_definitions g WHERE side=0 AND symbol='pkg A#' AND common_compatible=0 \
             AND (?1=0 OR EXISTS (SELECT 1 FROM w_docs w WHERE w.source_ord=g.owner_doc AND w.eligible=1 AND w.failed=0))",
            [side], |row| row.get(0),
        ).unwrap();
        assert_eq!(exact, 1);
        let side_one: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM g_definitions WHERE side=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(side_one, 0);
        assert_eq!(facts.declaration_bindings.len(), 1);
        assert!(facts.declaration_bindings[0].syntax_id.is_some());
        assert!(facts.symbols.iter().all(|row| row.declarations.is_empty()));
        observed.lock().unwrap().insert(side);
    });
    world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    testing::clear_document_common_observer();
    assert_eq!(
        *seen.lock().unwrap(),
        std::collections::BTreeSet::from([0, 1])
    );
}

#[test]
fn competing_definitions_across_artifacts_stay_ambiguous() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
                ("src/C.js", DEFINITIONS_B),
            ],
        )
    });
    let (a, b) = definitions_docs();
    let c = DocSpec::new("src/C.js")
        .occurrence(&[0, 9, 15], &[], "pkg target.", 1)
        .symbol("pkg target.", 17, &[]);
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a, b]);
    fixture.artifact("javascript", vec![c]);
    let descriptor = world.write(&fixture);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let publication = testing::staged_publication(&mut admitted).unwrap();
    let reference = target_reference(&publication);
    assert_eq!(
        reference.resolution,
        trellis::semantic_evidence::Resolution::Ambiguous
    );
    assert_eq!(reference.candidates.len(), 2);
    assert!(reference.declared_target.is_none());
}

/// #1602: two symbol informations of one document giving one key with different kinds name no
/// one symbol. Only that key's rows are left out; the document is `partial` and the rest
/// imports. The conflicting kinds prove no kind, so the use of the key names no target.
#[test]
fn conflicting_symbol_informations_of_one_key_leave_out_only_that_key() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let b = b.symbol("pkg target.", 12, &[]);
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let staged = assert_shared_key_left_out(
        &world,
        &descriptor,
        "one document",
        "pkg target.",
        &[],
        &["src/B.js"],
    );
    assert_eq!(
        symbol_scopes(&staged, "pkg run."),
        [("Global".to_owned(), None)]
    );
    let reference = target_reference(&staged);
    assert_eq!(reference.resolution, Resolution::Unresolved);
    assert!(reference.declared_target.is_none());
}

/// #1602: symbol informations that state different concrete kinds for one key in one document
/// prove no kind, so neither can make one of the key's definitions its only compatible target.
/// Here a class and its method share a key; whichever kind sorts first, the use names neither
/// definition. An unspecified kind (`0`) beside a concrete one states nothing: the concrete
/// kind stands, and the use keeps its one compatible target, the class. With only `0`, native
/// evidence decides as before, and both definitions stay candidates. Whenever two claims give
/// the key, its `Symbol` row is left out.
#[test]
fn conflicting_symbol_kinds_never_choose_a_use_target() {
    const SOURCE: &str = "class T { T() {} }\nnew T();\n";
    let world = world(|root| write_files(root, &[("src/A.js", SOURCE)]));
    let doc = |kinds: &[i32]| {
        let mut doc = DocSpec::new("src/A.js")
            .occurrence(&[0, 6, 7], &[], "pkg T#", 1)
            .occurrence(&[0, 10, 11], &[], "pkg T#", 1)
            .occurrence(&[1, 4, 5], &[], "pkg T#", 0);
        for kind in kinds {
            doc = doc.symbol("pkg T#", *kind, &[]);
        }
        doc
    };
    // Canonical claim order puts `26` (method) before `7` (class), and `11` (enum, a type
    // kind) before `26`: before #1602 the first made the method the only target, the second
    // the class. `0` sorts first of all. Each set also runs in both raw orders, and
    // `11, 26, 7` shows a conflict stays one when a later kind matches an earlier one.
    use Resolution::{Ambiguous, Resolved, Unresolved};
    for (case, kinds, expected) in [
        ("class only", vec![7], Resolved),
        ("unspecified only", vec![0], Ambiguous),
        ("unspecified, class", vec![0, 7], Resolved),
        ("class, unspecified", vec![7, 0], Resolved),
        ("class, method", vec![7, 26], Unresolved),
        ("method, class", vec![26, 7], Unresolved),
        ("enum, method", vec![11, 26], Unresolved),
        ("method, enum", vec![26, 11], Unresolved),
        ("enum, method, class", vec![11, 26, 7], Unresolved),
        ("unspecified, class, method", vec![0, 7, 26], Unresolved),
    ] {
        let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![doc(&kinds)])]);
        let staged =
            rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, case);
        world
            .full_validation(&descriptor, DestinationMutations::default(), &staged)
            .unwrap_or_else(|error| panic!("{case}: {error:#}"));
        let uses: Vec<_> = staged
            .references
            .iter()
            .filter(|r| {
                r.spelling == "T" && r.site == trellis::semantic_evidence::ReferenceSite::Use
            })
            .collect();
        assert!(!uses.is_empty(), "{case}");
        for reference in uses {
            assert_eq!(reference.resolution, expected, "{case}: {reference:?}");
            assert_eq!(
                reference.declared_target.is_some(),
                expected == Resolved,
                "{case}"
            );
            if expected == Resolved {
                assert!(
                    matches!(
                        &reference.declared_target,
                        Some(trellis::semantic_evidence::Target::Internal { syntax_id, .. })
                            if syntax_id == &class_syntax_id(&world)
                    ),
                    "{case}: {reference:?}"
                );
            }
        }
        if expected == Unresolved {
            for call in &staged.call_bindings {
                assert!(call.declared_target.is_none(), "{case}: {call:?}");
            }
        }
        // The key's row is left out whenever two claims give it.
        assert_eq!(
            symbol_scopes(&staged, "pkg T#").len(),
            usize::from(kinds.len() == 1),
            "{case}"
        );
    }
}

/// The syntax ID of the class `T` (not its method `T`) in the conflicting-kinds fixture.
fn class_syntax_id(world: &World) -> String {
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let found: Vec<_> = native
        .declarations
        .iter()
        .filter(|d| d.name.as_deref() == Some("T") && d.kind == "type")
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0].syntax_id.clone()
}

/// The closure and the contract validator still reject any duplicate key that reaches them
/// (#1602), typed and before anything publishes. The join never emits one, so each case injects
/// the output row: a repeated row, and a global copy of a key a Cargo target has.
#[test]
fn a_duplicate_symbol_row_reaching_the_closure_or_the_validator_is_rejected_typed() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let mut staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let repeated = staged.symbols[0].clone();
    staged.symbols.push(repeated);
    let invalid = world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap_err();
    assert!(
        format!("{invalid:#}").contains("duplicate semantic symbol key"),
        "{invalid:#}"
    );
    let repeat = "INSERT INTO out_symbols(doc,provenance_id,body) SELECT doc,provenance_id,body \
                  FROM out_symbols WHERE ord=(SELECT MIN(ord) FROM out_symbols)";
    let targets = rust_targets_world();
    let global = format!(
        "UPDATE out_symbols SET body=json_set(body,'$.key.scope','global','$.key.document',json('null')) \
         WHERE ord=(SELECT MIN(ord) FROM out_symbols WHERE json_extract(body,'$.key.symbol')='{RA_RUN}')"
    );
    for (world, descriptor, sql) in [
        (&world, descriptor.clone(), repeat.to_owned()),
        (&targets, rust_targets_batch(&targets, None), global),
    ] {
        let head = world.store.index_baseline().unwrap();
        testing::before_join_closure(move |conn| {
            assert_eq!(conn.execute(&sql, []).unwrap(), 1, "{sql}");
        });
        let error = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScipCaptureError>(),
            Some(&ScipCaptureError::InvalidArtifact(
                "duplicate semantic symbol key".into()
            )),
            "{error:#}"
        );
        assert_nothing_published(world, head);
    }
}

/// The #1611 fixture: A uses `pkg target.`, B defines it, and the symbol information for it
/// is also given by C and by each document of `extra`, so the artifact shares that key.
/// `b_kinds` are the SCIP kinds B's own informations state for it (two kinds give B two claims).
fn shared_target_world(extra: &[&str], b_kinds: &[i32]) -> World {
    let (world, descriptor) = shared_target_batch(extra, b_kinds);
    drop(world.publish(&descriptor).unwrap());
    assert!(target_symbol(&world, world.store.index_baseline().unwrap()).is_none());
    // The import retains one row per claim of the shared key, for the witness's restore check.
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_raw_shared_keys WHERE symbol='pkg target.'"),
        (1 + extra.len() + b_kinds.len()) as i64
    );
    world.full_oracle(true);
    world
}

/// The world and the unpublished batch of [`shared_target_world`].
fn shared_target_batch(extra: &[&str], b_kinds: &[i32]) -> (World, (PathBuf, String)) {
    let mut files = vec![
        ("src/A.js", DEFINITIONS_A),
        ("src/B.js", DEFINITIONS_B),
        ("src/C.js", "function other(){ }\n"),
    ];
    for path in extra {
        files.push((path, "function more(){ }\n"));
    }
    let world = world(|root| write_files(root, &files));
    let (a, _) = definitions_docs();
    let mut b = DocSpec::new("src/B.js").occurrence(&[0, 9, 15], &[], "pkg target.", 1);
    for kind in b_kinds {
        b = b.symbol("pkg target.", *kind, &[]);
    }
    let c = DocSpec::new("src/C.js")
        .occurrence(&[0, 9, 14], &[], "pkg other.", 1)
        .symbol("pkg other.", 17, &[])
        .symbol("pkg target.", 17, &[]);
    let mut docs = vec![a, b, c];
    for path in extra {
        docs.push(
            DocSpec::new(path)
                .occurrence(&[0, 9, 13], &[], &format!("pkg {path}."), 1)
                .symbol(&format!("pkg {path}."), 17, &[])
                .symbol("pkg target.", 17, &[]),
        );
    }
    // A real producer's batch: the synthetic one never takes the witnessed route.
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", docs);
    let descriptor = world.write(&fixture);
    (world, descriptor)
}

/// The `pkg target.` symbol row published at `pin`, if any.
fn target_symbol(world: &World, pin: IndexPin) -> Option<trellis::semantic_records::Symbol> {
    world
        .store
        .semantic_at(pin)
        .unwrap()
        .symbols
        .into_iter()
        .find(|row| row.key.symbol == "pkg target.")
}

/// Publishes native N after `change`, checks that the key is still left out while S is
/// pending, then runs S and returns its work counts and the published pin.
fn change_then_catch_up(world: &World, change: impl FnOnce(&Path)) -> (Value, IndexPin) {
    catch_up_after(world, change, true)
}

/// [`change_then_catch_up`], checking B's pending evidence only when `pending_left_out`.
fn catch_up_after(
    world: &World,
    change: impl FnOnce(&Path),
    pending_left_out: bool,
) -> (Value, IndexPin) {
    let counts = world._state.path().join("work-counts.json");
    let _ = fs::remove_file(&counts);
    world.work_counts(&counts);
    let before = world
        .store
        .semantic_at(world.store.index_baseline().unwrap())
        .unwrap();
    let producer = before.producers[0].id.clone();
    let b = before
        .references
        .iter()
        .find(|row| row.document.path == "src/B.js")
        .map(|row| row.document.clone())
        .unwrap();
    change(&world.root);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let native = world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    // Nothing early (#1611): until S publishes, B's projected evidence still leaves it out.
    if pending_left_out {
        let (_, pending) = world
            .store
            .projected_semantic_document_at(native, &producer, &b)
            .unwrap()
            .unwrap();
        let pending = pending.unwrap();
        assert!(!pending.coverage.is_empty());
        assert!(
            pending
                .symbols
                .iter()
                .all(|row| row.key.symbol != "pkg target.")
        );
    }
    let semantic = world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
    assert_eq!(work["indexPin"], json!(semantic), "{work}");
    (work, semantic)
}

/// #1611: once a deletion or an edit leaves a shared key with one claim, the next publication
/// imports it as an ordinary key from the survivor. The witness declines with
/// `shared_key_restorable` and FULL publishes it (the in-S oracle compares FULL with the
/// in-memory rejoin); B loses the captured diagnostic and A's use still resolves to B.
#[test]
fn a_shared_key_is_restored_once_a_deletion_or_an_edit_leaves_one_claim() {
    for delete in [true, false] {
        let world = shared_target_world(&[], &[17]);
        let b_reasons = |world: &World, pin| {
            world
                .store
                .semantic_at(pin)
                .unwrap()
                .coverage
                .into_iter()
                .find(|row| row.document_path == "src/B.js")
                .unwrap()
                .reasons
        };
        let before = world.store.index_baseline().unwrap();
        assert!(b_reasons(&world, before).is_some_and(|reasons| reasons.captured_diagnostics));
        let (work, pin) = change_then_catch_up(&world, |root| {
            if delete {
                fs::remove_file(root.join("src/C.js")).unwrap();
            } else {
                // The edit drops C's duplicate: the retained capture no longer speaks for C.
                fs::write(root.join("src/C.js"), "function other(){ return 1; }\n").unwrap();
            }
        });
        assert_eq!(work["witnessedRejoins"], 0, "{work}");
        assert_eq!(
            work["fallbackReasons"],
            json!(["shared_key_restorable"]),
            "{work}"
        );
        let symbol = target_symbol(&world, pin).expect("the restored key");
        let on_b = |target: &trellis::semantic_evidence::Target| {
            matches!(target, trellis::semantic_evidence::Target::Internal { document, .. }
                if document.path == "src/B.js")
        };
        assert!(
            !symbol.declarations.is_empty() && symbol.declarations.iter().all(on_b),
            "{symbol:?}"
        );
        assert!(b_reasons(&world, pin).is_none_or(|reasons| !reasons.captured_diagnostics));
        let snapshot = world.store.semantic_at(pin).unwrap();
        let reference = snapshot
            .references
            .iter()
            .find(|row| row.document.path == "src/A.js" && row.spelling == "target")
            .unwrap();
        assert_eq!(reference.resolution, Resolution::Resolved, "{reference:?}");
        assert!(reference.declared_target.as_ref().is_some_and(on_b));
        let provenance = snapshot
            .provenance
            .iter()
            .find(|row| row.id == symbol.provenance_id)
            .unwrap();
        // Original evidence at a destination whose producer documents changed (rule 2).
        assert_eq!(provenance.freshness, Freshness::PossiblyStale);
    }
}

/// #1611: once C returns byte for byte, the key is shared again. The witness no longer declines,
/// and B's restored payload from the previous S is not copied: B settles from the original,
/// so it keeps its original captured diagnostic and leaves the key out, as FULL does (the in-S
/// oracle compares them).
#[test]
fn a_restored_key_is_left_out_again_once_its_other_claim_returns() {
    let world = shared_target_world(&[], &[17]);
    let original = fs::read(world.root.join("src/C.js")).unwrap();
    let (_, restored) = change_then_catch_up(&world, |root| {
        fs::remove_file(root.join("src/C.js")).unwrap();
    });
    assert!(target_symbol(&world, restored).is_some());
    // B's labelled older basis is the restoring S until this S publishes.
    let (work, pin) = catch_up_after(
        &world,
        |root| fs::write(root.join("src/C.js"), &original).unwrap(),
        false,
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fallbackReasons"], json!([]), "{work}");
    let copied: Vec<_> = work["copiedDocuments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|document| document["path"].as_str().unwrap())
        .collect();
    assert!(!copied.contains(&"src/B.js"), "{work}");
    assert!(target_symbol(&world, pin).is_none());
    let snapshot = world.store.semantic_at(pin).unwrap();
    for path in ["src/B.js", "src/C.js"] {
        let row = snapshot
            .coverage
            .iter()
            .find(|row| row.document_path == path)
            .unwrap();
        assert!(
            row.reasons.as_ref().is_some_and(|r| r.captured_diagnostics),
            "{row:?}"
        );
    }
}

/// #1611 under #620's bounded units: the witness reads at most a bounded number of one shared
/// symbol's claims in one step. A key with more claims declines to FULL with
/// `shared_key_check_bound`, which decides it (here it stays shared).
#[test]
fn a_shared_key_with_too_many_claims_for_one_step_declines_to_full() {
    let extra: Vec<String> = (0..65).map(|n| format!("src/D{n}.js")).collect();
    let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
    let world = shared_target_world(&extra, &[17]);
    let (work, pin) = change_then_catch_up(&world, |root| {
        fs::remove_file(root.join("src/C.js")).unwrap();
    });
    assert_eq!(work["witnessedRejoins"], 0, "{work}");
    assert_eq!(
        work["fallbackReasons"],
        json!(["shared_key_check_bound"]),
        "{work}"
    );
    assert!(target_symbol(&world, pin).is_none());
}

/// #1611: a key still shared at the destination stays left out, and the witnessed route keeps
/// it (no fallback): with two other claims, one remains after a deletion; and when B itself
/// states two kinds for it, B's two claims still share it, and its kind stays unproven, so
/// A's use names no target (#1602's `fold_kind`).
#[test]
fn a_shared_key_with_two_remaining_claims_stays_left_out_and_witnessed() {
    for (extra, b_kinds) in [(&["src/D.js"][..], &[17][..]), (&[][..], &[17, 12][..])] {
        let world = shared_target_world(extra, b_kinds);
        let (work, pin) = change_then_catch_up(&world, |root| {
            fs::remove_file(root.join("src/C.js")).unwrap();
        });
        assert_eq!(work["witnessedRejoins"], 1, "{work}");
        assert_eq!(work["fallbackReasons"], json!([]), "{work}");
        assert!(target_symbol(&world, pin).is_none());
        if b_kinds.len() == 2 {
            let snapshot = world.store.semantic_at(pin).unwrap();
            let reference = snapshot
                .references
                .iter()
                .find(|row| row.document.path == "src/A.js" && row.spelling == "target")
                .unwrap();
            assert!(reference.declared_target.is_none(), "{reference:?}");
        }
    }
}

#[test]
fn forged_derived_from_is_rejected_before_publication() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    // A provenance row names its raw claim by ID: a missing claim, a claim of another
    // document and an unknown evidence kind are each rejected by the closure.
    for sql in [
        "UPDATE out_provenance SET claim_id=-1 WHERE ord=(SELECT MIN(ord) FROM out_provenance)",
        "UPDATE out_provenance SET claim_id=(SELECT c.claim_id FROM claims c JOIN sources s ON s.ord=c.source_ord \
         JOIN out_coverage v ON v.ord=out_provenance.doc WHERE s.path<>v.path LIMIT 1) \
         WHERE ord=(SELECT MIN(ord) FROM out_provenance)",
        "UPDATE out_provenance SET kind=7 WHERE ord=(SELECT MIN(ord) FROM out_provenance)",
    ] {
        testing::before_join_closure(move |conn| {
            assert_eq!(conn.execute(sql, []).unwrap(), 1, "{sql}");
        });
        let error = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .map(|_| ())
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("derived provenance without staged claim"),
            "{sql}: {error:#}"
        );
    }
}

type RowEdit = fn(&mut Value);

/// Runs a staged join whose rows of `kind` are edited just before their row-local validation.
fn join_with_row_edit(
    world: &World,
    descriptor: &(PathBuf, String),
    kind: &'static str,
    edit: RowEdit,
) -> anyhow::Error {
    testing::before_row_validation(move |row_kind, row| {
        if row_kind == kind {
            edit(row);
        }
    });
    let result = world.join_with(
        descriptor,
        &BatchLimits::PRODUCTION,
        DestinationMutations::default(),
    );
    testing::clear_row_hook();
    result.map(|_| ()).unwrap_err()
}

#[test]
fn staged_rows_run_the_row_local_validators() {
    let js = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&js, vec![("javascript", vec![a, b])]);
    let cases: [(&str, &str, RowEdit, &str); 9] = [
        (
            "reference spelling against the native reference candidate",
            "reference",
            |row| {
                if row["spelling"] == "target" {
                    row["spelling"] = json!("targex");
                }
            },
            "reference differs from native reference candidate",
        ),
        (
            "call role needs a measured invocation",
            "reference",
            |row| {
                if row["spelling"] == "run" {
                    row["roles"] = json!(["definition", "call"]);
                }
            },
            "call role without measured invocation",
        ),
        (
            "declaration-site reference must be a measured declaration name",
            "reference",
            |row| {
                if row["spelling"] == "target" {
                    row["site"] = json!("declaration");
                    row["roles"] = json!(["definition"]);
                }
            },
            "declaration reference site not measured",
        ),
        (
            "declaration binding join against measured candidates",
            "declarationBinding",
            |row| row["join"]["status"] = json!("unmatched"),
            "join differs from measured candidates",
        ),
        (
            "declaration binding document against its provenance",
            "declarationBinding",
            |row| {
                if row["join"]["anchor"]["document"]["path"] == "src/A.js" {
                    row["join"]["anchor"]["document"]["path"] = json!("src/B.js");
                }
            },
            "semantic fact/provenance tuple mismatch",
        ),
        (
            "call binding join against measured candidates",
            "callBinding",
            |row| row["join"]["status"] = json!("unmatched"),
            "join differs from measured candidates",
        ),
        (
            "symbol display-name text",
            "symbol",
            |row| row["displayName"] = json!(""),
            "empty semantic text",
        ),
        (
            "duplicate symbol targets",
            "symbol",
            |row| {
                let first = row["declarations"][0].clone();
                row["declarations"].as_array_mut().unwrap().push(first);
            },
            "duplicate semantic target",
        ),
        (
            "symbol document against its provenance",
            "symbol",
            |row| {
                row["key"]["scope"] = json!("document");
                row["key"]["document"] = json!({
                    "sourceSetId": row["declarations"][0]["document"]["sourceSetId"],
                    "language": "javascript",
                    "path": "src/Z.js",
                });
            },
            "symbol evidence document mismatch",
        ),
    ];
    for (name, kind, edit, message) in cases {
        let error = join_with_row_edit(&js, &descriptor, kind, edit);
        assert!(format!("{error:#}").contains(message), "{name}: {error:#}");
    }

    let java = world(|root| write_files(root, &[("J.java", JAVA_TYPES)]));
    let descriptor = one_artifact_per_language(&java, vec![("java", vec![java_doc()])]);
    let error = join_with_row_edit(&java, &descriptor, "typeRelationship", |row| {
        row["source"]["document"]["path"] = json!("Z.java");
    });
    assert!(
        format!("{error:#}").contains("relationship source/evidence document mismatch"),
        "{error:#}"
    );
}

#[test]
fn compact_output_rows_decode_to_the_publication_and_corruption_is_typed() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let decoded = testing::staged_publication(&mut admitted).unwrap();
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    assert_same_publication(&decoded, &memory, "compact rows");
    {
        let conn = admitted.stage_mut().conn().unwrap();
        // IDs are stored as their bytes, a fact body without its provenance ID, and one
        // provenance template per document.
        let (blobs, empty, templates, documents): (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM out_provenance WHERE typeof(id)='blob' AND length(id)=32), \
                 (SELECT COUNT(*) FROM out_references WHERE json_extract(body,'$.provenanceId')=''), \
                 (SELECT COUNT(*) FROM out_coverage WHERE provenance IS NOT NULL), \
                 (SELECT COUNT(DISTINCT doc) FROM out_provenance)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(blobs as usize, decoded.provenance.len());
        assert_eq!(empty as usize, decoded.references.len());
        assert_eq!(templates, documents);
    }
    // Each defect is a typed read failure, never a partial publication.
    for (sql, message) in [
        (
            "UPDATE out_symbols SET doc=doc+100",
            "staged row without coverage",
        ),
        (
            "UPDATE out_references SET doc=-1 WHERE ord=(SELECT MAX(ord) FROM out_references)",
            "staged output order",
        ),
        (
            "UPDATE out_coverage SET provenance=NULL",
            "staged provenance without template",
        ),
        (
            "UPDATE out_provenance SET id=x'00' WHERE ord=0",
            "staged output row",
        ),
        (
            "UPDATE out_provenance SET kind=9 WHERE ord=0",
            "staged output row",
        ),
        (
            "UPDATE out_references SET provenance_id=x'0102' WHERE ord=0",
            "staged output row",
        ),
        (
            "UPDATE out_symbols SET body=json_set(body,'$.provenanceId','x') WHERE ord=0",
            "staged output row",
        ),
        (
            "UPDATE out_coverage SET provenance=json_set(provenance,'$.id','x') WHERE provenance IS NOT NULL",
            "staged output row",
        ),
    ] {
        let (mut admitted, _, _) = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        let changed = admitted
            .stage_mut()
            .conn()
            .unwrap()
            .execute(sql, [])
            .unwrap();
        assert!(changed > 0, "{sql}");
        let error = testing::staged_publication(&mut admitted).unwrap_err();
        assert!(format!("{error:#}").contains(message), "{sql}: {error:#}");
    }
}

#[test]
fn staged_closure_rejects_cross_row_defects() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let cases: [(&str, &str, &str); 3] = [
        (
            "INSERT INTO out_declaration_bindings SELECT (SELECT MAX(ord)+1 FROM out_declaration_bindings), doc, provenance_id, body \
             FROM out_declaration_bindings WHERE ord=(SELECT MIN(ord) FROM out_declaration_bindings)",
            "duplicate declaration binding fact",
            "duplicate binding",
        ),
        (
            "UPDATE out_coverage SET body=json_set(body,'$.state','failed')",
            "proof on non-fact-bearing coverage",
            "proof on failed coverage",
        ),
        (
            "UPDATE out_coverage SET provenance=json_set(provenance,'$.contentHash',?1) WHERE provenance IS NOT NULL",
            "captured proof document hash mismatch",
            "hash mismatch",
        ),
    ];
    for (sql, message, name) in cases {
        testing::before_join_closure(move |conn| {
            let hash = "0".repeat(64);
            let params: &[&dyn rusqlite::ToSql] = if sql.contains("?1") { &[&hash] } else { &[] };
            conn.execute(sql, params).unwrap();
        });
        let error = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .map(|_| ())
            .unwrap_err();
        assert!(format!("{error:#}").contains(message), "{name}: {error:#}");
    }
}

#[test]
fn lookup_staged_row_and_output_limits_are_typed() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    for (name, edit) in [
        (
            "lookup steps",
            (|l: &mut BatchLimits| l.lookup_steps = 3) as fn(&mut BatchLimits),
        ),
        ("staged rows", |l| l.staged_rows = 5),
    ] {
        let mut limits = BatchLimits::PRODUCTION;
        edit(&mut limits);
        let error = world
            .join_with(&descriptor, &limits, DestinationMutations::default())
            .map(|_| ())
            .expect_err(name);
        assert_eq!(detail(&error), name, "{error:#}");
    }
    // The compact rows of two small documents fit the pages the stage schema already holds,
    // so the physical output meter is exercised on a batch whose rows grow the stage file.
    let mixed = mixed_language_world();
    let mixed_descriptor = mixed_language_batch(&mixed);
    let limits = BatchLimits {
        output_bytes: 10,
        ..BatchLimits::PRODUCTION
    };
    let error = mixed
        .join_with(&mixed_descriptor, &limits, DestinationMutations::default())
        .map(|_| ())
        .expect_err("output bytes");
    assert_eq!(detail(&error), "output bytes", "{error:#}");
    let mut counters = BatchCounters::default();
    let mut admitted = world
        .stage(&descriptor, &BatchLimits::PRODUCTION, &mut counters)
        .unwrap();
    let head = world.store.index_baseline().unwrap();
    let mut join = |limits: &BatchLimits, budget: &mut LookupBudget| {
        join_staged(
            &mut admitted,
            &world.store,
            head,
            limits,
            budget,
            &mut counters,
            DestinationMutations::default(),
            &world.cancel,
        )
    };
    let mut probe = LookupBudget::new(&BatchLimits::PRODUCTION);
    join(&BatchLimits::PRODUCTION, &mut probe).unwrap();
    let one_attempt = probe.used();
    assert!(one_attempt > 0);
    let mut limits = BatchLimits::PRODUCTION;
    limits.lookup_steps = one_attempt + one_attempt / 2;
    let mut budget = LookupBudget::new(&limits);
    join(&limits, &mut budget).unwrap();
    let error = join(&limits, &mut budget).map(|_| ()).unwrap_err();
    assert_eq!(detail(&error), "lookup steps");
}

#[test]
fn a_new_destination_clears_the_destination_tables() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let mut counters = BatchCounters::default();
    let mut admitted = world
        .stage(&descriptor, &BatchLimits::PRODUCTION, &mut counters)
        .unwrap();
    let limits = BatchLimits::PRODUCTION;
    let mut budget = LookupBudget::new(&limits);
    let mut join = |admitted: &mut AdmittedBatch| {
        join_staged(
            admitted,
            &world.store,
            world.store.index_baseline().unwrap(),
            &limits,
            &mut budget,
            &mut counters,
            DestinationMutations::default(),
            &world.cancel,
        )
        .unwrap()
    };
    let first = join(&mut admitted);
    let rows = |admitted: &mut AdmittedBatch| -> (i64, i64) {
        let conn = admitted.stage_mut().conn().unwrap();
        (
            conn.query_row("SELECT COUNT(*) FROM out_coverage", [], |r| r.get(0))
                .unwrap(),
            conn.query_row("SELECT COUNT(*) FROM out_provenance", [], |r| r.get(0))
                .unwrap(),
        )
    };
    let (coverage, provenance) = rows(&mut admitted);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish();
    let second = join(&mut admitted);
    assert_ne!(
        first.destination_revision_id(),
        second.destination_revision_id()
    );
    let (coverage_after, provenance_after) = rows(&mut admitted);
    assert_eq!(coverage_after, coverage + 1);
    assert_eq!(provenance_after, provenance);
}

#[test]
fn streaming_join_charges_only_its_retained_owners_and_each_output_row_once() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    for changed in [false, true] {
        if changed {
            write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
            world.republish();
        }
        let (mut admitted, _, counters) = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        let ledger = &counters.staged_row_attempts;
        let owners = [
            "seed:retained-native",
            "nat_docs",
            "nat_declarations",
            "g_definitions",
            "g_methods",
            "w_docs",
            "out_coverage",
            "out_settlements",
            "out_provenance",
            "out_symbols",
            "out_declaration_bindings",
            "out_references",
            "out_call_bindings",
            "out_type_relationships",
        ];
        assert!(
            ledger.keys().all(|owner| owners.contains(&owner.as_str())),
            "changed {changed}: {ledger:?}"
        );
        let conn = admitted.stage_mut().conn().unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            tables.iter().all(|t| !t.starts_with("f_")
                && !t.starts_with("ix_")
                && (!t.starts_with("w_") || t == "w_docs")),
            "no whole-corpus mirror table: {tables:?}"
        );
        // Each final row is one charged insertion; the decision table holds one row per
        // captured document.
        for table in owners
            .iter()
            .filter(|o| o.starts_with("out_") || **o == "w_docs")
        {
            let rows: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(
                ledger.get(*table).copied().unwrap_or(0),
                rows as u64,
                "changed {changed}: {table}"
            );
        }
        let captured_documents: i64 = conn
            .query_row("SELECT COUNT(*) FROM nat_docs WHERE rev=0", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(ledger["w_docs"], captured_documents as u64);
        assert!(ledger["out_references"] > 0 && ledger["out_provenance"] > 0);
        // A shared pin writes no destination-side global rows: its eligible context is the
        // eligible view of the captured rows. A changed destination is discovered again.
        let side_one: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM g_definitions WHERE side=1) + (SELECT COUNT(*) FROM g_methods WHERE side=1)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(side_one > 0, changed, "changed {changed}");
        // Declaration status covers exact-definition targets only (this fixture has no
        // duplicate syntax IDs), never every native declaration. A shared pin keeps the
        // captured status of its targets. An unshared pin keeps the destination status of
        // every captured or destination target, and captured status only for destination
        // targets that are not captured ones (none here).
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        let captured_status = count("SELECT COUNT(*) FROM nat_declarations WHERE rev=0");
        let destination_status = count("SELECT COUNT(*) FROM nat_declarations WHERE rev=1");
        let captured_targets = count(
            "SELECT COUNT(*) FROM (SELECT DISTINCT owner_doc, syntax_id FROM g_definitions WHERE side=0)",
        );
        let all_targets =
            count("SELECT COUNT(*) FROM (SELECT DISTINCT owner_doc, syntax_id FROM g_definitions)");
        let other_targets = count(
            "SELECT COUNT(*) FROM (SELECT DISTINCT owner_doc, syntax_id FROM g_definitions g WHERE side=1 \
             AND NOT EXISTS (SELECT 1 FROM g_definitions c WHERE c.side=0 AND c.owner_doc=g.owner_doc \
             AND c.syntax_id=g.syntax_id))",
        );
        assert!(captured_targets > 0);
        if changed {
            assert_eq!(
                (captured_status, destination_status),
                (other_targets, all_targets),
                "changed"
            );
            assert_eq!(other_targets, 0);
        } else {
            assert_eq!((captured_status, destination_status), (captured_targets, 0));
        }
        // Native status is rewritten every attempt; only the document inventory is retained.
        let retained: i64 = conn
            .query_row("SELECT COUNT(*) FROM nat_docs", [], |row| row.get(0))
            .unwrap();
        assert!(retained > 0);
        assert_eq!(
            ledger["nat_declarations"],
            (captured_status + destination_status) as u64,
            "changed {changed}"
        );
    }
}

/// An unshared pin keeps destination declaration status only for exact-definition targets.
/// Each case changes the destination's declarations between the pins (a target renamed, moved,
/// removed, its referrer edited, or a competing declaration added) and the staged publication
/// must still equal the independent memory join, with the same report and full validation.
#[test]
fn unshared_target_status_matches_memory_when_destination_declarations_change() {
    type Files = &'static [(&'static str, &'static str)];
    let edits: [(&str, Files, &[&str]); 6] = [
        (
            "target renamed",
            &[("src/B.js", "function other(){ }\n")],
            &[],
        ),
        (
            "target moved",
            &[("src/B.js", "\n\nfunction target(){ }\n")],
            &[],
        ),
        ("target removed", &[], &["src/B.js"]),
        (
            "referrer edited",
            &[("src/A.js", "function run(){ target(); }\n// edit\n")],
            &[],
        ),
        (
            "competing declaration",
            &[("src/C.js", "function target(){ }\n")],
            &[],
        ),
        // Unchanged sources, but the destination measures B's target under another syntax
        // ID: a destination-only target whose captured status the remaining pass writes.
        (
            "target re-measured",
            &[("src/C.js", "function other(){ }\n")],
            &[],
        ),
    ];
    for (case, writes, removals) in edits {
        let world = definitions_world();
        let (a, b) = definitions_docs();
        let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
        write_files(&world.root, writes);
        for path in removals {
            fs::remove_file(world.root.join(path)).unwrap();
        }
        world.republish();
        let mutations = DestinationMutations {
            renamed_b_target: case == "target re-measured",
            ..Default::default()
        };
        let (mut admitted, sealed, counters) = world
            .join_with(&descriptor, &BatchLimits::PRODUCTION, mutations)
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let rejoined = world.memory_rejoin(&descriptor, mutations).unwrap();
        assert_same_publication(&staged, &rejoined.publication, case);
        assert_eq!(
            report_tallies(sealed.report()),
            report_tallies(&rejoined.report),
            "{case}: report tallies"
        );
        let full = world.full_validation(&descriptor, mutations, &staged);
        let reference = world.full_validation(&descriptor, mutations, &rejoined.publication);
        assert_eq!(
            full.is_ok(),
            reference.is_ok(),
            "{case}: {full:?} {reference:?}"
        );
        // The status rows are bounded by the targets: each one names a target key.
        let conn = admitted.stage_mut().conn().unwrap();
        let (status, keyed): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COUNT(*) FILTER (WHERE EXISTS (SELECT 1 FROM g_definitions g \
                 JOIN sources s ON s.ord=g.owner_doc JOIN nat_docs d ON d.language=s.language \
                 AND d.path=s.path WHERE d.rev=n.rev AND d.ord=n.doc_ord AND g.syntax_id=n.syntax_id)) \
                 FROM nat_declarations n",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, keyed, "{case}");
        assert_eq!(
            counters.staged_row_attempts["nat_declarations"], status as u64,
            "{case}"
        );
        let destination_only: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM g_definitions g WHERE side=1 AND NOT EXISTS \
                 (SELECT 1 FROM g_definitions c WHERE c.side=0 AND c.owner_doc=g.owner_doc \
                 AND c.syntax_id=g.syntax_id)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(destination_only > 0, case == "target re-measured", "{case}");
    }
}

/// On a shared pin eligibility and settlement run as one walk that assumes every document with
/// claims is eligible. Whichever document breaks the assumption, the result must equal the
/// separate passes', and the discarded rows stay charged.
#[test]
fn fused_settlement_falls_back_to_the_separate_passes_exactly() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let run = |separate: bool, failed: Option<&str>| {
        testing::separate_settlement(separate);
        testing::fail_eligibility_of(failed);
        let result = world.join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        );
        testing::separate_settlement(false);
        testing::fail_eligibility_of(None);
        let (mut admitted, sealed, counters) = result.unwrap();
        let publication = testing::staged_publication(&mut admitted).unwrap();
        let conn = admitted.stage_mut().conn().unwrap();
        let coverage: i64 = conn
            .query_row("SELECT COUNT(*) FROM out_coverage", [], |row| row.get(0))
            .unwrap();
        (
            publication,
            sealed.report().clone(),
            counters.staged_row_attempts["out_coverage"],
            coverage as u64,
        )
    };
    for failed in [None, Some("src/A.js"), Some("src/B.js")] {
        let case = format!("{failed:?}");
        let (fused, fused_report, fused_attempts, rows) = run(false, failed);
        let (separate, separate_report, separate_attempts, separate_rows) = run(true, failed);
        assert_same_publication(&fused, &separate, &case);
        assert_eq!(fused_report, separate_report, "{case}");
        assert_eq!((rows, separate_rows), (2, 2), "{case}");
        assert_eq!(separate_attempts, 2, "{case}");
        // A.js settles first: when B.js fails, A.js's settled rows were discarded but stay
        // charged. When A.js fails, nothing was settled before the assumption broke.
        let discarded = u64::from(failed == Some("src/B.js"));
        assert_eq!(fused_attempts, 2 + discarded, "{case}");
        if failed.is_none() {
            assert!(fused.references.iter().any(|r| r.spelling == "target"));
        } else {
            assert!(
                fused
                    .coverage
                    .iter()
                    .any(|c| c.state == trellis::semantic_evidence::CoverageState::Failed)
            );
        }
    }
}

#[test]
fn join_cursor_plans_use_no_temp_btree() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let conn = admitted.stage_mut().conn().unwrap();
    for sql in testing::join_cursor_sql() {
        let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let params = vec![rusqlite::types::Value::Null; statement.parameter_count()];
        let plan: Vec<String> = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter().all(|step| !step.contains("TEMP B-TREE")),
            "{sql}: {plan:?}"
        );
    }
    // The per-call callable probe (#481) is a keyed search of the covering owner index, never
    // a scan of a side's definitions.
    let sql = testing::join_target_callable_sql();
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let params = vec![rusqlite::types::Value::Null; statement.parameter_count()];
    let plan: Vec<String> = statement
        .query_map(rusqlite::params_from_iter(params), |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        plan.iter().any(|step| step.contains(
            "USING COVERING INDEX g_definitions_owner (side=? AND owner_doc=? AND syntax_id=?)"
        )),
        "{sql}: {plan:?}"
    );
}

/// #1602: the shared-key decision is two keyed reads per symbol information, and staging keeps
/// its counts with one keyed write per claim, so the work stays linear in the claims however
/// many share a key (the per-claim aggregate it replaced was quadratic in a key's claims).
#[test]
fn shared_key_statements_are_keyed_searches() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let conn = admitted.stage_mut().conn().unwrap();
    for sql in testing::shared_information_sql() {
        let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let params = vec![rusqlite::types::Value::Null; statement.parameter_count()];
        let plan: Vec<String> = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter()
                .all(|step| !step.starts_with("SCAN") || step == "SCAN CONSTANT ROW"),
            "{sql}: {plan:?}"
        );
        assert!(
            plan.iter().any(|step| step.starts_with("SEARCH")),
            "{sql}: {plan:?}"
        );
        assert!(
            plan.iter().all(|step| !step.contains("TEMP B-TREE")),
            "{sql}: {plan:?}"
        );
    }
}

impl World {
    pub(crate) fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open_with_flags(
            &self.index_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    pub(crate) fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// Joins `descriptor` against the head and publishes it, returning the join for inspection.
    pub(crate) fn publish(
        &self,
        descriptor: &(PathBuf, String),
    ) -> anyhow::Result<(
        IndexPin,
        AdmittedBatch,
        trellis::semantic_batch::JoinedBatch,
    )> {
        let (mut admitted, joined, _) = self.join_with(
            descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )?;
        let leader = self.store.publication_for_tests()?;
        let pin = self.store.publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &self.cancel,
        )?;
        Ok((pin, admitted, joined))
    }
}

/// Canonical, order-independent form of one table of a publication.
fn canonical<T: serde::Serialize>(rows: &[T]) -> Vec<String> {
    let mut rows: Vec<String> = rows
        .iter()
        .map(|row| serde_json::to_string(row).unwrap())
        .collect();
    rows.sort();
    rows
}

fn assert_published_matches_staged(
    published: &trellis::semantic_evidence::SemanticSnapshot,
    staged: &SemanticPublication,
) {
    assert_eq!(canonical(&published.coverage), canonical(&staged.coverage));
    assert_eq!(
        canonical(&published.provenance),
        canonical(&staged.provenance)
    );
    assert_eq!(canonical(&published.symbols), canonical(&staged.symbols));
    assert_eq!(
        canonical(&published.declaration_bindings),
        canonical(&staged.declaration_bindings)
    );
    assert_eq!(
        canonical(&published.references),
        canonical(&staged.references)
    );
    assert_eq!(
        canonical(&published.call_bindings),
        canonical(&staged.call_bindings)
    );
    assert_eq!(
        canonical(&published.type_relationships),
        canonical(&staged.type_relationships)
    );
}

#[test]
fn two_artifacts_for_one_producer_store_artifact_keyed_raw_rows() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let parsed = Descriptor::parse(&fs::read(&descriptor.0).unwrap()).unwrap();
    let (pin, mut admitted, joined) = world.publish(&descriptor).unwrap();
    assert_eq!(
        pin.index_revision,
        joined.destination_pin().index_revision + 1
    );
    let db = world.db();
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    let captures: Vec<(i64, String, i64)> = db
        .prepare("SELECT ordinal,artifact_hash,length(binary_bytes) FROM semantic_raw_captures ORDER BY ordinal")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(captures.len(), 2);
    for (capture, artifact) in captures.iter().zip(&parsed.artifacts) {
        assert_eq!(capture.1, artifact.sha256);
        assert_eq!(capture.2 as u64, artifact.byte_length);
    }
    for ordinal in 0..2 {
        let documents: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM semantic_raw_documents d JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.ordinal=?1",
                [ordinal],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(documents, 1, "artifact {ordinal}");
    }
    let proofs = world.count("SELECT COUNT(*) FROM semantic_raw_proofs");
    assert_eq!(proofs, claim_count(&mut admitted));
    assert_eq!(
        world.count(
            "SELECT COUNT(*) FROM semantic_revision_raw_selections s JOIN semantic_raw_batches b ON b.batch_id=s.batch_id"
        ),
        1
    );
    let published = world.store.semantic_at(pin).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    assert_published_matches_staged(&published, &staged);
    assert!(
        published
            .provenance
            .iter()
            .filter_map(|p| p.basis.as_ref())
            .map(|basis| basis.artifact_hash.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == 2
    );
    let report = world
        .store
        .semantic_batch_report_at(pin, &parsed_sha(&descriptor))
        .unwrap()
        .unwrap();
    assert_eq!(report["descriptorSha256"], json!(descriptor.1));
}

fn parsed_sha(descriptor: &(PathBuf, String)) -> String {
    descriptor.1.clone()
}

/// `(proof_id, kind, digest, language, path)` of every stored proof, ordinal-free.
fn stored_proofs(world: &World) -> Vec<(String, String, String, String, String)> {
    world
        .db()
        .prepare("SELECT lower(hex(p.proof_id)),p.record_kind,lower(hex(p.fact_digest)),d.language,d.path FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id ORDER BY p.proof_id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn proof_ids_and_fact_digests_ignore_page_split_and_artifact_order() {
    let variant = |world: &World, swap: bool, rows: usize| {
        let (a, b) = definitions_docs();
        let mut fixture = world.fixture().rows_per_page(rows);
        if swap {
            fixture.artifact("javascript", vec![b]);
            fixture.artifact("javascript", vec![a]);
        } else {
            fixture.artifact("javascript", vec![a]);
            fixture.artifact("javascript", vec![b]);
        }
        world.write(&fixture)
    };
    // Within one revision the staged proof and provenance identities are the same however the
    // batch is split.
    let world = definitions_world();
    let identities = |descriptor: &(PathBuf, String)| {
        let (mut admitted, _, _) = world
            .join_with(
                descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        let claims: Vec<(String, String)> = admitted
            .stage_mut()
            .conn()
            .unwrap()
            .prepare("SELECT proof_id,fact_digest FROM claims ORDER BY proof_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let publication = testing::staged_publication(&mut admitted).unwrap();
        let mut provenance: Vec<String> = publication
            .provenance
            .iter()
            .map(|p| format!("{}|{:?}", p.id, p.derived_from))
            .collect();
        provenance.sort();
        (claims, provenance)
    };
    let (claims, provenance) = identities(&variant(&world, false, 1));
    assert_eq!(claims.len(), 5);
    for (swap, rows) in [(false, 2), (true, 1), (true, 8)] {
        let (other_claims, other_provenance) = identities(&variant(&world, swap, rows));
        assert_eq!(claims, other_claims, "swap {swap}, rows {rows}");
        assert_eq!(provenance, other_provenance, "swap {swap}, rows {rows}");
    }
    // Published rows carry the same fact digests whatever the split.
    let digests = |swap: bool, rows: usize| {
        let world = definitions_world();
        let descriptor = variant(&world, swap, rows);
        world.publish(&descriptor).unwrap();
        stored_proofs(&world)
            .into_iter()
            .map(|(_, kind, digest, language, path)| (kind, digest, language, path))
            .collect::<Vec<_>>()
    };
    let mut expected = digests(false, 1);
    expected.sort();
    for (swap, rows) in [(false, 2), (true, 1), (true, 8)] {
        let mut other = digests(swap, rows);
        other.sort();
        assert_eq!(expected, other, "swap {swap}, rows {rows}");
    }
}

#[test]
fn identical_envelopes_are_deduplicated_per_authenticated_tuple() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    // The same occurrence is recorded twice in one artifact.
    let repeated = a.clone().occurrence(&[0, 9, 12], &[], "pkg run.", 1);
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![repeated, b])]);
    let (_, mut admitted, _) = world.publish(&descriptor).unwrap();
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_proofs"), 5);
    assert_eq!(claim_count(&mut admitted), 5);
    assert_eq!(
        world.count("SELECT COUNT(DISTINCT capture_id||fact_digest) FROM semantic_raw_proofs"),
        5
    );
    // The same facts in a second world carry the same digests: the dedup key is the fact, not
    // the artifact position.
    let other = definitions_world();
    let descriptor =
        one_artifact_per_language(&other, vec![("javascript", vec![a, definitions_docs().1])]);
    other.publish(&descriptor).unwrap();
    let digests = |world: &World| -> Vec<String> {
        world
            .db()
            .prepare("SELECT lower(hex(fact_digest)) FROM semantic_raw_proofs ORDER BY fact_digest")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(digests(&world), digests(&other));
}

#[test]
fn empty_document_languages_bind_through_batch_publication_and_stored_rejoin() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
                ("src/C.py", "def f():\n    f()\n"),
            ],
        )
    });
    let (a, b) = definitions_docs();
    let python = DocSpec::new("src/C.py")
        .occurrence(&[0, 4, 5], &[], "pkg f().", 1)
        .occurrence(&[1, 4, 5], &[1, 4, 7], "pkg f().", 0);
    let mut fixture = world.fixture();
    let mut originals = Vec::new();
    for (language, docs) in [("javascript", vec![a, b]), ("python", vec![python])] {
        let ordinal = fixture.artifact(language, docs.clone());
        let mut index =
            scip::types::Index::parse_from_bytes(&fixture.scip_bytes(language, &docs)).unwrap();
        for document in &mut index.documents {
            document.language.clear();
        }
        let bytes = index.write_to_bytes().unwrap();
        fixture.override_artifact_raw(ordinal, bytes.clone());
        originals.push(bytes);
    }
    let descriptor = world.write(&fixture);
    let parsed = Descriptor::parse(&fs::read(&descriptor.0).unwrap()).unwrap();
    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap();
    let published = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&published, &staged);
    let assert_bound = |snapshot: &trellis::semantic_evidence::SemanticSnapshot| {
        use trellis::semantic_evidence::Language;
        assert!(!snapshot.provenance.is_empty());
        for proof in &snapshot.provenance {
            let expected = if proof.document.path.ends_with(".py") {
                ("python", Language::Python)
            } else {
                ("javascript", Language::Javascript)
            };
            assert_eq!(proof.document.language, expected.0);
            assert_eq!(proof.basis.as_ref().unwrap().language, expected.1);
        }
    };
    assert_bound(&published);
    let proofs = stored_proofs(&world);
    assert_eq!(proofs.len(), 7);
    for (_, _, _, language, path) in &proofs {
        assert_eq!(
            language,
            if path.ends_with(".py") {
                "python"
            } else {
                "javascript"
            }
        );
    }
    let db = world.db();
    for (artifact, original) in parsed.artifacts.iter().zip(&originals) {
        let (stored_hash, stored): (String, Vec<u8>) = db
            .query_row(
                "SELECT artifact_hash,binary_bytes FROM semantic_raw_captures WHERE ordinal=?1",
                [artifact.ordinal],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored, *original);
        assert_eq!(stored_hash, artifact.sha256);
        assert_eq!(stored_hash, semantic_batch_support::sha256(original));
        let index = scip::types::Index::parse_from_bytes(&stored).unwrap();
        assert!(
            index
                .documents
                .iter()
                .all(|document| document.language.is_empty())
        );
    }
    drop(db);
    let imported = world.basis_artifacts();
    assert_eq!(imported.len(), 3);
    // Native recovery authenticates the stored originals again, not the admitted stage.
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(world.basis_artifacts(), imported);
    assert_eq!(stored_proofs(&world), proofs);
    assert_bound(
        &world
            .store
            .semantic_at(world.store.index_baseline().unwrap())
            .unwrap(),
    );
}

// These marker fields are copied from the real scip-typescript 0.4.0 and scip-python
// 0.6.6 outputs diagnosed in #423; Pyrefly writes the same Python marker (#1506). All omit
// SymbolInformation.kind (numeric 0).
fn real_module_marker_batch(language: &str) {
    let (files, a, b, marker_symbols) = match language {
        "javascript" => (
            vec![
                // The producer fixture's package root names its module markers (#443).
                (
                    "package.json",
                    "{\"name\":\"trellis-producer-fixture-js\",\"version\":\"1.0.0\"}\n",
                ),
                (
                    "src/a.js",
                    "export function greet(name) {\n  return \"hello \" + name;\n}\n",
                ),
                (
                    "src/b.js",
                    "import { greet } from \"./a.js\";\n\nexport function welcome(user) {\n  return greet(user) + \"!\";\n}\n",
                ),
            ],
            DocSpec::new("src/a.js")
                .occurrence(
                    &[0, 0, 0],
                    &[0, 0, 3, 0],
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/",
                    1,
                )
                .symbol(
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/",
                    0,
                    &[],
                )
                .occurrence(
                    &[0, 16, 21],
                    &[],
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/greet().",
                    1,
                )
                .symbol(
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/greet().",
                    17,
                    &[],
                ),
            DocSpec::new("src/b.js")
                .occurrence(
                    &[0, 0, 0],
                    &[0, 0, 5, 0],
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`b.js`/",
                    1,
                )
                .symbol(
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`b.js`/",
                    0,
                    &[],
                )
                .occurrence(
                    &[3, 9, 14],
                    &[3, 9, 20],
                    "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/greet().",
                    0,
                ),
            [
                "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/",
                "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`b.js`/",
            ],
        ),
        "python" => (
            vec![
                (
                    "pkg/a.py",
                    "def greet(name):\n    return \"hello \" + name\n",
                ),
                (
                    "pkg/b.py",
                    "from pkg.a import greet\n\n\ndef welcome(user):\n    return greet(user) + \"!\"\n",
                ),
            ],
            DocSpec::new("pkg/a.py")
                .occurrence(
                    &[0, 0, 0],
                    &[],
                    "scip-python python trellis-workspace 0 `pkg.a`/__init__:",
                    1,
                )
                .symbol(
                    "scip-python python trellis-workspace 0 `pkg.a`/__init__:",
                    0,
                    &[],
                )
                .occurrence(
                    &[0, 4, 9],
                    &[],
                    "scip-python python trellis-workspace 0 `pkg.a`/greet().",
                    1,
                )
                .symbol(
                    "scip-python python trellis-workspace 0 `pkg.a`/greet().",
                    12,
                    &[],
                ),
            DocSpec::new("pkg/b.py")
                .occurrence(
                    &[0, 0, 0],
                    &[],
                    "scip-python python trellis-workspace 0 `pkg.b`/__init__:",
                    1,
                )
                .symbol(
                    "scip-python python trellis-workspace 0 `pkg.b`/__init__:",
                    0,
                    &[],
                )
                .occurrence(
                    &[4, 11, 16],
                    &[4, 11, 22],
                    "scip-python python trellis-workspace 0 `pkg.a`/greet().",
                    8,
                ),
            [
                "scip-python python trellis-workspace 0 `pkg.a`/__init__:",
                "scip-python python trellis-workspace 0 `pkg.b`/__init__:",
            ],
        ),
        _ => unreachable!(),
    };
    let world = world(|root| write_files(root, &files));
    let descriptor = one_artifact_per_language(&world, vec![(language, vec![a, b])]);
    let memory = world.memory_admission(&descriptor);
    let markers: Vec<_> = memory
        .merged
        .claims
        .iter()
        .filter(|claim| {
            claim.envelope.record_kind == "occurrence"
                && marker_symbols.contains(&claim.envelope.raw["symbol"].as_str().unwrap())
        })
        .collect();
    assert_eq!(markers.len(), 2);
    for marker in &markers {
        assert_eq!(
            marker.envelope.raw["range"],
            json!({"encoding":"legacy","values":[0,0,0]})
        );
        assert_eq!(marker.envelope.raw["symbolRoles"], json!(1));
    }
    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap();
    let published = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&published, &staged);
    for symbol in marker_symbols {
        let marker = published
            .symbols
            .iter()
            .find(|row| row.key.symbol == symbol)
            .unwrap();
        assert!(
            marker.declarations.is_empty(),
            "file marker is not a measured declaration name"
        );
    }
    assert!(
        published
            .references
            .iter()
            .any(|row| row.spelling == "greet")
    );
    assert!(
        published
            .call_bindings
            .iter()
            .any(|row| row.call_id.is_some())
    );
    assert!(
        published
            .declaration_bindings
            .iter()
            .any(|row| row.syntax_id.is_some())
    );
    // No measured row may be fabricated from either zero-width file marker.
    for marker in markers {
        let derived: Vec<_> = published
            .provenance
            .iter()
            .filter(|row| {
                row.derived_from
                    .as_ref()
                    .is_some_and(|from| from.provenance_id == marker.captured_proof_id)
            })
            .map(|row| &row.id)
            .collect();
        assert!(
            published
                .declaration_bindings
                .iter()
                .all(|row| !derived.contains(&&row.provenance_id))
        );
        assert!(
            published
                .references
                .iter()
                .all(|row| !derived.contains(&&row.provenance_id))
        );
        assert!(
            published
                .call_bindings
                .iter()
                .all(|row| !derived.contains(&&row.provenance_id))
        );
    }
    let db = world.db();
    for claim in &memory.merged.claims {
        // The envelope bytes are not stored; the digest is their SHA-256 (#1248 PR 3).
        let (kind, digest): (String, String) = db.query_row(
            "SELECT record_kind,lower(hex(fact_digest)) FROM semantic_raw_proofs WHERE proof_id=unhex(?1)",
            [&claim.captured_proof_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(kind, claim.envelope.record_kind);
        assert_eq!(digest, claim.fact_digest);
    }
    let (stored_hash, stored): (String, Vec<u8>) = db
        .query_row(
            "SELECT artifact_hash,binary_bytes FROM semantic_raw_captures",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, memory.artifacts[0]);
    assert_eq!(
        stored_hash,
        semantic_batch_support::sha256(&memory.artifacts[0])
    );
    drop(db);
    let proofs = stored_proofs(&world);
    drop(admitted);
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(stored_proofs(&world), proofs);
}

#[test]
fn real_typescript_empty_module_markers_publish_and_rejoin_without_measured_anchors() {
    real_module_marker_batch("javascript");
}

/// Real scip-typescript 0.4.0 bytes for issue #444: its reference occurrences carry no
/// enclosing range, and calls bind at their exact measured callee spans on both join paths.
#[test]
fn real_typescript_calls_bind_identically_in_batch_and_memory_joins() {
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import/issue444-javascript-calls");
    let read = |path: &str| fs::read_to_string(fixture_dir.join(path)).unwrap();
    let (lib, main) = (read("src/lib.js"), read("src/main.js"));
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/lib.js", &lib),
                ("src/main.js", &main),
                // The fixture's package root names its module markers (#443).
                (
                    "package.json",
                    r#"{"name":"issue444-fixture","version":"1.0.0"}"#,
                ),
            ],
        )
    });
    let mut fixture = world.fixture().reference("scip-typescript");
    let ordinal = fixture.artifact(
        "javascript",
        vec![DocSpec::new("src/lib.js"), DocSpec::new("src/main.js")],
    );
    fixture.override_artifact_raw(ordinal, fs::read(fixture_dir.join("index.scip")).unwrap());
    let descriptor = world.write(&fixture);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    assert_same_publication(&staged, &memory, "real scip-typescript calls");
    // Callee and dispatch (owner ruling 2026-10-30, #470): plain calls of free functions,
    // the imported `helper` included, are direct. scip-typescript's kind 0 (unspecified) defers
    // to the measured native kind (#473), so `new Widget(3)` binds the class constructor and is
    // constructor, and the member call `w.run()` binds the method with dispatch unknown.
    let callees = |bindings: &[trellis::semantic_evidence::CallBinding]| {
        let mut callees: Vec<_> = bindings
            .iter()
            .map(|binding| {
                let range = &binding.join.anchor.range;
                assert!(binding.call_id.is_some());
                (&main[range.start..range.end], binding.dispatch)
            })
            .collect();
        callees.sort_by_key(|(callee, _)| *callee);
        callees
    };
    {
        use trellis::semantic_evidence::Dispatch::{Constructor, Direct, Dynamic};
        assert_eq!(
            callees(&staged.call_bindings),
            [
                ("Widget", Constructor),
                ("helper", Direct),
                ("plain", Direct),
                ("plain", Direct),
                ("register", Direct),
                ("run", Dynamic),
            ]
        );
    }
    for name in ["helper", "Widget", "run"] {
        let binding = staged
            .call_bindings
            .iter()
            .find(|binding| {
                let range = &binding.join.anchor.range;
                &main[range.start..range.end] == name
            })
            .unwrap();
        assert_eq!(binding.resolution, Resolution::Resolved, "{name}");
    }

    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let published = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&published, &staged);
    assert_eq!(published.call_bindings.len(), 6);
    // An unrelated edit rejoins every unchanged call binding at the new revision.
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    let head = world.store.index_baseline().unwrap();
    assert_eq!(
        callees(&world.store.semantic_at(head).unwrap().call_bindings),
        callees(&staged.call_bindings)
    );
}

/// #473: the real #444 bytes with an explicit SCIP kind on the constructor and `run` symbols.
/// `Constructor` (9) agrees only with the constructor; `Method` (26) agrees with both native
/// `method` declarations; `Function` (17) conflicts with both. Batch equals memory in each case.
#[test]
fn real_typescript_explicit_symbol_kind_is_checked_identically_in_batch_and_memory() {
    use protobuf::EnumOrUnknown;
    use trellis::semantic_evidence::Dispatch::{Constructor, Direct, Dynamic, Unknown};
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import/issue444-javascript-calls");
    let read = |path: &str| fs::read_to_string(fixture_dir.join(path)).unwrap();
    let (lib, main) = (read("src/lib.js"), read("src/main.js"));
    for (kind, widget, run) in [
        (
            9,
            (Resolution::Resolved, Constructor),
            (Resolution::Unresolved, Unknown),
        ),
        (
            26,
            (Resolution::Resolved, Constructor),
            (Resolution::Resolved, Dynamic),
        ),
        (
            17,
            (Resolution::Unresolved, Unknown),
            (Resolution::Unresolved, Unknown),
        ),
    ] {
        let mut index = scip::types::Index::parse_from_bytes(
            &fs::read(fixture_dir.join("index.scip")).unwrap(),
        )
        .unwrap();
        let mut replaced = 0;
        for info in index
            .documents
            .iter_mut()
            .flat_map(|d| d.symbols.iter_mut())
        {
            if ["Widget#`<constructor>`().", "Widget#run()."]
                .iter()
                .any(|suffix| info.symbol.ends_with(suffix))
            {
                info.kind = EnumOrUnknown::from_i32(kind);
                replaced += 1;
            }
        }
        assert_eq!(replaced, 2);
        let world = world(|root| {
            write_files(
                root,
                &[
                    ("src/lib.js", &lib),
                    ("src/main.js", &main),
                    (
                        "package.json",
                        r#"{"name":"issue444-fixture","version":"1.0.0"}"#,
                    ),
                ],
            )
        });
        let mut fixture = world.fixture().reference("scip-typescript");
        let ordinal = fixture.artifact(
            "javascript",
            vec![DocSpec::new("src/lib.js"), DocSpec::new("src/main.js")],
        );
        fixture.override_artifact_raw(ordinal, index.write_to_bytes().unwrap());
        let descriptor = world.write(&fixture);
        let (mut admitted, _, _) = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        drop(admitted);
        let memory = world.memory_publication(&descriptor, DestinationMutations::default());
        assert_same_publication(&staged, &memory, &format!("explicit kind {kind}"));
        let mut callees: Vec<_> = staged
            .call_bindings
            .iter()
            .map(|binding| {
                let range = &binding.join.anchor.range;
                (
                    &main[range.start..range.end],
                    (binding.resolution, binding.dispatch),
                )
            })
            .collect();
        callees.sort_by_key(|(callee, _)| *callee);
        let direct = (Resolution::Resolved, Direct);
        assert_eq!(
            callees,
            [
                ("Widget", widget),
                ("helper", direct),
                ("plain", direct),
                ("plain", direct),
                ("register", direct),
                ("run", run),
            ],
            "explicit kind {kind}"
        );
    }
}

const ISSUE444_PACKAGE: &str = r#"{"name":"issue444-fixture","version":"1.0.0"}"#;

/// The real #444 bytes with `src/lib.js` and `src/main.js` renamed to `lib` and `main` (paths
/// and module markers), and optionally an explicit SCIP kind on the constructor and `run`.
fn issue444_retargeted(lib: &str, main: &str, kind: Option<i32>) -> Vec<u8> {
    use protobuf::{EnumOrUnknown, Message};
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import/issue444-javascript-calls");
    let mut index =
        scip::types::Index::parse_from_bytes(&fs::read(fixture_dir.join("index.scip")).unwrap())
            .unwrap();
    let rename = |text: &str| {
        text.replace(
            "`lib.js`",
            &format!("`{}`", lib.rsplit('/').next().unwrap()),
        )
        .replace(
            "`main.js`",
            &format!("`{}`", main.rsplit('/').next().unwrap()),
        )
    };
    for document in &mut index.documents {
        document.relative_path = match document.relative_path.as_str() {
            "src/lib.js" => lib.to_owned(),
            "src/main.js" => main.to_owned(),
            other => panic!("unexpected document {other}"),
        };
        for occurrence in &mut document.occurrences {
            occurrence.symbol = rename(&occurrence.symbol);
        }
        for info in &mut document.symbols {
            info.symbol = rename(&info.symbol);
            for relationship in &mut info.relationships {
                relationship.symbol = rename(&relationship.symbol);
            }
            let explicit = info.symbol.ends_with("Widget#`<constructor>`().")
                || info.symbol.ends_with("Widget#run().");
            if let (Some(kind), true) = (kind, explicit) {
                info.kind = EnumOrUnknown::from_i32(kind);
            }
        }
    }
    index.write_to_bytes().unwrap()
}

/// Joins the retargeted #444 bytes (artifact covering `languages`), checks the staged join
/// equals the memory join, and returns the `(callee, resolution, dispatch)` of every call in
/// `main`, sorted by callee text.
fn issue444_calls(
    lib: &str,
    main: &str,
    languages: &[&str],
    kind: Option<i32>,
) -> Vec<(String, Resolution, trellis::semantic_evidence::Dispatch)> {
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import/issue444-javascript-calls");
    let read = |path: &str| fs::read_to_string(fixture_dir.join(path)).unwrap();
    let (lib_text, main_text) = (read("src/lib.js"), read("src/main.js"));
    let world = world(|root| {
        write_files(
            root,
            &[
                (lib, &lib_text),
                (main, &main_text),
                ("package.json", ISSUE444_PACKAGE),
            ],
        )
    });
    let mut fixture = world.fixture().reference("scip-typescript");
    let ordinal =
        fixture.artifact_languages(languages, vec![DocSpec::new(lib), DocSpec::new(main)]);
    fixture.override_artifact_raw(ordinal, issue444_retargeted(lib, main, kind));
    let descriptor = world.write(&fixture);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    assert_same_publication(&staged, &memory, &format!("{lib} {main} kind {kind:?}"));
    let mut calls: Vec<_> = staged
        .call_bindings
        .iter()
        .map(|binding| {
            let range = &binding.join.anchor.range;
            (
                main_text[range.start..range.end].to_owned(),
                binding.resolution,
                binding.dispatch,
            )
        })
        .collect();
    calls.sort_by(|a, b| a.0.cmp(&b.0));
    calls
}

/// Calls in a TypeScript document dispatch as JavaScript's do: a plain call of a function is
/// direct, `new` of a class (its constructor method is the target) is constructor, and a member
/// call of a method is dynamic.
#[test]
fn typescript_calls_dispatch_direct_constructor_and_dynamic() {
    use trellis::semantic_evidence::Dispatch::{Constructor, Direct, Dynamic};
    let resolved = Resolution::Resolved;
    let calls = issue444_calls("src/lib.ts", "src/main.ts", &["typescript"], None);
    let expected = [
        ("Widget", resolved, Constructor),
        ("helper", resolved, Direct),
        ("plain", resolved, Direct),
        ("plain", resolved, Direct),
        ("register", resolved, Direct),
        ("run", resolved, Dynamic),
    ]
    .map(|(c, r, d)| (c.to_owned(), r, d));
    assert_eq!(calls, expected);
}

/// The own-language guard is unchanged: a JavaScript document's call of a declaration in a
/// TypeScript document of the same artifact stays unknown.
#[test]
fn javascript_call_of_a_typescript_declaration_stays_unknown() {
    use trellis::semantic_evidence::Dispatch::{Direct, Unknown};
    let resolved = Resolution::Resolved;
    let calls = issue444_calls(
        "src/lib.ts",
        "src/main.js",
        &["javascript", "typescript"],
        None,
    );
    let by_callee = |name: &str| -> Vec<_> {
        calls
            .iter()
            .filter(|(callee, _, _)| callee == name)
            .map(|(_, resolution, dispatch)| (*resolution, *dispatch))
            .collect()
    };
    for imported in ["helper", "Widget", "run"] {
        assert_eq!(by_callee(imported), [(resolved, Unknown)], "{imported}");
    }
    assert_eq!(by_callee("plain"), [(resolved, Direct), (resolved, Direct)]);
    assert_eq!(by_callee("register"), [(resolved, Direct)]);
}

/// #473 for TypeScript: the constructor's explicit kind `Constructor` (9) binds, `Method` (26)
/// binds both, and `Function` (17) conflicts with both.
#[test]
fn typescript_explicit_symbol_kinds_are_checked() {
    use trellis::semantic_evidence::Dispatch::{Constructor, Dynamic, Unknown};
    for (kind, widget, run) in [
        (
            9,
            (Resolution::Resolved, Constructor),
            (Resolution::Unresolved, Unknown),
        ),
        (
            26,
            (Resolution::Resolved, Constructor),
            (Resolution::Resolved, Dynamic),
        ),
        (
            17,
            (Resolution::Unresolved, Unknown),
            (Resolution::Unresolved, Unknown),
        ),
    ] {
        let calls = issue444_calls("src/lib.ts", "src/main.ts", &["typescript"], Some(kind));
        let pick = |name: &str| {
            calls
                .iter()
                .find(|(callee, _, _)| callee == name)
                .map(|(_, resolution, dispatch)| (*resolution, *dispatch))
                .unwrap()
        };
        assert_eq!(pick("Widget"), widget, "kind {kind}");
        assert_eq!(pick("run"), run, "kind {kind}");
    }
}

/// `new C()` of a TypeScript class without an explicit constructor binds the class symbol, whose
/// native declaration kind is `type`: it is constructor, and the same shapes as JavaScript's
/// stay unknown (`C()`, member calls of a free function).
#[test]
fn typescript_new_of_a_class_without_a_constructor_is_constructor() {
    use trellis::semantic_evidence::Dispatch::{Constructor, Direct, Unknown};
    let source =
        "class W {}\nfunction m(o){ new W(); new o.W(); W(); h(); o.h(); }\nfunction h(){}\n";
    let world = world(|root| write_files(root, &[("D.ts", source)]));
    let mut doc = DocSpec::new("D.ts")
        .symbol("pkg W#", 7, &[])
        .symbol("pkg h().", 17, &[]);
    for (needle, nth, symbol, roles) in [
        ("W", 0, "pkg W#", 1),
        ("h", 2, "pkg h().", 1),
        ("W", 1, "pkg W#", 0),
        ("W", 2, "pkg W#", 0),
        ("W", 3, "pkg W#", 0),
        ("h", 0, "pkg h().", 0),
        ("h", 1, "pkg h().", 0),
    ] {
        doc = occ_at(doc, source, (needle, nth), None, symbol, roles);
    }
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact_languages(&["typescript"], vec![doc]);
    let descriptor = world.write(&fixture);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    assert_same_publication(&staged, &memory, "typescript dispatch shapes");
    let mut dispatches: Vec<_> = staged
        .call_bindings
        .iter()
        .map(|b| {
            assert_eq!(b.resolution, Resolution::Resolved);
            let range = &b.join.anchor.range;
            (range.start, &source[range.start - 2..range.end], b.dispatch)
        })
        .collect();
    dispatches.sort_by_key(|(start, _, _)| *start);
    assert_eq!(
        dispatches
            .into_iter()
            .map(|(_, text, dispatch)| (text, dispatch))
            .collect::<Vec<_>>(),
        [
            ("w W", Constructor),
            ("o.W", Constructor),
            ("; W", Unknown),
            ("; h", Direct),
            ("o.h", Unknown),
        ]
    );
}

/// Joins one Rust document whose `S` is defined by its first occurrence and used by its second,
/// with `kind` stated for `S`, and checks the staged join equals the memory join. Returns the
/// use-site reference's resolution and its internal targets, with the syntax ID of the native
/// declaration the definition occurrence joins exactly.
fn rust_type_kind_join(source: &str, kind: i32) -> (Resolution, Vec<String>, String) {
    rust_kind_join(source, "S", "rust-analyzer cargo c 0.1.0 S#", kind)
}

/// [`rust_type_kind_join`] for the name `name`, defined by its first occurrence and used by its
/// last, as `symbol`.
fn rust_kind_join(
    source: &str,
    name: &str,
    symbol: &str,
    kind: i32,
) -> (Resolution, Vec<String>, String) {
    use trellis::semantic_evidence::Target;
    let world = world(|root| write_files(root, &[("src/lib.rs", source)]));
    let uses = source.matches(name).count();
    let doc = occ_at(
        DocSpec::new("src/lib.rs").symbol(symbol, kind, &[]),
        source,
        (name, 0),
        None,
        symbol,
        1,
    );
    let doc = occ_at(doc, source, (name, uses - 1), None, symbol, 0);
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact("rust", vec![doc]);
    let descriptor = world.write(&fixture);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    assert_same_publication(&staged, &memory, &format!("rust kind {kind}"));
    let internal = |target: &Target| match target {
        Target::Internal { syntax_id, .. } => Some(syntax_id.clone()),
        _ => None,
    };
    // The definition occurrence joins the native declaration exactly whatever kind it states.
    let definition = source.find(name).unwrap();
    let declaration = staged
        .declaration_bindings
        .iter()
        .find(|row| row.join.anchor.range.start == definition)
        .and_then(|row| row.syntax_id.clone())
        .unwrap_or_else(|| panic!("kind {kind}: the definition joins no declaration"));
    let use_site = source.rfind(name).unwrap();
    let reference = staged
        .references
        .iter()
        .find(|row| row.range.start == use_site)
        .unwrap_or_else(|| panic!("kind {kind}: no use-site reference"));
    let targets = reference
        .declared_target
        .iter()
        .chain(&reference.candidates)
        .filter_map(internal)
        .collect();
    (reference.resolution, targets, declaration)
}

/// #1231 (supervisor amendment 2026-11-19 under the #473/#557 rulings): rust-analyzer 1.98.1
/// states `Struct` (49), `Trait` (53) and `Union` (59) for what a native Rust `type` is, so the
/// symbol binds its exact native declaration and a use-site reference to it resolves to that
/// declaration, identically in the batch and memory joins.
fn assert_rust_type_kind_binds(kind: i32, source: &str) {
    let (resolution, targets, declaration) = rust_type_kind_join(source, kind);
    assert_eq!(resolution, Resolution::Resolved, "kind {kind}");
    assert!(!targets.is_empty(), "kind {kind}");
    assert!(targets.iter().all(|id| *id == declaration), "kind {kind}");
}

#[test]
fn rust_struct_kind_binds_a_native_type() {
    assert_rust_type_kind_binds(49, "pub struct S;\npub fn f(_: S) {}\n");
}

#[test]
fn rust_trait_kind_binds_a_native_type() {
    assert_rust_type_kind_binds(53, "pub trait S {}\npub fn f(_: &dyn S) {}\n");
}

#[test]
fn rust_union_kind_binds_a_native_type() {
    assert_rust_type_kind_binds(59, "pub union S { a: u32 }\npub fn f(_: S) {}\n");
}

/// #1234 (owner ruling 2026-11-19): rust-analyzer 1.98.1 states `EnumMember` (12) for every enum
/// variant, unit, tuple or struct. A native `variant` accepts it, so a use-site reference to the
/// variant resolves to its exact declaration, identically in the batch and memory joins.
#[test]
fn rust_enum_member_kind_binds_a_native_variant() {
    for (variant, source) in [
        ("Cpu", "pub enum B { Cpu }\npub fn f() -> B { B::Cpu }\n"),
        (
            "Metal",
            "pub enum B { Metal(u8) }\npub fn f() -> B { B::Metal(1) }\n",
        ),
        (
            "Gpu",
            "pub enum B { Gpu { n: u8 } }\npub fn f() -> B { B::Gpu { n: 1 } }\n",
        ),
    ] {
        let symbol = format!("rust-analyzer cargo c 0.1.0 B#{variant}#");
        let (resolution, targets, declaration) = rust_kind_join(source, variant, &symbol, 12);
        assert_eq!(resolution, Resolution::Resolved, "{variant}");
        assert!(!targets.is_empty(), "{variant}");
        assert!(targets.iter().all(|id| *id == declaration), "{variant}");
    }
}

/// #1234: an unspecified kind (0) defers to the measured native `variant` (#473).
#[test]
fn rust_unspecified_kind_binds_a_native_variant() {
    let (resolution, targets, declaration) = rust_kind_join(
        "pub enum B { Cpu }\npub fn f() -> B { B::Cpu }\n",
        "Cpu",
        "rust-analyzer cargo c 0.1.0 B#Cpu#",
        0,
    );
    assert_eq!(resolution, Resolution::Resolved);
    assert!(targets.iter().all(|id| *id == declaration) && !targets.is_empty());
}

/// #1234: a stated kind that conflicts with a native `variant` (`Class` 7, `Struct` 49,
/// `Function` 17, `Field` 15) binds the symbol to no target, so the use-site reference stays
/// unresolved and never names the variant.
#[test]
fn rust_variant_with_a_conflicting_stated_kind_binds_nothing() {
    for kind in [7, 15, 17, 49] {
        let (resolution, targets, declaration) = rust_kind_join(
            "pub enum B { Cpu }\npub fn f() -> B { B::Cpu }\n",
            "Cpu",
            "rust-analyzer cargo c 0.1.0 B#Cpu#",
            kind,
        );
        assert_eq!(resolution, Resolution::Unresolved, "kind {kind}");
        assert!(!targets.contains(&declaration), "kind {kind}");
    }
}

/// #1234: rust-analyzer 1.98.1 states `AssociatedType` (3) for a trait's associated type, now a
/// native `alias` like an impl's `type`, so a use-site `X::Op` resolves to the trait's exact
/// declaration, identically in the batch and memory joins.
#[test]
fn rust_associated_type_kind_binds_a_trait_associated_type() {
    for source in [
        "pub trait T { type Op; }\npub fn f<X: T>(_: X::Op) {}\n",
        "pub trait T { type Op: Clone; }\npub fn f<X: T>(_: X::Op) {}\n",
    ] {
        let (resolution, targets, declaration) =
            rust_kind_join(source, "Op", "rust-analyzer cargo c 0.1.0 T#Op#", 3);
        assert_eq!(resolution, Resolution::Resolved, "{source}");
        assert!(!targets.is_empty(), "{source}");
        assert!(targets.iter().all(|id| *id == declaration), "{source}");
    }
}

/// #473 still holds for a native Rust `type`: a stated kind that conflicts with it (`Function`,
/// 17, or `Method`, 26) binds the symbol to no target, so the use-site reference stays
/// unresolved and never names the declaration.
#[test]
fn rust_type_with_a_conflicting_stated_kind_binds_nothing() {
    for kind in [17, 26] {
        let (resolution, targets, declaration) =
            rust_type_kind_join("pub struct S;\npub fn f(_: S) {}\n", kind);
        assert_eq!(resolution, Resolution::Unresolved, "kind {kind}");
        assert!(!targets.contains(&declaration), "kind {kind}");
    }
}

/// A module that a SCIP definition occurrence defines over some span of its document, and a
/// use of it in another document (#1235).
struct ModuleJoin {
    /// The declaration the module's definition occurrence joins exactly, if any.
    bound: Option<String>,
    /// The defining document's root module declaration.
    root: String,
    /// The use-site reference's resolution, if it has a reference row.
    resolution: Option<Resolution>,
    /// The use-site reference's internal targets.
    targets: Vec<String>,
}

/// A two-line Rust module and a crate root that declares it and calls into it.
const RUST_MODULE: (&str, &str) = ("src/detect.rs", "pub fn g() {}\npub fn h() {}\n");
const RUST_MODULE_USER: (&str, &str) = ("src/lib.rs", "mod detect;\npub fn f() { detect::g() }\n");

/// The `[startLine, startCharacter, endLine, endCharacter]` range of all of `source`.
fn whole_document(source: &str) -> Vec<i32> {
    let lines = source.bytes().filter(|b| *b == b'\n').count() as i32;
    let last = source.rsplit('\n').next().unwrap().len() as i32;
    vec![0, 0, lines, last]
}

/// A batch whose artifact defines module `symbol` (stated `kind`) by one occurrence at `range`
/// in `module_path` and uses it at the second occurrence of `needle` in `user`.
fn module_descriptor(
    world: &World,
    (producer, language): (&str, &str),
    module_path: &str,
    user: (&str, &str),
    needle: &str,
    (symbol, kind, range): (&str, i32, &[i32]),
) -> (PathBuf, String) {
    let definition = DocSpec::new(module_path)
        .symbol(symbol, kind, &[])
        .occurrence(range, &[], symbol, 1);
    let use_site = occ_at(DocSpec::new(user.0), user.1, (needle, 1), None, symbol, 0);
    let mut fixture = world.fixture().reference(producer);
    fixture.artifact(language, vec![definition, use_site]);
    world.write(&fixture)
}

/// Joins `module` (path, source), whose module symbol `symbol` (stated `kind`) one definition
/// occurrence defines at `range`, with `user`, whose second occurrence of `needle` uses it, and
/// checks the staged join equals the memory join and that the batch publishes.
fn module_definition_join(
    (producer, language): (&str, &str),
    module: (&str, &str),
    user: (&str, &str),
    needle: &str,
    (symbol, kind, range): (&str, i32, &[i32]),
) -> (ModuleJoin, World) {
    use trellis::semantic_evidence::{JoinStatus, Target};
    let world = world(|root| write_files(root, &[module, user]));
    let descriptor = module_descriptor(
        &world,
        (producer, language),
        module.0,
        user,
        needle,
        (symbol, kind, range),
    );
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    let case = format!("{language} {range:?} kind {kind}");
    assert_same_publication(&staged, &memory, &case);
    world.publish(&descriptor).unwrap();
    let (native, _) = world
        .store
        .retained_native_snapshot_at(world.store.index_baseline().unwrap())
        .unwrap();
    let root = native
        .declarations
        .iter()
        .find(|d| d.document.path == module.0 && d.kind == "module" && d.ancestors.is_empty())
        .unwrap()
        .syntax_id
        .clone();
    let bound = staged
        .declaration_bindings
        .iter()
        .find(|row| row.join.anchor.document.path == module.0)
        .filter(|row| row.join.status == JoinStatus::Exact)
        .and_then(|row| row.syntax_id.clone());
    let use_start = user.1.match_indices(needle).nth(1).unwrap().0;
    let reference = staged
        .references
        .iter()
        .find(|row| row.document.path == user.0 && row.range.start == use_start);
    let targets = reference
        .into_iter()
        .flat_map(|row| row.declared_target.iter().chain(&row.candidates))
        .filter_map(|target| match target {
            Target::Internal { syntax_id, .. } => Some(syntax_id.clone()),
            _ => None,
        })
        .collect();
    let join = ModuleJoin {
        bound,
        root,
        resolution: reference.map(|row| row.resolution),
        targets,
    };
    (join, world)
}

/// A Rust module definition over `range`, with `kind` stated for the module symbol.
fn rust_module_join(range: &[i32], kind: i32) -> (ModuleJoin, World) {
    module_definition_join(
        ("rust-analyzer", "rust"),
        RUST_MODULE,
        RUST_MODULE_USER,
        "detect",
        ("rust-analyzer cargo c 0.1.0 detect/", kind, range),
    )
}

/// Owner ruling 2026-11-19 (#1235): rust-analyzer defines a module by one occurrence over its
/// whole file, stating `Module` (29). That definition binds the document's native root module
/// declaration, so a use of the module resolves to it, identically in the batch and memory
/// joins, and the batch publishes.
#[test]
fn rust_whole_document_module_definition_binds_the_root_module() {
    let (join, _) = rust_module_join(&whole_document(RUST_MODULE.1), 29);
    assert_eq!(join.bound.as_ref(), Some(&join.root));
    assert_eq!(join.resolution, Some(Resolution::Resolved));
    assert_eq!(join.targets, vec![join.root.clone()]);
}

/// A use of a module keeps its root module target when only the module's document changes:
/// a local edit's witnessed rejoin retargets it by its stable ID, which has no name to recheck
/// (#1235).
#[test]
fn a_root_module_target_survives_a_local_edit_of_its_document() {
    let (join, world) = rust_module_join(&whole_document(RUST_MODULE.1), 29);
    assert_eq!(join.targets, vec![join.root.clone()]);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    let edited = format!("{}pub fn later() {{}}\n", RUST_MODULE.1);
    let work = local_edit(&world, RUST_MODULE.0, &edited, &counts);
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
    assert_use_resolves_to_root_module(&world, &join.root);
}

/// The published use of `detect` in `src/lib.rs` resolves to the root module of
/// `src/detect.rs`.
fn assert_use_resolves_to_root_module(world: &World, root: &str) {
    let head = world.store.index_baseline().unwrap();
    let published = world.store.semantic_at(head).unwrap();
    let use_start = RUST_MODULE_USER.1.rfind("detect").unwrap();
    let reference = published
        .references
        .iter()
        .find(|row| row.document.path == RUST_MODULE_USER.0 && row.range.start == use_start)
        .expect("the use keeps its reference row");
    assert_eq!(reference.resolution, Resolution::Resolved);
    assert!(matches!(
        &reference.declared_target,
        Some(trellis::semantic_evidence::Target::Internal { syntax_id, document, .. })
            if syntax_id == root && document.path == RUST_MODULE.0
    ));
}

/// A batch captured before the module's document changed still resolves the use to the root
/// module at head. Later local edits of another document, and of the module's, keep it: their
/// witnessed rejoin retargets it from the capture-side witness (#1235).
#[test]
fn a_root_module_target_survives_a_below_head_import_and_its_witness() {
    let other = ("src/other.rs", "pub fn other() {}\n");
    let world = world(|root| write_files(root, &[RUST_MODULE, RUST_MODULE_USER, other]));
    let captured = world.store.index_baseline().unwrap();
    let symbol = "rust-analyzer cargo c 0.1.0 detect/";
    let definition = DocSpec::new(RUST_MODULE.0)
        .symbol(symbol, 29, &[])
        .occurrence(&whole_document(RUST_MODULE.1), &[], symbol, 1);
    let user = RUST_MODULE_USER;
    let use_site = occ_at(DocSpec::new(user.0), user.1, ("detect", 1), None, symbol, 0);
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact("rust", vec![definition, use_site, DocSpec::new(other.0)]);
    let descriptor = world.write(&fixture);
    let later = format!("{}pub fn later() {{}}\n", RUST_MODULE.1);
    write_files(&world.root, &[(RUST_MODULE.0, &later)]);
    world.republish();
    let (pin, admitted, joined) = world.publish(&descriptor).unwrap();
    assert_eq!(joined.captured_pin(), captured);
    drop((admitted, joined));
    let (native, _) = world.store.retained_native_snapshot_at(pin).unwrap();
    let root = native
        .declarations
        .iter()
        .find(|d| d.document.path == RUST_MODULE.0 && d.kind == "module")
        .unwrap()
        .syntax_id
        .clone();
    assert_use_resolves_to_root_module(&world, &root);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    // The first edit builds the capture-side witness; the later ones rejoin from it.
    let edits = [
        (other.0, "pub fn other() { let _ = 1; }\n".to_owned()),
        (other.0, "pub fn other() { let _ = 2; }\n".to_owned()),
        (RUST_MODULE.0, format!("{later}pub fn again() {{}}\n")),
    ];
    for (edit, (path, edited)) in edits.iter().enumerate() {
        let work = local_edit(&world, path, edited, &counts);
        if edit > 0 {
            assert_eq!(work["witnessedRejoins"], 1, "edit {edit}: {work}");
            assert_eq!(work["fullFallbacks"], 0, "edit {edit}: {work}");
        }
        assert_use_resolves_to_root_module(&world, &root);
    }
}

/// #1235 fails closed on any span but the whole document: the first line alone, all but the
/// trailing newline, or all but the first byte binds no declaration, and the use stays
/// unresolved.
#[test]
fn rust_partial_document_module_definition_binds_nothing() {
    for range in [[0, 0, 1, 0], [0, 0, 1, 13], [0, 1, 2, 0]] {
        let (join, _) = rust_module_join(&range, 29);
        assert_eq!(join.bound, None, "{range:?}");
        assert_eq!(join.resolution, Some(Resolution::Unresolved), "{range:?}");
        assert!(join.targets.is_empty(), "{range:?}");
    }
}

/// #473 holds for the root module: a whole-document definition whose symbol states a kind
/// other than `Module` (`Function`, 17) binds the symbol to no target.
#[test]
fn rust_whole_document_definition_of_a_non_module_kind_resolves_nothing() {
    let (join, _) = rust_module_join(&whole_document(RUST_MODULE.1), 17);
    assert_eq!(join.resolution, Some(Resolution::Unresolved));
    assert!(!join.targets.contains(&join.root));
}

/// #1235 is a Rust rule: a whole-document definition in a Python document binds no
/// declaration, so the use never names the document's root module.
#[test]
fn python_whole_document_module_definition_binds_nothing() {
    let module = ("src/b.py", "def g(): pass\ndef h(): pass\n");
    let (join, _) = module_definition_join(
        ("pyrefly", "python"),
        module,
        ("src/a.py", "import b\nb.g()\n"),
        "b",
        (
            "scip-python python c 0.1.0 b/__init__:",
            29,
            &whole_document(module.1),
        ),
    );
    assert_eq!(join.bound, None);
    assert!(!join.targets.contains(&join.root));
}

/// #1603: a Python class redefined in one scope is one symbol in Pyrefly's output, its later
/// definition a plain occurrence (textual's `tests/test_binding.py` defines `BrokenApp(App)`
/// twice in one function). Both definitions name the same direct base, so the relationship
/// claim `Broken# -> Base#` is the endpoint pair of two syntactic bases.
fn redefined_class_world() -> (World, (PathBuf, String)) {
    let source = "class Base:\n    pass\n\n\ndef test_redefined():\n    class Broken(Base):\n        pass\n\n    class Broken(Base):\n        pass\n";
    let world =
        world(|root| write_files(root, &[("app/__init__.py", ""), ("app/main.py", source)]));
    let symbol = |name: &str| format!("scip-python python app 0 `app.main`/{name}");
    let (base, test, broken) = (
        symbol("Base#"),
        symbol("test_redefined()."),
        symbol("test_redefined().Broken#"),
    );
    let mut doc = DocSpec::new("app/main.py");
    for (needle, nth, symbol, roles) in [
        ("Base", 0, &base, 1),
        ("test_redefined", 0, &test, 1),
        ("Broken", 0, &broken, 1),
        ("Base", 1, &base, 0),
        // Pyrefly's redefinition: the same symbol, without the definition role.
        ("Broken", 1, &broken, 0),
        ("Base", 2, &base, 0),
    ] {
        doc = occ_at(doc, source, (needle, nth), None, symbol, roles);
    }
    let doc = doc
        .symbol(&base, 7, &[])
        .symbol(&test, 17, &[])
        .symbol(&broken, 7, &[base.as_str()]);
    let mut fixture = world.fixture().reference("pyrefly");
    fixture.artifact("python", vec![doc]);
    let descriptor = world.write(&fixture);
    (world, descriptor)
}

/// #1603: the redefined class's relationship claim is one fact. The staged join, the memory
/// rejoin and publication each derive exactly one `Extends` row, rather than failing closure
/// with a duplicate relationship fact.
#[test]
fn python_class_redefined_in_one_scope_extends_its_base_once() {
    use trellis::semantic_evidence::{RelationshipKind, TypeRelationship};
    let (world, descriptor) = redefined_class_world();
    let extends = |relationships: &[TypeRelationship]| {
        relationships
            .iter()
            .filter(|r| r.kind == RelationshipKind::Extends)
            .count()
    };
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    assert_eq!(extends(&staged.type_relationships), 1);
    drop(admitted);
    let memory = world
        .memory_rejoin(&descriptor, DestinationMutations::default())
        .unwrap()
        .publication;
    assert_eq!(extends(&memory.type_relationships), 1);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let published = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&published, &staged);
}

/// Duplicates the first staged type relationship, as a join that emitted one fact twice would.
const DUPLICATE_RELATIONSHIP: &str = "INSERT INTO out_type_relationships SELECT \
     (SELECT MAX(ord)+1 FROM out_type_relationships), doc, provenance_id, body \
     FROM out_type_relationships WHERE ord=(SELECT MIN(ord) FROM out_type_relationships)";

/// #1603: a publication closure check that fails is typed, `index_failed: <check>`, never an
/// internal error. The error holds only the closed check; the offending document and fact go
/// to the `closure_failure` log line.
#[test]
fn duplicate_relationship_fact_fails_closure_typed_naming_its_document() {
    let (world, descriptor) = redefined_class_world();
    testing::take_closure_failure_lines();
    testing::before_join_closure(|conn| {
        assert_eq!(conn.execute(DUPLICATE_RELATIONSHIP, []).unwrap(), 1);
    });
    let error = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .map(|_| ())
        .unwrap_err();
    assert_eq!(
        testing::semantic_import_stored_failure(&error),
        "index_failed: duplicate relationship fact"
    );
    let cause = format!("{error:#}");
    assert!(!cause.contains("app/main.py"), "{cause}");
    let lines = testing::take_closure_failure_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with(
            "index-phase closure_failure=duplicate relationship fact at=python document app/main.py: {"
        ) && lines[0].contains("\"extends\""),
        "{lines:?}"
    );
}

/// #1603: the catch-up continuation's closure is typed too, and what it settles stores only
/// the closed check. A failed continuation leaves the producer's coverage `failed` with an
/// unavailable diagnostic; that diagnostic holds `index_failed: <check>` and never the document
/// or fact, which only the log line names.
#[test]
fn continuation_closure_failures_are_typed_and_store_no_document() {
    for (edit, check, at) in [
        (
            DUPLICATE_RELATIONSHIP,
            "duplicate relationship fact",
            "python document app/main.py: {",
        ),
        (
            "INSERT INTO out_coverage SELECT (SELECT MAX(ord)+1 FROM out_coverage), language, path, \
             body, NULL, 0 FROM out_coverage WHERE ord=(SELECT MIN(ord) FROM out_coverage)",
            "duplicate coverage row",
            "python document app/",
        ),
        (
            "INSERT INTO out_coverage SELECT (SELECT MAX(ord)+1 FROM out_coverage), language, \
             'app/unselected.py', body, NULL, 0 FROM out_coverage WHERE ord=(SELECT MIN(ord) FROM out_coverage)",
            "coverage on an unselected document",
            "python document app/unselected.py",
        ),
    ] {
        let (world, descriptor) = redefined_class_world();
        world.publish(&descriptor).unwrap();
        write_files(&world.root, &[("app/other.py", "def other():\n    pass\n")]);
        testing::take_closure_failure_lines();
        // The FULL rejoin runs the continuation's closure over every document; a witnessed
        // one copies the unchanged `app/main.py` without it.
        world
            .store
            .update_semantic_test_hooks_for_tests(|hooks| hooks.force_full_rejoin = true);
        testing::before_join_closure(move |conn| {
            assert_eq!(conn.execute(edit, []).unwrap(), 1, "{edit}");
        });
        world.republish_with_rejoin();
        let diagnostics: Vec<String> = world
            .db()
            .prepare(
                "SELECT diagnostic FROM semantic_coverage WHERE revision_id=?1 \
                 AND diagnostic IS NOT NULL",
            )
            .unwrap()
            .query_map([world.head_key()], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(!diagnostics.is_empty(), "{check}");
        for diagnostic in &diagnostics {
            assert_eq!(
                diagnostic,
                &format!("selected raw capture unavailable: index_failed: {check}"),
                "{check}"
            );
        }
        let lines = testing::take_closure_failure_lines();
        assert!(
            lines
                .iter()
                .any(|line| line
                    .starts_with(&format!("index-phase closure_failure={check} at={at}"))),
            "{check}: {lines:?}"
        );
    }
}

/// Anchors `doc` with an occurrence of `len` bytes at `delta` into the first `anchor` in `source`.
fn occ_in(
    doc: DocSpec,
    source: &str,
    (anchor, delta, len): (&str, usize, usize),
    symbol: &str,
    roles: i32,
) -> DocSpec {
    let start = source.find(anchor).unwrap() + delta;
    let prefix = &source[..start];
    let line = prefix.bytes().filter(|b| *b == b'\n').count() as i32;
    let column = prefix.rsplit('\n').next().unwrap().len() as i32;
    doc.occurrence(&[line, column, column + len as i32], &[], symbol, roles)
}

const TYPESCRIPT_ROLES: &str = "import { a as b } from \"./m\";\nclass C {}\nlet x: C = y as C;\nfunction f(z) { return z instanceof C; }\n";
const TYPESCRIPT_TYPES: &str =
    "class B {}\ninterface I {}\nclass A extends B implements I {}\ninterface J extends I {}\n";

fn typescript_join() -> trellis::semantic_evidence::SemanticPublication {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/roles.ts", TYPESCRIPT_ROLES),
                ("src/types.ts", TYPESCRIPT_TYPES),
            ],
        )
    });
    let roles = TYPESCRIPT_ROLES;
    let mut roles_doc = DocSpec::new("src/roles.ts")
        .symbol("pkg a.", 12, &[])
        .symbol("pkg b.", 12, &[])
        .symbol("pkg C#", 7, &[]);
    for (spec, symbol, flags) in [
        (("{ a", 2, 1), "pkg a.", 2),
        (("as b", 3, 1), "pkg b.", 3),
        (("class C", 6, 1), "pkg C#", 1),
        (("x: C", 3, 1), "pkg C#", 0),
        (("as C", 3, 1), "pkg C#", 0),
        (("instanceof C", 11, 1), "pkg C#", 0),
    ] {
        roles_doc = occ_in(roles_doc, roles, spec, symbol, flags);
    }
    let types = TYPESCRIPT_TYPES;
    let mut types_doc = DocSpec::new("src/types.ts")
        .symbol("pkg B#", 7, &[])
        .symbol("pkg I#", 21, &[])
        .symbol("pkg A#", 7, &["pkg B#", "pkg I#"])
        .symbol("pkg J#", 21, &["pkg I#"]);
    for (spec, symbol, flags) in [
        (("class B", 6, 1), "pkg B#", 1),
        (("interface I", 10, 1), "pkg I#", 1),
        (("class A", 6, 1), "pkg A#", 1),
        (("extends B", 8, 1), "pkg B#", 0),
        (("implements I", 11, 1), "pkg I#", 0),
        (("interface J", 10, 1), "pkg J#", 1),
        (("extends I", 8, 1), "pkg I#", 0),
    ] {
        types_doc = occ_in(types_doc, types, spec, symbol, flags);
    }
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact_languages(&["typescript"], vec![roles_doc, types_doc]);
    let descriptor = world.write(&fixture);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    assert_same_publication(&staged, &memory, "typescript roles and types");
    staged
}

/// TypeScript type annotations, casts, `instanceof` and imports give their occurrences the same
/// roles JavaScript's do: a type site is also read, an import occurrence is an import, and a
/// declaring alias import is an alias.
#[test]
fn typescript_occurrence_roles_and_type_relationships_join() {
    use trellis::semantic_evidence::{RelationshipKind, Role};
    let staged = typescript_join();
    let source = TYPESCRIPT_ROLES;
    let roles_at = |anchor: &str, delta: usize| -> Vec<Role> {
        let start = source.find(anchor).unwrap() + delta;
        let mut roles: Vec<Role> = staged
            .references
            .iter()
            .find(|r| r.document.path == "src/roles.ts" && r.range.start == start)
            .unwrap_or_else(|| panic!("no reference at {anchor:?}"))
            .roles
            .clone();
        roles.sort();
        roles
    };
    // `x: C`, `y as C` and `z instanceof C` are type sites that are also read.
    for (anchor, delta) in [("x: C", 3), ("as C", 3), ("instanceof C", 11)] {
        assert_eq!(
            roles_at(anchor, delta),
            [Role::Read, Role::Type],
            "{anchor}"
        );
    }
    assert_eq!(roles_at("{ a", 2), [Role::Import]);
    assert_eq!(
        roles_at("as b", 3),
        [Role::Definition, Role::Import, Role::Alias]
    );
    let mut relationships: Vec<_> = staged
        .type_relationships
        .iter()
        .map(|row| (row.kind, row.source.clone(), row.target.clone()))
        .collect();
    relationships.sort_by_key(|(kind, _, _)| *kind as u8);
    let kinds: Vec<_> = relationships.iter().map(|(kind, _, _)| *kind).collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == RelationshipKind::Extends)
            .count(),
        2,
        "A extends B and J extends I: {relationships:?}"
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == RelationshipKind::Implements)
            .count(),
        1,
        "A implements I: {relationships:?}"
    );
}

/// Real scip-typescript 0.4.0 bytes for issue #466 (`index` with the fixture's `tsconfig.json`,
/// producer metadata dropped). `new Set(..)` names four merged lib declarations and `Error(..)`
/// two, so each call publishes one ambiguous row per occurrence, all sharing its `call_id`.
/// The call graph, sequence and line navigation read them as one ambiguous call carrying the
/// whole candidate union, without failing or scheduling recovery.
#[test]
fn real_typescript_ambiguous_calls_read_as_one_edge_with_the_union() {
    use trellis::graph_query::{BoundaryReason, GraphQuery, Visit};
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import/issue466-ambiguous-calls");
    let main = fs::read_to_string(fixture_dir.join("src/main.js")).unwrap();
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/main.js", &main),
                (
                    "package.json",
                    r#"{"name":"issue466-fixture","version":"1.0.0"}"#,
                ),
            ],
        )
    });
    let mut fixture = world.fixture().reference("scip-typescript");
    let ordinal = fixture.artifact("javascript", vec![DocSpec::new("src/main.js")]);
    fixture.override_artifact_raw(ordinal, fs::read(fixture_dir.join("index.scip")).unwrap());
    let descriptor = world.write(&fixture);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let published = world.store.semantic_at(pin).unwrap();
    let rows_of = |callee: &str| -> Vec<_> {
        published
            .call_bindings
            .iter()
            .filter(|b| {
                let range = &b.join.anchor.range;
                &main[range.start..range.end] == callee
            })
            .collect()
    };
    for (callee, count) in [("Set", 4), ("Error", 2)] {
        let rows = rows_of(callee);
        assert_eq!(rows.len(), count, "{callee} rows");
        // Plain-call shape, but ambiguous: never direct (#470).
        assert!(rows.iter().all(|b| b.resolution == Resolution::Ambiguous
            && b.call_id == rows[0].call_id
            && b.candidates.len() == count
            && b.dispatch == trellis::semantic_evidence::Dispatch::Unknown));
    }
    let producer = published.producers[0].id.clone();
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let caller = native
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("caller"))
        .unwrap()
        .syntax_id
        .clone();

    let answer = world
        .store
        .evidence_response()
        .unwrap()
        .graph_query(
            &GraphQuery {
                root_syntax_id: caller.clone(),
                semantic_producer_id: Some(producer.clone()),
                depth: 2,
                max_nodes: 150,
                max_calls: 500,
                include_external: true,
                include_tests: true,
                app_paths: None,
            },
            None,
            &mut || Ok(()),
        )
        .unwrap();
    let graph = answer.outcome.expect("contract success");
    let ambiguous: Vec<_> = graph
        .edges
        .iter()
        .filter(|e| e.boundary_reason == BoundaryReason::Ambiguous)
        .collect();
    assert_eq!(ambiguous.len(), 2);
    for edge in &ambiguous {
        assert_eq!(edge.visit, Visit::Boundary);
        let binding = edge.binding.as_ref().unwrap();
        let callee = &main[binding.join.anchor.range.start..binding.join.anchor.range.end];
        let rows = rows_of(callee);
        // The row of the lowest raw fact digest represents the call (#1102).
        let digest = |id: &str| {
            let proof = graph.provenance.iter().find(|p| p.id == id).unwrap();
            proof.derived_from.as_ref().unwrap().fact_digest.clone()
        };
        let lowest = rows.iter().map(|b| digest(&b.provenance_id)).min().unwrap();
        assert_eq!(digest(&binding.provenance_id), lowest, "{callee}");
        assert_eq!(binding.candidates, rows[0].candidates, "{callee}");
        for row in &rows {
            assert!(
                graph.provenance.iter().any(|p| p.id == row.provenance_id),
                "{callee} proof"
            );
        }
    }

    let view = world
        .store
        .sequence_at(&caller, pin, false)
        .unwrap()
        .unwrap();
    fn ambiguous_steps(steps: &[trellis::behavior::SequenceStep]) -> usize {
        steps
            .iter()
            .map(|step| {
                usize::from(step.call_evidence.as_ref().is_some_and(|e| {
                    e.boundary_reason == BoundaryReason::Ambiguous
                        && e.resolution == Some(Resolution::Ambiguous)
                })) + ambiguous_steps(&step.children)
                    + ambiguous_steps(&step.alternate)
            })
            .sum()
    }
    assert_eq!(ambiguous_steps(&view.steps), 2);
    assert_eq!(view.semantic_warnings, graph.warnings);
    for line in 1..=3 {
        world
            .store
            .navigation_at(
                &serde_json::from_value(json!({"expectedRevision":pin,"path":"src/main.js",
                    "line":line,"semanticProducerId":producer}))
                .unwrap(),
            )
            .unwrap();
    }
    assert!(!world.store.recovery_pending_for_tests());
}

#[test]
fn real_python_empty_module_markers_publish_and_rejoin_without_measured_anchors() {
    real_module_marker_batch("python");
}

/// Owner ruling 2026-11-03 (#652): an empty non-marker or reversed occurrence range, an empty
/// marker that does not name its document included, no longer rejects the artifact. The
/// document is admitted with no claims under `invalid_range`.
#[test]
fn invalid_empty_or_reversed_occurrences_exclude_their_document() {
    let world = world(|root| write_files(root, &[("src/a.js", "function greet() {}\n")]));
    for (range, symbol, roles, kind) in [
        (vec![0, 0, 0], "pkg greet().", 1, 17),
        (vec![0, 0, 0], "pkg greet().", 0, 17),
        (
            vec![0, 0, 0],
            "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/",
            0,
            0,
        ),
        (
            vec![0, 1, 0],
            "scip-typescript npm trellis-producer-fixture-js 1.0.0 src/`a.js`/",
            1,
            0,
        ),
    ] {
        let doc = DocSpec::new("src/a.js")
            .occurrence(&[0, 9, 14], &[], "pkg valid().", 1)
            .symbol("pkg valid().", 17, &[])
            .occurrence(&range, &[], symbol, roles)
            .symbol(symbol, kind, &[]);
        let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![doc])]);
        let case = format!("{range:?}, {symbol}, roles {roles}");
        let (pin, _, _) = world
            .publish(&descriptor)
            .unwrap_or_else(|error| panic!("{case}: {error:#}"));
        let published = world.store.semantic_at(pin).unwrap();
        let row = published
            .coverage
            .iter()
            .find(|row| row.document_path == "src/a.js")
            .unwrap();
        assert_eq!(row.diagnostic.as_deref(), Some("invalid_range"), "{case}");
        assert!(row.observed_roles.is_empty(), "{case}");
        assert!(world.stage_dirs().is_empty());
    }
}

/// Owner ruling 2026-10-29 (#439): `relative_path` on a signature `Document` (as scip-java writes
/// it) is presentation-only through batch admission, publication and stored reauthentication.
#[test]
fn signature_relative_path_is_presentation_only_in_batch_and_stored_rejoin() {
    let publish = |signature_path: Option<&[u8]>| {
        let world = definitions_world();
        let (a, b) = definitions_docs();
        let docs = vec![a, b];
        let mut fixture = world.fixture();
        let ordinal = fixture.artifact("javascript", docs.clone());
        let mut index =
            scip::types::Index::parse_from_bytes(&fixture.scip_bytes("javascript", &docs)).unwrap();
        let mut signature = scip::types::Signature::new();
        signature.text = "function run()".into();
        if let Some(path) = signature_path {
            // The pinned crate's `Signature` has no field 1; carry it as the raw wire field.
            signature
                .special_fields
                .mut_unknown_fields()
                .add_length_delimited(1, path.to_vec());
        }
        index.documents[0].symbols[0].signature_documentation = Some(signature).into();
        fixture.override_artifact_raw(ordinal, index.write_to_bytes().unwrap());
        let descriptor = world.write(&fixture);
        (world, descriptor)
    };
    let digests = |world: &World| {
        stored_proofs(world)
            .into_iter()
            .map(|(_, kind, digest, language, path)| (kind, digest, language, path))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let (without, descriptor) = publish(None);
    without.publish(&descriptor).unwrap();
    let (world, descriptor) = publish(Some(b"src/A.js"));
    world.publish(&descriptor).unwrap();
    let proofs = stored_proofs(&world);
    assert_eq!(proofs.len(), 5);
    assert_eq!(digests(&world), digests(&without));
    // Native recovery authenticates the stored original, field 1 included, again.
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(stored_proofs(&world), proofs);

    let (malformed, descriptor) = publish(Some(&[0x73, 0xff, 0xfe]));
    let error = expect_err(malformed.admit(&descriptor));
    assert_eq!(
        error.downcast_ref::<ScipCaptureError>(),
        Some(&ScipCaptureError::InvalidArtifact(
            "signature relative path".into()
        ))
    );
}

#[test]
fn nonempty_document_language_mismatch_still_fails_typed_in_batch_admission() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let docs = vec![a, b];
    let mut fixture = world.fixture();
    let ordinal = fixture.artifact("javascript", docs.clone());
    let mut index =
        scip::types::Index::parse_from_bytes(&fixture.scip_bytes("javascript", &docs)).unwrap();
    index.documents[0].language = "python".into();
    fixture.override_artifact_raw(ordinal, index.write_to_bytes().unwrap());
    let error = expect_err(world.admit(&world.write(&fixture)));
    assert_eq!(
        error.downcast_ref::<ScipCaptureError>(),
        Some(&ScipCaptureError::InvalidArtifact(
            "document source binding".into()
        ))
    );
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn original_artifact_bytes_are_retained_byte_identical() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, true);
    let parsed = Descriptor::parse(&fs::read(&descriptor.0).unwrap()).unwrap();
    world.publish(&descriptor).unwrap();
    let db = world.db();
    for artifact in &parsed.artifacts {
        let original = fs::read(world.root.join(&artifact.relative_path)).unwrap();
        let stored: Vec<u8> = db
            .query_row(
                "SELECT binary_bytes FROM semantic_raw_captures WHERE ordinal=?1",
                [artifact.ordinal],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, original, "artifact {}", artifact.ordinal);
    }
    let stored_batch: Vec<u8> = db
        .query_row(
            "SELECT descriptor_bytes FROM semantic_raw_batches",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored_batch, fs::read(&descriptor.0).unwrap());
}

#[test]
fn replayed_batch_refills_partially_collected_raw_rows() {
    let world = definitions_world();
    // A reference to no measured syntax is stored as a proof that no provenance row uses.
    let a = definitions_docs()
        .0
        .occurrence(&[0, 0, 1], &[], "pkg unused.", 0);
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a]);
    fixture.exclude("javascript", "src/B.js", "unsupported");
    let descriptor = world.write(&fixture);
    let (first, _, _) = world.publish(&descriptor).unwrap();
    let captures = world.count("SELECT capture_id FROM semantic_raw_captures");
    let before = (
        world.count("SELECT COUNT(*) FROM semantic_raw_proofs"),
        world.count("SELECT COUNT(*) FROM semantic_raw_documents"),
        world.count("SELECT COUNT(*) FROM semantic_raw_exclusions"),
    );
    assert!(before.0 > 0 && before.1 > 0 && before.2 == 1, "{before:?}");
    // Part of the batch was collected while it was unselected.
    world
        .store
        .with_index_sql_for_tests(|db| {
            db.execute("DELETE FROM semantic_raw_documents", [])?;
            db.execute("DELETE FROM semantic_raw_exclusions", [])?;
            let removed = db.execute(
                "DELETE FROM semantic_raw_proofs WHERE rowid IN (SELECT p.rowid FROM semantic_raw_proofs p WHERE NOT EXISTS(SELECT 1 FROM semantic_provenance v WHERE v.capture_id=p.capture_id AND v.derived_from_provenance_id=p.proof_id))",
                [],
            )?;
            assert!(removed > 0, "no unreferenced proof to collect");
            Ok(())
        })
        .unwrap();
    // The request is replayed after publication, against the new head.
    let (second, _, _) = world.publish(&descriptor).unwrap();
    assert_eq!(second.index_revision, first.index_revision + 1);
    let after = (
        world.count("SELECT COUNT(*) FROM semantic_raw_proofs"),
        world.count("SELECT COUNT(*) FROM semantic_raw_documents"),
        world.count("SELECT COUNT(*) FROM semantic_raw_exclusions"),
    );
    assert_eq!(before, after);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    assert_eq!(
        world.count("SELECT capture_id FROM semantic_raw_captures"),
        captures
    );
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_captures"), 1);
}

#[test]
fn artifact_captured_by_another_batch_fails_typed() {
    let world = definitions_world();
    let first = split_definitions(&world, false);
    let (pin, _, _) = world.publish(&first).unwrap();
    // A different descriptor over a revision that shares the first artifact.
    let (a, _) = definitions_docs();
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a]);
    fixture.exclude("javascript", "src/B.js", "notRequested");
    let second = world.write(&fixture);
    let error = world.publish(&second).err().expect("shared artifact");
    assert!(
        format!("{error:#}")
            .starts_with("invalid_request: artifact already captured by another batch"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), pin);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_captures"), 2);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_revision_raw_selections WHERE batch_id NOT IN (SELECT batch_id FROM semantic_raw_batches)"),
        0
    );
}

#[test]
fn generation_change_before_publish_is_a_revision_conflict() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    // The head moves between the join and the publication.
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish();
    let moved = world.store.index_baseline().unwrap();
    assert_ne!(moved, joined.destination_pin());
    let error = world
        .store
        .publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &world.cancel,
        )
        .unwrap_err();
    assert!(
        format!("{error:#}").starts_with("revision conflict"),
        "{error:#}"
    );
    // A pin from another generation never matches the join either.
    let foreign = IndexPin {
        index_generation: uuid::Uuid::new_v4(),
        ..joined.destination_pin()
    };
    let error = world
        .store
        .publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            foreign,
            &leader,
            &world.cancel,
        )
        .unwrap_err();
    assert!(
        format!("{error:#}").starts_with("revision conflict"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), moved);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 0);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_revision_raw_selections"),
        0
    );
    // The retry joins again on the same stage, which reopens its connection, and publishes.
    let mut budget = LookupBudget::new(&BatchLimits::PRODUCTION);
    let rejoined = join_staged(
        &mut admitted,
        &world.store,
        moved,
        &BatchLimits::PRODUCTION,
        &mut budget,
        &mut BatchCounters::default(),
        DestinationMutations::default(),
        &world.cancel,
    )
    .unwrap();
    let pin = world
        .store
        .publish_semantic_batch(
            &rejoined,
            admitted.stage_mut(),
            moved,
            &leader,
            &world.cancel,
        )
        .unwrap();
    assert_eq!(pin.index_revision, moved.index_revision + 1);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
}

#[test]
fn synthetic_producer_row_records_generator_source_identity_kind() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    world.publish(&descriptor).unwrap();
    let kinds: Vec<(String, String)> = world
        .db()
        .prepare("SELECT id,identity_kind FROM semantic_producers")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(kinds.len(), 1);
    assert_eq!(kinds[0].1, "generatorSource");
    let report = world
        .store
        .semantic_batch_report_at(world.store.index_baseline().unwrap(), &descriptor.1)
        .unwrap()
        .unwrap();
    assert_eq!(report["identityKind"], json!("generatorSource"));
}

impl World {
    /// Publishes the current workspace as a native recovery publication, which rejoins every
    /// selected batch over the new revision.
    pub(crate) fn republish_with_rejoin(&self) {
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(self.root.clone()),
            self.store.root_id(),
            &self.cancel,
            |_| {},
        )
        .unwrap();
        let leader = self.store.publication_for_tests().unwrap();
        self.store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &self.cancel)
            .unwrap();
        drop(leader);
        // Native N first, then the bounded semantic S the checkout worker would run.
        self.store
            .catch_up_semantic_for_tests(&self.cancel)
            .unwrap();
    }

    pub(crate) fn head_key(&self) -> String {
        let pin = self.store.index_baseline().unwrap();
        format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision)
    }

    /// `(document path, artifact hash)` of every stored basis at the head.
    pub(crate) fn basis_artifacts(&self) -> Vec<(String, String)> {
        self.db()
            .prepare("SELECT DISTINCT c.path,b.artifact_hash FROM semantic_basis b JOIN semantic_coverage c ON c.payload_id=b.payload_id WHERE c.revision_id=?1 ORDER BY c.path")
            .unwrap()
            .query_map([self.head_key()], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    pub(crate) fn rejoin_failures(&self) -> i64 {
        self.db()
            .query_row(
                "SELECT COUNT(*) FROM semantic_coverage WHERE revision_id=?1 AND diagnostic LIKE 'selected raw capture unavailable%'",
                [self.head_key()],
                |row| row.get(0),
            )
            .unwrap()
    }
}

fn mixed_language_world() -> World {
    world(|root| {
        write_files(
            root,
            &[
                ("J.java", JAVA_TYPES),
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
            ],
        )
    })
}

fn mixed_language_batch(world: &World) -> (PathBuf, String) {
    let (a, b) = definitions_docs();
    one_artifact_per_language(
        world,
        vec![("java", vec![java_doc()]), ("javascript", vec![a, b])],
    )
}

#[test]
fn native_identity_change_external_import_reason_survives_failure_and_clears_on_success() {
    use trellis::model::{SemanticReimport, SemanticState};
    use trellis::store::BatchPublishFault;

    let world = definitions_world();
    let initial = split_definitions(&world, false);
    let (first, _, _) = world.publish(&initial).unwrap();
    let prior = world.store.semantic_at(first).unwrap();
    assert!(
        world
            .store
            .status()
            .unwrap()
            .semantic_languages
            .iter()
            .all(|row| row.reimport.is_none())
    );
    write_files(&world.root, &[("src/C.js", "function other(){}\n")]);
    // Native-first (#620 A6): the retained external batch is catching up at native N, so no
    // re-import reason is recorded; its bounded S re-admits it and the head is fresh again.
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let native = world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    assert_eq!(native.index_revision, first.index_revision + 1);
    let pending = world.store.status().unwrap();
    assert!(
        pending
            .semantic_languages
            .iter()
            .all(|row| !matches!(row.reimport, Some(SemanticReimport::NeedsReimport { .. }))),
        "{:?}",
        pending.semantic_languages
    );
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let status = world.store.status().unwrap();
    assert_eq!(status.revision.index_generation, first.index_generation);
    assert_eq!(status.revision.index_revision, first.index_revision + 2);
    assert!(
        status
            .semantic_languages
            .iter()
            .all(|row| row.reimport.is_none())
    );
    assert_eq!(world.store.semantic_at(first).unwrap(), prior);

    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_semantic_batch_with_fault_for_tests(
            &joined,
            admitted.stage_mut(),
            status.revision,
            &leader,
            &world.cancel,
            BatchPublishFault::SqlFault,
        )
        .unwrap_err();
    assert_eq!(world.store.status().unwrap(), status);
    world
        .store
        .publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            status.revision,
            &leader,
            &world.cancel,
        )
        .unwrap();
    let refreshed = world.store.status().unwrap();
    assert!(
        refreshed
            .semantic_languages
            .iter()
            .all(|row| row.reimport.is_none())
    );
    assert_eq!(refreshed.stats.semantic_state, SemanticState::Fresh);
    assert_eq!(world.store.semantic_at(first).unwrap(), prior);
}

/// #1245: every live publication raises its write intent, which the Architecture read gives
/// way to, until its transaction ends: a semantic batch import, a native publication of an
/// edit, and that edit's S catch-up commit.
#[test]
fn every_live_publication_raises_its_write_intent_until_its_transaction_ends() {
    use std::sync::atomic::Ordering;
    use trellis::store::SemanticPublicationStage;

    let world = definitions_world();
    let store = &world.store;
    assert!(!store.publication_writing_for_tests());
    let (mut admitted, joined, _) = world
        .join_with(
            &split_definitions(&world, false),
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let leader = store.publication_for_tests().unwrap();
    let mut importing = false;
    store
        .publish_semantic_batch_observing_for_tests(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &world.cancel,
            |_| {
                importing = store.publication_writing_for_tests();
                Ok(())
            },
        )
        .unwrap();
    assert!(importing, "a semantic batch import raises it");
    assert!(!store.publication_writing_for_tests());

    let native = Arc::new(AtomicBool::new(false));
    let (observer, seen) = (store.clone(), native.clone());
    store.set_publication_before_commit_hook_for_tests(move || {
        seen.store(observer.publication_writing_for_tests(), Ordering::Release);
    });
    write_files(&world.root, &[("src/C.js", "function other(){}\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    assert!(
        native.load(Ordering::Acquire),
        "a native publication raises it"
    );
    assert!(!store.publication_writing_for_tests());
    assert!(store.semantic_catch_up_pending_for_tests().unwrap());

    let catching_up = Arc::new(AtomicBool::new(false));
    let (observer, seen) = (store.clone(), catching_up.clone());
    store.set_semantic_publication_observer_for_tests(move |stage, _| {
        if stage == SemanticPublicationStage::BeforeSemantic {
            seen.store(observer.publication_writing_for_tests(), Ordering::Release);
        }
    });
    store.catch_up_semantic_for_tests(&world.cancel).unwrap();
    assert!(
        catching_up.load(Ordering::Acquire),
        "the S catch-up commit raises it"
    );
    assert!(!store.publication_writing_for_tests());
    assert!(!store.semantic_catch_up_pending_for_tests().unwrap());
}

/// #1245: the Architecture read's semantic part checks its caller inside its per-row cursors,
/// every 256 admitted rows, so a read of one large document's evidence gives way to a
/// publication promptly. The revision has one document, whose evidence is hundreds of resolved
/// uses: its only other checks are one per document and one per tuple, so a check that refuses
/// every later call stops the read inside the cursors.
#[test]
fn the_architecture_semantic_read_checks_inside_its_row_cursors() {
    const USES: usize = 600;
    let source = std::iter::once("function run() {}\n".to_owned())
        .chain((0..USES).map(|_| "run();\n".to_owned()))
        .collect::<String>();
    let world = world(|root| write_files(root, &[("src/A.js", &source)]));
    let mut document = DocSpec::new("src/A.js")
        .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
        .symbol("pkg run.", 17, &[]);
    for line in 1..=USES as i32 {
        document = document.occurrence(&[line, 0, 3], &[], "pkg run.", 0);
    }
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![document])]);
    world.publish(&descriptor).unwrap();

    let mut checks = 0usize;
    world
        .store
        .architecture_semantic_with_check_for_tests(&mut || {
            checks += 1;
            Ok(())
        })
        .unwrap();
    assert!(checks >= 2 + USES / 256, "{checks} checks over {USES} uses");

    let mut checks = 0usize;
    let stopped = world
        .store
        .architecture_semantic_with_check_for_tests(&mut || {
            checks += 1;
            anyhow::ensure!(checks <= 2, "cancelled: a publication is writing");
            Ok(())
        })
        .unwrap_err();
    assert!(stopped.to_string().starts_with("cancelled"), "{stopped:#}");
    assert_eq!(checks, 3, "stopped at the first check inside the cursors");
}

/// #672: status's semantic projection is remembered per published head. Repeated status at
/// one head runs no projection; an N or an S publication is a new head and recomputes it; a
/// status read while the S commit is open answers the still-published head, from its cache.
#[test]
fn status_semantic_projection_is_cached_per_published_head() {
    use trellis::model::SemanticState;
    use trellis::store::SemanticPublicationStage;

    let world = definitions_world();
    let store = &world.store;
    let (first, _, _) = world.publish(&split_definitions(&world, false)).unwrap();
    // A fresh Store on the same index computes status with no cache.
    let uncached = || {
        trellis::testing::retry_admission(|| {
            Store::open_for_tests(world._state.path(), &world.root)
        })
        .status()
        .unwrap()
    };
    let projections = || store.status_semantic_projections_for_tests();
    let before = projections();
    let imported = store.status().unwrap();
    assert_eq!(imported.revision, first);
    assert_eq!(imported.stats.semantic_state, SemanticState::Fresh);
    assert_eq!(projections() - before, 1);
    for _ in 0..3 {
        assert_eq!(store.status().unwrap(), imported);
        let response = store.evidence_response().unwrap();
        assert_eq!(response.status().unwrap(), imported);
        response.finish(()).unwrap();
        assert_eq!(store.clone().status().unwrap(), imported);
    }
    assert_eq!(
        projections() - before,
        1,
        "the same head reuses its projection"
    );
    assert_eq!(uncached(), imported);

    // An N publication is a new head: its first status recomputes the projection.
    write_files(&world.root, &[("src/C.js", "function other(){}\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = store.publication_for_tests().unwrap();
    let native = store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let pending = store.status().unwrap();
    assert_eq!(pending.revision, native);
    assert!(store.semantic_catch_up_pending_for_tests().unwrap());
    assert_eq!(projections() - before, 2);
    assert_eq!(store.status().unwrap(), pending);
    assert_eq!(projections() - before, 2);
    assert_eq!(uncached(), pending);

    // A status while the S commit's transaction is open, on another thread.
    let (during_tx, during_rx) = std::sync::mpsc::channel();
    let reader = store.clone();
    store.set_semantic_publication_observer_for_tests(move |stage, _| {
        if stage != SemanticPublicationStage::BeforeSemantic {
            return;
        }
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reader = reader.clone();
        std::thread::spawn(move || done_tx.send(reader.status().unwrap()).unwrap());
        let status = done_rx
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .expect("a status read during the S commit must not wait for it");
        during_tx.send(status).unwrap();
    });
    let caught = store.catch_up_semantic_for_tests(&world.cancel).unwrap();
    let during = during_rx.try_recv().expect("the S commit ran the observer");
    assert_eq!(during, pending, "the open S commit is not visible");
    assert_eq!(
        projections() - before,
        2,
        "and the published head's projection is reused"
    );

    // The S commit is a new head: recomputed once, then cached.
    assert_ne!(caught, native);
    let caught_up = store.status().unwrap();
    assert_eq!(caught_up.revision, caught);
    assert!(!store.semantic_catch_up_pending_for_tests().unwrap());
    assert_eq!(projections() - before, 3);
    assert_eq!(store.status().unwrap(), caught_up);
    assert_eq!(projections() - before, 3);
    assert_eq!(uncached(), caught_up);
}

#[test]
fn native_rejoin_after_batch_import_rejoins_every_artifact() {
    let world = mixed_language_world();
    let descriptor = mixed_language_batch(&world);
    let parsed = Descriptor::parse(&fs::read(&descriptor.0).unwrap()).unwrap();
    world.publish(&descriptor).unwrap();
    let imported = world.basis_artifacts();
    let hash_of = |language: &str| {
        parsed
            .artifacts
            .iter()
            .find(|artifact| artifact.languages.iter().any(|l| l == language))
            .unwrap()
            .sha256
            .clone()
    };
    assert_eq!(
        imported,
        vec![
            ("J.java".to_owned(), hash_of("java")),
            ("src/A.js".to_owned(), hash_of("javascript")),
            ("src/B.js".to_owned(), hash_of("javascript")),
        ]
    );
    // A native edit rejoins the stored batch over the new head: both originals are
    // authenticated against their own binary.
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(world.basis_artifacts(), imported);
    let rejoined = world
        .store
        .selected_raw_inputs_at(world.store.index_baseline().unwrap())
        .unwrap();
    assert_eq!(rejoined.len(), 1);
    assert_eq!(rejoined[0].captures.len(), 2);
}

#[test]
fn multi_artifact_reference_batch_records_multi_artifact_fallback() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a]);
    fixture.artifact("javascript", vec![b]);
    let descriptor = world.write(&fixture);
    world.publish(&descriptor).unwrap();
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
    let reasons: Vec<&str> = work["fallbackReasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reason| reason.as_str().unwrap())
        .collect();
    assert!(reasons.contains(&"multi_artifact_batch"), "{work}");
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(world.basis_artifacts().len(), 2);
}

/// Publishes one batch, then a native-only revision that drops its selection, then a second
/// batch. The first batch is selected only by the older pin, which nothing captures. Returns
/// that pin and the head, with the retention clock past the older pin's release horizon.
fn replaced_batch_world() -> (World, IndexPin, IndexPin) {
    let world = definitions_world();
    world.store.set_retention_clock_for_tests(1_000, 0);
    let first = split_definitions(&world, false);
    let (older, _, _) = world.publish(&first).unwrap();
    world.store.set_retention_clock_for_tests(1_001, 1);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish();
    world.store.set_retention_clock_for_tests(1_002, 2);
    let (a, b) = definitions_docs();
    let a = a.occurrence(&[0, 0, 1], &[], "pkg extra.", 0);
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let second = world.write(&fixture);
    let (head, _, _) = world.publish(&second).unwrap();
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 2);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_captures"), 3);
    world.store.set_retention_clock_for_tests(1_902, 902);
    (world, older, head)
}

/// One LOCAL publication of `text` at `path`; returns its work counts.
pub(crate) fn local_edit(world: &World, path: &str, text: &str, counts: &Path) -> Value {
    let _ = fs::remove_file(counts);
    write_files(&world.root, &[(path, text)]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    // Native N publishes first; the counts belong to the bounded semantic S that follows.
    let semantic = world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let work: Value = serde_json::from_slice(&fs::read(counts).unwrap()).unwrap();
    assert_eq!(work["indexPin"], json!(semantic), "{work}");
    work
}

/// An R1 reference batch first imported after C changed, optionally with its target absent.
fn delayed_import_world(without_target: bool) -> (World, (PathBuf, String), IndexPin) {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
                ("src/C.js", "function other(){ return 1; }\n"),
            ],
        )
    });
    let captured = world.store.index_baseline().unwrap();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let descriptor = world.write(&fixture);
    write_files(
        &world.root,
        &[("src/C.js", "function other(){ return 2; }\n")],
    );
    if without_target {
        fs::remove_file(world.root.join("src/B.js")).unwrap();
    }
    world.republish();
    let (pin, admitted, joined) = world.publish(&descriptor).unwrap();
    assert_eq!(joined.captured_pin(), captured);
    let (captured_native, _) = world.store.retained_native_snapshot_at(captured).unwrap();
    let (imported_native, _) = world.store.retained_native_snapshot_at(pin).unwrap();
    assert_ne!(captured_native.revision.id, imported_native.revision.id);
    assert_eq!(
        joined.destination_revision_id(),
        imported_native.revision.id
    );
    drop((admitted, joined));
    assert_delayed_import_matches_full(&world, &descriptor);
    (world, descriptor, captured)
}

fn assert_delayed_import_matches_full(
    world: &World,
    descriptor: &(PathBuf, String),
) -> trellis::semantic_evidence::SemanticSnapshot {
    let head = world.store.index_baseline().unwrap();
    let published = world.store.semantic_at(head).unwrap();
    let full = world.memory_publication(descriptor, DestinationMutations::default());
    assert_eq!(canonical(&published.producers), canonical(&full.producers));
    assert_published_matches_staged(&published, &full);
    published
}

fn assert_delayed_import_witnessed(work: &Value) {
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
    assert!(
        !work["fallbackReasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "original_import_missing"),
        "{work}"
    );
}

/// C never returns to its captured bytes: importing below head must not force FULL forever.
/// The first edit may build a capture-side witness; successive edits must reuse it.
#[test]
fn below_head_import_witnesses_successive_local_edits() {
    let (world, descriptor, _) = delayed_import_world(false);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    for value in 3..=5 {
        let work = local_edit(
            &world,
            "src/C.js",
            &format!("function other(){{ return {value}; }}\n"),
            &counts,
        );
        assert_delayed_import_matches_full(&world, &descriptor);
        if value > 3 {
            assert_delayed_import_witnessed(&work);
            // #669 H1: A and B depend on nothing that changed, so S copies their published
            // rows; the FULL oracle above still holds for the copied publication.
            let copied: Vec<_> = work["copiedDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .map(|doc| doc["path"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(copied, ["src/A.js", "src/B.js"], "{work}");
        }
    }
}

/// The first destination lost A's dependent rows because B was absent. Restoring B must use
/// the complete capture-side associations, not that lossy destination's admitted tuple.
#[test]
fn below_head_import_recovers_dependent_rows_when_target_returns() {
    let (world, descriptor, captured) = delayed_import_world(true);
    let imported = assert_delayed_import_matches_full(&world, &descriptor);
    assert!(
        !imported
            .references
            .iter()
            .any(|row| row.spelling == "target")
    );
    assert!(
        !imported
            .call_bindings
            .iter()
            .any(|row| { row.join.anchor.document.path == "src/A.js" && row.call_id.is_some() })
    );
    let version = |pin: IndexPin| -> String {
        world
            .db()
            .query_row(
                "SELECT v.id FROM revision_documents d JOIN document_versions v ON v.vid=d.vid
                 WHERE d.revision_id=?1 AND d.language='javascript' AND d.path='src/B.js'",
                [format!(
                    "pin:v1:{}:{}",
                    pin.index_generation, pin.index_revision
                )],
                |row| row.get(0),
            )
            .unwrap()
    };
    let captured_version = version(captured);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    // Prime any lazy witness while B is still absent; this destination is lossy as well.
    local_edit(
        &world,
        "src/C.js",
        "function other(){ return 3; }\n",
        &counts,
    );
    assert_delayed_import_matches_full(&world, &descriptor);
    let work = local_edit(&world, "src/B.js", DEFINITIONS_B, &counts);
    assert_delayed_import_witnessed(&work);
    assert_eq!(
        version(world.store.index_baseline().unwrap()),
        captured_version
    );
    let restored = assert_delayed_import_matches_full(&world, &descriptor);
    let target_in_b = |target: &Option<trellis::semantic_evidence::Target>| {
        matches!(target, Some(trellis::semantic_evidence::Target::Internal { document, .. })
            if document.path == "src/B.js")
    };
    assert!(restored.references.iter().any(|row| {
        row.document.path == "src/A.js"
            && row.spelling == "target"
            && row.resolution == Resolution::Resolved
            && target_in_b(&row.declared_target)
    }));
    assert!(restored.call_bindings.iter().any(|row| {
        row.join.anchor.document.path == "src/A.js"
            && row.call_id.is_some()
            && row.resolution == Resolution::Resolved
            && target_in_b(&row.declared_target)
    }));
    let work = local_edit(
        &world,
        "src/C.js",
        "function other(){ return 4; }\n",
        &counts,
    );
    assert_delayed_import_witnessed(&work);
    assert_delayed_import_matches_full(&world, &descriptor);
}

/// #669 H1, #680: S copies an unchanged document by naming its basis payload, without reading
/// the payload's rows, so a corrupt row publishes. Every read of it then fails typed and
/// schedules a re-index.
#[test]
fn corrupt_copied_symbol_publishes_then_fails_typed_on_read() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    world.publish(&descriptor).unwrap();
    let import = world.head_key();
    let db = rusqlite::Connection::open(&world.index_db).unwrap();
    db.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    let corrupted = db
        .execute(
            "UPDATE semantic_symbols SET key_scope='bogus' WHERE payload_id IN \
             (SELECT payload_id FROM semantic_coverage WHERE revision_id=?1 AND path='src/A.js')",
            [&import],
        )
        .unwrap();
    drop(db);
    assert!(corrupted > 0);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let native = world.store.index_baseline().unwrap();
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let head = world.store.index_baseline().unwrap();
    assert_ne!(head, native, "the catch-up publication advanced the head");
    let error = world.store.semantic_at(head).unwrap_err();
    assert!(
        format!("{error:#}").contains("invalid semantic enum"),
        "{error:#}"
    );
    assert!(world.store.recovery_pending_for_tests());
}

/// A copied document names the basis payload without reading its raw proofs, so a corrupt
/// capture binding publishes; every revision that names the payload then fails typed on read.
#[test]
fn corrupt_copied_basis_publishes_then_fails_typed_on_read() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    world.publish(&descriptor).unwrap();
    let import = world.head_key();
    let import_pin = world.store.index_baseline().unwrap();
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let native = world.store.index_baseline().unwrap();
    let db = rusqlite::Connection::open(&world.index_db).unwrap();
    let corrupted = db
        .execute(
            "UPDATE semantic_basis SET artifact_hash=?2 WHERE payload_id IN \
             (SELECT payload_id FROM semantic_coverage WHERE revision_id=?1 AND path='src/A.js')",
            rusqlite::params![import, "0".repeat(64)],
        )
        .unwrap();
    drop(db);
    assert!(corrupted > 0);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_raw_captures WHERE artifact_hash='0000000000000000000000000000000000000000000000000000000000000000'"),
        0
    );
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let head = world.store.index_baseline().unwrap();
    assert_ne!(head, native, "the catch-up publication advanced the head");
    let error = world.store.semantic_at(head).unwrap_err();
    assert!(
        format!("{error:#}").contains("incompatible_index: corrupt raw proof binding"),
        "{error:#}"
    );
    // The first failure latches the index as invalid, so the import revision, which names the
    // same payload, now reports the typed reconciliation failure.
    let error = world.store.semantic_at(import_pin).unwrap_err();
    assert!(
        format!("{error:#}").contains("incompatible_index:"),
        "{error:#}"
    );
    assert!(world.store.recovery_pending_for_tests());
}

/// Runs the due revision maintenance until nothing is left to do.
fn run_maintenance(world: &World) {
    let leader = world.store.publication_for_tests().unwrap();
    world.store.maintain_revisions(&leader).unwrap();
}

/// #567: the admitted tuples the fast path reuses live on the revision that took the import, so
/// that revision outlasts the grace while its batch stays selected, and no longer.
#[test]
fn the_import_revision_outlasts_the_grace_while_its_batch_is_selected() {
    let world = definitions_world();
    world.store.set_retention_clock_for_tests(1_000, 0);
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    world.publish(&descriptor).unwrap();
    let import = world.head_key();
    let tuples = |world: &World| {
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_coverage WHERE revision_id='{import}'"
        ))
    };
    let admitted = tuples(&world);
    assert!(admitted > 0);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.store.set_retention_clock_for_tests(1_001, 1);
    local_edit(&world, "src/C.js", "function other(){ }\n", &counts);
    world.store.set_retention_clock_for_tests(1_902, 902);
    local_edit(
        &world,
        "src/C.js",
        "function other(){ return 2; }\n",
        &counts,
    );
    world.store.set_retention_clock_for_tests(2_803, 1_803);
    run_maintenance(&world);
    assert_eq!(tuples(&world), admitted);
    let work = local_edit(
        &world,
        "src/C.js",
        "function other(){ return 3; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
    // A new batch replaces the selection: the old tuples are ordinary retained rows again.
    let (a, b) = definitions_docs();
    let a = a.occurrence(&[0, 0, 1], &[], "pkg extra.", 0);
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let replacement = world.write(&fixture);
    world.publish(&replacement).unwrap();
    world.store.set_retention_clock_for_tests(3_704, 2_704);
    run_maintenance(&world);
    assert_eq!(tuples(&world), 0);
}

/// A new batch over the same documents, then one local edit of `src/C.js`.
fn edit_and_import(world: &World, ordinal: usize, counts: &Path) -> IndexPin {
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let descriptor = world.write(&fixture);
    let imported = world.publish(&descriptor).unwrap().0;
    local_edit(
        world,
        "src/C.js",
        &format!("function other(){{ return {ordinal}; }}\n"),
        counts,
    );
    imported
}

fn revision_state(world: &World, pin: IndexPin) -> String {
    world
        .db()
        .query_row(
            "SELECT state FROM native_revision_supersessions WHERE revision_id=?1",
            [format!(
                "pin:v1:{}:{}",
                pin.index_generation, pin.index_revision
            )],
            |row| row.get(0),
        )
        .unwrap()
}

fn unreleased_revisions(world: &World) -> i64 {
    world.count(
        "SELECT COUNT(*) FROM native_revisions r
         LEFT JOIN native_revision_supersessions s ON s.revision_id=r.id
         WHERE COALESCE(s.state,'head')<>'released'",
    )
}

/// Owner ruling 2026-11-01: holds are rooted at the head, so what survives the grace does not
/// grow with the number of imports, and the next edit still stands on its admitted tuples.
#[test]
fn sequential_imports_leave_no_chain_of_held_revisions() {
    let world = definitions_world();
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.store.set_retention_clock_for_tests(1_000, 0);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish();
    let mut clock = 1_000;
    let mut bounds = Vec::new();
    for imports in 1..=5 {
        clock += 10;
        world
            .store
            .set_retention_clock_for_tests(clock, (clock - 1_000) as u64);
        edit_and_import(&world, imports, &counts);
        clock += 1_000;
        world
            .store
            .set_retention_clock_for_tests(clock, (clock - 1_000) as u64);
        run_maintenance(&world);
        bounds.push((
            unreleased_revisions(&world),
            world.count("SELECT COUNT(*) FROM semantic_raw_batches"),
        ));
    }
    // The head, its batch's capture and import; the capture still selects the batch before.
    assert_eq!(bounds[4], bounds[2], "{bounds:?}");
    assert_eq!(bounds[4], bounds[3], "{bounds:?}");
    assert!(bounds[4].0 <= 3 && bounds[4].1 <= 2, "{bounds:?}");
    world.full_oracle(true);
    let work = local_edit(
        &world,
        "src/C.js",
        "function other(){ return 9; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
}

/// A revision in its grace outlives the capture its selection names: it reads its own stored
/// basis and proofs, never the captured manifest. Past its grace its pin stops resolving.
#[test]
fn a_revision_in_its_grace_reads_after_its_capture_is_released() {
    let world = definitions_world();
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.store.set_retention_clock_for_tests(1_000, 0);
    let capture = world.store.index_baseline().unwrap();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    world.publish(&descriptor).unwrap();
    world.store.set_retention_clock_for_tests(1_001, 1);
    local_edit(&world, "src/C.js", "function other(){ }\n", &counts);
    let in_grace = world.store.index_baseline().unwrap();
    world.store.set_retention_clock_for_tests(1_900, 900);
    local_edit(
        &world,
        "src/C.js",
        "function other(){ return 2; }\n",
        &counts,
    );
    world.store.set_retention_clock_for_tests(1_901, 901);
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let replacement = world.write(&fixture);
    world.publish(&replacement).unwrap();

    let semantic = world.store.semantic_at(in_grace).unwrap();
    let raw = world.store.selected_raw_inputs_at(in_grace).unwrap();
    let source = world.store.source_at("src/C.js", Some(in_grace)).unwrap();
    assert_eq!(raw.len(), 1);
    assert_ne!(raw[0].captured_pin, world.store.index_baseline().unwrap());
    world.store.set_retention_clock_for_tests(1_950, 950);
    run_maintenance(&world);
    assert_eq!(revision_state(&world, capture), "released");

    assert_eq!(world.store.semantic_at(in_grace).unwrap(), semantic);
    assert_eq!(
        world.store.source_at("src/C.js", Some(in_grace)).unwrap(),
        source
    );
    let proof = semantic
        .provenance
        .iter()
        .find_map(|row| row.derived_from.as_ref())
        .unwrap();
    assert!(
        world
            .store
            .semantic_raw_proof_at(
                &raw[0].producer_id,
                &raw[0].captures[0].artifact_hash,
                &raw[0].source_set_id,
                &raw[0].captured_revision,
                &proof.provenance_id,
            )
            .unwrap()
            .is_some(),
        "the batch a retained revision selects keeps its proofs"
    );

    world.store.set_retention_clock_for_tests(2_802, 1_802);
    run_maintenance(&world);
    assert_eq!(revision_state(&world, in_grace), "released");
    let error = world.store.semantic_at(in_grace).unwrap_err();
    assert!(format!("{error:#}").starts_with("pin_expired"), "{error:#}");
}

/// Two producers imported at different revisions keep each one's capture and import.
#[test]
fn each_head_selected_batch_keeps_its_capture_and_import_past_the_grace() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
                ("src/C.py", "def helper(): return 1\n"),
            ],
        )
    });
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    world.store.set_retention_clock_for_tests(1_000, 0);
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let javascript = world.write(&fixture);
    world.publish(&javascript).unwrap();
    world.store.set_retention_clock_for_tests(1_001, 1);
    local_edit(&world, "src/D.js", "function later(){ }\n", &counts);
    world.store.set_retention_clock_for_tests(1_002, 2);
    let mut fixture = world.fixture().reference("pyrefly");
    fixture.artifact("python", vec![DocSpec::new("src/C.py")]);
    let python = world.write(&fixture);
    world.publish(&python).unwrap();
    world.store.set_retention_clock_for_tests(2_003, 1_003);
    local_edit(
        &world,
        "src/D.js",
        "function later(){ return 1; }\n",
        &counts,
    );
    world.store.set_retention_clock_for_tests(3_904, 2_904);
    run_maintenance(&world);
    assert_eq!(
        world.count(
            "SELECT COUNT(DISTINCT s.producer_id) FROM semantic_revision_raw_selections s
             JOIN index_metadata m ON m.singleton=1
             WHERE s.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision"
        ),
        2
    );
    let work = local_edit(
        &world,
        "src/D.js",
        "function later(){ return 2; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 2, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
}

/// A release the daemon stops midway resumes after a publication, and takes only what the head
/// no longer holds.
#[test]
fn an_interrupted_release_resumes_without_touching_what_the_head_holds() {
    let world = definitions_world();
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.store.set_retention_clock_for_tests(1_000, 0);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish();
    edit_and_import(&world, 1, &counts);
    world.store.set_retention_clock_for_tests(1_010, 10);
    edit_and_import(&world, 2, &counts);
    world.store.set_retention_clock_for_tests(2_020, 1_020);
    {
        let leader = world.store.publication_for_tests().unwrap();
        let permit = world.store.maintenance_try_enter().unwrap();
        let probe = world.store.open_maintenance_queue_probe().unwrap();
        world
            .store
            .maintenance_step(&leader, &permit, &probe, || true)
            .unwrap();
    }
    assert!(world.count("SELECT COUNT(*) FROM native_revision_release_debt") <= 1);
    let work = local_edit(
        &world,
        "src/C.js",
        "function other(){ return 3; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    world.store.set_retention_clock_for_tests(3_030, 2_030);
    run_maintenance(&world);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM native_revision_release_debt"),
        0
    );
    let work = local_edit(
        &world,
        "src/C.js",
        "function other(){ return 4; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
}

/// A batch reselected while the revision that took its import is pending release: that
/// revision is held again and returns to retained, so the next edit still stands on its
/// admitted tuples (#573 review).
#[test]
fn a_reselected_batch_brings_its_pending_import_revision_back() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
                ("src/Q.py", "def q(): return 1\n"),
            ],
        )
    });
    world.store.set_retention_clock_for_tests(1_000, 0);
    let mut q = world.fixture().reference("pyrefly");
    q.artifact("python", vec![DocSpec::new("src/Q.py")]);
    world.publish(&world.write(&q)).unwrap();
    let captured = world.store.index_baseline().unwrap();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let first = world.write(&fixture);
    let import = world.publish(&first).unwrap().0;
    world.store.set_retention_clock_for_tests(1_001, 1);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    local_edit(&world, "src/C.js", "function unrelated(){}\n", &counts);
    let (a, b) = definitions_docs();
    let a = a.occurrence(&[0, 0, 1], &[], "pkg extra.", 0);
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    world.publish(&world.write(&fixture)).unwrap();
    world.store.set_retention_clock_for_tests(2_002, 1_002);
    // Stop between maintenance units, as soon as the import revision is pending.
    for _ in 0..100 {
        if revision_state(&world, import) == "pending" {
            break;
        }
        let leader = world.store.publication_for_tests().unwrap();
        if !world
            .store
            .maintain_one_revision_step_for_tests(&leader)
            .unwrap()
        {
            break;
        }
    }
    assert_eq!(revision_state(&world, import), "pending");
    assert_eq!(revision_state(&world, captured), "retained");
    world.publish(&first).unwrap();
    let head = world.store.index_baseline().unwrap();
    let semantic = world.store.semantic_at(head).unwrap();
    run_maintenance(&world);
    assert_eq!(revision_state(&world, import), "retained");
    assert_eq!(world.store.semantic_at(head).unwrap(), semantic);
    world.full_oracle(true);
    let work = local_edit(
        &world,
        "src/C.js",
        "function unrelated(){ return 2; }\n",
        &counts,
    );
    // Both producers, Q and the reselected one.
    assert_eq!(work["witnessedRejoins"], 2, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
}

/// Release past its first unit cannot be undone: a revision that no longer selects anything is
/// no witness, and a reselection of its batch leaves it to finish releasing.
#[test]
fn a_partly_released_import_revision_is_not_brought_back() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
                ("src/Q.py", "def q(): return 1\n"),
            ],
        )
    });
    world.store.set_retention_clock_for_tests(1_000, 0);
    let mut q = world.fixture().reference("pyrefly");
    q.artifact("python", vec![DocSpec::new("src/Q.py")]);
    world.publish(&world.write(&q)).unwrap();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let first = world.write(&fixture);
    let import = world.publish(&first).unwrap().0;
    world.store.set_retention_clock_for_tests(1_001, 1);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    local_edit(&world, "src/C.js", "function unrelated(){}\n", &counts);
    let (a, b) = definitions_docs();
    let a = a.occurrence(&[0, 0, 1], &[], "pkg extra.", 0);
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    world.publish(&world.write(&fixture)).unwrap();
    world.store.set_retention_clock_for_tests(2_002, 1_002);
    // One chunk per unit, so the reselection lands on a partly released revision.
    world
        .store
        .set_maintenance_unit_budget_for_tests(std::time::Duration::ZERO);
    let leader = world.store.publication_for_tests().unwrap();
    for _ in 0..100 {
        if revision_state(&world, import) == "pending" {
            break;
        }
        assert!(
            world
                .store
                .maintain_one_revision_step_for_tests(&leader)
                .unwrap()
        );
    }
    // One more unit releases its selections and nothing else.
    assert!(
        world
            .store
            .maintain_one_revision_step_for_tests(&leader)
            .unwrap()
    );
    assert_eq!(revision_state(&world, import), "pending");
    drop(leader);
    world.publish(&first).unwrap();
    run_maintenance(&world);
    assert_eq!(revision_state(&world, import), "released");
    let work = local_edit(
        &world,
        "src/C.js",
        "function unrelated(){ return 2; }\n",
        &counts,
    );
    // Bounded S decides per producer: the other producer's import is intact and witnessed;
    // the released scip-typescript import is never brought back as witness authority.
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert!(
        !work["reusedDocuments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|doc| doc["language"] == "javascript"),
        "{work}"
    );
    assert_eq!(
        work["fallbackReasons"],
        json!(["original_import_missing"]),
        "{work}"
    );
}

/// A definition's claim can lose its reference row to another claim at its span while it keeps
/// its declaration binding: the row's proof is still fused. Whether that claim or the other one
/// owns the row follows the proof IDs, so several spellings cover both orders.
fn fused_definition(world: &World, spelling: usize) -> (DocSpec, DocSpec) {
    fused_definition_with(world, spelling, |doc, target| {
        doc.occurrence(&[0, 9, 12], &[], target, 0)
    })
}

/// `fused_definition`, with the claim that shares the definition's span built by `shape`.
fn fused_definition_with(
    world: &World,
    spelling: usize,
    shape: fn(DocSpec, &str) -> DocSpec,
) -> (DocSpec, DocSpec) {
    let target = format!("pkg target{spelling}.");
    let a = DocSpec::new("src/A.js").occurrence(&[0, 9, 12], &[], "pkg run.", 1);
    let a = shape(a, &target)
        .occurrence(&[0, 16, 22], &[0, 16, 24], &target, 0)
        .symbol("pkg run.", 17, &[]);
    let b = DocSpec::new("src/B.js")
        .occurrence(&[0, 9, 15], &[], &target, 1)
        .symbol(&target, 17, &[]);
    let _ = world;
    (a, b)
}

#[test]
fn a_fused_definition_stays_on_the_fast_path_and_matches_full() {
    for spelling in 0..6 {
        let world = definitions_world();
        let (a, b) = fused_definition(&world, spelling);
        let mut fixture = world.fixture().reference("scip-typescript");
        fixture.artifact("javascript", vec![a, b]);
        let descriptor = world.write(&fixture);
        world.publish(&descriptor).unwrap();
        let counts = world._state.path().join("work-counts.json");
        world.work_counts(&counts);
        world.full_oracle(true);
        let work = local_edit(&world, "src/C.js", "function other(){ }\n", &counts);
        assert_eq!(work["witnessedRejoins"], 1, "{spelling}: {work}");
        assert_eq!(work["fullFallbacks"], 0, "{spelling}: {work}");
    }
}

/// The row fused from the definition and the call-free claim loses a target only the second one
/// named. The row cannot say what survives, so FULL decides, and the oracle confirms the result.
#[test]
fn a_target_lost_under_a_fused_definition_takes_full() {
    a_lost_target_takes_full(|doc, target| doc.occurrence(&[0, 9, 12], &[], target, 0));
}

/// One span has several valid wire shapes, each kept verbatim in its raw proof: two claims of
/// one span must be recognized as such whichever shapes they arrived in.
#[test]
fn a_target_lost_under_a_fused_row_takes_full_across_equivalent_range_shapes() {
    a_lost_target_takes_full(|doc, target| doc.occurrence(&[0, 9, 0, 12], &[], target, 0));
    a_lost_target_takes_full(|doc, target| doc.typed_occurrence(&[0, 9, 12], target, 0));
    a_lost_target_takes_full(|doc, target| doc.typed_occurrence(&[0, 9, 0, 12], target, 0));
}

/// The FULL oracle checks each published result; the spellings cover both proof owners.
fn a_lost_target_takes_full(shape: fn(DocSpec, &str) -> DocSpec) {
    for spelling in 0..6 {
        let world = definitions_world();
        let (a, b) = fused_definition_with(&world, spelling, shape);
        let mut fixture = world.fixture().reference("scip-typescript");
        fixture.artifact("javascript", vec![a, b]);
        let descriptor = world.write(&fixture);
        world.publish(&descriptor).unwrap();
        let counts = world._state.path().join("work-counts.json");
        world.work_counts(&counts);
        world.full_oracle(true);
        fs::remove_file(world.root.join("src/B.js")).unwrap();
        let options = IndexOptions::new(world.root.clone());
        let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
        let leader = world.store.publication_for_tests().unwrap();
        world
            .store
            .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
            .unwrap();
        drop(leader);
        world
            .store
            .catch_up_semantic_for_tests(&world.cancel)
            .unwrap();
        let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
        assert_eq!(
            work["fallbackReasons"],
            json!(["fused_reference_target_lost"]),
            "{spelling}: {work}"
        );
    }
}

/// Releases `pin`, whose garbage collection proceeds in bounded steps.
fn release(world: &World, pin: IndexPin, leader: &trellis::store::topology::WriterGuard) {
    for _ in 0..64 {
        match world.store.release_revision(pin, leader) {
            Ok(()) => return,
            Err(error) if format!("{error:#}").starts_with("storage_busy") => {}
            Err(error) => panic!("{error:#}"),
        }
    }
    panic!("release did not finish");
}

/// Native-first: the replacement batch was captured at the semantic S that still selects the
/// first batch, and the head holds that capture. A third batch at the head ends the hold; past
/// the grace every revision that selected the first batch is released.
fn replace_capture_hold(world: &World) -> IndexPin {
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let third = world.write(&fixture);
    let (head, _, _) = world.publish(&third).unwrap();
    world.store.set_retention_clock_for_tests(2_802, 1_802);
    let leader = world.store.publication_for_tests().unwrap();
    world.store.maintain_revisions(&leader).unwrap();
    head
}

#[test]
fn unreferenced_batches_are_collected_with_their_captures() {
    let (world, older, _) = replaced_batch_world();
    let first_batch = world.count("SELECT MIN(batch_id) FROM semantic_raw_batches");
    let leader = world.store.publication_for_tests().unwrap();
    release(&world, older, &leader);
    drop(leader);
    // The held capture of the replacement still selects the first batch.
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_raw_batches WHERE batch_id={first_batch}"
        )),
        1
    );
    let head = replace_capture_hold(&world);
    let of_first = |table: &str| -> i64 {
        world.count(&format!(
            "SELECT COUNT(*) FROM {table} WHERE batch_id={first_batch}"
        ))
    };
    assert_eq!(of_first("semantic_raw_batches"), 0);
    assert_eq!(of_first("semantic_raw_captures"), 0);
    assert_eq!(of_first("semantic_raw_exclusions"), 0);
    assert_eq!(
        world.count(&format!("SELECT COUNT(*) FROM semantic_raw_proofs p JOIN semantic_raw_captures c ON c.capture_id=p.capture_id WHERE c.batch_id={first_batch}")),
        0
    );
    // The batch the head selects is untouched and still reads; so is the second batch, which
    // the head's held capture still selects.
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 2);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_captures"), 2);
    assert!(world.count("SELECT COUNT(*) FROM semantic_raw_proofs") > 0);
    assert!(world.count("SELECT COUNT(*) FROM semantic_raw_documents") > 0);
    assert!(!world.store.semantic_at(head).unwrap().coverage.is_empty());
    assert_eq!(world.store.selected_raw_inputs_at(head).unwrap().len(), 1);
}

#[test]
fn gc_keeps_proofs_referenced_by_retained_provenance() {
    let (world, older, _) = replaced_batch_world();
    let first_batch = world.count("SELECT MIN(batch_id) FROM semantic_raw_batches");
    let leader = world.store.publication_for_tests().unwrap();
    release(&world, older, &leader);
    drop(leader);
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a, b, DocSpec::new("src/C.js")]);
    let third = world.write(&fixture);
    let (head, _, _) = world.publish(&third).unwrap();
    // A retained provenance row of the head still derives from one proof of the first batch.
    let (capture_id, proof_id): (i64, String) = world
        .db()
        .query_row(
            "SELECT p.capture_id,lower(hex(p.proof_id)) FROM semantic_raw_proofs p JOIN semantic_raw_captures c ON c.capture_id=p.capture_id WHERE c.batch_id=?1 ORDER BY p.rowid LIMIT 1",
            [first_batch],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    world
        .store
        .with_index_sql_for_tests(|db| {
            let changed = db.execute(
                "UPDATE semantic_provenance SET capture_id=?1,derived_from_provenance_id=unhex(?2) WHERE (payload_id,ordinal)=(SELECT v.payload_id,v.ordinal FROM semantic_provenance v JOIN semantic_coverage c ON c.payload_id=v.payload_id WHERE c.revision_id=?3 AND v.capture_id IS NOT NULL LIMIT 1)",
                rusqlite::params![capture_id, proof_id, format!("pin:v1:{}:{}", head.index_generation, head.index_revision)],
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })
        .unwrap();
    world.store.set_retention_clock_for_tests(2_802, 1_802);
    let leader = world.store.publication_for_tests().unwrap();
    world.store.maintain_revisions(&leader).unwrap();
    let survivors: Vec<(i64, String)> = world
        .db()
        .prepare("SELECT p.capture_id,lower(hex(p.proof_id)) FROM semantic_raw_proofs p JOIN semantic_raw_captures c ON c.capture_id=p.capture_id WHERE c.batch_id=?1")
        .unwrap()
        .query_map([first_batch], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(survivors, vec![(capture_id, proof_id)]);
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_raw_captures WHERE batch_id={first_batch}"
        )),
        1
    );
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_raw_batches WHERE batch_id={first_batch}"
        )),
        1
    );
}

/// A failed publication published nothing: the head is unchanged and no revision names a row
/// it wrote. Rows it pre-wrote stay unnamed until maintenance collects them (#995), and then
/// none are left.
fn assert_nothing_published(world: &World, head: IndexPin) {
    assert_eq!(world.store.index_baseline().unwrap(), head);
    for table in [
        "semantic_revision_raw_selections",
        "semantic_coverage",
        "semantic_import_reports",
    ] {
        assert_eq!(
            world.count(&format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    let leader = world.store.publication_for_tests().unwrap();
    world.store.maintain_revisions(&leader).unwrap();
    for table in [
        "semantic_raw_batches",
        "semantic_raw_captures",
        "semantic_raw_documents",
        "semantic_raw_proof_documents",
        "semantic_raw_proofs",
        "semantic_raw_exclusions",
        "semantic_payloads",
        "semantic_references",
        "semantic_provenance",
    ] {
        assert_eq!(
            world.count(&format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table} after maintenance"
        );
    }
    assert_eq!(world.store.index_baseline().unwrap(), head);
}

#[test]
fn failed_publication_leaves_no_partial_rows_and_the_batch_publishes_on_retry() {
    use trellis::store::BatchPublishFault;
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = joined.destination_pin();
    let leader = world.store.publication_for_tests().unwrap();
    let fault = |admitted: &mut AdmittedBatch, fault| {
        world
            .store
            .publish_semantic_batch_with_fault_for_tests(
                &joined,
                admitted.stage_mut(),
                head,
                &leader,
                &world.cancel,
                fault,
            )
            .unwrap_err()
    };
    let error = fault(&mut admitted, BatchPublishFault::SqlFault);
    assert!(format!("{error:#}").contains("NOT NULL"), "{error:#}");
    assert_nothing_published(&world, head);
    let error = fault(&mut admitted, BatchPublishFault::InsertDiskFull);
    assert!(
        format!("{error:#}").starts_with("storage_full: database or disk is full"),
        "{error:#}"
    );
    assert!(error.is::<trellis::store::StorageFull>(), "{error:#}");
    assert_nothing_published(&world, head);
    let error = fault(&mut admitted, BatchPublishFault::PrecommitCancel);
    assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    world
        .cancel
        .store(false, std::sync::atomic::Ordering::Relaxed);
    assert_nothing_published(&world, head);
    // The stage was detached after each failure, so the same joined batch still publishes.
    let pin = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap();
    assert_eq!(pin.index_revision, head.index_revision + 1);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
}

/// The tables a batch import pre-writes (#995): its raw batch and its documents' payloads.
const PREWRITTEN_TABLES: [&str; 10] = [
    "semantic_raw_batches",
    "semantic_raw_captures",
    "semantic_raw_documents",
    "semantic_raw_proofs",
    "semantic_payloads",
    "semantic_basis",
    "semantic_provenance",
    "semantic_symbols",
    "semantic_references",
    "semantic_call_bindings",
];

fn table_counts(db: &rusqlite::Connection, tables: &[&str]) -> Vec<i64> {
    tables
        .iter()
        .map(|table| {
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        })
        .collect()
}

/// #995: a batch import writes its rows in several short pre-write transactions. A read from
/// another thread between them, and after the last, answers at once from the prior head.
#[test]
fn a_read_during_the_prewrite_answers_the_prior_head() {
    use std::sync::Mutex;
    use trellis::store::BatchPrewriteStage;
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = joined.destination_pin();
    // One changed row per pre-write transaction, so the import writes in many of them.
    world.store.set_prewrite_chunk_rows_for_tests(1);
    let reads = Arc::new(Mutex::new(Vec::new()));
    let (store, seen) = (world.store.clone(), reads.clone());
    world.store.set_batch_prewrite_hook_for_tests(move |stage| {
        let store = store.clone();
        let read = std::thread::spawn(move || {
            store
                .status()
                .map(|status| status.revision)
                .map_err(|error| format!("{error:#}"))
        })
        .join()
        .unwrap();
        seen.lock().unwrap().push((stage, read));
        Ok(())
    });
    let leader = world.store.publication_for_tests().unwrap();
    let pin = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap();
    let reads = reads.lock().unwrap();
    let between = reads
        .iter()
        .filter(|(stage, _)| *stage == BatchPrewriteStage::BetweenChunks)
        .count();
    assert!(between >= 2, "{reads:?}");
    assert_eq!(reads.last().unwrap().0, BatchPrewriteStage::Prewritten);
    for (stage, read) in reads.iter() {
        assert_eq!(read.as_ref(), Ok(&head), "{stage:?}");
    }
    assert_eq!(pin.index_revision, head.index_revision + 1);
    assert_eq!(world.store.status().unwrap().revision, pin);
}

/// #995 for #1611's retained shared claims: they are written in the raw proofs' claim ranges,
/// one pre-write transaction each, so at a one-row chunk size the rows land across several
/// commits (the hook runs between them, after the gate) and end equal to a one-chunk import's.
#[test]
fn shared_key_claims_are_prewritten_in_claim_ranges() {
    use std::sync::Mutex;
    use trellis::store::BatchPrewriteStage;
    let rows = |world: &World| -> Vec<(String, String, String, String, String)> {
        let db = world.db();
        let mut statement = db
            .prepare("SELECT symbol,scope,language,path,fact_digest FROM semantic_raw_shared_keys ORDER BY 1,2,3,4,5")
            .unwrap();
        statement
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let extra = ["src/D.js", "src/E.js"];
    let (whole, descriptor) = shared_target_batch(&extra, &[17]);
    drop(whole.publish(&descriptor).unwrap());
    let expected = rows(&whole);
    assert_eq!(expected.len(), 4);

    let (world, descriptor) = shared_target_batch(&extra, &[17]);
    world.store.set_prewrite_chunk_rows_for_tests(1);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (index_db, counts) = (world.index_db.clone(), seen.clone());
    world.store.set_batch_prewrite_hook_for_tests(move |stage| {
        if stage == BatchPrewriteStage::BetweenChunks {
            let db = rusqlite::Connection::open_with_flags(
                &index_db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let count: i64 = db
                .query_row("SELECT COUNT(*) FROM semantic_raw_shared_keys", [], |r| {
                    r.get(0)
                })
                .unwrap();
            counts.lock().unwrap().push(count);
        }
        Ok(())
    });
    drop(world.publish(&descriptor).unwrap());
    assert_eq!(rows(&world), expected);
    let counts = seen.lock().unwrap();
    // Committed between chunks: some chunk saw part of them, and none went backwards.
    assert!(counts.iter().any(|&n| n > 0 && n < 4), "{counts:?}");
    assert!(counts.windows(2).all(|w| w[0] <= w[1]), "{counts:?}");
}

/// #995: the publishing transaction names what the pre-write wrote and writes none of it. Every
/// pre-written table has the same rows inside it, before its COMMIT, as when the pre-write
/// ended; it adds only the manifest rows, one per coverage tuple.
#[test]
fn the_publishing_transaction_writes_no_prewritten_rows() {
    use std::sync::Mutex;
    use trellis::store::BatchPrewriteStage;
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = joined.destination_pin();
    let prewritten = Arc::new(Mutex::new(None));
    let (index_db, seen) = (world.index_db.clone(), prewritten.clone());
    world.store.set_batch_prewrite_hook_for_tests(move |stage| {
        if stage == BatchPrewriteStage::Prewritten {
            let db = rusqlite::Connection::open_with_flags(
                &index_db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let manifest = table_counts(&db, &["semantic_coverage"])[0];
            *seen.lock().unwrap() = Some((table_counts(&db, &PREWRITTEN_TABLES), manifest));
        }
        Ok(())
    });
    let leader = world.store.publication_for_tests().unwrap();
    let mut publishing = None;
    let pin = world
        .store
        .publish_semantic_batch_observing_for_tests(
            &joined,
            admitted.stage_mut(),
            head,
            &leader,
            &world.cancel,
            |db| {
                publishing = Some((
                    table_counts(db, &PREWRITTEN_TABLES),
                    table_counts(db, &["semantic_coverage"])[0],
                ));
                Ok(())
            },
        )
        .unwrap();
    let (before, manifest_before) = prewritten.lock().unwrap().take().unwrap();
    let (inside, manifest_inside) = publishing.unwrap();
    // The raw batch, its capture and the payloads were all pre-written.
    assert!(before[..5].iter().all(|rows| *rows > 0), "{before:?}");
    assert_eq!(inside, before, "{PREWRITTEN_TABLES:?}");
    assert_eq!(manifest_before, 0);
    let tuples = world.store.semantic_at(pin).unwrap().coverage.len() as i64;
    assert!(tuples > 0);
    assert_eq!(manifest_inside, tuples);
}

/// #995: a failure after the pre-write and before the publishing COMMIT leaves the prior head
/// readable and publishes nothing; maintenance collects the unnamed rows, and the batch then
/// publishes on retry.
#[test]
fn a_failure_after_the_prewrite_keeps_the_prior_head_and_maintenance_collects_its_rows() {
    use trellis::store::BatchPrewriteStage;
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = joined.destination_pin();
    world.store.set_batch_prewrite_hook_for_tests(|stage| {
        anyhow::ensure!(
            stage != BatchPrewriteStage::Prewritten,
            "injected failure after the pre-write"
        );
        Ok(())
    });
    let leader = world.store.publication_for_tests().unwrap();
    let error = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("injected failure after the pre-write"),
        "{error:#}"
    );
    // The pre-written rows are there, unnamed; the prior head is the head and reads.
    let rows = table_counts(&world.db(), &PREWRITTEN_TABLES);
    assert!(rows[..5].iter().all(|rows| *rows > 0), "{rows:?}");
    assert_eq!(world.store.status().unwrap().revision, head);
    assert_nothing_published(&world, head);
    world.store.set_batch_prewrite_hook_for_tests(|_| Ok(()));
    let pin = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap();
    assert_eq!(pin.index_revision, head.index_revision + 1);
    // Maintenance keeps what the head names.
    world.store.maintain_revisions(&leader).unwrap();
    assert_eq!(world.store.status().unwrap().revision, pin);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    assert!(world.count("SELECT COUNT(*) FROM semantic_payloads") > 0);
    assert!(!world.store.semantic_at(pin).unwrap().coverage.is_empty());
}

/// #995: when the head moves between the pre-write and the publishing transaction, the exact-head
/// check fails the publication as a revision conflict and nothing of it is visible at the new
/// head; maintenance collects its unnamed rows.
#[test]
fn a_lost_compare_and_swap_after_the_prewrite_publishes_nothing() {
    use trellis::store::BatchPrewriteStage;
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = joined.destination_pin();
    let (store, root) = (world.store.clone(), world.root.clone());
    let moved = Arc::new(std::sync::Mutex::new(None));
    let seen = moved.clone();
    world.store.set_batch_prewrite_hook_for_tests(move |stage| {
        if stage == BatchPrewriteStage::Prewritten {
            // Another native publication takes the head first.
            write_files(&root, &[("src/C.js", "function moved() {}\n")]);
            let cancel = trellis::model::CancelFlag::default();
            let (graph, native, capture) = index_workspace_bundle(
                &IndexOptions::new(root.clone()),
                store.root_id(),
                &cancel,
                |_| {},
            )?;
            let leader = store.publication_for_tests()?;
            let baseline = store.index_baseline()?;
            *seen.lock().unwrap() =
                Some(store.publish_native(&graph, &capture, &native, &leader, baseline, &cancel)?);
        }
        Ok(())
    });
    let leader = world.store.publication_for_tests().unwrap();
    let error = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap_err();
    assert!(
        format!("{error:#}").starts_with("revision conflict"),
        "{error:#}"
    );
    let moved = moved.lock().unwrap().take().unwrap();
    assert_ne!(moved, head);
    assert_eq!(world.store.status().unwrap().revision, moved);
    assert!(world.count("SELECT COUNT(*) FROM semantic_payloads") > 0);
    assert_nothing_published(&world, moved);
}

/// Fails every batch publication on `world` after its pre-write, until `clear_prewrite_failure`.
fn fail_after_prewrite(world: &World) {
    use trellis::store::BatchPrewriteStage;
    world.store.set_batch_prewrite_hook_for_tests(|stage| {
        anyhow::ensure!(
            stage != BatchPrewriteStage::Prewritten,
            "injected failure after the pre-write"
        );
        Ok(())
    });
}

fn clear_prewrite_failure(world: &World) {
    world.store.set_batch_prewrite_hook_for_tests(|_| Ok(()));
}

/// #995 review: a pre-write that never published must not keep its artifact from a different,
/// valid descriptor, which its rolled-back transaction would have admitted. The next import
/// collects it within its own permit, before any maintenance runs.
#[test]
fn an_abandoned_prewrite_does_not_reject_another_descriptor_for_its_artifact() {
    let world = definitions_world();
    let head = world.store.index_baseline().unwrap();
    let first = split_definitions(&world, false);
    fail_after_prewrite(&world);
    let error = world.publish(&first).err().expect("injected failure");
    assert!(
        format!("{error:#}").contains("injected failure after the pre-write"),
        "{error:#}"
    );
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    clear_prewrite_failure(&world);
    // A different descriptor over the same revision that shares the first artifact.
    let (a, _) = definitions_docs();
    let mut fixture = world.fixture();
    fixture.artifact("javascript", vec![a]);
    fixture.exclude("javascript", "src/B.js", "notRequested");
    let second = world.write(&fixture);
    let (pin, _, _) = world.publish(&second).unwrap();
    assert_eq!(pin.index_revision, head.index_revision + 1);
    // Only the published batch is left; the abandoned one was collected.
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_revision_raw_selections"),
        1
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_payloads p WHERE NOT EXISTS(SELECT 1 FROM semantic_coverage c WHERE c.payload_id=p.payload_id)"),
        0
    );
}

/// #995 review: a failed replay of the selected batch leaves payloads no manifest row names on
/// a batch that is still selected. Maintenance collects them and keeps the head, its selection
/// and every payload a revision names.
#[test]
fn maintenance_collects_unnamed_payloads_of_a_still_selected_batch() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (pin, _, _) = world.publish(&descriptor).unwrap();
    let unnamed = "SELECT COUNT(*) FROM semantic_payloads p WHERE NOT EXISTS(SELECT 1 FROM semantic_coverage c WHERE c.payload_id=p.payload_id)";
    let named = world.count("SELECT COUNT(*) FROM semantic_payloads") - world.count(unnamed);
    let semantic = world.store.semantic_at(pin).unwrap();
    // Unkeyed payloads, as omitted associations write them: a replay reuses none of them.
    world.store.set_payload_reuse_for_tests(false);
    fail_after_prewrite(&world);
    let error = world.publish(&descriptor).err().expect("injected failure");
    assert!(
        format!("{error:#}").contains("injected failure after the pre-write"),
        "{error:#}"
    );
    clear_prewrite_failure(&world);
    assert_eq!(world.store.index_baseline().unwrap(), pin);
    assert!(world.count(unnamed) > 0);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_revision_raw_selections"),
        1
    );
    let leader = world.store.publication_for_tests().unwrap();
    world.store.maintain_revisions(&leader).unwrap();
    assert_eq!(world.count(unnamed), 0);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_payloads"), named);
    assert_eq!(world.store.index_baseline().unwrap(), pin);
    assert_eq!(world.store.semantic_at(pin).unwrap(), semantic);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_revision_raw_selections"),
        1
    );
}

#[test]
fn cancelled_publication_changes_nothing() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .cancel
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let error = world
        .store
        .publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &world.cancel,
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    assert_nothing_published(&world, joined.destination_pin());
}

/// A provenance row whose raw claim vanished after the seal is a corrupt stage: publication
/// fails typed and rolls back, never publishing the document without that row and its facts.
#[test]
fn provenance_row_without_its_claim_after_the_seal_rolls_back() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let removed = admitted
        .stage_mut()
        .conn()
        .unwrap()
        .execute(
            "DELETE FROM claims WHERE claim_id=(SELECT claim_id FROM out_provenance ORDER BY ord LIMIT 1)",
            [],
        )
        .unwrap();
    assert_eq!(removed, 1);
    admitted.stage_mut().release_connection();
    let leader = world.store.publication_for_tests().unwrap();
    let head = joined.destination_pin();
    let error = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("staged provenance without claim"),
        "{error:#}"
    );
    assert_nothing_published(&world, head);
}

#[test]
fn ambiguous_commit_is_resolved_from_durable_state() {
    use trellis::store::BatchPublishFault;
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = joined.destination_pin();
    let leader = world.store.publication_for_tests().unwrap();
    let publish = |admitted: &mut AdmittedBatch, fault| {
        world.store.publish_semantic_batch_with_fault_for_tests(
            &joined,
            admitted.stage_mut(),
            head,
            &leader,
            &world.cancel,
            fault,
        )
    };
    // The COMMIT never ran: the head is still the expected pin, which is a retryable conflict.
    let error = publish(&mut admitted, BatchPublishFault::CommitLostBeforeCommit).unwrap_err();
    assert!(
        format!("{error:#}").starts_with("revision conflict"),
        "{error:#}"
    );
    assert_nothing_published(&world, head);
    // A COMMIT that fails from contention and rolls back stays typed `storage_busy`. A revision
    // conflict would re-join the batch and charge the shared lookup budget a second time.
    let error = publish(&mut admitted, BatchPublishFault::CommitBusyBeforeCommit).unwrap_err();
    assert!(
        format!("{error:#}").starts_with("storage_busy"),
        "{error:#}"
    );
    assert!(
        !format!("{error:#}").contains("revision conflict"),
        "{error:#}"
    );
    assert_nothing_published(&world, head);
    // The COMMIT ran but its result was lost: the durable head carries this descriptor.
    let pin = publish(&mut admitted, BatchPublishFault::CommitLostAfterCommit).unwrap();
    assert_eq!(pin.index_revision, head.index_revision + 1);
    assert_eq!(world.store.index_baseline().unwrap(), pin);
    assert_eq!(world.count("SELECT COUNT(*) FROM semantic_raw_batches"), 1);
    // A head that does not select this descriptor is never reported as this publication.
    let error = world
        .store
        .resolve_ambiguous_batch_commit(head, pin, &"0".repeat(64))
        .unwrap_err();
    assert!(
        format!("{error:#}").starts_with("revision conflict"),
        "{error:#}"
    );
    assert_eq!(
        world
            .store
            .resolve_ambiguous_batch_commit(head, pin, &descriptor.1)
            .unwrap(),
        pin
    );
}

#[test]
fn joined_batch_of_an_earlier_attempt_is_refused_after_a_later_join_failed() {
    let world = definitions_world();
    let descriptor = split_definitions(&world, false);
    let (mut admitted, earlier, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let head = earlier.destination_pin();
    // A later attempt over the same stage fails part way and leaves partial output rows.
    let mut tight = BatchLimits::PRODUCTION;
    tight.lookup_steps = 1;
    let mut budget = LookupBudget::new(&tight);
    let failed = join_staged(
        &mut admitted,
        &world.store,
        head,
        &tight,
        &mut budget,
        &mut BatchCounters::default(),
        DestinationMutations::default(),
        &world.cancel,
    );
    assert!(failed.is_err());
    let leader = world.store.publication_for_tests().unwrap();
    let error = world
        .store
        .publish_semantic_batch(&earlier, admitted.stage_mut(), head, &leader, &world.cancel)
        .unwrap_err();
    assert!(format!("{error:#}").contains("superseded"), "{error:#}");
    assert_nothing_published(&world, head);
    // A successful join certifies the stage again.
    let mut budget = LookupBudget::new(&BatchLimits::PRODUCTION);
    let rejoined = join_staged(
        &mut admitted,
        &world.store,
        head,
        &BatchLimits::PRODUCTION,
        &mut budget,
        &mut BatchCounters::default(),
        DestinationMutations::default(),
        &world.cancel,
    )
    .unwrap();
    assert_ne!(rejoined.attempt(), earlier.attempt());
    world
        .store
        .publish_semantic_batch(
            &rejoined,
            admitted.stage_mut(),
            head,
            &leader,
            &world.cancel,
        )
        .unwrap();
}

#[test]
fn publication_statements_use_the_stage_indexes() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    let (mut admitted, _, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    admitted.stage_mut().release_connection();
    let db = rusqlite::Connection::open(&world.index_db).unwrap();
    db.execute(
        "ATTACH DATABASE ?1 AS stage",
        [admitted.stage().db_path().to_str().unwrap()],
    )
    .unwrap();
    for sql in trellis::store::batch_publication_statements_for_tests() {
        let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let params = vec![rusqlite::types::Value::Null; statement.parameter_count()];
        let plan: Vec<String> = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        // No statement sorts: raw rows follow their staged table, and every output family is
        // read by one cursor in `ord` (rowid) order.
        assert!(
            plan.iter().all(|step| !step.contains("TEMP B-TREE")),
            "{sql}: {plan:?}"
        );
        // Joined stage tables are searched by key, never scanned per driving row. The ordinal
        // pairs are a constant list of at most 64 rows. SQLite plans a child scan for the
        // foreign key onto raw proofs, but runs it only while a violation is outstanding.
        let scans: Vec<&String> = plan
            .iter()
            .filter(|step| {
                step.starts_with("SCAN")
                    && !["SCAN m", "SCAN CONSTANT ROW", "SCAN semantic_provenance"]
                        .contains(&step.as_str())
            })
            .collect();
        assert!(scans.len() <= 1, "{sql}: {plan:?}");
        if sql.contains("out_provenance") {
            assert!(
                plan.iter()
                    .any(|step| step.starts_with("SEARCH c USING INTEGER PRIMARY KEY")),
                "{sql}: {plan:?}"
            );
        }
    }
}

#[test]
fn whole_publication_validator_runs_over_every_original_of_a_batch() {
    let world = mixed_language_world();
    let descriptor = mixed_language_batch(&world);
    world.publish(&descriptor).unwrap();
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish_with_rejoin();
    let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
    // The FULL rejoin decoded and validated both originals against their own binaries.
    assert_eq!(work["originalRawDecodes"], json!(2), "{work}");
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(world.basis_artifacts().len(), 3);
    // A stored original that no longer matches its hash makes that artifact's documents fail
    // typed instead of validating against another artifact's binary.
    world
        .store
        .with_index_sql_for_tests(|db| {
            let changed = db.execute(
                "UPDATE semantic_raw_captures SET binary_bytes=zeroblob(length(binary_bytes)) WHERE languages='[\"java\"]'",
                [],
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })
        .unwrap();
    write_files(&world.root, &[("src/D.js", "function more(){ }\n")]);
    world.republish_with_rejoin();
    assert!(world.rejoin_failures() > 0);
    let status = world.store.status().unwrap();
    let failed = language_row(&status, "java").coverage.as_ref().unwrap();
    assert!(failed.failed > 0, "{failed:?}");
    let summary = failed
        .summary
        .as_deref()
        .expect("failed coverage has a summary");
    assert!(
        !summary.contains("unmeasurable source anchor"),
        "selected raw capture failure was mislabeled: {summary}"
    );
    assert!(
        summary.starts_with(&format!(
            "failed: {} · raw capture unavailable",
            failed.failed
        )),
        "{summary}"
    );
}

/// Two references at one call site that name different symbols.
fn two_references_one_call() -> (World, (PathBuf, String)) {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", "function target(){ }\nfunction other(){ }\n"),
            ],
        )
    });
    let descriptor = one_artifact_per_language(
        &world,
        vec![(
            "javascript",
            vec![
                DocSpec::new("src/A.js")
                    .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
                    .occurrence(&[0, 16, 22], &[0, 16, 24], "pkg target.", 0)
                    .occurrence(&[0, 16, 22], &[0, 16, 24], "pkg other.", 0)
                    .symbol("pkg run.", 17, &[]),
                DocSpec::new("src/B.js")
                    .occurrence(&[0, 9, 15], &[], "pkg target.", 1)
                    .occurrence(&[1, 9, 14], &[], "pkg other.", 1)
                    .symbol("pkg target.", 17, &[])
                    .symbol("pkg other.", 17, &[]),
            ],
        )],
    );
    (world, descriptor)
}

#[test]
fn two_references_resolving_one_native_call_agree_across_paths() {
    let (world, descriptor) = two_references_one_call();
    let mutations = DestinationMutations::default();
    let memory = world.memory_publication(&descriptor, mutations);
    let (mut admitted, _, _) = world
        .join_with(&descriptor, &BatchLimits::PRODUCTION, mutations)
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    assert_same_publication(&staged, &memory, "two references, one call");
    // Both references bind the one native call, and each binding carries the same ambiguous
    // candidate set, so the join never produces contradictory resolved targets for it.
    for (name, publication) in [("staged", &staged), ("memory", &memory)] {
        let bindings = &publication.call_bindings;
        assert_eq!(bindings.len(), 2, "{name}");
        assert_eq!(bindings[0].call_id, bindings[1].call_id, "{name}");
        for binding in bindings {
            assert_eq!(binding.resolution, Resolution::Ambiguous, "{name}");
            assert_eq!(binding.candidates.len(), 2, "{name}");
            assert_eq!(binding.candidates, bindings[0].candidates, "{name}");
        }
        world
            .full_validation(&descriptor, mutations, publication)
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
    }
}

#[test]
fn bindings_reaching_one_call_with_conflicting_targets_resolve_to_the_ambiguous_union() {
    let (world, descriptor) = two_references_one_call();
    let mutations = DestinationMutations::default();
    let memory = world.memory_publication(&descriptor, mutations);
    // Make the first binding of the shared call site claim one resolved target while the second
    // keeps the ambiguous pair, as two references with different targets would on one native call.
    let mut edited = false;
    testing::before_row_validation(move |kind, row| {
        if kind == "callResolution" && !edited {
            edited = true;
            let first = row["candidates"][0].clone();
            row["resolution"] = json!("resolved");
            row["declaredTarget"] = first;
            row["candidates"] = json!([]);
            row["staleTarget"] = json!(false);
        }
    });
    let joined = world.join_with(&descriptor, &BatchLimits::PRODUCTION, mutations);
    testing::clear_row_hook();
    let (mut admitted, _, _) = joined.unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    assert_same_publication(&staged, &memory, "conflicting targets on one call site");
    world
        .full_validation(&descriptor, mutations, &staged)
        .unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(staged.call_bindings.len(), 2);
    for binding in &staged.call_bindings {
        assert_eq!(binding.resolution, Resolution::Ambiguous);
        assert!(binding.declared_target.is_none());
        assert_eq!(binding.candidates.len(), 2);
    }
}

type PublicationEdit = fn(&mut SemanticPublication);

#[test]
fn cross_row_defects_are_rejected_by_whole_publication_validation_on_both_paths() {
    let (world, descriptor) = two_references_one_call();
    let mutations = DestinationMutations::default();
    // The join itself guarantees these three families, so no producer input can build them.
    // Each defect is applied to the staged rows through the closure hook and to the in-memory
    // publication, and the whole-publication validator must reject both.
    let cases: [(&str, &str, PublicationEdit, &str); 3] = [
        (
            "contradictory resolved call targets",
            "UPDATE out_call_bindings SET body=json_set(body,'$.resolution','resolved','$.declaredTarget',json(json_extract(body,'$.candidates[0]')),'$.candidates',json('[]'),'$.staleTarget',json('false')) WHERE ord=(SELECT MIN(ord) FROM out_call_bindings)",
            |publication| {
                let binding = &mut publication.call_bindings[0];
                binding.resolution = Resolution::Resolved;
                binding.declared_target = Some(binding.candidates[0].clone());
                binding.candidates.clear();
                binding.stale_target = Some(false);
            },
            "contradictory resolved call targets",
        ),
        (
            "freshness differs from the independent recomputation",
            "UPDATE out_coverage SET provenance=json_set(provenance,'$.freshness','stale') WHERE provenance IS NOT NULL",
            |publication| {
                for proof in &mut publication.provenance {
                    proof.freshness = Freshness::Stale;
                }
            },
            "claimed freshness differs from captured basis",
        ),
        (
            "coverage observed roles differ from the emitted evidence",
            "UPDATE out_coverage SET body=json_set(body,'$.observedRoles',json('[]'))",
            |publication| {
                for row in &mut publication.coverage {
                    row.observed_roles.clear();
                }
            },
            "coverage observed roles differ from admitted evidence",
        ),
    ];
    for (name, sql, edit, message) in cases {
        testing::before_join_closure(move |conn| {
            assert!(conn.execute(sql, []).unwrap() > 0, "{name}: nothing edited");
        });
        match world.join_with(&descriptor, &BatchLimits::PRODUCTION, mutations) {
            // A staged join that rejects the defect itself satisfies the differential.
            Err(_) => {}
            Ok((mut admitted, _, _)) => {
                let staged = testing::staged_publication(&mut admitted).unwrap();
                let error = world
                    .full_validation(&descriptor, mutations, &staged)
                    .expect_err(name);
                assert!(format!("{error:#}").contains(message), "{name}: {error:#}");
            }
        }
        let mut memory = world.memory_publication(&descriptor, mutations);
        edit(&mut memory);
        let error = world
            .full_validation(&descriptor, mutations, &memory)
            .expect_err(name);
        assert!(format!("{error:#}").contains(message), "{name}: {error:#}");
    }
}

#[test]
fn an_invalid_destination_is_rejected_for_both_outputs_by_whole_publication_validation() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let descriptor = one_artifact_per_language(&world, vec![("javascript", vec![a, b])]);
    write_files(&world.root, &[("src/C.js", "function other(){ }\n")]);
    world.republish();
    // A destination that declares one target twice is invalid. The memory path's validator
    // rejects the publication built against it, and so must it reject the staged rows.
    let mutations = DestinationMutations {
        duplicate_b_target: true,
        ..Default::default()
    };
    let memory = world.memory_publication(&descriptor, mutations);
    let error = world
        .full_validation(&descriptor, mutations, &memory)
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("duplicate measured declaration ID"),
        "{error:#}"
    );
    if let Ok((mut admitted, _, _)) =
        world.join_with(&descriptor, &BatchLimits::PRODUCTION, mutations)
    {
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let error = world
            .full_validation(&descriptor, mutations, &staged)
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("duplicate measured declaration ID"),
            "{error:#}"
        );
    }
}

// Real scip-typescript 0.4.0 output (`index --infer-tsconfig`) for the workspace in
// `tests/fixtures/scip-module-roots/workspace`. Only its Metadata unit was dropped, so the
// document units are the producer's exact bytes; `module_roots_artifact` re-adds metadata for
// the test workspace. The producer names `src/a.js` relative to the project root
// (`. . src/`a.js`/`) and `tools/x/lib/c.js` relative to its nearest package root
// (`@fixture/x 2.0.0 lib/`c.js`/`), per owner ruling 2026-10-29 (#443).
const MODULE_ROOTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-module-roots"
);
const PROJECT_MARKER: &str = "scip-typescript npm . . src/`a.js`/";
const NESTED_MARKER: &str = "scip-typescript npm @fixture/x 2.0.0 lib/`c.js`/";

fn copy_tree(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir_all(&target).unwrap();
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn module_roots_world(edit: impl FnOnce(&Path)) -> World {
    world(|root| {
        copy_tree(&Path::new(MODULE_ROOTS).join("workspace"), root);
        edit(root);
    })
}

fn module_roots_artifact(world: &World) -> Vec<u8> {
    let mut index = scip::types::Index::new();
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = format!("file://{}", world.root.display());
    metadata.text_document_encoding = protobuf::EnumOrUnknown::from_i32(1);
    let mut tool = scip::types::ToolInfo::new();
    tool.name = "scip-typescript".into();
    tool.version = "0.4.0".into();
    metadata.tool_info = Some(tool).into();
    index.metadata = Some(metadata).into();
    let mut bytes = index.write_to_bytes().unwrap();
    bytes.extend(fs::read(Path::new(MODULE_ROOTS).join("documents.scip")).unwrap());
    bytes
}

fn module_roots_batch(world: &World, artifact: Vec<u8>) -> (PathBuf, String) {
    let mut fixture = world.fixture().reference("scip-typescript");
    let docs = fixture.paths("javascript");
    assert_eq!(docs.len(), 3);
    let ordinal = fixture.artifact("javascript", docs);
    fixture.override_artifact_raw(ordinal, artifact);
    world.write(&fixture)
}

fn marker_claims(world: &World, descriptor: &(PathBuf, String)) -> Vec<(String, String, u64)> {
    let mut markers: Vec<_> = world
        .memory_admission(descriptor)
        .merged
        .claims
        .iter()
        .filter(|claim| claim.envelope.record_kind == "occurrence")
        .filter(|claim| claim.envelope.raw["range"]["values"] == json!([0, 0, 0]))
        .map(|claim| {
            (
                claim.envelope.relative_path.clone(),
                claim.envelope.raw["symbol"].as_str().unwrap().to_owned(),
                claim.envelope.raw["symbolRoles"].as_u64().unwrap(),
            )
        })
        .collect();
    markers.sort();
    markers
}

#[test]
fn real_typescript_project_and_package_relative_markers_publish_and_rejoin() {
    let world = module_roots_world(|_| {});
    let descriptor = module_roots_batch(&world, module_roots_artifact(&world));
    assert_eq!(
        marker_claims(&world, &descriptor),
        [
            ("src/a.js".into(), PROJECT_MARKER.into(), 1),
            (
                "src/b.js".into(),
                "scip-typescript npm . . src/`b.js`/".into(),
                1
            ),
            ("tools/x/lib/c.js".into(), NESTED_MARKER.into(), 1),
        ]
    );
    // The in-memory oracle and the staged batch join build the same publication.
    let memory = world.memory_publication(&descriptor, DestinationMutations::default());
    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    assert_same_publication(&staged, &memory, "module roots");
    world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap();
    let published = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&published, &staged);
    for marker in [PROJECT_MARKER, NESTED_MARKER] {
        let symbol = published
            .symbols
            .iter()
            .find(|row| row.key.symbol == marker)
            .unwrap();
        assert!(
            symbol.declarations.is_empty(),
            "{marker} is not a measured name"
        );
    }
    assert!(
        published
            .references
            .iter()
            .any(|row| row.spelling == "greet"),
        "ordinary facts in the same documents still join"
    );
    // Stored-original rejoin re-decodes the artifact against the retained package roots.
    let proofs = stored_proofs(&world);
    drop(admitted);
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(stored_proofs(&world), proofs);
}

/// The batch and the in-memory oracle both reject `descriptor` with a typed artifact error
/// and publish nothing.
fn assert_module_marker_rejected(world: &World, descriptor: &(PathBuf, String), case: &str) {
    let head = world.store.index_baseline().unwrap();
    let memory = world
        .try_memory_admission(descriptor)
        .map(|_| ())
        .unwrap_err();
    assert!(
        matches!(memory, ScipCaptureError::InvalidArtifact(_)),
        "{case}: memory {memory:?}"
    );
    let error = world.publish(descriptor).map(|_| ()).unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<ScipCaptureError>(),
            Some(ScipCaptureError::InvalidArtifact(_))
        ),
        "{case}: batch {error:#}"
    );
    assert_nothing_published(world, head);
    assert!(world.stage_dirs().is_empty(), "{case}");
}

#[test]
fn real_typescript_markers_reject_without_their_authenticated_package_root() {
    let nested = "tools/x/package.json";
    for (case, path, manifest) in [
        (
            "other package name",
            nested,
            Some(r#"{"name":"@fixture/y","version":"2.0.0"}"#),
        ),
        (
            "other package version",
            nested,
            Some(r#"{"name":"@fixture/x","version":"2.0.1"}"#),
        ),
        (
            "missing version is HEAD",
            nested,
            Some(r#"{"name":"@fixture/x"}"#),
        ),
        ("no package root", nested, None),
        // With a root package.json the anonymous `src/` markers name the wrong package,
        // although their paths equal the workspace-relative document paths.
        (
            "root package root",
            "package.json",
            Some(r#"{"name":"fixture-root","version":"1.0.0"}"#),
        ),
    ] {
        let world = module_roots_world(|root| match manifest {
            Some(text) => fs::write(root.join(path), text).unwrap(),
            None => fs::remove_file(root.join(path)).unwrap(),
        });
        let descriptor = module_roots_batch(&world, module_roots_artifact(&world));
        assert_module_marker_rejected(&world, &descriptor, case);
    }
}

/// A reversed marker range excludes only its document (#652), as
/// `invalid_empty_or_reversed_occurrences_exclude_their_document` shows.
#[test]
fn real_typescript_markers_reject_wrong_paths_and_other_documents() {
    let world = module_roots_world(|_| {});
    let original = module_roots_artifact(&world);
    let edit_marker = |path: &str, edit: &dyn Fn(&mut scip::types::Occurrence)| {
        semantic_batch_support::edit_scip(&original, |index| {
            let document = index
                .documents
                .iter_mut()
                .find(|document| document.relative_path == path)
                .unwrap();
            let marker = document
                .occurrences
                .iter_mut()
                .find(|occurrence| occurrence.range == [0, 0, 0])
                .unwrap();
            edit(marker);
        })
    };
    for (case, path, edit) in [
        (
            "path suffix under the wrong root",
            "src/a.js",
            &(|marker: &mut scip::types::Occurrence| {
                marker.symbol = "scip-typescript npm . . `a.js`/".into()
            }) as &dyn Fn(&mut scip::types::Occurrence),
        ),
        (
            "workspace path under the package root",
            "tools/x/lib/c.js",
            &|marker: &mut scip::types::Occurrence| {
                marker.symbol = "scip-typescript npm @fixture/x 2.0.0 tools/x/lib/`c.js`/".into()
            },
        ),
        (
            "marker naming another document",
            "src/a.js",
            &|marker: &mut scip::types::Occurrence| {
                marker.symbol = "scip-typescript npm . . src/`b.js`/".into()
            },
        ),
    ] {
        let descriptor = module_roots_batch(&world, edit_marker(path, edit));
        assert_module_marker_rejected(&world, &descriptor, case);
    }
}

/// One MCP session over a world's index (#467), served before daemon startup reconciles it.
struct McpSession {
    runtime: Arc<trellis::daemon::registry::CheckoutRuntime>,
    client: std::os::unix::net::UnixStream,
    reader: std::io::BufReader<std::os::unix::net::UnixStream>,
    session: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    release: std::sync::mpsc::SyncSender<()>,
    next_id: i64,
    pairs: Vec<Value>,
    tool_set: trellis::mcp::catalog::ToolSet,
}

impl McpSession {
    fn start(world: &World, session: u64) -> Self {
        Self::start_with_readiness(
            world,
            session,
            false,
            trellis::mcp::catalog::ToolSet::Classic,
        )
    }

    fn start_with_readiness(
        world: &World,
        session: u64,
        settled: bool,
        tool_set: trellis::mcp::catalog::ToolSet,
    ) -> Self {
        use std::io::Write;
        use trellis::daemon::registry::CheckoutRegistry;
        let identity = WorkspaceIdentity::discover(Some(&world.root), &world.root)
            .unwrap()
            .attach_marker()
            .unwrap();
        let state = world._state.path();
        let topology = TopologyRoots::isolated_for_tests(state.join("cache"), state.join("data"));
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(session, &identity).unwrap();
        let (entered_tx, entered) = std::sync::mpsc::sync_channel(1);
        let (release, release_rx) = std::sync::mpsc::sync_channel(1);
        let release_rx = std::sync::Mutex::new(release_rx);
        // Hold daemon startup: the session reads the published head as the fixture left it.
        registry.set_next_startup_hook_for_tests(Arc::new(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        }));
        let runtime = registry.activate(&identity.root_key).unwrap();
        let registry = Arc::new(tokio::sync::Mutex::new(registry));
        let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
            .unwrap();
        let workspace = trellis::mcp::OpenedWorkspace::new(identity)
            .with_tool_set(tool_set)
            .with_call_workers_for_tests(Default::default());
        let handle = tokio::runtime::Handle::current();
        let thread = std::thread::spawn(move || {
            trellis::mcp::run_socket(workspace, server, registry, session, handle)
        });
        let reader = std::io::BufReader::new(client.try_clone().unwrap());
        let mut mcp = Self {
            runtime: runtime.clone(),
            client,
            reader,
            session: Some(thread),
            release,
            next_id: 1,
            pairs: vec![],
            tool_set,
        };
        writeln!(
            mcp.client,
            "{}",
            Self::request(1, "trellis_workspace_describe", json!({"schemaVersion":1}))
        )
        .unwrap();
        entered
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        let reply = mcp.reply();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        mcp.pairs.push(json!({"name":"trellis_workspace_describe",
            "structuredContent":reply["result"]["structuredContent"]}));
        if settled {
            mcp.release.send(()).unwrap();
            runtime.await_architecture_for_tests();
        }
        mcp
    }

    fn request(id: i64, name: &str, arguments: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,
            "arguments":arguments,"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}}}})
    }

    fn reply(&mut self) -> Value {
        use std::io::BufRead;
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// The structured envelope of one tool call, kept for schema validation.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        use std::io::Write;
        self.next_id += 1;
        writeln!(
            self.client,
            "{}",
            Self::request(self.next_id, name, arguments)
        )
        .unwrap();
        let reply = self.reply();
        assert_eq!(reply["id"], self.next_id);
        let envelope = reply["result"]["structuredContent"].clone();
        assert!(envelope.is_object(), "{name}: {reply}");
        assert_eq!(
            reply["result"]["isError"],
            envelope.get("error").is_some(),
            "{name}: {reply}"
        );
        self.pairs
            .push(json!({"name":name,"structuredContent":envelope}));
        envelope
    }

    fn catalog(&mut self) -> Value {
        use std::io::Write;
        self.next_id += 1;
        let mut request = Self::request(self.next_id, "", json!({}));
        request["method"] = json!("tools/list");
        request["params"].as_object_mut().unwrap().remove("name");
        request["params"]
            .as_object_mut()
            .unwrap()
            .remove("arguments");
        writeln!(self.client, "{request}").unwrap();
        let reply = self.reply();
        assert_eq!(reply["id"], self.next_id);
        let catalog = reply["result"]["tools"].clone();
        // #1590: by default `tools/list` advertises each tool's small output envelope.
        let expected = json!(trellis::mcp::catalog::advertised(
            trellis::mcp::catalog::OutputSchemas::Envelope,
            self.tool_set
        ));
        assert_eq!(
            catalog, expected,
            "advertised catalog differs from validated schemas"
        );
        catalog
    }

    fn success(&mut self, name: &str, arguments: Value) -> Value {
        let envelope = self.call(name, arguments);
        assert!(envelope.get("error").is_none(), "{name}: {envelope}");
        assert!(envelope["data"].is_object(), "{name}: {envelope}");
        envelope
    }

    /// Validates every envelope against the full catalog schemas and the advertised envelopes
    /// (#1590), then stops.
    fn finish(mut self) {
        use std::io::Write;
        let script = r#"
const {createRequire} = require('node:module');
const {readFileSync} = require('node:fs');
const requireFromTests = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv2020 = requireFromTests('ajv/dist/2020.js').default;
const ajv = new Ajv2020({strict: false, allErrors: true});
const catalog = JSON.parse(readFileSync('tests/fixtures/mcp/catalog.json', 'utf8'));
const envelopes = JSON.parse(readFileSync('tests/fixtures/mcp/catalog-envelope.json', 'utf8'));
for (const {name, structuredContent} of JSON.parse(readFileSync(0, 'utf8'))) {
    const validate = ajv.compile(catalog.find(tool => tool.name === name).outputSchema);
    if (!validate(structuredContent)) throw Error(`${name}: ${JSON.stringify(validate.errors)} structuredContent=${JSON.stringify(structuredContent)}`);
    const envelopeSchema = envelopes.find(tool => tool.name === name)?.outputSchema;
    if (envelopeSchema) {
        const envelope = ajv.compile(envelopeSchema);
        if (!envelope(structuredContent)) throw Error(`${name} envelope: ${JSON.stringify(envelope.errors)}`);
    }
    const missingVersion = {...structuredContent};
    delete missingVersion.schemaVersion;
    if (validate(missingVersion)) throw Error(`${name}: validator accepted missing schemaVersion`);
}
"#;
        let mut child = std::process::Command::new("node")
            .args(["-e", script])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let written = child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&self.pairs).unwrap());
        let output = child.wait_with_output().unwrap();
        assert!(
            written.is_ok(),
            "schema validator input: {written:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        crate::child::assert_cli_success(&output, "structuredContent schema validation");
        let _ = self.release.send(());
        let session = self.session.take().unwrap();
        drop(self.reader);
        drop(self.client);
        session.join().unwrap().unwrap();
    }
}

/// A world over a real scip-typescript fixture's sources, with an empty `.git` whose
/// workspace marker exists before indexing, so an MCP session selects this same index.
fn real_fixture_world(fixture: &str, files: &[&str]) -> (World, Vec<String>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import")
        .join(fixture);
    let sources: Vec<(String, String)> = files
        .iter()
        .map(|path| {
            (
                path.to_string(),
                fs::read_to_string(dir.join(path)).unwrap(),
            )
        })
        .collect();
    // The fixture's package root names its module markers (#443).
    let package = format!(
        r#"{{"name":"{}-fixture","version":"1.0.0"}}"#,
        fixture.split('-').next().unwrap()
    );
    let world = world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            let mut all: Vec<(&str, &str)> = sources
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_str()))
                .collect();
            all.push(("package.json", &package));
            write_files(root, &all);
        },
        true,
    );
    (world, sources.into_iter().map(|(_, text)| text).collect())
}

/// Publish the fixture's real `index.scip` as a scip-typescript import.
fn publish_real_fixture(world: &World, fixture: &str, files: &[&str]) -> (IndexPin, String) {
    publish_real_fixture_as(world, fixture, files, "javascript")
}

/// Publish the fixture's real `index.scip` as a scip-typescript import for `language`.
fn publish_real_fixture_as(
    world: &World,
    fixture: &str,
    files: &[&str],
    language: &str,
) -> (IndexPin, String) {
    let mut batch = world.fixture().reference("scip-typescript");
    let ordinal = batch.artifact(
        language,
        files.iter().map(|path| DocSpec::new(path)).collect(),
    );
    let index = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import")
        .join(fixture)
        .join("index.scip");
    batch.override_artifact_raw(ordinal, fs::read(index).unwrap());
    let descriptor = world.write(&batch);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(pin).unwrap().producers[0]
        .id
        .clone();
    (pin, producer)
}

pub(crate) fn declaration_ids(world: &World) -> std::collections::BTreeMap<String, String> {
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    native
        .declarations
        .iter()
        .filter_map(|d| Some((d.name.clone()?, d.syntax_id.clone())))
        .collect()
}

/// The query the CLI daemon builds for `trellis query --seed ... [--semantic-producer-id ...]`.
pub(crate) fn view_query(seed: &str, producer: Option<&str>) -> trellis::model::ViewQuery {
    let mut query = json!({"seed": seed});
    if let Some(producer) = producer {
        query["semanticProducerId"] = json!(producer);
    }
    serde_json::from_value(query).unwrap()
}

/// `[internal, external, ambiguous]` calls among the published bindings, each call once.
fn expected_counts(published: &trellis::semantic_evidence::SemanticSnapshot) -> [usize; 3] {
    use trellis::semantic_evidence::Target;
    let mut calls = std::collections::BTreeMap::new();
    for binding in &published.call_bindings {
        let kind = match (&binding.resolution, &binding.declared_target) {
            (Resolution::Resolved, Some(Target::Internal { .. })) => 0,
            (Resolution::External, _) | (Resolution::Resolved, Some(Target::External { .. })) => 1,
            (Resolution::Ambiguous, _) => 2,
            _ => 3,
        };
        calls.insert(binding.call_id.clone().unwrap(), kind);
    }
    let mut counts = [0; 3];
    for kind in calls.values().filter(|kind| **kind < 3) {
        counts[*kind] += 1;
    }
    counts
}

/// #467: with real scip-typescript 0.4.0 calls published, the CLI query, MCP outgoing and
/// incoming calls, status and the methods API show the sole producer's selected bindings.
/// An explicit producer selects the same one; an unpublished or malformed one is typed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_typescript_bindings_show_in_query_mcp_status_and_methods() {
    use trellis::graph_query::BoundaryReason;
    use trellis::model::SemanticState;
    let files = ["src/lib.js", "src/main.js"];
    let (world, sources) = real_fixture_world("issue444-javascript-calls", &files);
    let main = &sources[1];
    let (pin, producer) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
    let ids = declaration_ids(&world);
    let response = world.store.evidence_response().unwrap();

    // CLI query, under the sole-published policy and with the explicit producer.
    for explicit in [None, Some(producer.as_str())] {
        let view = response
            .query_view(&view_query(&ids["caller"], explicit))
            .unwrap()
            .unwrap();
        assert_eq!(view.revision, pin);
        assert_eq!(
            view.semantic.producer_id.as_deref(),
            Some(producer.as_str())
        );
        assert_eq!(view.semantic.note, None);
        assert_eq!(view.nodes[0].provenance.semantic, SemanticState::Fresh);
        let callee = |call_id: &str| {
            let call = view.calls.iter().find(|c| c.id == call_id).unwrap();
            let range = call.callee_range.as_ref().unwrap();
            main[range.start_byte..range.end_byte].to_owned()
        };
        let mut shown: Vec<_> = view
            .semantic
            .bindings
            .iter()
            .map(|b| {
                (
                    callee(&b.call_id),
                    format!("{:?}", b.binding.resolution),
                    format!("{:?}", b.binding.dispatch),
                    b.boundary_reason,
                    b.target_id.clone(),
                )
            })
            .collect();
        shown.sort_by(|a, b| a.0.cmp(&b.0));
        // #470's owner ruling: a resolved plain call to a free function is `Direct`, so the
        // graph follows it (no boundary), as it does `new Widget(3)`, which binds the class
        // constructor and is `Constructor` (#473: scip-typescript's unspecified kind defers to
        // the native kind). The member call `w.run()` binds the method with `Dynamic`
        // dispatch (#557), so it keeps a `dispatch` boundary that shows the declaration.
        let resolved = |name: &str, dispatch: &str, boundary, target: &str| {
            (
                name.to_owned(),
                "Resolved".to_owned(),
                dispatch.to_owned(),
                boundary,
                Some(ids[target].clone()),
            )
        };
        let followed =
            |name: &str, target: &str| resolved(name, "Direct", BoundaryReason::None, target);
        assert_eq!(
            shown,
            [
                resolved("Widget", "Constructor", BoundaryReason::None, "constructor"),
                followed("helper", "helper"),
                followed("plain", "plain"),
                followed("plain", "plain"),
                followed("register", "register"),
                resolved("run", "Dynamic", BoundaryReason::Dispatch, "run"),
            ]
        );
        for binding in &view.semantic.bindings {
            assert_eq!(
                binding.binding.call_id.as_deref(),
                Some(binding.call_id.as_str())
            );
            assert_eq!(binding.freshness, Freshness::Fresh);
            let call = view.calls.iter().find(|c| c.id == binding.call_id).unwrap();
            assert_eq!(call.provenance.semantic, SemanticState::Fresh);
        }
        // A call without a binding stays syntax only.
        assert!(view.calls.iter().any(|call| {
            call.provenance.semantic == SemanticState::Unavailable
                && !view.semantic.bindings.iter().any(|b| b.call_id == call.id)
        }));
    }
    let unpublished = response
        .query_view(&view_query(&ids["caller"], Some("not-published")))
        .unwrap_err();
    assert!(
        unpublished
            .downcast_ref::<trellis::store::ProducerNotPublished>()
            .is_some(),
        "{unpublished:#}"
    );
    let malformed = view_query(&ids["caller"], Some(&"p".repeat(513)));
    assert!(
        malformed
            .validate()
            .unwrap_err()
            .to_string()
            .starts_with("invalid_argument:")
    );

    // Status and the methods API report the same selected producer.
    let published = world.store.semantic_at(pin).unwrap();
    let [internal, external, ambiguous] = expected_counts(&published);
    assert!(internal >= 3, "{internal}");
    for status in [response.status().unwrap(), world.store.status().unwrap()] {
        assert_eq!(
            status.semantic_producer_id.as_deref(),
            Some(producer.as_str())
        );
        assert_eq!(status.semantic_note, None);
        assert_eq!(status.stats.semantic_state, SemanticState::Fresh);
        assert_eq!(
            [
                status.stats.internal,
                status.stats.external,
                status.stats.ambiguous
            ],
            [internal, external, ambiguous]
        );
        assert_eq!(
            status.stats.unresolved,
            status.stats.calls - internal - external - ambiguous
        );
    }
    let methods = response
        .methods_at("src/main.js", Some(pin))
        .unwrap()
        .unwrap();
    for item in methods["items"].as_array().unwrap() {
        assert_eq!(item["symbol"]["provenance"]["semantic"], "fresh");
    }
    drop(response);

    // MCP outgoing and incoming calls.
    let mut mcp = McpSession::start(&world, 467);
    for explicit in [None, Some(&producer)] {
        let mut arguments = json!({"schemaVersion":1,"symbolId":ids["caller"]});
        if let Some(producer) = explicit {
            arguments["semanticProducerId"] = json!(producer);
        }
        let outgoing = mcp.call("trellis_outgoing_calls", arguments);
        let calls = outgoing["data"]["calls"].as_array().unwrap();
        let helper = calls.iter().find(|c| c["calleeText"] == "helper").unwrap();
        assert_eq!(helper["disposition"], "resolved");
        // #470: a resolved plain call is `Direct` and followed, so it has no boundary.
        assert_eq!(helper["boundaryReason"], "none");
        assert_eq!(helper["binding"]["dispatch"], "direct");
        assert_eq!(helper["targetId"], ids["helper"]);
        assert_eq!(helper["evidenceTier"], "semantic");
        assert_eq!(helper["freshness"], "fresh");
        assert_eq!(helper["binding"]["resolution"], "resolved");
        assert_eq!(
            helper["binding"]["declaredTarget"]["syntaxId"],
            ids["helper"]
        );
        // #528: the basis is emitted once per response and referenced by index.
        let bases = outgoing["data"]["semanticBases"].as_array().unwrap();
        assert_eq!(bases.len(), 1, "{outgoing}");
        assert_eq!(helper["semanticBasisRef"], 0);
        assert_eq!(bases[0]["ref"], 0);
        assert_eq!(bases[0]["producerId"], producer.as_str());
        assert!(helper.get("semanticBasis").is_none());
        for proof in outgoing["data"]["provenance"].as_array().unwrap() {
            assert!(proof.get("basis").is_none(), "{proof}");
            let semantic = proof["producerId"] == producer.as_str();
            assert_eq!(
                proof["basisRef"],
                if semantic { json!(0) } else { Value::Null }
            );
        }
        // Compact keeps the answer and drops the proof detail.
        let mut compact_arguments =
            json!({"schemaVersion":1,"symbolId":ids["caller"],"compact":true});
        if let Some(producer) = explicit {
            compact_arguments["semanticProducerId"] = json!(producer);
        }
        let compact = mcp.call("trellis_outgoing_calls", compact_arguments);
        for field in ["coverage", "provenance", "semanticBases"] {
            assert!(compact["data"].get(field).is_none(), "{compact}");
        }
        let compact_helper = compact["data"]["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["calleeText"] == "helper")
            .unwrap();
        // #1700: a compact call names its located target; shared values are defaults.
        assert_eq!(compact_helper["target"]["syntaxId"], ids["helper"]);
        assert_eq!(
            compact_helper
                .get("evidenceTier")
                .unwrap_or(&compact["data"]["defaults"]["evidenceTier"]),
            "semantic"
        );
        assert!(compact_helper.get("binding").is_none());
        assert_eq!(compact["warnings"], outgoing["warnings"]);
        assert_eq!(compact["partial"], outgoing["partial"]);
        // A resolved member call has unknown dispatch, so it keeps a dispatch boundary.
        let run = calls.iter().find(|c| c["calleeText"] == "run").unwrap();
        assert_eq!(run["disposition"], "resolved", "{run}");
        assert_eq!(run["boundaryReason"], "dispatch", "{run}");
        assert_eq!(run["targetId"], ids["run"], "{run}");
        // `new Widget(3)` is a resolved constructor call and is followed (#473).
        let widget = calls.iter().find(|c| c["calleeText"] == "Widget").unwrap();
        assert_eq!(widget["binding"]["dispatch"], "constructor", "{widget}");
        assert_eq!(widget["boundaryReason"], "none", "{widget}");
        assert_eq!(widget["targetId"], ids["constructor"], "{widget}");
        assert_eq!(run["binding"]["dispatch"], "dynamic", "{run}");
        let unbound = calls.iter().find(|c| c["calleeText"] == "method").unwrap();
        assert_eq!(unbound["binding"], Value::Null);
        assert_eq!(unbound["boundaryReason"], "missingEvidence");
        assert!(
            outgoing["data"]["provenance"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == helper["binding"]["provenanceId"])
        );
        assert!(
            outgoing["data"]["coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["producerId"] == producer.as_str())
        );
        assert!(
            !outgoing["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "syntaxOnly"),
            "{outgoing}"
        );
    }
    let incoming = mcp.call(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"symbolId":ids["helper"]}),
    );
    let callers = incoming["data"]["callers"].as_array().unwrap();
    assert_eq!(callers.len(), 1, "{incoming}");
    assert_eq!(callers[0]["ownerSyntaxId"], ids["caller"]);
    assert_eq!(callers[0]["targetId"], ids["helper"]);
    assert_eq!(callers[0]["disposition"], "resolved");
    assert_eq!(callers[0]["evidenceTier"], "semantic");
    assert_eq!(callers[0]["semanticBasisRef"], 0);
    // #528: describe and scopeCoverage report the imported JavaScript evidence beside the
    // native coverage, which keeps its syntax tier; other languages have no producer.
    let describe = mcp.call("trellis_workspace_describe", json!({"schemaVersion":1}));
    assert_eq!(
        describe["data"]["toolVersion"],
        trellis::mcp::catalog::TOOL_VERSION
    );
    for (scope, rows) in [
        ("describe", &describe["data"]["languages"]),
        ("incoming", &incoming["data"]["scopeCoverage"]),
    ] {
        let rows = rows.as_array().unwrap();
        let javascript = &rows[3];
        assert_eq!(javascript["language"], "javascript", "{scope}");
        assert_eq!(javascript["nativeCoverageTier"], "syntax", "{scope}");
        assert_eq!(
            javascript["semantic"]["available"], true,
            "{scope}: {javascript}"
        );
        assert_eq!(javascript["semantic"]["producerId"], producer.as_str());
        assert_eq!(javascript["semantic"]["freshness"], "fresh");
        assert!(
            javascript["semantic"]["coverage"]["selected"]
                .as_u64()
                .unwrap()
                > 0
        );
        let rust = &rows[1];
        assert_eq!(rust["semantic"]["available"], false, "{scope}");
        assert_eq!(rust["semantic"]["producerId"], Value::Null);
        assert_eq!(rust["semantic"]["freshness"], "unavailable");
        assert!(rust["semantic"]["note"].is_string());
    }
    // Find returns native declarations; with fresh JavaScript evidence selected it no
    // longer warns syntaxOnly for them.
    let found = mcp.call(
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"helper"}),
    );
    assert!(
        !found["data"]["symbols"].as_array().unwrap().is_empty(),
        "{found}"
    );
    assert!(
        !found["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "syntaxOnly"),
        "{found}"
    );
    assert_eq!(found["data"]["symbols"][0]["evidenceTier"], "syntax");
    // An explicit producer this revision does not publish, or a malformed one, is typed.
    for name in ["trellis_outgoing_calls", "trellis_incoming_calls"] {
        let failure = mcp.call(
            name,
            json!({"schemaVersion":1,"symbolId":ids["caller"],"semanticProducerId":"not-published"}),
        );
        assert_eq!(failure["error"]["code"], "not_found", "{failure}");
        let invalid = mcp.call(
            name,
            json!({"schemaVersion":1,"symbolId":ids["caller"],"semanticProducerId":""}),
        );
        assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
    }
    mcp.finish();
    assert!(!world.store.recovery_pending_for_tests());
}

/// #467 with #466's real ambiguous calls: `new Set(..)` and `Error(..)` show as ambiguous
/// bindings carrying their whole candidate union, and status counts each call once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_typescript_ambiguous_bindings_show_in_query_mcp_and_status() {
    use trellis::graph_query::BoundaryReason;
    let files = ["src/main.js"];
    let (world, _) = real_fixture_world("issue466-ambiguous-calls", &files);
    let (pin, producer) = publish_real_fixture(&world, "issue466-ambiguous-calls", &files);
    let ids = declaration_ids(&world);
    let published = world.store.semantic_at(pin).unwrap();
    let union = |call_id: &str| {
        published
            .call_bindings
            .iter()
            .find(|b| b.call_id.as_deref() == Some(call_id))
            .unwrap()
            .candidates
            .clone()
    };
    let response = world.store.evidence_response().unwrap();
    let view = response
        .query_view(&view_query(&ids["caller"], None))
        .unwrap()
        .unwrap();
    assert_eq!(
        view.semantic.producer_id.as_deref(),
        Some(producer.as_str())
    );
    let mut sizes: Vec<_> = view
        .semantic
        .bindings
        .iter()
        .filter(|b| b.boundary_reason == BoundaryReason::Ambiguous)
        .map(|b| {
            assert_eq!(b.binding.resolution, Resolution::Ambiguous);
            assert_eq!(b.target_id, None);
            assert_eq!(b.binding.candidates, union(&b.call_id));
            b.binding.candidates.len()
        })
        .collect();
    sizes.sort();
    assert_eq!(sizes, [2, 4]);
    let status = response.status().unwrap();
    assert_eq!(status.stats.ambiguous, 2);
    assert_eq!(
        [
            status.stats.internal,
            status.stats.external,
            status.stats.ambiguous
        ],
        expected_counts(&published)
    );
    drop(response);

    let mut mcp = McpSession::start(&world, 468);
    let outgoing = mcp.call(
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"symbolId":ids["caller"]}),
    );
    let ambiguous: Vec<_> = outgoing["data"]["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["disposition"] == "ambiguous")
        .collect();
    assert_eq!(ambiguous.len(), 2, "{outgoing}");
    for call in &ambiguous {
        assert_eq!(call["boundaryReason"], "ambiguous");
        assert_eq!(call["targetId"], Value::Null);
        assert_eq!(
            call["binding"]["candidates"],
            serde_json::to_value(union(call["callId"].as_str().unwrap())).unwrap()
        );
        assert!(outgoing["warnings"].as_array().unwrap().iter().any(|w| {
            w["code"] == "bindingAmbiguous" && w["provenanceId"] == call["binding"]["provenanceId"]
        }));
    }
    assert_eq!(outgoing["partial"], true);
    mcp.finish();
    assert!(!world.store.recovery_pending_for_tests());
}

/// #958: real scip-typescript 0.4.0 calls under `await`, including `await f<T>()`, which the
/// TypeScript grammar reads as a call of `await f`, count among the callee's incoming calls
/// like the plain `return f<T>()` call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_typescript_awaited_calls_count_in_incoming_calls() {
    let files = ["src/lib.ts", "src/main.ts"];
    let (world, _) = real_fixture_world("issue958-typescript-await", &files);
    publish_real_fixture_as(&world, "issue958-typescript-await", &files, "typescript");
    let ids = declaration_ids(&world);
    let mut mcp = McpSession::start(&world, 958);
    let incoming = mcp.call(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"symbolId":ids["apiFetch"]}),
    );
    let callers = incoming["data"]["callers"].as_array().unwrap();
    let mut owners: Vec<_> = callers
        .iter()
        .map(|caller| {
            assert_eq!(caller["targetId"], ids["apiFetch"], "{caller}");
            assert_eq!(caller["disposition"], "resolved", "{caller}");
            assert_eq!(caller["evidenceTier"], "semantic", "{caller}");
            caller["ownerSyntaxId"].as_str().unwrap().to_owned()
        })
        .collect();
    owners.sort();
    let mut expected = vec![
        ids["plain"].clone(),
        ids["awaited"].clone(),
        ids["awaited"].clone(),
        ids["returned"].clone(),
    ];
    expected.sort();
    assert_eq!(owners, expected, "{incoming}");
    mcp.finish();
}

/// #467: with no published producer, and then with two, every read shows syntax only and
/// says why, instead of choosing or merging producers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn none_or_multiple_producers_show_syntax_with_a_note() {
    use trellis::model::SemanticState;
    let files = ["src/lib.js", "src/main.js"];
    // One world per case: a served session's released startup may reconcile its index.
    let check = |world: &World, note: &str, session: u64, producers: usize| {
        let ids = declaration_ids(world);
        let head = world.store.index_baseline().unwrap();
        assert_eq!(
            world.store.semantic_at(head).unwrap().producers.len(),
            producers
        );
        let response = world.store.evidence_response().unwrap();
        let view = response
            .query_view(&view_query(&ids["caller"], None))
            .unwrap()
            .unwrap();
        assert_eq!(view.semantic.producer_id, None);
        assert_eq!(view.semantic.note.as_deref(), Some(note));
        assert!(view.semantic.bindings.is_empty());
        assert!(
            view.calls
                .iter()
                .all(|c| c.provenance.semantic == SemanticState::Unavailable)
        );
        let status = response.status().unwrap();
        assert_eq!(status.semantic_producer_id, None);
        assert_eq!(status.semantic_note.as_deref(), Some(note));
        assert_eq!(status.stats.semantic_state, SemanticState::Unavailable);
        assert_eq!(status.stats.internal + status.stats.ambiguous, 0);
        drop(response);
        let mut mcp = McpSession::start(world, session);
        for (name, symbol, items) in [
            ("trellis_outgoing_calls", &ids["caller"], "calls"),
            ("trellis_incoming_calls", &ids["helper"], "callers"),
        ] {
            let envelope = mcp.call(name, json!({"schemaVersion":1,"symbolId":symbol}));
            let items = envelope["data"][items].as_array().unwrap();
            assert!(!items.is_empty(), "{envelope}");
            for item in items {
                assert_eq!(item["binding"], Value::Null);
                assert_eq!(item["evidenceTier"], "syntax");
                assert_eq!(item["boundaryReason"], "missingEvidence");
            }
            assert_eq!(
                envelope["warnings"].as_array().unwrap().last().unwrap(),
                &json!({"code":"syntaxOnly","message":note,"provenanceId":null})
            );
        }
        mcp.finish();
    };
    let (none, _) = real_fixture_world("issue444-javascript-calls", &files);
    check(&none, trellis::graph_query::NO_PRODUCER_NOTE, 469, 0);
    let (multiple, _) = real_fixture_world("issue444-javascript-calls", &files);
    publish_real_fixture(&multiple, "issue444-javascript-calls", &files);
    let mut second = multiple.fixture();
    let docs = second.paths("javascript");
    second.artifact("javascript", docs);
    let descriptor = multiple.write(&second);
    drop(multiple.publish(&descriptor).unwrap());
    check(
        &multiple,
        &trellis::graph_query::multiple_producers_note("javascript"),
        470,
        2,
    );
}

// Real rust-analyzer 1.98.1 output (`rust-analyzer scip`, the profile-pinned binary) for the
// crate in `tests/fixtures/scip-rust-analyzer/workspace`. Only its Metadata unit (the absolute
// project root) was dropped; the document units are the producer's exact bytes, and
// `rust_analyzer_artifact` re-adds metadata for the test workspace. rust-analyzer writes
// `position_encoding` (field 6) in every signature `Document` and gives same-document references
// their target definition's range as `enclosing_range` (#394).
const RUST_ANALYZER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer"
);

fn rust_analyzer_world() -> World {
    world(|root| copy_tree(&Path::new(RUST_ANALYZER).join("workspace"), root))
}

fn rust_analyzer_artifact(world: &World) -> Vec<u8> {
    rust_analyzer_artifact_of(world, RUST_ANALYZER)
}

/// The version text the rust-analyzer pin names for the host's target, which is what that
/// target's binary writes in `ToolInfo.version` (#1498).
fn rust_analyzer_version() -> String {
    trellis::scip_admission::pinned_producer_by_id("rust-analyzer")
        .unwrap()
        .version
}

fn rust_analyzer_artifact_of(world: &World, fixture: &str) -> Vec<u8> {
    rust_analyzer_artifact_reporting(world, fixture, &rust_analyzer_version())
}

/// The fixture's artifact, its `ToolInfo.version` being `version`.
fn rust_analyzer_artifact_reporting(world: &World, fixture: &str, version: &str) -> Vec<u8> {
    let mut index = scip::types::Index::new();
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = format!("file://{}", world.root.display());
    metadata.text_document_encoding = protobuf::EnumOrUnknown::from_i32(1);
    let mut tool = scip::types::ToolInfo::new();
    tool.name = "rust-analyzer".into();
    tool.version = version.into();
    metadata.tool_info = Some(tool).into();
    index.metadata = Some(metadata).into();
    let mut bytes = index.write_to_bytes().unwrap();
    bytes.extend(fs::read(Path::new(fixture).join("documents.scip")).unwrap());
    bytes
}

fn rust_analyzer_batch(world: &World) -> (PathBuf, String) {
    rust_analyzer_batch_of(world, rust_analyzer_artifact(world))
}

fn rust_analyzer_batch_of(world: &World, artifact: Vec<u8>) -> (PathBuf, String) {
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    assert_eq!(docs.len(), 2);
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(ordinal, artifact);
    world.write(&fixture)
}

/// #1498: a supplied rust-analyzer batch records the pin's version, the host target's. An
/// artifact that reports the host target's text is admitted, on Linux as on the reference host.
/// Another target's text is refused, in the artifact (`tool binding`) and in the descriptor
/// (`producer profile pin`).
#[test]
fn a_rust_analyzer_batch_is_admitted_under_its_targets_pinned_version() {
    let pin = trellis::scip_admission::pinned_producer_by_id("rust-analyzer").unwrap();
    let other = pin
        .target_pins
        .iter()
        .map(|target| target.version.clone())
        .find(|version| *version != pin.version)
        .expect("another target's binary reports another text");

    let world = rust_analyzer_world();
    let descriptor = rust_analyzer_batch(&world);
    assert_eq!(
        descriptor_value(&descriptor)["producer"]["version"],
        json!(pin.version)
    );
    world.admit(&descriptor).unwrap();

    let crossed = rust_analyzer_artifact_reporting(&world, RUST_ANALYZER, &other);
    let descriptor = rust_analyzer_batch_of(&world, crossed);
    let error = expect_err(world.admit(&descriptor));
    assert_eq!(detail(&error), "tool binding", "{error:#}");

    let reporting_other = rust_analyzer_artifact_reporting(&world, RUST_ANALYZER, &other);
    let written = rust_analyzer_batch_of(&world, reporting_other);
    let descriptor = edit_descriptor(&written.0, |d| d["producer"]["version"] = json!(other));
    let error = expect_err(world.admit(&descriptor));
    assert_eq!(detail(&error), "producer profile pin", "{error:#}");
    assert!(world.stage_dirs().is_empty());
}

/// The staged publication of `descriptor` under `limits`, checked identical to the in-memory
/// oracle's under the same limits.
fn rust_analyzer_publications(
    world: &World,
    descriptor: &(PathBuf, String),
    limits: &BatchLimits,
    case: &str,
) -> SemanticPublication {
    let (mut admitted, _, _) = world
        .join_with(descriptor, limits, DestinationMutations::default())
        .unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world
        .memory_rejoin_with(descriptor, DestinationMutations::default(), limits)
        .unwrap()
        .publication;
    assert_same_publication(&staged, &memory, case);
    staged
}

/// `(document, callee spelling, resolution, dispatch)` of every call binding, sorted.
fn rust_calls(
    world: &World,
    bindings: &[trellis::semantic_evidence::CallBinding],
) -> Vec<[String; 4]> {
    let mut calls: Vec<_> = bindings
        .iter()
        .map(|binding| {
            assert!(binding.call_id.is_some());
            let anchor = &binding.join.anchor;
            let source = fs::read_to_string(world.root.join(&anchor.document.path)).unwrap();
            [
                anchor.document.path.clone(),
                source[anchor.range.start..anchor.range.end].to_owned(),
                format!("{:?}", binding.resolution),
                format!("{:?}", binding.dispatch),
            ]
        })
        .collect();
    calls.sort();
    calls
}

fn coverage_of<'p>(
    publication: &'p SemanticPublication,
    path: &str,
) -> &'p trellis::semantic_evidence::Coverage {
    publication
        .coverage
        .iter()
        .find(|row| row.document_path == path)
        .unwrap()
}

#[test]
fn real_rust_analyzer_artifact_imports_and_its_enclosing_range_references_bind_calls() {
    let documents = fs::read(Path::new(RUST_ANALYZER).join("documents.scip")).unwrap();
    let signatures: Vec<_> = scip::types::Index::parse_from_bytes(&documents)
        .unwrap()
        .documents
        .iter()
        .flat_map(|document| document.symbols.clone())
        .filter_map(|symbol| symbol.signature_documentation.into_option())
        .collect();
    assert!(!signatures.is_empty());
    assert!(
        signatures.iter().all(|signature| signature
            .special_fields
            .unknown_fields()
            .iter()
            .any(|(number, _)| number == 6)),
        "rust-analyzer writes position_encoding in every signature"
    );
    let world = rust_analyzer_world();
    let descriptor = rust_analyzer_batch(&world);
    let staged =
        rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, "real rust");
    world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap();
    assert!(
        staged
            .coverage
            .iter()
            .all(|row| row.diagnostic.as_deref() != Some("occurrence_cap_exceeded"))
    );
    // `saturating(value, value)` in util.rs, `Counter::new()` and `counter.add(..)` carry an
    // enclosing range (their target's definition) that does not enclose the reference; they
    // bind at their exact callee spans like the cross-document calls, which carry none.
    // Before #394 none of the three bound a call. The recursive `spin(value)` carries its own
    // definition's range, which encloses the reference but joins no invocation: under owner
    // ruling 4 (2026-10-30, #394) that range is absent and the exact callee span binds it.
    // Dispatch (owner rulings 2026-10-30, #470, and 2026-10-31, #557): plain and path calls of
    // free functions are direct, and so are the inherent `counter.add(..)` and `Counter::new()`.
    // External calls are unknown.
    let call = |path: &str, callee: &str, resolution: &str, dispatch: &str| {
        [path, callee, resolution, dispatch].map(str::to_owned)
    };
    assert_eq!(
        rust_calls(&world, &staged.call_bindings),
        [
            call("src/lib.rs", "add", "Resolved", "Direct"),
            call("src/lib.rs", "double", "Resolved", "Direct"),
            call("src/lib.rs", "new", "Resolved", "Direct"),
            call("src/lib.rs", "saturating", "Resolved", "Direct"),
            call("src/util.rs", "saturating", "Resolved", "Direct"),
            call("src/util.rs", "saturating_add", "External", "Unknown"),
            call("src/util.rs", "spin", "Resolved", "Direct"),
        ]
    );
    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let published = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&published, &staged);
    // An unrelated edit rejoins the stored original, field 6 included, with no failure.
    let proofs = stored_proofs(&world);
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(stored_proofs(&world), proofs);
    let head = world.store.index_baseline().unwrap();
    // The rejoined calls keep their resolution and dispatch (#470).
    assert_eq!(
        rust_calls(
            &world,
            &world.store.semantic_at(head).unwrap().call_bindings
        ),
        rust_calls(&world, &staged.call_bindings)
    );
}

/// Owner rulings 2026-10-30 (#470) and 2026-10-31 (#557) through the #40 call graph and the
/// sequence view, on the real rust-analyzer fixture: `run` -> `util::double` -> `saturating`
/// are direct path and plain calls of free functions and `Counter::new()` and
/// `counter.add(..)` are direct inherent calls, so the graph expands into them under the depth
/// and node bounds.
#[test]
fn real_rust_analyzer_direct_calls_expand_the_call_graph_and_sequence() {
    use trellis::graph_query::{BoundaryReason, FrontierReason, GraphQuery, Visit};
    let world = rust_analyzer_world();
    let descriptor = rust_analyzer_batch(&world);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(pin).unwrap().producers[0]
        .id
        .clone();
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let id_of = |name: &str| {
        let found: Vec<_> = native
            .declarations
            .iter()
            .filter(|d| d.name.as_deref() == Some(name) && d.kind == "function")
            .collect();
        assert_eq!(found.len(), 1, "{name}");
        found[0].syntax_id.clone()
    };
    let (run, double, saturating) = (id_of("run"), id_of("double"), id_of("saturating"));
    let method_of = |name: &str| {
        native
            .declarations
            .iter()
            .find(|d| d.name.as_deref() == Some(name) && d.kind == "method")
            .unwrap()
            .syntax_id
            .clone()
    };
    let (new, add) = (method_of("new"), method_of("add"));
    let graph = |depth: u64, max_nodes: u64| {
        world
            .store
            .evidence_response()
            .unwrap()
            .graph_query(
                &GraphQuery {
                    root_syntax_id: run.clone(),
                    semantic_producer_id: Some(producer.clone()),
                    depth,
                    max_nodes,
                    max_calls: 500,
                    include_external: true,
                    include_tests: true,
                    app_paths: None,
                },
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .outcome
            .expect("contract success")
    };
    let nodes = |result: &trellis::graph_query::GraphResult| {
        result
            .nodes
            .iter()
            .map(|n| (n.declaration.syntax_id.clone(), n.depth))
            .collect::<Vec<_>>()
    };
    let edge = |result: &trellis::graph_query::GraphResult, from: &str, callee: &str| {
        let found: Vec<_> = result
            .edges
            .iter()
            .filter(|e| e.from == from && e.call.spelling.as_deref() == Some(callee))
            .cloned()
            .collect();
        assert_eq!(found.len(), 1, "{callee}");
        found.into_iter().next().unwrap()
    };

    // Depth 2 follows the direct edges into `new`, `add` and `double`, then into `saturating`.
    let deep = graph(2, 150);
    assert_eq!(
        nodes(&deep),
        [
            (run.clone(), 0),
            (new.clone(), 1),
            (add.clone(), 1),
            (double.clone(), 1),
            (saturating.clone(), 2)
        ]
    );
    for (callee, from, to) in [
        ("new", &run, &new),
        ("add", &run, &add),
        ("double", &run, &double),
        ("saturating", &add, &saturating),
    ] {
        let e = edge(&deep, from, callee);
        assert_eq!(
            (e.visit, e.boundary_reason),
            (Visit::New, BoundaryReason::None)
        );
        assert_eq!((&e.from, e.to.as_ref()), (from, Some(to)));
        let binding = e.binding.unwrap();
        assert_eq!(
            binding.dispatch,
            trellis::semantic_evidence::Dispatch::Direct
        );
    }
    // The depth bound stops at `saturating`: its own call is depth frontier, not expanded.
    assert!(
        deep.frontier
            .iter()
            .any(|f| f.reason == FrontierReason::Depth && f.node_id == saturating)
    );
    assert!(deep.edges.iter().all(|e| e.from != saturating));

    // Depth 1 admits `run`'s callees and leaves `double`'s call on the depth frontier.
    let shallow = graph(1, 150);
    assert_eq!(
        nodes(&shallow),
        [
            (run.clone(), 0),
            (new.clone(), 1),
            (add.clone(), 1),
            (double.clone(), 1)
        ]
    );
    assert!(
        shallow
            .frontier
            .iter()
            .any(|f| f.reason == FrontierReason::Depth && f.node_id == double)
    );
    assert!(shallow.edges.iter().all(|e| e.from == run));

    // The node bound holds: with room for two nodes the direct call into `double` is a
    // node-limit boundary and the result is partial.
    let bounded = graph(2, 2);
    assert_eq!(nodes(&bounded), [(run.clone(), 0), (new.clone(), 1)]);
    let e = edge(&bounded, &run, "double");
    assert_eq!(
        (e.visit, e.boundary_reason, e.to),
        (Visit::Boundary, BoundaryReason::NodeLimit, None)
    );
    assert!(bounded.partial);

    // The sequence view takes the same disposition: the direct call names its target.
    let view = world.store.sequence_at(&run, pin, false).unwrap().unwrap();
    fn steps(all: &[trellis::behavior::SequenceStep]) -> Vec<&trellis::behavior::SequenceStep> {
        all.iter()
            .flat_map(|s| {
                std::iter::once(s)
                    .chain(steps(&s.children))
                    .chain(steps(&s.alternate))
            })
            .collect()
    }
    let find_all = |view: &trellis::behavior::SequenceView, label: &str| -> Vec<_> {
        steps(&view.steps)
            .into_iter()
            .filter(|s| {
                s.call_evidence.is_some()
                    && (s.label == label || s.label.ends_with(&format!("::{label}")))
            })
            .cloned()
            .collect()
    };
    let find = |view: &trellis::behavior::SequenceView, label: &str| {
        let found = find_all(view, label);
        assert_eq!(found.len(), 1, "{label}");
        found.into_iter().next().unwrap()
    };
    let evidence = |label: &str| {
        let step = find(&view, label);
        (
            step.target.clone(),
            step.call_evidence.as_ref().unwrap().boundary_reason,
        )
    };
    assert_eq!(
        evidence("double"),
        (Some(double.clone()), BoundaryReason::None)
    );
    assert_eq!(evidence("add"), (Some(add.clone()), BoundaryReason::None));
    assert_eq!(evidence("new"), (Some(new.clone()), BoundaryReason::None));

    // #522: participants come from the resolved targets, and each direct callee's own
    // body is expanded beneath its call on the callee's lane: `run` -> `add` ->
    // `saturating`, whose `saturating_add` is a standard-library call and so incidental.
    assert_eq!(
        view.semantic.tier,
        trellis::behavior::EvidenceTier::Semantic
    );
    assert_eq!(
        view.semantic.producer_id.as_deref(),
        Some(producer.as_str())
    );
    let lanes: Vec<_> = view.participants.iter().map(|p| p.id.clone()).collect();
    assert_eq!(
        lanes,
        [
            run.clone(),
            new.clone(),
            add.clone(),
            saturating.clone(),
            double.clone()
        ]
    );
    let into_add = find(&view, "add");
    assert!(into_add.lane.is_none());
    let into_saturating = find_all(&view, "saturating")
        .into_iter()
        .find(|s| s.lane.as_deref() == Some(add.as_str()))
        .unwrap();
    assert_eq!(into_saturating.target.as_deref(), Some(saturating.as_str()));
    assert!(into_add.children.iter().any(|s| s.id == into_saturating.id));
    let std_call = find(&view, "saturating_add");
    assert_eq!(std_call.lane.as_deref(), Some(saturating.as_str()));
    let std_evidence = std_call.call_evidence.as_ref().unwrap();
    assert_eq!(std_evidence.boundary_reason, BoundaryReason::External);
    assert_eq!(
        std_evidence
            .semantic_basis
            .as_ref()
            .map(|b| b.producer_id.as_str()),
        Some("rust-analyzer")
    );
    assert!(std_call.hidden);
    assert_eq!((view.hidden_steps, view.incidental_steps), (1, 1));
    // Show all keeps the same evidence but hides nothing.
    let all = world.store.sequence_at(&run, pin, true).unwrap().unwrap();
    assert!(!find(&all, "saturating_add").hidden);
    assert_eq!((all.hidden_steps, all.incidental_steps), (0, 1));

    // A recursive call names its own lane but is never re-entered.
    let spin = id_of("spin");
    let recursive = world.store.sequence_at(&spin, pin, false).unwrap().unwrap();
    let call = find(&recursive, "spin");
    assert_eq!(call.target.as_deref(), Some(spin.as_str()));
    assert!(call.children.is_empty());
}

/// #977 (owner ruling 2026-11-13): a Python call graph expands past its root. A plain call to
/// a free function (`helper`, `audit`) and a module-attribute call to one (`lib.register`) are
/// direct and calling a class (`Record`) is constructor, so each is followed; a member call
/// to a method (`record.save()`) is dynamic and keeps a `dispatch` boundary showing it.
#[test]
fn python_direct_and_constructor_calls_expand_the_call_graph() {
    use trellis::graph_query::{BoundaryReason, GraphQuery, Visit};
    use trellis::semantic_evidence::Dispatch;
    let lib = "def register(key):\n    return audit(key)\n\n\ndef audit(key):\n    return key\n";
    let main = "from app import lib\n\n\nclass Record:\n    def __init__(self, key):\n        self.key = key\n\n    def save(self):\n        return self.key\n\n\ndef helper(key):\n    return lib.register(key)\n\n\ndef run(key):\n    record = Record(helper(key))\n    record.save()\n    return record\n";
    let world = world(|root| {
        write_files(
            root,
            &[
                ("app/__init__.py", ""),
                ("app/lib.py", lib),
                ("app/main.py", main),
            ],
        )
    });
    let symbol =
        |module: &str, name: &str| format!("scip-python python app 0 `app.{module}`/{name}");
    let (register, audit) = (symbol("lib", "register()."), symbol("lib", "audit()."));
    let (record, save, helper) = (
        symbol("main", "Record#"),
        symbol("main", "Record#save()."),
        symbol("main", "helper()."),
    );
    let mut lib_doc = DocSpec::new("app/lib.py");
    for (needle, nth, symbol, roles) in [
        ("register", 0, &register, 1),
        ("audit", 1, &audit, 1),
        ("audit", 0, &audit, 0),
    ] {
        lib_doc = occ_at(lib_doc, lib, (needle, nth), None, symbol, roles);
    }
    let lib_doc = lib_doc.symbol(&register, 17, &[]).symbol(&audit, 17, &[]);
    let mut main_doc = DocSpec::new("app/main.py");
    for (needle, nth, symbol, roles) in [
        ("Record", 0, &record, 1),
        ("save", 0, &save, 1),
        ("helper", 0, &helper, 1),
        ("register", 0, &register, 0),
        ("Record", 1, &record, 0),
        ("helper", 1, &helper, 0),
        ("save", 1, &save, 0),
    ] {
        main_doc = occ_at(main_doc, main, (needle, nth), None, symbol, roles);
    }
    let main_doc = main_doc
        .symbol(&record, 7, &[])
        .symbol(&save, 26, &[])
        .symbol(&helper, 17, &[]);
    let mut fixture = world.fixture().reference("pyrefly");
    fixture.artifact("python", vec![lib_doc, main_doc]);
    let descriptor = world.write(&fixture);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(pin).unwrap().producers[0]
        .id
        .clone();
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let id_of = |name: &str| {
        let found: Vec<_> = native
            .declarations
            .iter()
            .filter(|d| d.name.as_deref() == Some(name))
            .collect();
        assert_eq!(found.len(), 1, "{name}");
        found[0].syntax_id.clone()
    };
    let [run, record, save, helper, register, audit] =
        ["run", "Record", "save", "helper", "register", "audit"].map(id_of);
    let graph = world
        .store
        .evidence_response()
        .unwrap()
        .graph_query(
            &GraphQuery {
                root_syntax_id: run.clone(),
                semantic_producer_id: Some(producer),
                depth: 3,
                max_nodes: 150,
                max_calls: 500,
                include_external: true,
                include_tests: true,
                app_paths: None,
            },
            None,
            &mut || Ok(()),
        )
        .unwrap()
        .outcome
        .expect("contract success");
    let edge = |from: &str, callee: &str| {
        let found: Vec<_> = graph
            .edges
            .iter()
            .filter(|e| e.from == from && e.call.spelling.as_deref() == Some(callee))
            .collect();
        assert_eq!(found.len(), 1, "{callee}");
        let e = found[0];
        (
            e.visit,
            e.boundary_reason,
            e.to.clone(),
            e.binding.as_ref().map(|b| b.dispatch),
        )
    };
    let followed = |to: &str, dispatch| {
        (
            Visit::New,
            BoundaryReason::None,
            Some(to.to_owned()),
            Some(dispatch),
        )
    };
    assert_eq!(
        edge(&run, "Record"),
        followed(&record, Dispatch::Constructor)
    );
    assert_eq!(edge(&run, "helper"), followed(&helper, Dispatch::Direct));
    assert_eq!(
        edge(&helper, "register"),
        followed(&register, Dispatch::Direct)
    );
    assert_eq!(edge(&register, "audit"), followed(&audit, Dispatch::Direct));
    assert_eq!(
        edge(&run, "save"),
        (
            Visit::Boundary,
            BoundaryReason::Dispatch,
            Some(save.clone()),
            Some(Dispatch::Dynamic)
        )
    );
    let depth_of = |id: &str| {
        graph
            .nodes
            .iter()
            .find(|n| n.declaration.syntax_id == id)
            .map(|n| n.depth)
    };
    assert_eq!(depth_of(&audit), Some(3));
}

// Real rust-analyzer 1.98.1 output for `tests/fixtures/scip-rust-analyzer-dispatch/workspace`,
// Metadata unit dropped as for `RUST_ANALYZER`: inherent, trait and trait-impl methods, a
// trait object, a type parameter and a macro argument (#557).
const RUST_ANALYZER_DISPATCH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-dispatch"
);

fn rust_dispatch_batch(world: &World) -> (PathBuf, String) {
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    assert_eq!(docs.len(), 2);
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(
        ordinal,
        rust_analyzer_artifact_of(world, RUST_ANALYZER_DISPATCH),
    );
    world.write(&fixture)
}

fn dispatch_declaration(world: &World, name: &str, ancestor: Option<&str>) -> String {
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let found: Vec<_> = native
        .declarations
        .iter()
        .filter(|d| {
            d.name.as_deref() == Some(name)
                && ancestor.is_none_or(|ancestor| {
                    d.ancestors.last().and_then(|a| a.name.as_deref()) == Some(ancestor)
                })
        })
        .collect();
    assert_eq!(found.len(), 1, "{name}");
    found[0].syntax_id.clone()
}

const RUST_ANALYZER_PARTIAL_CALLS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-partial-calls"
);

const RUST_ANALYZER_REFERENCE_GAP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-reference-gap"
);

fn pinned_rust_reference_world() -> (World, (PathBuf, String)) {
    let world = world(|root| {
        copy_tree(
            &Path::new(RUST_ANALYZER_REFERENCE_GAP).join("workspace"),
            root,
        );
        fs::write(
            root.join("other.js"),
            "function unrelated() { return 0; }\n",
        )
        .unwrap();
    });
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(
        ordinal,
        rust_analyzer_artifact_of(&world, RUST_ANALYZER_REFERENCE_GAP),
    );
    let descriptor = world.write(&fixture);
    (world, descriptor)
}

#[test]
fn omitted_native_reference_blocks_only_the_intersected_region() {
    use trellis::native_evidence::{Artifact, MeasurementGap, MeasurementKind, Range};

    let zero_use = Range { start: 0, end: 1 };
    let crossing = Range { start: 17, end: 23 };
    let add_gaps = |artifact: &mut Artifact| {
        let family = artifact
            .capability_reports
            .iter_mut()
            .find(|report| report.document.path == "src/A.js")
            .unwrap()
            .families
            .iter_mut()
            .find(|family| family.kind == MeasurementKind::Reference)
            .unwrap();
        assert!(family.gaps.is_empty());
        family.gaps.extend(
            [zero_use.clone(), crossing.clone()]
                .into_iter()
                .map(|range| MeasurementGap {
                    range,
                    diagnostic: "synthetic_reference_gap".into(),
                }),
        );
    };
    let state = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    write_files(
        &root,
        &[
            ("src/A.js", DEFINITIONS_A),
            ("src/B.js", DEFINITIONS_B),
            ("unrelated.rs", "fn unrelated() {}\n"),
        ],
    );
    let world = world_over(state, temp, root, false, add_gaps);
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    let (prior, first, _) = world.publish(&descriptor).unwrap();
    drop(first);
    let source = world
        .store
        .retained_native_snapshot_at(prior)
        .unwrap()
        .0
        .revision
        .documents
        .into_iter()
        .find(|doc| doc.key.path == "src/A.js")
        .unwrap()
        .key;
    let selected = world.store.semantic_at(prior).unwrap();
    let reference = |references: &[trellis::semantic_evidence::Reference]| {
        references
            .iter()
            .any(|row| row.document == source && row.range == (Range { start: 16, end: 22 }))
    };
    assert!(
        reference(&selected.references),
        "the crossing claim must join natively"
    );
    let original = world
        .store
        .producer_reference_evidence_for_tests(prior, "scip-typescript")
        .unwrap();
    assert_eq!(
        original
            .regions
            .iter()
            .map(|row| &row.range)
            .collect::<Vec<_>>(),
        [&zero_use, &crossing],
    );

    fs::write(
        world.root.join("unrelated.rs"),
        "fn unrelated() { let _ = 1; }\n",
    )
    .unwrap();
    let (graph, mut measured, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    add_gaps(&mut measured);
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_native(&graph, &capture, &measured, &leader, prior, &world.cancel)
        .unwrap();
    drop(leader);
    let mutation = DestinationMutations {
        renamed_b_target: true,
        ..Default::default()
    };
    let (mut admitted, _, _) = world
        .join_with(&descriptor, &BatchLimits::PRODUCTION, mutation)
        .unwrap();
    let (staged, staged_evidence) =
        testing::staged_publication_with_references(&mut admitted).unwrap();
    let (full, full_evidence) = world
        .memory_rejoin_with_references(
            &descriptor,
            mutation,
            &BatchLimits::PRODUCTION,
            &[source.clone()].into(),
        )
        .unwrap();
    assert!(
        !reference(&staged.references),
        "the staged endpoint is unproved"
    );
    assert!(
        !reference(&full.publication.references),
        "the FULL endpoint is unproved"
    );
    for (label, evidence) in [("staged", staged_evidence), ("FULL", full_evidence)] {
        assert_eq!(
            evidence
                .regions
                .iter()
                .map(|row| &row.range)
                .collect::<Vec<_>>(),
            [&zero_use],
            "{label}: final native omission must block only the intersected region",
        );
    }
}

/// Producer-reference admission's lookup steps over one document with `uses` functions,
/// each holding a `reference` gap around a use of `target` and followed by a use outside any
/// gap, and the producer references the join recovered.
fn gap_dense_admission(
    uses: usize,
) -> (u64, trellis::semantic_evidence::ProducerReferenceEvidence) {
    use trellis::native_evidence::{Artifact, MeasurementGap, MeasurementKind, Range};

    let lines: Vec<String> = (0..uses)
        .map(|index| format!("function f{index}(){{ /* target */ }} // target\n"))
        .collect();
    let source = lines.concat();
    let mut gaps = Vec::new();
    let mut doc = DocSpec::new("src/A.js");
    let mut offset = 0;
    for (line, text) in lines.iter().enumerate() {
        let comment = text.find("/* target */").unwrap();
        gaps.push(Range {
            start: offset + comment,
            end: offset + comment + "/* target */".len(),
        });
        let inside = (comment + 3) as i32;
        let outside = text.rfind("target").unwrap() as i32;
        doc = doc
            .occurrence(&[line as i32, inside, inside + 6], &[], "pkg target.", 0)
            .occurrence(&[line as i32, outside, outside + 6], &[], "pkg target.", 0);
        offset += text.len();
    }
    let add_gaps = |artifact: &mut Artifact| {
        let family = artifact
            .capability_reports
            .iter_mut()
            .find(|report| report.document.path == "src/A.js")
            .unwrap()
            .families
            .iter_mut()
            .find(|family| family.kind == MeasurementKind::Reference)
            .unwrap();
        family.gaps.extend(gaps.iter().map(|range| MeasurementGap {
            range: range.clone(),
            diagnostic: "synthetic_reference_gap".into(),
        }));
    };
    let state = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    write_files(&root, &[("src/A.js", &source), ("src/B.js", DEFINITIONS_B)]);
    let world = world_over(state, temp, root, false, add_gaps);
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![doc, definitions_docs().1]);
    let descriptor = world.write(&fixture);
    let mut counters = BatchCounters::default();
    let mut admitted = world
        .stage(&descriptor, &BatchLimits::PRODUCTION, &mut counters)
        .unwrap();
    let mut budget = LookupBudget::new(&BatchLimits::PRODUCTION);
    join_staged(
        &mut admitted,
        &world.store,
        world.store.index_baseline().unwrap(),
        &BatchLimits::PRODUCTION,
        &mut budget,
        &mut counters,
        DestinationMutations::default(),
        &world.cancel,
    )
    .unwrap();
    let (_, evidence) = testing::staged_publication_with_references(&mut admitted).unwrap();
    (budget.used(), evidence)
}

/// #1721: eligibility and settlement index a document's gaps and declarations once, so
/// admission work grows with gaps plus uses, not their product. Scanning every gap per use
/// and every declaration per recovered reference made this repository's rust-analyzer import
/// exceed the production lookup budget.
#[test]
fn producer_reference_admission_work_grows_linearly_with_gaps_and_uses() {
    let (small, small_evidence) = gap_dense_admission(64);
    let (large, large_evidence) = gap_dense_admission(512);
    for (uses, evidence) in [(64, &small_evidence), (512, &large_evidence)] {
        assert_eq!(evidence.references.len(), uses);
        assert!(
            evidence
                .references
                .iter()
                .all(|row| row.owner_syntax_id.is_some()),
            "every recovered use has its function as owner"
        );
    }
    // Eight times the gaps, uses and declarations: linear work is about eight times as
    // much, while a scan per use or per reference is about sixty-four times.
    assert!(
        large <= 12 * small,
        "lookup steps grew from {small} to {large} for 8x the input"
    );
}

#[test]
fn pinned_rust_reference_stage_and_selected_payload_agree() {
    let (world, descriptor) = pinned_rust_reference_world();
    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    admitted.stage_mut().release_connection();
    let (publication, staged) =
        trellis::semantic_batch::testing::staged_publication_with_references(&mut admitted)
            .unwrap();
    assert_eq!(staged.references.len(), 1);
    assert!(
        !staged.regions.is_empty(),
        "zero-use reference region must still supply proof"
    );
    assert_eq!(
        world
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap(),
        staged
    );
    let reference = &staged.references[0];
    let proof = publication
        .provenance
        .iter()
        .find(|p| p.id == reference.provenance_id)
        .unwrap();
    assert_eq!(proof.derived_from.as_ref(), Some(&reference.derived_from));
    assert_eq!(
        proof.freshness,
        trellis::semantic_evidence::Freshness::Fresh
    );
    assert_eq!(
        publication
            .call_bindings
            .iter()
            .filter(|row| row.call_id.is_some())
            .count(),
        1
    );
    let report = world
        .store
        .semantic_batch_report_at(pin, &descriptor.1)
        .unwrap()
        .unwrap();
    assert!(report["languages"][0]["matched"].as_u64().unwrap() > 0);
    assert!(report["languages"][0]["unsupported"].as_u64().unwrap() > 0);
}

#[test]
fn retained_reference_continuations_publish_facts_proofs_and_tallies() {
    let (world, descriptor) = pinned_rust_reference_world();
    let (captured, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let evidence_at = |pin| {
        world
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
    };
    let tally_at_head = || -> Value {
        let tally: String = world.db().query_row(
            "SELECT p.tally FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id \
             WHERE c.revision_id=?1 AND c.producer_id='rust-analyzer' AND c.path='src/lib.rs'",
            [world.head_key()],
            |row| row.get(0),
        ).unwrap();
        serde_json::from_str(&tally).unwrap()
    };
    let initial = evidence_at(captured);
    assert_eq!(initial.references.len(), 1);
    assert!(!initial.regions.is_empty());
    let initial_tally = tally_at_head();
    let assert_settled = || {
        let pin = world.store.index_baseline().unwrap();
        let revision: String = world
            .db()
            .query_row(
                "SELECT native_revision_id FROM native_revisions WHERE id=?1",
                [world.head_key()],
                |row| row.get(0),
            )
            .unwrap();
        let mut expected = initial.clone();
        let publication = world.store.semantic_at(pin).unwrap();
        for fact in &mut expected.references {
            fact.revision_id.clone_from(&revision);
            let proof = publication
                .provenance
                .iter()
                .find(|p| p.derived_from.as_ref() == Some(&fact.derived_from))
                .expect("rejoined reference provenance closes over the original occurrence");
            assert_eq!(proof.document, fact.document);
            assert_eq!(proof.revision_id, revision);
            assert_eq!(proof.freshness, Freshness::Fresh);
            fact.provenance_id.clone_from(&proof.id);
        }
        for proof in &mut expected.regions {
            proof.revision_id.clone_from(&revision);
        }
        assert_eq!(evidence_at(pin), expected);
        assert_eq!(tally_at_head(), initial_tally);
    };

    // Only a non-producer document changes. The source and the producer's basis are
    // still current, but the destination revision and its provenance IDs differ.
    let counts = world._state.path().join("reference-work.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    world
        .store
        .update_semantic_test_hooks_for_tests(|hooks| hooks.force_full_rejoin = true);
    fs::write(
        world.root.join("other.js"),
        "function unrelated() { return 1; }\n",
    )
    .unwrap();
    world.republish_with_rejoin();
    let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
    assert_eq!(work["witnessedRejoins"], 0, "{work}");
    assert!(work["originalRawDecodes"].as_u64().unwrap() > 0, "{work}");
    assert_settled();

    world
        .store
        .update_semantic_test_hooks_for_tests(|hooks| hooks.force_full_rejoin = false);
    let work = local_edit(
        &world,
        "other.js",
        "function unrelated() { return 2; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(work["fullFallbacks"], 0, "{work}");
    assert!(work["currentTargetRows"].as_u64().unwrap() > 0, "{work}");
    assert!(
        !work["publishedCopies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|doc| doc["path"] == "src/lib.rs")
    );
    assert_settled();

    world.store.update_semantic_test_hooks_for_tests(|hooks| {
        hooks.witness_join_limits = Some(r#"{"unit_expansion_bytes":1024}"#.into())
    });
    let work = local_edit(
        &world,
        "other.js",
        "function unrelated() { return 3; }\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 0, "{work}");
    assert_eq!(work["fullFallbacks"], 1, "{work}");
    assert_settled();
}

#[test]
fn retained_reference_payload_rolls_back_after_settlement() {
    use trellis::store::SemanticPublicationStage;

    let (world, descriptor) = pinned_rust_reference_world();
    let (prior, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let evidence = |pin| {
        world
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
    };
    let before = evidence(prior);
    assert!(!before.references.is_empty() && !before.regions.is_empty());
    fs::write(
        world.root.join("other.js"),
        "function unrelated() { return 4; }\n",
    )
    .unwrap();
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let native = world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);

    let counts = || {
        [
            world.count("SELECT count(*) FROM semantic_producer_references"),
            world.count("SELECT count(*) FROM semantic_reference_regions"),
            world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL"),
        ]
    };
    let original_counts = counts();
    let next = format!(
        "pin:v1:{}:{}",
        native.index_generation,
        native.index_revision + 1
    );
    let observed = Arc::new(AtomicBool::new(false));
    let staged = observed.clone();
    let cancel = world.cancel.clone();
    world.store.set_semantic_publication_observer_for_tests(move |stage, db| {
        if stage == SemanticPublicationStage::AfterDocument {
            let selected: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id \
                 JOIN semantic_producer_references f ON f.payload_id=p.payload_id \
                 JOIN semantic_reference_regions r ON r.payload_id=p.payload_id \
                 WHERE c.revision_id=?1 AND p.tally IS NOT NULL)",
                [&next], |row| row.get(0),
            ).unwrap();
            if selected {
                staged.store(true, std::sync::atomic::Ordering::Release);
                cancel.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    });
    let result = world.store.catch_up_semantic_for_tests(&world.cancel);
    assert!(
        observed.load(std::sync::atomic::Ordering::Acquire),
        "test did not reach positive S publication"
    );
    assert!(result.is_err());
    world
        .cancel
        .store(false, std::sync::atomic::Ordering::Release);
    assert_eq!(world.store.index_baseline().unwrap(), native);
    assert_eq!(evidence(prior), before);
    assert_eq!(counts(), original_counts);
    let retried = world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    assert_eq!(evidence(retried).references.len(), 1);
    assert_eq!(evidence(retried).regions.len(), before.regions.len());
}

#[test]
fn producer_reference_closure_rejects_a_different_raw_digest() {
    let (world, descriptor) = pinned_rust_reference_world();
    let (prior, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let selected = world
        .store
        .producer_reference_evidence_for_tests(prior, "rust-analyzer")
        .unwrap();
    assert_eq!(selected.references.len(), 1);
    testing::before_join_closure(|db| {
        let changed = db
            .execute(
                "UPDATE out_producer_references \
                 SET body=json_set(body,'$.derivedFrom.factDigest',?1)",
                ["0".repeat(64)],
            )
            .unwrap();
        assert_eq!(changed, 1);
    });
    let error = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .err()
        .expect("the changed digest must invalidate the staged replacement");
    assert!(
        format!("{error:#}").contains("producer reference without its unique raw occurrence"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), prior);
    assert_eq!(
        world
            .store
            .producer_reference_evidence_for_tests(prior, "rust-analyzer")
            .unwrap(),
        selected
    );
}

#[test]
fn producer_reference_closure_rejects_a_different_settled_span() {
    let (world, descriptor) = pinned_rust_reference_world();
    let (prior, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let selected = world
        .store
        .producer_reference_evidence_for_tests(prior, "rust-analyzer")
        .unwrap();
    assert_eq!(selected.references.len(), 1);
    let tallies = world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL");
    testing::before_join_closure(|db| {
        assert_eq!(
            db.execute(
                "UPDATE out_producer_references SET body=json_set(body,'$.range.end',\
                 json_extract(body,'$.range.end')-1)",
                [],
            )
            .unwrap(),
            1,
        );
    });
    let error = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .err()
        .expect("a raw proof does not authorize a different span");
    assert!(
        format!("{error:#}").contains("reference output differs from authenticated settlement"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), prior);
    assert_eq!(
        world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL"),
        tallies
    );
    assert_eq!(
        world
            .store
            .producer_reference_evidence_for_tests(prior, "rust-analyzer")
            .unwrap(),
        selected
    );
}

#[test]
fn producer_reference_closure_rejects_a_different_endpoint_or_region_basis() {
    let (world, descriptor) = pinned_rust_reference_world();
    let (prior, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let evidence = || {
        world
            .store
            .producer_reference_evidence_for_tests(prior, "rust-analyzer")
            .unwrap()
    };
    let selected = evidence();
    assert_eq!(selected.references.len(), 1);
    assert!(!selected.regions.is_empty());
    let wrong_target = declaration_in(&world, "caller", "src/lib.rs");
    assert_ne!(selected.references[0].target_syntax_id, wrong_target);
    for sql in [
        "UPDATE out_producer_references SET body=json_set(body,'$.targetSyntaxId',?1)",
        "UPDATE out_reference_regions SET body=json_set(body,'$.range.end', \
         json_extract(body,'$.range.end')+1)",
        "UPDATE out_reference_regions SET body=json_set(body,'$.basis.dependencyHash', \
         lower(hex(zeroblob(32))))",
    ] {
        let wrong_target = wrong_target.clone();
        testing::before_join_closure(move |db| {
            let mut update = db.prepare(sql).unwrap();
            let changed = if update.parameter_count() == 1 {
                update.execute([wrong_target])
            } else {
                update.execute([])
            };
            assert!(changed.unwrap() > 0);
        });
        let error = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .err()
            .expect("the edit must fail closure");
        assert!(
            format!("{error:#}")
                .contains("index_failed: reference output differs from authenticated settlement"),
            "{error:#}"
        );
        assert_eq!(world.store.index_baseline().unwrap(), prior);
        assert_eq!(evidence(), selected);
    }
}

#[test]
fn skip_only_reference_tally_cannot_change_at_seal_or_publication() {
    let (world, original) = pinned_rust_reference_world();
    let prior = world.publish(&original).unwrap().0;
    let evidence = || {
        world
            .store
            .producer_reference_evidence_for_tests(prior, "rust-analyzer")
            .unwrap()
    };
    let selected = evidence();
    assert_eq!(selected.references.len(), 1);
    let tallies = || world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL");
    let before = tallies();

    // The replacement is synthetic: an unbound use in each opaque native
    // region (the macro definition and invocation), so neither earns credit.
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact(
        "rust",
        vec![
            DocSpec::new("src/lib.rs")
                .occurrence(&[0, 13, 24], &[], "local 1", 0)
                .occurrence(&[3, 17, 23], &[], "local 2", 0),
        ],
    );
    let replacement = world.write(&fixture);
    let join = || {
        world.join_with(
            &replacement,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
    };
    let change_tally = |db: &rusqlite::Connection| {
        for table in ["out_producer_references", "out_reference_regions"] {
            assert_eq!(
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap(),
                0,
                "{table}"
            );
        }
        let unsupported: i64 = db
            .query_row(
                "SELECT json_extract(record,'$.counts[4]') FROM out_settlements WHERE path='src/lib.rs'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unsupported, 2, "both located uses must be accounted for");
        assert_eq!(
            db.execute(
                "UPDATE out_settlements SET record=json_set(record,'$.counts[2]', \
                 json_extract(record,'$.counts[2]')+1) WHERE path='src/lib.rs'",
                [],
            )
            .unwrap(),
            1
        );
    };
    testing::before_join_closure(change_tally);
    let error = join()
        .err()
        .expect("altered skip-only tally must fail seal");
    assert!(
        format!("{error:#}")
            .contains("index_failed: reference output differs from authenticated settlement"),
        "{error:#}"
    );
    let (mut admitted, joined, _) = join().unwrap();
    change_tally(admitted.stage_mut().conn().unwrap());
    admitted.stage_mut().release_connection();
    let leader = world.store.publication_for_tests().unwrap();
    let error = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), prior, &leader, &world.cancel)
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("reference output differs from authenticated settlement"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), prior);
    assert_eq!(tallies(), before);
    assert_eq!(evidence(), selected);
}

#[test]
fn ineligible_reference_gap_tally_cannot_change_at_seal_or_publication() {
    use trellis::{
        native_evidence::MeasurementKind,
        semantic_evidence::{Coverage, CoverageState},
    };

    const PATH: &str = "src/lib.rs";
    const CHECK: &str = "index_failed: reference output differs from authenticated settlement";
    let assert_rejected = |error: anyhow::Error, case: &str| {
        let typed = testing::semantic_import_stored_failure(&error);
        assert_eq!(
            typed.split(':').next(),
            Some("index_failed"),
            "{case}: {error:#}"
        );
        assert!(format!("{error:#}").contains(CHECK), "{case}: {error:#}");
    };
    let change_tally = |db: &rusqlite::Connection| {
        assert_eq!(
            db.execute(
                "UPDATE out_settlements SET record=json_set(record,'$.counts[2]', \
                 json_extract(record,'$.counts[2]')+1) WHERE path=?1",
                [PATH],
            )
            .unwrap(),
            1
        );
    };

    for (state, diagnostic, range) in [
        (CoverageState::Partial, "invalid_range", [1, 7, 7]),
        (
            CoverageState::Failed,
            "unmeasurable_source_anchor",
            [1, 7, 13],
        ),
    ] {
        let capped = state == CoverageState::Partial;
        let (world, original) = pinned_rust_reference_world();
        let original_pin = world.publish(&original).unwrap().0;
        let evidence = || {
            world
                .store
                .producer_reference_evidence_for_tests(original_pin, "rust-analyzer")
                .unwrap()
        };
        let original_evidence = evidence();
        assert_eq!(original_evidence.references.len(), 1);
        let mut fixture = world.fixture().reference("rust-analyzer");
        fixture.artifact(
            "rust",
            vec![DocSpec::new(PATH).occurrence(&range, &[], "pkg target().", 1)],
        );
        let replacement = world.write(&fixture);
        if !capped {
            // The retained capture still has the old source association. The selected
            // file changes bytes but keeps its measured macro reference gaps.
            let path = world.root.join(PATH);
            let original_source = fs::read_to_string(&path).unwrap();
            fs::write(path, format!("{original_source}\n// changed source\n")).unwrap();
            world.republish();
        }
        let prior = world.store.index_baseline().unwrap();
        let (native, _) = world.store.retained_native_snapshot_at(prior).unwrap();
        assert!(native.capability_reports.iter().any(|report| {
            report.document.path == PATH
                && report.families.iter().any(|family| {
                    family.kind == MeasurementKind::Reference && !family.gaps.is_empty()
                })
        }));
        let selected_tallies = || {
            world
                .db()
                .prepare(
                    "SELECT c.revision_id,c.tuple_id,p.tally FROM semantic_coverage c \
                     LEFT JOIN semantic_payloads p ON p.payload_id=c.payload_id \
                     WHERE c.producer_id='rust-analyzer' AND c.selected=1 \
                     ORDER BY c.revision_id,c.tuple_id",
                )
                .unwrap()
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let tallies = selected_tallies();
        assert!(tallies.iter().any(|(_, _, tally)| tally.is_some()));
        let tally_count =
            || world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL");
        let payloads = tally_count();
        let unchanged = || {
            assert_eq!(world.store.index_baseline().unwrap(), prior);
            assert_eq!(selected_tallies(), tallies);
            assert_eq!(tally_count(), payloads);
            assert_eq!(evidence(), original_evidence);
        };
        let check_coverage = |coverage: &Coverage| {
            assert!(coverage.requested && coverage.selected);
            assert_eq!(coverage.state, state);
            assert_eq!(coverage.diagnostic.as_deref(), Some(diagnostic));
            assert!(coverage.observed_roles.is_empty());
            assert_eq!(coverage.reasons.as_ref().is_some_and(|r| r.capped), capped);
        };
        let limits = &BatchLimits::PRODUCTION;
        let join = |mode| {
            if mode == "continued" {
                let mut admitted = world.admit(&replacement)?;
                let joined = testing::continue_staged_join(
                    &mut admitted,
                    &world.store,
                    limits,
                    &world.cancel,
                )?;
                return Ok((admitted, joined));
            }
            testing::separate_settlement(mode == "separate");
            let result = world.join_with(&replacement, limits, DestinationMutations::default());
            testing::separate_settlement(false);
            result.map(|(admitted, joined, _)| (admitted, joined))
        };
        let publish = |admitted: &mut AdmittedBatch,
                       joined: &trellis::semantic_batch::JoinedBatch| {
            let leader = world.store.publication_for_tests().unwrap();
            world.store.publish_semantic_batch(
                joined,
                admitted.stage_mut(),
                prior,
                &leader,
                &world.cancel,
            )
        };
        for mode in ["fused", "separate", "continued"] {
            // Source-association drift requires distinct pins, so it cannot use the fused walk.
            if mode == "fused" && !capped {
                continue;
            }
            let case = format!("{diagnostic}, {mode}");
            testing::before_join_closure(change_tally);
            let error = join(mode)
                .err()
                .unwrap_or_else(|| panic!("{case}: altered tally sealed"));
            assert_rejected(error, &case);
            unchanged();

            let (mut admitted, joined) =
                join(mode).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            let (publication, references) =
                testing::staged_publication_with_references(&mut admitted).unwrap();
            let coverage = publication
                .coverage
                .iter()
                .find(|row| row.document_path == PATH)
                .unwrap();
            check_coverage(coverage);
            assert!(references.references.is_empty());
            assert!(references.regions.is_empty());
            change_tally(admitted.stage_mut().conn().unwrap());
            admitted.stage_mut().release_connection();
            assert_rejected(publish(&mut admitted, &joined).unwrap_err(), &case);
            unchanged();
        }

        let (mut admitted, joined) = join("continued").unwrap();
        let pin = publish(&mut admitted, &joined).unwrap();
        let publication = world.store.semantic_at(pin).unwrap();
        check_coverage(
            publication
                .coverage
                .iter()
                .find(|row| row.document_path == PATH)
                .unwrap(),
        );
    }
}

#[test]
fn producer_region_changed_after_seal_cannot_be_selected() {
    let (world, descriptor) = pinned_rust_reference_world();
    let prior = world.publish(&descriptor).unwrap().0;
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    assert!(admitted.stage_mut().conn().unwrap().execute(
        "UPDATE out_reference_regions SET body=json_set(body,'$.range.end',json_extract(body,'$.range.end')+1)", [],
    ).unwrap() > 0);
    admitted.stage_mut().release_connection();
    let leader = world.store.publication_for_tests().unwrap();
    let tally = world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL");
    let error = world
        .store
        .publish_semantic_batch(&joined, admitted.stage_mut(), prior, &leader, &world.cancel)
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("reference output differs from authenticated settlement"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), prior);
    assert_eq!(
        world.count("SELECT count(*) FROM semantic_payloads WHERE tally IS NOT NULL"),
        tally
    );
    assert_eq!(
        world
            .store
            .producer_reference_evidence_for_tests(prior, "rust-analyzer")
            .unwrap()
            .references
            .len(),
        1
    );
}

#[test]
fn producer_reference_dependency_change_keeps_the_historical_proof() {
    let (world, descriptor) = pinned_rust_reference_world();
    let prior = world.publish(&descriptor).unwrap().0;
    let evidence_at = |pin| {
        world
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
    };
    let before = evidence_at(prior);
    assert_eq!(before.references.len(), 1);
    assert!(!before.regions.is_empty());
    let (old_native, old_sources) = world.store.retained_native_snapshot_at(prior).unwrap();
    let manifest = fs::read_to_string(world.root.join("Cargo.toml")).unwrap();
    write_files(
        &world.root,
        &[
            (
                "Cargo.toml",
                &format!("{manifest}\n[dependencies]\nadded = {{ path = \"added\" }}\n"),
            ),
            (
                "added/Cargo.toml",
                "[package]\nname = \"added\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            ("added/src/lib.rs", "pub fn dependency() {}\n"),
        ],
    );
    world.full_oracle(true);
    world.republish_with_rejoin();
    let current = world.store.index_baseline().unwrap();
    let (new_native, new_sources) = world.store.retained_native_snapshot_at(current).unwrap();
    assert_ne!(
        old_native.revision.dependency_hash,
        new_native.revision.dependency_hash
    );
    let source = &before.references[0].document;
    assert_eq!(old_sources[source], new_sources[source]);
    assert!(evidence_at(current).regions.is_empty());
    assert_eq!(evidence_at(prior), before);
    let base = world.store.selected_raw_inputs_at(current).unwrap()[0].batch_id;
    assert!(
        !world
            .store
            .inherited_reference_copy_candidate_for_tests(
                current,
                "rust-analyzer",
                base,
                source,
                &world.cancel,
            )
            .unwrap()
    );

    fs::remove_dir_all(world.root.join("added")).unwrap();
    fs::write(world.root.join("Cargo.toml"), manifest).unwrap();
    world.republish_with_rejoin();
    let refreshed = evidence_at(world.store.index_baseline().unwrap());
    assert_eq!(refreshed.references.len(), 1);
    assert_eq!(
        refreshed.references[0].derived_from,
        before.references[0].derived_from
    );
    assert_eq!(
        refreshed
            .regions
            .iter()
            .map(|proof| (&proof.range, &proof.basis))
            .collect::<Vec<_>>(),
        before
            .regions
            .iter()
            .map(|proof| (&proof.range, &proof.basis))
            .collect::<Vec<_>>()
    );
}

#[test]
fn removed_dependency_omits_the_reference_and_local_fallback_agrees_with_full() {
    // Synthetic SCIP for a measured Rust macro gap with its target in a different
    // file. The pinned rust-analyzer single-document capture is a separate control.
    let world = world(|root| {
        write_files(
            root,
            &[
                (
                    "Cargo.toml",
                    include_str!(
                        "../fixtures/scip-rust-analyzer-reference-gap/workspace/Cargo.toml"
                    ),
                ),
                (
                    "src/lib.rs",
                    "mod dependency;\n\
                     macro_rules! passthrough { ($e:expr) => { $e }; }\n\
                     pub fn caller() { passthrough!(dependency::target()); }\n",
                ),
                ("src/dependency.rs", "pub fn target() {}\n"),
                ("other.js", "function unrelated() { return 0; }\n"),
            ],
        );
    });
    let mut fixture = world.fixture().reference("rust-analyzer");
    let symbol = "rust-analyzer cargo reference-gap 0.1.0 dependency/target().";
    let caller = DocSpec::new("src/lib.rs").occurrence(&[2, 43, 49], &[], symbol, 0);
    let dependency = DocSpec::new("src/dependency.rs")
        .occurrence(&[0, 7, 13], &[], symbol, 1)
        .symbol(symbol, 17, &[]);
    fixture.artifact("rust", vec![caller, dependency]);
    let descriptor = world.write(&fixture);
    let prior = world.publish(&descriptor).unwrap().0;
    let evidence = |pin| {
        world
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
    };
    let original = evidence(prior);
    let [fact] = original.references.as_slice() else {
        panic!("expected one reference to the dependent declaration: {original:?}");
    };
    assert_eq!(fact.target_document.path, "src/dependency.rs");
    assert_eq!(
        fact.target_syntax_id,
        declaration_in(&world, "target", "src/dependency.rs")
    );
    assert!(!original.regions.is_empty());
    let (_, captured) = world.store.retained_native_snapshot_at(prior).unwrap();
    let counts = world._state.path().join("removed-dependency-work.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    let work = local_edit(
        &world,
        "src/dependency.rs",
        "pub fn replacement() {}\n",
        &counts,
    );
    assert_eq!(work["witnessedRejoins"], 0, "{work}");
    assert_eq!(work["fullFallbacks"], 1, "{work}");
    let current = world.store.index_baseline().unwrap();
    let (native, sources) = world.store.retained_native_snapshot_at(current).unwrap();
    assert_eq!(captured[&fact.document], sources[&fact.document]);
    assert!(!native.declarations.iter().any(|declaration| {
        *declaration.document == fact.target_document
            && declaration.name.as_deref() == Some("target")
    }));
    let fallback = evidence(current);
    assert!(fallback.references.is_empty());
    assert!(fallback.regions.is_empty());
    assert_eq!(evidence(prior), original);
    let tally = || -> String {
        world.db().query_row(
            "SELECT p.tally FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id \
             WHERE c.revision_id=?1 AND c.producer_id='rust-analyzer' AND c.path='src/lib.rs'",
            [world.head_key()],
            |row| row.get(0),
        ).unwrap()
    };
    let fallback_tally = tally();
    world
        .store
        .update_semantic_test_hooks_for_tests(|hooks| hooks.force_full_rejoin = true);
    fs::write(
        world.root.join("other.js"),
        "function unrelated() { return 1; }\n",
    )
    .unwrap();
    world.republish_with_rejoin();
    assert_eq!(evidence(world.store.index_baseline().unwrap()), fallback);
    assert_eq!(tally(), fallback_tally);
    assert_eq!(evidence(prior), original);
}

#[test]
fn generated_delta_resettles_an_inherited_gap_with_no_selected_reference_evidence() {
    use trellis::{
        batch_descriptor::DeltaBase,
        producer::{
            TrustProfile,
            batch::{self, BatchSpec, DeltaSpec},
            detect::{Resolution, Verification},
            profiles::{self, Target},
            state::{DaemonIdentity, RunOrigin, RunRecord, RunState, StateDir},
        },
        semantic_batch::descriptor::GenerationOrigin,
    };

    const STUB: &str = "trellis-synthetic-scip";
    let world = world(|root| {
        write_files(
            root,
            &[
                (
                    "Cargo.toml",
                    include_str!(
                        "../fixtures/scip-rust-analyzer-reference-gap/workspace/Cargo.toml"
                    ),
                ),
                (
                    "src/lib.rs",
                    include_str!(
                        "../fixtures/scip-rust-analyzer-reference-gap/workspace/src/lib.rs"
                    ),
                ),
                ("src/unrelated.rs", "pub fn unrelated() {}\n"),
            ],
        );
    });
    let gap = DocSpec::new("src/lib.rs").occurrence(&[2, 7, 13], &[], "pkg caller.", 1);
    let unrelated =
        DocSpec::new("src/unrelated.rs").occurrence(&[0, 7, 16], &[], "pkg unrelated.", 1);
    let head = || world.store.index_baseline().unwrap();
    let prepare = |number: u32, docs: &[DocSpec], delta: Option<DeltaSpec>| {
        let id = format!("{number:032x}");
        let (roots, identity) = world.store.state_topology();
        let state = StateDir::open(roots, identity).unwrap();
        let dir = state.create_run_dir(&id).unwrap();
        fs::create_dir(dir.join("out")).unwrap();
        let mut artifact =
            scip::types::Index::parse_from_bytes(&world.fixture().scip_bytes("rust", docs))
                .unwrap();
        artifact.metadata.as_mut().unwrap().project_root.clear();
        fs::write(
            dir.join(batch::ARTIFACT_PATH),
            artifact.write_to_bytes().unwrap(),
        )
        .unwrap();
        let trust = TrustProfile::Restricted;
        let row = profiles::row(Target::Stub, trust).unwrap();
        state
            .write_run_record(&RunRecord {
                version: 1,
                run_id: id.clone(),
                producer: STUB.into(),
                trust_profile: trust,
                plan_sha256: "0".repeat(64),
                source_revision: "native".into(),
                state: RunState::Done,
                outcome: Some("imported".into()),
                error_code: None,
                daemon: DaemonIdentity::current(),
                process: None,
                request_id: None,
                created_at: 1,
                finished_at: Some(2),
                diagnostics: None,
                group_status: None,
                failure: None,
                origin: RunOrigin::Manual,
                settings_sha256: Some("a".repeat(64)),
                resident: None,
                coverage: None,
                build_output_omitted: None,
                build_scripts_without_output: None,
                build_scripts_scan: None,
                nested_roots: None,
            })
            .unwrap();
        let generation = profiles::run_generation(
            &row,
            &Resolution {
                launcher: "/stub".into(),
                verification: Verification {
                    method: "testStub",
                    observed: String::new(),
                },
                node: None,
                java: None,
                java_home: None,
                build_tool: None,
                rustup: None,
                python3: None,
                site_packages: None,
            },
        );
        let written = world
            .store
            .with_native_reader(head(), |reader| {
                batch::write_batch(
                    reader,
                    &BatchSpec {
                        pin: &row.target.pin().unwrap(),
                        languages: &["rust"],
                        workspace: &world.root,
                        dir: &dir,
                        generation: batch::run_generation(
                            &generation,
                            GenerationOrigin::TrellisRun,
                            &id,
                        ),
                        snapshot: false,
                        delta,
                        nested: None,
                        expansions: None,
                    },
                )
            })
            .unwrap();
        (id, dir, written.descriptor, written.descriptor_sha256)
    };
    let limits = BatchLimits::PRODUCTION;
    let join = |(id, dir, descriptor, sha): &(String, PathBuf, PathBuf, String), attempt: &str| {
        let input =
            StageInput::generated(&world.root, GenerationOrigin::TrellisRun, id, dir).unwrap();
        let mut counters = BatchCounters::default();
        let mut admitted = stage_batch(
            &world.store,
            &input,
            StageOwner {
                request_id: attempt,
                incarnation: "1",
            },
            descriptor,
            sha,
            &limits,
            &mut counters,
            &world.cancel,
        )
        .unwrap();
        let joined = join_staged(
            &mut admitted,
            &world.store,
            head(),
            &limits,
            &mut LookupBudget::new(&limits),
            &mut counters,
            DestinationMutations::default(),
            &world.cancel,
        )
        .unwrap();
        (admitted, joined)
    };
    let publish = |admitted: &mut AdmittedBatch, joined: &trellis::semantic_batch::JoinedBatch| {
        let leader = world.store.publication_for_tests().unwrap();
        world
            .store
            .publish_semantic_batch(joined, admitted.stage_mut(), head(), &leader, &world.cancel)
            .unwrap()
    };
    let evidence = |pin| {
        world
            .store
            .producer_reference_evidence_for_tests(pin, STUB)
            .unwrap()
    };
    let full = prepare(1, &[gap, unrelated.clone()], None);
    let (mut initial, joined) = join(&full, "reference-delta-base");
    let base = publish(&mut initial, &joined);
    drop(initial);
    assert!(!evidence(base).regions.is_empty());
    assert!(evidence(base).references.is_empty());

    fs::write(
        world.root.join("src/unrelated.rs"),
        "pub fn unrelated() { let _ = 1; }\n",
    )
    .unwrap();
    world.republish_with_rejoin();
    let stale = head();
    assert!(evidence(stale).regions.is_empty());
    assert!(evidence(stale).references.is_empty());
    let empty_keyed_payload: bool = world
        .db()
        .query_row(
            "SELECT p.payload_key IS NOT NULL AND p.tally IS NOT NULL \
             AND NOT EXISTS(SELECT 1 FROM semantic_producer_references r WHERE r.payload_id=p.payload_id) \
             AND NOT EXISTS(SELECT 1 FROM semantic_reference_regions r WHERE r.payload_id=p.payload_id) \
             FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id \
             WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.path='src/lib.rs' AND c.selected=1",
            rusqlite::params![world.head_key(), STUB],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        empty_keyed_payload,
        "the inherited payload must start with neither family"
    );
    let (base_descriptor_sha256, base_source_revision) = world
        .store
        .head_selection_base_identity(STUB)
        .unwrap()
        .unwrap();
    let delta = prepare(
        2,
        &[unrelated],
        Some(DeltaSpec {
            base: DeltaBase {
                base_descriptor_sha256,
                base_source_revision,
            },
            reemitted: ["src/unrelated.rs".to_owned()].into(),
            base_expansions: false,
        }),
    );
    testing::set_delta_scan_allowance(Some(0));
    let (mut fresh, _) = join(&delta, "reference-delta-forced");
    testing::set_delta_scan_allowance(None);
    let (_, expected) = testing::staged_publication_with_references(&mut fresh).unwrap();
    assert!(
        !expected.regions.is_empty(),
        "fresh settlement must re-credit the gap"
    );
    assert!(expected.references.is_empty());
    let expected_tally: String = fresh
        .stage_mut()
        .conn()
        .unwrap()
        .query_row(
            "SELECT record FROM out_settlements WHERE path='src/lib.rs'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(fresh);
    let _ = testing::take_settled_documents();
    let (mut admitted, joined) = join(&delta, "reference-delta-opt");
    let work = testing::take_settled_documents();
    let source = ("rust".to_owned(), "src/lib.rs".to_owned());
    assert!(work.settled.contains(&source));
    assert!(!work.copied.contains(&source));
    let selected = publish(&mut admitted, &joined);
    assert_eq!(evidence(selected), expected);
    let selected_tally: String = world.db().query_row(
        "SELECT p.tally FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id \
         WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.path='src/lib.rs'",
        rusqlite::params![world.head_key(), STUB],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(selected_tally, expected_tally);
    assert!(evidence(stale).regions.is_empty());
}

#[test]
fn producer_reference_sql_fault_rolls_back_selection_and_retirement_collects_evidence() {
    use trellis::store::BatchPublishFault;

    let (world, descriptor) = pinned_rust_reference_world();
    world.store.set_retention_clock_for_tests(1_000, 0);
    let prior = world.publish(&descriptor).unwrap().0;
    let evidence_at = |pin| {
        world
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
    };
    let before = evidence_at(prior);
    assert_eq!(before.references.len(), 1);
    assert!(!before.regions.is_empty());
    world.store.set_payload_reuse_for_tests(false);
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let count = |table: &str| {
        world.count(&format!(
            "SELECT count(*) FROM {table} r WHERE NOT EXISTS \
         (SELECT 1 FROM semantic_coverage c WHERE c.payload_id=r.payload_id)"
        ))
    };
    let failed = world.store.publish_semantic_batch_with_fault_for_tests(
        &joined,
        admitted.stage_mut(),
        prior,
        &leader,
        &world.cancel,
        BatchPublishFault::SqlFault,
    );
    assert!(failed.is_err());
    for table in [
        "semantic_producer_references",
        "semantic_reference_regions",
        "semantic_payloads",
    ] {
        assert!(count(table) > 0, "{table} did not reach prewrite");
    }
    let conflict = world
        .store
        .publish_semantic_batch_with_fault_for_tests(
            &joined,
            admitted.stage_mut(),
            prior,
            &leader,
            &world.cancel,
            BatchPublishFault::CommitLostBeforeCommit,
        )
        .unwrap_err();
    assert!(
        format!("{conflict:#}").starts_with("revision conflict"),
        "{conflict:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), prior);
    assert_eq!(evidence_at(prior), before);
    drop(admitted);
    drop(leader);

    // Rejoin an edited source before the replacement. The replacement's capture
    // pin may stay alive, but it must not hold the original payload through a
    // same-byte projection.
    world.store.set_retention_clock_for_tests(1_001, 1);
    write_files(&world.root, &[("src/lib.rs", "pub fn target() {}\n")]);
    world.republish_with_rejoin();
    let edited = world.store.index_baseline().unwrap();
    assert_ne!(edited, prior);
    assert!(evidence_at(edited).references.is_empty());
    assert!(evidence_at(edited).regions.is_empty());
    let mut replacement = world.fixture().reference("rust-analyzer");
    replacement.artifact("rust", vec![]);
    replacement.exclude("rust", "src/lib.rs", "notRequested");
    let replacement = world.write(&replacement);
    let pin = world.publish(&replacement).unwrap().0;
    assert!(evidence_at(pin).references.is_empty());
    assert!(evidence_at(pin).regions.is_empty());
    assert_eq!(evidence_at(prior), before);
    world.store.set_retention_clock_for_tests(2_900, 1_900);
    run_maintenance(&world);
    assert_eq!(revision_state(&world, prior), "released");
    assert_eq!(
        world.count("SELECT count(*) FROM semantic_producer_references"),
        0
    );
    assert_eq!(
        world.count("SELECT count(*) FROM semantic_reference_regions"),
        0
    );
}

fn partial_calls_mcp_world() -> World {
    partial_calls_world_beside(&[])
}

/// The partial-calls capture, whose only admitted document `src/lib.rs` has `reference` gaps,
/// beside captured documents the producer excluded.
fn partial_calls_world_beside(excluded: &[(&str, &str)]) -> World {
    let world = world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            copy_tree(
                &Path::new(RUST_ANALYZER_PARTIAL_CALLS).join("workspace"),
                root,
            );
            write_files(root, excluded);
        },
        true,
    );
    let mut fixture = world.fixture().reference("rust-analyzer");
    for (path, _) in excluded {
        fixture.exclude("rust", path, "unsupported");
    }
    let mut docs = fixture.paths("rust");
    docs.retain(|doc| excluded.iter().all(|(path, _)| doc.path != *path));
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(
        ordinal,
        rust_analyzer_artifact_of(&world, RUST_ANALYZER_PARTIAL_CALLS),
    );
    let (pin, admitted, _) = world.publish(&world.write(&fixture)).unwrap();
    drop(admitted);
    let publication = world.store.semantic_at(pin).unwrap();
    let partial = publication
        .coverage
        .iter()
        .find(|row| row.document_path == "src/lib.rs")
        .unwrap();
    assert_eq!(
        partial.state,
        trellis::semantic_evidence::CoverageState::Partial
    );
    assert!(
        partial
            .reasons
            .as_ref()
            .is_some_and(|reasons| reasons.gaps().iter().sum::<u64>() > 0)
    );
    assert!(
        publication
            .call_bindings
            .iter()
            .any(|binding| binding.join.anchor.document.path == "src/lib.rs"
                && binding.call_id.is_some())
    );
    world
}

async fn partial_import_calls_mcp(name: &str, session: u64) {
    let world = partial_calls_mcp_world();
    let concrete = declaration_in(&world, "run", "src/lib.rs");
    let target = declaration_in(&world, "helper", "src/lib.rs");
    let root = if name == "trellis_incoming_calls" {
        &target
    } else {
        &concrete
    };
    let mut mcp = McpSession::start(&world, session);
    let mut replies = Vec::new();
    for explicit in [false, true] {
        for compact in [false, true] {
            let mut args = json!({"schemaVersion":1,"symbolId":root,"compact":compact});
            if name == "trellis_call_graph" {
                args["depth"] = json!(2);
            }
            if explicit {
                args["semanticProducerId"] = json!("rust-analyzer");
            }
            replies.push(mcp.call(name, args));
        }
    }
    // Validate every actual response, including failures, against the advertised schema.
    mcp.finish();
    for reply in replies {
        assert!(reply.get("error").is_none(), "{name}: {reply}");
        if name == "trellis_call_graph" {
            let result = &reply["data"]["result"];
            assert!(result["nodes"].as_array().unwrap().len() > 1, "{reply}");
            assert!(
                result["coverage"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .all(|row| row.get("reasons").is_none())
            );
        } else {
            let items = if name == "trellis_outgoing_calls" {
                "calls"
            } else {
                "callers"
            };
            assert!(
                !reply["data"][items].as_array().unwrap().is_empty(),
                "{reply}"
            );
            if !reply["data"]["coverage"].is_null() {
                assert!(
                    reply["data"]["coverage"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|row| row.get("reasons").is_none())
                );
            }
        }
    }
}

#[test]
fn rust_scope_edit_falls_back_without_losing_real_partial_metadata() {
    let world = partial_calls_mcp_world();
    let before = world
        .store
        .semantic_at(world.store.index_baseline().unwrap())
        .unwrap();
    let reasons = before
        .coverage
        .iter()
        .find(|row| row.document_path == "src/lib.rs")
        .unwrap()
        .reasons
        .clone();
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    let work = local_edit(&world, "src/other.rs", "pub fn unrelated() {}\n", &counts);
    assert_eq!(work["witnessedRejoins"], 0, "{work}");
    assert_eq!(work["fullFallbacks"], 1, "{work}");
    assert_eq!(
        work["fallbackReasons"],
        json!(["producer_reference_inputs_changed"]),
        "{work}"
    );
    // #1907: the fallback is certain, so S goes to FULL before any witness work. The one
    // destination index is FULL's own.
    assert_eq!(work["witnessProofReads"], 0, "{work}");
    assert_eq!(work["currentTargetRows"], 0, "{work}");
    assert_eq!(work["currentTargetLookups"], json!([]), "{work}");
    assert_eq!(work["reusedDocuments"], json!([]), "{work}");
    assert_eq!(work["destinationIndexBuilds"], 1, "{work}");
    let after = world
        .store
        .semantic_at(world.store.index_baseline().unwrap())
        .unwrap();
    assert_eq!(
        after
            .coverage
            .iter()
            .find(|row| row.document_path == "src/lib.rs")
            .unwrap()
            .reasons,
        reasons
    );
}

/// #1907: `edits`, where `None` deletes, over the partial-calls capture beside `excluded`: S
/// takes the witnessed route, or goes to FULL before any witness work. Both equal FULL.
fn assert_gapped_route(excluded: &[(&str, &str)], edits: &[(&str, Option<&str>)], witnessed: bool) {
    let world = partial_calls_world_beside(excluded);
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    let (last, rest) = edits.split_last().unwrap();
    for (path, text) in rest {
        match text {
            Some(text) => write_files(&world.root, &[(path, text)]),
            None => fs::remove_file(world.root.join(path)).unwrap(),
        }
    }
    let work = if last.0 == ".gitignore" {
        // A config change is never a document-local publication.
        write_files(&world.root, &[(last.0, last.1.unwrap())]);
        world.republish_with_rejoin();
        serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap()
    } else {
        local_edit(&world, last.0, last.1.unwrap(), &counts)
    };
    let label = format!("{edits:?}: {work}");
    if witnessed {
        assert_eq!(work["witnessedRejoins"], 1, "{label}");
        assert_eq!(work["fallbackReasons"], json!([]), "{label}");
    } else {
        assert_eq!(work["witnessedRejoins"], 0, "{label}");
        assert_eq!(
            work["fallbackReasons"],
            json!(["producer_reference_inputs_changed"]),
            "{label}"
        );
        assert_eq!(work["witnessProofReads"], 0, "{label}");
        assert_eq!(work["reusedDocuments"], json!([]), "{label}");
    }
}

const UNGAPPED: &str = "pub fn plain() {}\n";
/// A derive is an unmeasured attribute, so its document has a `reference` gap.
const GAPPED: &str = "#[derive(Debug)]\npub struct Gapped;\n";

/// Any changed, added or deleted document of the producer's languages, or a changed config,
/// is bound for FULL while the gapped `src/lib.rs` is unchanged.
#[test]
fn edits_beside_an_unchanged_gapped_document_go_to_full_early() {
    let beside = [("src/a.rs", UNGAPPED), ("src/z.rs", UNGAPPED)];
    let edited = "pub fn plain() { let _ = 1; }\n";
    let unrelated = ("unrelated.js", Some("function unrelated() {}\n"));
    for edits in [
        vec![("src/z.rs", Some(edited))],
        vec![("src/a.rs", None), ("src/z.rs", Some(edited))],
        vec![("src/z.rs", None), unrelated],
        vec![("src/added.rs", Some(UNGAPPED))],
        vec![(".gitignore", Some("nothing-here/\n"))],
    ] {
        assert_gapped_route(&beside, &edits, false);
    }
}

/// The passes page through the documents, 64 a step: the gapped `src/lib.rs`, the changed
/// document and the added one all sort after the first page.
#[test]
fn a_change_past_the_first_page_goes_to_full_early() {
    let paths: Vec<String> = (0..70).map(|n| format!("src/a{n:02}.rs")).collect();
    let mut beside: Vec<_> = paths.iter().map(|path| (path.as_str(), UNGAPPED)).collect();
    beside.push(("src/z.rs", UNGAPPED));
    let edited = "pub fn plain() { let _ = 1; }\n";
    assert_gapped_route(&beside, &[("src/z.rs", Some(edited))], false);
    assert_gapped_route(&beside, &[("src/zz.rs", Some(UNGAPPED))], false);
}

/// Only a certain fallback goes to FULL early. The one admitted gapped document's own edit
/// fails on its bytes without settling, an excluded gapped document never settles, and another
/// language's edit changes none of the producer's documents.
#[test]
fn edits_a_gapped_document_can_survive_stay_witnessed() {
    let source =
        fs::read_to_string(Path::new(RUST_ANALYZER_PARTIAL_CALLS).join("workspace/src/lib.rs"))
            .unwrap();
    let edited = format!("{source}pub fn added() {{}}\n");
    assert_gapped_route(&[], &[("src/lib.rs", Some(&edited))], true);
    let beside = [("src/excluded.rs", GAPPED), ("src/z.rs", UNGAPPED)];
    assert_gapped_route(&beside, &[("src/lib.rs", Some(&edited))], true);
    let unrelated = ("unrelated.js", Some("function unrelated() {}\n"));
    assert_gapped_route(&beside, &[unrelated], true);
}

/// #930: during semantic catch-up after an edit, the unchanged documents are `olderBasis`
/// and the edited one is pending. With more of them than fit in a 64 KiB response as the
/// #620 per-document list, describe, find and search still answer, and each language row
/// counts its documents by read status instead of listing them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_up_answers_count_document_statuses_past_the_response_cap() {
    use trellis::model::SemanticStatus;
    const DOCUMENTS: usize = 200;
    let world = world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            uniform_workspace(root, &["javascript"], DOCUMENTS);
        },
        true,
    );
    let mut fixture = world.fixture();
    let docs = fixture.paths("javascript");
    fixture.artifact("javascript", docs);
    let (p, admitted, _) = world.publish(&world.write(&fixture)).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(p).unwrap().producers[0].id.clone();
    // The edit publishes native N; startup stays held, so no S catches it up.
    fs::write(
        world.root.join("javascript/u00000.js"),
        "function u00000() { g(); g(); }\n",
    )
    .unwrap();
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let pin = world
        .store
        .publish_native(&graph, &capture, &native, &leader, p, &world.cancel)
        .unwrap();
    drop(leader);
    let mut counts = [0u64; 3];
    let mut listed = Vec::new();
    for number in 0..DOCUMENTS {
        let path = format!("javascript/u{number:05}.js");
        let projection = world
            .store
            .semantic_projection_at(pin, &producer, "javascript", &path)
            .unwrap()
            .unwrap();
        counts[match projection.semantic_status {
            SemanticStatus::OlderBasis => 0,
            SemanticStatus::CatchingUp => 1,
            SemanticStatus::NeedsReimport => 2,
        }] += 1;
        listed.push(
            json!({"producerId":producer,"language":"javascript","path":path,
            "projection":projection}),
        );
    }
    assert!(counts[0] > 0 && counts[1] + counts[2] > 0, "{counts:?}");
    let list = serde_json::to_vec(&listed).unwrap().len();
    assert!(list > trellis::mcp::wire::RESPONSE_BYTES, "{list}");
    let expected = json!({"olderBasis":counts[0],"catchingUp":counts[1],"needsReimport":counts[2]});
    let basis = json!({"indexGeneration":pin.index_generation.to_string(),
        "indexRevision":pin.index_revision});
    let javascript = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|row| row["language"] == "javascript")
            .cloned()
            .expect("the JavaScript row")
    };
    let mut mcp = McpSession::start(&world, 930);
    let described = mcp.success("trellis_workspace_describe", json!({"schemaVersion":1}));
    assert_eq!(described["evidenceBasis"], basis);
    let row = javascript(&described["data"]["languages"]);
    assert_eq!(row["semantic"]["documentStatus"], expected, "{row}");
    assert!(row["semantic"].get("documents").is_none(), "{row}");
    for name in ["trellis_find_symbols", "trellis_search_symbols"] {
        for query in ["u00001", "absent_from_every_document"] {
            let reply = mcp.success(name, json!({"schemaVersion":1,"query":query}));
            assert_eq!(reply["evidenceBasis"], basis, "{name}");
            let row = javascript(&reply["data"]["scopeCoverage"]);
            assert_eq!(row["semantic"]["documentStatus"], expected, "{name}: {row}");
        }
    }
    // Every answer validates against the advertised closed schemas.
    mcp.finish();
}

/// #932 (follows owner ruling #930): during the same catch-up, the architecture tools
/// (references, rules check and explain) count the projected documents by read status
/// instead of listing them, so a checkout with more of them than fit in a 64 KiB answer
/// still answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn architecture_answers_count_document_statuses_past_the_response_cap() {
    use trellis::model::SemanticStatus;
    const DOCUMENTS: usize = 200;
    let world = world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            uniform_workspace(root, &["javascript"], DOCUMENTS);
            fs::create_dir_all(root.join(".trellis")).unwrap();
            fs::write(
                root.join(".trellis/rules.toml"),
                r#"version = 1
[roles.entry]
select = { name = "u00001", language = ["javascript"] }
[roles.helper]
select = { name = "u00002", language = ["javascript"] }
[[rules]]
id = "entry-must-not-call-helper"
for_each = "entry"
forbid = [{ calls = "helper" }]
"#,
            )
            .unwrap();
        },
        true,
    );
    let mut fixture = world.fixture();
    let docs = fixture.paths("javascript");
    fixture.artifact("javascript", docs);
    let (p, admitted, _) = world.publish(&world.write(&fixture)).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(p).unwrap().producers[0].id.clone();
    // The edit publishes native N; startup stays held, so no S catches it up.
    fs::write(
        world.root.join("javascript/u00000.js"),
        "function u00000() { g(); g(); }\n",
    )
    .unwrap();
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let pin = world
        .store
        .publish_native(&graph, &capture, &native, &leader, p, &world.cancel)
        .unwrap();
    drop(leader);
    let mut counts = [0u64; 3];
    let mut listed = Vec::new();
    for number in 0..DOCUMENTS {
        let path = format!("javascript/u{number:05}.js");
        let projection = world
            .store
            .semantic_projection_at(pin, &producer, "javascript", &path)
            .unwrap()
            .unwrap();
        counts[match projection.semantic_status {
            SemanticStatus::OlderBasis => 0,
            SemanticStatus::CatchingUp => 1,
            SemanticStatus::NeedsReimport => 2,
        }] += 1;
        listed.push(
            json!({"producerId":producer,"language":"javascript","path":path,
            "projection":projection,"coverageState":null,"boundary":false}),
        );
    }
    assert!(counts[0] > 0 && counts[1] + counts[2] > 0, "{counts:?}");
    // The #620 list alone would not fit in an answer.
    let list = serde_json::to_vec(&listed).unwrap().len();
    assert!(list > trellis::mcp::wire::RESPONSE_BYTES, "{list}");
    let expected = json!({"olderBasis":counts[0],"catchingUp":counts[1],"needsReimport":counts[2]});
    let basis = json!({"indexGeneration":pin.index_generation.to_string(),
        "indexRevision":pin.index_revision});
    let mut mcp = McpSession::start(&world, 932);
    let arguments = json!({"schemaVersion":1,"expectedBasis":basis});
    let references = mcp.success("trellis_references", arguments.clone());
    let scoped = mcp.success(
        "trellis_references",
        json!({"schemaVersion":1,"expectedBasis":basis,"paths":["javascript/u00000.js"]}),
    );
    let checked = mcp.success("trellis_rules_check", arguments.clone());
    let instance = checked["data"]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|instance| instance["rule"] == "entry-must-not-call-helper")
        .cloned()
        .unwrap_or_else(|| panic!("the rule instance: {checked}"));
    let mut explain = arguments;
    explain["rule"] = instance["rule"].clone();
    explain["target"] = instance["target"].clone();
    let explained = mcp.success("trellis_rules_explain", explain);
    for reply in [&references, &scoped, &checked, &explained] {
        assert_eq!(reply["evidenceBasis"], basis, "{reply}");
        assert_eq!(reply["data"]["semanticDocumentStatus"], expected, "{reply}");
        assert!(reply["data"].get("semanticDocuments").is_none(), "{reply}");
        assert_eq!(reply["data"]["partial"], true, "{reply}");
    }
    // Every answer validates against the advertised closed schemas.
    mcp.finish();
}

const CATCH_UP_DOCUMENTS: usize = 20;
const CATCH_UP_IMPORT: &str = "import { g } from './g.js';\n";
const CATCH_UP_BODY: &str = "const v = 1; return v;";

/// #934: P, a published import of `CATCH_UP_DOCUMENTS` modules that each import `g`, one
/// structural site apiece. Each `export function uNNNNN() { const v = 1; return v; }` also
/// carries one resolved use, of `v` in `return v`, that is neither a call nor a type: no
/// structural site spells it, and at P it adds no site of its own.
fn catch_up_world() -> (World, IndexPin, String) {
    let world = world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            let mut files: Vec<(String, String)> = (0..CATCH_UP_DOCUMENTS)
                .map(|number| {
                    (
                        format!("src/u{number:05}.js"),
                        format!(
                            "{CATCH_UP_IMPORT}export function u{number:05}() {{ {CATCH_UP_BODY} }}\n"
                        ),
                    )
                })
                .collect();
            files.push(("src/g.js".into(), "export function g() {}\n".into()));
            files.push((
                ".trellis/rules.toml".into(),
                r#"version = 1
[roles.entry]
select = { name = "u00001", language = ["javascript"] }
[roles.helper]
select = { name = "g", language = ["javascript"] }
[[rules]]
id = "entry-must-not-call-helper"
for_each = "entry"
forbid = [{ calls = "helper" }]
"#
                .into(),
            ));
            let files: Vec<(&str, &str)> = files
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_str()))
                .collect();
            write_files(root, &files);
        },
        true,
    );
    let mut fixture = world.fixture();
    let docs = fixture
        .paths("javascript")
        .into_iter()
        .map(|doc| match doc.path.as_str() {
            "src/g.js" => doc
                .occurrence(&[0, 16, 17], &[], "pkg g.", 1)
                .symbol("pkg g.", 17, &[]),
            _ => doc.occurrence(&[1, 47, 48], &[], "pkg g.", 0),
        })
        .collect();
    fixture.artifact("javascript", docs);
    let (p, admitted, _) = world.publish(&world.write(&fixture)).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(p).unwrap().producers[0].id.clone();
    assert_eq!(
        world.count("SELECT count(*) FROM semantic_references WHERE site='use'"),
        CATCH_UP_DOCUMENTS as i64
    );
    (world, p, producer)
}

/// #934: an edit to `src/u00000.js` that keeps its one import publishes native N. Startup
/// stays held, so no S catches it up: every other module reads P as `olderBasis`.
fn publish_catch_up_edit(world: &World, p: IndexPin, producer: &str) -> IndexPin {
    use trellis::model::SemanticStatus;
    fs::write(
        world.root.join("src/u00000.js"),
        format!("{CATCH_UP_IMPORT}export function u00000() {{  {CATCH_UP_BODY} }}\n"),
    )
    .unwrap();
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let pin = world
        .store
        .publish_native(&graph, &capture, &native, &leader, p, &world.cancel)
        .unwrap();
    drop(leader);
    let older = world
        .store
        .semantic_projection_at(pin, producer, "javascript", "src/u00001.js")
        .unwrap()
        .unwrap();
    assert_eq!(older.semantic_status, SemanticStatus::OlderBasis);
    pin
}

/// #934: references, rules check and rules explain all answer at the catch-up head N,
/// labelled as catching up and partial, with N's document status counts (#932). Returns
/// the references answer.
fn catch_up_architecture_answers(
    world: &World,
    producer: &str,
    mcp: &mut McpSession,
    pin: IndexPin,
) -> Value {
    use trellis::model::SemanticStatus;
    let mut counts = [0u64; 3];
    let paths = (0..CATCH_UP_DOCUMENTS)
        .map(|number| format!("src/u{number:05}.js"))
        .chain(["src/g.js".to_owned()]);
    for path in paths {
        let projection = world
            .store
            .semantic_projection_at(pin, producer, "javascript", &path)
            .unwrap()
            .unwrap();
        counts[match projection.semantic_status {
            SemanticStatus::OlderBasis => 0,
            SemanticStatus::CatchingUp => 1,
            SemanticStatus::NeedsReimport => 2,
        }] += 1;
    }
    assert!(counts[0] > 0 && counts[1] + counts[2] == 1, "{counts:?}");
    let expected = json!({"olderBasis":counts[0],"catchingUp":counts[1],"needsReimport":counts[2]});
    let arguments = json!({"schemaVersion":1,"limit":50});
    let references = mcp.success("trellis_references", arguments.clone());
    let checked = mcp.success("trellis_rules_check", arguments.clone());
    let instance = checked["data"]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|instance| instance["rule"] == "entry-must-not-call-helper")
        .cloned()
        .unwrap();
    let mut explain = arguments;
    explain["rule"] = instance["rule"].clone();
    explain["target"] = instance["target"].clone();
    let explained = mcp.success("trellis_rules_explain", explain);
    for reply in [&references, &checked, &explained] {
        assert_eq!(reply["evidenceBasis"], json!(pin), "{reply}");
        assert_eq!(reply["catchingUp"], true, "{reply}");
        assert_eq!(reply["data"]["partial"], true, "{reply}");
        assert_eq!(reply["data"]["semanticDocumentStatus"], expected, "{reply}");
        assert!(reply["data"].get("semanticDocuments").is_none(), "{reply}");
    }
    references
}

/// #934: during semantic catch-up the unchanged documents' older-basis projection answers
/// P's reference sites, with labels, and never a superset of them. P's use-site claims that
/// no structural site spells add no site, as they add none at P, so a revision whose sites
/// fit the budget at P still fits it while catching up: references and rules answer instead
/// of `bounded_work` for the whole catch-up window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_up_answers_architecture_within_the_basis_site_budget() {
    let (world, p, producer) = catch_up_world();
    let sites = |reply: &Value| {
        let counts = &reply["data"]["counts"];
        counts["mappedSites"].as_u64().unwrap() + counts["unresolvedSites"].as_u64().unwrap()
    };
    let mut mcp = McpSession::start(&world, 934);
    let at_p = mcp.success("trellis_references", json!({"schemaVersion":1,"limit":50}));
    assert_eq!(at_p["evidenceBasis"], json!(p));
    // Every site at P is a structural import of `g`; the semantic uses add none.
    let budget = sites(&at_p);
    assert_eq!(budget, CATCH_UP_DOCUMENTS as u64, "{at_p}");
    // N's core is built under P's exact site count.
    let _limit = trellis::references::set_site_limit_for_tests(budget as usize);
    mcp.runtime
        .browser_scheduler()
        .unwrap()
        .capture_architecture_work_limit_for_tests();
    let pin = publish_catch_up_edit(&world, p, &producer);
    let references = catch_up_architecture_answers(&world, &producer, &mut mcp, pin);
    assert_eq!(sites(&references), budget, "{references}");
    mcp.finish();
}

/// #934: the older-basis projection reads each stored semantic row once. A projected
/// binding's declared endpoint is the binding's own row, so it is not admitted a second
/// time against the snapshot's semantic row bound: P's evidence that fits the bound at P
/// still fits it while catching up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_up_admits_each_projected_semantic_row_once() {
    let (world, p, producer) = catch_up_world();
    // Exactly P's stored use rows; the older-basis modules hold all but the edited one's.
    trellis::store::set_architecture_semantic_rows_for_tests(CATCH_UP_DOCUMENTS);
    let mut mcp = McpSession::start(&world, 9341);
    let pin = publish_catch_up_edit(&world, p, &producer);
    catch_up_architecture_answers(&world, &producer, &mut mcp, pin);
    mcp.finish();
}

/// #936 (owner ruling 2026-11-12): once S publishes the head and catch-up is over, the
/// evidence S carried forward is `possiblyStale`, and Architecture keeps using it, labelled,
/// until a producer re-run imports fresh evidence that replaces it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn architecture_keeps_possibly_stale_evidence_after_catch_up_until_a_fresh_import() {
    let files = ["src/lib.js", "src/main.js"];
    let (world, _) = real_fixture_world("issue444-javascript-calls", &files);
    let (p, _) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
    let (native_p, _) = world.store.retained_native_snapshot_at(p).unwrap();
    let helper_call = native_p
        .calls
        .iter()
        .find(|call| {
            call.document.path == "src/main.js" && call.spelling.as_deref() == Some("helper")
        })
        .unwrap()
        .id
        .clone();
    fs::create_dir_all(world.root.join(".trellis")).unwrap();
    fs::write(
        world.root.join(".trellis/rules.toml"),
        r#"version = 1
[roles.entry]
select = { name = "caller", language = ["javascript"] }
[roles.helper]
select = { name = "helper", language = ["javascript"] }
[[rules]]
id = "entry-must-not-call-helper"
for_each = "entry"
forbid = [{ calls = "helper" }]
"#,
    )
    .unwrap();
    // An edit that touches neither document: S carries both forward as possibly stale.
    write_files(
        &world.root,
        &[("src/other.js", "export function other() {}\n")],
    );
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let native = world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let caught = world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    assert_ne!(caught, native);
    assert!(!world.store.semantic_catch_up_pending_for_tests().unwrap());
    let mut mcp = McpSession::start(&world, 936);
    let answers = |mcp: &mut McpSession, pin: IndexPin| {
        let arguments = json!({"schemaVersion":1,"expectedBasis":pin,"limit":50});
        let references = mcp.success("trellis_references", arguments.clone());
        let checked = mcp.success("trellis_rules_check", arguments.clone());
        let instance = checked["data"]["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|instance| instance["rule"] == "entry-must-not-call-helper")
            .cloned()
            .unwrap();
        // The helper call is bound, so the forbidden call is found, not unknown.
        assert_eq!(instance["status"], "deviates", "{checked}");
        let mut explain = arguments;
        explain["rule"] = instance["rule"].clone();
        explain["target"] = instance["target"].clone();
        let explained = mcp.success("trellis_rules_explain", explain);
        for reply in [&references, &checked, &explained] {
            assert_eq!(reply["evidenceBasis"], json!(pin), "{reply}");
        }
        // Semantic catch-up is over: no document reads an older basis or is pending.
        assert_eq!(
            references["data"]["semanticDocumentStatus"],
            json!({"olderBasis":0,"catchingUp":0,"needsReimport":0}),
            "{references}"
        );
        assert_eq!(references["data"]["partial"], false, "{references}");
        assert_eq!(references["data"]["evidenceTier"], "mixed", "{references}");
        let mut freshness: Vec<Value> = references["data"]["production"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["callId"] == json!(helper_call) && site["mapping"] == "semantic")
            .inspect(|site| assert!(site.get("projection").is_none(), "{site}"))
            .map(|site| site["freshness"].clone())
            .collect();
        for reply in [&checked, &explained] {
            let rows = reply["data"]["instances"][0]["constraints"][0]["evidence"]
                .as_array()
                .unwrap();
            let bound: Vec<Value> = rows
                .iter()
                .filter(|row| row["kind"] == "semanticBinding")
                .map(|row| row["freshness"].clone())
                .collect();
            assert!(!bound.is_empty(), "{reply}");
            freshness.extend(bound);
        }
        assert!(freshness.len() >= 3, "{references}");
        freshness.dedup();
        freshness
    };
    assert_eq!(answers(&mut mcp, caught), [json!("possiblyStale")]);
    // A producer re-run imports fresh evidence, which replaces the possibly stale rows.
    let (fresh, _) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
    assert_ne!(fresh, caught);
    assert_eq!(answers(&mut mcp, fresh), [json!("fresh")]);
    mcp.finish();
}

/// #1327: imports the real JavaScript fixture, publishes an edit of `path` natively and lets
/// semantic catch-up finish. Returns describe's JavaScript row, `caller`'s same-document call to
/// `plain` and whether scip-typescript is due an automatic re-run.
fn catch_up_after_edit(path: &str, text: &str) -> (Value, Value, bool) {
    let files = ["src/lib.js", "src/main.js"];
    let (world, _) = real_fixture_world("issue444-javascript-calls", &files);
    let (p, producer) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
    let ids = declaration_ids(&world);
    write_files(&world.root, &[(path, text)]);
    let (graph, native_artifact, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let native = world
        .store
        .publish_native_recovery_for_tests(
            &graph,
            &capture,
            &native_artifact,
            &leader,
            &world.cancel,
        )
        .unwrap();
    drop(leader);
    assert_ne!(native, p);
    let caught = world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    assert!(!world.store.semantic_catch_up_pending_for_tests().unwrap());
    let due = world
        .store
        .auto_run_due(&[(producer.as_str(), &["javascript", "typescript"])])
        .unwrap()
        .due[&producer];
    let mut mcp = McpSession::start(&world, 1327);
    let describe = mcp.success("trellis_workspace_describe", json!({"schemaVersion":1}));
    let javascript = describe["data"]["languages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["language"] == "javascript")
        .unwrap()
        .clone();
    let outgoing = mcp.success(
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"expectedBasis":caught,"symbolId":ids["caller"]}),
    );
    let plain = outgoing["data"]["calls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|call| call["calleeText"] == "plain")
        .unwrap()
        .clone();
    mcp.finish();
    (javascript, plain, due)
}

/// #1327 (owner ruling 2026-11-25, freshness rule 2 narrowed to the producer's languages): a head
/// move that changes only a document of another language (here a Python file, in an existing
/// directory and in a new one without an ignore file) leaves the JavaScript evidence `fresh` once
/// S has caught up. Describe keeps it available, a same-document call stays resolved and nothing
/// is due.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_in_another_language_keeps_evidence_fresh_after_catch_up() {
    for path in ["src/check.py", "tools/check.py"] {
        an_edit_in_another_language_keeps_evidence_fresh(path);
    }
}

fn an_edit_in_another_language_keeps_evidence_fresh(path: &str) {
    let (javascript, plain, due) = catch_up_after_edit(path, "def check():\n    return 1\n");
    assert_eq!(javascript["semantic"]["freshness"], "fresh", "{javascript}");
    assert_eq!(javascript["semantic"]["available"], true, "{javascript}");
    assert_eq!(
        javascript["semantic"]["documentStatus"],
        json!({"olderBasis":0,"catchingUp":0,"needsReimport":0}),
        "{javascript}"
    );
    assert_eq!(plain["disposition"], "resolved", "{plain}");
    assert_eq!(plain["boundaryReason"], "none", "{plain}");
    assert_eq!(plain["freshness"], "fresh", "{plain}");
    assert!(!due, "{path}");
}

/// #1327: an edit in the producer's own language still leaves the evidence S carries forward
/// `possiblyStale`, as before the ruling: calls stop at a stale boundary, describe reports the
/// language unavailable, and the producer is due so the automatic re-run repairs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_in_the_producers_language_still_leaves_evidence_possibly_stale() {
    let (javascript, plain, due) =
        catch_up_after_edit("src/other.js", "export function other() {}\n");
    assert_eq!(
        javascript["semantic"]["freshness"], "possiblyStale",
        "{javascript}"
    );
    assert_eq!(javascript["semantic"]["available"], false, "{javascript}");
    assert_eq!(plain["disposition"], "staleTarget", "{plain}");
    assert_eq!(plain["boundaryReason"], "stale", "{plain}");
    assert_eq!(plain["freshness"], "possiblyStale", "{plain}");
    assert!(due);
}

/// #1248 PR 2 review: the raw proof's fact digest and the payload's content hash are read as
/// BLOBs and decoded strictly, so a stored digest of the wrong length fails the tuple read and the
/// Architecture read as typed corruption, never as a 62-digit string. The corruption is applied
/// below the column CHECKs, as a damaged file would hold it.
#[test]
fn a_wrong_length_raw_or_payload_digest_fails_reads_and_architecture_typed() {
    let files = ["src/lib.js", "src/main.js"];
    for corruption in [
        "UPDATE semantic_raw_proofs SET fact_digest=substr(fact_digest,1,31) WHERE rowid IN (SELECT r.rowid FROM semantic_raw_proofs r JOIN semantic_provenance p ON p.capture_id=r.capture_id AND p.derived_from_provenance_id=r.proof_id)",
        "UPDATE semantic_payloads SET content_hash=substr(content_hash,1,31) WHERE payload_id IN (SELECT payload_id FROM semantic_provenance)",
    ] {
        // Each read meets the corruption first: a typed failure also schedules recovery.
        for read in ["architecture", "semantic_at"] {
            let (world, _) = real_fixture_world("issue444-javascript-calls", &files);
            let (pin, _) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
            let architecture = || {
                world
                    .store
                    .evidence_response()
                    .unwrap()
                    .architecture_response(
                        "references",
                        &json!({"expectedBasis": pin}),
                        &mut || Ok(()),
                    )
            };
            // Before the corruption the Architecture read carries derived semantic evidence.
            let before = architecture().unwrap();
            assert!(
                before.to_string().contains("\"derivedFrom\":{"),
                "no derived Architecture evidence: {before}"
            );
            let db = rusqlite::Connection::open(&world.index_db).unwrap();
            db.pragma_update(None, "ignore_check_constraints", "ON")
                .unwrap();
            assert!(db.execute(corruption, []).unwrap() > 0, "{corruption}");
            drop(db);
            let error = if read == "architecture" {
                architecture().unwrap_err()
            } else {
                world.store.semantic_at(pin).unwrap_err()
            };
            assert!(
                format!("{error:#}").contains("incompatible_index: invalid digest BLOB length"),
                "{corruption} {read}: {error:#}"
            );
            assert!(
                world.store.recovery_pending_for_tests(),
                "{corruption} {read}"
            );
        }
    }
}

/// Architecture wire evidence keeps the imported proof's identity beside native N.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn architecture_wire_preserves_canonical_proof_identity_at_current_and_older_basis() {
    use trellis::model::SemanticStatus;
    let files = ["src/lib.js", "src/main.js"];
    let (world, _) = real_fixture_world("issue444-javascript-calls", &files);
    let (p, producer) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
    let published = world.store.semantic_at(p).unwrap();
    let (native_p, _) = world.store.retained_native_snapshot_at(p).unwrap();
    let helper_call = native_p
        .calls
        .iter()
        .find(|call| {
            call.document.path == "src/main.js" && call.spelling.as_deref() == Some("helper")
        })
        .unwrap();
    let binding = published
        .call_bindings
        .iter()
        .find(|binding| binding.call_id.as_deref() == Some(helper_call.id.as_str()))
        .unwrap();
    let proof = published
        .provenance
        .iter()
        .find(|proof| proof.id == binding.provenance_id)
        .unwrap();
    assert_eq!(proof.freshness, Freshness::Fresh);
    assert!(proof.basis.is_some());
    assert!(proof.derived_from.is_some());
    let trellis::semantic_evidence::Target::Internal {
        syntax_id,
        document,
        revision_id,
    } = binding.declared_target.as_ref().unwrap()
    else {
        panic!("real helper call must have an internal target");
    };
    assert_eq!(document.path, "src/lib.js");
    assert_eq!(revision_id, &native_p.revision.id);
    assert!(binding.candidates.is_empty());
    assert!(binding.possible_dispatch.is_empty());
    let historical_targets = json!([{"role":"declared","kind":"internal",
        "language":document.language,"path":document.path,"syntaxId":syntax_id,
        "revisionId":revision_id}]);
    fs::create_dir_all(world.root.join(".trellis")).unwrap();
    fs::write(
        world.root.join(".trellis/rules.toml"),
        r#"version = 1
[roles.entry]
select = { name = "caller", language = ["javascript"] }
[roles.helper]
select = { name = "helper", language = ["javascript"] }
[[rules]]
id = "entry-must-not-call-helper"
for_each = "entry"
forbid = [{ calls = "helper" }]
"#,
    )
    .unwrap();
    // The startup channel holds the writer before capture. Architecture has its own
    // owner and can publish P and N cores while startup remains held; no S is driven.
    let mut mcp = McpSession::start(&world, 600);
    mcp.catalog();
    let mut pin = p;
    for historical in [false, true] {
        if historical {
            write_files(
                &world.root,
                &[(
                    "src/pending.js",
                    "export function pending() { return missing(); }\n",
                )],
            );
            let (graph, native, capture) = index_workspace_bundle(
                &IndexOptions::new(world.root.clone()),
                world.store.root_id(),
                &world.cancel,
                |_| {},
            )
            .unwrap();
            let leader = world.store.publication_for_tests().unwrap();
            pin = world
                .store
                .publish_native(&graph, &capture, &native, &leader, p, &world.cancel)
                .unwrap();
            drop(leader);
            assert_ne!(pin, p);
            assert_ne!(native.revision.id, native_p.revision.id);
            for path in files {
                let projection = world
                    .store
                    .semantic_projection_at(pin, &producer, "javascript", path)
                    .unwrap()
                    .unwrap();
                assert_eq!(projection.semantic_status, SemanticStatus::OlderBasis);
                assert_eq!(projection.current_pin, pin);
                assert_eq!(projection.semantic_basis_pin, p);
                assert_eq!(projection.basis_native_revision_id, native_p.revision.id);
            }
            let pending = world
                .store
                .semantic_projection_at(pin, &producer, "javascript", "src/pending.js")
                .unwrap()
                .unwrap();
            assert_eq!(pending.semantic_status, SemanticStatus::CatchingUp);
        }
        let basis = json!(pin);
        // #660: the evidence tools list the answer's pending languages from committed data.
        // The retained P batch finishes, so JavaScript is only catching up at the later head.
        let expected_status = if historical {
            json!([{"language":"javascript","state":"catchingUp","reason":"re-import pending"}])
        } else {
            json!([])
        };
        for tool in [
            "trellis_declaration",
            "trellis_outgoing_calls",
            "trellis_incoming_calls",
            "trellis_call_graph",
        ] {
            let answer = mcp.success(
                tool,
                json!({"schemaVersion":1,"expectedBasis":basis,"symbolId":syntax_id}),
            );
            assert_eq!(
                answer["semanticStatus"], expected_status,
                "{tool}: {answer}"
            );
        }
        let arguments = json!({"schemaVersion":1,"expectedBasis":basis,"limit":50});
        let references = mcp.success("trellis_references", arguments.clone());
        let checked = mcp.success("trellis_rules_check", arguments.clone());
        let instance = checked["data"]["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|instance| instance["rule"] == "entry-must-not-call-helper")
            .unwrap();
        assert_eq!(instance["status"], "deviates", "{checked}");
        let mut explain_arguments = arguments;
        explain_arguments["rule"] = instance["rule"].clone();
        explain_arguments["target"] = instance["target"].clone();
        let explained = mcp.success("trellis_rules_explain", explain_arguments);
        let (native, _) = world.store.retained_native_snapshot_at(pin).unwrap();
        for reply in [&references, &checked, &explained] {
            assert_eq!(reply["evidenceBasis"], basis, "{reply}");
            assert_eq!(reply["data"]["indexGeneration"], basis["indexGeneration"]);
            assert_eq!(reply["data"]["indexRevision"], basis["indexRevision"]);
            // #932: the projected documents are counted by read status, not listed: the
            // two older-basis sources and the pending one.
            let status = if historical {
                json!({"olderBasis":files.len(),"catchingUp":1,"needsReimport":0})
            } else {
                json!({"olderBasis":0,"catchingUp":0,"needsReimport":0})
            };
            assert_eq!(reply["data"]["semanticDocumentStatus"], status, "{reply}");
            assert!(reply["data"].get("semanticDocuments").is_none(), "{reply}");
            assert_eq!(reply["data"]["partial"], historical, "{reply}");
        }
        let sites: Vec<_> = references["data"]["production"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["provenanceId"] == proof.id)
            .collect();
        assert!(!sites.is_empty(), "{references}");
        for site in &sites {
            assert_eq!(site["mapping"], "semantic");
            assert_eq!(site["callId"], helper_call.id);
        }
        let mut evidence: Vec<Value> = sites.into_iter().cloned().collect();
        for reply in [&checked, &explained] {
            let constraint = &reply["data"]["instances"][0]["constraints"][0];
            let rows = constraint["evidence"].as_array().unwrap();
            let semantic: Vec<_> = rows
                .iter()
                .filter(|row| row["provenanceId"] == proof.id)
                .collect();
            assert!(!semantic.is_empty(), "{reply}");
            // #725: rule rows refer to the page's basis table; put the basis back.
            let bases = reply["data"]["semanticBases"].as_array().unwrap();
            evidence.extend(semantic.into_iter().map(|row| {
                let mut row = row.clone();
                let fields = row.as_object_mut().unwrap();
                assert!(!fields.contains_key("basis"), "{reply}");
                let index = fields.remove("basisRef").unwrap().as_u64().unwrap() as usize;
                let mut basis = bases[index].clone();
                assert_eq!(basis["ref"], index);
                basis.as_object_mut().unwrap().remove("ref");
                fields.insert("basis".into(), basis);
                row
            }));
            // Native declarations and calls remain measured N facts, not derived proofs.
            for kind in ["declaration", "call"] {
                let row = rows.iter().find(|row| row["kind"] == kind).unwrap();
                let expected = if kind == "declaration" {
                    let declaration = native
                        .declarations
                        .iter()
                        .find(|declaration| json!(declaration.syntax_id) == row["syntaxId"])
                        .unwrap();
                    json!({"document":declaration.document,"revisionId":declaration.revision_id,
                        "range":declaration.range,"kind":"declaration",
                        "syntaxId":declaration.syntax_id,"callId":null,
                        "provenanceId":declaration.provenance_id,
                        "caller":null,"callerReason":"syntax_only"})
                } else {
                    let call = native
                        .calls
                        .iter()
                        .find(|call| json!(call.id) == row["callId"])
                        .unwrap();
                    let caller = native
                        .declarations
                        .iter()
                        .find(|declaration| declaration.syntax_id == call.owner_syntax_id)
                        .unwrap();
                    assert_eq!(caller.name.as_deref(), Some("caller"));
                    json!({"document":call.document,"revisionId":call.revision_id,
                        "range":call.range,"kind":"call","syntaxId":call.owner_syntax_id,
                        "callId":call.id,"provenanceId":call.provenance_id,
                        "caller":{"stableLookupKey":"src/main.js::caller",
                            "syntaxId":caller.syntax_id,"name":caller.name,"document":caller.document},
                        "callerReason":null})
                };
                assert_eq!(row, &expected);
            }
        }
        for row in evidence {
            assert_eq!(row["provenanceId"], proof.id);
            assert_eq!(row["basis"], json!(proof.basis));
            assert_eq!(row["derivedFrom"], json!(proof.derived_from));
            assert_eq!(row["historicalContentHash"], proof.content_hash);
            assert_eq!(row["historicalFreshness"], json!(proof.freshness));
            assert_eq!(row["evidenceKind"], json!(proof.evidence_kind));
            assert!(row.get("captureId").is_none(), "{row}");
            if historical {
                assert_eq!(row["freshness"], "possiblyStale");
                assert_eq!(row["projection"]["currentPin"], basis);
                assert_eq!(row["projection"]["semanticBasisPin"], json!(p));
                assert_eq!(
                    row["projection"]["basisNativeRevisionId"],
                    native_p.revision.id
                );
                assert_eq!(row["projection"]["semanticStatus"], "olderBasis");
                assert_eq!(row["historicalTargets"], historical_targets);
                assert_eq!(
                    row["historicalJoin"]["revisionId"],
                    binding.join.anchor.revision_id
                );
                if row["kind"] == "semanticBinding" {
                    assert_eq!(row["revisionId"], proof.revision_id);
                }
            } else {
                assert_eq!(row["freshness"], json!(proof.freshness));
                assert!(row["projection"].is_null(), "{row}");
            }
        }
    }
    // The causal startup hold, not an elapsed quiet period, kept N selected until now.
    assert_eq!(world.store.index_baseline().unwrap(), pin);
    mcp.finish();
}

/// #599: enumerate the live catalog, not a hand-picked subset of MCP tools. All responses
/// (including bootstrap and argument failures) go through McpSession's catalog validator.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_advertised_mcp_tool_matches_the_catalog_on_real_imports() {
    for language in ["rust", "javascript"] {
        let (world, caller, path, producer) = if language == "rust" {
            (
                partial_calls_mcp_world(),
                "run",
                "src/lib.rs",
                "rust-analyzer".to_owned(),
            )
        } else {
            let files = ["src/lib.js", "src/main.js"];
            let (world, _) = real_fixture_world("issue444-javascript-calls", &files);
            let (_, producer) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
            (world, "caller", "src/main.js", producer)
        };
        fs::create_dir_all(world.root.join(".trellis")).unwrap();
        fs::write(
            world.root.join(".trellis/rules.toml"),
            format!(
                r#"version = 1
[roles.entry]
select = {{ name = "{caller}", language = ["{language}"] }}
[roles.helper]
select = {{ name = "helper", language = ["{language}"] }}
[[rules]]
id = "entry-must-not-call-helper"
for_each = "entry"
forbid = [{{ calls = "helper" }}]
"#
            ),
        )
        .unwrap();
        let ids = declaration_ids(&world);
        let mut mcp = McpSession::start_with_readiness(
            &world,
            599,
            true,
            trellis::mcp::catalog::ToolSet::Classic,
        );
        let catalog = mcp.catalog();
        // Startup may republish/rejoin. Use its settled head, and prove the real import
        // survived rather than silently exercising a syntax-only replacement.
        let published = world
            .store
            .semantic_at(world.store.index_baseline().unwrap())
            .unwrap();
        assert!(published.producers.iter().any(|p| p.id == producer));
        assert!(published.call_bindings.iter().any(|b| b.call_id.is_some()));
        let pin = world.store.index_baseline().unwrap();
        let basis = json!({"indexGeneration":pin.index_generation.to_string(),
            "indexRevision":pin.index_revision});
        let pinned = |extra: Value| {
            let mut args = json!({"schemaVersion":1,"expectedBasis":basis});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            args
        };
        for advertised in catalog.as_array().unwrap() {
            let name = advertised["name"].as_str().unwrap();
            match name {
                "trellis_workspace_describe" => {
                    let reply = mcp.success(name, json!({"schemaVersion":1}));
                    assert_eq!(reply["evidenceBasis"], basis);
                    let status = reply["data"]["languages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|status| status["language"] == language)
                        .unwrap();
                    assert_eq!(status["semantic"]["available"], true);
                    assert_eq!(status["semantic"]["producerId"], producer);
                    assert!(status["semantic"]["coverage"]["selected"].as_u64().unwrap() > 0);
                    if language == "rust" {
                        assert!(status["semantic"]["coverage"]["partial"].as_u64().unwrap() > 0);
                        assert!(status["semantic"]["partialReasons"].is_object());
                    }
                }
                "trellis_find_symbols" | "trellis_search_symbols" => {
                    let field = if name == "trellis_find_symbols" {
                        "symbols"
                    } else {
                        "hits"
                    };
                    let full = mcp.success(name, pinned(json!({"query":"helper"})));
                    let small = mcp.success(name, pinned(json!({"query":"helper","limit":1})));
                    let items = full["data"][field].as_array().unwrap();
                    assert!(!items.is_empty(), "{name}: {full}");
                    assert!(items.iter().any(|item| item["symbolId"] == ids["helper"]));
                    assert_eq!(small["data"][field].as_array().unwrap(), &items[..1]);
                }
                "trellis_declaration" => {
                    let reply = mcp.success(name, pinned(json!({"symbolId":ids[caller]})));
                    assert_eq!(reply["data"]["declaration"]["syntaxId"], ids[caller]);
                    assert_eq!(reply["data"]["declaration"]["name"], caller);
                }
                "trellis_outgoing_calls" | "trellis_incoming_calls" => {
                    let incoming = name == "trellis_incoming_calls";
                    let field = if incoming { "callers" } else { "calls" };
                    let id = &ids[if incoming { "helper" } else { caller }];
                    // Compact rows are slim (#1700): each mode is compared with itself.
                    let mut expected = [None, None];
                    for explicit in [false, true] {
                        for compact in [false, true] {
                            for limit in [None, Some(1)] {
                                let mut args = pinned(json!({"symbolId":id,"compact":compact}));
                                if explicit {
                                    args["semanticProducerId"] = json!(producer);
                                }
                                if let Some(limit) = limit {
                                    args["limit"] = json!(limit);
                                }
                                let reply = mcp.success(name, args);
                                let items = reply["data"][field].as_array().unwrap();
                                assert!(!items.is_empty(), "{name}: {reply}");
                                for proof in ["coverage", "provenance", "semanticBases"] {
                                    assert_eq!(
                                        reply["data"].get(proof).is_none(),
                                        compact,
                                        "{name}: compact={compact}: {proof}"
                                    );
                                }
                                for item in items {
                                    for proof in ["binding", "semanticBasisRef"] {
                                        if compact {
                                            assert!(
                                                item.get(proof).is_none(),
                                                "{name}: {proof}: {item}"
                                            );
                                        }
                                    }
                                }
                                if limit.is_some() {
                                    assert_eq!(items.len(), 1);
                                } else {
                                    let defaults = &reply["data"]["defaults"];
                                    let tier = |item: &Value| {
                                        item.get("evidenceTier")
                                            .unwrap_or(&defaults["evidenceTier"])
                                            .clone()
                                    };
                                    let identities: Vec<_> = items
                                        .iter()
                                        .map(|item| {
                                            if compact {
                                                json!([item["line"], item["target"], tier(item)])
                                            } else {
                                                json!([
                                                    item["callId"],
                                                    item["targetId"],
                                                    item["evidenceTier"]
                                                ])
                                            }
                                        })
                                        .collect();
                                    let expected = &mut expected[usize::from(compact)];
                                    if let Some(expected) = expected {
                                        assert_eq!(&identities, expected);
                                    } else {
                                        *expected = Some(identities);
                                    }
                                    assert!(
                                        items.iter().any(|item| tier(item) == "semantic"),
                                        "{name}: {reply}"
                                    );
                                    if !compact {
                                        assert!(
                                            items
                                                .iter()
                                                .any(|item| item["binding"]["resolution"]
                                                    == "resolved"),
                                            "{name}: {reply}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                "trellis_read_source" => {
                    let source = fs::read_to_string(world.root.join(path)).unwrap();
                    use sha2::Digest;
                    let hash = hex::encode(sha2::Sha256::digest(source.as_bytes()));
                    let reply = mcp.success(
                        name,
                        pinned(json!({"path":path,"startLine":1,
                        "endLine":source.lines().count(),"expectedContentHash":hash})),
                    );
                    assert_eq!(reply["data"]["text"], source);
                }
                // #818: no viewer reads status in this fixture, so a checked target is
                // `no_viewer`; a missing path is `not_found`. Both are typed answers.
                "trellis_show" => {
                    let reply =
                        mcp.success(name, pinned(json!({"view":"source","path":path,"line":1})));
                    assert_eq!(reply["data"]["outcome"], "no_viewer", "{reply}");
                    let reply = mcp.success(
                        name,
                        pinned(json!({"view":"source","path":"absent.rs","line":1})),
                    );
                    assert_eq!(reply["data"]["outcome"], "not_found", "{reply}");
                }
                "trellis_metrics" => {
                    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
                        let reply = mcp.success(name, pinned(json!({"metric":metric,"limit":50})));
                        assert_eq!(reply["evidenceBasis"], basis);
                        assert_eq!(reply["data"]["metricsVersion"], "metrics:v1");
                        assert_eq!(reply["data"]["metric"], metric);
                        let rows = reply["data"]["declarations"].as_array().unwrap();
                        assert!(!rows.is_empty(), "{reply}");
                        assert!(rows.iter().all(|row| row["language"] == language));
                        assert!(rows.windows(2).all(|pair| {
                            pair[0]["value"].as_u64().unwrap() >= pair[1]["value"].as_u64().unwrap()
                        }));
                        assert_eq!(
                            reply["data"]["eligibleCount"],
                            reply["data"]["crossingCount"]
                        );
                        assert_eq!(
                            reply["data"]["page"]["total"],
                            reply["data"]["crossingCount"]
                        );
                        assert_eq!(reply["partial"], true);
                        assert_eq!(reply["truncated"], false);
                    }
                }
                // #851: these fixtures have no app manifests, so nothing is extracted and
                // the answer says so; an unknown app is a typed `not_found`.
                "trellis_endpoints" => {
                    let reply = mcp.success(name, pinned(json!({})));
                    assert_eq!(reply["data"]["evidence"], "structural", "{reply}");
                    assert_eq!(reply["data"]["extracted"], false, "{reply}");
                    assert_eq!(reply["data"]["endpoints"], json!([]));
                    let unknown = mcp.call(name, pinned(json!({"app":"absent"})));
                    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
                }
                // #1373: the pinned revision against itself, under the fixture's rules: an
                // empty diff, at that pin, validated against the catalog on finish.
                "trellis_rules_diff" => {
                    let reply = mcp.success(name, pinned(json!({"base":basis})));
                    assert_eq!(reply["evidenceBasis"], basis, "{reply}");
                    assert_eq!(reply["data"]["rulesDiffVersion"], "rules-diff:v1");
                    assert_eq!(reply["data"]["base"], basis);
                    // A revision against itself changes nothing: its deviations are unchanged.
                    let counts = &reply["data"]["counts"];
                    for change in ["new", "fixed", "unconfirmed", "exceptions"] {
                        assert_eq!(counts[change], 0, "{reply}");
                    }
                    let unchanged = reply["data"]["unchanged"].as_array().unwrap();
                    assert_eq!(counts["unchanged"], unchanged.len(), "{reply}");
                    assert_eq!(reply["data"]["page"]["total"], unchanged.len());
                    for row in unchanged {
                        assert_eq!(row["base"], row["head"], "{row}");
                    }
                }
                "trellis_call_graph" => {
                    // #665: the compact graph keeps the full graph's nodes and edge
                    // identities and drops proofs; both modes validate against the catalog.
                    let mut full = None;
                    for compact in [false, true] {
                        for explicit in [false, true] {
                            for max_calls in [None, Some(1)] {
                                let mut args =
                                    pinned(json!({"symbolId":ids[caller],"compact":compact}));
                                if explicit {
                                    args["semanticProducerId"] = json!(producer);
                                }
                                if let Some(cap) = max_calls {
                                    args["maxCalls"] = json!(cap);
                                }
                                let reply = mcp.success(name, args);
                                let result = &reply["data"]["result"];
                                let edges = result["edges"].as_array().unwrap();
                                assert!(!edges.is_empty(), "{reply}");
                                for proof in ["coverage", "provenance"] {
                                    assert_eq!(result.get(proof).is_none(), compact, "{proof}");
                                }
                                assert_eq!(reply["data"].get("semanticBases").is_none(), compact);
                                if max_calls.is_some() {
                                    assert_eq!(edges.len(), 1);
                                    continue;
                                }
                                assert!(result["nodes"].as_array().unwrap().len() > 1);
                                let resolution = |edge: &Value| {
                                    if compact {
                                        edge["resolution"].clone()
                                    } else {
                                        edge["binding"]["resolution"].clone()
                                    }
                                };
                                assert!(edges.iter().any(|edge| resolution(edge) == "resolved"));
                                // #1672: call IDs are full-only; a compact edge leaves out
                                // the fields `result.defaults` holds.
                                let decoded = |edge: &Value, field: &str| {
                                    edge.get(field)
                                        .unwrap_or(&result["defaults"][field])
                                        .clone()
                                };
                                for edge in edges {
                                    assert_eq!(edge["call"].get("id").is_none(), compact, "{edge}");
                                }
                                let identities: Vec<_> = edges
                                    .iter()
                                    .map(|edge| {
                                        json!([
                                            edge["call"]["spelling"],
                                            edge["from"],
                                            edge["to"],
                                            edge["visit"],
                                            decoded(edge, "boundaryReason"),
                                            decoded(edge, "callSiteCount"),
                                            resolution(edge)
                                        ])
                                    })
                                    .collect();
                                if let Some(full) = &full {
                                    assert_eq!(&identities, full);
                                } else {
                                    full = Some(identities);
                                }
                            }
                        }
                    }
                }
                "trellis_references" | "trellis_rules_check" | "trellis_rules_explain" => {
                    let fields: &[&str] = if name == "trellis_references" {
                        &[
                            "modules",
                            "externalPackages",
                            "production",
                            "tests",
                            "unresolved",
                        ]
                    } else {
                        &["instances", "testOnly", "unassigned", "externalPackages"]
                    };
                    let flatten =
                        |reply: &Value| -> Vec<Value> {
                            fields
                                .iter()
                                .flat_map(|field| {
                                    reply["data"][*field].as_array().unwrap().iter().map(
                                        move |item| {
                                            // #1790: a page marks the first row of each array
                                            // with the answer's status, wherever the page starts.
                                            let mut item = item.clone();
                                            if let Some(row) = item.as_object_mut() {
                                                row.remove("list");
                                            }
                                            json!([field, item])
                                        },
                                    )
                                })
                                .collect()
                        };
                    for scoped in [false, true] {
                        let assert_rule_scope = |reply: &Value| {
                            if name != "trellis_rules_check" || !scoped {
                                return;
                            }
                            for field in ["instances", "testOnly"] {
                                assert!(
                                    reply["data"][field]
                                        .as_array()
                                        .unwrap()
                                        .iter()
                                        .all(|item| item["target"]["path"] == path),
                                    "{reply}"
                                );
                            }
                            assert!(
                                reply["data"]["unassigned"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .all(|item| item["path"] == path),
                                "{reply}"
                            );
                        };
                        if scoped && name == "trellis_rules_explain" {
                            continue;
                        }
                        let mut args = pinned(json!({}));
                        if scoped {
                            args["paths"] = json!([path]);
                        }
                        if name == "trellis_rules_explain" {
                            // Use the exact identity from the checker, not an invented source set.
                            let check = mcp.success("trellis_rules_check", pinned(json!({})));
                            let instance = check["data"]["instances"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .find(|item| item["rule"] == "entry-must-not-call-helper")
                                .unwrap();
                            args["rule"] = instance["rule"].clone();
                            args["target"] = instance["target"].clone();
                        }
                        let full = mcp.success(name, args.clone());
                        assert_rule_scope(&full);
                        if name == "trellis_rules_check" && language == "javascript" {
                            let has_library = full["data"]["unassigned"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|item| item["path"] == "src/lib.js");
                            assert_eq!(has_library, !scoped, "{full}");
                        }
                        if name == "trellis_references" {
                            // References are module edges: the Rust fixture's bound calls
                            // stay in one module and therefore do not create reference edges.
                            if language == "javascript" {
                                assert!(
                                    full["data"]["counts"]["semanticSites"].as_u64().unwrap() > 0,
                                    "{full}"
                                );
                            }
                            assert!(
                                full["data"]["semanticProducers"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|p| p["language"] == language
                                        && p["producerId"] == producer)
                            );
                            if scoped {
                                assert_eq!(full["data"]["counts"]["scannedDocuments"], 1);
                                for field in ["production", "tests"] {
                                    assert!(
                                        full["data"][field]
                                            .as_array()
                                            .unwrap()
                                            .iter()
                                            .all(|edge| edge["source"]["path"] == path)
                                    );
                                }
                            }
                            if language == "rust" {
                                assert_eq!(full["data"]["modules"].as_array().unwrap().len(), 1);
                                assert_eq!(full["data"]["modules"][0]["identity"]["path"], path);
                                assert_eq!(full["data"]["production"], json!([]));
                                assert_eq!(full["data"]["tests"], json!([]));
                            }
                        } else {
                            let instance = full["data"]["instances"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .find(|item| item["rule"] == "entry-must-not-call-helper")
                                .unwrap();
                            assert_eq!(instance["status"], "deviates", "{full}");
                            // #664: the deviation rests on the producer's binding, so the
                            // answer does not say it is syntax-only.
                            fn semantic(value: &Value) -> bool {
                                match value {
                                    Value::Object(object) => {
                                        object.get("kind") == Some(&Value::from("semanticBinding"))
                                            || object.values().any(semantic)
                                    }
                                    Value::Array(items) => items.iter().any(semantic),
                                    _ => false,
                                }
                            }
                            assert!(semantic(instance), "{full}");
                            assert!(
                                full["warnings"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .all(|warning| warning["code"] != "syntaxOnly"),
                                "{name}: {}",
                                full["warnings"]
                            );
                        }
                        let whole = flatten(&full);
                        assert!(!whole.is_empty(), "{name}: {full}");
                        // The unchanged Rust fixture has only one reference module; its
                        // positive offset is terminal. JS also covers a nonempty suffix.
                        // #912: explain pages only its instance and that instance's own
                        // unassigned ends, so it may be one item; check covers the suffix.
                        if name == "trellis_rules_check"
                            || (language == "javascript" && name == "trellis_references")
                        {
                            assert!(whole.len() > 1);
                        }
                        assert_eq!(full["data"]["page"]["total"], whole.len());
                        assert!(full["data"]["page"]["nextOffset"].is_null());
                        // `limit` bounds evidence samples, NOT page size. Offset continues
                        // the flattened arrays; normal fixtures fit a single byte-bounded page.
                        let mut sampled = args.clone();
                        sampled["limit"] = json!(1);
                        let sample = mcp.success(name, sampled);
                        assert_rule_scope(&sample);
                        if name == "trellis_references" {
                            for field in ["production", "tests"] {
                                for edge in sample["data"][field].as_array().unwrap() {
                                    assert!(edge["sites"].as_array().unwrap().len() <= 1);
                                }
                            }
                        } else {
                            let instances = sample["data"]["instances"].as_array().unwrap();
                            assert!(!instances.is_empty());
                            for instance in instances {
                                assert!(instance["evidence"].as_array().unwrap().len() <= 1);
                            }
                        }
                        let mut terminal = args.clone();
                        terminal["offset"] = json!(whole.len());
                        let end = mcp.success(name, terminal);
                        assert_rule_scope(&end);
                        assert!(flatten(&end).is_empty());
                        assert!(end["data"]["page"]["nextOffset"].is_null());
                        for limit in [None, Some(1)] {
                            let mut continuation = args.clone();
                            continuation["offset"] = json!(1);
                            if let Some(limit) = limit {
                                continuation["limit"] = json!(limit);
                            }
                            let page = mcp.success(name, continuation);
                            assert_rule_scope(&page);
                            let tail = flatten(&page);
                            assert_eq!(tail.is_empty(), whole.len() == 1);
                            assert_eq!(page["data"]["page"]["offset"], 1);
                            assert_eq!(page["data"]["page"]["total"], whole.len());
                            assert!(page["data"]["page"]["nextOffset"].is_null());
                            if limit.is_none() {
                                assert_eq!(tail, whole[1..]);
                                assert!(!tail.contains(&whole[0]));
                                assert_eq!([whole[..1].to_vec(), tail].concat(), whole);
                            }
                            if limit.is_some() {
                                if name == "trellis_references" {
                                    for field in ["production", "tests"] {
                                        for edge in page["data"][field].as_array().unwrap() {
                                            assert!(edge["sites"].as_array().unwrap().len() <= 1);
                                        }
                                    }
                                } else {
                                    for instance in page["data"]["instances"].as_array().unwrap() {
                                        assert!(
                                            instance["evidence"].as_array().unwrap().len() <= 1
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                // #1376: the fixture's roles select declarations by name, so each is
                // conditional; it has no layers, so the path is in none.
                "trellis_rules_for" => {
                    let reply = mcp.success(name, json!({"schemaVersion":1,"paths":[path]}));
                    assert_eq!(reply["evidenceBasis"], basis, "{reply}");
                    let governed = &reply["data"]["paths"][0];
                    assert_eq!(governed["indexed"], true, "{reply}");
                    assert_eq!(governed["language"], language);
                    assert!(governed["layer"].is_null());
                    assert_eq!(
                        governed["roles"],
                        json!([
                            {"role":"entry","conditional":true,
                                "forEach":["entry-must-not-call-helper"],"targetOf":[]},
                            {"role":"helper","conditional":true,"forEach":[],
                                "targetOf":["entry-must-not-call-helper"]},
                        ])
                    );
                }
                _ => panic!("advertised MCP tool has no real-import contract case: {name}"),
            }
            let failed = mcp.call(name, json!({"schemaVersion":1,"unexpected":true}));
            assert_eq!(
                failed["error"]["code"], "invalid_request",
                "{name}: {failed}"
            );
            assert_eq!(failed["error"]["retryable"], false);
            assert!(failed.get("data").is_none());
        }
        mcp.finish();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_partial_import_outgoing_calls_match_the_catalog() {
    partial_import_calls_mcp("trellis_outgoing_calls", 5951).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_partial_import_incoming_calls_match_the_catalog() {
    partial_import_calls_mcp("trellis_incoming_calls", 5952).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_partial_import_call_graph_matches_the_catalog() {
    partial_import_calls_mcp("trellis_call_graph", 5953).await;
}

/// Owner ruling 2026-10-31 (#557) on real rust-analyzer bytes, identically in the staged and
/// in-memory joins. Inherent calls are direct, including through `self.m()`, `Type::f()` and
/// `assert!`; a trait object's and a type parameter's calls name the trait's declaration and
/// are dynamic; the statically selected trait impl stays unknown.
#[test]
fn real_rust_analyzer_dispatch_follows_the_measured_method_parent() {
    let world = world(|root| copy_tree(&Path::new(RUST_ANALYZER_DISPATCH).join("workspace"), root));
    let descriptor = rust_dispatch_batch(&world);
    let staged = rust_analyzer_publications(
        &world,
        &descriptor,
        &BatchLimits::PRODUCTION,
        "rust dispatch",
    );
    let calls = rust_calls(&world, &staged.call_bindings);
    let dispatch = |path: &str, callee: &str| -> Vec<String> {
        calls
            .iter()
            .filter(|call| call[0] == path && call[1] == callee)
            .map(|call| format!("{} {}", call[2], call[3]))
            .collect()
    };
    let (lib, shapes) = ("src/lib.rs", "src/shapes.rs");
    assert_eq!(dispatch(lib, "new"), ["Resolved Direct"]);
    // One through `assert!`, one plain.
    assert_eq!(
        dispatch(lib, "navigation_at"),
        ["Resolved Direct", "Resolved Direct"]
    );
    assert_eq!(dispatch(shapes, "navigation_in"), ["Resolved Direct"]);
    assert_eq!(dispatch(lib, "total"), ["Resolved Direct"]);
    // `shape.area()` on the trait object and `square.area()` on the concrete type.
    assert_eq!(
        dispatch(lib, "area"),
        ["Resolved Dynamic", "Resolved Unknown"]
    );
    assert_eq!(dispatch(lib, "twice"), ["Resolved Dynamic"]);
    assert_eq!(dispatch(shapes, "area"), ["Resolved Dynamic"]);
}

/// #557: call graph and Sequence expand through `navigation_at -> navigation_in`-shaped
/// inherent calls. A dynamic call shows the trait's declaration, marked dynamic, and neither
/// expands through it nor fans out to the implementation.
#[test]
fn real_rust_analyzer_inherent_calls_expand_and_trait_calls_stay_boundaries() {
    use trellis::graph_query::{BoundaryReason, GraphQuery, Visit};
    use trellis::semantic_evidence::Dispatch;
    let world = world(|root| copy_tree(&Path::new(RUST_ANALYZER_DISPATCH).join("workspace"), root));
    let (pin, admitted, _) = world.publish(&rust_dispatch_batch(&world)).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(pin).unwrap().producers[0]
        .id
        .clone();
    let id = |name: &str| dispatch_declaration(&world, name, None);
    let graph = |root: &str| {
        world
            .store
            .evidence_response()
            .unwrap()
            .graph_query(
                &GraphQuery {
                    root_syntax_id: root.to_owned(),
                    semantic_producer_id: Some(producer.clone()),
                    depth: 2,
                    max_nodes: 150,
                    max_calls: 500,
                    include_external: true,
                    include_tests: true,
                    app_paths: None,
                },
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .outcome
            .expect("contract success")
    };
    let nodes = |result: &trellis::graph_query::GraphResult| {
        result
            .nodes
            .iter()
            .map(|n| (n.declaration.syntax_id.clone(), n.depth))
            .collect::<Vec<_>>()
    };
    let (at, inner, scaled) = (id("navigation_at"), id("navigation_in"), id("scaled"));
    let deep = graph(&at);
    assert_eq!(
        nodes(&deep),
        [(at.clone(), 0), (inner.clone(), 1), (scaled.clone(), 2)]
    );

    // The trait's bodiless `area`: the only `area` whose parent is named.
    let declared = dispatch_declaration(&world, "area", Some("Shape"));
    let twice = id("twice");
    let total = id("total");
    let result = graph(&total);
    assert_eq!(nodes(&result), [(total.clone(), 0), (declared.clone(), 1)]);
    assert_eq!(result.edges.len(), 1);
    let edge = &result.edges[0];
    assert_eq!(edge.to.as_deref(), Some(declared.as_str()));
    assert_eq!(
        (edge.visit, edge.boundary_reason),
        (Visit::Boundary, BoundaryReason::Dispatch)
    );
    assert_eq!(edge.binding.as_ref().unwrap().dispatch, Dispatch::Dynamic);
    assert!(result.partial);

    // A provided method has a body, and the declaration still is not expanded through.
    let generic = id("generic");
    let result = graph(&generic);
    assert_eq!(nodes(&result), [(generic.clone(), 0), (twice.clone(), 1)]);
    assert!(result.edges.iter().all(|e| e.from == generic));

    // Sequence expands through `self.navigation_in(..)`, and the boundary names the
    // declaration in its evidence, with no lane and no expansion.
    let view = world.store.sequence_at(&at, pin, false).unwrap().unwrap();
    let lanes: Vec<_> = view.participants.iter().map(|p| p.id.clone()).collect();
    assert_eq!(lanes, [at.clone(), inner.clone(), scaled.clone()]);
    let view = world
        .store
        .sequence_at(&total, pin, false)
        .unwrap()
        .unwrap();
    let lanes: Vec<_> = view.participants.iter().map(|p| p.id.clone()).collect();
    assert_eq!(lanes, std::slice::from_ref(&total));
    let step = view
        .steps
        .iter()
        .find(|s| s.call_evidence.is_some())
        .unwrap();
    assert_eq!(step.target, None);
    assert!(step.children.is_empty());
    let evidence = step.call_evidence.as_ref().unwrap();
    assert_eq!(evidence.boundary_reason, BoundaryReason::Dispatch);
    assert_eq!(evidence.dispatch, Some(Dispatch::Dynamic));
    let target = evidence.dispatch_target.as_ref().unwrap();
    assert_eq!(target.id, declared);
    assert_eq!(target.name.as_deref(), Some("area"));
    assert_eq!(target.path, "src/shapes.rs");
}

/// #557: rejoin keeps the #470 rule, except that a method's `direct` needs a destination
/// classification: its `impl`'s bases and its modifiers are outside its syntax ID. An edit of
/// the target's document keeps the unchanged caller's free-function `direct` and trait
/// `dynamic`, and drops an inherent `direct` until the next import, whether or not the impl
/// gained a trait. A target that is gone leaves no classified call.
#[test]
fn rejoin_keeps_inherent_and_trait_dispatch_only_for_the_same_declaration() {
    let world = world(|root| copy_tree(&Path::new(RUST_ANALYZER_DISPATCH).join("workspace"), root));
    let (_, admitted, _) = world.publish(&rust_dispatch_batch(&world)).unwrap();
    drop(admitted);
    let lib_calls = |world: &World| {
        let head = world.store.index_baseline().unwrap();
        rust_calls(world, &world.store.semantic_at(head).unwrap().call_bindings)
            .into_iter()
            .filter(|call| call[0] == "src/lib.rs")
            .collect::<Vec<_>>()
    };
    let before = lib_calls(&world);
    let shapes = fs::read_to_string(world.root.join("src/shapes.rs")).unwrap();

    write_files(
        &world.root,
        &[("src/shapes.rs", &format!("{shapes}// edited\n"))],
    );
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    let expected: Vec<_> = before
        .iter()
        .cloned()
        .map(|mut call| {
            if ["new", "navigation_at"].contains(&call[1].as_str()) {
                call[3] = "Unknown".to_owned();
            }
            call
        })
        .collect();
    assert_eq!(lib_calls(&world), expected);

    // The impl gains a trait under the same method IDs: nothing keeps calling it direct.
    write_files(
        &world.root,
        &[(
            "src/shapes.rs",
            &shapes.replace("impl Square {", "pub trait Nav {}\nimpl Nav for Square {"),
        )],
    );
    world.republish_with_rejoin();
    assert_eq!(lib_calls(&world), expected);

    // The renamed method's declaration is gone, so the caller's call to it keeps no target.
    write_files(
        &world.root,
        &[(
            "src/shapes.rs",
            &shapes.replace("navigation_at", "navigation_renamed"),
        )],
    );
    world.republish_with_rejoin();
    assert!(
        lib_calls(&world)
            .iter()
            .filter(|call| call[1] == "navigation_at")
            .all(|call| call[3] == "Unknown")
    );
    assert!(lib_calls(&world).contains(&[
        "src/lib.rs".to_owned(),
        "total".to_owned(),
        "Resolved".to_owned(),
        "Direct".to_owned()
    ]));
}

/// #557: a witnessed LOCAL rejoin takes the same rule as a full one. Its reused rows are no
/// destination classification of a target in the edited document, so the method's `direct`
/// drops while the free function's holds.
#[test]
fn witnessed_local_rejoin_does_not_keep_a_method_direct_in_an_edited_document() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
            ],
        )
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g) = (symbol("r()."), symbol("impl#[S]f()."), symbol("g()."));
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact(
        "rust",
        vec![
            DocSpec::new("src/a.rs")
                .occurrence(&[0, 3, 4], &[], &r, 1)
                .occurrence(&[0, 15, 16], &[], &f, 0)
                .occurrence(&[0, 20, 21], &[], &g, 0)
                .symbol(&r, 17, &[]),
            DocSpec::new("src/b.rs")
                .occurrence(&[1, 12, 13], &[], &f, 1)
                .occurrence(&[2, 3, 4], &[], &g, 1)
                .symbol(&f, 26, &[])
                .symbol(&g, 17, &[]),
        ],
    );
    let descriptor = world.write(&fixture);
    drop(world.publish(&descriptor).unwrap());
    let calls = |world: &World| {
        let head = world.store.index_baseline().unwrap();
        rust_calls(world, &world.store.semantic_at(head).unwrap().call_bindings)
    };
    let call = |callee: &str, dispatch: &str| {
        ["src/a.rs", callee, "Resolved", dispatch].map(str::to_owned)
    };
    assert_eq!(calls(&world), [call("f", "Direct"), call("g", "Direct")]);

    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    write_files(
        &world.root,
        &[(
            "src/b.rs",
            "struct S;\nimpl T for S { fn f(&self) { } }\nfn g() { }\n",
        )],
    );
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(calls(&world), [call("f", "Unknown"), call("g", "Direct")]);
}

/// A declaration rule over the dispatch fixture: `concrete` must call `navigation_at`. Only a
/// `direct` internal binding is a hit; any other binding leaves the rule unknown.
const DISPATCH_RULES: &str = r#"version = 1
[roles.concrete]
select = { name = "concrete" }
[roles.nav]
select = { name = "navigation_at" }
[[rules]]
id = "concrete-navigates"
for_each = "concrete"
require = [{ calls = "nav" }]
"#;

/// #1279 (Decision 0021 D1 and D4 as amended 2026-11-21) on real rust-analyzer bytes: the first
/// comment edit of the document declaring the inherent methods `new` and `navigation_at` leaves
/// their caller's payload in place (S copies `src/lib.rs`), and every reader applies the #557
/// demotion at read time, as re-settling the caller would: the tuple read (MCP declaration and
/// show, CLI and web semantic views), the call graph's edge bindings, the sequence view, source
/// navigation (whose call rows are sized in SQL) and the architecture rules check. While the
/// edit stands the basis is possibly stale, so the graph, sequence and navigation stop at those
/// calls either way; the bindings they carry still show `unknown`. A later edit reads the same;
/// a revert to the captured bytes reads, and expands, `direct` again. The in-S oracle is on and
/// the head equals FULL after each step.
#[test]
fn readers_demote_a_capture_bound_direct_after_a_first_edit_and_restore_it_on_revert() {
    use trellis::graph_query::{BoundaryReason, GraphQuery, Visit};
    use trellis::navigation::{NavigationRequest, SourceSelector};
    use trellis::semantic_evidence::Dispatch;
    let world = world(|root| copy_tree(&Path::new(RUST_ANALYZER_DISPATCH).join("workspace"), root));
    let descriptor = rust_dispatch_batch(&world);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(pin).unwrap().producers[0]
        .id
        .clone();
    let concrete = dispatch_declaration(&world, "concrete", None);
    let methods = [
        dispatch_declaration(&world, "new", None),
        dispatch_declaration(&world, "navigation_at", None),
    ];
    let observe = |world: &World, direct: bool| {
        let head = world.store.index_baseline().unwrap();
        let expected = if direct {
            Dispatch::Direct
        } else {
            Dispatch::Unknown
        };
        // Tuple reads.
        let calls = rust_calls(world, &world.store.semantic_at(head).unwrap().call_bindings);
        for callee in ["new", "navigation_at"] {
            let found: Vec<_> = calls
                .iter()
                .filter(|call| call[0] == "src/lib.rs" && call[1] == callee)
                .collect();
            assert!(!found.is_empty(), "{callee}");
            assert!(
                found.iter().all(|call| call[3] == format!("{expected:?}")),
                "{callee}: {found:?}"
            );
        }
        // The call graph: a direct call expands, an unknown one is a dispatch boundary.
        let graph = world
            .store
            .evidence_response()
            .unwrap()
            .graph_query(
                &GraphQuery {
                    root_syntax_id: concrete.clone(),
                    semantic_producer_id: Some(producer.clone()),
                    depth: 1,
                    max_nodes: 150,
                    max_calls: 500,
                    include_external: true,
                    include_tests: true,
                    app_paths: None,
                },
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .outcome
            .expect("contract success");
        // Matched by the binding's declared target: after an edit the basis is possibly stale,
        // so every edge is a `stale` boundary with no `to`, and the projected dispatch shows in
        // the binding the edge carries.
        for method in &methods {
            let edges: Vec<_> = graph
                .edges
                .iter()
                .filter(|edge| {
                    matches!(
                        edge.binding.as_ref().and_then(|b| b.declared_target.as_ref()),
                        Some(trellis::semantic_evidence::Target::Internal { syntax_id, .. })
                            if syntax_id == method
                    )
                })
                .collect();
            assert!(!edges.is_empty(), "{method}");
            for edge in edges {
                assert_eq!(edge.binding.as_ref().unwrap().dispatch, expected);
                if direct {
                    assert_eq!(edge.to.as_deref(), Some(method.as_str()));
                    assert_eq!(edge.boundary_reason, BoundaryReason::None);
                } else {
                    assert_eq!(edge.visit, Visit::Boundary);
                    assert_ne!(edge.boundary_reason, BoundaryReason::None);
                }
            }
        }
        // The sequence view: a lane for each method only while its call is direct.
        let view = world
            .store
            .sequence_at(&concrete, head, false)
            .unwrap()
            .unwrap();
        for method in &methods {
            assert_eq!(
                view.participants.iter().any(|lane| &lane.id == method),
                direct,
                "{method}"
            );
        }
        // Source navigation on `concrete`'s first two calls: a call target only while direct.
        for line in [16, 17] {
            let navigation = world
                .store
                .navigation_at(&NavigationRequest::Source(SourceSelector {
                    expected_revision: head,
                    path: "src/lib.rs".into(),
                    line,
                    semantic_producer_id: Some(producer.clone()),
                    semantic_producer_policy: None,
                }))
                .unwrap();
            assert_eq!(
                navigation
                    .targets
                    .iter()
                    .any(|target| target.call_id.is_some() && methods.contains(&target.symbol.id)),
                direct,
                "line {line}: {:?}",
                navigation
                    .targets
                    .iter()
                    .map(|target| (&target.symbol.id, &target.symbol.name, &target.call_id))
                    .collect::<Vec<_>>()
            );
        }
        // The architecture rules check: only a direct binding is a hit. The rules are read at
        // request time; they are removed again before the next edit's capture.
        fs::create_dir_all(world.root.join(".trellis")).unwrap();
        fs::write(world.root.join(".trellis/rules.toml"), DISPATCH_RULES).unwrap();
        let response = world.store.evidence_response().unwrap();
        let check = response
            .architecture_response("check", &json!({"expectedBasis": head}), &mut || Ok(()))
            .unwrap();
        let check = response.finish(check).unwrap();
        drop(response);
        fs::remove_dir_all(world.root.join(".trellis")).unwrap();
        let row = check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["rule"] == "concrete-navigates")
            .unwrap();
        assert_eq!(
            row["status"],
            if direct { "conforms" } else { "unknown" },
            "{row}"
        );
    };
    observe(&world, true);
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    let shapes = fs::read_to_string(world.root.join("src/shapes.rs")).unwrap();
    for (edit, direct) in [
        (format!("{shapes}// edited\n"), false),
        (format!("{shapes}// edited twice\n"), false),
        (shapes.clone(), true),
    ] {
        let work = local_edit(&world, "src/shapes.rs", &edit, &counts);
        assert_eq!(work["witnessedRejoins"], 1, "{work}");
        assert!(
            copied(&work, "src/lib.rs"),
            "the caller's payload stays: {work}"
        );
        assert_head_matches_full(&world, &descriptor);
        observe(&world, direct);
    }
}

/// #1279 (Decision 0021 D1 as amended 2026-11-21): older-basis architecture evidence reads a
/// capture-bound call's dispatch at its semantic basis P, through the same projection as P's
/// tuple read, in its behavior and in its `historicalDispatch` wire metadata alike. After the
/// first comment edit of `src/shapes.rs` and its S at P, and again after the revert and its S, a
/// native N that adds an unrelated document is published with S held, so `src/lib.rs` is
/// older-basis evidence of P. Every `historicalDispatch` in N's references and in its rule
/// evidence then equals P's tuple-read dispatch of that call: `unknown` while the edit stands,
/// `direct` after the revert, never the stored `direct` alone.
#[test]
fn older_basis_architecture_reads_historical_dispatch_at_the_semantic_basis() {
    use trellis::model::SemanticStatus;
    use trellis::semantic_evidence::Dispatch;
    // Every `(callId, historicalDispatch)` anywhere in an answer.
    fn historical(value: &Value, out: &mut Vec<(Value, Value)>) {
        match value {
            Value::Object(fields) => {
                if let Some(dispatch) = fields.get("historicalDispatch") {
                    out.push((fields["callId"].clone(), dispatch.clone()));
                }
                fields.values().for_each(|v| historical(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| historical(v, out)),
            _ => {}
        }
    }
    let world = world(|root| copy_tree(&Path::new(RUST_ANALYZER_DISPATCH).join("workspace"), root));
    let descriptor = rust_dispatch_batch(&world);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(pin).unwrap().producers[0]
        .id
        .clone();
    let methods = [
        dispatch_declaration(&world, "new", None),
        dispatch_declaration(&world, "navigation_at", None),
    ];
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    let shapes = fs::read_to_string(world.root.join("src/shapes.rs")).unwrap();
    for (edit, direct, unrelated) in [
        (format!("{shapes}// edited\n"), false, "src/unrelated_a.rs"),
        (shapes.clone(), true, "src/unrelated_b.rs"),
    ] {
        let work = local_edit(&world, "src/shapes.rs", &edit, &counts);
        assert!(
            copied(&work, "src/lib.rs"),
            "the caller's payload stays: {work}"
        );
        let p = world.store.index_baseline().unwrap();
        // P's tuple read: the projected dispatch of each of `src/lib.rs`'s calls.
        let at_p = world.store.semantic_at(p).unwrap();
        let expected: std::collections::BTreeMap<String, Value> = at_p
            .call_bindings
            .iter()
            .filter(|binding| binding.join.anchor.document.path == "src/lib.rs")
            .map(|binding| {
                (
                    binding.call_id.clone().unwrap(),
                    serde_json::to_value(binding.dispatch).unwrap(),
                )
            })
            .collect();
        let method_calls: Vec<&String> = at_p
            .call_bindings
            .iter()
            .filter(|binding| {
                matches!(
                    binding.declared_target.as_ref(),
                    Some(trellis::semantic_evidence::Target::Internal { syntax_id, .. })
                        if methods.contains(syntax_id)
                )
            })
            .map(|binding| binding.call_id.as_ref().unwrap())
            .collect();
        assert!(!method_calls.is_empty());
        let projected = if direct {
            Dispatch::Direct
        } else {
            Dispatch::Unknown
        };
        for call in &method_calls {
            assert_eq!(
                expected[call.as_str()],
                serde_json::to_value(projected).unwrap()
            );
        }
        // N adds a document no payload names, with S held: `src/lib.rs` reads P as older basis.
        write_files(&world.root, &[(unrelated, "pub fn unrelated() {}\n")]);
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(world.root.clone()),
            world.store.root_id(),
            &world.cancel,
            |_| {},
        )
        .unwrap();
        let leader = world.store.publication_for_tests().unwrap();
        let n = world
            .store
            .publish_native(&graph, &capture, &native, &leader, p, &world.cancel)
            .unwrap();
        drop(leader);
        assert_ne!(n, p);
        let older = world
            .store
            .semantic_projection_at(n, &producer, "rust", "src/lib.rs")
            .unwrap()
            .unwrap();
        assert_eq!(older.semantic_status, SemanticStatus::OlderBasis);
        assert_eq!(older.semantic_basis_pin, p);
        fs::create_dir_all(world.root.join(".trellis")).unwrap();
        fs::write(world.root.join(".trellis/rules.toml"), DISPATCH_RULES).unwrap();
        let response = world.store.evidence_response().unwrap();
        let arguments = json!({"expectedBasis": n, "limit": 50});
        let mut answers = Vec::new();
        for kind in ["references", "check"] {
            let answer = response
                .architecture_response(kind, &arguments, &mut || Ok(()))
                .unwrap();
            answers.push((kind, response.finish(answer).unwrap()));
        }
        drop(response);
        fs::remove_dir_all(world.root.join(".trellis")).unwrap();
        for (kind, answer) in &answers {
            let mut found = Vec::new();
            historical(answer, &mut found);
            let methods_found = found
                .iter()
                .filter(|(call, _)| method_calls.iter().any(|m| call == &json!(m)))
                .count();
            assert!(methods_found > 0, "{kind}: {answer}");
            for (call, dispatch) in found {
                let call = call.as_str().unwrap();
                assert_eq!(
                    Some(&dispatch),
                    expected.get(call),
                    "{kind}: call {call} at basis {p:?}"
                );
            }
        }
        // The next step's capture sees neither the unrelated document nor N's pending work.
        fs::remove_file(world.root.join(unrelated)).unwrap();
    }
}

/// The witnessed path rejoins one document at a time, so "the reused documents" must still mean
/// all of them: a method call into a document the edit did not touch keeps its `direct`, as a
/// full rejoin keeps it.
#[test]
fn witnessed_local_rejoin_keeps_a_method_direct_in_an_unchanged_document() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
                ("src/c.rs", "fn other() { }\n"),
            ],
        )
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g) = (symbol("r()."), symbol("impl#[S]f()."), symbol("g()."));
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact(
        "rust",
        vec![
            DocSpec::new("src/a.rs")
                .occurrence(&[0, 3, 4], &[], &r, 1)
                .occurrence(&[0, 15, 16], &[], &f, 0)
                .occurrence(&[0, 20, 21], &[], &g, 0)
                .symbol(&r, 17, &[]),
            DocSpec::new("src/b.rs")
                .occurrence(&[1, 12, 13], &[], &f, 1)
                .occurrence(&[2, 3, 4], &[], &g, 1)
                .symbol(&f, 26, &[])
                .symbol(&g, 17, &[]),
            DocSpec::new("src/c.rs"),
        ],
    );
    let descriptor = world.write(&fixture);
    drop(world.publish(&descriptor).unwrap());
    let counts = world._state.path().join("work-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    let work = local_edit(&world, "src/c.rs", "fn other() { let _ = 1; }\n", &counts);
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    let head = world.store.index_baseline().unwrap();
    let call = |callee: &str| ["src/a.rs", callee, "Resolved", "Direct"].map(str::to_owned);
    assert_eq!(
        rust_calls(
            &world,
            &world.store.semantic_at(head).unwrap().call_bindings
        ),
        [call("f"), call("g")]
    );
}

/// #826: a reference rust-analyzer batch where `src/a.rs` depends on `src/b.rs` (so an edit to
/// B makes A a pending dependent the witness settles) and `src/c.rs` depends on nothing.
fn issue_826_world() -> (World, (PathBuf, String)) {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
                ("src/c.rs", "fn other() { }\n"),
            ],
        )
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g) = (symbol("r()."), symbol("impl#[S]f()."), symbol("g()."));
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact(
        "rust",
        vec![
            DocSpec::new("src/a.rs")
                .occurrence(&[0, 3, 4], &[], &r, 1)
                .occurrence(&[0, 15, 16], &[], &f, 0)
                .occurrence(&[0, 20, 21], &[], &g, 0)
                .symbol(&r, 17, &[]),
            DocSpec::new("src/b.rs")
                .occurrence(&[1, 12, 13], &[], &f, 1)
                .occurrence(&[2, 3, 4], &[], &g, 1)
                .symbol(&f, 26, &[])
                .symbol(&g, 17, &[]),
            DocSpec::new("src/c.rs"),
        ],
    );
    let descriptor = world.write(&fixture);
    drop(world.publish(&descriptor).unwrap());
    (world, descriptor)
}

/// The witnessed settlement's live budget (`unit_expansion_bytes`, through the test-support
/// `TRELLIS_TEST_WITNESS_JOIN_LIMITS`) for #826's fallback tests. Since #865 the witness charges
/// a pending dependent what FULL charges, so no shared limit admits FULL and denies the witness;
/// this one lowers the witnessed settlement's alone, below what A's settlement needs.
const ISSUE_826_WITNESS_LIMITS: &str = r#"{"unit_expansion_bytes":24576}"#;

/// Turns on `world`'s work counts at `counts` and its in-S oracle, with `limits` (or
/// production limits) for every operation and no separate witnessed settlement limit.
fn issue_826_env(world: &World, counts: &Path, limits: Option<&str>) {
    world.store.update_semantic_test_hooks_for_tests(|hooks| {
        hooks.work_counts_file = Some(counts.to_owned());
        hooks.full_oracle = true;
        hooks.witness_join_limits = None;
        hooks.semantic_limits = limits.map(str::to_owned);
    });
}

/// Lowers `world`'s witnessed settlement live budget alone (`ISSUE_826_WITNESS_LIMITS`).
fn issue_826_witness_limit(world: &World) {
    world.store.update_semantic_test_hooks_for_tests(|hooks| {
        hooks.witness_join_limits = Some(ISSUE_826_WITNESS_LIMITS.to_owned())
    });
}

fn assert_head_matches_full(world: &World, descriptor: &(PathBuf, String)) {
    assert_eq!(world.rejoin_failures(), 0);
    assert_delayed_import_matches_full(world, descriptor);
}

/// #826: a witnessed S that exceeds a resource limit takes the FULL fallback, so the head
/// is row-equal to FULL (the in-S oracle is on) with no unavailable coverage. Control: with
/// production limits the same edit is witnessed, so the reduced limit is what fell back. The edit
/// renames `g`, so the status of the declaration A's call targets changes and A is pending
/// (a content-only edit leaves A's payload copied, #1279).
#[test]
fn witness_limit_falls_back_to_full() {
    let edit = "struct S;\nimpl S { fn f(&self) { } }\nfn g2() { }\n";
    for reduced in [false, true] {
        let (world, descriptor) = issue_826_world();
        let counts = world._state.path().join("work-counts.json");
        issue_826_env(&world, &counts, None);
        if reduced {
            issue_826_witness_limit(&world);
        }
        let work = local_edit(&world, "src/b.rs", edit, &counts);
        if reduced {
            assert_eq!(work["witnessedRejoins"], 0, "{work}");
            assert_eq!(work["fullFallbacks"], 1, "{work}");
            assert_eq!(
                work["fallbackReasons"],
                json!(["witness_limit_exceeded"]),
                "{work}"
            );
        } else {
            assert_eq!(work["witnessedRejoins"], 1, "{work}");
            assert_eq!(work["fullFallbacks"], 0, "{work}");
        }
        assert_head_matches_full(&world, &descriptor);
    }
}

/// #826: a head an unavailable S published (every requested tuple `failed`, the raw selection
/// retained) is repaired by the next S, even for an unrelated edit: the failed tuples are not
/// copied as basis rows, the selection is re-joined through FULL, and the head equals FULL.
#[test]
fn unavailable_basis_is_rejoined_not_copied() {
    let (world, descriptor) = issue_826_world();
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    // The oracle would (rightly) refuse the injected unavailable S.
    world.full_oracle(false);
    world
        .store
        .with_semantic_content_fault_for_tests(|| {
            Ok(local_edit(
                &world,
                "src/b.rs",
                "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n// edited\n",
                &counts,
            ))
        })
        .unwrap();
    assert_eq!(world.rejoin_failures(), 3);
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_revision_raw_selections WHERE revision_id='{}'",
            world.head_key()
        )),
        1
    );
    issue_826_env(&world, &counts, None);
    let work = local_edit(&world, "src/c.rs", "fn other() { let _ = 1; }\n", &counts);
    assert_eq!(work["copiedDocuments"], json!([]), "{work}");
    assert_eq!(
        work["fallbackReasons"],
        json!(["basis_unavailable"]),
        "{work}"
    );
    assert_head_matches_full(&world, &descriptor);
    // The repaired head is an ordinary basis again: the next unrelated edit copies A and B.
    let work = local_edit(&world, "src/c.rs", "fn other() { let _ = 2; }\n", &counts);
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_head_matches_full(&world, &descriptor);
}

/// #826 accounting: in one S with two producers on disjoint languages, rust-analyzer (first
/// in selection order) copies A and B while scip-typescript's witness exceeds the limit and
/// falls back to FULL. Only the falling-back producer's abandoned copies leave the report:
/// rust-analyzer's copies stay counted, and the report equals what the publisher copied.
#[test]
fn a_later_producer_fallback_keeps_earlier_producer_copies() {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
                ("src/c.rs", "fn other() { }\n"),
                ("src/A.js", DEFINITIONS_A),
                ("src/B.js", DEFINITIONS_B),
            ],
        )
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g) = (symbol("r()."), symbol("impl#[S]f()."), symbol("g()."));
    let mut rust = world.fixture().reference("rust-analyzer");
    rust.artifact(
        "rust",
        vec![
            DocSpec::new("src/a.rs")
                .occurrence(&[0, 3, 4], &[], &r, 1)
                .occurrence(&[0, 15, 16], &[], &f, 0)
                .occurrence(&[0, 20, 21], &[], &g, 0)
                .symbol(&r, 17, &[]),
            DocSpec::new("src/b.rs")
                .occurrence(&[1, 12, 13], &[], &f, 1)
                .occurrence(&[2, 3, 4], &[], &g, 1)
                .symbol(&f, 26, &[])
                .symbol(&g, 17, &[]),
            DocSpec::new("src/c.rs"),
        ],
    );
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    let rust = world.write(&rust);
    drop(world.publish(&rust).unwrap());
    let (a, b) = definitions_docs();
    let mut js = world.fixture().reference("scip-typescript");
    js.artifact("javascript", vec![a, b]);
    let js = world.write(&js);
    drop(world.publish(&js).unwrap());
    // One native publication: C changes (Rust A and B are copied); JavaScript B's `target`
    // is renamed, so JavaScript A is a pending dependent (its targeted declaration is gone)
    // the witness settles, over the limit.
    write_files(&world.root, &[("src/c.rs", "fn other() { let _ = 1; }\n")]);
    issue_826_witness_limit(&world);
    let work = local_edit(&world, "src/B.js", "function other(){ }\n", &counts);
    assert_eq!(
        work["producerIds"],
        json!(["rust-analyzer", "scip-typescript"]),
        "{work}"
    );
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(
        work["fallbackReasons"],
        json!(["witness_limit_exceeded"]),
        "{work}"
    );
    let paths = |field: &str| -> Vec<String> {
        work[field]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["path"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(paths("copiedDocuments"), ["src/a.rs", "src/b.rs"], "{work}");
    assert_eq!(paths("publishedCopies"), paths("copiedDocuments"), "{work}");
    assert_eq!(world.rejoin_failures(), 0);
}

/// #826: with the oracle on, an S that ends unavailable where the independent FULL rejoin
/// succeeds is the typed oracle mismatch, and publishes nothing.
#[test]
fn oracle_catches_unavailable_when_full_succeeds() {
    let (world, _) = issue_826_world();
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    write_files(&world.root, &[("src/c.rs", "fn other() { let _ = 1; }\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let head = world.store.index_baseline().unwrap();
    let error = world
        .store
        .with_semantic_content_fault_for_tests(|| {
            world.store.catch_up_semantic_for_tests(&world.cancel)
        })
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("independent FULL rejoin oracle"),
        "{error:#}"
    );
    assert_eq!(world.store.index_baseline().unwrap(), head);
    assert!(world.store.semantic_catch_up_pending_for_tests().unwrap());
}

/// #865: `src/b.rs` declares the method `S::f`, and each of `CALLERS_865` documents calls it
/// (`s.f()`), so every caller's payload is call-sensitive on B. The batch is imported under
/// `limits`, as S then runs.
fn issue_865_world(limits: Option<&str>) -> (World, (PathBuf, String), PathBuf) {
    let caller = |index: usize| {
        (
            format!("src/c{index}.rs"),
            format!("fn r{index}(s: S) {{ s.f(); }}\n"),
        )
    };
    let world = world(|root| {
        write_files(root, &[("src/b.rs", ISSUE_865_B)]);
        for index in 0..CALLERS_865 {
            let (path, text) = caller(index);
            write_files(root, &[(&path, &text)]);
        }
    });
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, limits);
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let f = symbol("impl#[S]f().");
    let mut docs = vec![
        DocSpec::new("src/b.rs")
            .occurrence(&[1, 12, 13], &[], &f, 1)
            .symbol(&f, 26, &[]),
    ];
    for index in 0..CALLERS_865 {
        let (path, _) = caller(index);
        let name = symbol(&format!("r{index}()."));
        let width = format!("r{index}").len() as i32;
        docs.push(
            DocSpec::new(&path)
                .occurrence(&[0, 3, 3 + width], &[], &name, 1)
                .occurrence(&[0, 14 + width, 15 + width], &[], &f, 0)
                .symbol(&name, 17, &[]),
        );
    }
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact("rust", docs);
    let descriptor = world.write(&fixture);
    drop(world.publish(&descriptor).unwrap());
    (world, descriptor, counts)
}

const ISSUE_865_B: &str = "struct S;\nimpl S { fn f(&self) { } }\n";
const CALLERS_865: usize = 12;
/// The live budget for #865's fixture, 192 KiB: FULL completes within it (at 64 KiB too), and
/// so does the witnessed settlement of every call-sensitive dependent (at 48 KiB too). Before
/// #865 the witness reserved about 227 KiB for each one-line caller and fell back to FULL.
const ISSUE_865_LIMITS: &str = r#"{"unit_expansion_bytes":196608}"#;

/// #865, #1279 (Decision 0021 D1 and D4 as amended 2026-11-21): every caller's `Direct` call to
/// `S::f` is capture-bound. The first comment edit to B after the capture leaves every caller's
/// dependency term alone, so S copies every caller's payload instead of re-settling it, and the
/// read demotes the calls to `Unknown` (#557), as a re-settlement would. A second edit copies
/// them again; the revert to the captured bytes copies them and reads `Direct`. Renaming `f`
/// changes the status of the declaration every caller targets, so each caller is pending, and
/// the witness settles them within the same live budget FULL needs instead of falling back to
/// FULL (`witness_limit_exceeded`, #865). The head equals FULL after each step (the in-S oracle
/// is on).
#[test]
fn first_edit_after_capture_copies_call_sensitive_dependents() {
    let (world, descriptor, counts) = issue_865_world(Some(ISSUE_865_LIMITS));
    let calls = |world: &World| {
        let head = world.store.index_baseline().unwrap();
        rust_calls(world, &world.store.semantic_at(head).unwrap().call_bindings)
    };
    let dispatch = |world: &World| {
        calls(world)
            .into_iter()
            .map(|call| call[3].clone())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let only = |value: &str| std::collections::BTreeSet::from([value.to_owned()]);
    assert_eq!(calls(&world).len(), CALLERS_865);
    assert_eq!(dispatch(&world), only("Direct"));
    for (edit, expected) in [
        (format!("{ISSUE_865_B}// edited\n"), "Unknown"),
        (format!("{ISSUE_865_B}// edited twice\n"), "Unknown"),
        (ISSUE_865_B.to_owned(), "Direct"),
    ] {
        let work = local_edit(&world, "src/b.rs", &edit, &counts);
        assert_eq!(work["fullFallbacks"], 0, "{work}");
        assert_eq!(work["witnessedRejoins"], 1, "{work}");
        assert_eq!(
            work["copiedDocuments"].as_array().unwrap().len(),
            CALLERS_865,
            "every caller is copied: {work}"
        );
        assert_eq!(dispatch(&world), only(expected), "{edit:?}");
        assert_head_matches_full(&world, &descriptor);
    }
    let work = local_edit(
        &world,
        "src/b.rs",
        &ISSUE_865_B.replace("fn f(", "fn renamed("),
        &counts,
    );
    assert_eq!(work["fullFallbacks"], 0, "{work}");
    assert_eq!(work["fallbackReasons"], json!([]), "{work}");
    assert_eq!(work["witnessedRejoins"], 1, "{work}");
    assert_eq!(
        work["copiedDocuments"],
        json!([]),
        "every caller is pending: {work}"
    );
    assert_head_matches_full(&world, &descriptor);
}

const ISSUE_863_B: &str = "fn g() { }\n";

/// #863: `src/a.rs` carries the symbol information of `g`, whose only definition is in
/// `src/b.rs`. With `cross_artifact`, B and its own symbol information of `g` are a second
/// artifact of the batch (symbol keys are unique per artifact, so both may carry `g`); without
/// it, B has no symbol information. Returns the world, its descriptor, the work-counts file and
/// `g`'s declaration counts per symbol row at the head.
#[allow(clippy::type_complexity)]
fn issue_863_world(
    cross_artifact: bool,
) -> (
    World,
    (PathBuf, String),
    PathBuf,
    impl Fn(&World) -> Vec<usize>,
) {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r() { g(); }\n"),
                ("src/b.rs", ISSUE_863_B),
                ("src/c.rs", "fn other() { }\n"),
            ],
        )
    });
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, None);
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, g) = (symbol("r()."), symbol("g()."));
    let a = DocSpec::new("src/a.rs")
        .occurrence(&[0, 3, 4], &[], &r, 1)
        .occurrence(&[0, 9, 10], &[], &g, 0)
        .symbol(&r, 17, &[])
        .symbol(&g, 17, &[]);
    let b = DocSpec::new("src/b.rs").occurrence(&[0, 3, 4], &[], &g, 1);
    let c = DocSpec::new("src/c.rs");
    let mut fixture = world.fixture().reference("rust-analyzer");
    if cross_artifact {
        fixture.artifact("rust", vec![a, c]);
        fixture.artifact("rust", vec![b.symbol(&g, 17, &[])]);
    } else {
        fixture.artifact("rust", vec![a, b, c]);
    }
    let descriptor = world.write(&fixture);
    drop(world.publish(&descriptor).unwrap());
    let declarations = move |world: &World| {
        let head = world.store.index_baseline().unwrap();
        let facts = world.store.semantic_at(head).unwrap();
        facts
            .symbols
            .iter()
            .filter(|row| row.key.symbol == g)
            .map(|row| row.declarations.len())
            .collect::<Vec<_>>()
    };
    (world, descriptor, counts, declarations)
}

/// Whether the S of `work` copied `path`'s payload.
fn copied(work: &Value, path: &str) -> bool {
    work["copiedDocuments"]
        .as_array()
        .unwrap()
        .iter()
        .any(|doc| doc["path"] == path)
}

/// #863 control: in one artifact, B cannot carry `g`'s symbol information too ("duplicate
/// semantic symbol key"), and without it B's definition is not Common-compatible (#473), so
/// A's row of `g` has no declaration on either path. With the in-S oracle on, the head equals
/// FULL after comment edits to B and the revert, and A's payload is copied throughout.
#[test]
fn symbol_without_a_compatible_definition_in_a_changed_dependency_matches_full() {
    let (world, descriptor, counts, declarations) = issue_863_world(false);
    assert_eq!(declarations(&world), vec![0], "not Common-compatible");
    for edit in [
        format!("{ISSUE_863_B}// edited\n"),
        format!("{ISSUE_863_B}// edited twice\n"),
        ISSUE_863_B.to_owned(),
    ] {
        let work = local_edit(&world, "src/b.rs", &edit, &counts);
        assert_eq!(work["fullFallbacks"], 0, "{work}");
        assert!(copied(&work, "src/a.rs"), "{work}");
        assert_head_matches_full(&world, &descriptor);
    }
    assert_eq!(declarations(&world), vec![0]);
}

/// #863: A's own row of `g` has no captured exact definition in A, so settlement gives it the
/// destination row's declarations: B's, which FULL discovers only while B is unchanged since
/// the capture. A comment edit to B leaves B's declaration status alone, so A's dependency term
/// on B must carry B's "unchanged" bit (Decision 0021 D4). The first edit rotates A's payload
/// and drops the declaration, the second reuses A's new payload, and the revert (D5) reuses
/// the captured one. A multi-artifact batch settles through FULL; the in-S oracle checks that
/// the head, reused payloads included, equals an independent FULL after each edit.
#[test]
fn symbol_declared_only_in_a_changed_dependency_matches_full() {
    let (world, _, counts, declarations) = issue_863_world(true);
    let payload = |world: &World| {
        world.count(&format!(
            "SELECT payload_id FROM semantic_coverage WHERE revision_id='{}' AND path='src/a.rs'",
            world.head_key()
        ))
    };
    // A's row and B's own row of `g` each carry B's declaration.
    assert_eq!(declarations(&world), vec![1, 1], "captured");
    let captured = payload(&world);
    let work = local_edit(
        &world,
        "src/b.rs",
        &format!("{ISSUE_863_B}// edited\n"),
        &counts,
    );
    assert_eq!(
        work["fallbackReasons"],
        json!(["multi_artifact_batch"]),
        "{work}"
    );
    assert_eq!(world.rejoin_failures(), 0);
    let edited = payload(&world);
    assert_ne!(edited, captured, "B's changed content rotates A");
    assert_eq!(
        declarations(&world),
        vec![0],
        "only A's row remains, without B's"
    );
    local_edit(
        &world,
        "src/b.rs",
        &format!("{ISSUE_863_B}// edited twice\n"),
        &counts,
    );
    assert_eq!(payload(&world), edited, "an equal term reuses A");
    local_edit(&world, "src/b.rs", ISSUE_863_B, &counts);
    assert_eq!(
        payload(&world),
        captured,
        "the revert reuses the captured payload"
    );
    assert_eq!(declarations(&world), vec![1, 1], "reverted");
}

/// #826 control for the oracle: FULL's own resource bound is a typed unavailable outcome the
/// unbounded oracle does not flag, so S still publishes it (`failed`, never partial rows).
#[test]
fn full_limit_stays_unavailable_under_the_oracle() {
    let (world, _) = issue_826_world();
    let counts = world._state.path().join("work-counts.json");
    issue_826_env(&world, &counts, Some(r#"{"unit_expansion_bytes":4096}"#));
    local_edit(&world, "src/c.rs", "fn other() { let _ = 1; }\n", &counts);
    assert_eq!(world.rejoin_failures(), 3);
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_provenance p JOIN semantic_coverage c ON c.payload_id=p.payload_id WHERE c.revision_id='{}'",
            world.head_key()
        )),
        0
    );
}

/// A first spill during semantic rejoin must be visible before that rejoin finishes.
#[test]
fn witnessed_semantic_spill_marks_readers_before_commit() {
    use std::sync::atomic::Ordering;
    use trellis::store::{RebuildInProgress, SemanticPublicationStage};

    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
                ("src/c.rs", "fn other() { }\n"),
            ],
        );
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g) = (symbol("r()."), symbol("impl#[S]f()."), symbol("g()."));
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact(
        "rust",
        vec![
            DocSpec::new("src/a.rs")
                .occurrence(&[0, 3, 4], &[], &r, 1)
                .occurrence(&[0, 15, 16], &[], &f, 0)
                .occurrence(&[0, 20, 21], &[], &g, 0)
                .symbol(&r, 17, &[]),
            DocSpec::new("src/b.rs")
                .occurrence(&[1, 12, 13], &[], &f, 1)
                .occurrence(&[2, 3, 4], &[], &g, 1)
                .symbol(&f, 26, &[])
                .symbol(&g, 17, &[]),
            DocSpec::new("src/c.rs"),
        ],
    );
    drop(world.publish(&world.write(&fixture)).unwrap());
    let counts = world._state.path().join("spill-work-counts.json");
    world.work_counts(&counts);
    let spill_count = |db: &rusqlite::Connection| {
        let (mut current, mut highwater) = (0, 0);
        // SAFETY: live writer connection and valid local out-pointers.
        let rc = unsafe {
            rusqlite::ffi::sqlite3_db_status(
                db.handle(),
                rusqlite::ffi::SQLITE_DBSTATUS_CACHE_SPILL,
                &mut current,
                &mut highwater,
                0,
            )
        };
        assert_eq!(rc, rusqlite::ffi::SQLITE_OK);
        current
    };
    for rollback in [false, true] {
        let prior = world.store.status().unwrap().revision;
        let observed = Arc::new(AtomicBool::new(false));
        let observed_hook = observed.clone();
        let reading = world.store.clone();
        let cancel = world.cancel.clone();
        world
            .store
            .set_semantic_publication_observer_for_tests(move |stage, db| {
                if stage == SemanticPublicationStage::BeforeSemantic {
                    assert_eq!(spill_count(db), 0, "native work must not spill");
                    db.pragma_update(None, "cache_size", -64).unwrap();
                } else if !observed_hook.swap(true, Ordering::AcqRel) {
                    assert!(spill_count(db) > 0, "semantic work must actually spill");
                    let error = reading.status().unwrap_err();
                    assert!(
                        error.chain().any(|cause| cause.is::<RebuildInProgress>()),
                        "semantic spill was not marked before commit: {error:#}"
                    );
                    let error = reading.source_at("src/a.rs", Some(prior)).unwrap_err();
                    assert!(
                        error.chain().any(|cause| cause.is::<RebuildInProgress>()),
                        "{error:#}"
                    );
                    if rollback {
                        cancel.store(true, Ordering::Release);
                    }
                }
            });
        write_files(
            &world.root,
            &[(
                "src/c.rs",
                if rollback {
                    "fn other() { let _ = 2; }\n"
                } else {
                    "fn other() { let _ = 1; }\n"
                },
            )],
        );
        let options = IndexOptions::new(world.root.clone());
        let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
        let leader = world.store.publication_for_tests().unwrap();
        let native = world
            .store
            .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
            .unwrap();
        drop(leader);
        assert_ne!(native, prior);
        // Native N never spills semantic work; the bounded S commit is what spills.
        let result = world.store.catch_up_semantic_for_tests(&world.cancel);
        assert!(observed.load(Ordering::Acquire));
        world.cancel.store(false, Ordering::Release);
        let expected = if rollback {
            assert!(result.is_err());
            // Cancelling S rolls back only S; N stays readable and S retries to completion.
            assert_eq!(world.store.status().unwrap().revision, native);
            world
                .store
                .catch_up_semantic_for_tests(&world.cancel)
                .unwrap()
        } else {
            result.unwrap()
        };
        assert_eq!(world.store.status().unwrap().revision, expected);
        let work: Value = serde_json::from_slice(&fs::read(&counts).unwrap()).unwrap();
        if !rollback {
            assert_eq!(work["witnessedRejoins"], 1, "{work}");
        }
    }
}

/// #674: a read from another thread that finds the S commit spilled waits on the
/// gate's signal for that commit, then reads the new S head instead of failing
/// `rebuild_in_progress`.
#[test]
fn a_read_during_a_spilled_semantic_commit_reads_the_new_head() {
    use std::sync::{Mutex, atomic::Ordering, mpsc};
    use trellis::store::SemanticPublicationStage;

    enum Event {
        Waiting,
        Done(anyhow::Result<trellis::model::IndexPin>),
    }
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
                ("src/c.rs", "fn other() { }\n"),
            ],
        );
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g) = (symbol("r()."), symbol("impl#[S]f()."), symbol("g()."));
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact(
        "rust",
        vec![
            DocSpec::new("src/a.rs")
                .occurrence(&[0, 3, 4], &[], &r, 1)
                .occurrence(&[0, 15, 16], &[], &f, 0)
                .occurrence(&[0, 20, 21], &[], &g, 0)
                .symbol(&r, 17, &[]),
            DocSpec::new("src/b.rs")
                .occurrence(&[1, 12, 13], &[], &f, 1)
                .occurrence(&[2, 3, 4], &[], &g, 1)
                .symbol(&f, 26, &[])
                .symbol(&g, 17, &[]),
            DocSpec::new("src/c.rs"),
        ],
    );
    drop(world.publish(&world.write(&fixture)).unwrap());
    let (events, events_rx) = mpsc::channel();
    let events_rx = Arc::new(Mutex::new(events_rx));
    let reader = Arc::new(Mutex::new(None));
    let first_event = Arc::new(Mutex::new(None));
    let (reading, observer_reader, observer_events, observer_first) = (
        world.store.clone(),
        reader.clone(),
        events_rx.clone(),
        first_event.clone(),
    );
    let observed = Arc::new(AtomicBool::new(false));
    let observed_hook = observed.clone();
    world
        .store
        .set_semantic_publication_observer_for_tests(move |stage, db| {
            if stage == SemanticPublicationStage::BeforeSemantic {
                db.pragma_update(None, "cache_size", -64).unwrap();
            } else if !observed_hook.swap(true, Ordering::AcqRel) {
                // Spilled: start a reader on another thread and hold the commit
                // until it is waiting on the spill (or has already returned).
                let waiting = events.clone();
                reading.set_before_spill_wait_hook_for_tests(move || {
                    let _ = waiting.send(Event::Waiting);
                });
                let (store, done) = (reading.clone(), events.clone());
                *observer_reader.lock().unwrap() = Some(std::thread::spawn(move || {
                    let _ = done.send(Event::Done(store.status().map(|s| s.revision)));
                }));
                let event = observer_events
                    .lock()
                    .unwrap()
                    .recv_timeout(trellis::testing::HANG_BACKSTOP)
                    .expect("the reader neither waited nor returned");
                *observer_first.lock().unwrap() = Some(event);
            }
        });
    write_files(&world.root, &[("src/c.rs", "fn other() { let _ = 1; }\n")]);
    let options = IndexOptions::new(world.root.clone());
    let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    world
        .store
        .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let caught_up = world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    assert!(observed.load(Ordering::Acquire), "semantic work must spill");
    let result = match first_event.lock().unwrap().take().unwrap() {
        Event::Done(result) => {
            result.map_err(|error| anyhow::anyhow!("read failed at once: {error:#}"))
        }
        Event::Waiting => match events_rx
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .expect("the waiting reader did not return after COMMIT")
        {
            Event::Done(result) => result,
            Event::Waiting => panic!("the reader waited twice"),
        },
    };
    reader.lock().unwrap().take().unwrap().join().unwrap();
    assert_eq!(
        result.unwrap_or_else(|error| panic!("{error:#}")),
        caught_up
    );
}

/// Owner ruling 2026-10-28 (#394, option c), on real rust-analyzer bytes with the
/// per-document cap shrunk below src/lib.rs's 36 occurrences: the document is admitted partial
/// with the typed reason, keeps exactly its definitions, and both join paths agree.
#[test]
fn real_rust_analyzer_over_cap_document_is_admitted_partial_with_its_reason() {
    let world = rust_analyzer_world();
    let descriptor = rust_analyzer_batch(&world);
    let full =
        rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, "uncapped");
    let limits = BatchLimits {
        document_occurrences: 20,
        ..BatchLimits::PRODUCTION
    };
    let capped = rust_analyzer_publications(&world, &descriptor, &limits, "capped");
    let lib = coverage_of(&capped, "src/lib.rs");
    assert_eq!(
        lib.state,
        trellis::semantic_evidence::CoverageState::Partial
    );
    assert_eq!(lib.diagnostic.as_deref(), Some("occurrence_cap_exceeded"));
    assert!(lib.selected);
    // The observed roles are those the kept definition facts author: never `call`.
    let full_lib = coverage_of(&full, "src/lib.rs");
    assert!(
        lib.observed_roles
            .iter()
            .all(|role| full_lib.observed_roles.contains(role))
    );
    assert!(
        lib.observed_roles
            .contains(&trellis::semantic_evidence::Role::Definition)
    );
    assert!(
        !lib.observed_roles
            .contains(&trellis::semantic_evidence::Role::Call)
    );
    assert!(
        full_lib
            .observed_roles
            .contains(&trellis::semantic_evidence::Role::Call)
    );
    // util.rs (16 occurrences) is untouched.
    assert_eq!(
        coverage_of(&capped, "src/util.rs"),
        coverage_of(&full, "src/util.rs")
    );
    let in_lib = |publication: &SemanticPublication| {
        publication
            .declaration_bindings
            .iter()
            .filter(|binding| binding.join.anchor.document.path == "src/lib.rs")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(!in_lib(&capped).is_empty());
    assert_eq!(
        in_lib(&capped),
        in_lib(&full),
        "the kept definitions bind as before"
    );
    assert!(
        capped
            .call_bindings
            .iter()
            .all(|binding| binding.join.anchor.document.path != "src/lib.rs"),
        "dropped references author no call"
    );
    // The admitted claims of the capped document are its definitions and symbols only.
    let admission = world
        .try_memory_admission_with(&descriptor, &limits)
        .unwrap();
    assert_eq!(
        admission.merged.capped_documents,
        std::collections::BTreeMap::from([(
            ("rust".to_owned(), "src/lib.rs".to_owned()),
            trellis::scip_raw::DocumentCap::Occurrences
        )])
    );
    let lib_claims: Vec<_> = admission
        .merged
        .claims
        .iter()
        .filter(|claim| {
            claim.envelope.relative_path == "src/lib.rs"
                && claim.envelope.record_kind == "occurrence"
        })
        .collect();
    assert_eq!(lib_claims.len(), 11);
    assert!(
        lib_claims
            .iter()
            .all(|claim| claim.envelope.raw["symbolRoles"].as_u64().unwrap() & 1 == 1)
    );
    // Publication keeps the partial row and records the capped document with the raw capture.
    let (mut admitted, joined, _) = world
        .join_with(&descriptor, &limits, DestinationMutations::default())
        .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let pin = world
        .store
        .publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &world.cancel,
        )
        .unwrap();
    drop(leader);
    let published = world.store.semantic_at(pin).unwrap();
    let stored = published
        .coverage
        .iter()
        .find(|row| row.document_path == "src/lib.rs")
        .unwrap();
    assert_eq!(
        (stored.state, &stored.diagnostic, &stored.observed_roles),
        (lib.state, &lib.diagnostic, &lib.observed_roles)
    );
    assert_eq!(
        world.count(
            "SELECT COUNT(*) FROM semantic_raw_documents WHERE capped=1 AND path='src/lib.rs'"
        ),
        1
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_raw_documents WHERE capped=0"),
        1
    );
}

/// Owner ruling 2026-11-02 (#634): a document over the per-document symbol cap is admitted
/// with no claims under `document_cap_exceeded` while the other document imports, both join
/// paths agree, and publication stores the row and the raw capture's mark. A use of a symbol
/// defined only in the excluded document stays unresolved, never external; uncapped, it
/// resolves.
#[test]
fn over_symbol_cap_document_is_excluded_and_proves_no_absence() {
    use trellis::semantic_evidence::CoverageState;
    let world = world(|root| {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/A.js"),
            "function run() {}\nfunction go() {}\n",
        )
        .unwrap();
        fs::write(root.join("src/B.js"), "run();\nfunction b() {}\n").unwrap();
    });
    let descriptor = one_artifact_per_language(
        &world,
        vec![(
            "javascript",
            vec![
                DocSpec::new("src/A.js")
                    .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
                    .occurrence(&[1, 9, 11], &[], "pkg go.", 1)
                    .symbol("pkg run.", 17, &[])
                    .symbol("pkg go.", 17, &[]),
                DocSpec::new("src/B.js")
                    .occurrence(&[0, 0, 3], &[], "pkg run.", 0)
                    .occurrence(&[1, 9, 10], &[], "pkg b.", 1)
                    .symbol("pkg b.", 17, &[]),
            ],
        )],
    );
    let capped_limits = BatchLimits {
        document_symbols: 1,
        ..BatchLimits::PRODUCTION
    };
    for (limits, capped) in [(BatchLimits::PRODUCTION, false), (capped_limits, true)] {
        let case = if capped { "capped" } else { "uncapped" };
        let (mut admitted, joined, _) = world
            .join_with(&descriptor, &limits, DestinationMutations::default())
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let memory = world
            .memory_rejoin_with(&descriptor, DestinationMutations::default(), &limits)
            .unwrap()
            .publication;
        assert_same_publication(&staged, &memory, case);
        let a = coverage_of(&staged, "src/A.js");
        let in_a = staged
            .declaration_bindings
            .iter()
            .filter(|binding| binding.join.anchor.document.path == "src/A.js")
            .count();
        let in_b = staged
            .declaration_bindings
            .iter()
            .filter(|binding| binding.join.anchor.document.path == "src/B.js")
            .count();
        assert_eq!(in_b, 1, "{case}: the other document imports");
        let uses: Vec<_> = staged
            .references
            .iter()
            .filter(|r| r.document.path == "src/B.js" && r.spelling == "run")
            .map(|r| r.resolution)
            .collect();
        assert!(!uses.is_empty(), "{case}");
        if capped {
            assert_eq!(a.state, CoverageState::Partial);
            assert_eq!(a.diagnostic.as_deref(), Some("document_cap_exceeded"));
            assert!(a.selected && a.observed_roles.is_empty());
            assert_eq!(in_a, 0, "the excluded document has no semantic evidence");
            assert!(
                uses.iter().all(|r| *r == Resolution::Unresolved),
                "{uses:?}"
            );
        } else {
            assert_eq!(a.state, CoverageState::Complete);
            assert_eq!(in_a, 2);
            assert!(uses.iter().all(|r| *r == Resolution::Resolved), "{uses:?}");
            continue;
        }
        let leader = world.store.publication_for_tests().unwrap();
        let pin = world
            .store
            .publish_semantic_batch(
                &joined,
                admitted.stage_mut(),
                joined.destination_pin(),
                &leader,
                &world.cancel,
            )
            .unwrap();
        drop(leader);
        let published = world.store.semantic_at(pin).unwrap();
        let stored = published
            .coverage
            .iter()
            .find(|row| row.document_path == "src/A.js")
            .unwrap();
        assert_eq!((stored.state, &stored.diagnostic), (a.state, &a.diagnostic));
        assert_eq!(
            world.count(
                "SELECT COUNT(*) FROM semantic_raw_documents WHERE capped=2 AND path='src/A.js'"
            ),
            1
        );
        assert_eq!(
            world.count("SELECT COUNT(*) FROM semantic_raw_documents WHERE capped=0"),
            1
        );
    }
}

/// Owner ruling 2026-11-03 (#652): a document with a malformed occurrence range, here one
/// reversed and one empty non-marker range, is admitted with no claims under `invalid_range`
/// while the other document imports, both join paths agree, and publication stores the row and
/// the raw capture's mark. Each malformation alone excludes it the same way.
#[test]
fn malformed_range_document_is_excluded_and_the_rest_imports() {
    use trellis::semantic_evidence::CoverageState;
    let a = DocSpec::new("src/A.js")
        .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
        .symbol("pkg run.", 17, &[]);
    let b = || {
        DocSpec::new("src/B.js")
            .occurrence(&[0, 0, 3], &[], "pkg run.", 0)
            .symbol("pkg b.", 17, &[])
    };
    for (case, bad) in [
        (
            "reversed and empty",
            b().occurrence(&[1, 10, 1, 9], &[], "pkg b.", 1).occurrence(
                &[1, 9, 9],
                &[],
                "local 0",
                1,
            ),
        ),
        ("reversed", b().occurrence(&[1, 10, 1, 9], &[], "pkg b.", 1)),
        ("empty", b().occurrence(&[1, 9, 9], &[], "local 0", 1)),
        (
            "reversed enclosing",
            b().occurrence(&[1, 9, 10], &[1, 14, 1, 0], "pkg b.", 1),
        ),
    ] {
        let world = world(|root| {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/A.js"), "function run() {}\n").unwrap();
            fs::write(root.join("src/B.js"), "run();\nfunction b() {}\n").unwrap();
        });
        let descriptor =
            one_artifact_per_language(&world, vec![("javascript", vec![a.clone(), bad])]);
        let limits = BatchLimits::PRODUCTION;
        let (mut admitted, joined, _) = world
            .join_with(&descriptor, &limits, DestinationMutations::default())
            .unwrap_or_else(|error| panic!("{case}: {error:#}"));
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let memory = world
            .memory_rejoin_with(&descriptor, DestinationMutations::default(), &limits)
            .unwrap()
            .publication;
        assert_same_publication(&staged, &memory, case);
        let excluded = coverage_of(&staged, "src/B.js");
        assert_eq!(excluded.state, CoverageState::Partial, "{case}");
        assert_eq!(
            excluded.diagnostic.as_deref(),
            Some("invalid_range"),
            "{case}"
        );
        assert!(excluded.selected && excluded.observed_roles.is_empty());
        assert_eq!(
            coverage_of(&staged, "src/A.js").state,
            CoverageState::Complete,
            "{case}"
        );
        let in_doc = |path: &str| {
            staged
                .declaration_bindings
                .iter()
                .filter(|binding| binding.join.anchor.document.path == path)
                .count()
        };
        assert_eq!(in_doc("src/A.js"), 1, "{case}: the other document imports");
        assert_eq!(in_doc("src/B.js"), 0, "{case}: the excluded one has none");
        let leader = world.store.publication_for_tests().unwrap();
        let pin = world
            .store
            .publish_semantic_batch(
                &joined,
                admitted.stage_mut(),
                joined.destination_pin(),
                &leader,
                &world.cancel,
            )
            .unwrap();
        drop(leader);
        let published = world.store.semantic_at(pin).unwrap();
        let stored = published
            .coverage
            .iter()
            .find(|row| row.document_path == "src/B.js")
            .unwrap();
        assert_eq!(
            (stored.state, &stored.diagnostic),
            (excluded.state, &excluded.diagnostic)
        );
        assert_eq!(
            world.count(
                "SELECT COUNT(*) FROM semantic_raw_documents WHERE capped=3 AND path='src/B.js'"
            ),
            1,
            "{case}"
        );
    }
}

/// Every other malformation of an occurrence in that document still rejects the artifact
/// (#652): a range outside the source, unknown symbol roles.
#[test]
fn malformed_range_document_still_rejects_other_malformations() {
    for (case, other, roles) in [
        ("range outside source", [5, 0, 1], 1),
        ("symbol roles", [1, 9, 10], 0x80),
    ] {
        let world = world(|root| {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/A.js"), "function run() {}\n").unwrap();
            fs::write(root.join("src/B.js"), "run();\nfunction b() {}\n").unwrap();
        });
        let bad = DocSpec::new("src/B.js")
            .occurrence(&[1, 10, 1, 9], &[], "pkg b.", 1)
            .occurrence(&other, &[], "pkg c.", roles);
        let descriptor = one_artifact_per_language(
            &world,
            vec![("javascript", vec![DocSpec::new("src/A.js"), bad])],
        );
        let error = world
            .join_with(
                &descriptor,
                &BatchLimits::PRODUCTION,
                DestinationMutations::default(),
            )
            .err()
            .unwrap_or_else(|| panic!("{case}: admitted"));
        assert!(
            matches!(
                error.downcast_ref::<ScipCaptureError>(),
                Some(ScipCaptureError::InvalidArtifact(_))
            ),
            "{case}: {error:#}"
        );
    }
}

/// A private stage may contain earlier decoded rows; the selected store must not
/// publish them when a later document contains another malformed field.
#[test]
fn invalid_range_655_rejects_atomically_through_publication() {
    for case in ["outside", "roles", "split", "decode"] {
        let world = world(|root| {
            write_files(
                root,
                &[
                    ("src/A.js", "function run() {}\n"),
                    ("src/B.js", "function bad() {}\n"),
                    ("src/C.js", "éxyz\n"),
                ],
            )
        });
        let good = DocSpec::new("src/A.js")
            .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
            .symbol("pkg run.", 17, &[]);
        let excluded = DocSpec::new("src/B.js").occurrence(&[0, 10, 9], &[], "pkg bad.", 1);
        let other = match case {
            "outside" => DocSpec::new("src/C.js").occurrence(&[9, 0, 1], &[], "x", 0),
            "roles" => DocSpec::new("src/C.js").occurrence(&[0, 0, 2], &[], "x", 128),
            "split" => DocSpec::new("src/C.js").occurrence(&[0, 0, 1], &[], "x", 0),
            _ => DocSpec::new("src/C.js").occurrence(&[0, 0, 2], &[], "x", 0),
        };
        let docs = vec![good, excluded, other];
        let mut fixture = world.fixture();
        let ordinal = fixture.artifact("javascript", docs.clone());
        if case == "decode" {
            let mut bytes = fixture.scip_bytes("javascript", &docs);
            bytes.extend([0x12, 0x80]); // truncated top-level document length
            fixture.override_artifact_raw(ordinal, bytes);
        }
        let descriptor = world.write(&fixture);
        let head = world.store.index_baseline().unwrap();
        let error = world.publish(&descriptor).map(|_| ()).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<ScipCaptureError>(),
                Some(ScipCaptureError::InvalidArtifact(_))
            ),
            "{case}: {error:#}"
        );
        assert_nothing_published(&world, head);
        assert!(world.stage_dirs().is_empty(), "{case}");
    }
}

#[test]
/// #655 review: an empty enclosing range on a non-marker occurrence excludes its document in
/// the decoder, staging, the join and publication alike (#652).
fn review655_empty_enclosing_excludes_its_document() {
    let world = world(|root| write_files(root, &[("src/a.js", "x;\n")]));
    let doc = DocSpec::new("src/a.js").occurrence(&[0, 0, 1], &[0, 1, 1], "s", 0);
    let mut fixture = world.fixture();
    let ordinal = fixture.artifact("javascript", vec![doc.clone()]);
    // Preserve the exact occurrence wire bytes of the standalone decoder witness,
    // including the explicitly encoded role 0 (the protobuf writer omits it).
    let mut index =
        scip::types::Index::parse_from_bytes(&fixture.scip_bytes("javascript", &[doc])).unwrap();
    index.documents.clear();
    let mut artifact = index.write_to_bytes().unwrap();
    let field = |tag: u8, payload: &[u8]| {
        assert!(payload.len() < 128);
        [vec![tag, payload.len() as u8], payload.to_vec()].concat()
    };
    let occurrence = [0x0a, 3, 0, 0, 1, 0x12, 1, b's', 0x18, 0, 0x3a, 3, 0, 1, 1];
    let doc = [
        field(0x0a, b"src/a.js"),
        field(0x22, b"javascript"),
        field(0x12, &occurrence),
    ]
    .concat();
    artifact.extend(field(0x12, &doc));
    fixture.override_artifact_raw(ordinal, artifact);
    let descriptor = world.write(&fixture);
    let admission = world.memory_admission(&descriptor);
    assert!(admission.merged.claims.is_empty());
    assert_eq!(
        admission
            .merged
            .capped_documents
            .values()
            .collect::<Vec<_>>(),
        [&trellis::scip_raw::DocumentCap::InvalidRange]
    );
    let (mut admitted, joined, _) = world
        .join_with(
            &descriptor,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
        )
        .expect("staging and the join agree with the decoder");
    let staged = testing::staged_publication(&mut admitted).unwrap();
    let memory = world
        .memory_rejoin_with(
            &descriptor,
            DestinationMutations::default(),
            &BatchLimits::PRODUCTION,
        )
        .unwrap()
        .publication;
    assert_same_publication(&staged, &memory, "empty enclosing");
    assert_eq!(
        coverage_of(&staged, "src/a.js").diagnostic.as_deref(),
        Some("invalid_range")
    );
    drop((admitted, joined));
    let (pin, _, _) = world.publish(&descriptor).unwrap();
    let published = world.store.semantic_at(pin).unwrap();
    let row = published
        .coverage
        .iter()
        .find(|row| row.document_path == "src/a.js")
        .unwrap();
    assert_eq!(row.diagnostic.as_deref(), Some("invalid_range"));
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn review655_multiple_bad_documents_publication_differential() {
    use trellis::semantic_evidence::{CoverageState, JoinStatus};
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/A.js", "function run() {}\n"),
                ("src/B.js", "function target() {}\n"),
                ("src/C.js", "function badc() {}\n"),
                ("src/D.js", "function badd() {}\n"),
                ("src/E.js", "function bade() {}\n"),
            ],
        )
    });
    let a = DocSpec::new("src/A.js")
        .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
        .symbol("pkg run.", 17, &[]);
    let b = DocSpec::new("src/B.js")
        .occurrence(&[0, 9, 15], &[], "pkg target.", 1)
        .symbol("pkg target.", 17, &[]);
    let bad = [
        DocSpec::new("src/C.js")
            .occurrence(&[0, 10, 9], &[], "pkg badc.", 1)
            .symbol("pkg badc.", 17, &[]),
        DocSpec::new("src/D.js")
            .occurrence(&[0, 9, 9], &[], "pkg badd.", 1)
            .symbol("pkg badd.", 17, &[]),
        DocSpec::new("src/E.js")
            .occurrence(&[0, 9, 13], &[0, 12, 9], "pkg bade.", 1)
            .symbol("pkg bade.", 17, &[]),
    ];
    let base = one_artifact_per_language(&world, vec![("javascript", vec![a.clone(), b.clone()])]);
    let (base_pin, _, _) = world.publish(&base).unwrap();
    let base_snapshot = world.store.semantic_at(base_pin).unwrap();
    let base_hash = semantic_batch_support::sha256(&world.memory_admission(&base).artifacts[0]);
    let full = one_artifact_per_language(
        &world,
        vec![(
            "javascript",
            vec![bad[0].clone(), a, bad[1].clone(), b, bad[2].clone()],
        )],
    );
    let full_hash = semantic_batch_support::sha256(&world.memory_admission(&full).artifacts[0]);
    assert_ne!(base_hash, full_hash);
    let (pin, mut admitted, _) = world.publish(&full).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    let snapshot = world.store.semantic_at(pin).unwrap();
    assert_published_matches_staged(&snapshot, &staged);
    let projections = |snapshot: &trellis::semantic_evidence::SemanticSnapshot| {
        let mut bindings: Vec<_> = snapshot
            .declaration_bindings
            .iter()
            .filter(|b| ["src/A.js", "src/B.js"].contains(&b.join.anchor.document.path.as_str()))
            .cloned()
            .collect();
        for b in &mut bindings {
            b.provenance_id.clear();
        }
        bindings.sort_by(|a, b| {
            a.join
                .anchor
                .document
                .path
                .cmp(&b.join.anchor.document.path)
        });
        bindings
    };
    let expected = projections(&base_snapshot);
    let actual = projections(&snapshot);
    assert_eq!(actual, expected);
    assert_eq!(actual.len(), 2);
    for (binding, (path, start, end, symbol)) in actual.iter().zip([
        ("src/A.js", 9, 12, "pkg run."),
        ("src/B.js", 9, 15, "pkg target."),
    ]) {
        assert_eq!(binding.join.anchor.document.path, path);
        assert_eq!(
            (
                binding.join.anchor.range.start,
                binding.join.anchor.range.end
            ),
            (start, end)
        );
        assert_eq!(binding.join.status, JoinStatus::Exact);
        assert!(binding.syntax_id.is_some());
        assert_eq!(binding.symbols.len(), 1);
        assert_eq!(binding.symbols[0].symbol, symbol);
        let row = snapshot
            .coverage
            .iter()
            .find(|c| c.document_path == path)
            .unwrap();
        assert!(row.selected && row.state == CoverageState::Complete);
        assert_eq!(
            row,
            base_snapshot
                .coverage
                .iter()
                .find(|c| c.document_path == path)
                .unwrap()
        );
    }
    let symbols = |snapshot: &trellis::semantic_evidence::SemanticSnapshot| {
        let mut rows: Vec<_> = snapshot
            .symbols
            .iter()
            .filter(|s| ["pkg run.", "pkg target."].contains(&s.key.symbol.as_str()))
            .cloned()
            .collect();
        for row in &mut rows {
            row.provenance_id.clear();
        }
        rows.sort_by(|a, b| a.key.symbol.cmp(&b.key.symbol));
        rows
    };
    assert_eq!(symbols(&snapshot), symbols(&base_snapshot));
    assert_eq!(symbols(&snapshot).len(), 2);
    let proofs = |hash: &str, paths: &[&str]| -> Vec<(String, String)> {
        let db = world.db();
        let mut stmt = db.prepare("SELECT d.path,lower(hex(p.fact_digest)) FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id JOIN semantic_raw_captures c ON c.capture_id=p.capture_id WHERE c.artifact_hash=?1 ORDER BY d.path,p.fact_digest").unwrap();
        stmt.query_map([hash], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .filter(|r| paths.contains(&r.0.as_str()))
        .collect()
    };
    let healthy = ["src/A.js", "src/B.js"];
    let before = proofs(&base_hash, &healthy);
    assert_eq!(before.len(), 4);
    assert_eq!(before, proofs(&full_hash, &healthy));
    for path in ["src/C.js", "src/D.js", "src/E.js"] {
        let row = snapshot
            .coverage
            .iter()
            .find(|c| c.document_path == path)
            .unwrap();
        assert!(
            row.selected && row.state == CoverageState::Partial && row.observed_roles.is_empty()
        );
        assert_eq!(row.diagnostic.as_deref(), Some("invalid_range"));
        assert!(row.reasons.as_ref().unwrap().capped);
        assert!(proofs(&full_hash, &[path]).is_empty());
        assert!(
            snapshot
                .declaration_bindings
                .iter()
                .all(|b| b.join.anchor.document.path != path)
        );
        assert!(snapshot.references.iter().all(|r| r.document.path != path));
        assert!(
            snapshot
                .call_bindings
                .iter()
                .all(|b| b.join.anchor.document.path != path)
        );
    }
    assert!(
        snapshot
            .symbols
            .iter()
            .all(|s| !["pkg badc.", "pkg badd.", "pkg bade."].contains(&s.key.symbol.as_str()))
    );
}

#[test]
fn review655_invalid_marker_inside_invalid_range_document() {
    let world = module_roots_world(|_| {});
    let original = module_roots_artifact(&world);
    for wrong in [false, true] {
        let artifact = semantic_batch_support::edit_scip(&original, |index| {
            let doc = index
                .documents
                .iter_mut()
                .find(|d| d.relative_path == "src/a.js")
                .unwrap();
            let marker = doc
                .occurrences
                .iter_mut()
                .find(|o| o.range == [0, 0, 0])
                .unwrap();
            if wrong {
                marker.symbol = "scip-typescript npm . . src/`b.js`/".into();
            }
            let mut bad = scip::types::Occurrence::new();
            bad.range = vec![0, 1, 0];
            bad.symbol = "local 0".into();
            doc.occurrences.push(bad);
        });
        let descriptor = module_roots_batch(&world, artifact);
        if wrong {
            let error = world
                .try_memory_admission(&descriptor)
                .map(|_| ())
                .unwrap_err();
            eprintln!("bad root marker plus invalid range: {error:?}");
            assert!(
                matches!(error, ScipCaptureError::InvalidArtifact(ref reason) if reason == "empty or reversed SCIP range")
            );
            assert_module_marker_rejected(
                &world,
                &descriptor,
                "wrong marker in invalid-range document",
            );
        } else {
            let admission = world.memory_admission(&descriptor);
            assert_eq!(
                admission
                    .merged
                    .capped_documents
                    .get(&("javascript".into(), "src/a.js".into())),
                Some(&trellis::scip_raw::DocumentCap::InvalidRange)
            );
        }
    }
}

#[test]
fn review655_malformed_keeps_existing_selected_evidence() {
    for case in ["outside", "roles", "split", "decode"] {
        let world = world(|root| {
            write_files(
                root,
                &[
                    ("src/A.js", "function run() {}\n"),
                    ("src/B.js", "function bad() {}\n"),
                    ("src/C.js", "éxyz\n"),
                ],
            )
        });
        let a = DocSpec::new("src/A.js")
            .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
            .symbol("pkg run.", 17, &[]);
        let initial = one_artifact_per_language(&world, vec![("javascript", vec![a.clone()])]);
        let (pin, _, _) = world.publish(&initial).unwrap();
        let before = world.store.semantic_at(pin).unwrap();
        assert_eq!(before.declaration_bindings.len(), 1);
        assert!(before.coverage.iter().any(|c| c.document_path == "src/A.js"
            && c.selected
            && c.state == trellis::semantic_evidence::CoverageState::Complete));
        let b = DocSpec::new("src/B.js").occurrence(&[0, 10, 9], &[], "pkg bad.", 1);
        let c = match case {
            "outside" => DocSpec::new("src/C.js").occurrence(&[9, 0, 1], &[], "x", 0),
            "roles" => DocSpec::new("src/C.js").occurrence(&[0, 0, 2], &[], "x", 128),
            "split" => DocSpec::new("src/C.js").occurrence(&[0, 0, 1], &[], "x", 0),
            _ => DocSpec::new("src/C.js").occurrence(&[0, 0, 2], &[], "x", 0),
        };
        let docs = vec![a, b, c];
        let mut fixture = world.fixture();
        let ordinal = fixture.artifact("javascript", docs.clone());
        if case == "decode" {
            let mut bytes = fixture.scip_bytes("javascript", &docs);
            bytes.extend([0x12, 0x80]);
            fixture.override_artifact_raw(ordinal, bytes);
        }
        let descriptor = world.write(&fixture);
        let error = world.publish(&descriptor).map(|_| ()).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<ScipCaptureError>(),
                Some(ScipCaptureError::InvalidArtifact(_))
            ),
            "{case}: {error:#}"
        );
        assert_eq!(world.store.index_baseline().unwrap(), pin);
        assert_eq!(world.store.semantic_at(pin).unwrap(), before);
        assert!(world.stage_dirs().is_empty());
    }
}

/// #634: relationship targets defined only in a document excluded over the symbol cap are
/// never made external: `Child extends Base` and `Child#f` overriding `Base#f` publish no
/// external target, in both join paths. Uncapped, both relationships target `Base`'s file.
#[test]
fn relationship_targets_in_an_excluded_document_are_never_external() {
    use trellis::semantic_evidence::Target;
    let child = "class Child extends Base { void f() {} }";
    let base = "class Base { void f() {} void g() {} }";
    let world = world(|root| {
        fs::write(root.join("A.java"), child).unwrap();
        fs::write(root.join("B.java"), base).unwrap();
    });
    let child_doc = DocSpec::new("A.java");
    let child_doc = occ_at(child_doc, child, ("Child", 0), None, "pkg Child#", 1);
    let child_doc = occ_at(child_doc, child, ("Base", 0), None, "pkg Base#", 8);
    let child_doc = occ_at(child_doc, child, ("f", 0), None, "pkg Child#f().", 1)
        .symbol("pkg Child#", 7, &["pkg Base#"])
        .symbol("pkg Child#f().", 26, &["pkg Base#f()."]);
    let base_doc = occ_at(
        DocSpec::new("B.java"),
        base,
        ("Base", 0),
        None,
        "pkg Base#",
        1,
    );
    let base_doc = occ_at(base_doc, base, ("f", 0), None, "pkg Base#f().", 1);
    let base_doc = occ_at(base_doc, base, ("g", 0), None, "pkg Base#g().", 1)
        .symbol("pkg Base#", 7, &[])
        .symbol("pkg Base#f().", 26, &[])
        .symbol("pkg Base#g().", 26, &[]);
    let descriptor = one_artifact_per_language(&world, vec![("java", vec![child_doc, base_doc])]);
    let capped_limits = BatchLimits {
        document_symbols: 2,
        ..BatchLimits::PRODUCTION
    };
    for (limits, capped) in [(BatchLimits::PRODUCTION, false), (capped_limits, true)] {
        let case = if capped { "capped" } else { "uncapped" };
        let (mut admitted, _, _) = world
            .join_with(&descriptor, &limits, DestinationMutations::default())
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let memory = world
            .memory_rejoin_with(&descriptor, DestinationMutations::default(), &limits)
            .unwrap()
            .publication;
        assert_same_publication(&staged, &memory, case);
        let external = staged
            .type_relationships
            .iter()
            .filter(|r| matches!(r.target, Target::External { .. }))
            .count();
        assert_eq!(external, 0, "{case}: {:?}", staged.type_relationships);
        let into_base = staged
            .type_relationships
            .iter()
            .filter(|r| {
                matches!(&r.target, Target::Internal { document, .. } if document.path == "B.java")
            })
            .count();
        if capped {
            assert_eq!(
                coverage_of(&staged, "B.java").diagnostic.as_deref(),
                Some("document_cap_exceeded")
            );
            assert_eq!(into_base, 0, "{case}");
        } else {
            assert_eq!(into_base, 2, "{case}: {:?}", staged.type_relationships);
        }
    }
}

/// A Rust document with an attribute, a macro invocation hiding a definition and an ordinary
/// call: seven occurrences, four of them definitions.
const GAPS_RS: &str = "#[derive(Debug)]\npub struct Point;\n\nmy_macro! { fn hidden() {} }\n\npub fn run() { helper(); }\npub fn helper() {}\n";

fn gaps_doc() -> DocSpec {
    DocSpec::new("src/lib.rs")
        .occurrence(&[0, 9, 14], &[], "external pkg Debug#", 0)
        .occurrence(&[1, 11, 16], &[], "pkg Point#", 1)
        .occurrence(&[3, 0, 8], &[], "external pkg my_macro.", 0)
        .occurrence(&[3, 15, 21], &[], "pkg hidden.", 1)
        .occurrence(&[5, 7, 10], &[], "pkg run.", 1)
        .occurrence(&[5, 15, 21], &[5, 15, 23], "pkg helper.", 0)
        .occurrence(&[6, 7, 13], &[], "pkg helper.", 1)
        .symbol("pkg run.", 17, &[])
        .symbol("pkg helper.", 17, &[])
}

/// #520: a partial document records every reason, not only the diagnostic's. Under the
/// per-document cap the macro-hidden definition still counts as a native gap, so the row is
/// `unsupported_native_gap` and capped at once. Both join paths, the stored row, the import
/// report and status agree.
#[test]
fn partial_document_records_a_native_gap_and_the_cap_together() {
    use trellis::semantic_evidence::{CoverageReasons, CoverageState};
    let capped_limits = BatchLimits {
        document_occurrences: 5,
        ..BatchLimits::PRODUCTION
    };
    let cases = [
        (
            capped_limits,
            "capped",
            CoverageReasons::new([1, 0, 0, 0], true, false, false),
            "partial: 1 · native gaps 1, document cap 1",
        ),
        (
            BatchLimits::PRODUCTION,
            "uncapped",
            CoverageReasons::new([2, 1, 0, 0], false, false, false),
            "partial: 1 · native macro/attribute gaps only",
        ),
    ];
    let mut last_world = None;
    for (limits, case, expected, summary) in cases {
        // The same descriptor settles differently under other limits, which only a test can
        // vary, so each case has a store of its own and shares no payload with another.
        let world = world(|root| {
            write_files(
                root,
                &[
                    (
                        "Cargo.toml",
                        "[package]\nname = \"gaps\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                    ),
                    ("src/lib.rs", GAPS_RS),
                ],
            )
        });
        let mut fixture = world.fixture();
        fixture.artifact("rust", vec![gaps_doc()]);
        let descriptor = world.write(&fixture);
        let (mut admitted, joined, _) = world
            .join_with(&descriptor, &limits, DestinationMutations::default())
            .unwrap();
        let staged = testing::staged_publication(&mut admitted).unwrap();
        let rejoined = world
            .memory_rejoin_with(&descriptor, DestinationMutations::default(), &limits)
            .unwrap();
        assert_same_publication(&staged, &rejoined.publication, case);
        let row = coverage_of(&staged, "src/lib.rs");
        assert_eq!(row.state, CoverageState::Partial, "{case}");
        assert_eq!(
            row.diagnostic.as_deref(),
            Some("unsupported_native_gap"),
            "{case}"
        );
        assert_eq!(row.reasons, Some(expected.clone()), "{case}");
        // The report gives the same reasons on both paths.
        let reasons = &joined.report()["languages"][0]["partialReasons"];
        assert_eq!(
            reasons, &rejoined.report["languages"][0]["partialReasons"],
            "{case}"
        );
        assert_eq!(reasons["documents"], 1, "{case}");
        assert_eq!(reasons["capped"], u64::from(expected.capped), "{case}");
        assert_eq!(
            reasons["unsupportedOccurrences"],
            json!({"macroInvocation": expected.macro_invocation,
                   "attributeItem": expected.attribute_item, "macroDefinition": 0, "other": 0}),
            "{case}"
        );
        assert_eq!(
            reasons["listed"],
            json!([{"path": "src/lib.rs", "diagnostic": "unsupported_native_gap",
                    "reasons": serde_json::to_value(&expected).unwrap()}]),
            "{case}"
        );
        assert_eq!(reasons["unlisted"], 0, "{case}");
        // Publication stores the reasons, and status summarizes them for the language.
        let leader = world.store.publication_for_tests().unwrap();
        let pin = world
            .store
            .publish_semantic_batch(
                &joined,
                admitted.stage_mut(),
                joined.destination_pin(),
                &leader,
                &world.cancel,
            )
            .unwrap();
        drop(leader);
        let published = world.store.semantic_at(pin).unwrap();
        assert_eq!(
            published
                .coverage
                .iter()
                .find(|row| row.document_path == "src/lib.rs")
                .unwrap()
                .reasons,
            Some(expected.clone()),
            "{case}"
        );
        let status = world.store.status().unwrap();
        let coverage = language_row(&status, "rust").coverage.clone().unwrap();
        assert_eq!(
            (coverage.complete, coverage.partial, coverage.failed),
            (0, 1, 0),
            "{case}"
        );
        assert_eq!(coverage.summary.as_deref(), Some(summary), "{case}");
        assert_eq!(
            coverage.partial_reasons.capped,
            usize::from(expected.capped),
            "{case}"
        );
        assert_eq!(
            coverage
                .partial_reasons
                .unsupported_occurrences
                .macro_invocation,
            expected.macro_invocation,
            "{case}"
        );
        last_world = Some(world);
    }
    let world = last_world.unwrap();
    // A later native revision rejoins the selected batch, under production limits, and records
    // the rejoined tuple's reasons again.
    write_files(&world.root, &[("src/other.rs", "pub fn other() {}\n")]);
    world.republish_with_rejoin();
    let head = world.store.index_baseline().unwrap();
    let carried = world.store.semantic_at(head).unwrap();
    assert_eq!(
        carried
            .coverage
            .iter()
            .find(|row| row.document_path == "src/lib.rs")
            .unwrap()
            .reasons,
        Some(CoverageReasons::new([2, 1, 0, 0], false, false, false))
    );
    let status = world.store.status().unwrap();
    assert_eq!(
        language_row(&status, "rust")
            .coverage
            .as_ref()
            .unwrap()
            .summary
            .as_deref(),
        Some("partial: 1 · native macro/attribute gaps only")
    );
    // MCP describe reads the same summary for the language's selected producer.
    let tiers = world
        .store
        .evidence_response()
        .unwrap()
        .mcp_language_tiers()
        .unwrap();
    let rust = tiers[1].partial_reasons.as_ref().unwrap();
    assert_eq!(
        rust.summary.as_deref(),
        Some("partial: 1 · native macro/attribute gaps only")
    );
    assert_eq!(
        rust.partial_reasons.unsupported_occurrences.attribute_item,
        1
    );
    assert!(tiers[0].partial_reasons.is_none());
}

/// The aggregate candidate cap still fails typed and atomically on both paths (#394, a).
#[test]
fn real_rust_analyzer_aggregate_candidate_cap_fails_typed_and_atomically() {
    let world = rust_analyzer_world();
    let descriptor = rust_analyzer_batch(&world);
    let head = world.store.index_baseline().unwrap();
    // 52 occurrences and 20 symbol informations: 72 candidates.
    let limits = BatchLimits {
        candidates: 71,
        ..BatchLimits::PRODUCTION
    };
    let error = world
        .join_with(&descriptor, &limits, DestinationMutations::default())
        .map(|_| ())
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<ScipCaptureError>(),
            Some(ScipCaptureError::LimitExceeded(name)) if name == "candidate facts"
        ),
        "{error:#}"
    );
    assert_eq!(
        world
            .try_memory_admission_with(&descriptor, &limits)
            .map(|_| ())
            .unwrap_err(),
        ScipCaptureError::LimitExceeded("candidate facts".into())
    );
    assert_nothing_published(&world, head);
    assert!(world.stage_dirs().is_empty());
    let limits = BatchLimits {
        candidates: 72,
        ..BatchLimits::PRODUCTION
    };
    world
        .join_with(&descriptor, &limits, DestinationMutations::default())
        .unwrap();
}

// Real rust-analyzer 1.98.1 output (`rust-analyzer scip`, the profile-pinned binary) for the
// multi-target crate in `tests/fixtures/scip-rust-analyzer-targets/workspace`, Metadata unit
// dropped as for `RUST_ANALYZER`. rust-analyzer repeats `crate/` in all six targets, `main().`
// in the bin, the build script and the example, and `run().` in the library and the
// `tests/other.rs` crate. `tests/common/mod.rs` belongs to two test crates (#394).
const RUST_ANALYZER_TARGETS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-targets"
);
const RA_CRATE: &str = "rust-analyzer cargo fixture 0.1.0 crate/";
const RA_MAIN: &str = "rust-analyzer cargo fixture 0.1.0 main().";
const RA_RUN: &str = "rust-analyzer cargo fixture 0.1.0 run().";

fn rust_targets_world() -> World {
    world(|root| copy_tree(&Path::new(RUST_ANALYZER_TARGETS).join("workspace"), root))
}

fn rust_targets_documents() -> Vec<u8> {
    fs::read(Path::new(RUST_ANALYZER_TARGETS).join("documents.scip")).unwrap()
}

/// A batch of the fixture's document units behind Metadata for the test workspace: the
/// producer's exact bytes, or, with `edit`, the units decoded, edited and re-encoded.
fn rust_targets_batch(
    world: &World,
    edit: Option<&dyn Fn(&mut scip::types::Document)>,
) -> (PathBuf, String) {
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = format!("file://{}", world.root.display());
    metadata.text_document_encoding = protobuf::EnumOrUnknown::from_i32(1);
    let mut tool = scip::types::ToolInfo::new();
    tool.name = "rust-analyzer".into();
    tool.version = rust_analyzer_version();
    metadata.tool_info = Some(tool).into();
    let mut header = scip::types::Index::new();
    header.metadata = Some(metadata).into();
    let mut artifact = header.write_to_bytes().unwrap();
    match edit {
        None => artifact.extend(rust_targets_documents()),
        Some(edit) => {
            let mut index =
                scip::types::Index::parse_from_bytes(&rust_targets_documents()).unwrap();
            index.documents.iter_mut().for_each(edit);
            artifact.extend(index.write_to_bytes().unwrap());
        }
    }
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    assert_eq!(docs.len(), 8);
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(ordinal, artifact);
    world.write(&fixture)
}

/// `(scope, scope document path)` of every symbol with key `symbol`, sorted.
fn symbol_scopes(publication: &SemanticPublication, symbol: &str) -> Vec<(String, Option<String>)> {
    let mut scopes: Vec<_> = publication
        .symbols
        .iter()
        .filter(|row| row.key.symbol == symbol)
        .map(|row| {
            (
                format!("{:?}", row.key.scope),
                row.key.document.as_ref().map(|d| d.path.clone()),
            )
        })
        .collect();
    scopes.sort();
    scopes
}

/// `(resolution, declared internal target document)` of the one use reference spelled
/// `spelling` in `path`.
fn use_resolution(
    publication: &SemanticPublication,
    path: &str,
    spelling: &str,
) -> (Resolution, Option<String>) {
    let found: Vec<_> = publication
        .references
        .iter()
        .filter(|r| {
            r.document.path == path
                && r.spelling == spelling
                && r.site == trellis::semantic_evidence::ReferenceSite::Use
        })
        .collect();
    let [reference] = found[..] else {
        panic!("{path} {spelling}: {found:?}");
    };
    (
        reference.resolution,
        match &reference.declared_target {
            Some(trellis::semantic_evidence::Target::Internal { document, .. }) => {
                Some(document.path.clone())
            }
            _ => None,
        },
    )
}

/// Owner ruling 2026-10-30 (#394): each Cargo target is its own symbol namespace, derived from
/// the captured `Cargo.toml` and the target roots. Real rust-analyzer keys repeated across
/// targets import as distinct target-scoped symbols; a use resolves in its own target first,
/// then in the library target that defines the key; a document in two test crates keeps
/// global keys. The batch join, the in-memory oracle and stored-original rejoin agree.
#[test]
fn real_rust_analyzer_keys_repeated_across_cargo_targets_import_per_target() {
    let world = rust_targets_world();
    let descriptor = rust_targets_batch(&world, None);
    let staged =
        rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, "targets");
    world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap();
    let target = |root: &str| ("Target".to_owned(), Some(root.to_owned()));
    assert_eq!(
        symbol_scopes(&staged, RA_CRATE),
        [
            target("build.rs"),
            target("examples/demo.rs"),
            target("src/lib.rs"),
            target("src/main.rs"),
            target("tests/it.rs"),
            target("tests/other.rs"),
        ]
    );
    assert_eq!(
        symbol_scopes(&staged, RA_MAIN),
        [
            target("build.rs"),
            target("examples/demo.rs"),
            target("src/main.rs")
        ]
    );
    assert_eq!(
        symbol_scopes(&staged, RA_RUN),
        [target("src/lib.rs"), target("tests/other.rs")]
    );
    // A module file is in the target whose crate root reaches it.
    assert_eq!(
        symbol_scopes(&staged, "rust-analyzer cargo fixture 0.1.0 util/helper()."),
        [target("src/lib.rs")]
    );
    // `tests/common/mod.rs` is reached by two test crates: no target, the global key.
    assert_eq!(
        symbol_scopes(
            &staged,
            "rust-analyzer cargo fixture 0.1.0 common/shared()."
        ),
        [("Global".to_owned(), None)]
    );
    // Own target first: `run()` in tests/other.rs is that crate's; `fixture::run()` from the
    // bin and tests/it.rs, which define none, is the library's.
    let resolved = |path: &str| (Resolution::Resolved, Some(path.to_owned()));
    assert_eq!(
        use_resolution(&staged, "tests/other.rs", "run"),
        resolved("tests/other.rs")
    );
    assert_eq!(
        use_resolution(&staged, "tests/it.rs", "run"),
        resolved("src/lib.rs")
    );
    assert_eq!(
        use_resolution(&staged, "src/main.rs", "run"),
        resolved("src/lib.rs")
    );
    assert_eq!(
        use_resolution(&staged, "examples/demo.rs", "helper"),
        resolved("src/util.rs")
    );
    // A document without a determined target (in two test crates) takes a library's key only
    // when that library is the one target defining it.
    assert_eq!(
        use_resolution(&staged, "tests/common/mod.rs", "helper"),
        resolved("src/util.rs")
    );
    // The target is part of each Rust claim's envelope, so of its digest and proof identity.
    let admission = world.memory_admission(&descriptor);
    let crate_claims: Vec<_> = admission
        .merged
        .claims
        .iter()
        .filter(|c| {
            c.envelope.record_kind == "symbolInformation"
                && c.envelope.raw["symbol"] == json!(RA_CRATE)
        })
        .collect();
    assert_eq!(crate_claims.len(), 6);
    assert!(crate_claims.iter().all(|claim| {
        claim
            .envelope
            .cargo_target
            .as_ref()
            .map(|t| t.root.as_str())
            == Some(claim.envelope.relative_path.as_str())
            && claim
                .canonical_bytes
                .starts_with(b"{\"cargoTarget\":{\"kind\":")
    }));
    let shared = admission
        .merged
        .claims
        .iter()
        .find(|c| c.envelope.relative_path == "tests/common/mod.rs")
        .unwrap();
    assert!(shared.envelope.cargo_target.is_none());
    assert!(shared.canonical_bytes.starts_with(b"{\"formatVersion\":"));
    // Published, then rejoined from the stored original after an unrelated edit.
    let (pin, mut admitted, _) = world.publish(&descriptor).unwrap();
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    assert_published_matches_staged(&world.store.semantic_at(pin).unwrap(), &staged);
    let proofs = stored_proofs(&world);
    write_files(&world.root, &[("Unrelated.java", "class Unrelated {}\n")]);
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_eq!(stored_proofs(&world), proofs);
    let head = world
        .store
        .semantic_at(world.store.index_baseline().unwrap())
        .unwrap();
    let rejoined = SemanticPublication {
        symbols: head.symbols,
        references: head.references,
        ..staged.clone()
    };
    assert_eq!(
        symbol_scopes(&rejoined, RA_CRATE),
        symbol_scopes(&staged, RA_CRATE)
    );
    assert_eq!(
        use_resolution(&rejoined, "tests/it.rs", "run"),
        resolved("src/lib.rs")
    );
}

/// The multi-target fixture as an MCP-servable world.
fn rust_targets_mcp_world() -> World {
    world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            copy_tree(&Path::new(RUST_ANALYZER_TARGETS).join("workspace"), root);
        },
        true,
    )
}

/// The caller declaration (`ownerSyntaxId`) of each emitted incoming caller, in order. A
/// compact caller names it by its `callerLookupKey` instead (#1700).
fn incoming_owners(envelope: &Value) -> Vec<String> {
    envelope["data"]["callers"]
        .as_array()
        .unwrap_or_else(|| panic!("{envelope}"))
        .iter()
        .map(|caller| {
            caller
                .get("ownerSyntaxId")
                .unwrap_or(&caller["callerLookupKey"])
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// #724 (owner ruling 2026-11-06), real rust-analyzer bindings: `run` is declared in the
/// library and in `tests/other.rs`. `fixture::run()` in `src/main.rs` and `tests/it.rs` binds
/// to the library's, `run()` in `tests/other.rs` to its own. Incoming calls for one `run`
/// leave out the callers proven bound to the other and count them in
/// `boundElsewhereOmitted`, before `limit` and `has_more` are decided.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incoming_calls_exclude_and_count_callers_bound_to_another_same_name_declaration() {
    let world = rust_targets_mcp_world();
    drop(world.publish(&rust_targets_batch(&world, None)).unwrap());
    let library = declaration_in(&world, "run", "src/lib.rs");
    let other = declaration_in(&world, "run", "tests/other.rs");
    let main = declaration_in(&world, "main", "src/main.rs");
    let library_runs = declaration_in(&world, "library_runs", "tests/it.rs");
    let local_run = declaration_in(&world, "local_run", "tests/other.rs");
    let mut mcp = McpSession::start(&world, 724);
    let mut incoming = |symbol: &str, limit: u64, compact: bool| {
        mcp.call(
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"symbolId":symbol,"limit":limit,"compact":compact}),
        )
    };
    for compact in [false, true] {
        // A compact caller is named by its stable key, a full one by its syntax ID (#1700).
        let named = |sid: &String, key: &str| {
            if compact { key.to_owned() } else { sid.clone() }
        };
        let local_run = named(&local_run, "tests/other.rs::local_run");
        let main = named(&main, "src/main.rs::main");
        let library_runs = named(&library_runs, "tests/it.rs::library_runs");
        // A compact caller bound to the selected declaration names no target (#1672).
        let target = |caller: &Value, expected: &String| {
            if compact {
                assert!(caller.get("target").is_none(), "{caller}");
            } else {
                assert_eq!(caller["targetId"], json!(expected));
            }
        };
        // Exclusion and count: of three name matches, only `local_run` calls this `run`.
        let page = incoming(&other, 6, compact);
        assert_eq!(
            incoming_owners(&page),
            std::slice::from_ref(&local_run),
            "{page}"
        );
        assert_eq!(page["data"]["boundElsewhereOmitted"], 2, "{page}");
        assert_eq!(page["data"]["match"]["sameNameDeclarations"], 2, "{page}");
        assert_eq!(page["truncated"], false, "{page}");
        let caller = &page["data"]["callers"][0];
        assert_eq!(caller["disposition"], "resolved");
        target(caller, &other);
        // Paging: the production `main` caller ranks first but is excluded, so a one-caller
        // page still holds `local_run`, and the excluded `tests/it.rs` caller after it
        // leaves nothing more: no `limit` truncation.
        let page = incoming(&other, 1, compact);
        assert_eq!(
            incoming_owners(&page),
            std::slice::from_ref(&local_run),
            "{page}"
        );
        assert_eq!(page["truncated"], false, "{page}");
        assert_eq!(page["truncationReason"], Value::Null, "{page}");
        assert_eq!(page["data"]["boundElsewhereOmitted"], 2, "{page}");
        // The library's `run`: a full page with a kept caller beyond it has more; the
        // excluded `tests/other.rs` caller ranks last, so it is not scanned yet.
        let page = incoming(&library, 1, compact);
        assert_eq!(
            incoming_owners(&page),
            std::slice::from_ref(&main),
            "{page}"
        );
        assert_eq!(page["truncationReason"], "limit", "{page}");
        assert!(
            page["data"].get("boundElsewhereOmitted").is_none(),
            "{page}"
        );
        // Two kept callers fill the page; the trailing excluded one is counted and does
        // not make the page look truncated.
        let page = incoming(&library, 2, compact);
        assert_eq!(
            incoming_owners(&page),
            [main.clone(), library_runs.clone()],
            "{page}"
        );
        assert_eq!(page["truncationReason"], Value::Null, "{page}");
        assert_eq!(page["data"]["boundElsewhereOmitted"], 1, "{page}");
        for caller in page["data"]["callers"].as_array().unwrap() {
            target(caller, &library);
        }
    }
    mcp.finish();
}

/// #724: with no semantic binding, every name match stays a caller and nothing is counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incoming_calls_keep_unbound_name_matches() {
    let world = rust_targets_mcp_world();
    let library = declaration_in(&world, "run", "src/lib.rs");
    let mut mcp = McpSession::start(&world, 725);
    let page = mcp.call(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"symbolId":library}),
    );
    assert_eq!(
        incoming_owners(&page),
        [
            declaration_in(&world, "main", "src/main.rs"),
            declaration_in(&world, "library_runs", "tests/it.rs"),
            declaration_in(&world, "local_run", "tests/other.rs"),
        ],
        "{page}"
    );
    assert!(
        page["data"].get("boundElsewhereOmitted").is_none(),
        "{page}"
    );
    for caller in page["data"]["callers"].as_array().unwrap() {
        assert_eq!(caller["binding"], Value::Null, "{page}");
        assert_eq!(caller["evidenceTier"], "syntax", "{page}");
        // #994: a caller with no binding names no target.
        assert_eq!(caller["bindingMatch"], "noTarget", "{page}");
    }
    assert_eq!(
        page["data"]["bindingMatches"],
        json!({"boundHere":0,"pointsHere":0,"pointsElsewhere":0,"noTarget":3}),
        "{page}"
    );
    mcp.finish();
}

/// #994 (owner ruling 2026-11-26, option B), real scip-typescript bindings: `caller` in
/// `src/main.js` calls its own `plain` twice. Fresh, both calls are `boundHere`. An edit
/// then adds a second `plain` in `src/other.js`, so the JavaScript evidence is possibly
/// stale and #724 cannot leave those calls out of the new `plain`'s answer: they are
/// `pointsElsewhere` there, and `pointsHere` in the old `plain`'s answer. Since #1638 (owner
/// ruling 2026-12-10) the new `plain`'s answer leaves them out and counts them by default,
/// and lists them with `includeElsewhere:true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incoming_callers_say_what_their_fresh_or_stale_binding_names() {
    let files = ["src/lib.js", "src/main.js"];
    let published = || {
        let (world, _) = real_fixture_world("issue444-javascript-calls", &files);
        let (p, _) = publish_real_fixture(&world, "issue444-javascript-calls", &files);
        (world, p)
    };
    let (world, _) = published();
    let plain = declaration_in(&world, "plain", "src/main.js");
    let caller = declaration_in(&world, "caller", "src/main.js");
    let assert_page = |page: &Value, caller: &str, tag: &str, same_name: u64| {
        assert_eq!(incoming_owners(page), [caller, caller], "{page}");
        for item in page["data"]["callers"].as_array().unwrap() {
            assert_eq!(item["bindingMatch"], tag, "{page}");
        }
        let mut counts = json!({"boundHere":0,"pointsHere":0,"pointsElsewhere":0,"noTarget":0});
        counts[tag] = json!(2);
        assert_eq!(page["data"]["bindingMatches"], counts, "{page}");
        assert_eq!(
            page["data"]["match"]["sameNameDeclarations"], same_name,
            "{page}"
        );
        assert!(
            page["data"].get("boundElsewhereOmitted").is_none(),
            "{page}"
        );
    };
    let incoming_with = |mcp: &mut McpSession, symbol: &str, include: bool| {
        let mut arguments = json!({"schemaVersion":1,"symbolId":symbol});
        if include {
            arguments["includeElsewhere"] = json!(true);
        }
        mcp.success("trellis_incoming_calls", arguments)
    };
    let incoming = |mcp: &mut McpSession, symbol: &str| incoming_with(mcp, symbol, false);
    let mut mcp = McpSession::start(&world, 994);
    let page = incoming(&mut mcp, &plain);
    assert_page(&page, &caller, "boundHere", 1);
    for item in page["data"]["callers"].as_array().unwrap() {
        assert_eq!(item["freshness"], "fresh", "{page}");
    }
    mcp.finish();

    // The edit runs in a second world, which no MCP session has served yet.
    drop(world);
    let (world, p) = published();
    let plain = declaration_in(&world, "plain", "src/main.js");
    let caller = declaration_in(&world, "caller", "src/main.js");
    write_files(
        &world.root,
        &[("src/other.js", "export function plain() { return 2; }\n")],
    );
    let (graph, native_artifact, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let native = world
        .store
        .publish_native_recovery_for_tests(
            &graph,
            &capture,
            &native_artifact,
            &leader,
            &world.cancel,
        )
        .unwrap();
    drop(leader);
    assert_ne!(native, p);
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let other = declaration_in(&world, "plain", "src/other.js");
    let mut mcp = McpSession::start(&world, 995);
    let page = incoming(&mut mcp, &plain);
    assert_page(&page, &caller, "pointsHere", 2);
    for item in page["data"]["callers"].as_array().unwrap() {
        assert_eq!(item["freshness"], "possiblyStale", "{page}");
    }
    // #1638: by default both calls are left out and counted, under the same tag.
    let page = incoming(&mut mcp, &other);
    assert_eq!(page["data"]["callers"], json!([]), "{page}");
    assert_eq!(page["data"]["pointsElsewhereOmitted"], 2, "{page}");
    assert_eq!(
        page["data"]["bindingMatches"],
        json!({"boundHere":0,"pointsHere":0,"pointsElsewhere":2,"noTarget":0}),
        "{page}"
    );
    assert!(
        page["data"].get("boundElsewhereOmitted").is_none(),
        "{page}"
    );
    assert_eq!(page["truncated"], false, "{page}");
    // The opt-in restores the #994 listing exactly.
    let listed = incoming_with(&mut mcp, &other, true);
    assert_page(&listed, &caller, "pointsElsewhere", 2);
    assert!(
        listed["data"].get("pointsElsewhereOmitted").is_none(),
        "{listed}"
    );
    // The old `plain`'s `pointsHere` callers are listed either way.
    assert_eq!(
        incoming_with(&mut mcp, &plain, true)["data"],
        incoming(&mut mcp, &plain)["data"]
    );
    mcp.finish();
}

/// #724 review: the excluding scan fetches ranked name matches one at a time. It stops at
/// the first kept caller beyond `limit`, stops when the deadline check fails, and without
/// a published producer reads only `limit + 1` rows, never draining the remaining matches.
#[test]
fn incoming_exclusion_scan_fetches_rows_lazily() {
    use trellis::store::EvidenceResponse;
    let world = rust_targets_world();
    drop(world.publish(&rust_targets_batch(&world, None)).unwrap());
    let library = declaration_in(&world, "run", "src/lib.rs");
    let other = declaration_in(&world, "run", "tests/other.rs");
    let response = world.store.evidence_response().unwrap();
    // `fail_after` fails the first deadline check made once that many ranked rows were
    // fetched; checks made before the scan (#1674's unmeasured-source read) pass.
    let scan = |symbol: &str, limit: usize, fail_after: usize| {
        EvidenceResponse::take_incoming_rows_fetched_for_tests();
        let outcome = response.mcp_incoming_excluding_bound_elsewhere(
            symbol,
            0,
            limit,
            None,
            None,
            false,
            &mut || {
                if EvidenceResponse::incoming_rows_fetched_for_tests() >= fail_after {
                    anyhow::bail!("deadline_exceeded: test deadline");
                }
                Ok(())
            },
        );
        (
            outcome,
            EvidenceResponse::take_incoming_rows_fetched_for_tests(),
        )
    };
    // A filled kept prefix: `main` fills `limit:1`, the kept `tests/it.rs` caller proves
    // more; the excluded `tests/other.rs` row after them is never fetched.
    let (found, fetched) = scan(&library, 1, usize::MAX);
    let found = found.unwrap().unwrap();
    assert_eq!((found.calls.len(), found.has_more), (1, true));
    assert_eq!(found.bound_elsewhere_omitted, 0);
    assert_eq!(fetched, 2);
    // Cancellation before the second fetch stops the scan after one row.
    let (failed, fetched) = scan(&other, 6, 1);
    let error = failed.err().expect("cancelled scan fails");
    assert!(
        error.to_string().starts_with("deadline_exceeded:"),
        "{error}"
    );
    assert_eq!(fetched, 1);
    // An exhausted scan reads every match and counts both excluded callers.
    let (found, fetched) = scan(&other, 6, usize::MAX);
    let found = found.unwrap().unwrap();
    assert_eq!((found.calls.len(), found.has_more), (1, false));
    assert_eq!(found.bound_elsewhere_omitted, 2);
    assert_eq!(fetched, 3);
    drop(response);
    // Without a published producer nothing can be excluded: the scan reads `limit + 1`.
    let unbound = rust_targets_world();
    let library = declaration_in(&unbound, "run", "src/lib.rs");
    let response = unbound.store.evidence_response().unwrap();
    EvidenceResponse::take_incoming_rows_fetched_for_tests();
    let found = response
        .mcp_incoming_excluding_bound_elsewhere(&library, 0, 1, None, None, false, &mut || Ok(()))
        .unwrap()
        .unwrap();
    assert_eq!((found.calls.len(), found.has_more), (1, true));
    assert_eq!(EvidenceResponse::take_incoming_rows_fetched_for_tests(), 2);
}

/// Asserts that the batch join of `descriptor` leaves out the rows of the shared key `symbol`
/// but keeps `kept` (its `symbol_scopes`), that each document of `partial` is `partial` with a
/// captured diagnostic and no other is, that the in-memory oracle and contract validation agree,
/// and that the batch publishes (#1602). Returns the staged publication.
fn assert_shared_key_left_out(
    world: &World,
    descriptor: &(PathBuf, String),
    case: &str,
    symbol: &str,
    kept: &[(String, Option<String>)],
    partial: &[&str],
) -> SemanticPublication {
    let limits = BatchLimits::PRODUCTION;
    let (mut admitted, _, _) = world
        .join_with(descriptor, &limits, DestinationMutations::default())
        .unwrap_or_else(|error| panic!("{case}: {error:#}"));
    let staged = testing::staged_publication(&mut admitted).unwrap();
    drop(admitted);
    let memory = world
        .memory_rejoin_with(descriptor, DestinationMutations::default(), &limits)
        .unwrap()
        .publication;
    assert_same_publication(&staged, &memory, case);
    world
        .full_validation(descriptor, DestinationMutations::default(), &staged)
        .unwrap_or_else(|error| panic!("{case}: {error:#}"));
    assert_eq!(symbol_scopes(&staged, symbol), kept, "{case}");
    for coverage in &staged.coverage {
        let diagnosed = coverage
            .reasons
            .as_ref()
            .is_some_and(|reasons| reasons.captured_diagnostics);
        assert_eq!(
            diagnosed,
            partial.contains(&coverage.document_path.as_str()),
            "{case}: {coverage:?}"
        );
    }
    let (pin, _, _) = world
        .publish(descriptor)
        .unwrap_or_else(|error| panic!("{case}: {error:#}"));
    // No shared key reaches the stored rows either.
    let stored = world.store.semantic_at(pin).unwrap();
    assert_eq!(
        stored
            .symbols
            .iter()
            .filter(|row| row.key.symbol == symbol)
            .count(),
        kept.len(),
        "{case}"
    );
    staged
}

/// A key is unique per Cargo target (#394). A second document of one target giving the same
/// key, or a document without a determined target giving a key some target has, shares the key
/// (#1602): only the rows of that namespace's key are left out, and the artifact imports.
#[test]
fn real_rust_analyzer_duplicate_keys_within_a_target_or_against_a_global_key_are_left_out() {
    let index = scip::types::Index::parse_from_bytes(&rust_targets_documents()).unwrap();
    let library_run = index
        .documents
        .iter()
        .find(|d| d.relative_path == "src/lib.rs")
        .and_then(|d| d.symbols.iter().find(|s| s.symbol == RA_RUN))
        .cloned()
        .unwrap();
    let other = ("Target".to_owned(), Some("tests/other.rs".to_owned()));
    for (case, path, kept, partial) in [
        // src/util.rs is in the library target, which already has `run()`; the `run()` of
        // tests/other.rs is another target's and stays.
        (
            "same target",
            "src/util.rs",
            vec![other],
            &["src/lib.rs", "src/util.rs"][..],
        ),
        // tests/common/mod.rs has no target: its global `run()` meets two targets' keys.
        (
            "global against target",
            "tests/common/mod.rs",
            vec![],
            &["src/lib.rs", "tests/common/mod.rs", "tests/other.rs"][..],
        ),
    ] {
        let world = rust_targets_world();
        let edit = |document: &mut scip::types::Document| {
            if document.relative_path == path {
                document.symbols.push(library_run.clone());
            }
        };
        let descriptor = rust_targets_batch(&world, Some(&edit));
        let staged = assert_shared_key_left_out(&world, &descriptor, case, RA_RUN, &kept, partial);
        // Uses still resolve through the definitions.
        assert_eq!(
            use_resolution(&staged, "tests/it.rs", "run").0,
            Resolution::Resolved,
            "{case}"
        );
    }
}

// Real rust-analyzer 1.99.1 output for `tests/fixtures/scip-rust-analyzer-shared-keys/workspace`,
// Metadata unit dropped (#1602). Its library declares `mod inner;` inside a macro invocation,
// so Trellis determines no Cargo target for the package (#394's conservative limit) and every
// document keeps global keys. rust-analyzer gives `crate/` in the library and in both test
// crates, as it did for boa_engine (`cfg_if!` modules, four test crates and a bench).
const RUST_ANALYZER_SHARED_KEYS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-shared-keys"
);
const SHARED_CRATE: &str = "rust-analyzer cargo fixture 0.1.0 crate/";

fn rust_shared_keys_batch(world: &World) -> (PathBuf, String) {
    let artifact = rust_analyzer_artifact_reporting(
        world,
        RUST_ANALYZER_SHARED_KEYS,
        &rust_analyzer_version(),
    );
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    assert_eq!(docs.len(), 4);
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(ordinal, artifact);
    world.write(&fixture)
}

/// #1602: a key that several documents of one artifact give in one namespace names no one
/// symbol. Only those symbol rows are left out, each document giving the key is `partial`
/// with a captured diagnostic, and the rest of the artifact imports: the batch join, the
/// in-memory oracle and publication agree.
#[test]
fn real_rust_analyzer_key_shared_by_documents_without_a_target_imports_the_rest() {
    let world = world(|root| {
        copy_tree(
            &Path::new(RUST_ANALYZER_SHARED_KEYS).join("workspace"),
            root,
        )
    });
    let descriptor = rust_shared_keys_batch(&world);
    let staged = assert_shared_key_left_out(
        &world,
        &descriptor,
        "shared",
        SHARED_CRATE,
        &[],
        &["src/lib.rs", "tests/first.rs", "tests/second.rs"],
    );
    let global = [("Global".to_owned(), None)];
    assert_eq!(
        symbol_scopes(&staged, "rust-analyzer cargo fixture 0.1.0 run()."),
        global
    );
    assert_eq!(
        symbol_scopes(&staged, "rust-analyzer cargo fixture 0.1.0 inner/value()."),
        global
    );
    // Uses still resolve through the definitions: the test crates' `fixture::run()` calls.
    for path in ["tests/first.rs", "tests/second.rs"] {
        assert_eq!(
            use_resolution(&staged, path, "run"),
            (Resolution::Resolved, Some("src/lib.rs".to_owned()))
        );
    }
}

// Real rust-analyzer 1.99.1 output for `tests/fixtures/scip-rust-analyzer-module-paths/workspace`,
// Metadata unit dropped (#1817), with an `old` crate beside it: package `fixture` 0.2.0, whose
// `right::shared::same` is another function of the same module path.
const RUST_ANALYZER_MODULE_PATHS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-module-paths"
);

/// #1817: rust-analyzer gives a file that several modules load one module path. A call through
/// another path names a symbol nothing defines, and stays unresolved: through a second module of
/// the crate, a nested `#[path]`, a plain `mod` below one, and the binary's own module. So does
/// a call into a module a macro wrote. A package of the same name and another version, and the
/// standard library, are external.
#[test]
fn a_rust_call_through_a_files_other_module_path_is_never_external() {
    let world = world(|root| {
        copy_tree(
            &Path::new(RUST_ANALYZER_MODULE_PATHS).join("workspace"),
            root,
        )
    });
    let artifact = rust_analyzer_artifact_of(&world, RUST_ANALYZER_MODULE_PATHS);
    let mut fixture = world.fixture().reference("rust-analyzer");
    // rust-analyzer writes no document for the file that `include!` reads.
    let mut docs = fixture.paths("rust");
    docs.retain(|doc| doc.path != "src/pulled.rs");
    assert_eq!(docs.len(), 10);
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(ordinal, artifact);
    let descriptor = world.write(&fixture);
    let staged = rust_analyzer_publications(
        &world,
        &descriptor,
        &BatchLimits::PRODUCTION,
        "module paths",
    );
    let calls: Vec<_> = rust_calls(&world, &staged.call_bindings)
        .into_iter()
        .map(|[document, callee, resolution, _]| (document, callee, resolution))
        .collect();
    let expected = [
        // rust-analyzer describes this derived method here, so it was never external.
        ("src/lib.rs", "item.clone", "Unresolved"),
        ("src/lib.rs", "alt::renamed", "Resolved"),
        // A module in a function body, under the key of another at the crate root.
        ("src/lib.rs", "kept::renamed", "Unresolved"),
        ("src/lib.rs", "pulled::piece", "Unresolved"),
        ("src/lib.rs", "left::nest::below::root", "Resolved"),
        ("src/lib.rs", "left::nest::leaf::tip", "Resolved"),
        ("src/lib.rs", "left::shared::same", "Resolved"),
        ("src/lib.rs", "made::built", "Unresolved"),
        ("src/lib.rs", "right::nest::below::root", "Unresolved"),
        ("src/lib.rs", "right::nest::leaf::tip", "Unresolved"),
        ("src/lib.rs", "right::shared::same", "Unresolved"),
        ("src/main.rs", "fixture::left::nest::leaf::tip", "Resolved"),
        ("src/main.rs", "mine::same", "Unresolved"),
        ("src/main.rs", "old::right::shared::same", "External"),
        ("src/main.rs", "std::process::id", "External"),
        // The binary loads `alt.rs` as `util`, which in the library is another file.
        ("src/main.rs", "util::renamed", "Unresolved"),
        // A derive in the library's `util` wrote it.
        ("src/main.rs", "Part.clone", "External"),
    ]
    .map(|(document, callee, resolution)| {
        (
            document.to_owned(),
            callee.to_owned(),
            resolution.to_owned(),
        )
    });
    // The anchor is the callee's name token; the call's text gives its path.
    let last = |(document, callee, resolution): &(String, String, String)| {
        (
            document.clone(),
            callee.rsplit([':', '.']).next().unwrap().to_owned(),
            resolution.clone(),
        )
    };
    let mut expected: Vec<_> = expected.iter().map(last).collect();
    let mut calls: Vec<_> = calls.iter().map(last).collect();
    expected.sort();
    calls.sort();
    assert_eq!(calls, expected);
}

// Real rust-analyzer 1.98.1 output for the two-package workspace in
// `tests/fixtures/scip-rust-analyzer-packages/workspace`, Metadata unit dropped: libraries
// `alpha 0.1.0` and `beta 0.2.0` each define `run()`, and beta's test crate calls both.
const RUST_ANALYZER_PACKAGES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-packages"
);
const ALPHA_RUN: &str = "rust-analyzer cargo alpha 0.1.0 run().";

/// A batch of the two-package fixture, each symbol spelling passed through `rename` in the
/// documents `rename` is given.
fn rust_packages_batch(world: &World, rename: &dyn Fn(&str, &str) -> String) -> (PathBuf, String) {
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = format!("file://{}", world.root.display());
    metadata.text_document_encoding = protobuf::EnumOrUnknown::from_i32(1);
    let mut tool = scip::types::ToolInfo::new();
    tool.name = "rust-analyzer".into();
    tool.version = rust_analyzer_version();
    metadata.tool_info = Some(tool).into();
    let mut header = scip::types::Index::new();
    header.metadata = Some(metadata).into();
    let mut artifact = header.write_to_bytes().unwrap();
    let documents = fs::read(Path::new(RUST_ANALYZER_PACKAGES).join("documents.scip")).unwrap();
    let mut index = scip::types::Index::parse_from_bytes(&documents).unwrap();
    for document in &mut index.documents {
        let path = document.relative_path.clone();
        for occurrence in &mut document.occurrences {
            occurrence.symbol = rename(&path, &occurrence.symbol);
        }
        for symbol in &mut document.symbols {
            symbol.symbol = rename(&path, &symbol.symbol);
        }
    }
    artifact.extend(index.write_to_bytes().unwrap());
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    assert_eq!(docs.len(), 3);
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(ordinal, artifact);
    world.write(&fixture)
}

/// Supervisor ruling on #394 ruling 2: the library fallback must also match the package
/// rust-analyzer's key names against the admitted manifest's `[package]` name and version.
/// Two workspace libraries defining the same key resolve by package; a key whose package
/// version is not the manifest's keeps the global key.
#[test]
fn real_rust_analyzer_library_fallback_matches_the_keys_package() {
    let world = world(|root| copy_tree(&Path::new(RUST_ANALYZER_PACKAGES).join("workspace"), root));
    let uses = "crates/beta/tests/uses.rs";
    let resolved = |path: &str| (Resolution::Resolved, Some(path.to_owned()));
    let alpha = "crates/alpha/src/lib.rs";
    // The producer's own keys: each call resolves to its package's library.
    let descriptor = rust_packages_batch(&world, &|_, symbol| symbol.to_owned());
    let staged = rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, "own");
    world
        .full_validation(&descriptor, DestinationMutations::default(), &staged)
        .unwrap();
    assert_eq!(
        symbol_scopes(&staged, ALPHA_RUN),
        [("Target".to_owned(), Some(alpha.to_owned()))]
    );
    let calls = |publication: &SemanticPublication| {
        let mut found: Vec<_> = publication
            .references
            .iter()
            .filter(|r| r.document.path == uses && r.spelling == "run")
            .map(|r| {
                (
                    r.resolution,
                    match &r.declared_target {
                        Some(trellis::semantic_evidence::Target::Internal { document, .. }) => {
                            Some(document.path.clone())
                        }
                        _ => None,
                    },
                )
            })
            .collect();
        found.sort_by_key(|(_, path)| path.clone());
        found
    };
    assert_eq!(
        calls(&staged),
        [resolved(alpha), resolved("crates/beta/src/lib.rs")]
    );
    // Both libraries define alpha's key: only alpha's manifest names its package.
    let same_key = |path: &str, symbol: &str| {
        if path == "crates/beta/src/lib.rs" {
            symbol.replace("cargo beta 0.2.0 run().", "cargo alpha 0.1.0 run().")
        } else {
            symbol.to_owned()
        }
    };
    let descriptor = rust_packages_batch(&world, &same_key);
    let staged =
        rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, "same key");
    assert_eq!(
        symbol_scopes(&staged, ALPHA_RUN),
        [
            ("Target".to_owned(), Some(alpha.to_owned())),
            (
                "Target".to_owned(),
                Some("crates/beta/src/lib.rs".to_owned())
            ),
        ]
    );
    assert!(calls(&staged).contains(&resolved(alpha)));
    // A key naming a version the manifest does not state matches no library: global key,
    // which no document defines, so the use stays unresolved.
    let other_version = |_: &str, symbol: &str| symbol.replace("alpha 0.1.0", "alpha 9.9.9");
    let descriptor = rust_packages_batch(&world, &other_version);
    let staged =
        rust_analyzer_publications(&world, &descriptor, &BatchLimits::PRODUCTION, "version");
    assert!(calls(&staged).contains(&(Resolution::Unresolved, None)));
}

// Owner ruling 2026-10-30 (#483): the default semantic producer is chosen per language.

const JS_FILES: [&str; 2] = ["src/lib.js", "src/main.js"];
const JS_FIXTURE: &str = "issue444-javascript-calls";

/// The real rust-analyzer crate and the real scip-typescript sources in one workspace, with
/// the workspace marker an MCP session selects.
fn mixed_world() -> World {
    let js = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/semantic-import")
        .join(JS_FIXTURE);
    world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            copy_tree(&Path::new(RUST_ANALYZER).join("workspace"), root);
            for path in JS_FILES {
                fs::write(root.join(path), fs::read(js.join(path)).unwrap()).unwrap();
            }
            // The fixture's package root names its module markers (#443).
            fs::write(
                root.join("package.json"),
                r#"{"name":"issue444-fixture","version":"1.0.0"}"#,
            )
            .unwrap();
        },
        true,
    )
}

/// The syntax ID of the declaration named `name` in `path`.
fn declaration_in(world: &World, name: &str, path: &str) -> String {
    let (_, native, _) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let found: Vec<_> = native
        .declarations
        .iter()
        .filter(|d| d.name.as_deref() == Some(name) && d.document.path == path)
        .collect();
    assert_eq!(found.len(), 1, "{name} in {path}");
    found[0].syntax_id.clone()
}

/// Every published producer ID at the head.
fn head_producers(world: &World) -> Vec<String> {
    let head = world.store.index_baseline().unwrap();
    world
        .store
        .semantic_at(head)
        .unwrap()
        .producers
        .iter()
        .map(|producer| producer.id.clone())
        .collect()
}

/// Status names a language's failed documents before its partial ones: a document the producer
/// excluded as failed is `not in producer output` in the one-line coverage summary.
#[test]
fn coverage_summary_names_failed_documents_first() {
    let world = world(|root| {
        write_files(
            root,
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"gaps\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                ),
                ("src/lib.rs", GAPS_RS),
                ("src/gated.rs", "pub fn gated() {}\n"),
            ],
        )
    });
    let mut fixture = world.fixture();
    fixture.artifact("rust", vec![gaps_doc()]);
    fixture.exclude("rust", "src/gated.rs", "failed");
    let descriptor = world.write(&fixture);
    world.publish(&descriptor).unwrap();
    let status = world.store.status().unwrap();
    let coverage = language_row(&status, "rust").coverage.clone().unwrap();
    assert_eq!(
        (coverage.complete, coverage.partial, coverage.failed),
        (0, 1, 1)
    );
    assert_eq!(
        coverage.summary.as_deref(),
        Some("failed: 1 · not in producer output; partial: 1 · native macro/attribute gaps only")
    );
}

fn language_row<'s>(
    status: &'s trellis::model::IndexStatus,
    language: &str,
) -> &'s trellis::model::LanguageSemantic {
    status
        .semantic_languages
        .iter()
        .find(|row| row.language == language)
        .unwrap_or_else(|| panic!("{language}: {:?}", status.semantic_languages))
}

/// The step evidence of each call step in a sequence, by label.
fn sequence_targets(view: &trellis::behavior::SequenceView) -> Vec<(String, Option<String>)> {
    fn steps(all: &[trellis::behavior::SequenceStep]) -> Vec<&trellis::behavior::SequenceStep> {
        all.iter()
            .flat_map(|s| {
                std::iter::once(s)
                    .chain(steps(&s.children))
                    .chain(steps(&s.alternate))
            })
            .collect()
    }
    steps(&view.steps)
        .into_iter()
        .filter(|step| step.call_evidence.is_some())
        .map(|step| (step.label.clone(), step.target.clone()))
        .collect()
}

fn warning<'v>(envelope: &'v Value, code: &str) -> Option<&'v Value> {
    envelope["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["code"] == code)
}

/// #1637: stored site counts that bind more calls than the head measured fail a public MCP
/// evidence call typed, and that call alone schedules the rebuild: the handler's pin read is
/// the head status, so the projection runs inside the reported read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overcounted_sites_fail_an_mcp_read_typed_and_schedule_a_rebuild() {
    let world = mixed_world();
    publish_real_fixture(&world, JS_FIXTURE, &JS_FILES);
    let mut mcp = McpSession::start(&world, 1637);
    assert!(!mcp.runtime.mcp_recovery_pending_for_tests().unwrap());
    let db = rusqlite::Connection::open(&world.index_db).unwrap();
    assert!(
        db.execute(
            "UPDATE document_versions SET call_count=0 WHERE language='javascript'",
            []
        )
        .unwrap()
            > 0
    );
    drop(db);
    let found = mcp.call(
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"caller"}),
    );
    assert_eq!(found["error"]["code"], "store_unavailable", "{found}");
    assert!(mcp.runtime.mcp_recovery_pending_for_tests().unwrap());
    mcp.finish();
}

/// With rust-analyzer and scip-typescript both published, each language selects its own
/// producer: status, the CLI query and symbols, MCP and the web sequence. An explicit
/// producer still overrides and is validated.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_language_selects_its_own_published_producer() {
    use trellis::graph_query::BoundaryReason;
    use trellis::model::SemanticState;
    let world = mixed_world();
    let rust = rust_analyzer_batch(&world);
    drop(world.publish(&rust).unwrap());
    let (pin, _) = publish_real_fixture(&world, JS_FIXTURE, &JS_FILES);
    assert_eq!(head_producers(&world), ["rust-analyzer", "scip-typescript"]);
    let run = declaration_in(&world, "run", "src/lib.rs");
    let double = declaration_in(&world, "double", "src/util.rs");
    let saturating = declaration_in(&world, "saturating", "src/util.rs");
    let caller = declaration_in(&world, "caller", "src/main.js");
    let helper = declaration_in(&world, "helper", "src/lib.js");
    let response = world.store.evidence_response().unwrap();

    // Status: per-language state and counts, and their combined total.
    for status in [response.status().unwrap(), world.store.status().unwrap()] {
        assert_eq!(status.semantic_producer_id, None);
        assert_eq!(status.semantic_note, None);
        assert_eq!(status.semantic_languages.len(), 2);
        for (language, producer) in [("javascript", "scip-typescript"), ("rust", "rust-analyzer")] {
            let row = language_row(&status, language);
            assert_eq!(row.semantic_producer_id.as_deref(), Some(producer));
            assert_eq!(row.semantic_note, None);
            assert_eq!(row.semantic_state, SemanticState::Fresh, "{row:?}");
            assert!(row.internal > 0, "{row:?}");
            assert_eq!(
                row.internal + row.external + row.ambiguous + row.unresolved,
                row.calls,
                "{row:?}"
            );
            // #1637: the site summary partitions the same measured calls.
            let sites = &row.sites;
            assert_eq!(
                sites.bound as usize,
                row.internal + row.external + row.ambiguous,
                "{row:?}"
            );
            assert_eq!(
                (sites.bound + sites.unresolved + sites.no_evidence) as usize,
                row.calls,
                "{row:?}"
            );
            assert_eq!(
                sites.unresolved + sites.no_evidence,
                row.unresolved as u64,
                "{row:?}"
            );
        }
        let rows = &status.semantic_languages;
        assert_eq!(
            status.stats.internal,
            rows.iter().map(|row| row.internal).sum::<usize>()
        );
        assert_eq!(
            status.stats.external,
            rows.iter().map(|row| row.external).sum::<usize>()
        );
        assert_eq!(
            status.stats.ambiguous,
            rows.iter().map(|row| row.ambiguous).sum::<usize>()
        );
        assert_eq!(status.stats.semantic_state, SemanticState::Fresh);
    }

    // CLI query: each seed uses its own language's producer, and the walk follows direct
    // bindings to depth 2 (`run` -> `double` -> `saturating`).
    let mut deep = view_query(&run, None);
    deep.depth = 2;
    let view = response.query_view(&deep).unwrap().unwrap();
    assert_eq!(view.revision, pin);
    assert_eq!(view.semantic.producer_id.as_deref(), Some("rust-analyzer"));
    assert_eq!(view.semantic.note, None);
    let nodes: Vec<_> = view.nodes.iter().map(|n| n.id.clone()).collect();
    let new = declaration_in(&world, "new", "src/lib.rs");
    let add = declaration_in(&world, "add", "src/lib.rs");
    assert_eq!(
        nodes,
        [run.clone(), new, add, double.clone(), saturating.clone()]
    );
    assert!(
        view.nodes
            .iter()
            .all(|n| n.provenance.semantic == SemanticState::Fresh),
        "{:?}",
        view.nodes
            .iter()
            .map(|n| (&n.name, &n.path, n.provenance.semantic))
            .collect::<Vec<_>>()
    );
    assert!(view.semantic.bindings.iter().any(|b| {
        b.boundary_reason == BoundaryReason::None && b.target_id.as_ref() == Some(&saturating)
    }));
    let view = response
        .query_view(&view_query(&caller, None))
        .unwrap()
        .unwrap();
    assert_eq!(
        view.semantic.producer_id.as_deref(),
        Some("scip-typescript")
    );
    assert_eq!(view.semantic.note, None);
    assert!(
        view.semantic
            .bindings
            .iter()
            .any(|b| b.target_id.as_ref() == Some(&helper))
    );
    // An explicit producer overrides, and one that does not cover the language says so.
    let view = response
        .query_view(&view_query(&caller, Some("rust-analyzer")))
        .unwrap()
        .unwrap();
    assert_eq!(view.semantic.producer_id.as_deref(), Some("rust-analyzer"));
    assert_eq!(
        view.semantic.note.as_deref(),
        Some(trellis::graph_query::LANGUAGE_NOTE)
    );
    assert!(view.semantic.bindings.is_empty());
    let unpublished = response
        .query_view(&view_query(&caller, Some("not-published")))
        .unwrap_err();
    assert!(
        unpublished
            .downcast_ref::<trellis::store::ProducerNotPublished>()
            .is_some(),
        "{unpublished:#}"
    );

    // CLI symbols report each language's selected producer state.
    for name in ["double", "helper"] {
        let (_, symbols) = response.symbols_at(name, 10).unwrap();
        let symbol = symbols.iter().find(|s| s.name == name).unwrap();
        assert_eq!(symbol.provenance.semantic, SemanticState::Fresh, "{name}");
    }
    drop(response);

    // The web sequence: each seed's language uses its own producer.
    let rust_sequence = world.store.sequence_at(&run, pin, false).unwrap().unwrap();
    assert!(
        sequence_targets(&rust_sequence)
            .iter()
            .any(|(label, target)| label.contains("double") && target.as_ref() == Some(&double)),
        "{:?}",
        sequence_targets(&rust_sequence)
    );
    let js_sequence = world
        .store
        .sequence_at(&caller, pin, false)
        .unwrap()
        .unwrap();
    assert!(
        sequence_targets(&js_sequence)
            .iter()
            .any(|(label, target)| label.contains("helper") && target.as_ref() == Some(&helper)),
        "{:?}",
        sequence_targets(&js_sequence)
    );
    for view in [&rust_sequence, &js_sequence] {
        assert!(
            !view.warnings.iter().any(|w| w.contains("showing syntax")),
            "{:?}",
            view.warnings
        );
    }

    // MCP: the call graph, outgoing and incoming calls take each language's producer.
    let mut mcp = McpSession::start(&world, 483);
    for (root, target) in [(&run, &double), (&caller, &helper)] {
        let graph = mcp.call(
            "trellis_call_graph",
            json!({"schemaVersion":1,"symbolId":root,"depth":1}),
        );
        let edges = graph["data"]["result"]["edges"].as_array().unwrap();
        assert!(
            edges.iter().any(|e| e["to"] == json!(target)
                && e["boundaryReason"] == "none"
                && e["binding"]["resolution"] == "resolved"),
            "{graph}"
        );
        assert_eq!(warning(&graph, "syntaxOnly"), None, "{graph}");
        let outgoing = mcp.call(
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"symbolId":root}),
        );
        assert!(
            outgoing["data"]["calls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["targetId"] == json!(target) && c["evidenceTier"] == "semantic"),
            "{outgoing}"
        );
        assert_eq!(warning(&outgoing, "syntaxOnly"), None, "{outgoing}");
    }
    let incoming = mcp.call(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"symbolId":double}),
    );
    assert!(
        incoming["data"]["callers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["targetId"] == json!(double)),
        "{incoming}"
    );
    // #1637: every scope row reports the language's measured calls as status counts them.
    let status = world.store.status().unwrap();
    for row in incoming["data"]["scopeCoverage"].as_array().unwrap() {
        let language = row["language"].as_str().unwrap();
        let expected = status
            .semantic_languages
            .iter()
            .find(|status| status.language == language)
            .map_or(json!({"bound":0,"unresolved":0,"noEvidence":0,"producerCalls":0,
                "opaqueSkips":{"macroInvocation":0,"attributeItem":0,"macroDefinition":0,"other":0}}),
                |status| serde_json::to_value(&status.sites).unwrap());
        assert_eq!(row["semantic"]["sites"], expected, "{language}: {incoming}");
    }
    let rust = &incoming["data"]["scopeCoverage"][1]["semantic"]["sites"];
    assert!(rust["bound"].as_u64().unwrap() > 0, "{incoming}");
    // An explicit producer outside the root's language leaves its calls syntax only (D8).
    let graph = mcp.call(
        "trellis_call_graph",
        json!({"schemaVersion":1,"symbolId":caller,"depth":1,"semanticProducerId":"rust-analyzer"}),
    );
    assert!(
        graph["data"]["result"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["binding"].is_null()),
        "{graph}"
    );
    mcp.finish();
    assert!(!world.store.recovery_pending_for_tests());
}

/// Two producers covering JavaScript leave only JavaScript syntax only, with the note naming
/// it; Rust keeps its sole producer. An explicit producer still selects one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_producers_for_one_language_fall_back_for_that_language_only() {
    use trellis::model::SemanticState;
    let world = mixed_world();
    publish_real_fixture(&world, JS_FIXTURE, &JS_FILES);
    // The synthetic producer covers every language; its artifact covers the Rust documents.
    let mut synthetic = world.fixture();
    let docs = synthetic.paths("rust");
    assert_eq!(docs.len(), 2);
    synthetic.artifact("rust", docs);
    let descriptor = world.write(&synthetic);
    let (pin, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producers = head_producers(&world);
    assert_eq!(producers.len(), 2);
    let synthetic_id = producers
        .iter()
        .find(|id| *id != "scip-typescript")
        .unwrap()
        .clone();
    let note = trellis::graph_query::multiple_producers_note("javascript");
    let run = declaration_in(&world, "run", "src/lib.rs");
    let caller = declaration_in(&world, "caller", "src/main.js");
    let response = world.store.evidence_response().unwrap();

    let status = response.status().unwrap();
    let js = language_row(&status, "javascript");
    assert_eq!(js.semantic_producer_id, None);
    assert_eq!(js.semantic_note.as_deref(), Some(note.as_str()));
    assert_eq!(js.semantic_state, SemanticState::Unavailable);
    assert_eq!(
        (js.internal, js.external, js.ambiguous, js.unresolved),
        (0, 0, 0, js.calls)
    );
    let rust = language_row(&status, "rust");
    assert_eq!(
        rust.semantic_producer_id.as_deref(),
        Some(synthetic_id.as_str())
    );
    assert_eq!(rust.semantic_note, None);
    assert_ne!(rust.semantic_state, SemanticState::Unavailable);
    assert_eq!(
        status.semantic_producer_id.as_deref(),
        Some(synthetic_id.as_str())
    );
    assert_eq!(status.semantic_note.as_deref(), Some(note.as_str()));

    let view = response
        .query_view(&view_query(&caller, None))
        .unwrap()
        .unwrap();
    assert_eq!(view.semantic.producer_id, None);
    assert_eq!(view.semantic.note.as_deref(), Some(note.as_str()));
    assert!(view.semantic.bindings.is_empty());
    let view = response
        .query_view(&view_query(&run, None))
        .unwrap()
        .unwrap();
    assert_eq!(
        view.semantic.producer_id.as_deref(),
        Some(synthetic_id.as_str())
    );
    assert_eq!(view.semantic.note, None);
    // The explicit producer overrides the fallback.
    let view = response
        .query_view(&view_query(&caller, Some("scip-typescript")))
        .unwrap()
        .unwrap();
    assert_eq!(view.semantic.note, None);
    assert!(!view.semantic.bindings.is_empty());
    drop(response);

    let js_sequence = world
        .store
        .sequence_at(&caller, pin, false)
        .unwrap()
        .unwrap();
    assert!(
        js_sequence.warnings.contains(&note),
        "{:?}",
        js_sequence.warnings
    );
    assert!(
        sequence_targets(&js_sequence)
            .iter()
            .all(|(_, target)| target.is_none())
    );
    let rust_sequence = world.store.sequence_at(&run, pin, false).unwrap().unwrap();
    assert!(!rust_sequence.warnings.contains(&note));

    let mut mcp = McpSession::start(&world, 484);
    let syntax_only = json!({"code":"syntaxOnly","message":note,"provenanceId":null});
    let graph = mcp.call(
        "trellis_call_graph",
        json!({"schemaVersion":1,"symbolId":caller,"depth":1}),
    );
    assert_eq!(warning(&graph, "syntaxOnly"), Some(&syntax_only), "{graph}");
    assert!(
        graph["data"]["result"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["binding"].is_null()),
        "{graph}"
    );
    let outgoing = mcp.call(
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"symbolId":caller}),
    );
    assert_eq!(
        warning(&outgoing, "syntaxOnly"),
        Some(&syntax_only),
        "{outgoing}"
    );
    let graph = mcp.call(
        "trellis_call_graph",
        json!({"schemaVersion":1,"symbolId":run,"depth":1}),
    );
    assert_eq!(warning(&graph, "syntaxOnly"), None, "{graph}");
    let graph = mcp.call(
        "trellis_call_graph",
        json!({"schemaVersion":1,"symbolId":caller,"depth":1,"semanticProducerId":"scip-typescript"}),
    );
    assert_eq!(warning(&graph, "syntaxOnly"), None, "{graph}");
    assert!(
        graph["data"]["result"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| !e["binding"].is_null()),
        "{graph}"
    );
    mcp.finish();
    assert!(!world.store.recovery_pending_for_tests());
}

#[test]
fn bounded_retained_adapter_accepts_original_whitespace_descriptor_bytes() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    let bytes = serde_json::to_vec_pretty(&descriptor_value(&descriptor)).unwrap();
    fs::write(&descriptor.0, &bytes).unwrap();
    let descriptor = (descriptor.0, semantic_batch_support::sha256(&bytes));
    drop(world.publish(&descriptor).unwrap());
    world.republish_with_rejoin();
    assert_eq!(world.rejoin_failures(), 0);
    assert_delayed_import_matches_full(&world, &descriptor);
    let retained: Vec<u8> = world
        .db()
        .query_row(
            "SELECT descriptor_bytes FROM semantic_raw_batches",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained, bytes);
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn bounded_retained_binary_and_proof_corruption_publish_no_partial_facts_or_cache() {
    for proof in [false, true] {
        let (world, _, _) = delayed_import_world(false);
        assert_eq!(
            world.count("SELECT COUNT(*) FROM semantic_batch_witnesses"),
            0
        );
        assert_eq!(
            world.count("SELECT COUNT(*) FROM semantic_batch_witness_documents"),
            0
        );
        world
            .store
            .with_index_sql_for_tests(|db| {
                if proof {
                    // A changed proof: FULL compares it with the binary by identity.
                    db.execute(
                        "UPDATE semantic_raw_proofs SET fact_digest=zeroblob(32) WHERE rowid=(SELECT MAX(rowid) FROM semantic_raw_proofs)",
                        [],
                    )?;
                } else {
                    let (capture, mut bytes): (i64, Vec<u8>) = db.query_row(
                        "SELECT capture_id,binary_bytes FROM semantic_raw_captures LIMIT 1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?;
                    *bytes.last_mut().unwrap() ^= 1;
                    db.execute(
                        "UPDATE semantic_raw_captures SET binary_bytes=?1 WHERE capture_id=?2",
                        rusqlite::params![bytes, capture],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        // A same-native republish copies the validated rows; an edit makes S re-admit the
        // retained batch through bounded FULL, which authenticates it.
        write_files(
            &world.root,
            &[("src/C.js", "function other(){ return 9; }\n")],
        );
        world.republish_with_rejoin();
        let head = world.store.index_baseline().unwrap();
        let snapshot = world.store.semantic_at(head).unwrap();
        assert_eq!(snapshot.coverage.len(), 3);
        assert!(
            snapshot
                .coverage
                .iter()
                .all(|row| { row.state == trellis::semantic_evidence::CoverageState::Failed })
        );
        assert!(snapshot.provenance.is_empty());
        assert!(snapshot.symbols.is_empty());
        assert!(snapshot.declaration_bindings.is_empty());
        assert!(snapshot.references.is_empty());
        assert!(snapshot.call_bindings.is_empty());
        assert!(snapshot.type_relationships.is_empty());
        assert_eq!(
            world.count("SELECT COUNT(*) FROM semantic_batch_witnesses"),
            0
        );
        assert_eq!(
            world.count("SELECT COUNT(*) FROM semantic_batch_witness_documents"),
            0
        );
        assert!(world.stage_dirs().is_empty());
    }
}

#[test]
fn bounded_retained_cancellation_after_streaming_rolls_back_publication_and_cache() {
    use std::sync::atomic::Ordering;
    use trellis::store::SemanticPublicationStage;

    let (world, _, _) = delayed_import_world(false);
    let prior = world.store.index_baseline().unwrap();
    let snapshot = world.store.semantic_at(prior).unwrap();
    let revisions = world.count("SELECT COUNT(*) FROM native_revisions");
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_batch_witnesses"),
        0
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_batch_witness_documents"),
        0
    );
    let observed = Arc::new(AtomicBool::new(false));
    let observed_hook = observed.clone();
    let cancel = world.cancel.clone();
    world
        .store
        .set_semantic_publication_observer_for_tests(move |stage, db| {
            if stage == SemanticPublicationStage::AfterDocument {
                assert_eq!(
                    db.query_row("SELECT COUNT(*) FROM semantic_batch_witnesses", [], |r| r
                        .get::<_, i64>(
                        0
                    ))
                    .unwrap(),
                    1
                );
                assert_eq!(
                    db.query_row(
                        "SELECT COUNT(*) FROM semantic_batch_witness_documents",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                    3
                );
                observed_hook.store(true, Ordering::Release);
                cancel.store(true, Ordering::Release);
            }
        });
    write_files(
        &world.root,
        &[("src/C.js", "function other(){ return 9; }\n")],
    );
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    // Native-first: N publishes; the FULL catch-up S stages the capture witness and is the
    // transaction a late cancellation rolls back, cache and all.
    let native_pin = world
        .store
        .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &world.cancel)
        .unwrap();
    drop(leader);
    let result = world.store.catch_up_semantic_for_tests(&world.cancel);
    assert!(observed.load(Ordering::Acquire));
    let error = result.unwrap_err();
    assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    world.cancel.store(false, Ordering::Release);
    assert_eq!(world.store.index_baseline().unwrap(), native_pin);
    assert_eq!(world.store.semantic_at(prior).unwrap(), snapshot);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM native_revisions"),
        revisions + 1
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_batch_witnesses"),
        0
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_batch_witness_documents"),
        0
    );
    assert!(world.stage_dirs().is_empty());
}

#[test]
fn rust_below_head_rejoin_is_local_unless_cargo_context_differs_from_capture() {
    const MANIFEST: &str = "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n";
    const MOVED: &str =
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/alt.rs\"\n";
    const LIB: &str = "mod b;\nfn run() { b::target(); }\n";
    const B: &str = "pub fn target() {}\n";
    const RUN: &str = "rust-analyzer cargo fixture 0.1.0 run().";
    const TARGET: &str = "rust-analyzer cargo fixture 0.1.0 b/target().";
    let world = world_with(
        |root| {
            write_files(
                root,
                &[
                    ("Cargo.toml", MANIFEST),
                    ("src/lib.rs", LIB),
                    ("src/b.rs", B),
                    ("src/alt.rs", "mod b;\n"),
                    ("src/c.rs", "fn extra() {}\n"),
                ],
            );
        },
        true,
    );
    let docs = || {
        let lib = occ_at(DocSpec::new("src/lib.rs"), LIB, ("run", 0), None, RUN, 1);
        let lib = occ_at(lib, LIB, ("target", 0), Some(8), TARGET, 0).symbol(RUN, 17, &[]);
        let b = occ_at(DocSpec::new("src/b.rs"), B, ("target", 0), None, TARGET, 1).symbol(
            TARGET,
            17,
            &[],
        );
        vec![DocSpec::new("src/alt.rs"), b, DocSpec::new("src/c.rs"), lib]
    };
    let captured = world.store.index_baseline().unwrap();
    let (original_native, _) = world.store.retained_native_snapshot_at(captured).unwrap();
    let mut fixture = world.fixture().reference("rust-analyzer");
    fixture.artifact("rust", docs());
    let descriptor = world.write(&fixture);
    write_files(&world.root, &[("src/c.rs", "fn extra() { let _ = 0; }\n")]);
    world.republish();
    world.publish(&descriptor).unwrap();
    let counts = world._state.path().join("rust-owner-counts.json");
    world.work_counts(&counts);
    world.full_oracle(true);
    for value in 1..=2 {
        let work = local_edit(
            &world,
            "src/c.rs",
            &format!("fn extra() {{ let _ = {value}; }}\n"),
            &counts,
        );
        assert_delayed_import_matches_full(&world, &descriptor);
        if value == 1 {
            assert_eq!(
                work["fallbackReasons"],
                json!(["original_import_missing"]),
                "{work}"
            );
        } else {
            assert_delayed_import_witnessed(&work);
            assert_eq!(work["originalRawDecodes"], 0, "{work}");
        }
    }

    write_files(&world.root, &[("Cargo.toml", MOVED)]);
    let (moved, session) = trellis::index_coordinator::reconcile_workspace(
        &world.store,
        &IndexOptions::new(world.root.clone()),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    drop(session);
    // Startup reconciliation completes at native N; its semantic S follows.
    world
        .store
        .catch_up_semantic_for_tests(&world.cancel)
        .unwrap();
    let (moved_native, _) = world.store.retained_native_snapshot_at(moved).unwrap();
    assert_ne!(
        original_native.revision.dependency_hash,
        moved_native.revision.dependency_hash
    );
    for value in 3..=4 {
        let old = world.store.index_baseline().unwrap();
        let previous = world.store.semantic_at(old).unwrap();
        let work = local_edit(
            &world,
            "src/c.rs",
            &format!("fn extra() {{ let _ = {value}; }}\n"),
            &counts,
        );
        assert_eq!(work["fullFallbacks"], 1, "{work}");
        assert_eq!(work["witnessedRejoins"], 0, "{work}");
        assert_eq!(
            work["fallbackReasons"],
            json!(["destination_witness_unavailable"]),
            "{work}"
        );
        let published = assert_delayed_import_matches_full(&world, &descriptor);
        assert_eq!(world.store.semantic_at(old).unwrap(), previous);
        assert_eq!(
            world
                .store
                .selected_raw_inputs_at(world.store.index_baseline().unwrap())
                .unwrap()[0]
                .captured_pin,
            captured
        );
        let target = published
            .symbols
            .iter()
            .find(|row| row.key.symbol == TARGET)
            .unwrap();
        assert_eq!(target.key.document.as_ref().unwrap().path, "src/lib.rs");
        let (native, _) = world
            .store
            .retained_native_snapshot_at(world.store.index_baseline().unwrap())
            .unwrap();
        assert!(published.call_bindings.iter().any(|call| matches!(
            &call.declared_target,
            Some(trellis::semantic_evidence::Target::Internal { revision_id, document, .. })
                if revision_id == &native.revision.id && document.path == "src/b.rs"
        )));
        assert!(
            published
                .references
                .iter()
                .any(|reference| reference.spelling == "target"
                    && reference.resolution == Resolution::Resolved)
        );
    }

    let recaptured = world.store.index_baseline().unwrap();
    let mut fixture = world.fixture().reference("rust-analyzer");
    let mut fresh_docs = docs();
    fresh_docs[2] = DocSpec::new("src/c.rs")
        .occurrence(
            &[0, 3, 8],
            &[],
            "rust-analyzer cargo fixture 0.1.0 extra().",
            1,
        )
        .symbol("rust-analyzer cargo fixture 0.1.0 extra().", 17, &[]);
    fixture.artifact("rust", fresh_docs);
    let replacement = world.write(&fixture);
    world.publish(&replacement).unwrap();
    let work = local_edit(&world, "src/c.rs", "fn extra() { let _ = 5; }\n", &counts);
    assert_delayed_import_witnessed(&work);
    assert_eq!(work["originalRawDecodes"], 0, "{work}");
    let published = assert_delayed_import_matches_full(&world, &replacement);
    let target = published
        .symbols
        .iter()
        .find(|row| row.key.symbol == TARGET)
        .unwrap();
    assert_eq!(target.key.document.as_ref().unwrap().path, "src/alt.rs");
    assert_eq!(
        world
            .store
            .selected_raw_inputs_at(world.store.index_baseline().unwrap())
            .unwrap()[0]
            .captured_pin,
        recaptured
    );
}

#[test]
fn empty_last_selector_release_drains_orphan_capture_witnesses_and_raw_batch() {
    let world = definitions_world();
    world.store.set_retention_clock_for_tests(1_000, 0);
    let captured = world.store.index_baseline().unwrap();
    let (a, b) = definitions_docs();
    let mut first = world.fixture().reference("scip-typescript");
    first.artifact("javascript", vec![a.clone(), b.clone()]);
    let first = world.write(&first);
    let mut replacement = world.fixture().reference("scip-typescript");
    replacement.artifact(
        "javascript",
        vec![a.occurrence(&[0, 0, 1], &[], "pkg extra.", 0), b],
    );
    let replacement = world.write(&replacement);

    write_files(
        &world.root,
        &[("src/B.js", "function target(){ return 2; }\n")],
    );
    world.republish();
    let imported = world.publish(&first).unwrap().0;
    fs::remove_file(world.root.join("src/A.js")).unwrap();
    fs::remove_file(world.root.join("src/B.js")).unwrap();
    world.republish_with_rejoin();
    let empty = world.store.index_baseline().unwrap();
    let selected = world.store.selected_raw_inputs_at(empty).unwrap();
    let retired_batch = selected[0].batch_id;
    assert_eq!(selected[0].captured_pin, captured);
    assert!(world.store.semantic_at(empty).unwrap().coverage.is_empty());
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_batch_witnesses"),
        1
    );
    assert_eq!(
        world.count("SELECT COUNT(*) FROM semantic_batch_witness_documents"),
        2
    );

    let head = world.publish(&replacement).unwrap().0;
    let replacement_selection = world.store.selected_raw_inputs_at(head).unwrap();
    assert_ne!(replacement_selection[0].batch_id, retired_batch);
    let retained_head = world.store.semantic_at(head).unwrap();
    let retained_capture = world.store.retained_native_snapshot_at(captured).unwrap();
    world.store.set_retention_clock_for_tests(2_001, 1_001);
    run_maintenance(&world);
    assert_eq!(revision_state(&world, imported), "released");
    assert_eq!(revision_state(&world, empty), "released");
    assert_eq!(
        world.count("SELECT COUNT(*) FROM native_revision_release_debt"),
        0
    );
    assert_eq!(
        world.count(&format!(
            "SELECT COUNT(*) FROM semantic_revision_raw_selections WHERE batch_id={retired_batch}"
        )),
        0
    );
    for table in [
        "semantic_batch_witnesses",
        "semantic_batch_witness_documents",
        "semantic_raw_captures",
        "semantic_raw_batches",
    ] {
        assert_eq!(
            world.count(&format!(
                "SELECT COUNT(*) FROM {table} WHERE batch_id={retired_batch}"
            )),
            0,
            "orphan rows remain in {table} after the last selector is released"
        );
    }
    assert_eq!(world.store.semantic_at(head).unwrap(), retained_head);
    let selected = world.store.selected_raw_inputs_at(head).unwrap();
    assert_eq!(selected[0].batch_id, replacement_selection[0].batch_id);
    assert_eq!(
        selected[0].captured_pin,
        replacement_selection[0].captured_pin
    );
    let capture = world.store.retained_native_snapshot_at(captured).unwrap();
    assert_eq!(json!(capture.0), json!(retained_capture.0));
    assert_eq!(capture.1, retained_capture.1);
    run_maintenance(&world);
    assert_eq!(
        world.count("SELECT COUNT(*) FROM native_revision_release_debt"),
        0
    );
}

#[test]
fn bounded_full_rejoin_accepts_empty_destination_and_preserves_selected_capture() {
    let world = definitions_world();
    let (a, b) = definitions_docs();
    let mut fixture = world.fixture().reference("scip-typescript");
    fixture.artifact("javascript", vec![a, b]);
    let descriptor = world.write(&fixture);
    let (prior, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let prior_semantic = world.store.semantic_at(prior).unwrap();
    let (prior_native, prior_sources) = world.store.retained_native_snapshot_at(prior).unwrap();
    let selected = world.store.selected_raw_inputs_at(prior).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].captures.len(), 1);
    assert!(!prior_semantic.coverage.is_empty());
    assert!(!prior_semantic.producers.is_empty());

    fs::remove_file(world.root.join("src/A.js")).unwrap();
    fs::remove_file(world.root.join("src/B.js")).unwrap();
    world.republish_with_rejoin();

    let head = world.store.index_baseline().unwrap();
    assert_ne!(head, prior);
    assert_eq!(world.rejoin_failures(), 0);
    let published = assert_delayed_import_matches_full(&world, &descriptor);
    assert!(published.coverage.is_empty());
    assert!(published.provenance.is_empty());
    assert!(published.symbols.is_empty());
    assert!(published.declaration_bindings.is_empty());
    assert!(published.references.is_empty());
    assert!(published.call_bindings.is_empty());
    assert!(published.type_relationships.is_empty());
    assert_eq!(
        canonical(&published.producers),
        canonical(&prior_semantic.producers)
    );
    let rejoined = world.store.selected_raw_inputs_at(head).unwrap();
    assert_eq!(rejoined.len(), 1);
    assert_eq!(rejoined[0].batch_id, selected[0].batch_id);
    assert_eq!(rejoined[0].captured_pin, selected[0].captured_pin);
    assert_eq!(rejoined[0].captures.len(), selected[0].captures.len());
    assert_eq!(rejoined[0].proofs.len(), selected[0].proofs.len());
    assert_eq!(rejoined[0].documents, selected[0].documents);

    let (empty, sources) = world.store.retained_native_snapshot_at(head).unwrap();
    assert!(empty.revision.documents.is_empty());
    assert!(sources.is_empty());
    assert_eq!(json!(empty.producer), json!(prior_native.producer));
    world
        .store
        .with_native_reader(head, |reader| {
            let header = reader.header()?;
            assert_eq!(json!(header.producer), json!(empty.producer));
            assert_eq!(json!(header.source_set), json!(empty.source_set));
            assert_eq!(json!(header.revision), json!(empty.revision));
            Ok(())
        })
        .unwrap();
    assert_eq!(world.store.semantic_at(prior).unwrap(), prior_semantic);
    let (retained, sources) = world.store.retained_native_snapshot_at(prior).unwrap();
    assert_eq!(json!(retained), json!(prior_native));
    assert_eq!(sources, prior_sources);
    assert!(world.stage_dirs().is_empty());
}

/// #934 review: a projected binding becomes a boundary site at N only if it was a site of
/// its own at P. An ordinary call ambiguous between two candidates is no site at P; when a
/// candidate's document is catching up it is still none at N. A call P resolved to one
/// internal target is a site at P, and stays one at N as a labelled boundary.
///
/// With `carried` (#936), an unrelated edit and semantic catch-up first make P the S head
/// whose proofs are carried forward `possiblyStale`; P then reads them, labelled.
async fn catch_up_boundary_world(ambiguous: bool) -> (World, u64, Value) {
    catch_up_boundary_world_from(ambiguous, false).await
}

async fn catch_up_boundary_world_from(ambiguous: bool, carried: bool) -> (World, u64, Value) {
    use trellis::model::SemanticStatus;
    let world = world_with(
        |root| {
            fs::create_dir_all(root.join(".git")).unwrap();
            WorkspaceIdentity::discover(Some(root), root)
                .unwrap()
                .attach_marker()
                .unwrap();
            write_files(
                root,
                &[
                    ("src/A.js", DEFINITIONS_A),
                    ("src/B.js", "function target(){ }\nfunction other(){ }\n"),
                ],
            );
        },
        true,
    );
    let mut a = DocSpec::new("src/A.js")
        .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
        .occurrence(&[0, 16, 22], &[0, 16, 24], "pkg target.", 0);
    if ambiguous {
        a = a.occurrence(&[0, 16, 22], &[0, 16, 24], "pkg other.", 0);
    }
    let descriptor = one_artifact_per_language(
        &world,
        vec![(
            "javascript",
            vec![
                a.symbol("pkg run.", 17, &[]),
                DocSpec::new("src/B.js")
                    .occurrence(&[0, 9, 15], &[], "pkg target.", 1)
                    .occurrence(&[1, 9, 14], &[], "pkg other.", 1)
                    .symbol("pkg target.", 17, &[])
                    .symbol("pkg other.", 17, &[]),
            ],
        )],
    );
    let (mut p, admitted, _) = world.publish(&descriptor).unwrap();
    drop(admitted);
    let producer = world.store.semantic_at(p).unwrap().producers[0].id.clone();
    if carried {
        write_files(&world.root, &[("src/C.js", "function unrelated(){ }\n")]);
        let options = IndexOptions::new(world.root.clone());
        let capture = trellis::capture::Capture::admit(&options, &world.cancel, &|_| {}).unwrap();
        let leader = world.store.publication_for_tests().unwrap();
        world
            .store
            .publish_local_for_tests(&options, &capture, &leader, &world.cancel)
            .unwrap();
        drop(leader);
        p = world
            .store
            .catch_up_semantic_for_tests(&world.cancel)
            .unwrap();
        assert!(!world.store.semantic_catch_up_pending_for_tests().unwrap());
    }
    let sites = |reply: &Value| {
        reply["data"]["counts"]["mappedSites"].as_u64().unwrap()
            + reply["data"]["counts"]["unresolvedSites"].as_u64().unwrap()
    };
    let mut mcp = McpSession::start(&world, 9348 + u64::from(ambiguous) + 2 * u64::from(carried));
    let at_p = mcp.success("trellis_references", json!({"schemaVersion":1,"limit":50}));
    assert_eq!(at_p["evidenceBasis"], json!(p));
    if carried {
        // P's site rests on carried-forward evidence: present, and labelled as such.
        let semantic: Vec<&Value> = at_p["data"]["production"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|edge| edge["sites"].as_array().unwrap())
            .filter(|site| site["mapping"] == "semantic")
            .collect();
        assert_eq!(semantic.len(), u64::from(!ambiguous) as usize, "{at_p}");
        for site in semantic {
            assert_eq!(site["freshness"], "possiblyStale", "{site}");
        }
    }
    let before = sites(&at_p);
    // A whitespace-only edit to B publishes native N only: A is older basis, B catching up.
    fs::write(
        world.root.join("src/B.js"),
        "function target(){  }\nfunction other(){ }\n",
    )
    .unwrap();
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(world.root.clone()),
        world.store.root_id(),
        &world.cancel,
        |_| {},
    )
    .unwrap();
    let leader = world.store.publication_for_tests().unwrap();
    let pin = world
        .store
        .publish_native(&graph, &capture, &native, &leader, p, &world.cancel)
        .unwrap();
    drop(leader);
    let status = |path| {
        world
            .store
            .semantic_projection_at(pin, &producer, "javascript", path)
            .unwrap()
            .unwrap()
            .semantic_status
    };
    assert_eq!(status("src/A.js"), SemanticStatus::OlderBasis);
    assert_eq!(status("src/B.js"), SemanticStatus::CatchingUp);
    let at_n = mcp.success("trellis_references", json!({"schemaVersion":1,"limit":50}));
    assert_eq!(at_n["evidenceBasis"], json!(pin));
    assert_eq!(sites(&at_n), before, "P={at_p} N={at_n}");
    mcp.finish();
    (world, before, at_n)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review934_ambiguous_pending_candidate_adds_no_site() {
    let (_world, before, at_n) = catch_up_boundary_world(true).await;
    assert_eq!(before, 0, "{at_n}");
}

/// #936 (from the #935 review): P is an S head whose proofs are `possiblyStale` after an
/// unrelated edit. Its resolved internal call is a site at P, labelled `possiblyStale`, and a
/// later whitespace edit to its target keeps exactly that site at N as a boundary that still
/// says `possiblyStale`: whether the site exists does not depend on which file changed later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn possibly_stale_site_stays_one_labelled_site_when_its_target_catches_up() {
    let (_world, before, at_n) = catch_up_boundary_world_from(false, true).await;
    assert_eq!(before, 1, "{at_n}");
    let unresolved = at_n["data"]["unresolved"].as_array().unwrap();
    assert_eq!(unresolved.len(), 1, "{at_n}");
    assert_eq!(
        unresolved[0]["reason"], "semantic_endpoint_catching_up",
        "{at_n}"
    );
    assert_eq!(
        unresolved[0]["site"]["freshness"], "possiblyStale",
        "{at_n}"
    );
    assert_eq!(
        unresolved[0]["site"]["historicalFreshness"], "possiblyStale",
        "{at_n}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_up_keeps_a_resolved_internal_site_as_its_boundary() {
    let (_world, before, at_n) = catch_up_boundary_world(false).await;
    assert_eq!(before, 1, "{at_n}");
    let unresolved = at_n["data"]["unresolved"].as_array().unwrap();
    assert_eq!(unresolved.len(), 1, "{at_n}");
    assert_eq!(
        unresolved[0]["reason"], "semantic_endpoint_catching_up",
        "{at_n}"
    );
}

/// #1245: a reference rust-analyzer batch over three documents that all hold proofs, in one
/// artifact or (`artifacts == 2`) with `src/c.rs` in a second one. `src/c.rs` depends on
/// nothing and nothing depends on it, so an edit to it leaves A and B for S to copy.
fn witnessed_admission_world(artifacts: usize) -> (World, (PathBuf, String)) {
    let world = world(|root| {
        write_files(
            root,
            &[
                ("src/a.rs", "fn r(s: S) { s.f(); g(); }\n"),
                (
                    "src/b.rs",
                    "struct S;\nimpl S { fn f(&self) { } }\nfn g() { }\n",
                ),
                ("src/c.rs", "fn other() { }\n"),
            ],
        )
    });
    let symbol = |name: &str| format!("rust-analyzer cargo c 0.1.0 {name}");
    let (r, f, g, o) = (
        symbol("r()."),
        symbol("impl#[S]f()."),
        symbol("g()."),
        symbol("other()."),
    );
    let a = DocSpec::new("src/a.rs")
        .occurrence(&[0, 3, 4], &[], &r, 1)
        .occurrence(&[0, 15, 16], &[], &f, 0)
        .occurrence(&[0, 20, 21], &[], &g, 0)
        .symbol(&r, 17, &[]);
    let b = DocSpec::new("src/b.rs")
        .occurrence(&[1, 12, 13], &[], &f, 1)
        .occurrence(&[2, 3, 4], &[], &g, 1)
        .symbol(&f, 26, &[])
        .symbol(&g, 17, &[]);
    let c = DocSpec::new("src/c.rs")
        .occurrence(&[0, 3, 8], &[], &o, 1)
        .symbol(&o, 17, &[]);
    let mut fixture = world.fixture().reference("rust-analyzer");
    if artifacts == 1 {
        fixture.artifact("rust", vec![a, b, c]);
    } else {
        fixture.artifact("rust", vec![a, b]);
        fixture.artifact("rust", vec![c]);
    }
    let descriptor = world.write(&fixture);
    drop(world.publish(&descriptor).unwrap());
    (world, descriptor)
}

fn retained_proofs(world: &World, path: &str) -> i64 {
    world.count(&format!(
        "SELECT COUNT(*) FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE d.path='{path}'"
    ))
}

/// #1245: witnessed admission reads the retained proofs of only the documents S does not
/// copy, and the head equals FULL (the in-S oracle is on). A witnessed attempt that then falls
/// back (#826's lowered settlement limit) and a multi-artifact batch, which takes FULL, also
/// publish what FULL does.
#[test]
fn witnessed_admission_reads_only_the_proofs_of_documents_it_does_not_copy() {
    for (artifacts, reduced) in [(1, false), (1, true), (2, false)] {
        let (world, descriptor) = witnessed_admission_world(artifacts);
        let counts = world._state.path().join("work-counts.json");
        issue_826_env(&world, &counts, None);
        assert!(retained_proofs(&world, "src/a.rs") > 0 && retained_proofs(&world, "src/b.rs") > 0);
        let (path, text) = if reduced {
            // B's edit renames the `g` A calls, so A is a pending dependent whose settlement
            // exceeds the limit (a content-only edit leaves A copied, #1279).
            (
                "src/b.rs",
                "struct S;\nimpl S { fn f(&self) { } }\nfn g2() { }\n",
            )
        } else {
            ("src/c.rs", "fn other() { let _ = 1; }\n")
        };
        if reduced {
            issue_826_witness_limit(&world);
        }
        let work = local_edit(&world, path, text, &counts);
        match (artifacts, reduced) {
            (1, false) => {
                assert_delayed_import_witnessed(&work);
                let copied: Vec<_> = work["copiedDocuments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|doc| doc["path"].as_str().unwrap().to_owned())
                    .collect();
                assert_eq!(copied, ["src/a.rs", "src/b.rs"], "{work}");
                assert_eq!(
                    work["witnessProofReads"],
                    retained_proofs(&world, "src/c.rs"),
                    "{work}"
                );
            }
            (1, true) => {
                assert_eq!(work["witnessedRejoins"], 0, "{work}");
                assert_eq!(
                    work["fallbackReasons"],
                    json!(["witness_limit_exceeded"]),
                    "{work}"
                );
                // C is copied; the witnessed admission read A's and B's proofs before the
                // settlement fell back.
                assert_eq!(
                    work["witnessProofReads"],
                    retained_proofs(&world, "src/a.rs") + retained_proofs(&world, "src/b.rs"),
                    "{work}"
                );
            }
            _ => {
                assert_eq!(
                    work["fallbackReasons"],
                    json!(["multi_artifact_batch"]),
                    "{work}"
                );
                assert_eq!(work["witnessProofReads"], 0, "{work}");
            }
        }
        assert_head_matches_full(&world, &descriptor);
    }
}

/// #1245: a corrupt retained proof takes the typed path it took before witnessed admission
/// stopped reading copied documents' proofs. In the edited document S does not copy, the
/// witnessed settlement reads it: that document's coverage fails and the others publish. In a
/// document S copies, it is trusted as published (#261): S publishes the copy, and the next
/// read of the head finds the corruption, fails typed and schedules a re-index.
#[test]
fn corrupt_retained_proof_takes_the_typed_path() {
    for corrupt in ["src/c.rs", "src/b.rs"] {
        let (world, _descriptor) = witnessed_admission_world(1);
        let counts = world._state.path().join("work-counts.json");
        issue_826_env(&world, &counts, None);
        // The oracle would (rightly) refuse the corrupt row's outcome.
        world.full_oracle(false);
        world
            .store
            .with_index_sql_for_tests(|db| {
                db.execute(
                    "UPDATE semantic_raw_proofs SET fact_digest=zeroblob(32) WHERE rowid=(SELECT MAX(p.rowid) FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE d.path=?1)",
                    [corrupt],
                )?;
                Ok(())
            })
            .unwrap();
        let work = local_edit(&world, "src/c.rs", "fn other() { let _ = 1; }\n", &counts);
        let copied: Vec<_> = work["copiedDocuments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(copied, ["src/a.rs", "src/b.rs"], "{work}");
        let head = world.store.index_baseline().unwrap();
        if corrupt == "src/c.rs" {
            assert!(!world.store.recovery_pending_for_tests());
            let states: Vec<_> = world
                .store
                .semantic_at(head)
                .unwrap()
                .coverage
                .iter()
                .map(|row| (row.document_path.clone(), row.state))
                .collect();
            use trellis::semantic_evidence::CoverageState::{Complete, Failed};
            assert_eq!(
                states,
                [
                    ("src/a.rs".to_owned(), Complete),
                    ("src/b.rs".to_owned(), Complete),
                    ("src/c.rs".to_owned(), Failed)
                ]
            );
        } else {
            let error = world.store.semantic_at(head).unwrap_err();
            assert!(
                format!("{error:#}").contains("incompatible_index"),
                "{error:#}"
            );
            assert!(world.store.recovery_pending_for_tests());
        }
    }
}

/// The rules file of the #1266 real-producer cases: every file of `root` is one layer
/// whose files may not call each other.
const QUIET_RULES: &str = "version = 1\n[layers.l]\norder = 1\npaths = [\"src/**\"]\n[[access_rules]]\nid = \"quiet\"\nselect = [{ layer = \"l\" }]\nwithin = \"forbid_calls\"\n";

/// The call sites of the production edge from `source` to `destination` at `pin`.
fn edge_calls(world: &World, pin: IndexPin, source: &str, destination: &str) -> u64 {
    let response = world.store.evidence_response().unwrap();
    let references = response
        .architecture_response("references", &json!({"expectedBasis":pin}), &mut || Ok(()))
        .unwrap();
    let references = response.finish(references).unwrap();
    references["production"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edge| edge["source"]["path"] == source && edge["target"]["path"] == destination)
        .map_or(0, |edge| edge["kindCounts"]["call"].as_u64().unwrap())
}

/// `rules check` at `pin`: the `quiet` instances as (source, destination, status), and the
/// number of calls the access limitation says were not judged.
fn quiet_check(world: &World, pin: IndexPin) -> (Vec<(String, String, String)>, String) {
    let response = world.store.evidence_response().unwrap();
    let check = response
        .architecture_response("check", &json!({"expectedBasis":pin}), &mut || Ok(()))
        .unwrap();
    let check = response.finish(check).unwrap();
    let mut rows: Vec<_> = check["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "quiet")
        .map(|row| {
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                row["destination"]["path"].as_str().unwrap().to_owned(),
                row["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.sort();
    let limitation = check["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .find(|line| line.starts_with("Access rules:"))
        .unwrap()
        .to_owned();
    (rows, limitation)
}

// Real rust-analyzer 1.99.1 output for `tests/fixtures/scip-rust-analyzer-inheritance/workspace`,
// metadata dropped as for `RUST_ANALYZER` (#1266): `impl T for X` in its own file, and an
// inherent `impl X` method calling T's provided method and a free function.
const RUST_ANALYZER_INHERITANCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/scip-rust-analyzer-inheritance"
);

/// #1266 with real rust-analyzer bindings: the call to the provided method of a trait that
/// `impl T for X` gives the caller's type is exempt, and the call to a free function in
/// another file of the layer deviates.
#[test]
fn real_rust_analyzer_inherited_trait_method_is_exempt_within_a_layer() {
    let world = world(|root| {
        copy_tree(
            &Path::new(RUST_ANALYZER_INHERITANCE).join("workspace"),
            root,
        );
        fs::create_dir_all(root.join(".trellis")).unwrap();
        fs::write(root.join(".trellis/rules.toml"), QUIET_RULES).unwrap();
    });
    let mut fixture = world.fixture().reference("rust-analyzer");
    let docs = fixture.paths("rust");
    let ordinal = fixture.artifact("rust", docs);
    fixture.override_artifact_raw(
        ordinal,
        rust_analyzer_artifact_of(&world, RUST_ANALYZER_INHERITANCE),
    );
    let (pin, admitted, _) = world.publish(&world.write(&fixture)).unwrap();
    drop(admitted);
    // The bound call to the provided method is an edge's call, and it is exempt.
    assert_eq!(edge_calls(&world, pin, "src/l/y.rs", "src/l/t.rs"), 1);
    let (rows, limitation) = quiet_check(&world, pin);
    assert_eq!(
        rows,
        [(
            "src/l/y.rs".to_owned(),
            "src/l/f.rs".to_owned(),
            "deviates".to_owned()
        )],
        "{limitation}"
    );
    assert!(
        limitation.starts_with("Access rules: 0 unresolved references and 0 calls"),
        "{limitation}"
    );
}

/// #1266 with real scip-typescript 0.4.0 bindings: `this.m()` inherited from the base class
/// is exempt, and the call to a free function in another file of the layer deviates.
#[test]
fn real_scip_typescript_inherited_method_is_exempt_within_a_layer() {
    let files = ["src/base.ts", "src/util.ts", "src/a.ts"];
    let (world, _) = real_fixture_world("issue1266-typescript-inheritance", &files);
    fs::create_dir_all(world.root.join(".trellis")).unwrap();
    fs::write(world.root.join(".trellis/rules.toml"), QUIET_RULES).unwrap();
    let (pin, _) = publish_real_fixture_as(
        &world,
        "issue1266-typescript-inheritance",
        &files,
        "typescript",
    );
    // The bound `this.m()` is an edge's call, and it is exempt.
    assert_eq!(edge_calls(&world, pin, "src/a.ts", "src/base.ts"), 1);
    let (rows, limitation) = quiet_check(&world, pin);
    assert_eq!(
        rows,
        [(
            "src/a.ts".to_owned(),
            "src/util.ts".to_owned(),
            "deviates".to_owned()
        )],
        "{limitation}"
    );
    assert!(
        limitation.starts_with("Access rules: 0 unresolved references and 0 calls"),
        "{limitation}"
    );
}
