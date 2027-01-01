//! The per-operation stage: a private directory beside `index.db` holding `stage.db` and the
//! copied artifacts. The claiming worker owns it; it is derived, disposable state.
use crate::scip_raw::{CapturedClaim, ClaimSink, ScipCaptureError, UnitDocument};
use crate::semantic_batch::limits::{BatchLimits, STAGE_CACHE_KIB, STAGE_CHECK_ROWS};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) mod codec;
pub(crate) mod publication;

/// A reusable witness is unavailable; the caller must run bounded FULL admission/join.
#[derive(Debug)]
pub(crate) struct WitnessFallback(pub &'static str);

impl std::fmt::Display for WitnessFallback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "witness fallback: {}", self.0)
    }
}

impl std::error::Error for WitnessFallback {}

pub const STAGE_PREFIX: &str = "semantic-stage-";
const STAGE_DB: &str = "stage.db";

/// `documents.capped` is `scip_raw::DocumentCap::code` of the per-document cap a document was
/// admitted under: 0 for none, 1 for `OCCURRENCE_CAP_EXCEEDED`, 2 for `DOCUMENT_CAP_EXCEEDED`,
/// 3 for `INVALID_RANGE`, 4 for `SYNTHESIZED_RANGE_SKIPPED`.
///
/// `claims.symbol`/`presence` index each admitted claim's symbol presence: a symbol-information
/// claim's symbol (`PRESENCE_INFORMATION`) and a definition occurrence's (`PRESENCE_DECLARED`),
/// `NULL`/0 otherwise. A side's presence context is this index over its claim set.
/// `claims.target_root` is the `sources.ord` of the crate root of a Rust claim's Cargo target
/// (`NULL` without one), `target_lib` is 1 when that target is a library, and
/// `target_package`/`target_version` are its package's manifest name and version (#394).
///
/// `info_keys` counts each artifact's symbol information claims by key: the symbol and its
/// namespace `scope` (a local symbol's `sources.ord`, a Cargo target's crate-root
/// `target_root`, or `-1` for a global key). `info_symbols` counts, per artifact and non-local
/// symbol, its global claims and all of them. Staging maintains both as it admits each distinct
/// claim, so a join decides a shared key (#1602) with two keyed reads.
///
/// `lost_definitions` are the names of definitions the import dropped
/// ([`ClaimSink::lost_definition`]). It is evidence, like `claims`: a join doesn't clear it.
/// `split_names` are the names that several documents define and only some of them supply with a
/// measured target (#1995); each join attempt fills it after captured discovery.
///
/// Compact join tables. Documents are integers: `sources.ord` for `g_*` owners and local
/// symbol scopes (`-1` for none), `nat_docs.ord` for native declarations, and the document's
/// `out_coverage.ord` (`doc`) for every output row. Native syntax IDs and 64-hex provenance IDs
/// are stored as their bytes when canonical, as text otherwise (`staging::codec`).
/// `nat_docs.reserve` is a document's native load reservation, filled on its first load.
/// `g_definitions.callable` is the owner declaration's `TargetCallable` code (#470): a function
/// of `(side, owner_doc, syntax_id)`, so every row of one definition target carries the same value.
/// `g_definitions_owner` covers it, so the per-call probe is one keyed index search.
///
/// The join emits `out_*` one document at a time, so every table's `ord` is document-major and
/// the publisher reads each family with one cursor in `ord` order. Within one document each
/// family is in contract order. A document's shared provenance fields (document, revision,
/// content hash, basis, freshness) are stored once, as a template on its coverage row; a
/// provenance row holds only its raw claim, evidence kind and ID. Fact bodies store an empty
/// `provenanceId`; the row's `provenance_id` column is authoritative.
///
/// The indexes of `claims`, `out_provenance` and `out_references` are apart: [`Stage::create`]
/// makes them with the tables, [`Stage::create_for_load`] leaves them for after the rows.
const STAGE_SCHEMA: &str = "
CREATE TABLE header(singleton INTEGER PRIMARY KEY CHECK(singleton=1), descriptor_sha256 TEXT NOT NULL, descriptor_bytes BLOB NOT NULL);
CREATE TABLE sources(ord INTEGER PRIMARY KEY, language TEXT NOT NULL, path TEXT NOT NULL, content_hash TEXT NOT NULL, byte_length INTEGER NOT NULL, UNIQUE(language,path));
CREATE INDEX sources_path ON sources(path);
CREATE TABLE coverage(source_ord INTEGER PRIMARY KEY REFERENCES sources(ord), artifact INTEGER, exclusion TEXT, inherited INTEGER NOT NULL DEFAULT 0 CHECK(inherited IN (0,1)), CHECK((artifact IS NULL)<>(exclusion IS NULL)));
CREATE INDEX coverage_artifact ON coverage(artifact, source_ord);
CREATE TABLE artifacts(ordinal INTEGER PRIMARY KEY, path TEXT NOT NULL, languages TEXT NOT NULL, sha256 TEXT NOT NULL, byte_length INTEGER NOT NULL, documents INTEGER NOT NULL DEFAULT 0, claims INTEGER NOT NULL DEFAULT 0, base INTEGER NOT NULL DEFAULT 0 CHECK(base IN (0,1)), expansions_sha256 TEXT, expansions_length INTEGER, CHECK((expansions_sha256 IS NULL)=(expansions_length IS NULL)), UNIQUE(sha256, base));
CREATE TABLE delta_base(singleton INTEGER PRIMARY KEY CHECK(singleton=1), batch_id INTEGER NOT NULL, descriptor_sha256 TEXT NOT NULL, descriptor_bytes BLOB NOT NULL, captured_revision TEXT NOT NULL, captured_generation TEXT NOT NULL, captured_index_revision INTEGER NOT NULL);
CREATE TABLE base_documents(language TEXT NOT NULL, path TEXT NOT NULL, content_hash TEXT, byte_length INTEGER, artifact INTEGER, exclusion TEXT, PRIMARY KEY(language, path)) WITHOUT ROWID;
CREATE TABLE documents(source_ord INTEGER PRIMARY KEY, artifact INTEGER NOT NULL, path TEXT NOT NULL, wire_digest TEXT NOT NULL, capped INTEGER NOT NULL CHECK(capped IN (0,1,2,3,4)), UNIQUE(artifact,path));
CREATE TABLE claims(claim_id INTEGER PRIMARY KEY, artifact INTEGER NOT NULL, source_ord INTEGER NOT NULL, record_kind TEXT NOT NULL, fact_digest TEXT NOT NULL, proof_id TEXT NOT NULL, canonical_bytes BLOB NOT NULL, symbol TEXT, presence INTEGER NOT NULL, target_root INTEGER, target_lib INTEGER NOT NULL DEFAULT 0, target_package TEXT, target_version TEXT);
CREATE TABLE lost_definitions(symbol TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE info_keys(artifact INTEGER NOT NULL, symbol TEXT NOT NULL, scope INTEGER NOT NULL, claims INTEGER NOT NULL, PRIMARY KEY(artifact, symbol, scope)) WITHOUT ROWID;
CREATE TABLE info_symbols(artifact INTEGER NOT NULL, symbol TEXT NOT NULL, global INTEGER NOT NULL, total INTEGER NOT NULL, PRIMARY KEY(artifact, symbol)) WITHOUT ROWID;
CREATE TABLE witness_proofs(identity_id INTEGER PRIMARY KEY CHECK(identity_id<0), artifact INTEGER NOT NULL, source_ord INTEGER NOT NULL, record_kind TEXT NOT NULL, fact_digest TEXT NOT NULL, proof_id TEXT NOT NULL UNIQUE, capture_id INTEGER NOT NULL, UNIQUE(artifact,fact_digest));
CREATE INDEX witness_proofs_source ON witness_proofs(source_ord, record_kind);
CREATE VIEW proof_identities AS SELECT claim_id AS identity_id, claim_id, artifact, source_ord, record_kind, fact_digest, proof_id, NULL AS capture_id FROM claims c UNION ALL SELECT identity_id, identity_id AS claim_id, artifact, source_ord, record_kind, fact_digest, proof_id, capture_id FROM witness_proofs w;
CREATE TABLE witness_state(singleton INTEGER PRIMARY KEY CHECK(singleton=1), internal_symbols_complete INTEGER NOT NULL DEFAULT 0 CHECK(internal_symbols_complete IN (0,1)), staged_rows INTEGER NOT NULL DEFAULT 0);
CREATE TABLE source_witnesses(source_ord INTEGER PRIMARY KEY, decision TEXT NOT NULL CHECK(decision IN ('reused','copied','changedBytes','newDocument')), body TEXT NOT NULL, complete INTEGER NOT NULL DEFAULT 0 CHECK(complete IN (0,1)));
CREATE TABLE original_associations(source_ord INTEGER NOT NULL, ordinal INTEGER NOT NULL, body TEXT NOT NULL, body_bytes INTEGER NOT NULL, PRIMARY KEY(source_ord,ordinal)) WITHOUT ROWID;
CREATE TABLE witness_internal_symbols(scope INTEGER NOT NULL, language TEXT NOT NULL, path TEXT NOT NULL, symbol TEXT NOT NULL, PRIMARY KEY(scope,language,path,symbol)) WITHOUT ROWID;
CREATE INDEX witness_internal_symbols_symbol ON witness_internal_symbols(symbol);
CREATE TABLE join_state(singleton INTEGER PRIMARY KEY CHECK(singleton=1), generation TEXT NOT NULL, revision INTEGER NOT NULL, attempt INTEGER NOT NULL);
CREATE TABLE nat_done(rev INTEGER PRIMARY KEY);
CREATE TABLE nat_docs(rev INTEGER NOT NULL, ord INTEGER NOT NULL, language TEXT NOT NULL, path TEXT NOT NULL, content_hash TEXT NOT NULL, byte_length INTEGER NOT NULL, reserve INTEGER, PRIMARY KEY(rev, ord), UNIQUE(rev, language, path)) WITHOUT ROWID;
CREATE TABLE nat_declarations(rev INTEGER NOT NULL, doc_ord INTEGER NOT NULL, syntax_id BLOB NOT NULL, n INTEGER NOT NULL, named INTEGER NOT NULL, name_ok INTEGER NOT NULL, text_bound INTEGER NOT NULL, PRIMARY KEY(rev, doc_ord, syntax_id, n)) WITHOUT ROWID;
CREATE TABLE g_definitions(side INTEGER NOT NULL, symbol TEXT NOT NULL, local_doc INTEGER NOT NULL, owner_doc INTEGER NOT NULL, syntax_id BLOB NOT NULL, common_compatible INTEGER NOT NULL, callable INTEGER NOT NULL CHECK(callable IN (0,1,2,3,4,5,6)), PRIMARY KEY(side,symbol,local_doc,owner_doc,syntax_id)) WITHOUT ROWID;
CREATE INDEX g_definitions_owner ON g_definitions(side,owner_doc,syntax_id,callable);
CREATE INDEX g_definitions_fitting ON g_definitions(side,symbol,local_doc,owner_doc) WHERE common_compatible=1;
CREATE TABLE split_names(symbol TEXT PRIMARY KEY);
CREATE TABLE g_methods(ord INTEGER PRIMARY KEY, side INTEGER NOT NULL, symbol TEXT NOT NULL, local_doc INTEGER NOT NULL, owner_doc INTEGER NOT NULL, body TEXT NOT NULL, body_bytes INTEGER NOT NULL, decoded_bytes INTEGER NOT NULL);
CREATE INDEX g_methods_source ON g_methods(side,symbol,owner_doc);
CREATE INDEX g_methods_target ON g_methods(side,symbol,local_doc);
CREATE TABLE w_docs(source_ord INTEGER PRIMARY KEY, requested INTEGER NOT NULL, failed INTEGER NOT NULL, eligible INTEGER NOT NULL, unsupported INTEGER NOT NULL, unsupported_claims INTEGER NOT NULL, claims INTEGER NOT NULL, gaps_macro_invocation INTEGER NOT NULL, gaps_attribute_item INTEGER NOT NULL, gaps_macro_definition INTEGER NOT NULL, gaps_other INTEGER NOT NULL);
CREATE TABLE out_coverage(ord INTEGER PRIMARY KEY, language TEXT NOT NULL, path TEXT NOT NULL, body TEXT NOT NULL, provenance TEXT, reference_relevant INTEGER NOT NULL DEFAULT 0 CHECK(reference_relevant IN (0,1)));
CREATE TABLE out_provenance(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, claim_id INTEGER NOT NULL, kind INTEGER NOT NULL, id BLOB NOT NULL);
CREATE TABLE out_symbols(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, provenance_id BLOB NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_declaration_bindings(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, provenance_id BLOB NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_references(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, reference_id TEXT NOT NULL, provenance_id BLOB NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_call_bindings(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, provenance_id BLOB NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_type_relationships(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, provenance_id BLOB NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_producer_references(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, provenance_id BLOB NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_reference_regions(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, body TEXT NOT NULL);
CREATE TABLE out_reference_authority(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL, kind INTEGER NOT NULL, fact_ord INTEGER NOT NULL, provenance_id BLOB, body TEXT NOT NULL, UNIQUE(kind,fact_ord));
CREATE INDEX out_reference_authority_doc ON out_reference_authority(doc,ord);
CREATE TABLE out_reference_settlement(ord INTEGER PRIMARY KEY, doc INTEGER NOT NULL UNIQUE, coverage TEXT NOT NULL, provenance TEXT, tally TEXT NOT NULL);
CREATE INDEX out_producer_references_doc ON out_producer_references(doc,ord);
CREATE INDEX out_reference_regions_doc ON out_reference_regions(doc,ord);
CREATE TABLE out_settlements(ord INTEGER PRIMARY KEY, language TEXT NOT NULL, path TEXT NOT NULL, record TEXT NOT NULL, UNIQUE(language,path));
CREATE TABLE delta_affected(source_ord INTEGER PRIMARY KEY);
CREATE TABLE delta_copies(source_ord INTEGER PRIMARY KEY, tuple_id INTEGER NOT NULL, payload_id INTEGER NOT NULL, freshness TEXT NOT NULL);
";

/// The claims in (source, canonical bytes) order, as the join reads them.
const CLAIMS_ORDER: &str = "CREATE INDEX claims_order ON claims(source_ord, canonical_bytes);";
/// The same order while no other index can tell a repeated claim. A claim's canonical bytes give
/// its fact digest and name its document, so a repeat has the same source and the same bytes.
const CLAIMS_ORDER_UNIQUE: &str =
    "CREATE UNIQUE INDEX claims_order ON claims(source_ord, canonical_bytes);";

/// The other indexes of `claims`, each with the error a duplicate in it is.
const CLAIM_INDEXES: [(&str, Option<ScipCaptureError>); 3] = [
    (
        "CREATE UNIQUE INDEX claims_fact ON claims(artifact, fact_digest);",
        Some(ScipCaptureError::DigestCollision),
    ),
    (
        "CREATE UNIQUE INDEX claims_proof ON claims(proof_id);",
        Some(ScipCaptureError::NonUniqueProof),
    ),
    (
        "CREATE INDEX claims_symbol ON claims(symbol, presence, target_root) WHERE symbol IS NOT NULL;",
        None,
    ),
];

/// The unique indexes of the join's output rows. `IF NOT EXISTS`: a stage has them from the
/// start, or from an earlier attempt to join it.
const OUTPUT_INDEXES: [&str; 2] = [
    "CREATE UNIQUE INDEX IF NOT EXISTS out_provenance_id ON out_provenance(id);",
    "CREATE UNIQUE INDEX IF NOT EXISTS out_references_id ON out_references(reference_id);",
];

/// Builds the claims' indexes of a [`Stage::create_for_load`] stage once all its claims are
/// staged (#2093), and with them finds what inserting a claim would have found in an ordinary
/// stage: two facts with one digest, or two claims with one proof ID. `check` runs before each
/// index and after the last, for cancellation and the stage's limits. After an error the stage
/// may only be dropped.
pub(crate) fn build_claim_indexes(
    conn: &Connection,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    for (sql, duplicate) in CLAIM_INDEXES {
        check()?;
        match (conn.execute_batch(sql), duplicate) {
            (Ok(()), _) => {}
            (Err(rusqlite::Error::SqliteFailure(error, _)), Some(duplicate))
                if error.code == ErrorCode::ConstraintViolation =>
            {
                return Err(duplicate.into());
            }
            (Err(error), _) => return Err(anyhow::Error::new(error).context("stage write")),
        }
    }
    check()
}

/// Gives the join's output rows their unique indexes, if they don't have them, before the
/// closure checks read by them. A duplicate is the error its insert would have been. `check`
/// runs as in [`build_claim_indexes`].
pub(crate) fn build_output_indexes(
    conn: &Connection,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    for sql in OUTPUT_INDEXES {
        check()?;
        conn.execute_batch(sql)?;
    }
    check()
}

/// A delta's optional copy analysis (#1656) keeps its scratch in an in-memory database each
/// stage connection attaches as `scratch`, never in the stage's files, so it is outside the
/// stage's staging and disk gates. Its own allowance bounds its page bytes
/// (`cap_scratch`). A reopened connection starts with an empty scratch, which is not ready:
/// the analysis then gives up, and every inherited document is settled.
const SCRATCH_SCHEMA: &str = "
ATTACH DATABASE ':memory:' AS scratch;
CREATE TABLE scratch.delta_prior_symbols(symbol TEXT PRIMARY KEY, defined INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE scratch.delta_scan_ready(singleton INTEGER PRIMARY KEY CHECK(singleton=1));
CREATE TABLE scratch.delta_scan_given_up(singleton INTEGER PRIMARY KEY CHECK(singleton=1));
CREATE TABLE scratch.delta_copy_candidates(source_ord INTEGER PRIMARY KEY, tuple_id INTEGER NOT NULL, payload_id INTEGER NOT NULL, record TEXT NOT NULL, bases TEXT NOT NULL);
";

/// The optional work a delta's copy analysis may spend, apart from the effective batch's own
/// budgets (#1656): bytes of a base artifact read only for its old presence, and bytes of the
/// symbol set and each copy record the join holds.
pub(crate) fn scan_allowance() -> u64 {
    #[cfg(feature = "test-support")]
    if let Some(bytes) = crate::semantic_batch::testing::delta_scan_allowance() {
        return bytes;
    }
    64 << 20
}

/// Caps the in-memory scratch at the analysis's allowance (#1656): SQLite itself fails any
/// write past `max_page_count` with `SQLITE_FULL`, mid-statement. The schema's own pages are
/// already allocated; a cap below them leaves the scratch unable to grow at all.
fn cap_scratch(conn: &Connection) -> rusqlite::Result<()> {
    let size: i64 = conn.query_row("PRAGMA scratch.page_size", [], |row| row.get(0))?;
    let allowance = i64::try_from(scan_allowance()).unwrap_or(i64::MAX);
    let pages = (allowance / size.max(1)).max(1);
    conn.query_row(
        &format!("PRAGMA scratch.max_page_count={pages}"),
        [],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(())
}

/// Whether the copy analysis has given up for this stage (#1656).
pub(crate) fn scan_given_up(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM scratch.delta_scan_given_up)",
        [],
        |row| row.get(0),
    )
}

/// Ends the copy analysis for this stage (#1656): its scratch is cleared and marked given up,
/// so nothing is copied and every inherited document is settled. It frees pages before it
/// marks, so it fits under the scratch's cap.
pub(crate) fn give_up_scan(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "DELETE FROM scratch.delta_prior_symbols; DELETE FROM scratch.delta_copy_candidates; \
         DELETE FROM scratch.delta_scan_ready; \
         INSERT OR IGNORE INTO scratch.delta_scan_given_up VALUES(1);",
    )
}

/// Runs one write into the scratch, unless the analysis has given up (#1656). A write the
/// scratch's cap refuses (`SQLITE_FULL`) gives up: `Ok(false)`, never a failed import. Every
/// other error is returned. It writes only in autocommit, so a refused statement undoes
/// nothing but itself.
pub(crate) fn scratch_write(
    conn: &Connection,
    write: impl FnOnce() -> rusqlite::Result<()>,
) -> rusqlite::Result<bool> {
    if scan_given_up(conn)? {
        return Ok(false);
    }
    // A refused write may roll back the open transaction with it, so the scratch is written
    // only outside one; inside one the analysis gives up instead.
    if !conn.is_autocommit() {
        give_up_scan(conn)?;
        return Ok(false);
    }
    match write() {
        Ok(()) => Ok(true),
        Err(rusqlite::Error::SqliteFailure(error, _))
            if error.code == rusqlite::ErrorCode::DiskFull =>
        {
            #[cfg(feature = "test-support")]
            {
                let pages: i64 =
                    conn.query_row("PRAGMA scratch.page_count", [], |row| row.get(0))?;
                let cap: i64 =
                    conn.query_row("PRAGMA scratch.max_page_count", [], |row| row.get(0))?;
                let size: i64 = conn.query_row("PRAGMA scratch.page_size", [], |row| row.get(0))?;
                crate::semantic_batch::testing::note_scratch_full(pages, cap, size);
            }
            give_up_scan(conn)?;
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Tables one join attempt fills from its claims and destination. Every attempt clears them all;
/// only `nat_docs` (and `nat_done`) outlive an attempt, as its retained native seed.
pub const JOIN_TABLES: &[&str] = &[
    "nat_declarations",
    "g_definitions",
    "split_names",
    "g_methods",
    "w_docs",
    "out_coverage",
    "out_provenance",
    "out_symbols",
    "out_declaration_bindings",
    "out_references",
    "out_call_bindings",
    "out_type_relationships",
    "out_producer_references",
    "out_reference_regions",
    "out_reference_authority",
    "out_reference_settlement",
    "out_settlements",
    "delta_affected",
];

fn valid_component(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `semantic-stage-<request id>-<claim incarnation>`; both parts are `^[0-9A-Za-z-]{1,64}$`.
pub fn stage_dir_name(request_id: &str, incarnation: &str) -> Result<String> {
    ensure!(
        valid_component(request_id) && valid_component(incarnation),
        "index_failed: stage name"
    );
    Ok(format!("{STAGE_PREFIX}{request_id}-{incarnation}"))
}

/// A delta's base artifact `k` is staged at ordinal `BASE_ARTIFACT_OFFSET + k` (#1416), so its
/// claims, documents and coverage rows never share an ordinal with the delta's own artifacts.
pub const BASE_ARTIFACT_OFFSET: u32 = 1 << 16;

/// The full base batch a delta stage joins with (#1416): its raw batch, its descriptor and the
/// pin of its captured revision C. A full batch's stage has none.
#[derive(Debug, Clone)]
pub(crate) struct StagedDeltaBase {
    pub batch_id: i64,
    pub descriptor_sha256: String,
    pub descriptor: crate::batch_descriptor::Descriptor,
    pub captured_pin: crate::model::IndexPin,
}

impl StagedDeltaBase {
    /// Records the base in a new stage.
    pub(crate) fn write(&self, conn: &Connection, descriptor_bytes: &[u8]) -> Result<()> {
        conn.execute(
            "INSERT INTO delta_base VALUES(1,?1,?2,?3,?4,?5,?6)",
            params![
                self.batch_id,
                self.descriptor_sha256,
                descriptor_bytes,
                self.descriptor.source_revision,
                self.captured_pin.index_generation.to_string(),
                i64::try_from(self.captured_pin.index_revision)?,
            ],
        )?;
        Ok(())
    }

    /// The stage's base, if it is a delta's.
    pub(crate) fn read(conn: &Connection) -> Result<Option<Self>> {
        type Row = (i64, String, Vec<u8>, String, i64);
        let row: Option<Row> = conn
            .prepare_cached(
                "SELECT batch_id,descriptor_sha256,descriptor_bytes,captured_generation,captured_index_revision FROM delta_base",
            )?
            .query_row([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
            })
            .optional()?;
        row.map(
            |(batch_id, descriptor_sha256, bytes, generation, revision)| {
                Ok(Self {
                    batch_id,
                    descriptor_sha256,
                    descriptor: crate::batch_descriptor::Descriptor::parse(&bytes)?,
                    captured_pin: crate::model::IndexPin {
                        index_generation: generation.parse()?,
                        index_revision: u64::try_from(revision)?,
                    },
                })
            },
        )
        .transpose()
    }
}

pub fn artifact_file(dir: &Path, ordinal: u32) -> PathBuf {
    dir.join(format!("artifact-{ordinal}.scip"))
}

/// The staged copy of the expansion sidecar paired with artifact `ordinal` (#1690 B2).
pub fn extension_file(dir: &Path, ordinal: u32) -> PathBuf {
    dir.join(format!("artifact-{ordinal}.rax.json"))
}

fn tree_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.metadata().ok())
                .filter(|metadata| metadata.is_file())
                .map(|metadata| metadata.len())
                .sum()
        })
        .unwrap_or(0)
}

fn index_files_bytes(index_dir: &Path) -> u64 {
    ["index.db", "index.db-wal", "index.db-shm"]
        .iter()
        .filter_map(|name| std::fs::metadata(index_dir.join(name)).ok())
        .map(|metadata| metadata.len())
        .sum()
}

/// Measures the stage against the staging and operation-growth limits.
#[derive(Debug, Clone)]
pub struct StageBudget {
    dir: PathBuf,
    index_dir: PathBuf,
    baseline: u64,
    staging_bytes: u64,
    disk_growth_bytes: u64,
}

impl StageBudget {
    /// Charges `reserved` staged bytes and measures the stage once [`WITNESS_CHECK_BYTES`]
    /// (or an eighth of the staging limit, if smaller) have accumulated in `unchecked`.
    pub(crate) fn charge(
        &self,
        unchecked: &mut u64,
        reserved: u64,
    ) -> std::result::Result<(), ScipCaptureError> {
        *unchecked = unchecked.saturating_add(reserved);
        if *unchecked >= WITNESS_CHECK_BYTES.min(self.staging_bytes / 8) {
            *unchecked = 0;
            self.check()?;
        }
        Ok(())
    }

    pub fn check(&self) -> std::result::Result<(), ScipCaptureError> {
        let staged = tree_bytes(&self.dir);
        if staged > self.staging_bytes {
            return Err(ScipCaptureError::LimitExceeded("staging bytes".into()));
        }
        let live = index_files_bytes(&self.index_dir).saturating_add(staged);
        if live.saturating_sub(self.baseline) > self.disk_growth_bytes {
            return Err(ScipCaptureError::LimitExceeded(
                "operation disk growth".into(),
            ));
        }
        Ok(())
    }
}

/// Owner of one operation's stage directory. Dropping it removes only its own exact path.
pub struct Stage {
    dir: PathBuf,
    index_dir: PathBuf,
    baseline: u64,
    conn: Option<Connection>,
    /// Statements run in one stage transaction until [`Stage::commit_batch`] or a release.
    batched: bool,
}

/// A unit's own stage transaction. It is a savepoint so it nests inside a batch
/// ([`Stage::begin_batch`]); outside one it begins and commits like `BEGIN`/`COMMIT`.
pub const UNIT_BEGIN: &str = "SAVEPOINT stage_unit";
/// Ends a unit transaction begun with [`UNIT_BEGIN`].
pub const UNIT_COMMIT: &str = "RELEASE stage_unit";
/// Abandons a unit transaction begun with [`UNIT_BEGIN`].
pub const UNIT_ROLLBACK: &str = "ROLLBACK TO stage_unit; RELEASE stage_unit";

fn open_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).context("stage open")?;
    conn.set_prepared_statement_cache_capacity(128);
    // Stage statements are cached and rebound per row; a plan fixed at prepare time avoids
    // re-preparing them whenever a bound LIMIT or small integer changes.
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
        true,
    )
    .context("stage pragmas")?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA temp_store=FILE; PRAGMA cache_size=-{STAGE_CACHE_KIB};"
    ))
    .context("stage pragmas")?;
    conn.execute_batch(SCRATCH_SCHEMA)
        .context("stage scratch")?;
    cap_scratch(&conn).context("stage scratch")?;
    Ok(conn)
}

impl Stage {
    /// Creates the stage directory under `index_dir` and `stage.db` with its full schema.
    pub fn create(index_dir: &Path, request_id: &str, incarnation: &str) -> Result<Self> {
        let mut schema = [STAGE_SCHEMA, CLAIMS_ORDER].concat();
        CLAIM_INDEXES
            .iter()
            .for_each(|(sql, _)| schema.push_str(sql));
        schema.extend(OUTPUT_INDEXES);
        Self::create_with(index_dir, request_id, incarnation, &schema)
    }

    /// [`Self::create`] for a batch whose rows are all written before anything reads them by a
    /// digest, proof ID or symbol (#2093). Keeping those indexes up to date row by row costs
    /// more than building them at the end, since their keys are hashes. The owner runs
    /// [`build_claim_indexes`] after the last claim, and the join [`build_output_indexes`]
    /// after the last output row, or before the first if it runs in units.
    pub(crate) fn create_for_load(
        index_dir: &Path,
        request_id: &str,
        incarnation: &str,
    ) -> Result<Self> {
        let schema = [STAGE_SCHEMA, CLAIMS_ORDER_UNIQUE].concat();
        Self::create_with(index_dir, request_id, incarnation, &schema)
    }

    fn create_with(
        index_dir: &Path,
        request_id: &str,
        incarnation: &str,
        schema: &str,
    ) -> Result<Self> {
        let dir = index_dir.join(stage_dir_name(request_id, incarnation)?);
        let baseline = index_files_bytes(index_dir);
        std::fs::create_dir(&dir).context("stage directory")?;
        let mut stage = Stage {
            dir,
            index_dir: index_dir.to_owned(),
            baseline,
            conn: None,
            batched: false,
        };
        let conn = open_connection(&stage.db_path())?;
        conn.execute_batch(schema).context("stage schema")?;
        stage.conn = Some(conn);
        Ok(stage)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn db_path(&self) -> PathBuf {
        self.dir.join(STAGE_DB)
    }

    pub fn artifact_path(&self, ordinal: u32) -> PathBuf {
        artifact_file(&self.dir, ordinal)
    }

    pub fn extension_path(&self, ordinal: u32) -> PathBuf {
        extension_file(&self.dir, ordinal)
    }

    /// The stage connection, opened on first use and again after `release_connection`.
    pub fn conn(&mut self) -> Result<&Connection> {
        if self.conn.is_none() {
            self.conn = Some(open_connection(&self.db_path())?);
        }
        let conn = self.conn.as_ref().expect("stage connection just opened");
        if self.batched && conn.is_autocommit() {
            conn.execute_batch("BEGIN")?;
        }
        Ok(conn)
    }

    /// Runs every later statement in one stage transaction until [`Self::commit_batch`] or
    /// [`Self::release_connection`]. The stage has no journal: this saves a lock, page write
    /// and unlock per row, and a commit keeps every statement executed, as autocommit would.
    pub fn begin_batch(&mut self) {
        self.batched = true;
    }

    /// Commits the batch transaction, if one is open, and ends batching.
    pub fn commit_batch(&mut self) -> rusqlite::Result<()> {
        self.batched = false;
        match self.conn.as_ref() {
            Some(conn) if !conn.is_autocommit() => conn.execute_batch("COMMIT"),
            _ => Ok(()),
        }
    }

    /// Measures the stage against its limits after writing an open batch's dirty pages to
    /// the file: inside a batch the file lengths do not yet include them. The batch goes on;
    /// the next statement begins a new one.
    pub fn check_flushed(&mut self, limits: &BatchLimits) -> Result<()> {
        if let Some(conn) = self.conn.as_ref()
            && !conn.is_autocommit()
        {
            conn.execute_batch("COMMIT")?;
        }
        self.budget(limits).check()?;
        Ok(())
    }

    /// [`StageBudget::charge`] for this stage, measuring it with [`Self::check_flushed`].
    pub fn charge_flushed(
        &mut self,
        limits: &BatchLimits,
        unchecked: &mut u64,
        reserved: u64,
    ) -> Result<()> {
        *unchecked = unchecked.saturating_add(reserved);
        if *unchecked >= WITNESS_CHECK_BYTES.min(limits.staging_bytes / 8) {
            *unchecked = 0;
            self.check_flushed(limits)?;
        }
        Ok(())
    }

    /// Drops the connection. The publishing writer attaches `stage.db` only after this.
    /// An open batch is committed first; its error is the owner's to read from
    /// [`Self::commit_batch`], which a slice owner calls before releasing.
    pub fn release_connection(&mut self) {
        let _ = self.commit_batch();
        self.conn = None;
    }

    pub fn has_connection(&self) -> bool {
        self.conn.is_some()
    }

    pub fn bytes(&self) -> u64 {
        tree_bytes(&self.dir)
    }

    pub fn budget(&self, limits: &BatchLimits) -> StageBudget {
        StageBudget {
            dir: self.dir.clone(),
            index_dir: self.index_dir.clone(),
            baseline: self.baseline,
            staging_bytes: limits.staging_bytes,
            disk_growth_bytes: limits.disk_growth_bytes,
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.conn = None;
        if let Err(error) = std::fs::remove_dir_all(&self.dir)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let _ = writeln!(
                std::io::stderr(),
                "trellis: cannot remove semantic stage {}: {error}",
                self.dir.display()
            );
        }
    }
}

/// Removes every `semantic-stage-*` entry under `index_dir`. Called once at startup, before
/// the first claim, when no attempt can be active. Failures go to stderr and do not stop the
/// worker. Returns how many entries were removed.
pub fn remove_abandoned_semantic_stages(index_dir: &Path) -> usize {
    let entries = match std::fs::read_dir(index_dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                let _ = writeln!(
                    std::io::stderr(),
                    "trellis: cannot scan {} for abandoned semantic stages: {error}",
                    index_dir.display()
                );
            }
            return 0;
        }
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGE_PREFIX)
        {
            continue;
        }
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let result = if is_dir {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match result {
            Ok(()) => removed += 1,
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "trellis: cannot remove abandoned semantic stage {}: {error}",
                    path.display()
                );
            }
        }
    }
    removed
}

/// Charges serialization before allocating the private event payload.
fn serialized_len(value: &impl serde::Serialize, limit: u64) -> Result<u64> {
    struct Counter {
        bytes: u64,
        limit: u64,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.bytes = self.bytes.saturating_add(bytes.len() as u64);
            if self.bytes > self.limit {
                return Err(std::io::Error::other("witness serialization limit"));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, limit };
    let result = serde_json::to_writer(&mut counter, value);
    if counter.bytes > limit {
        return Err(ScipCaptureError::LimitExceeded("unit expansion bytes".into()).into());
    }
    result?;
    Ok(counter.bytes)
}

/// Serializes `value` into a buffer that may grow only to `limit` bytes; past it the payload
/// is `unit expansion bytes`, as [`serialized_len`] would have charged it.
fn serialized_bounded(value: &impl serde::Serialize, limit: u64) -> Result<String> {
    struct Bounded {
        bytes: Vec<u8>,
        limit: u64,
        exceeded: bool,
    }
    impl std::io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if (self.bytes.len() as u64).saturating_add(bytes.len() as u64) > self.limit {
                self.exceeded = true;
                return Err(std::io::Error::other("witness serialization limit"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut buffer = Bounded {
        bytes: Vec::new(),
        limit,
        exceeded: false,
    };
    let result = serde_json::to_writer(&mut buffer, value);
    if buffer.exceeded {
        return Err(ScipCaptureError::LimitExceeded("unit expansion bytes".into()).into());
    }
    result?;
    Ok(String::from_utf8(buffer.bytes)?)
}

pub(crate) fn charge_witness_row(conn: &Connection, limits: &BatchLimits) -> Result<()> {
    let changed = conn
        .prepare_cached(
            "UPDATE witness_state SET staged_rows=staged_rows+1 WHERE singleton=1 AND staged_rows<?1",
        )?
        .execute([i64::try_from(limits.staged_rows)?])?;
    if changed != 1 {
        return Err(ScipCaptureError::LimitExceeded("staged rows".into()).into());
    }
    Ok(())
}

/// One bounded page writer. It owns no main-index connection or source reconstruction.
pub(crate) struct WitnessStageWriter<'a> {
    conn: &'a Connection,
    budget: StageBudget,
    limits: &'a BatchLimits,
    counters: &'a mut crate::semantic_batch::counters::BatchCounters,
    changes_before: u64,
    /// Reserved bytes staged since the last directory-size check.
    unchecked: u64,
    /// The reused source this writer has seen open; its later rows skip the probe.
    open_source: Option<i64>,
}

/// Rows re-measure the stage directory after this many reserved bytes (or an eighth of the
/// staging limit, if smaller); each writer and every completion measures it too. Walking
/// the directory per row cost more than staging the row.
pub(crate) const WITNESS_CHECK_BYTES: u64 = 1 << 20;

impl<'a> WitnessStageWriter<'a> {
    pub(crate) fn new(
        stage: &'a mut Stage,
        limits: &'a BatchLimits,
        counters: &'a mut crate::semantic_batch::counters::BatchCounters,
    ) -> Result<Self> {
        let budget = stage.budget(limits);
        budget.check()?;
        let conn = stage.conn()?;
        Ok(Self {
            conn,
            budget,
            limits,
            counters,
            changes_before: conn.total_changes(),
            unchecked: 0,
            open_source: None,
        })
    }

    fn row_check(&mut self, reserved: u64) -> Result<()> {
        self.budget.charge(&mut self.unchecked, reserved)?;
        Ok(())
    }

    fn payload(&mut self, value: &impl serde::Serialize) -> Result<(String, u64)> {
        // One serialization: the buffer may grow only to the largest payload whose doubled
        // reservation still fits the unit expansion limit.
        let body = serialized_bounded(value, self.limits.unit_expansion_bytes / 2)?;
        let length = body.len() as u64;
        let reservation = length.saturating_mul(2);
        charge_witness_row(self.conn, self.limits)?;
        self.row_check(reservation)?;
        self.counters.retained_admission_bytes_high_water = self
            .counters
            .retained_admission_bytes_high_water
            .max(reservation);
        Ok((body, length))
    }

    pub(crate) fn stage_source_witness(
        &mut self,
        source_ord: i64,
        witness: &crate::store::native_first::witness::OriginalSourceWitness,
    ) -> Result<()> {
        ensure!(
            witness.captured_version == witness.current_version,
            "witness source version mismatch"
        );
        self.header(source_ord, "reused", witness)
    }

    /// A reused source whose published rows S copies (#669 H1): no original rows are staged
    /// and the join does not settle it; the publisher copies its basis tuple.
    pub(crate) fn stage_copied_source(
        &mut self,
        source_ord: i64,
        witness: &crate::store::native_first::witness::OriginalSourceWitness,
    ) -> Result<()> {
        ensure!(
            witness.captured_version == witness.current_version,
            "witness source version mismatch"
        );
        self.header(source_ord, "copied", witness)?;
        self.finish_source_witness(source_ord)
    }

    pub(crate) fn stage_witness_coverage(
        &mut self,
        source_ord: i64,
        coverage: &crate::store::native_first::witness::CoverageInput,
        decision: &str,
    ) -> Result<()> {
        ensure!(
            matches!(decision, "changedBytes" | "newDocument"),
            "witness coverage decision"
        );
        self.header(source_ord, decision, coverage)
    }

    fn header(
        &mut self,
        source_ord: i64,
        decision: &str,
        value: &impl serde::Serialize,
    ) -> Result<()> {
        let (body, bytes) = self.payload(value)?;
        self.conn.execute(
            "INSERT INTO source_witnesses(source_ord,decision,body) VALUES(?1,?2,?3)",
            params![source_ord, decision, body],
        )?;
        self.row_check(bytes)?;
        Ok(())
    }

    pub(crate) fn stage_original_row(
        &mut self,
        source_ord: i64,
        ordinal: i64,
        row: &crate::store::native_first::witness::OriginalRow,
    ) -> Result<()> {
        // Only this writer completes a source, so one probe per source and writer holds.
        let open = self.open_source == Some(source_ord)
            || self.conn.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM source_witnesses WHERE source_ord=?1 AND decision='reused' AND complete=0)",
            )?.query_row([source_ord], |row| row.get(0))?;
        ensure!(open && ordinal >= 0, "witness association source not open");
        self.open_source = Some(source_ord);
        let (body, bytes) = self.payload(row)?;
        self.conn
            .prepare_cached("INSERT INTO original_associations VALUES(?1,?2,?3,?4)")?
            .execute(params![source_ord, ordinal, body, i64::try_from(bytes)?])?;
        self.row_check(bytes)?;
        Ok(())
    }

    pub(crate) fn finish_source_witness(&mut self, source_ord: i64) -> Result<()> {
        ensure!(
            self.conn.execute(
                "UPDATE source_witnesses SET complete=1 WHERE source_ord=?1 AND complete=0",
                [source_ord],
            )? == 1,
            "witness source completion"
        );
        self.open_source = None;
        self.budget.check()?;
        Ok(())
    }

    pub(crate) fn stage_internal_symbol(
        &mut self,
        key: &crate::semantic_records::SymbolKey,
    ) -> Result<()> {
        // Scopes are represented exactly as in the original semantic SymbolKey.
        let scope = match key.scope {
            crate::semantic_records::SymbolScope::Global => 0,
            crate::semantic_records::SymbolScope::Document => 1,
            crate::semantic_records::SymbolScope::Target => 2,
        };
        let (language, path) = key
            .document
            .as_ref()
            .map(|document| (document.language.as_str(), document.path.as_str()))
            .unwrap_or(("", ""));
        let bytes = serialized_len(key, self.limits.unit_expansion_bytes)?;
        self.counters.retained_admission_bytes_high_water =
            self.counters.retained_admission_bytes_high_water.max(bytes);
        charge_witness_row(self.conn, self.limits)?;
        self.row_check(bytes.saturating_mul(2))?;
        self.conn
            .prepare_cached(
                "INSERT INTO witness_internal_symbols VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            )?
            .execute(params![scope, language, path, key.symbol])?;
        Ok(())
    }

    pub(crate) fn finish_internal_symbols(&mut self) -> Result<()> {
        ensure!(self.conn.execute(
            "UPDATE witness_state SET internal_symbols_complete=1 WHERE singleton=1 AND internal_symbols_complete=0", [],
        )? == 1, "witness internal symbol completion");
        self.budget.check()?;
        Ok(())
    }
}

impl Drop for WitnessStageWriter<'_> {
    fn drop(&mut self) {
        self.counters.retained_admission_units += 1;
        self.counters.retained_admission_rows_high_water = self
            .counters
            .retained_admission_rows_high_water
            .max(self.conn.total_changes() - self.changes_before);
    }
}

/// Both metadata routes must resolve every emitted provenance row, never silently drop it.
pub(crate) fn check_proof_identity_closure(conn: &Connection) -> Result<()> {
    let invalid: bool = conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id<=0) OR
         EXISTS(SELECT 1 FROM claims c WHERE EXISTS(SELECT 1 FROM witness_proofs w WHERE w.proof_id=c.proof_id)) OR
         EXISTS(SELECT 1 FROM claims c WHERE EXISTS(SELECT 1 FROM witness_proofs w WHERE w.artifact=c.artifact AND w.fact_digest=c.fact_digest)) OR
         EXISTS(SELECT 1 FROM out_provenance p WHERE NOT EXISTS(SELECT 1 FROM proof_identities i WHERE i.identity_id=p.claim_id))")?.query_row(
        [], |row| row.get(0),
    )?;
    ensure!(!invalid, "staged proof identity closure");
    Ok(())
}

/// `claims.presence` bit of a definition occurrence's symbol.
pub const PRESENCE_DECLARED: i64 = 1;
/// `claims.presence` bit of a symbol-information claim's symbol.
pub const PRESENCE_INFORMATION: i64 = 2;

/// The symbol presence a claim contributes, as the join's discovery records it: the symbol of
/// a symbol-information claim, and of an occurrence whose roles include the definition bit. A
/// claim the join would reject (no symbol, invalid roles) contributes none; the join fails it.
/// Whether the symbol information claim with proof ID `?1` defines a key its artifact shares
/// (#1602): its key has another claim, or its non-local symbol has a global claim and another.
/// Two keyed reads, whatever the number of claims.
pub(crate) const SHARED_INFORMATION: &str = "SELECT EXISTS(SELECT 1 FROM claims c JOIN info_keys k \
     ON k.artifact=c.artifact AND k.symbol=c.symbol AND k.scope=CASE WHEN substr(c.symbol,1,6)='local ' \
     THEN c.source_ord ELSE COALESCE(c.target_root,-1) END WHERE c.proof_id=?1 AND k.claims>1) \
     OR EXISTS(SELECT 1 FROM claims c JOIN info_symbols s ON s.artifact=c.artifact AND s.symbol=c.symbol \
     WHERE c.proof_id=?1 AND s.global>0 AND s.total>1)";

/// Whether the non-local symbol information claim with proof ID `?1`, which its artifact
/// shares, still shares its key at a rejoin's destination (#1611): another claim of its key,
/// or of its symbol when either is global, belongs to a document whose bytes the destination
/// keeps (`nat_docs` revision 1 has it with revision 0's content hash). A local key's claims
/// all belong to its own document, which the destination keeps whenever it joins the claim,
/// so it is never re-decided. Each branch seeks the claims of one key or one symbol's global
/// claims, so the work is the key's claims the destination dropped, plus one.
pub(crate) const SHARED_AT_DESTINATION: &str = "SELECT EXISTS(SELECT 1 FROM claims m \
     JOIN claims o ON o.symbol=m.symbol AND o.presence=2 AND o.target_root IS m.target_root \
     WHERE m.proof_id=?1 AND o.artifact=m.artifact AND o.claim_id<>m.claim_id AND EXISTS(\
     SELECT 1 FROM sources s JOIN nat_docs a ON a.rev=0 AND a.language=s.language AND a.path=s.path \
     JOIN nat_docs b ON b.rev=1 AND b.language=s.language AND b.path=s.path \
     WHERE s.ord=o.source_ord AND b.content_hash=a.content_hash)) \
     OR EXISTS(SELECT 1 FROM claims m JOIN claims o ON o.symbol=m.symbol AND o.presence=2 \
     AND o.target_root IS NULL WHERE m.proof_id=?1 AND m.target_root IS NOT NULL \
     AND o.artifact=m.artifact AND EXISTS(\
     SELECT 1 FROM sources s JOIN nat_docs a ON a.rev=0 AND a.language=s.language AND a.path=s.path \
     JOIN nat_docs b ON b.rev=1 AND b.language=s.language AND b.path=s.path \
     WHERE s.ord=o.source_ord AND b.content_hash=a.content_hash)) \
     OR EXISTS(SELECT 1 FROM claims m JOIN claims o ON o.symbol=m.symbol AND o.presence=2 \
     WHERE m.proof_id=?1 AND m.target_root IS NULL AND o.artifact=m.artifact \
     AND o.claim_id<>m.claim_id AND EXISTS(\
     SELECT 1 FROM sources s JOIN nat_docs a ON a.rev=0 AND a.language=s.language AND a.path=s.path \
     JOIN nat_docs b ON b.rev=1 AND b.language=s.language AND b.path=s.path \
     WHERE s.ord=o.source_ord AND b.content_hash=a.content_hash))";

/// Counts the symbol information claim `?1` toward its key (#1602).
const COUNT_INFORMATION_KEY: &str = "INSERT INTO info_keys(artifact,symbol,scope,claims) \
     SELECT c.artifact,c.symbol,CASE WHEN substr(c.symbol,1,6)='local ' THEN c.source_ord \
     ELSE COALESCE(c.target_root,-1) END,1 FROM claims c WHERE c.claim_id=?1 \
     ON CONFLICT(artifact,symbol,scope) DO UPDATE SET claims=claims+1";

/// Counts the non-local symbol information claim `?1` toward its symbol (#1602).
const COUNT_INFORMATION_SYMBOL: &str = "INSERT INTO info_symbols(artifact,symbol,global,total) \
     SELECT c.artifact,c.symbol,c.target_root IS NULL,1 FROM claims c \
     WHERE c.claim_id=?1 AND substr(c.symbol,1,6)<>'local ' \
     ON CONFLICT(artifact,symbol) DO UPDATE SET global=global+excluded.global,total=total+1";

#[cfg(feature = "test-support")]
pub(crate) fn shared_information_sql() -> [&'static str; 4] {
    [
        SHARED_INFORMATION,
        SHARED_AT_DESTINATION,
        COUNT_INFORMATION_KEY,
        COUNT_INFORMATION_SYMBOL,
    ]
}

pub fn claim_presence(claim: &CapturedClaim) -> (Option<&str>, i64) {
    let raw = &claim.envelope.raw;
    match claim.envelope.record_kind.as_str() {
        "symbolInformation" => match raw["symbol"].as_str() {
            Some(symbol) => (Some(symbol), PRESENCE_INFORMATION),
            None => (None, 0),
        },
        "occurrence" => match (raw["symbol"].as_str(), raw["symbolRoles"].as_u64()) {
            (Some(symbol), Some(roles)) if !symbol.is_empty() && roles & 1 != 0 => {
                (Some(symbol), PRESENCE_DECLARED)
            }
            _ => (None, 0),
        },
        _ => (None, 0),
    }
}

/// A staged claim's canonical envelope, decoded straight into its fields: only `raw` becomes
/// a `Value`, and no envelope object or key is built and dropped (#1435). The join's size
/// prepass (`claim_size::measure`) has already admitted the exact canonical shape.
#[derive(serde::Deserialize)]
struct StagedEnvelope {
    #[serde(rename = "cargoTarget", default)]
    cargo_target: Option<StagedCargoTarget>,
    #[serde(rename = "positionEncoding", default)]
    position_encoding: u64,
    #[serde(default)]
    raw: serde_json::Value,
    #[serde(rename = "recordKind")]
    record_kind: String,
    #[serde(rename = "relativePath")]
    relative_path: String,
}

#[derive(serde::Deserialize)]
struct StagedCargoTarget {
    kind: String,
    package: String,
    root: String,
    version: Option<String>,
}

/// Rebuilds the staged join's view of a claim from its staged row: the parsed envelope and
/// identity, decoded from the row's borrowed canonical bytes. The join never reads the
/// canonical bytes again (they stay in the stage), so the claim does not keep a copy.
pub(crate) fn claim_from_stage(
    canonical_bytes: &[u8],
    fact_digest: String,
    proof_id: String,
    language: String,
    artifact_hash: String,
) -> Result<CapturedClaim> {
    // One UTF-8 check of the whole envelope, instead of one for each string it holds.
    let text = std::str::from_utf8(canonical_bytes).context("staged claim")?;
    let envelope: StagedEnvelope = serde_json::from_str(text).context("staged claim")?;
    let position_encoding = u8::try_from(envelope.position_encoding)?;
    let cargo_target = envelope
        .cargo_target
        .map(|target| {
            crate::scip_raw::CapturedScipFactV1::checked_cargo_target(
                crate::scip_raw::cargo_targets::CargoTarget {
                    kind: target.kind,
                    root: target.root,
                    package: target.package,
                    version: target.version,
                },
            )
        })
        .transpose()?;
    Ok(CapturedClaim {
        envelope: crate::scip_raw::CapturedScipFactV1 {
            format_version: 1,
            record_kind: envelope.record_kind,
            relative_path: envelope.relative_path,
            position_encoding,
            raw: envelope.raw,
            cargo_target,
        },
        canonical_bytes: Vec::new(),
        fact_digest,
        captured_proof_id: proof_id,
        language,
        artifact_hash,
    })
}

/// A staged source row that a coverage row assigned to one artifact.
pub struct Assigned {
    pub ord: i64,
    pub content_hash: String,
    pub byte_length: usize,
    pub language: String,
}

/// The source at `path` if coverage assigned it to `artifact`. Two assigned sources at one
/// path (one per language) are an ambiguous artifact document path.
pub fn lookup_assigned(
    conn: &Connection,
    artifact: u32,
    path: &str,
) -> std::result::Result<Option<Assigned>, StageLookupError> {
    let mut statement = conn.prepare_cached(
        "SELECT s.ord, s.content_hash, s.byte_length, s.language FROM sources s JOIN coverage c ON c.source_ord=s.ord \
         WHERE s.path=?1 AND c.artifact=?2 LIMIT 2",
    )?;
    let mut rows = statement.query(params![path, artifact])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let assigned = Assigned {
        ord: row.get(0)?,
        content_hash: row.get(1)?,
        byte_length: row.get::<_, i64>(2)? as usize,
        language: row.get(3)?,
    };
    if rows.next()?.is_some() {
        return Err(StageLookupError::Ambiguous);
    }
    Ok(Some(assigned))
}

/// Why `lookup_assigned` found no single source.
#[derive(Debug)]
pub enum StageLookupError {
    Storage(rusqlite::Error),
    Ambiguous,
}

impl std::fmt::Display for StageLookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(error) => error.fmt(f),
            Self::Ambiguous => f.write_str("ambiguous document path"),
        }
    }
}

impl std::error::Error for StageLookupError {}

impl From<rusqlite::Error> for StageLookupError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkTotals {
    pub documents: u64,
    pub claims: u64,
}

/// Stages one artifact's claims. A repeated claim is staged once. A digest collision and a
/// proof ID clash stay typed: here in a stage with all its indexes, in [`build_claim_indexes`]
/// in one made by [`Stage::create_for_load`].
pub struct StageClaimSink<'c> {
    conn: &'c Connection,
    budget: &'c StageBudget,
    artifact: u32,
    current: Option<i64>,
    totals: SinkTotals,
    rows_since_check: u64,
    fault: Option<anyhow::Error>,
}

fn stage_storage() -> ScipCaptureError {
    ScipCaptureError::InvalidArtifact("stage storage".into())
}

impl<'c> StageClaimSink<'c> {
    pub fn new(conn: &'c Connection, budget: &'c StageBudget, artifact: u32) -> Self {
        Self {
            conn,
            budget,
            artifact,
            current: None,
            totals: SinkTotals {
                documents: 0,
                claims: 0,
            },
            rows_since_check: 0,
            fault: None,
        }
    }

    /// The storage error behind a `stage storage` rejection, if the sink hit one.
    pub fn take_fault(&mut self) -> Option<anyhow::Error> {
        self.fault.take()
    }

    fn record<T>(
        &mut self,
        result: rusqlite::Result<T>,
    ) -> std::result::Result<T, ScipCaptureError> {
        result.map_err(|error| {
            self.fault = Some(anyhow::Error::new(error).context("stage write"));
            stage_storage()
        })
    }

    /// Adds the extension claims of the already staged document `ord` in one unit, and their
    /// number to the artifact's claim count (#1690). One claim is held at a time.
    pub(crate) fn stage_extensions(
        &mut self,
        ord: i64,
        claims: impl IntoIterator<Item = std::result::Result<CapturedClaim, ScipCaptureError>>,
    ) -> Result<()> {
        let before = self.totals.claims;
        self.conn.execute_batch(UNIT_BEGIN)?;
        self.current = Some(ord);
        for claim in claims {
            if let Err(error) = claim.and_then(|claim| self.claim(claim)) {
                return Err(self.take_fault().unwrap_or_else(|| error.into()));
            }
        }
        self.current = None;
        self.conn.execute(
            "UPDATE artifacts SET claims=claims+?2 WHERE ordinal=?1",
            params![self.artifact, (self.totals.claims - before) as i64],
        )?;
        self.conn.execute_batch(UNIT_COMMIT)?;
        if self.rows_since_check >= STAGE_CHECK_ROWS {
            self.rows_since_check = 0;
            self.budget.check()?;
        }
        Ok(())
    }

    /// Writes the artifact's document and claim counts and ends the sink.
    pub fn finish(self) -> Result<SinkTotals> {
        self.conn
            .execute(
                "UPDATE artifacts SET documents=?2, claims=?3 WHERE ordinal=?1",
                params![
                    self.artifact,
                    self.totals.documents as i64,
                    self.totals.claims as i64
                ],
            )
            .context("stage artifact totals")?;
        Ok(self.totals)
    }
}

/// Whether the document already has this claim.
pub(crate) const REPEATED_CLAIM: &str =
    "SELECT 1 FROM claims WHERE source_ord=?1 AND canonical_bytes=?2 AND fact_digest=?3";

impl ClaimSink for StageClaimSink<'_> {
    fn skipped_document(
        &mut self,
        symbols: Option<&[(String, bool)]>,
    ) -> std::result::Result<(), ScipCaptureError> {
        let Some(symbols) = symbols else {
            let given_up = give_up_scan(self.conn);
            self.record(given_up)?;
            return Ok(());
        };
        let conn = self.conn;
        let written = scratch_write(conn, || {
            let mut statement = conn.prepare_cached(
                "INSERT INTO scratch.delta_prior_symbols VALUES(?1,?2) \
                 ON CONFLICT(symbol) DO UPDATE SET defined=defined|excluded.defined",
            )?;
            for (symbol, defined) in symbols {
                statement.execute(params![symbol, defined])?;
            }
            Ok(())
        });
        self.record(written)?;
        Ok(())
    }

    fn begin_document(
        &mut self,
        doc: &UnitDocument<'_>,
    ) -> std::result::Result<(), ScipCaptureError> {
        let begun = self.conn.execute_batch(UNIT_BEGIN);
        self.record(begun)?;
        let found = match lookup_assigned(self.conn, self.artifact, doc.path) {
            Ok(found) => found,
            Err(StageLookupError::Ambiguous) => {
                return Err(ScipCaptureError::InvalidArtifact(
                    "ambiguous document path".into(),
                ));
            }
            Err(StageLookupError::Storage(error)) => self.record(Err(error))?,
        };
        self.current = found.map(|assigned| assigned.ord);
        let Some(ord) = self.current else {
            return Ok(());
        };
        let inserted = self.conn.prepare_cached(
            "INSERT INTO documents(source_ord, artifact, path, wire_digest, capped) VALUES(?1,?2,?3,?4,?5)",
        );
        let inserted = inserted.and_then(|mut statement| {
            statement.execute(params![
                ord,
                self.artifact,
                doc.path,
                doc.wire_digest,
                crate::scip_raw::DocumentCap::code(doc.cap)
            ])
        });
        match inserted {
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == ErrorCode::ConstraintViolation =>
            {
                Err(ScipCaptureError::InvalidArtifact(
                    "duplicate document path".into(),
                ))
            }
            other => self.record(other).map(|_| ()),
        }
    }

    fn claim(&mut self, claim: CapturedClaim) -> std::result::Result<(), ScipCaptureError> {
        let Some(ord) = self.current else {
            return Err(stage_storage());
        };
        let inserted = self.conn.prepare_cached(
            "INSERT INTO claims(artifact, source_ord, record_kind, fact_digest, proof_id, canonical_bytes, symbol, presence, target_root, target_lib, target_package, target_version) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,CASE WHEN ?9 IS NULL THEN NULL ELSE (SELECT ord FROM sources WHERE language=?10 AND path=?9) END,?11,?12,?13) ON CONFLICT DO NOTHING",
        );
        let (symbol, presence) = claim_presence(&claim);
        let target = claim.envelope.cargo_target.as_ref();
        let changed = inserted.and_then(|mut statement| {
            statement.execute(params![
                self.artifact,
                ord,
                claim.envelope.record_kind,
                claim.fact_digest,
                claim.captured_proof_id,
                claim.canonical_bytes,
                symbol,
                presence,
                target.map(|t| t.root.as_str()),
                claim.language,
                target.is_some_and(|t| t.is_lib()),
                target.map(|t| t.package.as_str()),
                target.and_then(|t| t.version.as_deref())
            ])
        });
        if self.record(changed)? == 0 {
            // Every stage can look up a repeat by `claims_order`.
            let repeated = self
                .conn
                .prepare_cached(REPEATED_CLAIM)
                .and_then(|mut statement| {
                    statement.exists(params![ord, claim.canonical_bytes, claim.fact_digest])
                });
            if self.record(repeated)? {
                return Ok(());
            }
            let stored = self.conn.prepare_cached(
                "SELECT canonical_bytes FROM claims WHERE artifact=?1 AND fact_digest=?2",
            );
            let stored = stored.and_then(|mut statement| {
                statement
                    .query_row(params![self.artifact, claim.fact_digest], |row| {
                        row.get::<_, Vec<u8>>(0)
                    })
                    .optional()
            });
            // Any other ignored insert is a digest collision, or a proof ID already held by a
            // different claim (`claims_proof`), as the in-memory path types.
            match self.record(stored)? {
                Some(bytes) if bytes == claim.canonical_bytes => {}
                Some(_) => return Err(ScipCaptureError::DigestCollision),
                None => return Err(ScipCaptureError::NonUniqueProof),
            }
        } else {
            self.totals.claims += 1;
            self.rows_since_check += 1;
            if presence == PRESENCE_INFORMATION {
                // Each distinct symbol information counts once toward its key (#1602).
                let id = self.conn.last_insert_rowid();
                let counted = self
                    .conn
                    .prepare_cached(COUNT_INFORMATION_KEY)
                    .and_then(|mut statement| statement.execute([id]))
                    .and_then(|_| {
                        self.conn
                            .prepare_cached(COUNT_INFORMATION_SYMBOL)
                            .and_then(|mut statement| statement.execute([id]))
                    });
                self.record(counted)?;
            }
        }
        Ok(())
    }

    fn lost_definition(&mut self, symbol: &str) -> std::result::Result<(), ScipCaptureError> {
        let inserted = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO lost_definitions VALUES(?1)")
            .and_then(|mut statement| statement.execute([symbol]));
        self.rows_since_check += self.record(inserted)? as u64;
        Ok(())
    }

    fn end_document(&mut self) -> std::result::Result<(), ScipCaptureError> {
        let committed = self.conn.execute_batch(UNIT_COMMIT);
        self.record(committed)?;
        self.current = None;
        self.totals.documents += 1;
        if self.rows_since_check >= STAGE_CHECK_ROWS {
            self.rows_since_check = 0;
            self.budget.check()?;
        }
        Ok(())
    }
}
