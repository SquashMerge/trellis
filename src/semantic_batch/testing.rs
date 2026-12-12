//! Test-support admission, selected stored-artifact proofs, and whole-snapshot-read seams.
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
use anyhow::{Result, anyhow};
use rusqlite::Connection;
use std::{
    cell::Cell,
    collections::BTreeMap,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

type DocumentCommonHook =
    Box<dyn FnMut(u8, &native::DocumentKey, &crate::semantic_import::JoinedFacts, &Connection)>;

/// Actual raw-prewrite cursor rows, by artifact ordinal: `(documents, claims)`.
/// These count driving input, including rows already stored on a replay, not SQLite changes.
pub type RawPrewriteWork = BTreeMap<i64, (u64, u64)>;

thread_local! {
    static RAW_PREWRITE: std::cell::RefCell<RawPrewriteWork> = const { std::cell::RefCell::new(BTreeMap::new()) };
}

pub fn take_raw_prewrite_work() -> RawPrewriteWork {
    RAW_PREWRITE.with(|work| std::mem::take(&mut *work.borrow_mut()))
}

pub(crate) fn note_raw_prewrite(artifact: i64, documents: bool, rows: u64) {
    RAW_PREWRITE.with(|work| {
        let mut work = work.borrow_mut();
        let counts = work.entry(artifact).or_default();
        if documents {
            counts.0 += rows;
        } else {
            counts.1 += rows;
        }
    });
}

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

/// Explicit bindings for external stored-artifact proof. No default checkout, HOME, pin or
/// current-head selection is permitted.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactProofBinding {
    pub workspace: std::path::PathBuf,
    pub home: std::path::PathBuf,
    pub index_db: std::path::PathBuf,
    #[serde(with = "compact_proof_pin")]
    pub published_revision: crate::model::IndexPin,
    pub captured_pin: crate::model::IndexPin,
    pub published_native_revision: String,
    pub producer: String,
    pub run_id: String,
    pub request_id: String,
    pub batch_id: i64,
    pub descriptor_sha256: String,
    pub captures: Vec<CompactProofCapture>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactProofCapture {
    pub ordinal: u32,
    pub capture_id: i64,
    pub artifact_hash: String,
    pub byte_length: u64,
}

fn proof_capture_keys(
    rows: &crate::store::native_first::retained_batch::RetainedBatchRows<'_>,
    descriptor: &Descriptor,
) -> Result<Vec<CompactProofCapture>> {
    use crate::store::native_first::retained_batch::{BatchMetadata, CaptureKey};
    let producer = descriptor.check_producer()?;
    anyhow::ensure!(
        rows.metadata_matches(&BatchMetadata {
            producer_id: &producer.name,
            producer_version: &producer.version,
            profile_id: &descriptor.profile_id,
            source_set_id: &descriptor.source_set.id,
            captured_revision: &descriptor.source_revision,
            source_manifest_hash: &descriptor.source_manifest_hash,
            decoder_version: &descriptor.decoder_version,
        })?,
        "stored batch context identity"
    );
    let captures: Vec<_> = rows
        .compact_capture_rows()?
        .into_iter()
        .map(
            |(ordinal, capture_id, artifact_hash, byte_length)| CompactProofCapture {
                ordinal,
                capture_id,
                artifact_hash,
                byte_length,
            },
        )
        .collect();
    anyhow::ensure!(
        captures.len() == descriptor.artifacts.len(),
        "stored capture completion"
    );
    for (capture, entry) in captures.iter().zip(&descriptor.artifacts) {
        let languages = entry.languages_json();
        let key = CaptureKey {
            ordinal: entry.ordinal,
            languages_json: &languages,
            producer_id: &producer.name,
            artifact_hash: &entry.sha256,
            source_set_id: &descriptor.source_set.id,
            captured_revision: &descriptor.source_revision,
            decoder_version: &descriptor.decoder_version,
            byte_length: i64::try_from(entry.byte_length)?,
        };
        anyhow::ensure!(
            capture.ordinal == entry.ordinal
                && capture.artifact_hash == entry.sha256
                && capture.byte_length == entry.byte_length
                && rows.capture_id(&key)? == Some(capture.capture_id),
            "stored capture context identity"
        );
    }
    Ok(captures)
}

mod compact_proof_pin {
    use crate::model::IndexPin;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(pin: &IndexPin, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!(
            "pin:v1:{}:{}",
            pin.index_generation, pin.index_revision
        ))
    }

    pub fn parse(text: &str) -> anyhow::Result<IndexPin> {
        let fields: Vec<_> = text.split(':').collect();
        anyhow::ensure!(
            fields.len() == 4 && fields[0] == "pin" && fields[1] == "v1",
            "proof pin syntax"
        );
        let pin: IndexPin = serde_json::from_value(serde_json::json!({
            "indexGeneration": fields[2], "indexRevision": fields[3].parse::<u64>()?,
        }))?;
        anyhow::ensure!(
            text == format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision),
            "noncanonical proof pin"
        );
        Ok(pin)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<IndexPin, D::Error> {
        parse(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

fn proof_path(name: &str) -> Result<std::path::PathBuf> {
    checked_proof_path(name, std::env::var_os(name))
}

fn checked_proof_path(name: &str, value: Option<std::ffi::OsString>) -> Result<std::path::PathBuf> {
    let path = std::path::PathBuf::from(value.ok_or_else(|| anyhow!("missing explicit {name}"))?);
    anyhow::ensure!(path.is_absolute(), "{name} must be absolute");
    Ok(path)
}

fn proof_topology(home: &Path) -> crate::store::topology::TopologyRoots {
    #[cfg(target_os = "macos")]
    let (cache, data) = (
        home.join("Library/Caches/dev.squashmerge.trellis"),
        home.join("Library/Application Support/dev.squashmerge.trellis"),
    );
    #[cfg(not(target_os = "macos"))]
    let (cache, data) = (
        home.join(".cache/trellis"),
        home.join(".local/share/trellis"),
    );
    crate::store::topology::TopologyRoots::isolated_for_tests(cache, data)
}

fn proof_store(binding: &CompactProofBinding) -> Result<Store> {
    use crate::store::topology::WorkspaceIdentity;
    let roots = proof_topology(&binding.home);
    let identity =
        WorkspaceIdentity::discover_unattached(Some(&binding.workspace), &binding.workspace)?
            .attach_existing_marker_readonly()?;
    anyhow::ensure!(
        roots.index_db(&identity) == binding.index_db,
        "explicit proof index does not match HOME/workspace topology"
    );
    Store::compact_proof_readonly(roots, identity)
}

/// Resolve the run's own durable publication, never today's HEAD. The preserved producer
/// record, durable request result, selected batch and descriptor generation must all agree.
pub fn compact_join_pin_from_env() -> Result<CompactProofBinding> {
    compact_join_pin_selection(
        &proof_path("TRELLIS_1663_WORKSPACE")?,
        &proof_path("TRELLIS_1663_HOME")?,
        &std::env::var("TRELLIS_1663_PRODUCER")?,
        &serde_json::from_slice(&std::fs::read(proof_path("TRELLIS_1663_RUN_JSON")?)?)?,
    )
}

/// Explicit equivalent of the environment-bound selector, for deterministic published fixtures.
pub fn compact_join_pin_selection(
    workspace: &Path,
    home: &Path,
    producer: &str,
    reply: &serde_json::Value,
) -> Result<CompactProofBinding> {
    use crate::store::{
        producer_state::{RunState, StateDir},
        topology::WorkspaceIdentity,
    };
    use rusqlite::OpenFlags;
    let workspace = std::fs::canonicalize(workspace)?;
    let home = std::fs::canonicalize(home)?;
    anyhow::ensure!(
        home.parent().is_some() && !workspace.starts_with(&home),
        "invalid private topology"
    );
    anyhow::ensure!(!producer.is_empty(), "missing producer");
    let run_id = reply["runId"]
        .as_str()
        .ok_or_else(|| anyhow!("missing runId"))?;
    anyhow::ensure!(
        reply["state"] == "done" && reply["outcome"] == "imported",
        "unsuccessful proof run"
    );
    let roots = proof_topology(&home);
    let identity = WorkspaceIdentity::discover_unattached(Some(&workspace), &workspace)?
        .attach_existing_marker_readonly()?;
    let _guard = roots.index_use_existing(&identity)?;
    let state = StateDir::existing(&roots, &identity)?
        .ok_or_else(|| anyhow!("missing preserved run state"))?;
    let record = state
        .read_run_record(run_id)?
        .ok_or_else(|| anyhow!("missing preserved run"))?;
    anyhow::ensure!(
        record.state == RunState::Done
            && record.outcome.as_deref() == Some("imported")
            && record.finished_at.is_some()
            && record.producer == producer
            && record.run_id == run_id,
        "preserved run binding"
    );
    let request_id = record
        .request_id
        .ok_or_else(|| anyhow!("missing requestId"))?;
    if let Some(id) = reply
        .pointer("/import/requestId")
        .or_else(|| reply.get("requestId"))
    {
        anyhow::ensure!(id.as_str() == Some(&request_id), "run/request mismatch");
    }
    let queue = Connection::open_with_flags(
        roots.requests_db(&identity),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let (generation, revision): (String, i64) = queue.query_row(
        "SELECT result_generation,result_revision FROM requests WHERE id=?1 AND state='done' AND request_kind='semanticImport' AND error_code IS NULL",
        [&request_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let pin = crate::model::IndexPin {
        index_generation: generation.parse()?,
        index_revision: u64::try_from(revision)?,
    };
    if let Some(expected) = reply.pointer("/import/publishedRevision") {
        anyhow::ensure!(
            serde_json::from_value::<crate::model::IndexPin>(expected.clone())? == pin,
            "request/publication mismatch"
        );
    }
    let mut binding = CompactProofBinding {
        workspace,
        home,
        index_db: roots.index_db(&identity),
        published_revision: pin,
        captured_pin: pin,
        published_native_revision: String::new(),
        producer: producer.to_owned(),
        run_id: run_id.into(),
        request_id,
        batch_id: 0,
        descriptor_sha256: String::new(),
        captures: vec![],
    };
    let store = proof_store(&binding)?;
    store.with_compact_proof(pin, &binding.producer.clone(), |reader, rows| {
        let (bytes, sha) = rows.descriptor()?;
        let descriptor = Descriptor::parse_admitted(&bytes, &sha, &BatchLimits::PRODUCTION)?;
        descriptor.check_artifacts(&BatchLimits::PRODUCTION)?;
        descriptor.check_pages(&BatchLimits::PRODUCTION)?;
        anyhow::ensure!(
            scip_raw::sha(&bytes) == sha
                && descriptor.delta.is_none()
                && descriptor.producer.name == binding.producer
                && descriptor.source_revision == record.source_revision
                && descriptor
                    .generation
                    .as_ref()
                    .is_some_and(|g| g.generation_id == binding.run_id),
            "selected FULL/run/source binding"
        );
        binding.batch_id = rows.batch_id();
        binding.published_native_revision = reader.header()?.revision.id;
        binding.captured_pin = rows.captured_pin();
        binding.descriptor_sha256 = sha;
        binding.captures = proof_capture_keys(rows, &descriptor)?;
        anyhow::ensure!(
            !binding.captures.is_empty()
                && binding.captures.len() == descriptor.artifacts.len()
                && binding
                    .captures
                    .iter()
                    .zip(&descriptor.artifacts)
                    .all(|(c, a)| c.ordinal == a.ordinal
                        && c.artifact_hash == a.sha256
                        && c.byte_length == a.byte_length),
            "selected capture inventory"
        );
        Ok(())
    })?;
    Ok(binding)
}

fn proof_write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    use std::io::Write;
    let bytes = serde_json::to_vec_pretty(value)?;
    if path.exists() {
        anyhow::ensure!(
            std::fs::read(path)? == bytes,
            "conflicting proof evidence {}",
            path.display()
        );
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(&bytes)?;
    Ok(())
}

/// Export original BLOBs through incremental retained reads and source bytes through the
/// captured native reader. Workspace files and producer scratch never supply proof bytes.
pub fn compact_join_export_from_env() -> Result<CompactProofBinding> {
    let binding: CompactProofBinding =
        serde_json::from_slice(&std::fs::read(proof_path("TRELLIS_1663_BINDING")?)?)?;
    anyhow::ensure!(binding == compact_join_pin_from_env()?, "selection changed");
    anyhow::ensure!(
        proof_path("TRELLIS_1663_INDEX_DB")? == binding.index_db,
        "explicit index mismatch"
    );
    let expected_pin = compact_proof_pin::parse(&std::env::var("TRELLIS_1663_PIN")?)?;
    anyhow::ensure!(
        expected_pin == binding.published_revision,
        "explicit pin mismatch"
    );
    let bundle = proof_path("TRELLIS_1663_BUNDLE")?;
    let store = proof_store(&binding)?;
    compact_join_export_selection(&store, &binding, &bundle)?;
    let (roots, identity) = store.state_topology();
    let state = crate::store::producer_state::StateDir::existing(roots, identity)?
        .ok_or_else(|| anyhow!("missing original run state"))?;
    let record = state
        .read_run_record(&binding.run_id)?
        .ok_or_else(|| anyhow!("missing original run record"))?;
    proof_write_json(&bundle.join("run.json"), &record)?;
    Ok(binding)
}

fn compact_join_export_selection(
    store: &Store,
    binding: &CompactProofBinding,
    bundle: &Path,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    std::fs::create_dir(bundle)?;
    std::fs::create_dir(bundle.join("sources"))?;
    store.with_compact_proof(binding.published_revision, &binding.producer, |_, rows| {
        anyhow::ensure!(
            rows.batch_id() == binding.batch_id,
            "selected batch changed"
        );
        let (bytes, sha) = rows.descriptor()?;
        anyhow::ensure!(
            sha == binding.descriptor_sha256 && scip_raw::sha(&bytes) == sha,
            "descriptor digest"
        );
        let descriptor = Descriptor::parse_admitted(&bytes, &sha, &BatchLimits::PRODUCTION)?;
        descriptor.check_artifacts(&BatchLimits::PRODUCTION)?;
        anyhow::ensure!(
            descriptor.producer.name == binding.producer,
            "selected producer binding"
        );
        anyhow::ensure!(
            proof_capture_keys(rows, &descriptor)? == binding.captures,
            "selected capture keys changed"
        );
        anyhow::ensure!(
            descriptor.artifacts.len() == binding.captures.len(),
            "capture completion"
        );
        std::fs::write(bundle.join("descriptor.json"), bytes)?;
        for capture in &binding.captures {
            anyhow::ensure!(
                descriptor
                    .artifacts
                    .iter()
                    .any(|entry| entry.ordinal == capture.ordinal
                        && entry.sha256 == capture.artifact_hash
                        && entry.byte_length == capture.byte_length),
                "capture identity"
            );
            let mut file = std::fs::File::create(bundle.join(format!("{}.scip", capture.ordinal)))?;
            let mut offset = 0;
            let mut digest = Sha256::new();
            let mut buffer = vec![0; 1 << 20];
            loop {
                let count = rows.read_capture(capture.capture_id, offset, &mut buffer)?;
                if count == 0 {
                    break;
                }
                file.write_all(&buffer[..count])?;
                digest.update(&buffer[..count]);
                offset += count as u64;
                anyhow::ensure!(offset <= capture.byte_length, "stored capture grew");
            }
            anyhow::ensure!(
                offset == capture.byte_length
                    && hex::encode(digest.finalize()) == capture.artifact_hash,
                "stored capture length/digest"
            );
            let mut documents =
                std::fs::File::create(bundle.join(format!("{}.documents.jsonl", capture.ordinal)))?;
            let mut proofs =
                std::fs::File::create(bundle.join(format!("{}.proofs.jsonl", capture.ordinal)))?;
            let mut sharing =
                std::fs::File::create(bundle.join(format!("{}.sharing.jsonl", capture.ordinal)))?;
            let mut owners =
                std::fs::File::create(bundle.join(format!("{}.owners.jsonl", capture.ordinal)))?;
            rows.compact_inventory(capture.capture_id, |kind, row| {
                let output = match kind {
                    "documents" => &mut documents,
                    "proofs" => &mut proofs,
                    "sharing" => &mut sharing,
                    "owners" => &mut owners,
                    _ => unreachable!(),
                };
                serde_json::to_writer(&mut *output, &row)?;
                output.write_all(b"\n")?;
                Ok(())
            })?;
        }
        Ok(())
    })?;
    store.with_native_reader(binding.captured_pin, |reader| {
        let (toolchain, config, dependencies) = reader.retained_components()?;
        proof_write_json(&bundle.join("native-config.json"), &config)?;
        proof_write_json(
            &bundle.join("native-environment.json"),
            &serde_json::json!({
                "toolchain": toolchain, "dependencies": dependencies,
                "capturedPin": binding.captured_pin,
                "publishedNativeRevision": binding.published_native_revision,
            }),
        )?;
        let mut output = std::fs::File::create(bundle.join("sources.jsonl"))?;
        let mut inventory = reader.inventory()?;
        while let Some(document) = inventory.next_document()? {
            let bytes = reader.source_bytes(&document)?;
            let sha = scip_raw::sha(&bytes);
            anyhow::ensure!(
                sha == document.content_hash && bytes.len() == document.byte_length,
                "captured source length/digest"
            );
            let path = bundle.join("sources").join(&sha);
            if !path.exists() {
                std::fs::write(path, &bytes)?;
            }
            serde_json::to_writer(
                &mut output,
                &serde_json::json!({
                    "document": document, "storedSha256": sha,
                }),
            )?;
            output.write_all(b"\n")?;
        }
        Ok(())
    })?;
    proof_write_json(&bundle.join("selection.json"), &binding)?;
    Ok(())
}

/// Deterministic fixtures use the same selected-BLOB exporter and comparator as external
/// acquisitions, without process-global environment changes or a live workspace read.
pub fn compact_join_prove_selected(
    store: &Store,
    pin: crate::model::IndexPin,
    producer: &str,
    bundle: &Path,
) -> Result<serde_json::Value> {
    let (roots, identity) = store.state_topology();
    let mut binding = CompactProofBinding {
        workspace: identity.root.clone(),
        home: roots.cache.clone(),
        index_db: roots.index_db(identity),
        published_revision: pin,
        captured_pin: pin,
        published_native_revision: String::new(),
        producer: producer.to_owned(),
        run_id: "deterministic-fixture".into(),
        request_id: "deterministic-fixture".into(),
        batch_id: 0,
        descriptor_sha256: String::new(),
        captures: vec![],
    };
    store.with_compact_proof(pin, producer, |reader, rows| {
        binding.batch_id = rows.batch_id();
        binding.captured_pin = rows.captured_pin();
        binding.published_native_revision = reader.header()?.revision.id;
        let (bytes, sha) = rows.descriptor()?;
        let descriptor = Descriptor::parse_admitted(&bytes, &sha, &BatchLimits::PRODUCTION)?;
        binding.captures = proof_capture_keys(rows, &descriptor)?;
        binding.descriptor_sha256 = sha;
        Ok(())
    })?;
    compact_join_export_selection(store, &binding, bundle)?;
    compact_join_compare_bundle(bundle)
}

pub fn compact_join_prove_bound_selection(
    binding: &CompactProofBinding,
    bundle: &Path,
) -> Result<serde_json::Value> {
    let store = proof_store(binding)?;
    if bundle.exists() {
        let prior: CompactProofBinding =
            serde_json::from_slice(&std::fs::read(bundle.join("selection.json"))?)?;
        anyhow::ensure!(&prior == binding, "producer proof selection changed");
    } else {
        compact_join_export_selection(&store, binding, bundle)?;
    }
    let (roots, identity) = store.state_topology();
    let state = crate::store::producer_state::StateDir::existing(roots, identity)?
        .ok_or_else(|| anyhow!("missing original run state"))?;
    let record = state
        .read_run_record(&binding.run_id)?
        .ok_or_else(|| anyhow!("missing original run record"))?;
    proof_write_json(&bundle.join("run.json"), &record)?;
    let result = compact_join_compare_bundle(bundle)?;
    if binding.producer == "scip-java" {
        compact_join_java_observation(binding, bundle, &result)?;
    }
    if binding.producer == "rust-analyzer" {
        compact_join_rust_ownership(bundle)?;
    }
    Ok(result)
}

fn proof_lines(path: &Path, mut each: impl FnMut(serde_json::Value) -> Result<()>) -> Result<()> {
    use std::io::BufRead;
    for line in std::io::BufReader::new(std::fs::File::open(path)?).lines() {
        each(serde_json::from_str(&line?)?)?;
    }
    Ok(())
}

fn proof_equal_query(left: &Connection, right: &Connection, sql: &str, class: &str) -> Result<u64> {
    let mut a = left.prepare(sql)?;
    let mut b = right.prepare(sql)?;
    let columns = a.column_count();
    anyhow::ensure!(columns == b.column_count(), "proof query shape");
    let mut a = a.query([])?;
    let mut b = b.query([])?;
    let mut count = 0;
    loop {
        match (a.next()?, b.next()?) {
            (None, None) => return Ok(count),
            (Some(a), Some(b)) => {
                for column in 0..columns {
                    let a = a.get_ref(column)?;
                    let b = b.get_ref(column)?;
                    anyhow::ensure!(a == b, "compact proof {class}: row {count} column {column}");
                }
            }
            _ => return Err(anyhow!("compact proof {class}: row count after {count}")),
        }
        count += 1;
    }
}

fn proof_published_rows(conn: &Connection, ordinal: u32, path: &Path, sql: &str) -> Result<u64> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([ordinal])?;
    let mut count = 0;
    proof_lines(path, |expected| {
        let actual = rows
            .next()?
            .ok_or_else(|| anyhow!("missing published proof row {count}"))?;
        let actual: serde_json::Value = serde_json::from_str(actual.get_ref(0)?.as_str()?)?;
        anyhow::ensure!(
            actual == expected,
            "published proof mismatch {} row {count}",
            path.display()
        );
        count += 1;
        Ok(())
    })?;
    anyhow::ensure!(
        rows.next()?.is_none(),
        "extra published proof row {}",
        path.display()
    );
    Ok(count)
}

/// Independent prospective-skip reference over the original BLOB, including an entirely
/// inactive artifact. Its counters belong to this optional proof scan, not required admission.
fn proof_removed_presence(
    file: &Path,
    length: u64,
    artifact: &scip_raw::AuthenticatedArtifact<'_>,
    ranges: &scip_raw::DocumentRanges<'_>,
    limits: &BatchLimits,
    cancel: &CancelFlag,
) -> Result<serde_json::Value> {
    use scip_raw::{ClaimSink, DocumentSource, UnitDocument};
    struct Priors<'a> {
        expected: std::vec::IntoIter<(&'a scip_raw::DocumentSpan, Option<&'a [String]>)>,
        owners: u64,
        nonempty: u64,
        empty: u64,
        unknown: u64,
    }
    impl ClaimSink for Priors<'_> {
        fn begin_document(
            &mut self,
            _: &UnitDocument<'_>,
        ) -> std::result::Result<(), ScipCaptureError> {
            Err(ScipCaptureError::InvalidArtifact(
                "skip authored a document".into(),
            ))
        }
        fn claim(&mut self, _: CapturedClaim) -> std::result::Result<(), ScipCaptureError> {
            Err(ScipCaptureError::InvalidArtifact(
                "skip authored a claim".into(),
            ))
        }
        fn end_document(&mut self) -> std::result::Result<(), ScipCaptureError> {
            Err(ScipCaptureError::InvalidArtifact(
                "skip ended a document".into(),
            ))
        }
        fn skipped_document(
            &mut self,
            actual: Option<&[String]>,
        ) -> std::result::Result<(), ScipCaptureError> {
            let (span, expected) = self.expected.next().ok_or_else(|| {
                ScipCaptureError::InvalidArtifact("extra removed-owner callback".into())
            })?;
            if actual != expected {
                return Err(ScipCaptureError::InvalidArtifact(format!(
                    "removed_old_presence at document {}",
                    span.document_ordinal,
                )));
            }
            self.owners += 1;
            match actual {
                None => self.unknown += 1,
                Some([]) => self.empty += 1,
                Some(_) => self.nonempty += 1,
            }
            Ok(())
        }
    }
    let expected: Vec<_> = ranges.skipped_priors().collect();
    let mut resolved = 0;
    let mut resolve = |path: &str,
                       language: &str|
     -> std::result::Result<DocumentSource<'static>, ScipCaptureError> {
        let (span, _) = expected
            .get(resolved)
            .ok_or_else(|| ScipCaptureError::InvalidArtifact("extra removed owner".into()))?;
        if span.relative_path != path || span.language != language {
            return Err(ScipCaptureError::InvalidArtifact(
                "removed-owner ordinal/identity".into(),
            ));
        }
        resolved += 1;
        Err(ScipCaptureError::Skip)
    };
    let mut sink = Priors {
        expected: expected.clone().into_iter(),
        owners: 0,
        nonempty: 0,
        empty: 0,
        unknown: 0,
    };
    let context = scip_raw::AuthenticatedArtifact {
        assigned_documents: 0,
        ..*artifact
    };
    let mut counters = BatchCounters::default();
    let summary = scip_raw::decode_streaming(
        std::fs::File::open(file)?,
        length,
        &context,
        &mut resolve,
        &mut counters,
        limits,
        &mut sink,
        cancel,
    )?;
    anyhow::ensure!(
        summary.documents == 0
            && resolved == expected.len()
            && sink.owners as usize == expected.len()
            && sink.expected.next().is_none(),
        "missing removed_old_presence callbacks"
    );
    Ok(serde_json::json!({
        "owners": sink.owners, "knownNonempty": sink.nonempty,
        "knownEmpty": sink.empty, "identityOnlyUnknown": sink.unknown,
        "optionalReferenceWireFields": counters.wire_fields,
        "optionalReferenceCandidates": counters.candidates,
        "assignedDocuments": 0,
    }))
}

/// Exact pre-dedup comparison, followed by independent production insertion and published
/// ownership checks. Only one document and one compared SQLite row are live at a time.
pub fn compact_join_compare_bundle(bundle: &Path) -> Result<serde_json::Value> {
    let result = compact_join_compare_bundle_inner(bundle);
    if let Err(error) = &result {
        let message = format!("{error:#}");
        proof_write_json(
            &bundle.join("mismatch.json"),
            &serde_json::json!({
                "result": "failed", "length": message.len(),
                "sha256": scip_raw::sha(message.as_bytes()),
                "excerptHex": hex::encode(&message.as_bytes()[..message.len().min(128)]),
            }),
        )?;
    }
    result
}

fn compact_join_compare_bundle_inner(bundle: &Path) -> Result<serde_json::Value> {
    use crate::scip_raw::{AuthenticatedArtifact, DocumentSource};
    use crate::store::staging::CompactProofSink;
    use rusqlite::params;
    use std::{
        borrow::Cow,
        sync::{Arc, atomic::AtomicBool},
    };
    let binding: CompactProofBinding =
        serde_json::from_slice(&std::fs::read(bundle.join("selection.json"))?)?;
    let descriptor_bytes = std::fs::read(bundle.join("descriptor.json"))?;
    anyhow::ensure!(
        scip_raw::sha(&descriptor_bytes) == binding.descriptor_sha256,
        "bundle descriptor identity"
    );
    let limits = BatchLimits::PRODUCTION;
    let descriptor =
        Descriptor::parse_admitted(&descriptor_bytes, &binding.descriptor_sha256, &limits)?;
    descriptor.check_artifacts(&limits)?;
    descriptor.check_pages(&limits)?;
    let producer = descriptor.check_producer()?;
    let config: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(bundle.join("native-config.json"))?)?;
    let roots = scip_raw::ModuleRoots::from_native_config(&config);
    let mut cargo = scip_raw::CargoTargetsBuilder::from_native_config(&config);
    let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed).to_string();
    let mut whole_stage = Stage::create(bundle, "whole", &id)?;
    let mut range_stage = Stage::create(bundle, "range", &id)?;
    let whole_budget = whole_stage.budget(&limits);
    let range_budget = range_stage.budget(&limits);
    let whole = whole_stage.conn()?;
    let ranged = range_stage.conn()?;
    for conn in [whole, ranged] {
        conn.execute_batch("CREATE TABLE compact_sources(language TEXT NOT NULL,path TEXT NOT NULL,sha256 TEXT NOT NULL,PRIMARY KEY(language,path)) WITHOUT ROWID")?;
    }
    let mut source_count = 0i64;
    let mut source_order = super::descriptor::RowOrder::source();
    let mut source_hasher = SourceManifestHasher::new(&descriptor.source_set.id);
    proof_lines(&bundle.join("sources.jsonl"), |row| {
        let document: native::Document = serde_json::from_value(row["document"].clone())?;
        anyhow::ensure!(
            document.key.source_set_id == descriptor.source_set.id
                && document.revision_id == descriptor.source_revision,
            "captured source identity"
        );
        source_order.push(&document.key.language, &document.key.path)?;
        source_hasher.push(
            &document.key.language,
            &document.key.path,
            &document.content_hash,
        );
        let sha = row["storedSha256"]
            .as_str()
            .ok_or_else(|| anyhow!("missing stored source digest"))?;
        anyhow::ensure!(
            sha == document.content_hash,
            "captured source digest binding"
        );
        anyhow::ensure!(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "stored source digest syntax"
        );
        if document.key.language == "rust" {
            let bytes = std::fs::read(bundle.join("sources").join(sha))?;
            anyhow::ensure!(scip_raw::sha(&bytes) == sha, "stored source bytes");
            cargo.add_document(&document.key.path, &bytes);
        }
        for conn in [whole, ranged] {
            conn.execute(
                "INSERT INTO sources VALUES(?1,?2,?3,?4,?5)",
                params![
                    source_count,
                    document.key.language,
                    document.key.path,
                    document.content_hash,
                    i64::try_from(document.byte_length)?,
                ],
            )?;
            conn.execute(
                "INSERT INTO compact_sources VALUES(?1,?2,?3)",
                params![document.key.language, document.key.path, sha],
            )?;
        }
        source_count += 1;
        anyhow::ensure!(
            source_count as u64 <= limits.source_documents,
            "source inventory limit"
        );
        Ok(())
    })?;
    anyhow::ensure!(
        source_count as u64 == descriptor.totals.source_documents
            && source_hasher.finish() == descriptor.source_manifest_hash,
        "captured source manifest closure"
    );
    let source = |language: &str, path: &str| -> Result<Vec<u8>> {
        let sha: String = whole.query_row(
            "SELECT sha256 FROM compact_sources WHERE language=?1 AND path=?2",
            params![language, path],
            |row| row.get(0),
        )?;
        let bytes = std::fs::read(bundle.join("sources").join(&sha))?;
        anyhow::ensure!(scip_raw::sha(&bytes) == sha, "stored source bytes");
        Ok(bytes)
    };
    let cargo = cargo.finish(&mut |path| source("rust", path))?;
    let cancel = Arc::new(AtomicBool::new(false));
    let mut whole_counters = BatchCounters::default();
    let mut range_counters = BatchCounters::default();
    let mut captures = vec![];
    for capture in &binding.captures {
        let entry = descriptor
            .artifacts
            .iter()
            .find(|entry| entry.ordinal == capture.ordinal)
            .ok_or_else(|| anyhow!("capture ordinal missing"))?;
        anyhow::ensure!(
            capture.byte_length == entry.byte_length && capture.artifact_hash == entry.sha256,
            "capture descriptor identity"
        );
        for conn in [whole, ranged] {
            conn.execute(
                "INSERT INTO artifacts(ordinal,path,languages,sha256,byte_length) VALUES(?1,?2,?3,?4,?5)",
                params![entry.ordinal,entry.relative_path,entry.languages_json(),entry.sha256,i64::try_from(entry.byte_length)?],
            )?;
        }
        let mut documents = 0u64;
        proof_lines(
            &bundle.join(format!("{}.documents.jsonl", capture.ordinal)),
            |row| {
                for conn in [whole, ranged] {
                    let source_ord: i64 = conn.query_row(
                        "SELECT ord FROM sources WHERE language=?1 AND path=?2 AND content_hash=?3",
                        params![
                            row["language"].as_str(),
                            row["path"].as_str(),
                            row["sourceHash"].as_str()
                        ],
                        |row| row.get(0),
                    )?;
                    conn.execute(
                        "INSERT INTO coverage(source_ord,artifact) VALUES(?1,?2)",
                        params![source_ord, capture.ordinal],
                    )?;
                }
                documents += 1;
                Ok(())
            },
        )?;
        anyhow::ensure!(
            documents > 0 || descriptor.delta.is_some(),
            "zero document stored FULL capture"
        );
        let artifact = AuthenticatedArtifact {
            artifact_hash: &capture.artifact_hash,
            producer_id: &producer.name,
            producer_version: &producer.version,
            source_set_id: &descriptor.source_set.id,
            source_revision: &descriptor.source_revision,
            position_encoding: producer.position_encoding,
            protocol_version: descriptor.metadata.protocol_version,
            text_document_encoding: descriptor.metadata.text_document_encoding,
            project_root_uri: &descriptor.metadata.project_root,
            module_roots: &roots,
            cargo_targets: &cargo,
            assigned_documents: documents,
        };
        let mut resolve = |path: &str, raw_language: &str| {
            let assigned = crate::store::staging::lookup_assigned(whole, capture.ordinal, path)
                .map_err(|error| ScipCaptureError::InvalidArtifact(error.to_string()))?
                .ok_or_else(|| ScipCaptureError::InvalidArtifact("unlisted document".into()))?;
            scip_raw::bind_document_language(
                raw_language,
                &assigned.language,
                &producer.languages,
            )?;
            let bytes = source(&assigned.language, path)
                .map_err(|_| ScipCaptureError::InvalidArtifact("stored source read".into()))?;
            Ok(DocumentSource {
                language: assigned.language,
                bytes: Cow::Owned(bytes),
                content_hash: assigned.content_hash,
            })
        };
        let file = bundle.join(format!("{}.scip", capture.ordinal));
        // Hash acquisition BLOBs in bounded chunks, independently of the document walk.
        let mut digest = sha2::Sha256::default();
        let length = std::io::copy(
            &mut std::fs::File::open(&file)?,
            &mut digest_writer::HashWriter(&mut digest),
        )?;
        use sha2::Digest;
        anyhow::ensure!(
            length == capture.byte_length
                && hex::encode(digest.finalize()) == capture.artifact_hash,
            "bundle BLOB identity"
        );
        let mut sink = CompactProofSink::new(whole, &whole_budget, capture.ordinal, None)?;
        let decoded = scip_raw::decode_document_ranges(
            std::fs::File::open(&file)?,
            capture.byte_length,
            &artifact,
            &mut resolve,
            &mut whole_counters,
            &limits,
            &mut sink,
            &cancel,
        );
        let ranges = decoded.map_err(|error| sink.take_fault().unwrap_or_else(|| error.into()))?;
        let (whole_totals, events, rolling) = sink.finish()?;
        let mut sink = CompactProofSink::new(ranged, &range_budget, capture.ordinal, Some(whole))?;
        ranges
            .replay(
                &mut std::fs::File::open(&file)?,
                &mut resolve,
                &mut range_counters,
                &mut sink,
                &cancel,
            )
            .map_err(|error| sink.take_fault().unwrap_or_else(|| error.into()))?;
        let (range_totals, range_events, range_rolling) = sink.finish()?;
        anyhow::ensure!(
            whole_totals == range_totals && events == range_events && rolling == range_rolling,
            "aggregate completion"
        );
        let removed_presence = proof_removed_presence(
            &file,
            capture.byte_length,
            &artifact,
            &ranges,
            &limits,
            &cancel,
        )?;
        proof_published_rows(
            whole,
            capture.ordinal,
            &bundle.join(format!("{}.documents.jsonl", capture.ordinal)),
            "SELECT json_object('language',s.language,'path',s.path,'sourceHash',s.content_hash,'wireDigest',d.wire_digest,'capped',d.capped) FROM documents d JOIN sources s ON s.ord=d.source_ord WHERE d.artifact=?1 ORDER BY s.language,s.path",
        )?;
        let published_proofs = proof_published_rows(
            whole,
            capture.ordinal,
            &bundle.join(format!("{}.proofs.jsonl", capture.ordinal)),
            "SELECT json_object('proofId',c.proof_id,'kind',c.record_kind,'factDigest',c.fact_digest,'language',s.language,'path',s.path) FROM claims c JOIN sources s ON s.ord=c.source_ord WHERE c.artifact=?1 ORDER BY c.proof_id",
        )?;
        let owners = proof_published_rows(
            whole,
            capture.ordinal,
            &bundle.join(format!("{}.owners.jsonl", capture.ordinal)),
            "SELECT json_object('language',s.language,'path',s.path) FROM documents d JOIN sources s ON s.ord=d.source_ord WHERE d.artifact=?1 ORDER BY s.language,s.path",
        )?;
        let shared = proof_published_rows(
            whole,
            capture.ordinal,
            &bundle.join(format!("{}.sharing.jsonl", capture.ordinal)),
            "SELECT json_object('symbol',c.symbol,'scope',CASE WHEN substr(c.symbol,1,6)='local ' THEN '' ELSE COALESCE(r.path,'') END,'language',s.language,'path',s.path,'factDigest',c.fact_digest) FROM claims c JOIN sources s ON s.ord=c.source_ord LEFT JOIN sources r ON r.ord=c.target_root WHERE c.artifact=?1 AND c.presence=2 AND c.symbol IS NOT NULL AND (EXISTS(SELECT 1 FROM info_keys k WHERE k.artifact=c.artifact AND k.symbol=c.symbol AND k.scope=CASE WHEN substr(c.symbol,1,6)='local ' THEN c.source_ord ELSE COALESCE(c.target_root,-1) END AND k.claims>1) OR EXISTS(SELECT 1 FROM info_symbols i WHERE i.artifact=c.artifact AND i.symbol=c.symbol AND i.global>0 AND i.total>1)) ORDER BY c.symbol,CASE WHEN substr(c.symbol,1,6)='local ' THEN '' ELSE COALESCE(r.path,'') END,s.language,s.path,c.fact_digest",
        )?;
        let spans: Vec<_> = ranges
            .skipped_priors()
            .map(|(span, prior)| {
                let mut value = serde_json::to_value(span).expect("document span serialization");
                value["cargoTarget"] = cargo
                    .target_of(&span.relative_path)
                    .map(CapturedScipFactV1::cargo_target_json)
                    .unwrap_or(serde_json::Value::Null);
                value["oldPresence"] = serde_json::to_value(prior).expect("presence serialization");
                value
            })
            .collect();
        proof_write_json(
            &bundle.join(format!("{}.spans.json", capture.ordinal)),
            &spans,
        )?;
        proof_write_json(
            &bundle.join(format!("{}.context.json", capture.ordinal)),
            &ranges.context_spans(),
        )?;
        captures.push(serde_json::json!({
            "ordinal": capture.ordinal, "captureId": capture.capture_id,
            "artifactHash": capture.artifact_hash, "byteLength": capture.byte_length,
            "documents": documents, "preDedupEvents": events, "preDedupDigest": rolling,
            "preDedupClaims": events - 2 * documents,
            "distinctClaims": whole_totals.claims,
            "externalSymbols": ranges.summary().external_symbols,
            "relationships": ranges.summary().relationships,
            "sharedWireDigest": ranges.shared_wire_digest(),
            "rangeContextReservationBytes": ranges.context_reservation_bytes(),
            "publishedProofs": published_proofs, "publishedSharedKeys": shared,
            "publishedOwners": owners,
            "removedOldPresence": removed_presence,
        }));
    }
    anyhow::ensure!(
        !captures.is_empty() || descriptor.delta.is_some() && descriptor.artifacts.is_empty(),
        "zero FULL captures compared"
    );
    anyhow::ensure!(
        whole_counters.wire_fields == range_counters.wire_fields
            && whole_counters.candidates == range_counters.candidates,
        "effective wire budget replay"
    );
    let mut aggregates = serde_json::Map::new();
    for (table, order) in [
        ("documents", "source_ord"),
        ("claims", "claim_id"),
        ("info_keys", "artifact,symbol,scope"),
        ("info_symbols", "artifact,symbol"),
        ("artifacts", "ordinal"),
    ] {
        let count = proof_equal_query(
            whole,
            ranged,
            &format!("SELECT * FROM {table} ORDER BY {order}"),
            table,
        )?;
        aggregates.insert(table.into(), count.into());
    }
    // Independent aggregate oracle over the canonical winners, rather than comparing two
    // copies of the insertion sink's incremented counters alone.
    for (table, aggregate) in [
        (
            "info_keys",
            "SELECT artifact,symbol,CASE WHEN substr(symbol,1,6)='local ' THEN source_ord ELSE COALESCE(target_root,-1) END,count(*) FROM claims WHERE presence=2 AND symbol IS NOT NULL GROUP BY 1,2,3",
        ),
        (
            "info_symbols",
            "SELECT artifact,symbol,sum(target_root IS NULL),count(*) FROM claims WHERE presence=2 AND symbol IS NOT NULL AND substr(symbol,1,6)<>'local ' GROUP BY 1,2",
        ),
    ] {
        let mismatch: bool = whole.query_row(
            &format!("SELECT EXISTS(SELECT * FROM {table} EXCEPT {aggregate}) OR EXISTS({aggregate} EXCEPT SELECT * FROM {table})"),
            [], |row| row.get(0),
        )?;
        anyhow::ensure!(!mismatch, "independent {table} aggregate mismatch");
    }
    let (winner_bytes, presence_postings, distinct_symbols): (i64, i64, i64) = whole.query_row(
        "SELECT COALESCE(sum(length(canonical_bytes)),0),COALESCE(sum(presence<>0),0),count(DISTINCT symbol) FROM claims",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let symbol_key_bytes: i64 = whole.query_row(
        "SELECT COALESCE(sum(length(CAST(symbol AS BLOB))),0) FROM info_keys",
        [],
        |row| row.get(0),
    )?;
    let result = serde_json::json!({
        "result": "passed", "captures": captures, "aggregates": aggregates,
        "selectionKind": if descriptor.delta.is_some() { "delta-own" } else { "full" },
        "sourceDocuments": source_count,
        "wireFields": whole_counters.wire_fields, "candidates": whole_counters.candidates,
        "sizingInputs": {
            "kind": "observed input dimensions, not compact-store size or high-water",
            "canonicalWinnerBytes": winner_bytes,
            "presencePostings": presence_postings, "distinctSymbols": distinct_symbols,
            "informationSymbolKeyUtf8Bytes": symbol_key_bytes,
            "nativeConfigBytes": std::fs::metadata(bundle.join("native-config.json"))?.len(),
            "artifactBytes": binding.captures.iter().map(|capture| capture.byte_length).sum::<u64>(),
        },
    });
    proof_write_json(&bundle.join("comparison.json"), &result)?;
    Ok(result)
}

mod digest_writer {
    use sha2::Digest;
    pub(super) struct HashWriter<'a>(pub &'a mut sha2::Sha256);
    impl std::io::Write for HashWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "explicit exported stored FULL bundle required"]
fn compact_join_1663_compare_stored_bundle() {
    let bundle = proof_path("TRELLIS_1663_BUNDLE").unwrap();
    let binding: CompactProofBinding =
        serde_json::from_slice(&std::fs::read(bundle.join("selection.json")).unwrap()).unwrap();
    assert_eq!(
        proof_path("TRELLIS_1663_INDEX_DB").unwrap(),
        binding.index_db
    );
    assert_eq!(
        compact_proof_pin::parse(&std::env::var("TRELLIS_1663_PIN").unwrap()).unwrap(),
        binding.published_revision
    );
    assert_eq!(
        serde_json::from_slice::<CompactProofBinding>(
            &std::fs::read(proof_path("TRELLIS_1663_BINDING").unwrap()).unwrap(),
        )
        .unwrap(),
        binding
    );
    assert_eq!(binding, compact_join_pin_from_env().unwrap());
    let compared = compact_join_compare_bundle(&bundle).unwrap();
    if binding.producer == "scip-java" {
        compact_join_java_observation(&binding, &bundle, &compared).unwrap();
    }
    if binding.producer == "rust-analyzer" {
        compact_join_rust_ownership(&bundle).unwrap();
    }
}

pub fn compact_join_rust_ownership(bundle: &Path) -> Result<()> {
    let record: crate::store::producer_state::RunRecord =
        serde_json::from_slice(&std::fs::read(bundle.join("run.json"))?)?;
    let binding: CompactProofBinding =
        serde_json::from_slice(&std::fs::read(bundle.join("selection.json"))?)?;
    let Some(nested) = record.nested_roots else {
        // The ordinary Rust fixture has no nested workspace. A representative Trellis FULL
        // and the nested selector require actual emission separately.
        return Ok(());
    };
    if nested.roots.is_empty() {
        return Ok(());
    }
    let mut ownership = vec![];
    for root in nested.roots.iter().filter(|root| root.outcome == "emitted") {
        anyhow::ensure!(root.documents > 0, "zero nested emission {}", root.path);
        let mut documents = vec![];
        for capture in &binding.captures {
            let spans: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(
                bundle.join(format!("{}.spans.json", capture.ordinal)),
            )?)?;
            for span in spans {
                if span["relativePath"]
                    .as_str()
                    .is_some_and(|path| path.starts_with(&format!("{}/", root.path)))
                {
                    documents.push(serde_json::json!({
                        "captureOrdinal": capture.ordinal, "artifactHash": capture.artifact_hash,
                        "root": root.path, "rootKey": root.key, "span": span,
                    }));
                }
            }
        }
        anyhow::ensure!(
            documents.len() as u64 == root.documents,
            "nested assigned range count {}",
            root.path
        );
        ownership.push(serde_json::json!({"root": root.path, "key": root.key, "via": root.via, "documents": documents}));
    }
    anyhow::ensure!(
        !ownership.is_empty(),
        "nested directories without actual emitted owners do not prove nested decoding"
    );
    proof_write_json(&bundle.join("nested-ownership.json"), &ownership)
}

fn proof_file_identity(path: &Path) -> Result<(u64, String)> {
    use sha2::Digest;
    let mut digest = sha2::Sha256::new();
    let length = std::io::copy(
        &mut std::fs::File::open(path)?,
        &mut digest_writer::HashWriter(&mut digest),
    )?;
    Ok((length, hex::encode(digest.finalize())))
}

/// Compiler shards are inputs to one stored aggregate, not independent authenticated captures.
/// Link each final stored document to its original shard and pre-filter payload, and keep
/// artifact-wide metadata/externals in their exact original wire order.
pub fn compact_join_java_observation(
    binding: &CompactProofBinding,
    bundle: &Path,
    compared: &serde_json::Value,
) -> Result<()> {
    let root = proof_path("TRELLIS_TEST_1663_JAVA_SHARDS")?.join(&binding.run_id);
    anyhow::ensure!(
        binding.captures.len() == 1,
        "Java shard proof expects one stored aggregate"
    );
    let capture = &binding.captures[0];
    let spans: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(
        bundle.join(format!("{}.spans.json", capture.ordinal)),
    )?)?;
    let owners: BTreeMap<_, _> = spans
        .iter()
        .map(|span| {
            (
                span["relativePath"].as_str().unwrap().to_owned(),
                span["wireDigest"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    anyhow::ensure!(
        !owners.is_empty() && owners.len() == spans.len(),
        "Java final owner inventory"
    );
    let mut matches = vec![];
    let mut observations: Vec<_> = std::fs::read_dir(root)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    observations.sort();
    for directory in observations {
        let path = directory.join("observation.json");
        let observation: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        anyhow::ensure!(
            observation["runId"].as_str() == Some(&binding.run_id)
                && observation["useId"].as_str()
                    == directory.file_name().and_then(|name| name.to_str()),
            "Java original run/use identity"
        );
        let shards = observation["shards"]
            .as_array()
            .ok_or_else(|| anyhow!("Java shards missing"))?;
        anyhow::ensure!(
            shards.len() >= 2,
            "Java proof requires at least two actual compiler shards"
        );
        for item in shards
            .iter()
            .chain(std::iter::once(&observation["aggregate"]))
        {
            let name = item["file"]
                .as_str()
                .ok_or_else(|| anyhow!("missing observed file"))?;
            anyhow::ensure!(
                Path::new(name).file_name().and_then(|name| name.to_str()) == Some(name),
                "observed file name"
            );
            let (length, sha) = proof_file_identity(&directory.join(name))?;
            anyhow::ensure!(
                item["byteLength"].as_u64() == Some(length)
                    && item["sha256"].as_str() == Some(&sha),
                "Java observed bytes changed"
            );
        }
        let aggregate = &observation["aggregate"];
        let kept: BTreeMap<_, _> = aggregate["documents"]
            .as_array()
            .ok_or_else(|| anyhow!("Java aggregate documents"))?
            .iter()
            .filter(|doc| doc["kept"] == true)
            .map(|doc| {
                (
                    doc["path"].as_str().unwrap().to_owned(),
                    doc["wireDigest"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        if kept != owners {
            continue;
        }
        anyhow::ensure!(
            aggregate["sharedWireDigest"] == compared["captures"][0]["sharedWireDigest"],
            "Java metadata/external wire mismatch"
        );
        for (owner, digest) in &owners {
            anyhow::ensure!(
                shards.iter().any(
                    |shard| shard["documents"].as_array().is_some_and(|docs| docs
                        .iter()
                        .any(|doc| doc["path"].as_str() == Some(owner)
                            && doc["wireDigest"].as_str() == Some(digest)))
                ),
                "Java stored owner has no original compiler shard: {owner}"
            );
        }
        matches.push(serde_json::json!({
            "runId": binding.run_id, "useId": observation["useId"],
            "compilerShards": shards.len(), "storedCaptures": 1,
            "storedArtifactHash": capture.artifact_hash, "owners": owners.len(),
            "aggregateSha256": aggregate["sha256"], "mismatches": 0,
        }));
    }
    anyhow::ensure!(
        matches.len() == 1,
        "Java requires one exact original aggregate observation, got {}",
        matches.len()
    );
    proof_write_json(&bundle.join("java-linkage.json"), &matches[0])
}

#[cfg(test)]
#[test]
#[ignore = "explicit private stored FULL selection required"]
fn compact_join_1663_pin_selected_full() {
    let binding = compact_join_pin_from_env().unwrap();
    proof_write_json(&proof_path("TRELLIS_1663_BINDING").unwrap(), &binding).unwrap();
}

#[cfg(test)]
#[test]
fn compact_join_1663_export_bindings() {
    use crate::model::IndexPin;
    assert!(checked_proof_path("workspace", None).is_err());
    assert!(checked_proof_path("workspace", Some("relative".into())).is_err());
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(
        checked_proof_path("workspace", Some(temp.path().as_os_str().to_owned())).unwrap(),
        temp.path()
    );
    let pin = IndexPin {
        index_generation: uuid::Uuid::new_v4(),
        index_revision: 9,
    };
    let text = format!("pin:v1:{}:9", pin.index_generation);
    assert_eq!(compact_proof_pin::parse(&text).unwrap(), pin);
    assert!(compact_proof_pin::parse(&text.replace(":9", ":09")).is_err());
    assert!(compact_proof_pin::parse("pin:v1:00000000-0000-0000-0000-000000000000:9").is_err());
    let binding = CompactProofBinding {
        workspace: temp.path().to_owned(),
        home: temp.path().join("private-home"),
        index_db: temp.path().join("wrong-index.db"),
        published_revision: pin,
        captured_pin: pin,
        published_native_revision: "native".into(),
        producer: "rust-analyzer".into(),
        run_id: "run".into(),
        request_id: "request".into(),
        batch_id: 1,
        descriptor_sha256: "a".repeat(64),
        captures: vec![CompactProofCapture {
            ordinal: 0,
            capture_id: 1,
            artifact_hash: "b".repeat(64),
            byte_length: 42,
        }],
    };
    let mut serialized = serde_json::to_value(&binding).unwrap();
    assert_eq!(serialized["publishedRevision"], text);
    assert_eq!(
        serde_json::from_value::<CompactProofBinding>(serialized.clone()).unwrap(),
        binding
    );
    serialized["currentHeadFallback"] = true.into();
    assert!(serde_json::from_value::<CompactProofBinding>(serialized).is_err());
    assert!(
        proof_store(&binding)
            .err()
            .unwrap()
            .to_string()
            .contains("explicit proof index")
    );
    assert!(
        !binding.index_db.exists(),
        "a rejected binding never activates or recreates an index"
    );
}

#[cfg(test)]
#[test]
#[ignore = "explicit private stored FULL selection required"]
fn compact_join_1663_export_selected_full() {
    compact_join_export_from_env().unwrap();
}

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
    for artifact in &descriptor.artifacts {
        let mut statement = conn.prepare(
            "SELECT c.canonical_bytes, c.fact_digest, c.proof_id, s.language FROM claims c \
             JOIN sources s ON s.ord=c.source_ord WHERE c.artifact=?1 \
             ORDER BY c.source_ord, c.canonical_bytes",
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

/// The staged `out_*` rows, read back as the publication the in-memory join would build:
/// the publisher's per-document rows, with provenance and references in their global contract
/// order (raw ID then evidence kind, and reference ID).
pub fn staged_publication(batch: &mut AdmittedBatch) -> Result<semantic::SemanticPublication> {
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
    crate::store::staging::publication::read_documents(conn, "", &producer, &mut |document| {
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
        Ok(())
    })?;
    publication.provenance.sort_by(|a, b| {
        let raw = |row: &semantic::Provenance| {
            row.derived_from
                .as_ref()
                .map(|derived| derived.provenance_id.clone())
        };
        (raw(a), a.evidence_kind).cmp(&(raw(b), b.evidence_kind))
    });
    publication.references.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(publication)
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
    let left = normalized_evidence(&delta_store.semantic_at(delta)?, producer, &delta_batch)?;
    let right = normalized_evidence(&full_store.semantic_at(full)?, producer, &full_batch)?;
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
    normalized_evidence(snapshot, producer, batch).map(drop)
}

/// One side's evidence of `producer`, each family's rows normalized and sorted.
fn normalized_evidence(
    snapshot: &crate::semantic_records::SemanticSnapshot,
    producer: &str,
    batch: &crate::store::SelectedBatchForTests,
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
