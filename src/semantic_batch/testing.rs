//! Test-support entry points: admission over in-memory bytes, and the whole-snapshot-read seam.
use super::{
    AdmittedBatch, BatchCounters, BatchLimits, JoinedBatch, LookupBudget,
    admit::{BatchInputs, NativeSource, Passes, StageInput, StageOwner, stage_batch},
    descriptor::{
        ArtifactEntry, Descriptor, PageEntry, SourceManifestHasher, basis_artifact_ordinal,
    },
};
pub(crate) use crate::store::read_counters::reset_whole_snapshot_reads;
pub use crate::store::read_counters::{
    native_document_loads, note_whole_snapshot_read, reset_native_document_loads,
    whole_snapshot_reads,
};
use crate::{
    capture::Capture,
    index_coordinator::CopiedInput,
    model::CancelFlag,
    native_evidence::{self as native, captured_revision_header},
    scip_admission::{admission, file_uri, order, path, pinned_producer_by_id},
    scip_raw::{
        self, CapturedClaim, CapturedScipFactV1, CapturedScipInventory, Exclusion, ScipCaptureError,
    },
    semantic_evidence as semantic,
    semantic_import::{DestinationMutations, join_staged},
    store::{Store, staging::Stage},
};
use anyhow::{Context, Result, anyhow};
use rusqlite::Connection;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

type DocumentCommonHook =
    Box<dyn FnMut(u8, &native::DocumentKey, &crate::semantic_import::JoinedFacts, &Connection)>;

thread_local! {
    static DOCUMENT_COMMON: std::cell::RefCell<Option<DocumentCommonHook>> = const { std::cell::RefCell::new(None) };
}

/// Observes document-local Common results before legacy settlement can revise their targets.
pub fn observe_document_common(
    hook: impl FnMut(u8, &native::DocumentKey, &crate::semantic_import::JoinedFacts, &Connection)
    + 'static,
) {
    DOCUMENT_COMMON.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

pub fn clear_document_common_observer() {
    DOCUMENT_COMMON.with(|slot| *slot.borrow_mut() = None);
}

pub(crate) fn run_document_common_observer(
    side: u8,
    document: &native::DocumentKey,
    facts: &crate::semantic_import::JoinedFacts,
    conn: &Connection,
) {
    DOCUMENT_COMMON.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(side, document, facts, conn);
        }
    });
}

thread_local! {
    static FAILED_ELIGIBILITY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static SEPARATE_SETTLEMENT: Cell<bool> = const { Cell::new(false) };
}

/// Makes the next staged joins on this thread decide the document at `path` failed, as a
/// mismatched claim would, whatever its claims say. `None` clears it.
pub fn fail_eligibility_of(path: Option<&str>) {
    FAILED_ELIGIBILITY.with(|slot| *slot.borrow_mut() = path.map(str::to_owned));
}

pub(crate) fn eligibility_forced_failed(document: &native::DocumentKey) -> bool {
    FAILED_ELIGIBILITY.with(|slot| slot.borrow().as_deref() == Some(document.path.as_str()))
}

/// Makes the next staged joins on this thread run eligibility and settlement as separate
/// passes on a shared pin too, instead of the fused walk.
pub fn separate_settlement(separate: bool) {
    SEPARATE_SETTLEMENT.with(|slot| slot.set(separate));
}

pub(crate) fn settlement_separated() -> bool {
    SEPARATE_SETTLEMENT.with(Cell::get)
}

thread_local! {
    static STAGE_INDEXES_FIRST: Cell<bool> = const { Cell::new(false) };
    static LATE_STAGE_INDEXES: Cell<u64> = const { Cell::new(0) };
}

/// Makes the next batches staged on this thread keep every index up to date row by row, as a
/// delta's stage does, instead of building them after the rows (#2093).
pub fn index_stage_first(first: bool) {
    STAGE_INDEXES_FIRST.with(|slot| slot.set(first));
}

pub(crate) fn stage_indexes_first() -> bool {
    STAGE_INDEXES_FIRST.with(Cell::get)
}

pub(crate) fn note_late_stage_indexes() {
    LATE_STAGE_INDEXES.with(|slot| slot.set(slot.get() + 1));
}

/// How many batches staged on this thread had their claim indexes built after the rows.
pub fn late_stage_indexes() -> u64 {
    LATE_STAGE_INDEXES.with(Cell::get)
}

type ClosureHook = Box<dyn FnOnce(&Connection)>;

type RowHook = Box<dyn FnMut(&str, &mut serde_json::Value)>;

thread_local! {
    static BEFORE_ROW: std::cell::RefCell<Option<RowHook>> = const { std::cell::RefCell::new(None) };
    static BEFORE_CLOSURE: std::cell::RefCell<Option<ClosureHook>> = const { std::cell::RefCell::new(None) };
    static BEFORE_COVERAGE: std::cell::RefCell<Option<ClosureHook>> = const { std::cell::RefCell::new(None) };
}

/// Runs `hook` once on this thread, with the stage connection, after the next in-memory
/// admission has staged its sources and before it stages coverage.
pub fn before_coverage_pass(hook: impl FnOnce(&Connection) + 'static) {
    BEFORE_COVERAGE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// Runs `hook` once on this thread, with the stage connection, after the next staged join has
/// emitted its rows and before its closure checks.
pub fn before_join_closure(hook: impl FnOnce(&Connection) + 'static) {
    BEFORE_CLOSURE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// Runs `hook` on every row of the next staged join just before its row-local validation,
/// with the row kind (`symbol`, `declarationBinding`, `reference`, `callBinding`,
/// `typeRelationship`) and the row as JSON. The hook stays until `clear_row_hook`.
pub fn before_row_validation(hook: impl FnMut(&str, &mut serde_json::Value) + 'static) {
    BEFORE_ROW.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

pub fn clear_row_hook() {
    BEFORE_ROW.with(|slot| *slot.borrow_mut() = None);
}

pub(crate) fn edit_row<T: serde::Serialize + serde::de::DeserializeOwned>(
    kind: &str,
    row: &mut T,
) -> Result<()> {
    BEFORE_ROW.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(hook) = slot.as_mut() else {
            return Ok(());
        };
        let mut value = serde_json::to_value(&*row)?;
        hook(kind, &mut value);
        *row = serde_json::from_value(value)?;
        Ok(())
    })
}

thread_local! {
    static CLOSURE_FAILURES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Records a closure failure's log line on this thread (#1603).
pub(crate) fn note_closure_failure(line: String) {
    CLOSURE_FAILURES.with(|lines| lines.borrow_mut().push(line));
}

/// The `index-phase closure_failure` lines this thread wrote since the last call (#1603).
pub fn take_closure_failure_lines() -> Vec<String> {
    CLOSURE_FAILURES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}

thread_local! {
    static SETTLEMENTS: std::cell::RefCell<SettledDocuments> = std::cell::RefCell::new(SettledDocuments::default());
}

/// The documents staged joins on this thread settled, and those a delta copied instead
/// (#1656), as `(language, path)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettledDocuments {
    pub settled: std::collections::BTreeSet<(String, String)>,
    pub copied: std::collections::BTreeSet<(String, String)>,
}

pub(crate) fn note_settlement(document: &native::DocumentKey, copied: bool) {
    SETTLEMENTS.with(|cell| {
        let mut documents = cell.borrow_mut();
        let key = (document.language.clone(), document.path.clone());
        if copied {
            documents.copied.insert(key);
        } else {
            documents.settled.insert(key);
        }
    });
}

thread_local! {
    static BEFORE_DELTA_COPY: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `hook` once on this thread, before a delta join's copy walk decides its first
/// candidate (#1656).
pub fn before_delta_copy(hook: impl FnOnce() + 'static) {
    BEFORE_DELTA_COPY.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

pub(crate) fn run_before_delta_copy() {
    if let Some(hook) = BEFORE_DELTA_COPY.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

/// The rows of a unit, and what runs before it.
pub type SplitUnit = (usize, Box<dyn FnMut()>);

thread_local! {
    static SPLIT_UNIT: std::cell::RefCell<Option<SplitUnit>> = const { std::cell::RefCell::new(None) };
}

/// Sets how many rows this thread's units of the split-name pass read, and a hook that runs before
/// each unit (#1995); `None` restores production.
pub fn set_split_unit(unit: Option<SplitUnit>) {
    SPLIT_UNIT.with(|slot| *slot.borrow_mut() = unit);
}

pub(crate) fn begin_split_unit() -> Option<usize> {
    SPLIT_UNIT.with(|slot| {
        slot.borrow_mut().as_mut().map(|(rows, hook)| {
            hook();
            *rows
        })
    })
}

thread_local! {
    static DELTA_SCAN_ALLOWANCE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Sets this thread's allowance for a delta's optional copy analysis (#1656); `None` restores
/// the production allowance.
pub fn set_delta_scan_allowance(bytes: Option<u64>) {
    DELTA_SCAN_ALLOWANCE.with(|cell| cell.set(bytes));
}

pub(crate) fn delta_scan_allowance() -> Option<u64> {
    DELTA_SCAN_ALLOWANCE.with(std::cell::Cell::get)
}

thread_local! {
    static SCAN_GIVE_UPS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    static SCRATCH_FULL: std::cell::RefCell<Vec<(i64, i64, i64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A scratch write hit the scratch's cap: its `(page_count, max_page_count, page_size)` right
/// after the refused insert (#1656).
pub(crate) fn note_scratch_full(pages: i64, cap: i64, size: i64) {
    SCRATCH_FULL.with(|cell| cell.borrow_mut().push((pages, cap, size)));
}

/// The scratch's `(page_count, max_page_count, page_size)` after each refused write since the
/// last call (#1656).
pub fn take_scratch_full() -> Vec<(i64, i64, i64)> {
    SCRATCH_FULL.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

/// The copy analysis gave up while staging candidates, after `staged` of them (#1656).
pub(crate) fn note_scan_give_up(staged: usize) {
    SCAN_GIVE_UPS.with(|cell| cell.borrow_mut().push(staged));
}

/// How many candidates each copy analysis that gave up while staging them had staged, since
/// the last call (#1656).
pub fn take_scan_give_ups() -> Vec<usize> {
    SCAN_GIVE_UPS.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

/// What staged joins on this thread settled and copied since the last call (#1656).
pub fn take_settled_documents() -> SettledDocuments {
    SETTLEMENTS.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

/// The terminal error a semantic import request that failed with `error` records (#445).
pub fn semantic_import_stored_failure(error: &anyhow::Error) -> String {
    crate::store::requests::stored_failure(
        crate::store::requests::RequestKind::SemanticImport,
        error,
    )
}

pub(crate) fn run_before_closure_hook(conn: &Connection) {
    if let Some(hook) = BEFORE_CLOSURE.with(|slot| slot.borrow_mut().take()) {
        hook(conn);
    }
}

struct MemoryInputs<'a> {
    pages: &'a [&'a [u8]],
    next_page: usize,
    artifacts: &'a [&'a [u8]],
}

impl BatchInputs for MemoryInputs<'_> {
    fn page(&mut self, entry: &PageEntry) -> Result<Vec<u8>> {
        let bytes = self
            .pages
            .get(self.next_page)
            .ok_or_else(|| anyhow!("missing in-memory page"))?;
        self.next_page += 1;
        if bytes.len() as u64 != entry.byte_length {
            return Err(admission("page length").into());
        }
        Ok(bytes.to_vec())
    }

    fn copy_artifact(
        &mut self,
        entry: &ArtifactEntry,
        dest: &Path,
        limits: &BatchLimits,
        progress: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<CopiedInput> {
        let bytes = self
            .artifacts
            .get(entry.ordinal as usize)
            .ok_or_else(|| anyhow!("missing in-memory artifact"))?;
        crate::index_coordinator::copy_stream_to_stage(
            *bytes,
            dest,
            limits.artifact_bytes,
            1 << 20,
            progress,
        )
    }
}

struct MemoryNative<'a> {
    documents: std::vec::IntoIter<native::Document>,
    sources: &'a BTreeMap<native::DocumentKey, Vec<u8>>,
}

impl NativeSource for MemoryNative<'_> {
    fn next_inventory(&mut self) -> Result<Option<native::Document>> {
        Ok(self.documents.next())
    }

    fn source_bytes(&mut self, document: &native::Document) -> Result<Vec<u8>> {
        self.sources
            .get(&document.key)
            .cloned()
            .ok_or_else(|| anyhow!("missing captured source"))
    }
}

static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

#[allow(clippy::too_many_arguments)]
fn admit(
    root: &Path,
    source_set: &native::SourceSet,
    revision: &native::Revision,
    sources: &BTreeMap<native::DocumentKey, Vec<u8>>,
    native_config: &[serde_json::Value],
    descriptor_bytes: &[u8],
    pages: &[&[u8]],
    artifacts: &[&[u8]],
    limits: &BatchLimits,
    cancel: &CancelFlag,
) -> std::result::Result<Vec<CapturedScipInventory>, ScipCaptureError> {
    let module_roots = scip_raw::ModuleRoots::from_native_config(native_config);
    let outcome = (|| -> Result<Vec<CapturedScipInventory>> {
        let limits = limits.clone();
        let sha = scip_raw::sha(descriptor_bytes);
        let descriptor = Descriptor::parse_admitted(descriptor_bytes, &sha, &limits)?;
        let producer = descriptor.check_producer()?;
        descriptor.bind_header(&[file_uri(root)?], source_set, revision)?;
        descriptor.check_pages(&limits)?;
        descriptor.check_artifacts(&limits)?;
        descriptor.check_extensions(&limits)?;
        for relative in descriptor
            .pages
            .iter()
            .map(|page| &page.relative_path)
            .chain(descriptor.artifacts.iter().map(|a| &a.relative_path))
        {
            if !path(relative) {
                return Err(admission("invalid role path").into());
            }
        }
        let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
        let mut stage = Stage::create(
            &std::env::temp_dir(),
            &format!("mem{}", std::process::id()),
            &id.to_string(),
        )?;
        let passes = Passes {
            descriptor: &descriptor,
            producer: &producer,
            limits: &limits,
            cancel,
            budget: stage.budget(&limits),
            module_roots: &module_roots,
            native_config,
            expansions: std::cell::Cell::new(crate::expansions::Budget::of(&limits)),
        };
        let mut inputs = MemoryInputs {
            pages,
            next_page: 0,
            artifacts,
        };
        let mut native = MemoryNative {
            documents: revision.documents.clone().into_iter(),
            sources,
        };
        let mut counters = BatchCounters::default();
        let dir = stage.dir().to_owned();
        let conn = stage.conn()?;
        passes.begin(conn, descriptor_bytes, &sha)?;
        let cargo_targets = passes.source_pass(conn, &mut inputs, &mut native, &mut counters)?;
        if let Some(hook) = BEFORE_COVERAGE.with(|slot| slot.borrow_mut().take()) {
            hook(conn);
        }
        passes.coverage_pass(conn, &mut inputs, &mut counters)?;
        passes.artifact_pass(
            &dir,
            conn,
            &mut inputs,
            &mut native,
            &cargo_targets,
            &mut counters,
        )?;
        read_inventories(conn, &descriptor)
    })();
    outcome.map_err(|error| match error.downcast::<ScipCaptureError>() {
        Ok(typed) => typed,
        Err(other) => ScipCaptureError::InvalidArtifact(format!("{other:#}")),
    })
}

fn read_inventories(
    conn: &Connection,
    descriptor: &Descriptor,
) -> Result<Vec<CapturedScipInventory>> {
    let mut inventories = vec![];
    let mut statement = conn.prepare(
        "SELECT s.language, s.path, c.exclusion FROM coverage c JOIN sources s ON s.ord=c.source_ord \
         WHERE c.exclusion IS NOT NULL ORDER BY s.ord",
    )?;
    let exclusions = statement
        .query_map([], |row| {
            let exclusion = Exclusion {
                language: row.get(0)?,
                relative_path: row.get(1)?,
                reason: row.get(2)?,
            };
            Ok((
                basis_artifact_ordinal(&descriptor.artifacts, &exclusion.language, None),
                exclusion,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    let lost_definitions: BTreeSet<String> = conn
        .prepare("SELECT symbol FROM lost_definitions")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for artifact in &descriptor.artifacts {
        let mut statement = conn.prepare(
            "SELECT c.canonical_bytes, c.fact_digest, c.proof_id, s.language FROM claims c \
             JOIN sources s ON s.ord=c.source_ord WHERE c.artifact=?1 \
             AND c.record_kind NOT IN ('useExtension','generatedUse') ORDER BY c.source_ord, c.canonical_bytes",
        )?;
        let claims = statement
            .query_map([artifact.ordinal], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut captured = vec![];
        for (canonical_bytes, fact_digest, proof, language) in claims {
            let value: serde_json::Value = serde_json::from_slice(&canonical_bytes)?;
            let text = |name: &str| value[name].as_str().map(str::to_owned);
            captured.push(CapturedClaim {
                envelope: CapturedScipFactV1 {
                    format_version: 1,
                    record_kind: text("recordKind").ok_or_else(|| anyhow!("staged claim"))?,
                    relative_path: text("relativePath").ok_or_else(|| anyhow!("staged claim"))?,
                    position_encoding: u8::try_from(
                        value["positionEncoding"].as_u64().unwrap_or(0),
                    )?,
                    raw: value["raw"].clone(),
                    cargo_target: CapturedScipFactV1::cargo_target_from(&value)?,
                },
                canonical_bytes,
                fact_digest,
                captured_proof_id: proof,
                language,
                artifact_hash: artifact.sha256.clone(),
            });
        }
        let exclusions = exclusions
            .iter()
            .filter(|(assigned, _)| *assigned == artifact.ordinal)
            .map(|(_, exclusion)| exclusion.clone())
            .collect();
        let capped_documents = conn
            .prepare(
                "SELECT s.language, s.path, d.capped FROM documents d JOIN sources s ON s.ord=d.source_ord \
                 WHERE d.artifact=?1 AND d.capped<>0",
            )?
            .query_map([artifact.ordinal], |row| {
                let code = row.get(2)?;
                let cap = crate::scip_raw::DocumentCap::from_code(code)
                    .ok_or(rusqlite::Error::IntegralValueOutOfRange(2, code))?;
                Ok(((row.get(0)?, row.get(1)?), cap))
            })?
            .collect::<rusqlite::Result<_>>()?;
        inventories.push(CapturedScipInventory {
            artifact_hashes: vec![artifact.sha256.clone()],
            decoder_version: descriptor.decoder_version.clone(),
            source_manifest_hash: descriptor.source_manifest_hash.clone(),
            completion: descriptor.completion,
            exclusions,
            capped_documents,
            // Not kept by artifact; a name one artifact lost is uncertain in all of them.
            lost_definitions: lost_definitions.clone(),
            claims: captured,
        });
    }
    Ok(inventories)
}

/// Runs the full admission over in-memory bytes: one inventory per artifact, in ordinal order.
/// `pages` follow the descriptor's page order; `artifacts` follow artifact ordinals. Page and
/// artifact paths are checked syntactically because no file exists to open. `native_config`
/// is the captured revision's retained native config, the source of package roots.
#[allow(clippy::too_many_arguments)]
pub fn admit_in_memory(
    root: &Path,
    native: &native::Artifact,
    sources: &BTreeMap<native::DocumentKey, Vec<u8>>,
    native_config: &[serde_json::Value],
    descriptor: &[u8],
    pages: &[&[u8]],
    artifacts: &[&[u8]],
    cancel: &CancelFlag,
) -> std::result::Result<Vec<CapturedScipInventory>, ScipCaptureError> {
    admit_in_memory_with_limits(
        root,
        native,
        sources,
        native_config,
        descriptor,
        pages,
        artifacts,
        &BatchLimits::PRODUCTION,
        cancel,
    )
}

/// `admit_in_memory` under explicit limits, as the staged path runs under the limits it is given.
#[allow(clippy::too_many_arguments)]
pub fn admit_in_memory_with_limits(
    root: &Path,
    native: &native::Artifact,
    sources: &BTreeMap<native::DocumentKey, Vec<u8>>,
    native_config: &[serde_json::Value],
    descriptor: &[u8],
    pages: &[&[u8]],
    artifacts: &[&[u8]],
    limits: &BatchLimits,
    cancel: &CancelFlag,
) -> std::result::Result<Vec<CapturedScipInventory>, ScipCaptureError> {
    admit(
        root,
        &native.source_set,
        &native.revision,
        sources,
        native_config,
        descriptor,
        pages,
        artifacts,
        limits,
        cancel,
    )
}

/// The retained native config a revision captured from `capture` would hold.
pub fn captured_native_config(capture: &Capture) -> Result<Vec<serde_json::Value>> {
    Ok(crate::native_evidence::captured_components(capture, "")?.1)
}

/// `admit_in_memory` over a fresh `Capture` of the workspace.
pub fn admit_in_memory_from_capture(
    capture: &Capture,
    descriptor: &[u8],
    pages: &[&[u8]],
    artifacts: &[&[u8]],
    cancel: &CancelFlag,
) -> std::result::Result<Vec<CapturedScipInventory>, ScipCaptureError> {
    let root = capture.physical_root();
    let identity = crate::store::topology::WorkspaceIdentity::discover(Some(root), root)
        .map_err(|_| admission("workspace identity"))?;
    let (source_set, revision) = captured_revision_header(capture, root, &identity.record_id)
        .map_err(|_| admission("native captured header"))?;
    let sources = capture
        .files
        .iter()
        .map(|file| {
            (
                native::DocumentKey {
                    source_set_id: revision.source_set_id.clone(),
                    language: file.language.clone(),
                    path: file.path.clone(),
                },
                file.text.as_bytes().to_vec(),
            )
        })
        .collect();
    let native_config =
        captured_native_config(capture).map_err(|_| admission("native captured config"))?;
    admit(
        root,
        &source_set,
        &revision,
        &sources,
        &native_config,
        descriptor,
        pages,
        artifacts,
        &BatchLimits::PRODUCTION,
        cancel,
    )
}

/// Builds the descriptor and page bytes of a batch with one artifact that covers every source
/// of `language` in `capture`. Sources of the producer's other languages are excluded as
/// `notRequested`. The artifact is named `artifact.scip` and the pages `source-00000.json` and
/// `coverage-00000.json`; pass the returned pages and the artifact to `admit_in_memory_from_capture`.
pub fn single_artifact_batch(
    capture: &Capture,
    producer: &str,
    language: &str,
    artifact: &[u8],
) -> Result<(Vec<u8>, Vec<Vec<u8>>)> {
    single_artifact_batch_languages(capture, producer, &[language], artifact)
}

/// [`single_artifact_batch`] for one artifact that covers every source whose language is in
/// `languages` (in contract order, #22); the producer's other languages are `notRequested`.
pub fn single_artifact_batch_languages(
    capture: &Capture,
    producer: &str,
    languages: &[&str],
    artifact: &[u8],
) -> Result<(Vec<u8>, Vec<Vec<u8>>)> {
    let root = capture.physical_root();
    let identity = crate::store::topology::WorkspaceIdentity::discover(Some(root), root)?;
    let (source_set, revision) = captured_revision_header(capture, root, &identity.record_id)?;
    let pinned = pinned_producer_by_id(producer).ok_or_else(|| anyhow!("unpinned producer"))?;
    let mut languages = languages.to_vec();
    languages.sort_by_key(|language| order(language));
    let mut files: Vec<_> = capture.files.iter().collect();
    files.sort_by(|a, b| {
        (order(&a.language), a.path.as_bytes()).cmp(&(order(&b.language), b.path.as_bytes()))
    });
    let mut hasher = SourceManifestHasher::new(&source_set.id);
    let mut source_rows = vec![];
    let mut coverage_rows = vec![];
    let mut excluded = 0u64;
    for file in &files {
        hasher.push(&file.language, &file.path, &file.hash);
        source_rows.push(serde_json::json!({
            "byteLength": file.text.len(), "contentHash": file.hash,
            "language": file.language, "relativePath": file.path,
        }));
        if !pinned.languages.contains(&file.language) {
            continue;
        }
        coverage_rows.push(if languages.contains(&file.language.as_str()) {
            serde_json::json!({"artifact": 0, "exclusion": null, "inherited": false,
                "language": file.language, "relativePath": file.path})
        } else {
            excluded += 1;
            serde_json::json!({"artifact": null, "exclusion": "notRequested", "inherited": false,
                "language": file.language, "relativePath": file.path})
        });
    }
    let mut pages = vec![];
    let mut entries = vec![];
    for (kind, rows) in [("source", &source_rows), ("coverage", &coverage_rows)] {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "formatVersion": 1, "kind": kind, "ordinal": 0, "rows": rows,
        }))?;
        entries.push(serde_json::json!({
            "kind": kind, "ordinal": 0, "relativePath": format!("{kind}-00000.json"),
            "byteLength": bytes.len(), "sha256": scip_raw::sha(&bytes), "rowCount": rows.len(),
        }));
        pages.push(bytes);
    }
    let page_bytes: usize = pages.iter().map(Vec::len).sum();
    let descriptor = serde_json::json!({
        "formatVersion": 1,
        "trustOrigin": pinned.trust_origin,
        "profileId": pinned.profile_id,
        "decoderVersion": scip_raw::DECODER_VERSION,
        "producer": {
            "name": pinned.name, "version": pinned.version,
            "identityKind": pinned.identity_kind.as_str(),
            "executableHash": pinned.executable_hash,
            "positionEncoding": pinned.position_encoding, "languages": pinned.languages,
        },
        "sourceSet": {
            "id": source_set.id, "rootId": source_set.root_id,
            "languages": source_set.languages, "dependencies": source_set.dependencies,
        },
        "sourceRevision": revision.id,
        "sourceManifestHash": hasher.finish(),
        "components": {
            "toolchainHash": revision.toolchain_hash, "configHash": revision.config_hash,
            "dependencyHash": revision.dependency_hash,
        },
        "metadata": {"protocolVersion": 0, "projectRoot": file_uri(root)?, "textDocumentEncoding": 1},
        "completion": if excluded == 0 { "complete" } else { "partial" },
        "totals": {
            "sourceDocuments": source_rows.len(),
            "coveredDocuments": coverage_rows.len() as u64 - excluded,
            "excludedDocuments": excluded,
            "inheritedDocuments": 0,
            "pageBytes": page_bytes, "artifactBytes": artifact.len(),
        },
        "pages": entries,
        "artifacts": [{
            "ordinal": 0, "relativePath": "artifact.scip", "byteLength": artifact.len(),
            "sha256": scip_raw::sha(artifact), "languages": languages,
        }],
        "generation": null,
        "delta": null,
    });
    Ok((serde_json::to_vec(&descriptor)?, pages))
}

static NEXT_JOIN: AtomicU64 = AtomicU64::new(0);

/// Stages the batch named by `descriptor_path` and joins it against the store's current head,
/// in the calling thread. The stage is removed when the result is dropped.
pub fn stage_and_join(
    store: &Store,
    root: &Path,
    descriptor_path: &Path,
    descriptor_sha256: &str,
    limits: &BatchLimits,
    cancel: &CancelFlag,
) -> Result<(JoinedBatch, BatchCounters)> {
    let (_, joined, counters) = stage_and_join_admitted(
        store,
        root,
        descriptor_path,
        descriptor_sha256,
        limits,
        DestinationMutations::default(),
        cancel,
    )?;
    Ok((joined, counters))
}

/// `stage_and_join` that keeps the stage alive and applies destination edits.
pub fn stage_and_join_admitted(
    store: &Store,
    root: &Path,
    descriptor_path: &Path,
    descriptor_sha256: &str,
    limits: &BatchLimits,
    mutations: DestinationMutations,
    cancel: &CancelFlag,
) -> Result<(AdmittedBatch, JoinedBatch, BatchCounters)> {
    let mut counters = BatchCounters::default();
    let request = format!("join-{}", NEXT_JOIN.fetch_add(1, Ordering::Relaxed));
    let mut admitted = stage_batch(
        store,
        &StageInput::external(root)?,
        StageOwner {
            request_id: &request,
            incarnation: "claim-1",
        },
        descriptor_path,
        descriptor_sha256,
        limits,
        &mut counters,
        cancel,
    )?;
    let mut budget = LookupBudget::new(limits);
    let joined = join_staged(
        &mut admitted,
        store,
        store.index_baseline()?,
        limits,
        &mut budget,
        &mut counters,
        mutations,
        cancel,
    )?;
    Ok((admitted, joined, counters))
}

/// Runs the production continuation with fresh readers and a reopened stage on each unit.
pub fn continue_staged_join(
    admitted: &mut AdmittedBatch,
    store: &Store,
    limits: &BatchLimits,
    cancel: &CancelFlag,
) -> Result<JoinedBatch> {
    use crate::semantic_import::JoinContinuation;

    let captured_pin = admitted.captured_pin();
    let destination_pin = store.index_baseline()?;
    let mut cursor = JoinContinuation::new(
        destination_pin,
        limits.clone(),
        DestinationMutations::default(),
    );
    let mut budget = LookupBudget::new(limits);
    let mut counters = BatchCounters::default();
    for _ in 0..256 {
        let next = store.with_native_reader(captured_pin, |captured| {
            if captured_pin == destination_pin {
                cursor.advance(
                    admitted,
                    captured,
                    captured,
                    &mut budget,
                    &mut counters,
                    cancel,
                )
            } else {
                store.with_native_reader(destination_pin, |destination| {
                    cursor.advance(
                        admitted,
                        captured,
                        destination,
                        &mut budget,
                        &mut counters,
                        cancel,
                    )
                })
            }
        })?;
        admitted.stage_mut().release_connection();
        if let Some(joined) = next {
            return Ok(joined);
        }
    }
    anyhow::bail!("fixture did not reach closure in 256 continuation units")
}

/// The staged `out_*` rows, read back as the publication the in-memory join would build:
/// the publisher's per-document rows, with provenance and references in their global contract
/// order (raw ID then evidence kind, and reference ID).
pub fn staged_publication(batch: &mut AdmittedBatch) -> Result<semantic::SemanticPublication> {
    Ok(staged_publication_with_references(batch)?.0)
}

pub fn staged_publication_with_references(
    batch: &mut AdmittedBatch,
) -> Result<(
    semantic::SemanticPublication,
    semantic::ProducerReferenceEvidence,
)> {
    let producer = batch.producer().producer();
    let conn = batch.stage_mut().conn()?;
    let mut publication = semantic::SemanticPublication {
        producers: vec![producer.clone()],
        coverage: vec![],
        provenance: vec![],
        symbols: vec![],
        declaration_bindings: vec![],
        references: vec![],
        call_bindings: vec![],
        type_relationships: vec![],
    };
    let mut references = semantic::ProducerReferenceEvidence::default();
    crate::store::staging::publication::read_documents_with_references(
        conn,
        "",
        &producer,
        &mut |document, evidence| {
            publication.coverage.extend(document.coverage);
            publication.provenance.extend(document.provenance);
            publication.symbols.extend(document.symbols);
            publication
                .declaration_bindings
                .extend(document.declaration_bindings);
            publication.references.extend(document.references);
            publication.call_bindings.extend(document.call_bindings);
            publication
                .type_relationships
                .extend(document.type_relationships);
            references.references.extend(evidence.references);
            references.regions.extend(evidence.regions);
            Ok(())
        },
    )?;
    publication.provenance.sort_by(|a, b| {
        let raw = |row: &semantic::Provenance| {
            row.derived_from
                .as_ref()
                .map(|derived| derived.provenance_id.clone())
        };
        (raw(a), a.evidence_kind).cmp(&(raw(b), b.evidence_kind))
    });
    publication.references.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((publication, references))
}

/// The ordered cursor queries of the staged join, for query-plan tests.
pub fn join_cursor_sql() -> Vec<String> {
    crate::semantic_import::staged_cursor_sql()
}

/// The staged join's per-call target-callable probe (#470), for query-plan tests.
pub fn join_target_callable_sql() -> &'static str {
    crate::semantic_import::staged_target_callable_sql()
}

/// The shared-key statements (#1602): the per-claim decision, its re-decision at a rejoin's
/// destination (#1611) and the two counts staging keeps, for query-plan tests.
pub fn shared_information_sql() -> [&'static str; 4] {
    crate::store::staging::shared_information_sql()
}

/// The #1416 equality harness's comparison: `producer`'s evidence at `delta`, whose selection
/// names a delta, equals its evidence at `full`, whose selection names a full batch of the same
/// capture N, document by document. Every field is compared except the ones the amendment
/// normalizes, which name a capture or an original artifact: `Provenance.id` and every record's
/// `provenanceId` link (after each link is verified on its own side), the provenance's
/// `derivedFrom.provenanceId` (its `capturedProofId`), and the basis's `revisionId`,
/// `sourceManifestHash` and `artifactHash`. Each side's normalized fields are first checked
/// against its own capture: an inherited document's against the base batch and C, a
/// re-emitted one's against the delta batch and N, the full run's against its batch and N.
/// Every proof is minted (`derivedFrom` set), as staged publication mints every one, and is
/// compared by raw kind and `factDigest`.
///
/// Each side is a store and a revision: the two may be one index, or two indexes that
/// published the same captures.
pub fn delta_equals_full(
    (delta_store, delta): (&Store, crate::model::IndexPin),
    (full_store, full): (&Store, crate::model::IndexPin),
    producer: &str,
) -> Result<()> {
    let delta_batch = delta_store
        .selected_batch_for_tests(delta, producer)?
        .ok_or_else(|| anyhow!("no selection at the delta revision"))?;
    anyhow::ensure!(
        delta_batch.base.is_some(),
        "the delta revision selects a full batch"
    );
    let full_batch = full_store
        .selected_batch_for_tests(full, producer)?
        .ok_or_else(|| anyhow!("no selection at the full revision"))?;
    anyhow::ensure!(
        full_batch.base.is_none(),
        "the full revision selects a delta"
    );
    anyhow::ensure!(
        delta_batch.descriptor.source_revision == full_batch.descriptor.source_revision,
        "the delta and the full run captured different revisions"
    );
    let left = normalized_evidence(
        &delta_store.semantic_at(delta)?,
        producer,
        &delta_batch,
        &delta_store.producer_reference_evidence_for_tests(delta, producer)?,
    )?;
    let right = normalized_evidence(
        &full_store.semantic_at(full)?,
        producer,
        &full_batch,
        &full_store.producer_reference_evidence_for_tests(full, producer)?,
    )?;
    anyhow::ensure!(
        !left["provenance"].is_empty(),
        "the delta revision has no evidence of {producer}"
    );
    for (family, rows) in &left {
        let other = right.get(family).cloned().unwrap_or_default();
        if *rows != other {
            let missing: Vec<_> = other.iter().filter(|row| !rows.contains(row)).collect();
            let extra: Vec<_> = rows.iter().filter(|row| !other.contains(row)).collect();
            return Err(anyhow!(
                "{family} differ: delta has {extra:?}; full has {missing:?}"
            ));
        }
    }
    anyhow::ensure!(left.keys().eq(right.keys()), "the record families differ");
    Ok(())
}

/// The per-side half of [`delta_equals_full`] alone: every proof of `producer` at `pin` names
/// its own capture, batch and the artifact its document's coverage assigned, and every
/// `provenanceId` link resolves.
pub fn check_own_captures(
    store: &Store,
    pin: crate::model::IndexPin,
    producer: &str,
) -> Result<()> {
    let batch = store
        .selected_batch_for_tests(pin, producer)?
        .ok_or_else(|| anyhow!("no selection at {pin:?}"))?;
    check_side(&store.semantic_at(pin)?, producer, &batch)
}

/// [`check_own_captures`] against a given expectation of the selection, so a test can show
/// that a document attributed to another artifact of its own batch is rejected.
pub fn check_side(
    snapshot: &crate::semantic_records::SemanticSnapshot,
    producer: &str,
    batch: &crate::store::SelectedBatchForTests,
) -> Result<()> {
    normalized_evidence(snapshot, producer, batch, &Default::default()).map(drop)
}

/// One side's evidence of `producer`, each family's rows normalized and sorted.
fn normalized_evidence(
    snapshot: &crate::semantic_records::SemanticSnapshot,
    producer: &str,
    batch: &crate::store::SelectedBatchForTests,
    references: &semantic::ProducerReferenceEvidence,
) -> Result<BTreeMap<&'static str, Vec<String>>> {
    use serde_json::{Value, json};
    let canonical = |value: &Value| String::from_utf8(crate::native_ids::canonical(value));
    let mut ids = BTreeMap::new();
    let mut provenance = Vec::new();
    for proof in snapshot
        .provenance
        .iter()
        .filter(|p| p.producer_id == producer)
    {
        let basis = proof
            .basis
            .as_ref()
            .ok_or_else(|| anyhow!("semantic proof {} has no basis", proof.id))?;
        let derived = proof
            .derived_from
            .as_ref()
            .ok_or_else(|| anyhow!("semantic proof {} is not minted", proof.id))?;
        // Checked per side: the capture, batch and artifact this proof names are its own.
        let key = (proof.document.language.clone(), proof.document.path.clone());
        let (own, assignments, exclusions) = match &batch.base {
            Some(base) if batch.inherited.contains(&key) => {
                (base, &batch.base_assignments, &batch.base_exclusions)
            }
            _ => (&batch.descriptor, &batch.assignments, &batch.exclusions),
        };
        // The artifact this document's own coverage assigned it, resolved as FULL resolves it.
        // Only an actual exclusion takes the lowest artifact of its language (§4.4 e); a
        // document whose disposition cannot be resolved fails closed.
        let expected = match assignments.get(&key) {
            Some(hash) => hash.clone(),
            None if exclusions.contains(&key) => {
                let ordinal = basis_artifact_ordinal(&own.artifacts, &key.0, None);
                own.artifacts
                    .iter()
                    .find(|artifact| artifact.ordinal == ordinal)
                    .map(|artifact| artifact.sha256.clone())
                    .unwrap_or_default()
            }
            None => {
                return Err(anyhow!(
                    "the disposition of {}:{} cannot be resolved",
                    key.0,
                    key.1
                ));
            }
        };
        anyhow::ensure!(
            basis.revision_id == own.source_revision
                && basis.source_manifest_hash == own.source_manifest_hash
                && basis.artifact_hash == expected,
            "proof {} of {}:{} names another capture or artifact than its own",
            proof.id,
            key.0,
            key.1
        );
        let proof_id = crate::native_ids::digest(
            b"trellis.capture-proof.v1\0",
            &crate::native_ids::canonical(&json!({
                "producerId": proof.producer_id,
                "artifactHash": basis.artifact_hash,
                "sourceSetId": basis.source_set_id,
                "sourceRevision": basis.revision_id,
                "language": proof.document.language,
                "relativePath": proof.document.path,
                "factDigest": derived.fact_digest,
            })),
        );
        anyhow::ensure!(
            derived.provenance_id == proof_id,
            "proof {} derives from another capture's proof",
            proof.id
        );
        let normal = canonical(&json!({
            "document": proof.document,
            "evidenceKind": proof.evidence_kind,
            "recordKind": derived.record_kind,
            "factDigest": derived.fact_digest,
        }))?;
        anyhow::ensure!(
            ids.insert(proof.id.clone(), normal.clone()).is_none(),
            "duplicate provenance {}",
            proof.id
        );
        let mut value = serde_json::to_value(proof)?;
        value["id"] = json!(normal);
        value["derivedFrom"] = json!({
            "recordKind": derived.record_kind,
            "factDigest": derived.fact_digest,
        });
        let basis = value["basis"].as_object_mut().expect("a basis object");
        for field in ["revisionId", "sourceManifestHash", "artifactHash"] {
            basis.remove(field);
        }
        provenance.push(canonical(&value)?);
    }
    // Every `provenanceId` link must name a proof of this side; it is then normalized.
    fn relink(value: &mut Value, ids: &BTreeMap<String, String>) -> Result<()> {
        match value {
            Value::Object(object) => {
                for (key, field) in object.iter_mut() {
                    if key == "provenanceId"
                        && let Value::String(id) = field
                    {
                        *id = ids
                            .get(id.as_str())
                            .cloned()
                            .ok_or_else(|| anyhow!("dangling provenance link {id}"))?;
                    } else {
                        relink(field, ids)?;
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    relink(item, ids)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut out: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut family = |name: &'static str, rows: Vec<Value>| -> Result<()> {
        let mut normalized = Vec::new();
        for mut row in rows {
            relink(&mut row, &ids)?;
            normalized.push(canonical(&row)?);
        }
        normalized.sort();
        out.insert(name, normalized);
        Ok(())
    };
    let mine = |producer_id: &str| producer_id == producer;
    family(
        "coverage",
        snapshot
            .coverage
            .iter()
            .filter(|row| mine(&row.producer_id))
            .map(serde_json::to_value)
            .collect::<serde_json::Result<_>>()?,
    )?;
    let owned = |id: &str| ids.contains_key(id);
    family(
        "symbols",
        snapshot
            .symbols
            .iter()
            .filter(|row| owned(&row.provenance_id))
            .map(serde_json::to_value)
            .collect::<serde_json::Result<_>>()?,
    )?;
    family(
        "declarationBindings",
        snapshot
            .declaration_bindings
            .iter()
            .filter(|row| owned(&row.provenance_id))
            .map(serde_json::to_value)
            .collect::<serde_json::Result<_>>()?,
    )?;
    family(
        "references",
        snapshot
            .references
            .iter()
            .filter(|row| owned(&row.provenance_id))
            .map(serde_json::to_value)
            .collect::<serde_json::Result<_>>()?,
    )?;
    let mut facts = Vec::new();
    let proofs: BTreeMap<_, _> = snapshot
        .provenance
        .iter()
        .filter(|proof| proof.producer_id == producer)
        .map(|proof| (proof.id.as_str(), proof))
        .collect();
    for row in &references.references {
        let proof = proofs
            .get(row.provenance_id.as_str())
            .context("missing producer reference provenance in delta comparison")?;
        anyhow::ensure!(
            proof.derived_from.as_ref() == Some(&row.derived_from),
            "producer reference names another proof's occurrence"
        );
        let mut normalized = serde_json::to_value(row)?;
        normalized["derivedFrom"]
            .as_object_mut()
            .expect("a derived proof object")
            .remove("provenanceId");
        facts.push(normalized);
    }
    family("producerReferences", facts)?;
    let mut regions = Vec::new();
    for proof in &references.regions {
        let key = (proof.document.language.clone(), proof.document.path.clone());
        let (owner, assignments) = match &batch.base {
            Some(base) if batch.inherited.contains(&key) => (base, &batch.base_assignments),
            _ => (&batch.descriptor, &batch.assignments),
        };
        anyhow::ensure!(
            proof.basis.producer_id == producer
                && proof.basis.revision_id == owner.source_revision
                && proof.basis.source_manifest_hash == owner.source_manifest_hash
                && assignments.get(&key) == Some(&proof.basis.artifact_hash),
            "producer reference region names another capture's basis"
        );
        let mut value = serde_json::to_value(proof)?;
        let basis = value["basis"].as_object_mut().expect("a basis object");
        for field in ["revisionId", "sourceManifestHash", "artifactHash"] {
            basis.remove(field);
        }
        regions.push(value);
    }
    family("referenceRegions", regions)?;
    family(
        "callBindings",
        snapshot
            .call_bindings
            .iter()
            .filter(|row| owned(&row.provenance_id))
            .map(serde_json::to_value)
            .collect::<serde_json::Result<_>>()?,
    )?;
    family(
        "typeRelationships",
        snapshot
            .type_relationships
            .iter()
            .filter(|row| owned(&row.provenance_id))
            .map(serde_json::to_value)
            .collect::<serde_json::Result<_>>()?,
    )?;
    provenance.sort();
    out.insert("provenance", provenance);
    Ok(out)
}
