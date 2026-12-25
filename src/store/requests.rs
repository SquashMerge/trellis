//! Durable explicit indexing requests. Each operation has its own short-lived, protected connection.
use super::Store;
#[cfg(any(test, feature = "test-support"))]
use super::TestTerminalNotify;
use crate::{
    model::{IndexOptions, IndexPin, ReconcileOptions},
    semantic_batch::origin::GenerationOrigin,
    store::topology::{UseGuard, WriterSession},
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs,
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

mod failure;
pub(crate) use failure::TypedFailure;
pub(crate) use failure::recovery_blocked_reason;
pub use failure::split_error;

/// A single maintenance unit's existing-only queue admission. Unknown is a
/// priority signal: never begin (or commit) maintenance on uncertain queue data.
pub enum QueueProbeAdmission {
    AbsentVirgin(MaintenanceQueueProbe),
    Ready(MaintenanceQueueProbe),
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaintenanceQueueState {
    Clear,
    Pending,
    Unknown,
}

/// Keeps the protected SH use lock and one read-only SQLite connection alive
/// only until the current maintenance unit finishes. No SQLite read transaction
/// is held between checks; data_version is meaningful only on this connection.
pub struct MaintenanceQueueProbe {
    identity: Arc<super::topology::WorkspaceIdentity>,
    witness: Arc<Mutex<Option<(u64, u64)>>>,
    path: PathBuf,
    file: Option<Arc<fs::File>>,
    db: Option<super::ProtectedSqliteConnection>,
    _guard: UseGuard,
    inode: Option<(u64, u64)>,
    baseline: i64,
    initial_pending: bool,
}

impl QueueProbeAdmission {
    pub fn check(&self) -> MaintenanceQueueState {
        self.check_with_hook(|| {})
    }

    /// Deterministic contention fixture: runs after the first pathname and
    /// sidecar checks, before reading data_version. Never use a blocking hook
    /// in a live maintenance unit.
    #[doc(hidden)]
    pub fn check_with_hook(&self, after_first_guard: impl FnOnce()) -> MaintenanceQueueState {
        match self {
            Self::Unknown => MaintenanceQueueState::Unknown,
            Self::AbsentVirgin(probe) | Self::Ready(probe) => {
                probe.check_with_barrier(after_first_guard)
            }
        }
    }
}

impl MaintenanceQueueProbe {
    fn pathname_unchanged(&self) -> bool {
        if self.identity.verify_readonly().is_err() || self._guard.verify().is_err() {
            return false;
        }
        let named = match fs::symlink_metadata(&self.path) {
            Ok(named) => Some(named),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return false,
        };
        match (self.inode, named) {
            (None, None) => self.witness.lock().is_ok_and(|w| w.is_none()),
            (Some(inode), Some(named)) => {
                named.is_file()
                    && !named.file_type().is_symlink()
                    && (named.dev(), named.ino()) == inode
                    && self
                        .witness
                        .lock()
                        .is_ok_and(|w| w.is_none_or(|old| old == inode))
            }
            _ => false,
        }
    }

    pub fn check(&self) -> MaintenanceQueueState {
        self.check_with_barrier(|| {})
    }

    fn fence_unchanged(&self, db: Option<&rusqlite::Connection>, version: Option<i64>) -> bool {
        // Sample the second data_version BEFORE the last filesystem check:
        // an uncommitted writer can create a rollback journal while SQLite
        // reads a version that does not change until COMMIT.
        db.is_none_or(|db| {
            db.is_autocommit()
                && version.is_some_and(|version| queue_data_version(db) == Ok(version))
        }) && self
            .file
            .as_ref()
            .is_none_or(|file| queue_delete_header(file))
            && self.pathname_unchanged()
            && !queue_sidecar_exists(&self.path)
    }

    fn check_with_barrier(&self, after_first_guard: impl FnOnce()) -> MaintenanceQueueState {
        if !self.pathname_unchanged() || queue_sidecar_exists(&self.path) {
            return MaintenanceQueueState::Unknown;
        }
        let Some(db) = &self.db else {
            after_first_guard();
            return if self.fence_unchanged(None, None) {
                MaintenanceQueueState::Clear
            } else {
                MaintenanceQueueState::Unknown
            };
        };
        if !self
            .file
            .as_ref()
            .is_some_and(|file| queue_delete_header(file))
            || !db.is_autocommit()
        {
            return MaintenanceQueueState::Unknown;
        }
        after_first_guard();
        let Ok(version) = queue_data_version(db) else {
            return MaintenanceQueueState::Unknown;
        };
        if version == self.baseline {
            // An uncommitted rollback writer does not change data_version.
            // Check journal/identity/header/autocommit AFTER this read too,
            // then sample data_version once more before returning Clear.
            return if self.fence_unchanged(Some(db), Some(version)) {
                if self.initial_pending {
                    MaintenanceQueueState::Pending
                } else {
                    MaintenanceQueueState::Clear
                }
            } else {
                MaintenanceQueueState::Unknown
            };
        }
        let Ok(pending) = unfinished_exists(db) else {
            return MaintenanceQueueState::Unknown;
        };
        if !self.fence_unchanged(Some(db), Some(version)) {
            return MaintenanceQueueState::Unknown;
        }
        if pending {
            MaintenanceQueueState::Pending
        } else {
            MaintenanceQueueState::Clear
        }
    }
}

fn queue_sidecar_exists(path: &Path) -> bool {
    // A rollback journal may be hot or in use. SQLite can create WAL shared
    // memory files even when the main database is opened read-only; reject
    // any WAL/SHM BEFORE opening SQLite, not only after its first query.
    ["-journal", "-wal", "-shm"].into_iter().any(|suffix| {
        let sidecar = path.with_file_name(format!(
            "{}{}",
            path.file_name().unwrap().to_string_lossy(),
            suffix
        ));
        !matches!(fs::symlink_metadata(sidecar), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
    })
}

fn queue_delete_header(file: &fs::File) -> bool {
    let mut header = [0; 20];
    matches!(file.read_at(&mut header, 0), Ok(20))
        && &header[..16] == b"SQLite format 3\0"
        && header[18] == 1
        && header[19] == 1
}

fn queue_data_version(db: &rusqlite::Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "data_version", |row| row.get(0))
}

fn unfinished_exists(db: &rusqlite::Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM requests INDEXED BY requests_state_seq WHERE state IN ('queued','running') LIMIT 1)",
        [],
        |row| row.get(0),
    )
}

const V1_SCHEMA: &str = "CREATE TABLE requests (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, root_device TEXT NOT NULL, root_inode TEXT NOT NULL, options_json TEXT NOT NULL, expected_generation TEXT, expected_revision INTEGER, state TEXT NOT NULL CHECK(state IN ('queued','running','done','failed')), claim_incarnation TEXT, result_generation TEXT, result_revision INTEGER, error_code TEXT, submitted_at TEXT NOT NULL, started_at TEXT, finished_at TEXT, CHECK ((expected_generation IS NULL) = (expected_revision IS NULL)), CHECK ((result_generation IS NULL) = (result_revision IS NULL)), CHECK ((state='queued' AND claim_incarnation IS NULL AND started_at IS NULL AND finished_at IS NULL AND result_generation IS NULL AND error_code IS NULL) OR (state='running' AND claim_incarnation IS NOT NULL AND started_at IS NOT NULL AND finished_at IS NULL AND result_generation IS NULL AND error_code IS NULL) OR (state='done' AND claim_incarnation IS NOT NULL AND started_at IS NOT NULL AND finished_at IS NOT NULL AND result_generation IS NOT NULL AND error_code IS NULL) OR (state='failed' AND claim_incarnation IS NOT NULL AND started_at IS NOT NULL AND finished_at IS NOT NULL AND result_generation IS NULL AND error_code IS NOT NULL))); CREATE INDEX requests_state_seq ON requests(state,seq); CREATE INDEX requests_root_state_seq ON requests(root_device,root_inode,state,seq); CREATE TABLE queue_identity (singleton INTEGER PRIMARY KEY CHECK(singleton=1), root_spelling TEXT NOT NULL, root_key TEXT NOT NULL); PRAGMA user_version=1";
const SCHEMA: &str = "CREATE TABLE requests (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, root_device TEXT NOT NULL, root_inode TEXT NOT NULL, options_json TEXT NOT NULL, request_kind TEXT NOT NULL CHECK(request_kind IN ('index','semanticImport')), expected_generation TEXT, expected_revision INTEGER, state TEXT NOT NULL CHECK(state IN ('queued','running','done','failed')), claim_incarnation TEXT, result_generation TEXT, result_revision INTEGER, error_code TEXT, submitted_at TEXT NOT NULL, started_at TEXT, finished_at TEXT, CHECK ((expected_generation IS NULL) = (expected_revision IS NULL)), CHECK ((result_generation IS NULL) = (result_revision IS NULL)), CHECK ((state='queued' AND claim_incarnation IS NULL AND started_at IS NULL AND finished_at IS NULL AND result_generation IS NULL AND error_code IS NULL) OR (state='running' AND claim_incarnation IS NOT NULL AND started_at IS NOT NULL AND finished_at IS NULL AND result_generation IS NULL AND error_code IS NULL) OR (state='done' AND claim_incarnation IS NOT NULL AND started_at IS NOT NULL AND finished_at IS NOT NULL AND result_generation IS NOT NULL AND error_code IS NULL) OR (state='failed' AND claim_incarnation IS NOT NULL AND started_at IS NOT NULL AND finished_at IS NOT NULL AND result_generation IS NULL AND error_code IS NOT NULL))); CREATE INDEX requests_state_seq ON requests(state,seq); CREATE INDEX requests_root_state_seq ON requests(root_device,root_inode,state,seq); CREATE TABLE queue_identity (singleton INTEGER PRIMARY KEY CHECK(singleton=1), root_spelling TEXT NOT NULL, root_key TEXT NOT NULL); PRAGMA user_version=2";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct V1ReconcileOptions {
    version: u8,
    max_file_bytes: u64,
    scip_path: Option<String>,
    manifest_path: Option<String>,
}

fn migrate_v1_queue(db: &mut Connection) -> Result<()> {
    let tx = super::storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
    let version: i64 =
        super::storage_result(tx.pragma_query_value(None, "user_version", |r| r.get(0)))?;
    if version != 1 {
        return Ok(());
    }
    let actual: Vec<(String, String, String, Option<String>)> = tx
        .prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(V1_SCHEMA)?;
    let canonical: Vec<(String, String, String, Option<String>)> = expected
        .prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    ensure!(actual == canonical, "incompatible_queue: v1 schema");
    let mut stmt = tx.prepare("SELECT seq,id,root_device,root_inode,options_json,expected_generation,expected_revision,state,claim_incarnation,result_generation,result_revision,error_code,submitted_at,started_at,finished_at FROM requests ORDER BY seq")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<i64>>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, Option<String>>(13)?,
                r.get::<_, Option<String>>(14)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let mut converted = Vec::with_capacity(rows.len());
    for (
        seq,
        id,
        device,
        inode,
        options,
        eg,
        er,
        state,
        claim,
        rg,
        rr,
        error,
        submitted,
        started,
        finished,
    ) in rows
    {
        ensure!(
            seq > 0 && Uuid::parse_str(&id).is_ok(),
            "incompatible_queue: v1 row identity"
        );
        let old: V1ReconcileOptions = serde_json::from_str(&options)
            .map_err(|_| anyhow::anyhow!("incompatible_queue: v1 options"))?;
        ensure!(
            old.version == 1
                && (1..=16_777_216).contains(&old.max_file_bytes)
                && options.len() <= 4096,
            "incompatible_queue: v1 options"
        );
        for path in [old.scip_path.as_deref(), old.manifest_path.as_deref()]
            .into_iter()
            .flatten()
        {
            ensure!(
                Path::new(path).is_absolute(),
                "incompatible_queue: v1 optional input identity"
            );
        }
        ensure!(
            (eg.is_none() == er.is_none()) && (rg.is_none() == rr.is_none()),
            "incompatible_queue: v1 pin"
        );
        for (generation, revision) in [(&eg, er), (&rg, rr)] {
            if let Some(generation) = generation {
                ensure!(
                    Uuid::parse_str(generation).is_ok() && revision.is_some_and(|n| n >= 0),
                    "incompatible_queue: v1 pin"
                );
            }
        }
        ensure!(
            match state.as_str() {
                "queued" =>
                    claim.is_none()
                        && started.is_none()
                        && finished.is_none()
                        && rg.is_none()
                        && error.is_none(),
                "running" =>
                    claim.is_some()
                        && started.is_some()
                        && finished.is_none()
                        && rg.is_none()
                        && error.is_none(),
                "done" =>
                    claim.is_some()
                        && started.is_some()
                        && finished.is_some()
                        && rg.is_some()
                        && error.is_none(),
                "failed" =>
                    claim.is_some()
                        && started.is_some()
                        && finished.is_some()
                        && rg.is_none()
                        && error.is_some(),
                _ => false,
            },
            "incompatible_queue: v1 state"
        );
        let native = serde_json::to_string(&ReconcileOptions {
            version: 2,
            max_file_bytes: old.max_file_bytes,
        })?;
        converted.push((
            seq, id, device, inode, native, eg, er, state, claim, rg, rr, error, submitted,
            started, finished,
        ));
    }
    tx.execute_batch("ALTER TABLE requests RENAME TO requests_v1; DROP INDEX requests_state_seq; DROP INDEX requests_root_state_seq;")?;
    let definition = SCHEMA
        .split("; CREATE TABLE queue_identity")
        .next()
        .ok_or_else(|| anyhow::anyhow!("invalid queue schema"))?;
    tx.execute_batch(definition)?;
    for (
        seq,
        id,
        device,
        inode,
        options,
        eg,
        er,
        state,
        claim,
        rg,
        rr,
        error,
        submitted,
        started,
        finished,
    ) in converted
    {
        tx.execute("INSERT INTO requests(seq,id,root_device,root_inode,options_json,request_kind,expected_generation,expected_revision,state,claim_incarnation,result_generation,result_revision,error_code,submitted_at,started_at,finished_at) VALUES (?1,?2,?3,?4,?5,'index',?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)", params![seq,id,device,inode,options,eg,er,state,claim,rg,rr,error,submitted,started,finished])?;
    }
    tx.execute_batch("DROP TABLE requests_v1; PRAGMA user_version=2")?;
    tx.commit()?;
    Ok(())
}

/// GC must not turn the queue's version pragma into permission to unlink an
/// unknown schema. Compare every object, including SQLite-generated indexes.
pub(crate) fn validate_gc_queue(db: &Connection, spelling: &str, key: &str) -> Result<()> {
    type SchemaObject = (String, String, String, Option<String>);
    fn objects(db: &Connection) -> Result<Vec<SchemaObject>> {
        Ok(db
            .prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name")?
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(SCHEMA)?;
    ensure!(
        objects(db)? == objects(&expected)?,
        "incompatible_queue: unknown GC schema"
    );
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(version == 2, "incompatible_queue: GC schema version");
    let count: i64 = db.query_row("SELECT count(*) FROM queue_identity", [], |row| row.get(0))?;
    ensure!(count == 1, "incompatible_queue: GC identity cardinality");
    let identity: (String, String) = db.query_row(
        "SELECT root_spelling,root_key FROM queue_identity WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    ensure!(
        identity == (spelling.to_owned(), key.to_owned()),
        "incompatible_queue: GC identity"
    );
    let integrity: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    ensure!(integrity == "ok", "incompatible_queue: GC integrity");
    Ok(())
}

#[derive(Clone, Debug, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SemanticImportOptions {
    pub version: u8,
    pub descriptor: String,
    pub descriptor_sha256: String,
}

/// The persisted options of a Trellis-written import. Only
/// `Store::enqueue_generated_semantic_import` writes this shape, so an external caller can
/// neither name a generation nor reach the generated input root.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GeneratedImportOptions {
    pub version: u8,
    pub descriptor: String,
    pub descriptor_sha256: String,
    pub origin: GenerationOrigin,
    pub generation_id: String,
}

/// A queued semantic import: submitted by the external operation or written by Trellis.
#[derive(Clone, Debug)]
pub enum SemanticImportJob {
    External(SemanticImportOptions),
    Generated(GeneratedImportOptions),
}

impl SemanticImportJob {
    pub fn descriptor(&self) -> &str {
        match self {
            Self::External(options) => &options.descriptor,
            Self::Generated(options) => &options.descriptor,
        }
    }

    pub fn descriptor_sha256(&self) -> &str {
        match self {
            Self::External(options) => &options.descriptor_sha256,
            Self::Generated(options) => &options.descriptor_sha256,
        }
    }
}

/// Test-support fault: report an error after a generated import's COMMIT and before its
/// wake, as a lost COMMIT acknowledgement does (#629).
#[cfg(all(feature = "test-support", unix))]
fn generated_after_commit_fault() -> Result<()> {
    const VARIABLE: &str = "TRELLIS_TEST_PRODUCER_FAIL_AFTER_ENQUEUE_COMMIT";
    ensure!(
        std::env::var_os(VARIABLE).is_none(),
        "storage_busy: injected {VARIABLE}"
    );
    Ok(())
}

#[cfg(not(all(feature = "test-support", unix)))]
fn generated_after_commit_fault() -> Result<()> {
    Ok(())
}

fn lowercase_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn generation_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Upper bound on the encoded options of one queued request, semantic or native.
pub const MAX_SEMANTIC_OPTIONS_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestKind {
    Index,
    SemanticImport,
}
impl RequestKind {
    fn from_db(value: &str) -> rusqlite::Result<Self> {
        match value {
            "index" => Ok(Self::Index),
            "semanticImport" => Ok(Self::SemanticImport),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    #[serde(skip)]
    pub seq: i64,
    pub id: String,
    #[serde(skip)]
    pub request_kind: RequestKind,
    pub state: String,
    #[serde(skip)]
    pub root_device: String,
    #[serde(skip)]
    pub root_inode: String,
    #[serde(skip)]
    pub options_json: String,
    #[serde(skip)]
    pub expected: Option<IndexPin>,
    #[serde(skip)]
    pub claim_incarnation: Option<String>,
    pub revision: Option<IndexPin>,
    pub error_code: Option<String>,
    pub submitted_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CompletionOutcome {
    Done(IndexPin),
    /// The stored terminal error: a bare code, or `<code>: <reason>` from a closed set.
    Failed(String),
}

impl CompletionOutcome {
    fn from_result(kind: RequestKind, result: Result<IndexPin>) -> Result<Self> {
        Ok(match result {
            Ok(pin) => Self::Done(pin),
            Err(error) if super::nonterminal_storage_busy(&error) => return Err(error),
            Err(error) if error.to_string().starts_with("revision conflict") => {
                Self::Failed("revision_conflict".to_owned())
            }
            Err(error) => {
                // A terminal row retains only a typed code and a reason from a closed set.
                // The full cause of a classified failure always reaches the process's log
                // (#1603), without letting a broken stderr change the terminal outcome. A
                // revision conflict (above) and the bulk `root_changed` and
                // `recovery_blocked` settlements carry no further cause and write no line.
                {
                    use std::io::Write;
                    let _ = writeln!(std::io::stderr(), "index-phase request_failure={error:#}");
                }
                Self::Failed(stored_failure(kind, &error))
            }
        })
    }
    fn matches_terminal(&self, row: &Request) -> bool {
        match self {
            Self::Done(pin) => {
                row.state == "done" && row.revision == Some(*pin) && row.error_code.is_none()
            }
            Self::Failed(code) => {
                row.state == "failed"
                    && row.error_code.as_deref() == Some(code.as_str())
                    && row.revision.is_none()
            }
        }
    }
}
/// The terminal error a failed request's row records: its typed code and closed-set reason.
pub(crate) fn stored_failure(kind: RequestKind, error: &anyhow::Error) -> String {
    let (code, reason) = failure::classify(kind, error);
    if reason == failure::NO_REASON {
        code.to_owned()
    } else {
        format!("{code}: {reason}")
    }
}
/// The typed code a failed request's terminal row records, without its reason (#1442).
pub(crate) fn failure_code(kind: RequestKind, error: &anyhow::Error) -> &'static str {
    if error.to_string().starts_with("revision conflict") {
        return "revision_conflict";
    }
    failure::classify(kind, error).0
}
#[derive(Clone, Debug)]
pub(crate) struct PendingCompletion {
    request: Request,
    outcome: CompletionOutcome,
    incarnation: String,
}

impl Request {
    pub fn semantic_options(&self) -> Result<SemanticImportOptions> {
        ensure!(
            self.request_kind == RequestKind::SemanticImport,
            "invalid request kind for semantic import"
        );
        ensure!(
            self.options_json.len() <= MAX_SEMANTIC_OPTIONS_BYTES,
            "invalid_request: invalid request options length"
        );
        let options: SemanticImportOptions = serde_json::from_str(&self.options_json)
            .map_err(|_| anyhow::anyhow!("invalid_request: semantic import options"))?;
        ensure!(
            options.version == 2,
            "invalid_request: semantic import options"
        );
        Ok(options)
    }

    /// The semantic job of this request: the external options type first, then the generated
    /// one. Both are closed, so a row of one shape never parses as the other.
    pub fn semantic_job(&self) -> Result<SemanticImportJob> {
        match self.semantic_options() {
            Ok(options) => Ok(SemanticImportJob::External(options)),
            Err(error) => {
                if self.request_kind != RequestKind::SemanticImport
                    || self.options_json.len() > MAX_SEMANTIC_OPTIONS_BYTES
                {
                    return Err(error);
                }
                let options: GeneratedImportOptions = serde_json::from_str(&self.options_json)
                    .map_err(|_| anyhow::anyhow!("invalid_request: semantic import options"))?;
                ensure!(
                    options.version == 2 && generation_id(&options.generation_id),
                    "invalid_request: semantic import options"
                );
                Ok(SemanticImportJob::Generated(options))
            }
        }
    }

    pub fn options(&self, root: &Path) -> Result<IndexOptions> {
        ensure!(
            self.request_kind == RequestKind::Index,
            "invalid request kind for native index"
        );
        ensure!(
            self.options_json.len() <= 4096,
            "invalid request options length"
        );
        let value: ReconcileOptions = serde_json::from_str(&self.options_json)?;
        ensure!(
            value.version == 2 && (1..=16_777_216).contains(&value.max_file_bytes),
            "invalid request options"
        );
        let mut options = IndexOptions::new(root.to_owned());
        options.max_file_bytes = value.max_file_bytes;
        Ok(options)
    }
}
fn now() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}
fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Request> {
    let generation: Option<String> = row.get(6)?;
    let revision: Option<i64> = row.get(7)?;
    let result_generation: Option<String> = row.get(10)?;
    let result_revision: Option<i64> = row.get(11)?;
    let pin = |generation: Option<String>,
               revision: Option<i64>|
     -> rusqlite::Result<Option<IndexPin>> {
        match (generation, revision) {
            (None, None) => Ok(None),
            (Some(g), Some(r)) if r >= 0 => Ok(Some(IndexPin {
                index_generation: Uuid::parse_str(&g).map_err(|_| rusqlite::Error::InvalidQuery)?,
                index_revision: r as u64,
            })),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    };
    let request = Request {
        seq: row.get(0)?,
        id: row.get(1)?,
        root_device: row.get(2)?,
        root_inode: row.get(3)?,
        options_json: row.get(4)?,
        request_kind: RequestKind::from_db(&row.get::<_, String>(5)?)?,
        expected: pin(generation, revision)?,
        state: row.get(8)?,
        claim_incarnation: row.get(9)?,
        revision: pin(result_generation, result_revision)?,
        error_code: row.get(12)?,
        submitted_at: row.get(13)?,
        started_at: row.get(14)?,
        finished_at: row.get(15)?,
    };
    if Uuid::parse_str(&request.id).is_err()
        || !matches!(
            request.state.as_str(),
            "queued" | "running" | "done" | "failed"
        )
        || request.options_json.len() > 4096
        || request.seq < 1
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(request)
}
const COLUMNS: &str = "seq,id,root_device,root_inode,options_json,request_kind,expected_generation,expected_revision,state,claim_incarnation,result_generation,result_revision,error_code,submitted_at,started_at,finished_at";
// The protected opener has legacy raw SQLite calls. Convert only an exact
// SQLite lock conflict when this settlement path invokes it.
fn settlement_open_error(error: anyhow::Error) -> anyhow::Error {
    if error.chain().any(|cause| matches!(cause.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(info, _))
            if matches!(info.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))) {
        super::SqliteContention(()).into()
    } else {
        error
    }
}

fn attest_prior_root_rows(db: &Connection, seen: &[Request]) -> Result<bool> {
    for prior in seen {
        let row = super::storage_result(
            db.query_row(
                &format!("SELECT {COLUMNS} FROM requests WHERE seq=?1"),
                [prior.seq],
                read,
            )
            .optional(),
        )?;
        if !row.is_some_and(|row| {
            row.id == prior.id
                && row.seq == prior.seq
                && row.root_device == prior.root_device
                && row.root_inode == prior.root_inode
                && row.state == "failed"
                && row.error_code.as_deref() == Some("root_changed")
                && row.started_at.is_some()
                && row.finished_at.is_some()
        }) {
            return Ok(false);
        }
    }
    Ok(true)
}

// Verify both the exact rows seen before COMMIT and the absence of a later
// accepted foreign-root row. A terminal row must keep its original ID/seq/root.
fn attest_foreign_root_settlement(
    db: &Connection,
    affected: &[Request],
    incarnation: &str,
    device: &str,
    inode: &str,
) -> Result<bool> {
    for prior in affected {
        let row = super::storage_result(
            db.query_row(
                &format!("SELECT {COLUMNS} FROM requests WHERE seq=?1"),
                [prior.seq],
                read,
            )
            .optional(),
        )?;
        if !row.is_some_and(|row| {
            row.id == prior.id
                && row.seq == prior.seq
                && row.root_device == prior.root_device
                && row.root_inode == prior.root_inode
                && row.state == "failed"
                && row.error_code.as_deref() == Some("root_changed")
                && row.claim_incarnation.as_deref() == Some(incarnation)
                && row.started_at.is_some()
                && row.finished_at.is_some()
        }) {
            return Ok(false);
        }
    }
    let foreign: bool = super::storage_result(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM requests WHERE state IN ('queued','running') AND (root_device<>?1 OR root_inode<>?2))",
        params![device, inode],
        |row| row.get(0),
    ))?;
    Ok(!foreign)
}
/// A normal error or unwind discards the private stage after its SQLite and
/// raw file handles have closed. Process death may leave a harmless sibling.
struct QueueBootstrapStage {
    path: PathBuf,
    published: bool,
}
impl Drop for QueueBootstrapStage {
    fn drop(&mut self) {
        if !self.published {
            for path in [
                self.path.with_file_name(format!(
                    "{}-journal",
                    self.path.file_name().unwrap().to_string_lossy()
                )),
                self.path.with_file_name(format!(
                    "{}-wal",
                    self.path.file_name().unwrap().to_string_lossy()
                )),
                self.path.with_file_name(format!(
                    "{}-shm",
                    self.path.file_name().unwrap().to_string_lossy()
                )),
                self.path.clone(),
            ] {
                let _ = fs::remove_file(path);
            }
        }
    }
}
impl Store {
    #[cfg(test)]
    pub(crate) fn set_queue_select_hook(&self, hook: impl FnOnce() + Send + 'static) {
        self.test_queue_select_hook.set(hook);
    }
    #[cfg(test)]
    pub(crate) fn set_exclusive_recovery_hook(&self, hook: impl FnOnce() + Send + 'static) {
        self.test_exclusive_recovery_hook.set(hook);
    }
    pub fn request_db_path(&self) -> std::path::PathBuf {
        self.roots.requests_db(&self.identity)
    }
    /// Only loss of the whole index directory permits closing without a queue read.
    pub(crate) fn index_directory_missing(&self) -> Result<bool> {
        match fs::symlink_metadata(self.roots.index_dir(&self.identity)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error.into()),
            Ok(_) => Ok(false),
        }
    }
    /// Admit only an existing, known-clean queue for one short maintenance
    /// unit. Never create the queue, recover its journal, wait three seconds,
    /// run quick_check, or acquire a SQLite writer lock.
    pub fn open_maintenance_queue_probe(&self) -> Result<QueueProbeAdmission> {
        Ok(self
            .try_open_maintenance_queue_probe()
            .unwrap_or(QueueProbeAdmission::Unknown))
    }

    fn try_open_maintenance_queue_probe(&self) -> Result<QueueProbeAdmission> {
        self.identity.verify_readonly()?;
        let guard = self.roots.index_use_existing_readonly(&self.identity)?;
        let path = self.request_db_path();
        let probe = |file, db, inode, baseline, initial_pending| MaintenanceQueueProbe {
            identity: self.identity.clone(),
            witness: self.request_file_witness.clone(),
            path: path.clone(),
            file,
            _guard: guard,
            db,
            inode,
            baseline,
            initial_pending,
        };
        // Even an absent main pathname does not make orphan sidecars benign.
        ensure!(!queue_sidecar_exists(&path), "storage_busy: queue sidecar");
        let named = match fs::symlink_metadata(&path) {
            Ok(named) => named,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                ensure!(
                    self.request_file_witness.lock().unwrap().is_none(),
                    "incompatible_queue: previously observed requests.db disappeared"
                );
                let empty = probe(None, None, None, 0, false);
                return Ok(if empty.pathname_unchanged() {
                    QueueProbeAdmission::AbsentVirgin(empty)
                } else {
                    QueueProbeAdmission::Unknown
                });
            }
            Err(err) => return Err(err.into()),
        };
        ensure!(
            named.is_file()
                && !named.file_type().is_symlink()
                && named.uid() == unsafe { libc::geteuid() }
                && named.mode() & 0o777 == 0o600
                && named.nlink() == 1,
            "unsafe requests.db"
        );
        let inode = (named.dev(), named.ino());
        ensure!(
            self.request_file_witness
                .lock()
                .unwrap()
                .is_none_or(|old| old == inode),
            "incompatible_queue: requests.db inode replaced"
        );
        ensure!(!queue_sidecar_exists(&path), "storage_busy: queue sidecar");
        // Register a process-lifetime witness before SQLite opens. Never close
        // another descriptor on an inode while a SQLite connection may hold
        // POSIX record locks on it.
        let file = super::retained_sqlite_file(&path, false, false, true)?;
        let held = file.metadata()?;
        ensure!(
            (held.dev(), held.ino()) == inode,
            "unsafe requests.db changed"
        );
        ensure!(
            queue_delete_header(&file),
            "storage_busy: queue journal format"
        );
        ensure!(!queue_sidecar_exists(&path), "storage_busy: queue sidecar");
        let db = super::protected_sqlite_open(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::ZERO)?;
        ensure!(db.is_autocommit(), "storage_busy: queue snapshot active");
        let journal_mode: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        ensure!(
            journal_mode == "delete",
            "storage_busy: queue journal format"
        );
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(version == 2, "storage_busy: unknown or virgin queue schema");
        let queue_identity: (String, String) = db.query_row(
            "SELECT root_spelling,root_key FROM queue_identity WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        ensure!(
            queue_identity == (self.workspace_root.clone(), self.identity.root_key.clone()),
            "root_key_collision: requests.db belongs to different root"
        );
        let baseline = queue_data_version(&db)?;
        let pending = unfinished_exists(&db)?;
        ensure!(
            baseline == queue_data_version(&db)?,
            "storage_busy: queue changed during maintenance admission"
        );
        let opened = probe(Some(file), Some(db), Some(inode), baseline, pending);
        if !opened.pathname_unchanged()
            || queue_sidecar_exists(&path)
            || !opened
                .file
                .as_ref()
                .is_some_and(|file| queue_delete_header(file))
        {
            return Ok(QueueProbeAdmission::Unknown);
        }
        Ok(QueueProbeAdmission::Ready(opened))
    }
    /// Prepare a virgin queue before exposing a new checkout runtime to
    /// selected reads. Otherwise repeated cold status reads can hold SH while
    /// mandatory startup reconciliation tries to publish the queue under EX.
    pub(crate) fn prepare_virgin_queue_before_activation(&self) -> Result<()> {
        self.identity.verify()?;
        let path = self.request_db_path();
        match fs::symlink_metadata(&path) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // Existing queues and prior heads retain the ordinary startup reconciliation settlement
        // path, so validated prior-head reads remain available during startup reconciliation.
        if !self.is_ready_disposition() || self.index_baseline()?.index_revision != 0 {
            return Ok(());
        }
        ensure!(
            self.request_file_witness.lock().unwrap().is_none(),
            "incompatible_queue: previously observed requests.db disappeared"
        );
        // A sidecar without its main queue is not a virgin queue.
        ensure!(
            !queue_sidecar_exists(&path),
            "incompatible_queue: missing requests.db has sidecars"
        );
        // request_connection itself drops SH before the nonblocking EX stage,
        // then validates v1 and syncs both directories on the reopened inode.
        let (guard, db) = self.request_connection()?;
        drop(db);
        drop(guard);
        Ok(())
    }

    /// Publish only a complete queue. The index-use EX guard excludes GC and
    /// every normal queue opener until the directory entry is durable.
    fn bootstrap_missing_queue(
        &self,
        #[cfg(test)] before_publish: impl FnOnce(&Path) -> Result<()>,
        #[cfg(test)] after_publish: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;

        self.identity.verify()?;
        ensure!(
            self.is_ready_disposition(),
            "incompatible_queue: missing queue outside Ready startup"
        );
        let exclusive = self.index_use_exclusive()?;
        exclusive.verify()?;
        self.identity.verify()?;
        let path = self.request_db_path();
        ensure!(
            self.request_file_witness.lock().unwrap().is_none(),
            "incompatible_queue: previously observed requests.db disappeared"
        );
        // A concurrent initializer may have published while we waited for EX.
        match fs::symlink_metadata(&path) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let parent = path.parent().expect("queue has a parent directory");
        // A crash orphan must not become an unknown entry in the candidate
        // index directory: GC admits only index.db and requests.db there.
        let stage = parent
            .parent()
            .expect("index has a parent directory")
            .join(format!(
                ".requests-{}-{}.stage",
                self.identity.root_key,
                Uuid::new_v4()
            ));
        let mut cleanup = QueueBootstrapStage {
            path: stage.clone(),
            published: false,
        };
        let staged_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&stage)?;
        // This private staging path is intentionally NOT registered in the
        // process-wide SQLite witness table. Close SQLite before syncing, then
        // close this separate raw FD before the inode becomes requests.db.
        {
            let mut db = Connection::open_with_flags(
                &stage,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            db.busy_timeout(std::time::Duration::from_secs(3))?;
            db.execute_batch(
                "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON",
            )?;
            let tx = super::storage_result(
                db.transaction_with_behavior(TransactionBehavior::Immediate),
            )?;
            super::storage_result(tx.execute_batch(SCHEMA))?;
            super::storage_result(tx.execute(
                "INSERT INTO queue_identity VALUES (1,?1,?2)",
                params![self.workspace_root, self.identity.root_key],
            ))?;
            super::storage_result(tx.commit())?;
        }
        staged_file.sync_all()?;
        drop(staged_file);
        #[cfg(test)]
        before_publish(&stage)?;
        exclusive.verify()?;
        self.identity.verify()?;
        ensure!(
            self.is_ready_disposition(),
            "incompatible_queue: queue startup changed"
        );
        ensure!(
            self.request_file_witness.lock().unwrap().is_none(),
            "incompatible_queue: previously observed requests.db disappeared"
        );
        // rename is safe without a no-clobber primitive because all Trellis
        // publishers and readers take this same index-use lock (T00).
        match fs::symlink_metadata(&path) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(
            !queue_sidecar_exists(&stage),
            "storage_busy: staged queue sidecar"
        );
        fs::rename(&stage, &path)?;
        cleanup.published = true;
        // Cross-directory publication must persist removal from the sibling
        // stage directory as well as insertion into the candidate directory.
        fs::File::open(stage.parent().expect("stage has a parent directory"))?.sync_all()?;
        #[cfg(test)]
        after_publish(&path)?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn request_connection(&self) -> Result<(UseGuard, super::ProtectedSqliteConnection)> {
        // A replacement-root caller must never recreate a missing queue
        // that might contain accepted old-root IDs.
        self.request_connection_for_root_loss(false, self.is_root_replaced())
    }
    /// Read an already-admitted queue without creating requests.db or its schema.
    /// A vanished queue we previously observed is not equivalent to a virgin Ready index.
    fn existing_request_connection(
        &self,
    ) -> Result<Option<(UseGuard, super::ProtectedSqliteConnection)>> {
        match self.request_connection_for_root_loss(false, true) {
            Ok(pair) => Ok(Some(pair)),
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
            {
                // The NotFound may be the root's own, lost under the open: that
                // is the root's change, never a vanished queue (#131).
                self.identity.verify()?;
                ensure!(
                    self.request_file_witness.lock().unwrap().is_none(),
                    "incompatible_queue: previously observed requests.db disappeared"
                );
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
    /// Pause a queue read after the first root check and before acquiring SH.
    /// The next protected check must reject a root replacement in that gap.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_after_queue_root_verify_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.test_queue_after_root_verify_hook.set(hook);
    }

    fn request_connection_for_root_loss(
        &self,
        old_root: bool,
        existing_only: bool,
    ) -> Result<(UseGuard, super::ProtectedSqliteConnection)> {
        // Root-loss paths keep their existing queue admission barriers.
        #[cfg(test)]
        self.test_queue_before_shared_hook.run();
        if !old_root {
            self.identity.verify()?;
            #[cfg(feature = "test-support")]
            self.test_queue_after_root_verify_hook.run();
        }
        let guard = if old_root {
            self.roots.index_use_existing_without_root(&self.identity)?
        } else {
            // Activation provisions the index directory. Queue admission must
            // not recreate one purged after the worker's boundary check.
            self.roots.index_use_existing(&self.identity)?
        };
        // A root change while acquiring SH must win over a missing queue.
        // Once SH is held, GC cannot unlink this queue before the read ends.
        if !old_root {
            self.identity.verify()?;
        }
        // A waiter may have obtained SH only after the EX replacement
        // published: check the same atomic state while protected, before RW
        // open/create or SQLite journal recovery.
        let path = self.request_db_path();
        // Never create the public inode before schema and identity are durable.
        // Drop SH before taking EX: upgrading a live use guard can deadlock.
        if !old_root && !existing_only {
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    drop(guard);
                    #[cfg(test)]
                    self.bootstrap_missing_queue(|_| Ok(()), |_| Ok(()))?;
                    #[cfg(not(test))]
                    self.bootstrap_missing_queue()?;
                    return self
                        .request_connection_for_root_loss(old_root, true)
                        .or_else(|error| {
                            if error
                                .downcast_ref::<std::io::Error>()
                                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
                            {
                                self.identity.verify()?;
                                anyhow::bail!(
                                    "incompatible_queue: published requests.db disappeared"
                                )
                            } else {
                                Err(error)
                            }
                        });
                }
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
        }
        // The protected directory and file must remain private, regular and tied to the pathname.
        let file = super::retained_sqlite_file(&path, true, false, false)?;
        let metadata = file.metadata()?;
        let named = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file()
                && !named.file_type().is_symlink()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o777 == 0o600
                && metadata.nlink() == 1
                && (metadata.dev(), metadata.ino()) == (named.dev(), named.ino()),
            "unsafe requests.db"
        );
        // Only the local Arc is released. The process-wide check handle must
        // remain open while any SQLite connection may hold fcntl locks.
        drop(file);
        let mut db = super::protected_sqlite_open(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON")?;
        // The public queue inode is published only after its complete staged
        // transaction commits. Existing-only and normal callers open it under
        // SH for hot-journal recovery, then migrate v1 atomically and validate identity and integrity
        // before interpreting any row; no bootstrap mutates a public v0 inode.
        let version: i64 =
            super::storage_result(db.pragma_query_value(None, "user_version", |r| r.get(0)))?;
        // Even an empty v0 inode may be an accidentally truncated accepted
        // queue. No caller, including a verified writer, can recover it safely.
        ensure!(
            matches!(version, 1 | 2),
            "incompatible_queue: schema version"
        );
        let identity: (String, String) = db.query_row(
            "SELECT root_spelling,root_key FROM queue_identity WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(
            identity == (self.workspace_root.clone(), self.identity.root_key.clone()),
            "root_key_collision: requests.db belongs to different root"
        );
        let check: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        ensure!(check == "ok", "incompatible_queue: integrity check failed");
        if version == 1 {
            migrate_v1_queue(&mut db).map_err(settlement_open_error)?;
        }
        // Retain an in-process inode witness across all Store clones. A fresh
        // process relies on the durable queue singleton, not a guessed inode.
        let current = fs::symlink_metadata(&path)?;
        ensure!(
            current.is_file()
                && !current.file_type().is_symlink()
                && (current.dev(), current.ino()) == (metadata.dev(), metadata.ino()),
            "unsafe requests.db changed during open"
        );
        let mut witness = self.request_file_witness.lock().unwrap();
        let current_inode = (current.dev(), current.ino());
        ensure!(
            witness.is_none_or(|prior| prior == current_inode),
            "incompatible_queue: requests.db inode replaced"
        );
        // A cross-directory rename may have succeeded while either source
        // or destination sync failed. Persist both directories before the
        // first ACK in this process. SH excludes candidate GC throughout.
        if witness.is_none() {
            let parent = path.parent().expect("queue has a parent directory");
            fs::File::open(parent.parent().expect("index has a parent directory"))?.sync_all()?;
            fs::File::open(parent)?.sync_all()?;
            guard.verify()?;
            let after_sync = fs::symlink_metadata(&path)?;
            ensure!(
                after_sync.is_file()
                    && !after_sync.file_type().is_symlink()
                    && (after_sync.dev(), after_sync.ino()) == current_inode,
                "unsafe requests.db changed during directory sync"
            );
        }
        *witness = Some(current_inode);
        drop(witness);
        if !old_root {
            self.identity.verify()?;
        }
        guard.verify()?;
        Ok((guard, db))
    }
    fn request_connection_for_enqueue_until(
        &self,
        deadline: Instant,
    ) -> Result<(UseGuard, super::ProtectedSqliteConnection)> {
        loop {
            match self.request_connection() {
                Ok(pair) => return Ok(pair),
                Err(error)
                    if error.is::<super::topology::StorageBusy>()
                        || matches!(error.downcast_ref::<rusqlite::Error>(),
                            Some(rusqlite::Error::SqliteFailure(info, _))
                                if matches!(info.code,
                                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)) =>
                {
                    if Instant::now() >= deadline {
                        return Err(super::topology::StorageBusy.into());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub fn enqueue_request(
        &self,
        options: &IndexOptions,
        expected: Option<IndexPin>,
    ) -> Result<Request> {
        self.enqueue_request_with_hook(options, expected, || {})
    }
    fn enqueue_request_with_hook(
        &self,
        options: &IndexOptions,
        expected: Option<IndexPin>,
        after_write_lock: impl FnOnce(),
    ) -> Result<Request> {
        self.enqueue_request_with_hooks(options, expected, after_write_lock, || {})
    }
    /// Pause a real protected queue write after INSERT but before COMMIT. The
    /// rollback journal is live here; the row is not yet accepted or visible.
    #[doc(hidden)]
    pub fn enqueue_request_after_insert_for_tests(
        &self,
        options: &IndexOptions,
        expected: Option<IndexPin>,
        after_insert: impl FnOnce(),
    ) -> Result<Request> {
        self.enqueue_request_with_hooks(options, expected, || {}, after_insert)
    }
    fn enqueue_request_with_hooks(
        &self,
        options: &IndexOptions,
        expected: Option<IndexPin>,
        after_write_lock: impl FnOnce(),
        after_insert: impl FnOnce(),
    ) -> Result<Request> {
        ensure!(
            (1..=16_777_216).contains(&options.max_file_bytes),
            "invalid request options"
        );
        self.enqueue_typed_request(
            &options.workspace_root,
            &ReconcileOptions::from(options),
            RequestKind::Index,
            expected,
            Uuid::new_v4(),
            (after_write_lock, after_insert, || Ok(())),
        )
    }

    /// Accept a closed semantic job without reading mutable batch inputs yet.
    pub fn enqueue_semantic_import(
        &self,
        root: &Path,
        options: &SemanticImportOptions,
    ) -> Result<Request> {
        ensure!(
            options.version == 2
                && !options.descriptor.is_empty()
                && options.descriptor_sha256.len() == 64
                && options
                    .descriptor_sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid_request: semantic import options"
        );
        crate::scip_admission::validate_selected_role(root, Path::new(&options.descriptor))
            .map_err(|error| anyhow::anyhow!("invalid_request: {}", error.detail()))?;
        self.enqueue_typed_request(
            root,
            options,
            RequestKind::SemanticImport,
            None,
            Uuid::new_v4(),
            (|| {}, || {}, || Ok(())),
        )
    }

    /// Accept a Trellis-written import. Only the daemon-internal producer import path calls
    /// this; the batch is read from the generation's private directory, never the workspace.
    pub fn enqueue_generated_semantic_import(
        &self,
        root: &Path,
        options: &GeneratedImportOptions,
    ) -> Result<Request> {
        self.enqueue_generated_semantic_import_as(root, options, Uuid::new_v4())
    }

    /// Accept a Trellis-written import as request `id`, chosen by the caller before the
    /// transaction: an error reported after COMMIT leaves the caller an ID to re-read (#629).
    pub fn enqueue_generated_semantic_import_as(
        &self,
        root: &Path,
        options: &GeneratedImportOptions,
        id: Uuid,
    ) -> Result<Request> {
        ensure!(
            options.version == 2
                && lowercase_sha256(&options.descriptor_sha256)
                && generation_id(&options.generation_id),
            "invalid_request: semantic import options"
        );
        let dir = self.producer_generation_dir(options.origin, &options.generation_id)?;
        crate::scip_admission::validate_selected_role(&dir, Path::new(&options.descriptor))
            .map_err(|error| anyhow::anyhow!("invalid_request: {}", error.detail()))?;
        self.enqueue_typed_request(
            root,
            options,
            RequestKind::SemanticImport,
            None,
            id,
            (|| {}, || {}, generated_after_commit_fault),
        )
    }

    /// The generations named by queued or running Trellis-written imports of this checkout.
    pub fn pending_generation_ids(&self) -> Result<Vec<(GenerationOrigin, String)>> {
        let Some((_guard, db)) = self.existing_request_connection()? else {
            return Ok(Vec::new());
        };
        // By inode only (#813): the producer state sweep may run before startup settlement
        // adopts a pending row's drifted `st_dev`, and must still keep its inputs.
        let mut statement = db.prepare(&format!(
            "SELECT {COLUMNS} FROM requests WHERE state IN ('queued','running') AND request_kind='semanticImport' AND root_inode=?1 ORDER BY seq"
        ))?;
        let rows = statement.query_map(params![self.identity.inode.to_string()], read)?;
        let mut pending = Vec::new();
        for row in rows {
            if let Ok(SemanticImportJob::Generated(options)) = row?.semantic_job() {
                pending.push((options.origin, options.generation_id));
            }
        }
        Ok(pending)
    }

    /// Queues `options` verbatim as a semantic import row, skipping option validation, so a test
    /// can queue a row of a shape the CLI no longer accepts.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn enqueue_semantic_options_json_for_tests(
        &self,
        root: &Path,
        options: &serde_json::Value,
    ) -> Result<Request> {
        self.enqueue_typed_request(
            root,
            options,
            RequestKind::SemanticImport,
            None,
            Uuid::new_v4(),
            (|| {}, || {}, || Ok(())),
        )
    }

    fn enqueue_typed_request<T: Serialize>(
        &self,
        root: &Path,
        options: &T,
        request_kind: RequestKind,
        expected: Option<IndexPin>,
        id: Uuid,
        (after_write_lock, after_insert, after_commit): (
            impl FnOnce(),
            impl FnOnce(),
            impl FnOnce() -> Result<()>,
        ),
    ) -> Result<Request> {
        // In flight from before the transaction until after the wake.
        let _in_flight = self.enqueue_in_flight();
        #[cfg(feature = "test-support")]
        self.publication_gate.test_before_enqueue.run();
        self.identity.verify()?;
        let selected = std::fs::symlink_metadata(root)?;
        ensure!(
            selected.is_dir()
                && !selected.file_type().is_symlink()
                && (selected.dev(), selected.ino()) == (self.identity.device, self.identity.inode)
                && std::fs::canonicalize(root)? == self.identity.root,
            "root_changed: request workspace mismatch"
        );
        let encoded = serde_json::to_string(&options)?;
        ensure!(
            encoded.len() <= MAX_SEMANTIC_OPTIONS_BYTES,
            "invalid_request: invalid request options length"
        );
        // Retry only queue admission. No request has been inserted yet; once
        // IMMEDIATE begins, even an ambiguous COMMIT must never be re-enqueued.
        let (_guard, mut db) =
            self.request_connection_for_enqueue_until(Instant::now() + Duration::from_secs(3))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        after_write_lock();
        self.identity.verify()?;
        let id = id.to_string();
        let submitted_at = now();
        let root_device = self.identity.device.to_string();
        let root_inode = self.identity.inode.to_string();
        let kind = match request_kind {
            RequestKind::Index => "index",
            RequestKind::SemanticImport => "semanticImport",
        };
        tx.execute("INSERT INTO requests (id,root_device,root_inode,options_json,request_kind,expected_generation,expected_revision,state,submitted_at) VALUES (?1,?2,?3,?4,?5,?6,?7,'queued',?8)", params![id,root_device,root_inode,encoded,kind,expected.map(|p|p.index_generation.to_string()),expected.map(|p|p.index_revision as i64),submitted_at])?;
        let seq = tx.last_insert_rowid();
        after_insert();
        tx.commit()?;
        #[cfg(feature = "test-support")]
        self.run_after_enqueue_commit_hook();
        after_commit()?;
        crate::diagnostic_markers::diagnostic_marker("-", "request_enqueued", &format!("id={id}"));
        // The row is durable: wake the checkout's worker, which re-reads the queue.
        self.wake_queue_workers();
        self.identity.verify()?;
        // Return the exact accepted row constructed under the INSERT transaction.
        // The local writer may claim immediately after COMMIT; reading it back would race
        // and mislabel the acknowledgement as already running or terminal.
        Ok(Request {
            seq,
            id,
            request_kind,
            state: "queued".into(),
            root_device,
            root_inode,
            options_json: encoded,
            expected,
            claim_incarnation: None,
            revision: None,
            error_code: None,
            submitted_at,
            started_at: None,
            finished_at: None,
        })
    }
    /// Inspect a settled foreign-root row without granting it to a new-root client.
    #[cfg(feature = "test-support")]
    pub fn request_any_root_for_tests(&self, id: &str) -> Result<Option<Request>> {
        let Some((_guard, db)) = self.existing_request_connection()? else {
            return Ok(None);
        };
        Ok(db
            .query_row(
                &format!("SELECT {COLUMNS} FROM requests WHERE id=?1"),
                [id],
                read,
            )
            .optional()?)
    }

    pub fn request_by_id(&self, id: &str) -> Result<Option<Request>> {
        if Uuid::parse_str(id).is_err() {
            return Ok(None);
        }
        let Some((_guard, db)) = self.existing_request_connection()? else {
            return Ok(None);
        };
        #[cfg(test)]
        self.test_queue_select_hook.run();
        let row = db
            .query_row(
                &format!("SELECT {COLUMNS} FROM requests WHERE id=?1"),
                [id],
                read,
            )
            .optional()?;
        self.verify_request_root(&row)?;
        Ok(row)
    }
    pub fn earliest_unfinished_request(&self) -> Result<Option<Request>> {
        let Some((_guard, db)) = self.existing_request_connection()? else {
            return Ok(None);
        };
        let row = db.query_row(
            &format!("SELECT {COLUMNS} FROM requests WHERE state IN ('queued','running') ORDER BY seq LIMIT 1"),
            [],
            read,
        ).optional()?;
        self.verify_request_root(&row)?;
        Ok(row)
    }
    /// An idle old-root runtime may retire only after its own durable queue is
    /// proven drained. Ordinary request reads require the live root; this one
    /// uses the same protected existing-only queue path as root-loss failure.
    pub fn old_root_unfinished_request(&self) -> Result<Option<Request>> {
        ensure!(
            self.identity.root_path_replaced()?,
            "root_changed: old root required"
        );
        let (_guard, db) = match self.request_connection_for_root_loss(true, true) {
            Ok(pair) => pair,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
            {
                ensure!(
                    self.request_file_witness.lock().unwrap().is_none(),
                    "incompatible_queue: accepted requests.db disappeared"
                );
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let row = db.query_row(
            &format!("SELECT {COLUMNS} FROM requests WHERE state IN ('queued','running') AND root_device=?1 AND root_inode=?2 ORDER BY seq LIMIT 1"),
            params![self.identity.device.to_string(), self.identity.inode.to_string()],
            read,
        ).optional()?;
        ensure!(
            self.identity.root_path_replaced()?,
            "root_changed: old root restored"
        );
        Ok(row)
    }
    pub fn current_request(&self) -> Result<Option<Request>> {
        self.current_request_with_retry(std::time::Duration::from_secs(3), || {})
    }

    fn current_request_with_retry(
        &self,
        budget: std::time::Duration,
        mut on_busy: impl FnMut(),
    ) -> Result<Option<Request>> {
        let deadline = std::time::Instant::now() + budget;
        loop {
            let attempt = (|| {
                let Some((_guard, db)) = self
                    .existing_request_connection()
                    .map_err(settlement_open_error)?
                else {
                    return Ok(None);
                };
                let row = super::storage_result(db.query_row(
                    // By inode only (#813): a terminal row written before a reboot keeps its
                    // old `st_dev` and stays this root's latest job.
                    &format!("SELECT {COLUMNS} FROM requests WHERE root_inode=?1 ORDER BY seq DESC LIMIT 1"),
                    params![self.identity.inode.to_string()],
                    read,
                ).optional())?;
                self.verify_request_root(&row)?;
                Ok(row)
            })();
            match attempt {
                Err(ref error)
                    if super::transient_storage_contention(error)
                        && std::time::Instant::now() < deadline =>
                {
                    on_busy();
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                result => return result,
            }
        }
    }
    fn verify_request_root(&self, row: &Option<Request>) -> Result<()> {
        self.identity.verify()?;
        if let Some(row) = row {
            // A row's persisted root is its inode (#813): one that differs only in `st_dev` is
            // this root after a reboot, adopted by the next foreign-root settlement.
            ensure!(
                row.root_inode == self.identity.inode.to_string(),
                "root_changed: request belongs to another root"
            );
        }
        Ok(())
    }
    /// Dispose queued work after the worker exhausts recovery attempts. This is
    /// queue-only ownership: it neither elects a writer nor authorizes publication.
    pub(crate) fn fail_queued_recovery_blocked(&self, reason: &str) -> Result<usize> {
        self.fail_queued_recovery_blocked_with_hook(reason, || Ok(()))
    }

    pub(crate) fn fail_queued_recovery_blocked_with_hook(
        &self,
        reason: &str,
        after_commit: impl FnOnce() -> Result<()>,
    ) -> Result<usize> {
        let Some((guard, mut db)) = self
            .existing_request_connection()
            .map_err(settlement_open_error)?
        else {
            return Ok(0);
        };
        let tx =
            super::storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.identity.verify()?;
        let device = self.identity.device.to_string();
        let inode = self.identity.inode.to_string();
        let affected: Vec<Request> = {
            let mut statement = super::storage_result(tx.prepare(&format!(
                "SELECT {COLUMNS} FROM requests WHERE state='queued' AND root_device=?1 AND root_inode=?2 ORDER BY seq"
            )))?;
            let rows = super::storage_result(statement.query_map(params![device, inode], read))?;
            super::storage_result(rows.collect::<rusqlite::Result<_>>())?
        };
        let incarnation = Uuid::new_v4().to_string();
        let timestamp = now();
        let error_code = format!("recovery_blocked: {reason}");
        let changed = super::storage_result(tx.execute(
            "UPDATE requests SET state='failed',claim_incarnation=?1,started_at=?2,finished_at=?2,error_code=?3 WHERE state='queued' AND root_device=?4 AND root_inode=?5",
            params![incarnation, timestamp, error_code, device, inode],
        ))?;
        if changed != affected.len() {
            return Err(super::topology::StorageBusy.into());
        }
        self.identity.verify()?;
        let committed = super::storage_result(tx.commit());
        // Even an apparent COMMIT success requires a separate protected read.
        drop(db);
        drop(guard);
        let _ = committed.and_then(|()| after_commit());
        let Some((_guard, reread)) = self
            .existing_request_connection()
            .map_err(settlement_open_error)?
        else {
            return Err(super::topology::StorageBusy.into());
        };
        for prior in &affected {
            let row = super::storage_result(
                reread
                    .query_row(
                        &format!("SELECT {COLUMNS} FROM requests WHERE seq=?1"),
                        [prior.seq],
                        read,
                    )
                    .optional(),
            )?;
            if !row.is_some_and(|row| {
                row.seq == prior.seq
                    && row.id == prior.id
                    && row.root_device == prior.root_device
                    && row.root_inode == prior.root_inode
                    && row.state == "failed"
                    && row.claim_incarnation.as_deref() == Some(incarnation.as_str())
                    && row.started_at.as_deref() == Some(timestamp.as_str())
                    && row.finished_at.as_deref() == Some(timestamp.as_str())
                    && row.error_code.as_deref() == Some(error_code.as_str())
                    && row.revision.is_none()
            }) {
                return Err(super::topology::StorageBusy.into());
            }
        }
        self.identity.verify()?;
        // An empty successful retry also wakes waiters for a prior COMMIT whose
        // protected reread failed. A wake asks them to reread, not assume success.
        self.notify_terminal_waiters();
        Ok(affected.len())
    }

    /// Mark old-root rows before replacement work, or fail this holder's rows after root loss.
    /// Settle a lost captured root without retaining an old writer lease.
    /// A separate protected queue open confirms every terminal row after COMMIT.
    pub fn fail_changed_root_requests(&self) -> Result<usize> {
        ensure!(
            self.identity.root_path_replaced()?,
            "root_changed: captured root is still present"
        );
        let mut seen = Vec::<Request>::new();
        for attempt in 0..2 {
            let result = (|| -> Result<bool> {
                let (_guard, mut db) = self.request_connection_for_root_loss(true, true)?;
                let tx = super::storage_result(
                    db.transaction_with_behavior(TransactionBehavior::Immediate),
                )?;
                ensure!(
                    self.identity.root_path_replaced()?,
                    "root_changed: captured root returned"
                );
                let affected: Vec<Request> = {
                    let mut statement = super::storage_result(tx.prepare(&format!(
                        "SELECT {COLUMNS} FROM requests WHERE state IN ('queued','running') AND root_device=?1 AND root_inode=?2 ORDER BY seq"
                    )))?;
                    let rows = super::storage_result(statement.query_map(
                        params![
                            self.identity.device.to_string(),
                            self.identity.inode.to_string()
                        ],
                        read,
                    ))?;
                    super::storage_result(rows.collect::<rusqlite::Result<_>>())?
                };
                for row in &affected {
                    if !seen.iter().any(|prior| prior.seq == row.seq) {
                        seen.push(row.clone());
                    }
                }
                let transition = Uuid::new_v4().to_string();
                let changed = super::storage_result(tx.execute(
                    "UPDATE requests SET state='failed',claim_incarnation=?1,started_at=COALESCE(started_at,?2),finished_at=?2,error_code='root_changed' WHERE state IN ('queued','running') AND root_device=?3 AND root_inode=?4",
                    params![transition, now(), self.identity.device.to_string(), self.identity.inode.to_string()],
                ))?;
                ensure!(
                    changed == affected.len(),
                    "storage_busy: root failure set changed"
                );
                ensure!(
                    self.identity.root_path_replaced()?,
                    "root_changed: captured root returned"
                );
                let committed = super::storage_result(tx.commit());
                drop(db);
                let (_guard, reread) = self.request_connection_for_root_loss(true, true)?;
                let confirmed = attest_prior_root_rows(&reread, &seen)?
                    && self.old_root_pending_in(&reread)? == 0;
                if confirmed && !seen.is_empty() {
                    self.notify_terminal_waiters();
                }
                if confirmed {
                    ensure!(
                        self.identity.root_path_replaced()?,
                        "root_changed: captured root returned"
                    );
                    return Ok(true);
                }
                committed?;
                Ok(false)
            })();
            match result {
                Ok(true) => return Ok(seen.len()),
                Ok(false) if attempt == 0 => continue,
                Err(ref error) if attempt == 0 && super::transient_storage_contention(error) => {
                    continue;
                }
                Err(error) => return Err(error),
                Ok(false) => break,
            }
        }
        anyhow::bail!("storage_busy: lost-root settlement not confirmed")
    }

    fn old_root_pending_in(&self, db: &Connection) -> Result<i64> {
        super::storage_result(db.query_row(
            "SELECT count(*) FROM requests WHERE state IN ('queued','running') AND root_device=?1 AND root_inode=?2",
            params![self.identity.device.to_string(), self.identity.inode.to_string()],
            |row| row.get(0),
        ))
    }
    /// Settle every accepted foreign-root row before the new root's startup reconciliation or FIFO claim.
    /// The caller serializes checkout writers. Opening the existing queue first lets
    /// SQLite recover a hot journal before deciding which rows were accepted.
    pub fn settle_foreign_root_requests(&self) -> Result<usize> {
        self.settle_foreign_root_requests_with_hook(|| Ok(()))
    }

    fn settle_foreign_root_requests_with_hook(
        &self,
        after_commit: impl FnOnce() -> Result<()>,
    ) -> Result<usize> {
        let path = self.request_db_path();
        if matches!(fs::symlink_metadata(&path), Err(ref error) if error.kind() == std::io::ErrorKind::NotFound)
        {
            // A new daemon creates its queue before first startup reconciliation. After a published
            // head, absence is corruption: accepted IDs could have been lost.
            ensure!(
                self.is_ready_disposition()
                    && self.request_file_witness.lock().unwrap().is_none()
                    && self.index_baseline()?.index_revision == 0,
                "incompatible_queue: accepted requests.db disappeared"
            );
            let (_guard, db) = self.request_connection()?;
            drop(db);
            return Ok(0);
        }
        let mut after_commit = Some(after_commit);
        let mut seen = Vec::<Request>::new();
        // Each protected open has SQLite's three-second busy timeout. Two
        // attempts bound contention; never start startup reconciliation or claim on uncertain rows.
        for attempt_number in 0..2 {
            let attempt = (|| -> Result<bool> {
                let (_guard, mut db) = self
                    .request_connection_for_root_loss(false, true)
                    .map_err(settlement_open_error)?;
                let tx = super::storage_result(
                    db.transaction_with_behavior(TransactionBehavior::Immediate),
                )?;
                self.identity.verify()?;
                // The persisted root identity is the inode within this path-keyed queue, never
                // `st_dev`: APFS renumbers it across reboots (#813). A pending row that differs
                // only in device is this root's and is adopted in this transaction; the
                // existing crash recovery then reclaims a row that was running.
                super::storage_result(tx.execute(
                    "UPDATE requests SET root_device=?1 WHERE state IN ('queued','running') AND root_inode=?2 AND root_device<>?1",
                    params![
                        self.identity.device.to_string(),
                        self.identity.inode.to_string()
                    ],
                ))?;
                let affected: Vec<Request> = {
                    let mut statement = super::storage_result(tx.prepare(&format!(
                        "SELECT {COLUMNS} FROM requests WHERE state IN ('queued','running') AND (root_device<>?1 OR root_inode<>?2) ORDER BY seq"
                    )))?;
                    let rows = super::storage_result(statement.query_map(
                        params![
                            self.identity.device.to_string(),
                            self.identity.inode.to_string()
                        ],
                        read,
                    ))?;
                    super::storage_result(rows.collect::<rusqlite::Result<_>>())?
                };
                for row in &affected {
                    if !seen.iter().any(|prior| prior.seq == row.seq) {
                        seen.push(row.clone());
                    }
                }
                let incarnation = Uuid::new_v4().to_string();
                let changed = super::storage_result(tx.execute(
                    "UPDATE requests SET state='failed',claim_incarnation=?1,started_at=COALESCE(started_at,?2),finished_at=?2,error_code='root_changed' WHERE state IN ('queued','running') AND (root_device<>?3 OR root_inode<>?4)",
                    params![incarnation, now(), self.identity.device.to_string(), self.identity.inode.to_string()],
                ))?;
                ensure!(
                    changed == affected.len(),
                    "storage_busy: root failure set changed"
                );
                self.identity.verify()?;
                let committed = super::storage_result(tx.commit());
                // COMMIT failure is ambiguous. Reopen; this connection's apparent
                // state is not proof of durability.
                drop(db);
                #[cfg(feature = "test-support")]
                let committed = if self.run_ambiguous_settlement_hook_for_tests() {
                    Err(anyhow::anyhow!(
                        "storage_busy: injected ambiguous root settlement COMMIT"
                    ))
                } else {
                    committed
                };
                if committed.is_ok() {
                    let _ = after_commit.take().map_or(Ok(()), |hook| hook());
                }
                let (_guard, reread) = self
                    .request_connection_for_root_loss(false, true)
                    .map_err(settlement_open_error)?;
                let confirmed = attest_foreign_root_settlement(
                    &reread,
                    &affected,
                    &incarnation,
                    &self.identity.device.to_string(),
                    &self.identity.inode.to_string(),
                )? && attest_prior_root_rows(&reread, &seen)?;
                if confirmed && !affected.is_empty() {
                    self.notify_terminal_waiters();
                }
                if confirmed {
                    self.identity.verify()?;
                }
                Ok(confirmed)
            })();
            match attempt {
                Ok(true) => return Ok(seen.len()),
                Ok(false) if attempt_number == 0 => continue,
                Err(ref error)
                    if attempt_number == 0 && super::transient_storage_contention(error) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
                Ok(false) => break,
            }
        }
        anyhow::bail!("storage_busy: root settlement not confirmed")
    }

    pub fn claim_request(&self, session: &WriterSession) -> Result<Option<Request>> {
        // EX ownership alone is not authority to claim. The same incarnation
        // must first commit and attest its selected post-acquisition startup reconciliation.
        self.verify_committed_writer_claim(session)?;
        let (_guard, mut db) = self.request_connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.verify_writer_session(session)?;
        let row=tx.query_row(&format!("SELECT {COLUMNS} FROM requests WHERE state IN ('queued','running') ORDER BY seq LIMIT 1"), [],read).optional()?;
        let Some(row) = row else { return Ok(None) };
        self.verify_request_root(&Some(row.clone()))?;
        // A running request held by this incarnation belongs to another local driver.
        if row.state == "running"
            && row.claim_incarnation.as_deref() == Some(session.incarnation().to_string().as_str())
        {
            return Ok(None);
        }
        self.verify_committed_writer_claim(session)?;
        tx.execute("UPDATE requests SET state='running',claim_incarnation=?1,started_at=?2 WHERE seq=?3 AND state IN ('queued','running')", params![session.incarnation().to_string(),now(),row.seq])?;
        let claimed = tx.query_row(
            &format!("SELECT {COLUMNS} FROM requests WHERE seq=?1"),
            [row.seq],
            read,
        )?;
        tx.commit()?;
        crate::diagnostic_markers::diagnostic_marker(
            "-",
            "request_claimed",
            &format!("id={}", claimed.id),
        );
        Ok(Some(claimed))
    }
    /// Resolve an operational publish BUSY before retrying an accepted claim.
    /// The observed committed pin must still be the pre-attempt pin. If an
    /// ambiguous COMMIT advanced it, leave the running row for a fresh verified
    /// reconciliation rather than attaching a guessed result or republishing.
    pub(crate) fn requeue_busy_claim(
        &self,
        session: &WriterSession,
        request: &Request,
        before: Option<IndexPin>,
    ) -> Result<()> {
        self.verify_writer_session(session)?;
        self.settle_foreign_root_requests()?;
        let current = self.recovery_index_baseline()?.pin();
        let observed = self
            .request_by_id(&request.id)?
            .ok_or_else(|| anyhow::anyhow!("storage_busy: accepted claim disappeared"))?;
        self.verify_request_root(&Some(observed.clone()))?;
        ensure!(
            observed.id == request.id
                && observed.seq == request.seq
                && observed.root_device == request.root_device
                && observed.root_inode == request.root_inode,
            "storage_busy: accepted claim identity changed"
        );
        if observed.finished_at.is_some() {
            if observed.state == "done" {
                let completed = observed
                    .revision
                    .ok_or_else(|| anyhow::anyhow!("storage_busy: terminal pin is missing"))?;
                ensure!(
                    current.is_some_and(|pin| pin.index_generation == completed.index_generation
                        && pin.index_revision >= completed.index_revision),
                    "storage_busy: terminal pin is not retained by current publication"
                );
            }
            // A terminal row is never requeued; caller observes it on reread.
            return Ok(());
        }
        ensure!(
            observed.state == "running"
                && observed.claim_incarnation.as_deref()
                    == Some(session.incarnation().to_string().as_str())
                && request.claim_incarnation == observed.claim_incarnation,
            "storage_busy: request claim changed during busy resolution"
        );
        ensure!(
            current == before,
            "storage_busy: publication changed across failed commit; leave running for verified recovery"
        );
        ensure!(
            !self.has_recorded_completion(session)?,
            "storage_busy: unresolved FIFO completion must not be requeued"
        );
        let (_use_guard, mut db) = self.request_connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.verify_writer_session(session)?;
        self.verify_request_root(&Some(observed))?;
        let changed=tx.execute(
            "UPDATE requests SET state='queued',claim_incarnation=NULL,started_at=NULL WHERE seq=?1 AND id=?2 AND state='running' AND claim_incarnation=?3 AND root_device=?4 AND root_inode=?5",
            params![request.seq,request.id,session.incarnation().to_string(),request.root_device,request.root_inode],
        )?;
        ensure!(
            changed == 1,
            "storage_busy: request claim changed before same-seq requeue"
        );
        self.verify_writer_session(session)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn record_and_finish_request(
        &self,
        session: &WriterSession,
        request: &Request,
        result: Result<IndexPin>,
    ) -> Result<()> {
        self.verify_writer_session(session)?;
        ensure!(
            request.claim_incarnation.as_deref()
                == Some(session.incarnation().to_string().as_str()),
            "request claim changed"
        );
        {
            let mut slot = self.pending_request_completion.lock().unwrap();
            ensure!(slot.is_none(), "storage_busy: unresolved FIFO completion");
            *slot = Some(PendingCompletion {
                request: request.clone(),
                outcome: CompletionOutcome::from_result(request.request_kind, result)?,
                incarnation: session.incarnation().to_string(),
            });
        }
        // Cache the exact result before attempting any SQLite terminal write. A transient
        // failure must not let a subsequent tick re-publish this already executed head.
        self.retry_recorded_completion(session)?;
        Ok(())
    }

    /// Make the next completion COMMIT durable but report an error, as an
    /// ambiguous COMMIT does, before any waiter is signalled.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn fail_next_completion_after_commit_for_tests(&self) {
        self.test_ambiguous_completion_once
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Wake one in-process test after this exact accepted ID commits terminally.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn notify_on_terminal_request_for_tests(&self, id: &str, notify: Arc<tokio::sync::Notify>) {
        *self.test_queue_terminal_notify.lock().unwrap() = Some(TestTerminalNotify {
            id: id.to_owned(),
            notify,
        });
    }

    /// Wake request waiters when the worker closes a missing queue. This is
    /// not a terminal COMMIT: callers must re-read and report the queue failure.
    pub(crate) fn notify_request_queue_unavailable(&self) {
        self.publication_gate.notify_terminal();
    }

    /// Wake request waiters after their runtime closed: no worker is left to finish what
    /// they wait for, so they re-read and end (#1889).
    pub(crate) fn wake_request_waiters(&self) {
        self.publication_gate.notify_terminal();
    }

    /// Pause the next enqueue on this queue before its root checks and transaction.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_before_enqueue_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.publication_gate.test_before_enqueue.set(hook);
    }

    /// Run once while a request waiter holds the generation lock, just before
    /// it atomically releases that lock and sleeps.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_before_terminal_wait_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.publication_gate.test_before_terminal_wait.set(hook);
    }

    /// Unblock a fixture's request waiter during failure cleanup.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn wake_terminal_waiters_for_tests(&self) {
        self.notify_terminal_waiters();
    }

    /// Read a timeout diagnostic without blocking behind a terminal queue write.
    #[cfg(test)]
    pub(crate) fn test_pending_completion_probe_for_tests(
        &self,
    ) -> (bool, Option<(String, CompletionOutcome)>) {
        match self.pending_request_completion.try_lock() {
            Ok(slot) => (
                false,
                slot.as_ref()
                    .map(|pending| (pending.request.id.clone(), pending.outcome.clone())),
            ),
            Err(_) => (true, None),
        }
    }

    /// A daemon caller may retry only its own cached completion under the same writer.
    /// Do not convert an ordinary claim/read/publish error into an unbounded retry.
    pub(crate) fn has_recorded_completion(&self, session: &WriterSession) -> Result<bool> {
        Ok(self
            .pending_request_completion
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|pending| pending.incarnation == session.incarnation().to_string()))
    }

    /// Resolve the one in-flight FIFO head before claiming any newer row. A terminal
    /// reread handles an ambiguous SQLite COMMIT; it must match our cached result.
    pub(crate) fn retry_recorded_completion(&self, session: &WriterSession) -> Result<bool> {
        self.verify_writer_session(session)?;
        let mut slot = self.pending_request_completion.lock().unwrap();
        let Some(pending) = slot.as_ref() else {
            return Ok(false);
        };
        if pending.incarnation != session.incarnation().to_string() {
            // A successor has a new incarnation and must have reconciled before drain.
            // Its ordinary claim path reclaims the old running head under that fence.
            *slot = None;
            return Ok(false);
        }
        let row = self
            .request_by_id(&pending.request.id)?
            .ok_or_else(|| anyhow::anyhow!("storage_busy: cached request disappeared"))?;
        ensure!(
            row.id == pending.request.id
                && row.seq == pending.request.seq
                && row.root_device == pending.request.root_device
                && row.root_inode == pending.request.root_inode
                && row.claim_incarnation.as_deref() == Some(pending.incarnation.as_str()),
            "storage_busy: cached claim changed"
        );
        if row.state == "done" || row.state == "failed" {
            ensure!(
                pending.outcome.matches_terminal(&row),
                "revision conflict: cached completion differs from durable terminal"
            );
            *slot = None;
            // An earlier ambiguous COMMIT is confirmed only now: wake waiters.
            self.notify_terminal_waiters();
            return Ok(true);
        }
        ensure!(
            row.state == "running",
            "storage_busy: cached FIFO head is not running"
        );
        if let Err(error) = self.finish_request_outcome(session, &pending.request, &pending.outcome)
        {
            // The write may have committed before returning an error. Confirm the full
            // id/seq/root/incarnation and exact terminal result before treating it as done.
            let reread = self
                .request_by_id(&pending.request.id)?
                .ok_or_else(|| anyhow::anyhow!("storage_busy: cached request disappeared"))?;
            ensure!(
                reread.id == pending.request.id
                    && reread.seq == pending.request.seq
                    && reread.root_device == pending.request.root_device
                    && reread.root_inode == pending.request.root_inode
                    && reread.claim_incarnation.as_deref() == Some(pending.incarnation.as_str()),
                "storage_busy: cached claim changed"
            );
            if reread.state == "done" || reread.state == "failed" {
                ensure!(
                    pending.outcome.matches_terminal(&reread),
                    "revision conflict: cached completion differs from durable terminal"
                );
                // The ambiguous COMMIT is confirmed by this reread: wake waiters.
                self.notify_terminal_waiters();
            } else {
                return Err(error);
            }
        }
        *slot = None;
        Ok(true)
    }

    pub fn finish_request(
        &self,
        session: &WriterSession,
        request: &Request,
        result: Result<IndexPin>,
    ) -> Result<()> {
        self.finish_request_outcome(
            session,
            request,
            &CompletionOutcome::from_result(request.request_kind, result)?,
        )
    }
    fn finish_request_outcome(
        &self,
        session: &WriterSession,
        request: &Request,
        outcome: &CompletionOutcome,
    ) -> Result<()> {
        self.verify_writer_session(session)?;
        #[cfg(test)]
        if self
            .test_queue_finish_failures
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |count| (count > 0).then(|| count - 1),
            )
            .is_ok()
        {
            anyhow::bail!("storage_busy: injected terminal write failure");
        }
        let (_guard, mut db) = self.request_connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.verify_writer_session(session)?;
        if let CompletionOutcome::Done(pin) = outcome {
            ensure!(
                self.status()?.revision == *pin,
                "revision conflict: request result is not current index"
            );
        }
        let (generation, revision, code) = match outcome {
            CompletionOutcome::Done(pin) => (
                Some(pin.index_generation.to_string()),
                Some(pin.index_revision as i64),
                None,
            ),
            CompletionOutcome::Failed(code) => (None, None, Some(code.as_str())),
        };
        let changed=tx.execute("UPDATE requests SET state=?1,result_generation=?2,result_revision=?3,error_code=?4,finished_at=?5 WHERE seq=?6 AND state='running' AND claim_incarnation=?7 AND root_device=?8 AND root_inode=?9",params![if code.is_some(){"failed"}else{"done"},generation,revision,code,now(),request.seq,session.incarnation().to_string(),self.identity.device.to_string(),self.identity.inode.to_string()])?;
        ensure!(changed == 1, "storage_busy: request claim changed");
        #[cfg(test)]
        self.test_before_request_terminal_commit_hook.run();
        tx.commit()?;
        #[cfg(feature = "test-support")]
        if self
            .test_ambiguous_completion_once
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            anyhow::bail!("storage_busy: injected ambiguous completion COMMIT");
        }
        crate::diagnostic_markers::diagnostic_marker(
            "-",
            "request_terminal",
            &format!("id={} failed={}", request.id, code.is_some()),
        );
        self.notify_terminal_waiters();
        #[cfg(any(test, feature = "test-support"))]
        {
            let notify = {
                let mut hook = self.test_queue_terminal_notify.lock().unwrap();
                if hook.as_ref().is_some_and(|target| target.id == request.id) {
                    hook.take().map(|target| target.notify)
                } else {
                    None
                }
            };
            if let Some(notify) = notify {
                notify.notify_one();
            }
        }
        #[cfg(test)]
        if self
            .test_queue_post_commit_failures
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |count| (count > 0).then(|| count - 1),
            )
            .is_ok()
        {
            anyhow::bail!("storage_busy: injected ambiguous terminal commit");
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn inject_queue_finish_failure(&self, after_commit: bool) {
        let counter = if after_commit {
            &self.test_queue_post_commit_failures
        } else {
            &self.test_queue_finish_failures
        };
        counter.store(1, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
mod recovery_blocked_tests;

#[cfg(test)]
mod stale_claim_tests;

#[cfg(test)]
mod typed_code_tests;

#[cfg(test)]
mod root_failure_tests;

#[cfg(test)]
mod foreign_root_settlement_tests;

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use serde_json::json;

    const DIGEST: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";

    fn workspace() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        std::path::PathBuf,
        Store,
    ) {
        let state = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(parent.path()).unwrap().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("descriptor.json"), b"{}").unwrap();
        let store = Store::open_for_tests(state.path(), &root).unwrap();
        (state, parent, root, store)
    }

    fn rows(store: &Store) -> i64 {
        Connection::open(store.request_db_path())
            .unwrap()
            .query_row("SELECT count(*) FROM requests", [], |row| row.get(0))
            .unwrap()
    }

    fn options(root: &Path, version: u8, descriptor: &str, digest: &str) -> SemanticImportOptions {
        SemanticImportOptions {
            version,
            descriptor: root.join(descriptor).display().to_string(),
            descriptor_sha256: digest.into(),
        }
    }

    #[test]
    fn semantic_import_options_v2_are_bounded_and_closed() {
        let (_state, _parent, root, store) = workspace();
        let accepted = store
            .enqueue_semantic_import(&root, &options(&root, 2, "descriptor.json", DIGEST))
            .unwrap();
        assert_eq!(accepted.request_kind, RequestKind::SemanticImport);
        let decoded = accepted.semantic_options().unwrap();
        assert_eq!(decoded.version, 2);
        assert_eq!(decoded.descriptor_sha256, DIGEST);
        assert_eq!(rows(&store), 1);
        // Every refused option set creates no row.
        let uppercase = DIGEST.to_uppercase();
        let short = &DIGEST[..63];
        let mut refused = vec![
            options(&root, 2, "descriptor.json", &uppercase),
            options(&root, 2, "descriptor.json", short),
            options(&root, 2, "missing.json", DIGEST),
            options(&root, 2, "", DIGEST),
        ];
        refused[3].descriptor.clear();
        let mut relative = options(&root, 2, "descriptor.json", DIGEST);
        relative.descriptor = "descriptor.json".into();
        refused.push(relative);
        let mut outside = options(&root, 2, "descriptor.json", DIGEST);
        outside.descriptor = "/etc/hosts".into();
        refused.push(outside);
        for candidate in refused {
            let error = store
                .enqueue_semantic_import(&root, &candidate)
                .unwrap_err();
            assert!(
                error.to_string().starts_with("invalid_request"),
                "{candidate:?}: {error:#}"
            );
        }
        assert_eq!(rows(&store), 1);
        // The row is closed: an unknown key fails at claim, and the encoded size is bounded.
        let unknown = store
            .enqueue_semantic_options_json_for_tests(
                &root,
                &json!({"version":2,"descriptor":"/x","descriptorSha256":DIGEST,"extra":1}),
            )
            .unwrap();
        assert_eq!(
            unknown.semantic_options().unwrap_err().to_string(),
            "invalid_request: semantic import options"
        );
        let oversized = json!({
            "version": 2,
            "descriptor": "d".repeat(MAX_SEMANTIC_OPTIONS_BYTES),
            "descriptorSha256": DIGEST,
        });
        let before = rows(&store);
        let error = store
            .enqueue_semantic_options_json_for_tests(&root, &oversized)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid_request: invalid request options length"),
            "{error:#}"
        );
        assert_eq!(rows(&store), before);
    }

    #[test]
    fn semantic_import_options_reject_version_one() {
        let (_state, _parent, root, store) = workspace();
        let error = store
            .enqueue_semantic_import(&root, &options(&root, 1, "descriptor.json", DIGEST))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid_request: semantic import options"
        );
        // A durable version-one row still reads as a typed claim-time failure.
        let queued = store
            .enqueue_semantic_options_json_for_tests(
                &root,
                &json!({"version":1,"scip":"/a","manifest":"/b","profileId":"p",
                    "producerName":"scip-typescript","manifestSha256":DIGEST}),
            )
            .unwrap();
        assert_eq!(
            rows(&store),
            1,
            "the refused version-one enqueue made no row"
        );
        assert_eq!(
            queued.semantic_options().unwrap_err().to_string(),
            "invalid_request: semantic import options"
        );
        let version_three = store
            .enqueue_semantic_options_json_for_tests(
                &root,
                &json!({"version":3,"descriptor":"/x","descriptorSha256":DIGEST}),
            )
            .unwrap();
        assert!(version_three.semantic_options().is_err());
    }
}
