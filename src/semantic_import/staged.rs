//! The staged join backend: claims, native facts, compact global indexes and output rows live
//! in `stage.db`, and the native facts of one document at a time are served from a
//! byte-bounded LRU of document groups. The binding, ambiguity and rejoin rules are the ones
//! the in-memory backend runs; this module streams them one document at a time:
//!
//! 1. captured global discovery (`g_*` side 0: exact definitions and methods; symbol presence
//!    is the admitted claims' presence index);
//! 2. per captured document, its captured join and whole-document eligibility (`w_docs`);
//! 3. eligible destination global discovery (`g_*` side 1). A shared pin writes nothing here:
//!    its destination context is the eligible view of side 0;
//! 4. per destination document, both joins recomputed (once, when they must be equal) and
//!    settled into validated `out_*` rows and its coverage; then the SQL closure.
//!
//! Each pass runs in one stage transaction. No per-occurrence or per-fact corpus is persisted
//! between documents.
use super::{
    CoordinateMap, DestinationMutations, FunctionConstants, MeasuredFacts, Position, RoleSites,
    ScopedKey, TargetCallable, compose_join, document_coordinates,
    join_store::{
        BasisFor, Bytes, DocumentJoinState, GlobalJoinReads, JoinFacts, JoinSink, JoinStore,
        MethodSummary, OccurrenceRow, ProofIdentities, ProofRef, RelationshipRow,
    },
    keys::rust_crate_and_impl_type,
    mapped_range, occurrence_endpoints, range_endpoints, rejoin_provenance_id, source_role_sites,
};
use crate::{
    model::{CancelFlag, IndexPin},
    native_evidence as native,
    scip_raw::{CapturedClaim, ScipCaptureError},
    semantic_batch::{
        AdmittedBatch, BatchCounters, BatchLimits, JoinedBatch, LookupBudget,
        descriptor::{Descriptor, ProducerManifestHasher, basis_artifact_ordinal},
    },
    semantic_evidence::{self as semantic, EmissionHeader, EmissionValidator, RawClaimDocument},
    store::{
        NativeHeader, NativeReader, Store,
        batch_input::JoinParts,
        staging::{JOIN_TABLES, claim_from_stage, codec},
    },
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    rc::{Rc, Weak},
    sync::atomic::Ordering,
};

mod claim_size;
mod continuation;
pub(crate) use continuation::JoinContinuation;
pub(super) mod group_size;
pub(super) mod heap;
mod live;
mod settle;
pub(super) mod sizes;
mod split;
mod streaming;

mod witness;

pub(super) mod target_size;
use live::{LiveBudget, Reservation};

const DOCUMENT_SQL: &str =
    "SELECT ord, language, path FROM nat_docs WHERE rev=?1 AND ord>?2 ORDER BY ord LIMIT 128";
const REVERSE_DOCUMENT_SQL: &str =
    "SELECT ord, language, path FROM nat_docs WHERE rev=?1 AND ord<?2 ORDER BY ord DESC LIMIT 128";

/// The ordered cursor queries of the join, for plan tests.
#[cfg(feature = "test-support")]
pub(crate) fn cursor_sql() -> Vec<String> {
    let mut queries = vec![
        document_claim_sql(false),
        document_claim_sql(true),
        document_extension_sql(false),
        document_extension_sql(true),
        DOCUMENT_SQL.to_owned(),
        REVERSE_DOCUMENT_SQL.to_owned(),
    ];
    queries.extend(streaming::cursor_sql());
    queries
}

/// The per-call target-callable probe (#470), for plan tests.
#[cfg(feature = "test-support")]
pub(crate) fn target_callable_sql() -> &'static str {
    streaming::target_callable_sql()
}

fn document_claim_sql(filtered: bool) -> String {
    format!(
        "{} WHERE s.language=?1 AND s.path=?2 AND c.record_kind<>'useExtension' \
         ORDER BY c.canonical_bytes,c.claim_id",
        claim_select(filtered)
    )
}

/// One document's `useExtension` claims (#1690). They annotate occurrence claims, so the join
/// reads them beside its claims, never among them.
fn document_extension_sql(filtered: bool) -> String {
    format!(
        "{} WHERE s.language=?1 AND s.path=?2 AND c.record_kind='useExtension'",
        claim_select(filtered)
    )
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn canonical_target(target: &semantic::Target) -> Result<Vec<u8>> {
    Ok(crate::native_ids::canonical(&serde_json::to_value(target)?))
}

/// Everything one staged join shares: the stage connection, the limits and their meters, the
/// document cache and the destination edits.
pub(super) struct JoinCtx<'a> {
    conn: &'a Connection,
    limits: BatchLimits,
    budget: RefCell<LookupBudget>,
    live: Rc<LiveBudget>,
    counters: RefCell<BatchCounters>,
    cache: RefCell<DocCache>,
    rows: Cell<u64>,
    /// `rows` by owning table: every charged attempt is filed under exactly one owner.
    ledger: RefCell<BTreeMap<&'static str, u64>>,
    /// Cumulative (lookup steps, row attempts) at the end of each pass, for the diagnostic.
    passes: RefCell<Vec<(&'static str, u64, u64)>>,
    /// Wall-clock pass timings for the opt-in diagnostics (#1656).
    timer: RefCell<crate::diagnostic_markers::PhaseTimer>,
    /// A delta join's copy scan, active during captured discovery (#1656).
    delta_scan: RefCell<Option<DeltaScan>>,
    /// The stage file size when the join started, the base of the output-bytes meter.
    stage_base: u64,
    mutations: DestinationMutations,
    cancel: CancelFlag,
    /// Whether a source of a language was not read (#576), by revision side and language.
    unread: RefCell<BTreeMap<(u8, String), bool>>,
    /// This unit's proof identities by proof ID ([`JoinCtx::proof_row`]).
    proofs: RefCell<ProofMemo>,
    /// Whether any name is in `lost_definitions` or `split_names` (#1995). Read at the first use,
    /// which every join meets only after it has filled `split_names`.
    incomplete_names: std::cell::OnceCell<bool>,
}

/// Proof identities one join unit has read, and the live reservation that owns their storage.
#[derive(Default)]
pub(super) struct ProofMemo {
    rows: HashMap<String, Option<Rc<ProofRow>>>,
    owner: Option<Reservation>,
}

impl ProofMemo {
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    /// The retained storage of one entry: its key, its row and strings, the `Rc` box, and two
    /// table slots, since a hash table holds up to twice its entries' capacity.
    fn entry_bytes(proof_id: &str, row: Option<&ProofRow>) -> Result<u64> {
        let row = row.map_or(Ok(0), |row| {
            sizes::sum(&[
                std::mem::size_of::<ProofRow>() as u64 + 2 * std::mem::size_of::<usize>() as u64,
                row.language.len() as u64,
                row.path.len() as u64,
                row.record_kind.len() as u64,
                row.fact_digest.len() as u64,
                row.artifact_hash.len() as u64,
            ])
        })?;
        sizes::sum(&[
            proof_id.len() as u64,
            row,
            sizes::map_entries::<String, Option<Rc<ProofRow>>>(2)?,
        ])
    }
}

/// One staged proof identity (`proof_identities`) with its source and artifact.
pub(super) struct ProofRow {
    pub(super) language: String,
    pub(super) path: String,
    pub(super) record_kind: String,
    pub(super) fact_digest: String,
    pub(super) artifact_hash: String,
    pub(super) claim_id: i64,
    pub(super) capture_id: Option<i64>,
}

/// Proof identities one unit keeps in [`JoinCtx::proofs`]; a fuller memo is cleared.
const PROOF_MEMO_ENTRIES: usize = 16_384;

impl<'a> JoinCtx<'a> {
    /// A join's context with empty meters. A shared pin has no destination edits to apply.
    fn new(
        conn: &'a Connection,
        limits: &BatchLimits,
        budget: &LookupBudget,
        stage_base: u64,
        shared: bool,
        mutations: DestinationMutations,
        cancel: &CancelFlag,
    ) -> Self {
        Self {
            conn,
            limits: limits.clone(),
            budget: RefCell::new(budget.clone()),
            live: LiveBudget::new(limits.unit_expansion_bytes),
            counters: RefCell::new(BatchCounters::default()),
            cache: RefCell::new(DocCache {
                budget: limits.document_cache_bytes,
                ..DocCache::default()
            }),
            rows: Cell::new(0),
            ledger: RefCell::new(BTreeMap::new()),
            passes: RefCell::new(Vec::new()),
            timer: RefCell::new(crate::diagnostic_markers::PhaseTimer::new("join")),
            delta_scan: RefCell::new(None),
            stage_base,
            mutations: if shared {
                DestinationMutations::default()
            } else {
                mutations
            },
            cancel: cancel.clone(),
            unread: RefCell::default(),
            proofs: RefCell::default(),
            incomplete_names: Default::default(),
        }
    }
}

impl JoinCtx<'_> {
    /// The staged proof identity with `proof_id`, if any. Settling one document looks up each
    /// of its proofs several times (provenance, check, validation, claim ID); the stage's
    /// identities do not change during a join, so a unit reads each once. Proof IDs are unique
    /// across `claims` and `witness_proofs` (`check_proof_identity_closure`).
    fn proof_row(&self, proof_id: &str) -> Result<Option<Rc<ProofRow>>> {
        if let Some(found) = self.proofs.borrow().rows.get(proof_id) {
            return Ok(found.clone());
        }
        let found = self
            .conn
            .prepare_cached(
                "SELECT s.language,s.path,p.record_kind,p.fact_digest,a.sha256,p.claim_id,p.capture_id \
                 FROM proof_identities p JOIN sources s ON s.ord=p.source_ord \
                 JOIN artifacts a ON a.ordinal=p.artifact WHERE p.proof_id=?1",
            )?
            .query_row([proof_id], |row| {
                Ok(ProofRow {
                    language: row.get(0)?,
                    path: row.get(1)?,
                    record_kind: row.get(2)?,
                    fact_digest: row.get(3)?,
                    artifact_hash: row.get(4)?,
                    claim_id: row.get(5)?,
                    capture_id: row.get(6)?,
                })
            })
            .optional()?
            .map(Rc::new);
        let mut memo = self.proofs.borrow_mut();
        if memo.rows.len() >= PROOF_MEMO_ENTRIES {
            // A new table: clearing would keep the old capacity, which the release frees.
            *memo = ProofMemo::default();
        }
        // The memo is optional: an identity it cannot admit under the unit's live budget is
        // returned without being retained.
        let bytes = ProofMemo::entry_bytes(proof_id, found.as_deref())?;
        let admitted = match memo.owner.as_mut() {
            Some(owner) => owner.grow(bytes).is_ok(),
            None => match self.live.reserve(bytes) {
                Ok(owner) => {
                    memo.owner = Some(owner);
                    true
                }
                Err(_) => false,
            },
        };
        if admitted {
            memo.rows.insert(proof_id.to_owned(), found.clone());
        }
        Ok(found)
    }

    /// Cached groups also retain their unit reservation. On pressure, discard cache ownership;
    /// live callers keep the group and its charge until their last Rc drops.
    fn reserve_native(&self, bytes: u64) -> Result<Reservation> {
        match self.live.reserve(bytes) {
            Ok(reservation) => Ok(reservation),
            Err(_) => {
                let mut cache = self.cache.borrow_mut();
                cache.active = None;
                cache.lru.clear();
                cache.bytes = 0;
                cache.evicted.retain(|held| held.strong_count() > 0);
                self.live.reserve(bytes)
            }
        }
    }

    /// Accounts lookup work before it is done.
    fn charge(&self, units: usize) -> Result<()> {
        self.budget.borrow_mut().charge(units as u64)?;
        Ok(())
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(ScipCaptureError::Cancelled.into());
        }
        Ok(())
    }

    /// Accounts real insertion attempts, including ignored duplicates and replacements, under
    /// their owner. The return value reports crossing a physical-output check boundary.
    fn reserve_rows(&self, owner: &'static str, count: u64) -> Result<bool> {
        let previous = self.rows.get();
        let rows = previous
            .checked_add(count)
            .ok_or_else(|| ScipCaptureError::LimitExceeded("staged rows".into()))?;
        self.rows.set(rows);
        let mut ledger = self.ledger.borrow_mut();
        let entry = ledger.entry(owner).or_default();
        *entry = entry.saturating_add(count);
        if rows > self.limits.staged_rows {
            return Err(ScipCaptureError::LimitExceeded("staged rows".into()).into());
        }
        Ok(previous / OUTPUT_CHECK_ROWS != rows / OUTPUT_CHECK_ROWS)
    }

    /// Records the cumulative lookup steps and row attempts at the end of a pass.
    fn pass(&self, name: &'static str) {
        self.timer.borrow_mut().mark(name);
        self.passes
            .borrow_mut()
            .push((name, self.budget.borrow().used(), self.rows.get()));
    }

    /// Charges one insertion attempt into `table` before it runs.
    fn row(&self, table: &'static str) -> Result<()> {
        if self.reserve_rows(table, 1)? {
            self.check_output()?;
        }
        Ok(())
    }

    /// Meters the stage file's growth since the join started (page count times page size, so
    /// indexes and work tables count), against the encoded-output limit.
    fn check_output(&self) -> Result<()> {
        if stage_bytes(self.conn)?.saturating_sub(self.stage_base) > self.limits.output_bytes {
            return Err(ScipCaptureError::LimitExceeded("output bytes".into()).into());
        }
        Ok(())
    }
}

/// Contract `Symbol.key`: a key is unique per namespace in one producer artifact. The join
/// leaves out the rows of a key the producer shares (#1602), so a duplicate here is a broken
/// closure invariant, reported typed.
const DUPLICATE_SYMBOL_KEY: &str = "duplicate semantic symbol key";

/// A failed publication closure check (#1603): the join derived rows that publication forbids.
/// The import fails typed, `index_failed: <check>`, never as an internal error. The error holds
/// only the closed check, because a catch-up stores its text as a coverage diagnostic. `at`,
/// the offending document and, for a duplicate fact, the fact, goes to one best-effort
/// `index-phase closure_failure` line on stderr instead, written whether or not diagnostics
/// are on.
pub(super) fn closure_failure(check: &'static str, at: Option<String>) -> anyhow::Error {
    let line = match &at {
        Some(at) => format!("index-phase closure_failure={check} at={at}"),
        None => format!("index-phase closure_failure={check}"),
    };
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{line}");
    }
    #[cfg(feature = "test-support")]
    crate::semantic_batch::testing::note_closure_failure(line);
    crate::semantic_records::ClosureFailure(check).into()
}

/// The offending fact a closure failure names, cut to a bounded length for the log line.
pub(super) fn closure_fact(text: &str) -> &str {
    const MAX: usize = 512;
    if text.len() <= MAX {
        return text;
    }
    let mut end = MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Rows between output-bytes checks.
const OUTPUT_CHECK_ROWS: u64 = 10_000;

fn stage_bytes(conn: &Connection) -> Result<u64> {
    let pages: i64 = conn
        .prepare_cached("PRAGMA page_count")?
        .query_row([], |row| row.get(0))?;
    let size: i64 = conn
        .prepare_cached("PRAGMA page_size")?
        .query_row([], |row| row.get(0))?;
    Ok(u64::try_from(pages)?.saturating_mul(u64::try_from(size)?))
}

type GroupKey = (u8, i64);

/// Document groups: one active, the rest in an LRU bounded by `document_cache_bytes`. The
/// LRU bound is on the live reservations its groups keep (`DocGroup::bytes`), so the cache
/// never holds more of the unit-expansion budget than its own bound, however many documents
/// pass through it. A group evicted while a caller still holds it stays pinned until the
/// caller drops it.
#[derive(Default)]
struct DocCache {
    budget: u64,
    active: Option<(GroupKey, Rc<DocGroup>)>,
    lru: VecDeque<(GroupKey, Rc<DocGroup>)>,
    bytes: u64,
    evicted: Vec<Weak<DocGroup>>,
}

impl DocCache {
    fn find(&mut self, key: GroupKey, counters: &mut BatchCounters) -> Option<Rc<DocGroup>> {
        if let Some((active, group)) = &self.active
            && *active == key
        {
            return Some(group.clone());
        }
        let position = self.lru.iter().position(|(held, _)| *held == key)?;
        let (_, group) = self.lru.remove(position).expect("position just found");
        self.bytes -= group.bytes;
        self.activate(key, group.clone(), counters);
        Some(group)
    }

    fn activate(&mut self, key: GroupKey, group: Rc<DocGroup>, counters: &mut BatchCounters) {
        if let Some(previous) = self.active.take() {
            self.bytes += previous.1.bytes;
            self.lru.push_back(previous);
            while self.bytes > self.budget {
                let Some((_, evicted)) = self.lru.pop_front() else {
                    break;
                };
                self.bytes -= evicted.bytes;
                if Rc::strong_count(&evicted) > 1 {
                    self.evicted.push(Rc::downgrade(&evicted));
                }
            }
        }
        self.active = Some((key, group));
        self.evicted.retain(|held| held.strong_count() > 0);
        counters.active_document_groups_high_water = counters
            .active_document_groups_high_water
            .max(1 + self.evicted.len() as u64);
        counters.document_cache_high_water_bytes =
            counters.document_cache_high_water_bytes.max(self.bytes);
        counters.document_cache_high_water_entries = counters
            .document_cache_high_water_entries
            .max(self.lru.len() as u64);
    }
}

/// The measured native facts of one document, with the join's per-record indexes.
struct DocGroup {
    document: native::Document,
    text: Rc<str>,
    native: native::Artifact,
    declaration_ids: BTreeMap<String, Vec<usize>>,
    /// Declarations by canonical key bytes, built on first use (only Java method owners ask).
    /// Its bytes are part of the group's build reservation either way.
    declaration_keys: std::cell::OnceCell<BTreeMap<Vec<u8>, Vec<usize>>>,
    /// The `reference` family's gaps as a range index, built on first use (only a producer
    /// reference's eligibility asks). Its bytes are prepaid in the group's retained charge, as
    /// are the next one's.
    reference_gaps: std::cell::OnceCell<super::measured::RangeIndex>,
    /// The same of its `callee` gaps, for the macros that generate calls (#1690).
    callee_gaps: std::cell::OnceCell<super::measured::RangeIndex>,
    /// The declarations' ranges as a containment index, built on first use (only a producer
    /// reference's owner asks). Its bytes are prepaid in the group's retained charge.
    declaration_spans: std::cell::OnceCell<super::measured::ContainmentIndex>,
    /// The TypeScript source's ambient parts, parsed on first use (#2005).
    ambient: std::cell::OnceCell<std::rc::Rc<[std::ops::Range<usize>]>>,
    /// The source's function `const`s, read on first use (#2016). Their bytes are prepaid in the
    /// group's retained charge.
    constants: std::cell::OnceCell<FunctionConstants>,
    declaration_names: BTreeSet<(usize, usize, String)>,
    call_ids: BTreeMap<String, Vec<usize>>,
    reference_ids: BTreeMap<String, Vec<usize>>,
    candidates: BTreeMap<(usize, usize, semantic::JoinKind), BTreeSet<String>>,
    support: BTreeMap<semantic::JoinKind, native::MeasurementSupport>,
    /// The live reservation the group holds, which is what keeping it cached costs: the
    /// document cache's budget bounds the sum of its cached groups' live charges.
    bytes: u64,
    /// The load and build peak while the group is built, then its retained bytes.
    native_reservation: Reservation,
}

impl DocGroup {
    fn build(
        header: &NativeHeader,
        document: native::Document,
        rows: crate::store::NativeDocumentRows,
        mut native_reservation: Reservation,
        live: &Rc<LiveBudget>,
    ) -> Result<Self> {
        native_reservation.grow(group_size::group_build(header, &document, &rows, live)?)?;
        let key = document.key.clone();
        let sources = BTreeMap::from([(key.clone(), rows.source)]);
        let mini = native::Artifact {
            producer: header.producer.clone(),
            source_set: header.source_set.clone(),
            revision: native::Revision {
                documents: vec![document.clone()],
                ..header.revision.clone()
            },
            coverage: vec![rows.coverage],
            provenance: vec![],
            declarations: rows.declarations,
            calls: rows.calls,
            control_regions: vec![],
            references: rows.references,
            capability_reports: vec![rows.capability_report],
            search_cards: vec![],
        };
        let (candidates, support) = MeasuredFacts::anchor_parts(&mini, &sources, &key)?;
        let bytes = sources.into_values().next().expect("one source");
        let text: Rc<str> = Rc::from(String::from_utf8(bytes).context("non-UTF8 native source")?);
        let (declarations, calls, references) = (&mini.declarations, &mini.calls, &mini.references);
        let mut declaration_ids: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut declaration_names = BTreeSet::new();
        for (index, d) in declarations.iter().enumerate() {
            declaration_ids
                .entry(d.syntax_id.clone())
                .or_default()
                .push(index);
            if let (Some(range), Some(name)) = (&d.name_range, &d.name) {
                declaration_names.insert((range.start, range.end, name.clone()));
            }
        }
        let mut call_ids: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, c) in calls.iter().enumerate() {
            call_ids.entry(c.id.clone()).or_default().push(index);
        }
        let mut reference_ids: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, r) in references.iter().enumerate() {
            reference_ids.entry(r.id.clone()).or_default().push(index);
        }
        // What the group does not keep drops before its charge shrinks to what it keeps.
        drop((
            key,
            rows.provenance,
            rows.control_regions,
            rows.search_cards,
        ));
        let mut group = Self {
            document,
            text,
            native: mini,
            declaration_ids,
            declaration_keys: std::cell::OnceCell::new(),
            reference_gaps: std::cell::OnceCell::new(),
            callee_gaps: std::cell::OnceCell::new(),
            declaration_spans: std::cell::OnceCell::new(),
            ambient: std::cell::OnceCell::new(),
            constants: std::cell::OnceCell::new(),
            declaration_names,
            call_ids,
            reference_ids,
            candidates,
            support,
            bytes: 0,
            native_reservation,
        };
        // The load and build peak was admitted above; what outlives it is the built group.
        // Its charge becomes the group's retained bytes, measured from the real capacities.
        let retained = group_size::retained_group(&group)?;
        let held = group.native_reservation.bytes();
        if retained < held {
            group.native_reservation.release(held - retained)?;
        } else {
            group.native_reservation.grow(retained - held)?;
        }
        // A cached group keeps its whole live reservation, so the cache counts exactly that.
        group.bytes = group.native_reservation.bytes();
        Ok(group)
    }

    fn function_constants(&self, live: &Rc<LiveBudget>) -> Result<FunctionConstants> {
        if let Some(constants) = self.constants.get() {
            return Ok(constants.clone());
        }
        let native = &self.native;
        let _scratch = live.reserve(super::constants::scratch_bytes(native.declarations.len()))?;
        let constants = super::function_constants(
            &self.document.key,
            native.declarations.iter().collect(),
            self.text.as_bytes(),
        )?;
        Ok(self.constants.get_or_init(|| constants).clone())
    }

    fn declaration_keys(&self) -> Result<&BTreeMap<Vec<u8>, Vec<usize>>> {
        if let Some(keys) = self.declaration_keys.get() {
            return Ok(keys);
        }
        let mut keys: BTreeMap<Vec<u8>, Vec<usize>> = BTreeMap::new();
        for (index, d) in self.native.declarations.iter().enumerate() {
            keys.entry(crate::native_ids::canonical(&serde_json::to_value(&d.key)?))
                .or_default()
                .push(index);
        }
        Ok(self.declaration_keys.get_or_init(|| keys))
    }

    fn pick<'s, T: Clone>(
        rows: &'s [T],
        indexes: Option<&Vec<usize>>,
        operation: &mut Reservation,
    ) -> Result<Vec<Cow<'s, T>>> {
        let count = indexes.map_or(0, Vec::len);
        let bytes = (count as u64)
            .checked_mul(std::mem::size_of::<Cow<'s, T>>() as u64)
            .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?;
        operation.grow(sizes::sum(&[
            std::mem::size_of::<Vec<Cow<'s, T>>>() as u64,
            bytes,
        ])?)?;
        let mut result = Vec::with_capacity(count);
        result.extend(
            indexes
                .into_iter()
                .flatten()
                .map(|&index| Cow::Borrowed(&rows[index])),
        );
        Ok(result)
    }
}

fn claim_select(filtered: bool) -> String {
    format!(
        "SELECT c.claim_id, c.source_ord, c.canonical_bytes, c.fact_digest, c.proof_id, a.sha256, s.language \
         FROM claims c JOIN sources s ON s.ord=c.source_ord JOIN artifacts a ON a.ordinal=c.artifact {}",
        if filtered { ELIGIBLE_JOIN } else { "" }
    )
}

const ELIGIBLE_JOIN: &str =
    "JOIN w_docs w ON w.source_ord=c.source_ord AND w.eligible=1 AND w.failed=0";

/// The staged join's claim of one `claim_select` row, decoded from its borrowed canonical
/// bytes.
fn build_claim(row: &rusqlite::Row<'_>) -> Result<CapturedClaim> {
    claim_from_stage(
        row.get_ref(2)?.as_blob()?,
        row.get(3)?,
        row.get(4)?,
        row.get(6)?,
        row.get(5)?,
    )
}

/// The documents of one native revision in stored order (or its reverse), a page at a time.
struct DocumentCursor<'a> {
    conn: &'a Connection,
    rev: u8,
    source_set_id: String,
    last: i64,
    reverse: bool,
    page: VecDeque<native::DocumentKey>,
    done: bool,
}

impl Iterator for DocumentCursor<'_> {
    type Item = Result<native::DocumentKey>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(key) = self.page.pop_front() {
                return Some(Ok(key));
            }
            if self.done {
                return None;
            }
            let fetched = (|| -> Result<Vec<(i64, String, String)>> {
                let mut statement = self.conn.prepare_cached(if self.reverse {
                    REVERSE_DOCUMENT_SQL
                } else {
                    DOCUMENT_SQL
                })?;
                Ok(statement
                    .query_map(params![self.rev, self.last], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?)
            })();
            match fetched {
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
                Ok(rows) => {
                    if rows.len() < 128 {
                        self.done = true;
                    }
                    for (ord, language, path) in rows {
                        self.last = ord;
                        self.page.push_back(native::DocumentKey {
                            source_set_id: self.source_set_id.clone(),
                            language,
                            path,
                        });
                    }
                }
            }
        }
    }
}

fn decode_reserved_claim(
    row: &rusqlite::Row<'_>,
    live: &Rc<LiveBudget>,
    reservation: &mut Reservation,
) -> Result<CapturedClaim> {
    let canonical = row.get_ref(2)?.as_blob()?;
    let metadata = sizes::sum(&[
        row.get_ref(3)?.as_str()?.len() as u64,
        row.get_ref(4)?.as_str()?.len() as u64,
        row.get_ref(5)?.as_str()?.len() as u64,
        row.get_ref(6)?.as_str()?.len() as u64,
    ])?;
    let size = claim_size::measure(canonical, metadata)?;
    reservation.grow(size.retained)?;
    let _scratch = live.reserve(size.scratch)?;
    build_claim(row)
}

/// Parsed claims belong to one document/pass, not to the native cache or a cursor page.
/// A delta join's copy scan (#1656): the symbols whose global facts the documents the delta
/// does not inherit may change, held within the scan's own allowance. Captured discovery loads every
/// document's claims; a candidate (a `delta_copies` row) any of whose claims names one of the
/// symbols is dropped there, and settled. So is one that names an item of a Rust trait `impl` for
/// one of them: whether the type is declared decides whether an undefined item is external
/// (#1817).
struct DeltaScan {
    symbols: HashSet<String>,
}

impl DeltaScan {
    /// Whether any of `claims` names a scanned symbol.
    fn names(&self, claims: &DocumentClaims) -> bool {
        let scanned = |text: &str| {
            self.symbols.contains(text)
                || rust_crate_and_impl_type(text)
                    .and_then(|(_, self_type)| self_type)
                    .is_some_and(|self_type| self.symbols.contains(&self_type))
        };
        claims
            .claims
            .iter()
            .any(|claim| names_any(&claim.envelope.raw, &scanned))
    }
}

/// Whether any string anywhere in a claim's raw fact is `scanned`: its symbol, a
/// relationship's, an enclosing symbol or a signature occurrence's.
fn names_any(value: &serde_json::Value, scanned: &impl Fn(&str) -> bool) -> bool {
    match value {
        serde_json::Value::String(text) => scanned(text),
        serde_json::Value::Array(items) => items.iter().any(|item| names_any(item, scanned)),
        serde_json::Value::Object(fields) => fields.values().any(|item| names_any(item, scanned)),
        _ => false,
    }
}

struct DocumentClaims {
    claims: Vec<CapturedClaim>,
    coordinates: RefCell<Option<BTreeMap<u8, CoordinateMap>>>,
    symbol_kinds: BTreeMap<String, Option<i64>>,
    /// Claim index and staged `claim_id`, by proof ID.
    by_proof: BTreeMap<String, (usize, i64)>,
    /// The expansion account of each annotated occurrence claim, by the occurrence's fact
    /// digest, with the `useExtension` claim that proves it (#1690).
    extensions: BTreeMap<String, (semantic::UseExtension, semantic::DerivedFrom)>,
    /// The syntax tree role sites were last read from, and the address and length of the
    /// group text it parsed, until the same document join takes it for the document's direct
    /// type bases; `streaming::join_document` drops any it left. One tree at a time, as when
    /// each step parsed its own (tree-sitter memory is outside the live budget, as before).
    parsed: RefCell<Option<((usize, usize), tree_sitter::Tree)>>,
    reservation: RefCell<Reservation>,
}

impl DocumentClaims {
    /// Claims other than symbol information: those the report tallies.
    fn non_information(&self) -> u64 {
        self.claims
            .iter()
            .filter(|claim| {
                !matches!(
                    claim.envelope.record_kind.as_str(),
                    "symbolInformation" | "generatedUse"
                )
            })
            .count() as u64
    }

    fn coordinate_bytes(&self, admitted_encoding: u8) -> Result<u64> {
        let mut counts = [0usize; 3];
        for claim in &self.claims {
            if claim.envelope.record_kind != "occurrence" {
                continue;
            }
            for enclosing in [false, true] {
                let raw = &claim.envelope.raw[if enclosing { "enclosingRange" } else { "range" }];
                if enclosing && raw.is_null() {
                    continue;
                }
                let (encoding, _) =
                    range_endpoints(raw, claim.envelope.position_encoding, admitted_encoding)?;
                counts[encoding as usize - 1] = counts[encoding as usize - 1]
                    .checked_add(2)
                    .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?;
            }
        }
        counts.into_iter().try_fold(0, |total, count| {
            if count == 0 {
                return Ok(total);
            }
            // Positions Vec push growth, all unique output entries, and their overlap.
            let slots = count
                .checked_mul(2)
                .map(|n| n.max(4))
                .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?;
            sizes::sum(&[
                total,
                sizes::map_entries::<u8, Vec<Position>>(1)?,
                sizes::map_entries::<u8, CoordinateMap>(1)?,
                sizes::map_entries::<Position, usize>(count)?,
                (slots as u64)
                    .checked_mul(std::mem::size_of::<Position>() as u64)
                    .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?,
                std::mem::size_of::<std::sync::atomic::AtomicBool>() as u64
                    + 2 * std::mem::size_of::<usize>() as u64,
            ])
        })
    }
    fn load(side: &StagedSide<'_>, document: &native::DocumentKey) -> Result<Self> {
        let mut reservation = side.ctx.live.reserve(sizes::sum(&[
            std::mem::size_of::<Self>() as u64,
            2 * std::mem::size_of::<usize>() as u64,
        ])?)?;
        let sql = document_claim_sql(side.filtered);
        side.ctx.charge(1)?;
        let mut statement = side.ctx.conn.prepare_cached(&sql)?;
        let mut rows = statement.query(params![document.language, document.path])?;
        let mut claims = Vec::new();
        let mut symbol_kinds = BTreeMap::new();
        let mut by_proof = BTreeMap::new();
        let mut spare = side.ctx.live.reserve(0)?;
        while let Some(row) = rows.next()? {
            side.ctx.charge(1)?;
            side.ctx.check_cancel()?;
            let claim_id: i64 = row.get(0)?;
            let claim = decode_reserved_claim(row, &side.ctx.live, &mut reservation)?;
            if claim.envelope.record_kind == "symbolInformation"
                && let Some(symbol) = claim.envelope.raw["symbol"].as_str()
            {
                // Symbol informations that state different concrete kinds for one symbol prove
                // none, so neither can make one of its definitions the only compatible target;
                // an unspecified kind (`0`) beside a concrete one states nothing (#1602).
                let kind = claim.envelope.raw["kind"].as_i64();
                if let Some(stated) = symbol_kinds.get_mut(symbol) {
                    *stated = super::coordinates::fold_kind(*stated, kind);
                } else {
                    reservation.grow(sizes::sum(&[
                        symbol.len() as u64,
                        sizes::map_entries::<String, Option<i64>>(1)?,
                    ])?)?;
                    symbol_kinds.insert(symbol.to_owned(), kind);
                }
            }
            reservation.grow(sizes::sum(&[
                claim.captured_proof_id.len() as u64,
                sizes::map_entries::<String, (usize, i64)>(1)?,
            ])?)?;
            by_proof
                .entry(claim.captured_proof_id.clone())
                .or_insert((claims.len(), claim_id));
            if claims.len() == claims.capacity() {
                // Filled slots are covered by retained claim roots; old slots overlap the move.
                // An eighth more slots each time, because a file can have hundreds of thousands
                // of claims (#1747); `spare` covers the ones not filled yet.
                let slots = |count: usize| {
                    (count as u64)
                        .checked_mul(std::mem::size_of::<CapturedClaim>() as u64)
                        .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))
                };
                let more = (claims.len() / 8).max(1);
                let _old_buffer = side.ctx.live.reserve(slots(claims.capacity())?)?;
                spare = side.ctx.live.reserve(slots(more - 1)?)?;
                claims.reserve_exact(more);
            }
            claims.push(claim);
        }
        let unfilled = spare.bytes();
        spare.transfer_to(&mut reservation, unfilled)?;
        let mut extensions = BTreeMap::new();
        side.ctx.charge(1)?;
        let mut statement = side
            .ctx
            .conn
            .prepare_cached(&document_extension_sql(side.filtered))?;
        let mut rows = statement.query(params![document.language, document.path])?;
        while let Some(row) = rows.next()? {
            side.ctx.charge(1)?;
            let canonical = row.get_ref(2)?.as_blob()?;
            // The decoded claim owns three digests; its envelope is dropped with the row.
            let retained = sizes::sum(&[
                sizes::map_entries::<String, (semantic::UseExtension, semantic::DerivedFrom)>(1)?,
                4 * 64,
            ])?;
            reservation.grow(retained)?;
            let _scratch = side.ctx.live.reserve(8 * canonical.len() as u64)?;
            let claim = build_claim(row)?;
            let extension: semantic::UseExtension =
                serde_json::from_value(claim.envelope.raw).context("staged use extension")?;
            extensions.insert(
                extension.occurrence.clone(),
                (
                    extension,
                    semantic::DerivedFrom {
                        provenance_id: claim.captured_proof_id,
                        record_kind: semantic::RecordKind::UseExtension,
                        fact_digest: claim.fact_digest,
                    },
                ),
            );
        }
        Ok(Self {
            claims,
            coordinates: RefCell::new(None),
            symbol_kinds,
            by_proof,
            extensions,
            parsed: RefCell::new(None),
            reservation: RefCell::new(reservation),
        })
    }
}

/// One revision's side of the join: the retained native revision, the claims (all of them, or
/// those of eligible documents), and the fact and index tables of its side.
pub(super) struct StagedSide<'a> {
    ctx: &'a JoinCtx<'a>,
    reader: &'a NativeReader<'a>,
    header: &'a NativeHeader,
    rev: u8,
    side: u8,
    filtered: bool,
    document: Option<native::DocumentKey>,
    local_claims: Option<Rc<DocumentClaims>>,
    local_group: Option<Rc<DocGroup>>,
}

impl<'a> StagedSide<'a> {
    fn doc_row(&self, document: &native::DocumentKey) -> Result<Option<(i64, native::Document)>> {
        let found = self
            .ctx
            .conn
            .prepare_cached(
                "SELECT ord, content_hash, byte_length FROM nat_docs WHERE rev=?1 AND language=?2 AND path=?3",
            )?
            .query_row(params![self.rev, document.language, document.path], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
            })
            .optional()?;
        Ok(found.map(|(ord, content_hash, length)| {
            (
                ord,
                native::Document {
                    key: document.clone(),
                    revision_id: self.header.revision.id.clone(),
                    content_hash,
                    byte_length: length as usize,
                },
            )
        }))
    }

    /// The group of `document`, loaded on first use. `None` when the revision lacks it.
    fn mapped_claim_range(
        &self,
        claim: &CapturedClaim,
        admitted_encoding: u8,
        encoding: u8,
        endpoints: super::Endpoints,
    ) -> Result<native::Range> {
        let document = native::DocumentKey {
            source_set_id: self.header.source_set.id.clone(),
            language: claim.language.clone(),
            path: claim.envelope.relative_path.clone(),
        };
        let group = self.require_group(&document)?;
        let local = self
            .local_claims
            .as_ref()
            .context("document claim owner required")?;
        if local.coordinates.borrow().is_none() {
            local
                .reservation
                .borrow_mut()
                .grow(local.coordinate_bytes(admitted_encoding)?)?;
            let maps = document_coordinates(&local.claims, &group.text, admitted_encoding)?;
            *local.coordinates.borrow_mut() = Some(maps);
        }
        let coordinates = local.coordinates.borrow();
        let offsets = coordinates
            .as_ref()
            .and_then(|maps| maps.get(&encoding))
            .context("missing SCIP coordinate map")?;
        mapped_range(claim, endpoints, offsets)
    }

    fn borrowed_group(&self, document: &native::DocumentKey) -> Result<Option<&DocGroup>> {
        anyhow::ensure!(
            self.document.as_ref() == Some(document),
            "native document view required"
        );
        Ok(self.local_group.as_deref())
    }

    fn group(&self, document: &native::DocumentKey) -> Result<Option<Rc<DocGroup>>> {
        if self.document.is_some() {
            return Ok(self
                .borrowed_group(document)?
                .map(|_| self.local_group.as_ref().unwrap().clone()));
        }
        anyhow::ensure!(
            self.document
                .as_ref()
                .is_none_or(|current| current == document),
            "foreign document in local join"
        );
        let Some((ord, row)) = self.doc_row(document)? else {
            return Ok(None);
        };
        let key = (self.rev, ord);
        {
            let mut cache = self.ctx.cache.borrow_mut();
            let mut counters = self.ctx.counters.borrow_mut();
            if let Some(group) = cache.find(key, &mut counters) {
                return Ok(Some(group));
            }
        }
        self.ctx.charge(1)?;
        self.ctx.check_cancel()?;
        let native_bytes = self.reservation_bytes(ord, &row)?;
        let mut reservation = self.ctx.reserve_native(native_bytes)?;
        // Rc<str> construction overlaps the source Vec returned by the reader.
        reservation.grow(row.byte_length as u64)?;
        let mut rows = self.reader.join_document(&row)?;
        // The load's fetch and decode scratch is gone: keep the rows' own storage and the
        // source overlap, measured from their real capacities.
        if let Some(loaded) = group_size::retained_rows(&rows) {
            let loaded = sizes::sum(&[loaded, row.byte_length as u64])?;
            if loaded < reservation.bytes() {
                reservation.release(reservation.bytes() - loaded)?;
            }
        }
        if self.rev == 1 {
            reservation.grow(sizes::mutation(&rows, self.ctx.mutations)?)?;
            self.ctx
                .mutations
                .apply(&mut rows.declarations, &mut rows.references);
        }
        let group = Rc::new(DocGroup::build(
            self.header,
            row,
            rows,
            reservation,
            &self.ctx.live,
        )?);
        let mut cache = self.ctx.cache.borrow_mut();
        let mut counters = self.ctx.counters.borrow_mut();
        cache.activate(key, group.clone(), &mut counters);
        Ok(Some(group))
    }

    /// The native load reservation of document `ord` of this revision: computed by its first
    /// load and kept on its `nat_docs` row, so a later pass that loads it again skips the scan.
    fn reservation_bytes(&self, ord: i64, row: &native::Document) -> Result<u64> {
        let stored: Option<i64> = self
            .ctx
            .conn
            .prepare_cached("SELECT reserve FROM nat_docs WHERE rev=?1 AND ord=?2")?
            .query_row(params![self.rev, ord], |found| found.get(0))?;
        if let Some(bytes) = stored {
            return Ok(u64::try_from(bytes)?);
        }
        let bytes = self.reader.document_reservation_bytes(row)?;
        self.ctx
            .conn
            .prepare_cached("UPDATE nat_docs SET reserve=?3 WHERE rev=?1 AND ord=?2")?
            .execute(params![self.rev, ord, i64::try_from(bytes)?])?;
        Ok(bytes)
    }

    fn require_group(&self, document: &native::DocumentKey) -> Result<Rc<DocGroup>> {
        self.group(document)?.context("foreign anchor document")
    }

    /// The revision's documents in reverse stored order. A pass between two forward passes
    /// walks backwards so the document cache still holds the groups the previous pass loaded
    /// last and the next pass loads first.
    fn documents_reversed(&self) -> DocumentCursor<'a> {
        DocumentCursor {
            conn: self.ctx.conn,
            rev: self.rev,
            source_set_id: self.header.source_set.id.clone(),
            last: i64::MAX,
            reverse: true,
            page: VecDeque::new(),
            done: false,
        }
    }

    /// The decoded claim of this document view with `proof`, `kind` and `digest`, and its
    /// staged `claim_id`. Uncharged: the caller already charged the lookup that found it.
    fn local_claim(&self, proof: &str, kind: &str, digest: &str) -> Result<(&CapturedClaim, i64)> {
        let local = self
            .local_claims
            .as_ref()
            .context("document claim owner required")?;
        let (index, claim_id) = *local
            .by_proof
            .get(proof)
            .ok_or(ScipCaptureError::MissingProof)?;
        let claim = &local.claims[index];
        if claim.envelope.record_kind != kind || claim.fact_digest != digest {
            return Err(ScipCaptureError::MissingProof.into());
        }
        Ok((claim, claim_id))
    }

    fn proof_identity(
        &self,
        proof: &str,
        kind: &str,
        digest: &str,
    ) -> Result<(RawClaimDocument, i64)> {
        if self.local_claims.is_some() {
            let (claim, id) = self.local_claim(proof, kind, digest)?;
            return Ok((
                RawClaimDocument {
                    language: claim.language.clone(),
                    path: claim.envelope.relative_path.clone(),
                    artifact_hash: claim.artifact_hash.clone(),
                },
                id,
            ));
        }
        let found = self
            .ctx
            .proof_row(proof)?
            .filter(|row| row.record_kind == kind && row.fact_digest == digest)
            .map(|row| {
                (
                    RawClaimDocument {
                        language: row.language.clone(),
                        path: row.path.clone(),
                        artifact_hash: row.artifact_hash.clone(),
                    },
                    row.claim_id,
                )
            });
        let (claim, id) = found.ok_or(ScipCaptureError::MissingProof)?;
        anyhow::ensure!(
            self.document
                .as_ref()
                .is_none_or(|doc| doc.language == claim.language && doc.path == claim.path),
            "foreign witness proof"
        );
        Ok((claim, id))
    }

    fn proof_filter(&self) -> &'static str {
        if self.filtered { ELIGIBLE_JOIN } else { "" }
    }
}

impl StagedSide<'_> {
    /// One lookup in the index of a loaded group's `family` gaps, which are indexed once: a scan
    /// of every gap per anchor grew with gaps times uses (#1721).
    fn gap_index<'g>(
        &self,
        index: &'g std::cell::OnceCell<super::measured::RangeIndex>,
        family: Option<&native::MeasurementSupport>,
    ) -> Result<&'g super::measured::RangeIndex> {
        self.charge_reference_work(1)?;
        if index.get().is_none() {
            // Charged before it is built; its bytes are prepaid in the group's charge.
            self.charge_reference_work(family.map_or(0, |family| family.gaps.len()))?;
        }
        Ok(index.get_or_init(|| {
            family
                .map(super::measured::RangeIndex::of_gaps)
                .unwrap_or_default()
        }))
    }
}

impl JoinFacts for StagedSide<'_> {
    type Operation = Reservation;
    fn operation(&self) -> Result<Reservation> {
        self.ctx.live.reserve(0)
    }
    fn reserve_operation(
        &self,
        operation: &mut Reservation,
        bytes: impl FnOnce() -> Result<u64>,
    ) -> Result<()> {
        operation.grow(bytes()?)
    }
    fn join_reserved(
        &self,
        document: &native::DocumentKey,
        range: native::Range,
        kind: semantic::JoinKind,
        operation: &mut Reservation,
    ) -> Result<semantic::Join> {
        let group = self.require_group(document)?;
        let ids = group.candidates.get(&(range.start, range.end, kind));
        let count = ids.map_or(0, BTreeSet::len);
        let id_bytes = ids
            .into_iter()
            .flatten()
            .try_fold(0, |total, id| sizes::sum(&[total, id.len() as u64]))?;
        let diagnostic = if count > 1 {
            "ambiguous_measured_anchor".len() as u64
        } else if count == 1 {
            0
        } else {
            group
                .support
                .get(&kind)
                .map_or(0, |support| {
                    support
                        .diagnostic
                        .as_ref()
                        .map_or(0, |s| s.len() as u64)
                        .max(
                            support
                                .gaps
                                .iter()
                                .map(|gap| gap.diagnostic.len() as u64)
                                .max()
                                .unwrap_or(0),
                        )
                })
                .max("unmatched_measured_anchor".len() as u64)
        };
        operation.grow(sizes::sum(&[
            std::mem::size_of::<semantic::Join>() as u64,
            sizes::document(&group.document.key)?,
            self.header.revision.id.len() as u64,
            group.document.content_hash.len() as u64,
            id_bytes,
            (count as u64)
                .checked_mul(std::mem::size_of::<String>() as u64)
                .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?,
            diagnostic,
        ])?)?;
        self.join(document, range, kind)
    }
    fn revision_id(&self) -> &str {
        &self.header.revision.id
    }

    fn source_set_id(&self) -> &str {
        &self.header.source_set.id
    }

    fn ambient_ranges(
        &self,
        document: &native::DocumentKey,
    ) -> Result<std::rc::Rc<[std::ops::Range<usize>]>> {
        let group = self.require_group(document)?;
        if let Some(ranges) = group.ambient.get() {
            return Ok(ranges.clone());
        }
        let ranges: std::rc::Rc<[_]> =
            crate::indexer_ts::ambient_ranges(&document.path, group.text.as_bytes())?.into();
        self.charge_reference_work(1 + ranges.len())?;
        Ok(group.ambient.get_or_init(|| ranges).clone())
    }

    fn function_constants(&self, document: &native::DocumentKey) -> Result<FunctionConstants> {
        let group = self.require_group(document)?;
        if group.constants.get().is_none() {
            self.charge_reference_work(1 + group.native.declarations.len())?;
        }
        group.function_constants(&self.ctx.live)
    }

    fn captured_constant(
        &self,
        document: &native::DocumentKey,
        syntax_id: &str,
    ) -> Result<Option<TargetCallable>> {
        if self.rev == 0 {
            return Ok(None);
        }
        self.ctx.charge(1)?;
        let code: Option<i64> = self
            .ctx
            .conn
            .prepare_cached(streaming::CAPTURED_CONSTANT_SQL)?
            .query_row(
                params![document.language, document.path, codec::sid(syntax_id)],
                |row| row.get(0),
            )
            .optional()?;
        code.map(TargetCallable::from_code).transpose()
    }

    fn captured_with(&self, caller: &native::DocumentKey, path: &str) -> Result<bool> {
        self.ctx.charge(1)?;
        // A stage with inherited documents has its base's whole list: both admissions check it.
        Ok(self
            .ctx
            .conn
            .prepare_cached(
                "SELECT 1 FROM sources WHERE language=?1 AND path=?2 UNION ALL \
                 SELECT 1 FROM base_documents b WHERE b.language=?1 AND b.path=?2 \
                 AND EXISTS(SELECT 1 FROM sources s JOIN coverage c ON c.source_ord=s.ord \
                            WHERE s.language=?1 AND s.path=?3 AND c.inherited=1)",
            )?
            .exists(params![caller.language, path, caller.path])?)
    }

    fn join(
        &self,
        document: &native::DocumentKey,
        range: native::Range,
        kind: semantic::JoinKind,
    ) -> Result<semantic::Join> {
        let group = self.require_group(document)?;
        let candidates = group.candidates.get(&(range.start, range.end, kind));
        let mut ids = Vec::with_capacity(candidates.map_or(0, BTreeSet::len));
        ids.extend(candidates.into_iter().flatten().cloned());
        {
            let mut counters = self.ctx.counters.borrow_mut();
            counters.candidate_group_high_water =
                counters.candidate_group_high_water.max(ids.len() as u64);
        }
        compose_join(
            &self.header.revision.id,
            &group.document,
            &group.text,
            ids,
            group.support.get(&kind),
            range,
            kind,
        )
    }

    fn bytes_of(&self, document: &native::DocumentKey) -> Result<Option<Bytes<'_>>> {
        Ok(self
            .borrowed_group(document)?
            .map(|group| Bytes::Borrowed(group.text.as_bytes())))
    }

    fn reference_gap(
        &self,
        anchor: &semantic::MeasuredAnchor,
    ) -> Result<super::measured::ReferenceGap> {
        let group = self.require_group(&anchor.document)?;
        let family = group.support.get(&semantic::JoinKind::Reference);
        let gaps = self.gap_index(&group.reference_gaps, family)?;
        super::measured::reference_gap(self.revision_id(), &group.document, family, gaps, anchor)
    }

    fn only_gap_containing(
        &self,
        document: &native::DocumentKey,
        kind: semantic::JoinKind,
        range: &native::Range,
    ) -> Result<Option<native::Range>> {
        let group = self.require_group(document)?;
        let index = match kind {
            semantic::JoinKind::Reference => &group.reference_gaps,
            semantic::JoinKind::Callee => &group.callee_gaps,
            _ => anyhow::bail!("only call and reference gaps are indexed"),
        };
        let family = group.support.get(&kind);
        if !family.is_some_and(|family| family.available) {
            return Ok(None);
        }
        Ok(self.gap_index(index, family)?.only_containing(range))
    }

    fn anchor_reserved(
        &self,
        document: &native::DocumentKey,
        range: native::Range,
        kind: semantic::JoinKind,
        operation: &mut Reservation,
    ) -> Result<semantic::MeasuredAnchor> {
        let group = self.require_group(document)?;
        anyhow::ensure!(
            group
                .text
                .get(range.start..range.end)
                .is_some_and(|text| !text.is_empty()),
            "invalid UTF-8 scalar anchor"
        );
        operation.grow(sizes::sum(&[
            std::mem::size_of::<semantic::MeasuredAnchor>() as u64,
            sizes::document(&group.document.key)?,
            self.header.revision.id.len() as u64,
            group.document.content_hash.len() as u64,
        ])?)?;
        Ok(semantic::MeasuredAnchor {
            document: group.document.key.clone(),
            revision_id: self.header.revision.id.clone(),
            content_hash: group.document.content_hash.clone(),
            range,
            kind,
        })
    }

    fn exact_candidate(
        &self,
        document: &native::DocumentKey,
        range: native::Range,
        kind: semantic::JoinKind,
        operation: &mut Reservation,
    ) -> Result<Option<String>> {
        let group = self.require_group(document)?;
        let ids = group.candidates.get(&(range.start, range.end, kind));
        let Some(id) = ids.filter(|ids| ids.len() == 1).and_then(BTreeSet::first) else {
            return Ok(None);
        };
        operation.grow(sizes::text(id))?;
        Ok(Some(id.clone()))
    }

    fn measures_calls(&self, document: &native::DocumentKey) -> Result<bool> {
        let group = self.require_group(document)?;
        Ok(group
            .support
            .get(&semantic::JoinKind::Callee)
            .is_some_and(|family| family.available))
    }

    fn use_extension(
        &self,
        claim: &CapturedClaim,
    ) -> Result<Option<(semantic::UseExtension, semantic::DerivedFrom)>> {
        Ok(self
            .local_claims
            .as_ref()
            .and_then(|claims| claims.extensions.get(&claim.fact_digest))
            .cloned())
    }

    fn charge_reference_work(&self, units: usize) -> Result<()> {
        self.ctx.charge(units)?;
        self.ctx.check_cancel()
    }

    fn documents(&self) -> Box<dyn Iterator<Item = Result<native::DocumentKey>> + '_> {
        if let Some(document) = &self.document {
            return Box::new(std::iter::once(Ok(document.clone())));
        }
        Box::new(DocumentCursor {
            conn: self.ctx.conn,
            rev: self.rev,
            source_set_id: self.header.source_set.id.clone(),
            last: -1,
            reverse: false,
            page: VecDeque::new(),
            done: false,
        })
    }

    fn document_declarations(
        &self,
        document: &native::DocumentKey,
        operation: &mut Self::Operation,
    ) -> Result<Vec<Cow<'_, native::Declaration>>> {
        let Some(group) = self.borrowed_group(document)? else {
            return Ok(vec![]);
        };
        let count = group.native.declarations.len();
        self.charge_reference_work(count)?;
        operation.grow(sizes::sum(&[
            std::mem::size_of::<Vec<Cow<'_, native::Declaration>>>() as u64,
            (count as u64)
                .checked_mul(std::mem::size_of::<Cow<'_, native::Declaration>>() as u64)
                .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?,
        ])?)?;
        let mut result = Vec::with_capacity(count);
        result.extend(group.native.declarations.iter().map(Cow::Borrowed));
        Ok(result)
    }

    fn reference_owner(
        &self,
        document: &native::DocumentKey,
        range: &native::Range,
        operation: &mut Self::Operation,
    ) -> Result<Option<String>> {
        let Some(group) = self.borrowed_group(document)? else {
            return Ok(None);
        };
        // Indexed once per loaded group: a scan of every declaration per producer reference
        // grew with declarations times references (#1721). Charged before it is built; its
        // bytes are prepaid in the group's charge.
        let spans = match group.declaration_spans.get() {
            Some(spans) => spans,
            None => {
                self.charge_reference_work(group.native.declarations.len())?;
                group.declaration_spans.get_or_init(|| {
                    super::measured::ContainmentIndex::new(
                        group.native.declarations.iter().map(|d| &d.range),
                    )
                })
            }
        };
        // The query streams the containing declarations; the owner ID it returns is the only
        // allocation, admitted into the operation first.
        spans.owner(
            &group.native.declarations,
            range,
            || self.charge_reference_work(1),
            |bytes| operation.grow(bytes),
        )
    }

    fn declaration_of(
        &self,
        document: &native::DocumentKey,
        id: &str,
    ) -> Result<Option<Cow<'_, native::Declaration>>> {
        Ok(self.borrowed_group(document)?.and_then(|group| {
            group
                .declaration_ids
                .get(id)
                .and_then(|ids| ids.first())
                .map(|&index| Cow::Borrowed(&group.native.declarations[index]))
        }))
    }

    fn declarations_with_id(
        &self,
        document: &native::DocumentKey,
        id: &str,
        operation: &mut Self::Operation,
    ) -> Result<Vec<Cow<'_, native::Declaration>>> {
        Ok(match self.borrowed_group(document)? {
            Some(group) => DocGroup::pick(
                &group.native.declarations,
                group.declaration_ids.get(id),
                operation,
            )?,
            None => vec![],
        })
    }

    fn declarations_with_key(
        &self,
        document: &native::DocumentKey,
        key: &[u8],
        operation: &mut Self::Operation,
    ) -> Result<Vec<Cow<'_, native::Declaration>>> {
        Ok(match self.borrowed_group(document)? {
            Some(group) => DocGroup::pick(
                &group.native.declarations,
                group.declaration_keys()?.get(key),
                operation,
            )?,
            None => vec![],
        })
    }

    fn has_declaration_name(
        &self,
        document: &native::DocumentKey,
        start: usize,
        end: usize,
        spelling: &str,
    ) -> Result<bool> {
        Ok(match self.borrowed_group(document)? {
            Some(group) => group
                .declaration_names
                .contains(&(start, end, spelling.to_owned())),
            None => false,
        })
    }

    fn call_of(
        &self,
        document: &native::DocumentKey,
        id: &str,
    ) -> Result<Option<Cow<'_, native::Call>>> {
        Ok(self.borrowed_group(document)?.and_then(|group| {
            group
                .call_ids
                .get(id)
                .and_then(|ids| ids.first())
                .map(|&index| Cow::Borrowed(&group.native.calls[index]))
        }))
    }

    fn calls_with_id(
        &self,
        document: &native::DocumentKey,
        id: &str,
        operation: &mut Self::Operation,
    ) -> Result<Vec<Cow<'_, native::Call>>> {
        Ok(match self.borrowed_group(document)? {
            Some(group) => DocGroup::pick(&group.native.calls, group.call_ids.get(id), operation)?,
            None => vec![],
        })
    }

    fn reference_of(
        &self,
        document: &native::DocumentKey,
        id: &str,
    ) -> Result<Option<Cow<'_, native::Reference>>> {
        Ok(self.borrowed_group(document)?.and_then(|group| {
            group
                .reference_ids
                .get(id)
                .and_then(|ids| ids.first())
                .map(|&index| Cow::Borrowed(&group.native.references[index]))
        }))
    }

    fn references_with_id(
        &self,
        document: &native::DocumentKey,
        id: &str,
        operation: &mut Self::Operation,
    ) -> Result<Vec<Cow<'_, native::Reference>>> {
        Ok(match self.borrowed_group(document)? {
            Some(group) => DocGroup::pick(
                &group.native.references,
                group.reference_ids.get(id),
                operation,
            )?,
            None => vec![],
        })
    }
}

impl ProofIdentities for StagedSide<'_> {
    fn proof(&self, proof_id: &str) -> Result<Option<ProofRef>> {
        if let Some(local) = &self.local_claims {
            self.ctx.charge(1)?;
            return Ok(local.by_proof.get(proof_id).map(|&(index, _)| {
                let claim = &local.claims[index];
                ProofRef {
                    language: claim.language.clone(),
                    path: claim.envelope.relative_path.clone(),
                    record_kind: claim.envelope.record_kind.clone(),
                    fact_digest: claim.fact_digest.clone(),
                    artifact_hash: claim.artifact_hash.clone(),
                }
            }));
        }
        let proof = if self.filtered {
            let sql = format!(
                "SELECT s.language, s.path, c.record_kind, c.fact_digest, a.sha256 FROM proof_identities c \
                 JOIN sources s ON s.ord=c.source_ord JOIN artifacts a ON a.ordinal=c.artifact {} WHERE c.proof_id=?1",
                self.proof_filter()
            );
            self.ctx
                .conn
                .prepare_cached(&sql)?
                .query_row([proof_id], |row| {
                    Ok(ProofRef {
                        language: row.get(0)?,
                        path: row.get(1)?,
                        record_kind: row.get(2)?,
                        fact_digest: row.get(3)?,
                        artifact_hash: row.get(4)?,
                    })
                })
                .optional()?
        } else {
            self.ctx.proof_row(proof_id)?.map(|row| ProofRef {
                language: row.language.clone(),
                path: row.path.clone(),
                record_kind: row.record_kind.clone(),
                fact_digest: row.fact_digest.clone(),
                artifact_hash: row.artifact_hash.clone(),
            })
        };
        Ok(proof.filter(|proof| {
            self.document.as_ref().is_none_or(|document| {
                document.language == proof.language && document.path == proof.path
            })
        }))
    }

    fn check_proof(&self, proof_id: &str, kind: &str, digest: &str) -> Result<()> {
        if self.local_claims.is_some() {
            self.claim(proof_id, kind, digest)?;
            return Ok(());
        }
        let proof = self
            .proof(proof_id)?
            .ok_or(ScipCaptureError::MissingProof)?;
        if proof.record_kind != kind || proof.fact_digest != digest {
            return Err(ScipCaptureError::MissingProof.into());
        }
        Ok(())
    }
}

impl<'a> JoinStore for StagedSide<'a> {
    fn has_unclaimed_source(&self, language: &str) -> Result<bool> {
        let key = (self.rev, language.to_owned());
        if let Some(&unread) = self.ctx.unread.borrow().get(&key) {
            return Ok(unread);
        }
        self.charge(1)?;
        let [oversized, not_utf8, non_regular] =
            crate::skipped_source::placeholder_hashes(language);
        let unread = exists(
            self.ctx.conn,
            "SELECT 1 FROM nat_docs WHERE rev=?1 AND language=?2 AND content_hash IN (?3,?4,?5) LIMIT 1",
            &[&self.rev, &language, &oversized, &not_utf8, &non_regular],
        )? || exists(
            self.ctx.conn,
            "SELECT 1 FROM documents d JOIN sources s ON s.ord=d.source_ord WHERE d.capped IN (?1,?2) AND s.language=?3 LIMIT 1",
            &[
                &crate::scip_raw::DocumentCap::code(Some(crate::scip_raw::DocumentCap::Document)),
                &crate::scip_raw::DocumentCap::code(Some(
                    crate::scip_raw::DocumentCap::InvalidRange,
                )),
                &language,
            ],
        )?;
        self.ctx.unread.borrow_mut().insert(key, unread);
        Ok(unread)
    }

    fn claims(&self) -> Box<dyn Iterator<Item = Result<Cow<'_, CapturedClaim>>> + '_> {
        match &self.local_claims {
            Some(local) => Box::new(local.claims.iter().map(|claim| Ok(Cow::Borrowed(claim)))),
            None => Box::new(std::iter::once(Err(anyhow::anyhow!(
                "document claim owner required"
            )))),
        }
    }

    fn lookup_proof(&self, proof: &str, kind: &str, digest: &str) -> Result<()> {
        self.check_proof(proof, kind, digest)
    }

    fn claim(&self, proof: &str, kind: &str, digest: &str) -> Result<Cow<'_, CapturedClaim>> {
        let local = self
            .local_claims
            .as_ref()
            .context("document claim owner required")?;
        self.ctx.charge(1)?;
        let claim = local
            .by_proof
            .get(proof)
            .map(|&(index, _)| &local.claims[index])
            .ok_or(ScipCaptureError::MissingProof)?;
        if claim.envelope.record_kind != kind || claim.fact_digest != digest {
            return Err(ScipCaptureError::MissingProof.into());
        }
        Ok(Cow::Borrowed(claim))
    }

    fn shared_symbol_information(&self, claim: &CapturedClaim) -> Result<bool> {
        self.ctx.charge(1)?;
        let shared: bool = self
            .ctx
            .conn
            .prepare_cached(crate::store::staging::SHARED_INFORMATION)?
            .query_row([&claim.captured_proof_id], |row| row.get(0))?;
        // A rejoin's destination decides over the claims of the documents it keeps unchanged
        // (#1611), so a key its dropped documents shared can publish from one remaining claim.
        // Dropping claims never shares a key, so only a shared one is re-decided.
        let local = claim.envelope.raw["symbol"]
            .as_str()
            .is_some_and(|symbol| symbol.starts_with("local "));
        if !shared || self.rev == 0 || local {
            return Ok(shared);
        }
        self.ctx.charge(1)?;
        Ok(self
            .ctx
            .conn
            .prepare_cached(crate::store::staging::SHARED_AT_DESTINATION)?
            .query_row([&claim.captured_proof_id], |row| row.get(0))?)
    }

    fn incomplete_name(&self, symbol: &str) -> Result<bool> {
        let any = match self.ctx.incomplete_names.get() {
            Some(any) => *any,
            None => {
                let any = exists(
                    self.ctx.conn,
                    "SELECT 1 FROM lost_definitions UNION ALL SELECT 1 FROM split_names LIMIT 1",
                    &[],
                )?;
                *self.ctx.incomplete_names.get_or_init(|| any)
            }
        };
        if !any || !symbol.starts_with("scip-typescript ") {
            return Ok(false);
        }
        self.ctx.charge(1)?;
        exists(
            self.ctx.conn,
            "SELECT 1 FROM lost_definitions WHERE symbol=?1 UNION ALL SELECT 1 FROM split_names WHERE symbol=?1",
            &[&symbol],
        )
    }

    fn symbol_kind(&self, language: &str, path: &str, symbol: &str) -> Result<Option<i64>> {
        let document = self
            .document
            .as_ref()
            .context("document claim owner required")?;
        anyhow::ensure!(
            document.language == language && document.path == path,
            "foreign symbol-kind document"
        );
        let local = self
            .local_claims
            .as_ref()
            .context("document claim owner required")?;
        Ok(local.symbol_kinds.get(symbol).copied().flatten())
    }

    fn occurrence_range(
        &self,
        claim: &CapturedClaim,
        admitted_encoding: u8,
    ) -> Result<native::Range> {
        let (encoding, endpoints) = occurrence_endpoints(claim, admitted_encoding)?;
        self.mapped_claim_range(claim, admitted_encoding, encoding, endpoints)
    }
    fn enclosing_occurrence_range(
        &self,
        claim: &CapturedClaim,
        admitted_encoding: u8,
    ) -> Result<native::Range> {
        let (encoding, endpoints) = range_endpoints(
            &claim.envelope.raw["enclosingRange"],
            claim.envelope.position_encoding,
            admitted_encoding,
        )?;
        self.mapped_claim_range(claim, admitted_encoding, encoding, endpoints)
    }

    fn role_sites(&self, document: &native::DocumentKey) -> Result<RoleSites> {
        #[cfg(feature = "test-support")]
        super::note_parsed_role_site_document(document);
        let group = self.require_group(document)?;
        source_role_sites(
            document.language.as_str(),
            group.text.as_bytes(),
            group.native.capability_reports.first(),
        )
    }

    fn role_sites_reserved(
        &self,
        document: &native::DocumentKey,
        operation: &mut Self::Operation,
    ) -> Result<RoleSites> {
        #[cfg(feature = "test-support")]
        super::note_parsed_role_site_document(document);
        let group = self.require_group(document)?;
        let (sites, tree) = super::source_role_sites_parsed(
            document.language.as_str(),
            document.path.as_str(),
            group.text.as_bytes(),
            group.native.capability_reports.first(),
            &mut |bytes| operation.grow(bytes()?),
        )?;
        if let Some(local) = &self.local_claims {
            let text = (group.text.as_ptr() as usize, group.text.len());
            *local.parsed.borrow_mut() = tree.map(|tree| (text, tree));
        }
        Ok(sites)
    }

    fn take_parsed_tree(&self, document: &native::DocumentKey) -> Option<tree_sitter::Tree> {
        let local = self.local_claims.as_ref()?;
        let (text, tree) = local.parsed.borrow_mut().take()?;
        // Only the tree of this view's own document group text.
        let group = self.local_group.as_ref()?;
        let current = (group.text.as_ptr() as usize, group.text.len());
        (self.document.as_ref() == Some(document) && text == current).then_some(tree)
    }

    fn charge(&self, units: usize) -> Result<()> {
        self.ctx.charge(units)?;
        self.ctx.check_cancel()
    }
}

fn local_columns(key: &ScopedKey) -> (&str, &str) {
    match &key.1 {
        Some(document) => (&document.language, &document.path),
        None => ("", ""),
    }
}

fn exists(conn: &Connection, sql: &str, values: &[&dyn rusqlite::ToSql]) -> Result<bool> {
    Ok(conn
        .prepare_cached(sql)?
        .query_row(values, |_| Ok(()))
        .optional()?
        .is_some())
}

fn language_of(name: &str) -> Result<semantic::Language> {
    Ok(serde_json::from_value(serde_json::json!(name))?)
}

/// The captured basis of a document, from the batch header and the document's artifact (§4.4 e).
/// A delta's inherited document keeps its base basis (#1416): the base artifact, the base's
/// captured revision C and source manifest. C's toolchain, config and dependency hashes equal
/// the delta's capture (admission rule 3).
struct StagedBasis<'a> {
    conn: &'a Connection,
    descriptor: &'a Descriptor,
    producer: &'a semantic::Producer,
    captured: &'a native::Revision,
    base: Option<&'a crate::store::staging::StagedDeltaBase>,
}

impl StagedBasis<'_> {
    /// Whether the document is a delta's inherited document.
    fn inherited(&self, document: &native::DocumentKey) -> Result<bool> {
        if self.base.is_none() {
            return Ok(false);
        }
        Ok(self
            .conn
            .prepare_cached(
                "SELECT c.inherited FROM sources s JOIN coverage c ON c.source_ord=s.ord WHERE s.language=?1 AND s.path=?2",
            )?
            .query_row(params![document.language, document.path], |row| row.get::<_, bool>(0))
            .optional()?
            .unwrap_or(false))
    }

    /// The captured revision and source manifest a document's basis names.
    fn capture_of(&self, document: &native::DocumentKey) -> Result<(&str, &str)> {
        Ok(match self.base {
            Some(base) if self.inherited(document)? => (
                base.descriptor.source_revision.as_str(),
                base.descriptor.source_manifest_hash.as_str(),
            ),
            _ => (
                self.captured.id.as_str(),
                self.descriptor.source_manifest_hash.as_str(),
            ),
        })
    }
}

impl BasisFor for StagedBasis<'_> {
    fn basis_for(&self, document: &native::DocumentKey) -> Result<Option<semantic::SemanticBasis>> {
        let language = language_of(&document.language)?;
        if !self.producer.languages.contains(&language) {
            return Ok(None);
        }
        let assigned: Option<(Option<i64>, bool)> = self
            .conn
            .prepare_cached(
                "SELECT c.artifact, c.inherited FROM sources s JOIN coverage c ON c.source_ord=s.ord WHERE s.language=?1 AND s.path=?2",
            )?
            .query_row(params![document.language, document.path], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((assigned, inherited)) = assigned else {
            return Ok(None);
        };
        let (artifacts, assigned, revision_id, source_manifest_hash) = match self.base {
            Some(base) if inherited => (
                &base.descriptor.artifacts,
                assigned.map(|ordinal| {
                    ordinal - i64::from(crate::store::staging::BASE_ARTIFACT_OFFSET)
                }),
                &base.descriptor.source_revision,
                &base.descriptor.source_manifest_hash,
            ),
            _ => (
                &self.descriptor.artifacts,
                assigned,
                &self.captured.id,
                &self.descriptor.source_manifest_hash,
            ),
        };
        let ordinal = basis_artifact_ordinal(
            artifacts,
            &document.language,
            assigned.map(|ordinal| ordinal as u32),
        );
        let Some(artifact) = artifacts
            .iter()
            .find(|artifact| artifact.ordinal == ordinal)
        else {
            return Ok(None);
        };
        Ok(Some(semantic::SemanticBasis {
            producer_id: self.producer.id.clone(),
            producer_version: self.producer.version.clone(),
            producer_hash: self.producer.executable_hash.clone(),
            artifact_hash: artifact.sha256.clone(),
            language,
            source_set_id: document.source_set_id.clone(),
            revision_id: revision_id.clone(),
            source_manifest_hash: source_manifest_hash.clone(),
            toolchain_hash: self.captured.toolchain_hash.clone(),
            config_hash: self.captured.config_hash.clone(),
            dependency_hash: self.captured.dependency_hash.clone(),
            lookup_dependencies: vec![],
        }))
    }
}

/// Streams the revision's inventory once into `nat_docs`: the identity of every document the
/// rejoin may ask about. Declaration name status (`nat_declarations`) is not streamed here:
/// settlement only asks about exact-definition targets, whose status discovery writes from the
/// document groups it holds (`streaming::GlobalWriter::target_declarations`), every attempt.
fn native_pass(ctx: &JoinCtx<'_>, reader: &NativeReader<'_>, rev: u8) -> Result<()> {
    let conn = ctx.conn;
    if exists(conn, "SELECT 1 FROM nat_done WHERE rev=?1", &[&rev])? {
        return Ok(());
    }
    for table in ["nat_docs", "nat_done"] {
        conn.execute(&format!("DELETE FROM {table} WHERE rev=?1"), [rev])?;
    }
    conn.execute_batch(crate::store::staging::UNIT_BEGIN)?;
    let outcome = (|| -> Result<()> {
        let mut stream = reader.inventory()?;
        let mut ord = 0i64;
        while let Some(document) = stream.next_document()? {
            ctx.check_cancel()?;
            ctx.row("nat_docs")?;
            conn.prepare_cached("INSERT INTO nat_docs VALUES(?1,?2,?3,?4,?5,?6,NULL)")?
                .execute(params![
                    rev,
                    ord,
                    document.key.language,
                    document.key.path,
                    document.content_hash,
                    document.byte_length as i64
                ])?;
            ord += 1;
        }
        conn.execute("INSERT INTO nat_done VALUES(?1)", [rev])?;
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            conn.execute_batch(crate::store::staging::UNIT_COMMIT)?;
            Ok(())
        }
        Err(error) => {
            let _ = conn.execute_batch(crate::store::staging::UNIT_ROLLBACK);
            for table in ["nat_docs", "nat_done"] {
                let _ = conn.execute(&format!("DELETE FROM {table} WHERE rev=?1"), [rev]);
            }
            Err(error)
        }
    }
}

/// Runs one pass in a single stage transaction. The stage has no journal, so a failed pass
/// commits what it wrote rather than rolling back; the next attempt clears every join table.
fn in_transaction<T>(conn: &Connection, pass: impl FnOnce() -> Result<T>) -> Result<T> {
    conn.execute_batch(crate::store::staging::UNIT_BEGIN)?;
    let result = pass();
    let committed = conn.execute_batch(crate::store::staging::UNIT_COMMIT);
    if committed.is_err() {
        let _ = conn.execute_batch(crate::store::staging::UNIT_ROLLBACK);
    }
    let value = result?;
    committed?;
    Ok(value)
}

/// Clears the destination-dependent tables when the destination differs from the last attempt.
fn reset_for_destination(conn: &Connection, destination: IndexPin) -> Result<i64> {
    for table in JOIN_TABLES {
        conn.execute(&format!("DELETE FROM {table}"), [])?;
    }
    let generation = destination.index_generation.to_string();
    let previous: Option<(String, i64)> = conn
        .prepare_cached("SELECT generation, revision FROM join_state")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if previous.as_ref() != Some(&(generation.clone(), destination.index_revision as i64)) {
        for table in ["nat_docs", "nat_done"] {
            conn.execute(&format!("DELETE FROM {table} WHERE rev=1"), [])?;
        }
    }
    // Every attempt takes a fresh nonce, so a `JoinedBatch` sealed by an earlier attempt no
    // longer matches once a later attempt has cleared or partly refilled the output tables.
    let attempt = NEXT_ATTEMPT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as i64;
    conn.execute(
        "INSERT OR REPLACE INTO join_state VALUES(1,?1,?2,?3)",
        params![generation, destination.index_revision as i64, attempt],
    )?;
    Ok(attempt)
}

static NEXT_ATTEMPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The native rows an earlier attempt left in the stage. They count against `staged_rows`
/// together with the rows this attempt writes.
fn retained_rows(conn: &Connection) -> Result<u64> {
    let mut total = 0u64;
    let count = conn
        .prepare_cached("SELECT COUNT(*) FROM nat_docs")?
        .query_row([], |row| row.get::<_, i64>(0))?;
    total = total
        .checked_add(u64::try_from(count)?)
        .ok_or_else(|| ScipCaptureError::LimitExceeded("staged rows".into()))?;
    Ok(total)
}

/// One staged join: the sides, the captured basis and the emission validator.
struct StagedJoin<'a> {
    ctx: &'a JoinCtx<'a>,
    producer: &'a semantic::Producer,
    descriptor: &'a Descriptor,
    admitted_encoding: u8,
    captured: StagedSide<'a>,
    destination: StagedSide<'a>,
    filtered: StagedSide<'a>,
    destination_header: &'a NativeHeader,
    reimport_context_matches: bool,
    validator: EmissionValidator<'a>,
    /// Validates a delta's inherited documents against their base capture C (#1416).
    base_validator: Option<EmissionValidator<'a>>,
    basis: StagedBasis<'a>,
    emitted: Cell<[i64; OUTPUT_TABLES.len()]>,
    /// Set after eligibility when a document's destination join must equal its captured join:
    /// a shared pin, and every document with claims eligible, so the eligible view of the
    /// captured global rows is all of them.
    identical_joins: Cell<bool>,
    identity_kind: &'static str,
    descriptor_sha256: &'a str,
    witnessed: bool,
}

const COVERAGE: usize = 0;
const PROVENANCE: usize = 1;
const SYMBOLS: usize = 2;
const BINDINGS: usize = 3;
const REFERENCES: usize = 4;
const CALLS: usize = 5;
const RELATIONSHIPS: usize = 6;
const PRODUCER_REFERENCES: usize = 7;
const REFERENCE_REGIONS: usize = 8;
const REFERENCE_AUTHORITY: usize = 9;
const REFERENCE_SETTLEMENT: usize = 10;

/// A captured document's join as eligibility computed it: its decoded claims, facts and charge.
struct CapturedJoin {
    claims: Rc<DocumentClaims>,
    facts: super::join::SettledFacts,
    reservation: Reservation,
}

/// The output tables of settlement, which a discarded speculative settlement clears.
const OUTPUT_TABLES: [&str; 11] = [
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
];

/// The source-eligibility decision of one captured document: the single `w_docs` row its
/// eligibility pass writes, and everything coverage later needs from that pass.
#[derive(Default, Clone, Copy)]
struct DocFlags {
    requested: bool,
    failed: bool,
    eligible: bool,
    unsupported: bool,
    /// Claims whose captured and destination anchors are both unsupported. No settled fact
    /// can claim one of them, so they keep the `unsupported` outcome.
    unsupported_claims: u64,
    /// Claims other than symbol information: the document's report denominator.
    claims: u64,
    /// The per-document cap it was admitted under (`scip_raw::DocumentCap`).
    capped: Option<crate::scip_raw::DocumentCap>,
    /// The unsupported claims by the kind of native gap that hid them (#520).
    gaps: [u64; 4],
}

/// Admitted claims whose source is not a document of the captured revision. Admission binds
/// every staged claim to a listed source, so this guards against a broken stage, not input.
const UNLISTED_CLAIM_DOCUMENT_SQL: &str = "SELECT 1 FROM sources s WHERE EXISTS \
    (SELECT 1 FROM claims c WHERE c.source_ord=s.ord) AND NOT EXISTS (SELECT 1 FROM nat_docs d \
    WHERE d.rev=0 AND d.language=s.language AND d.path=s.path) LIMIT 1";

/// A captured document with claims that is not eligible: its global rows leave the eligible
/// view of a shared pin.
const INELIGIBLE_CLAIM_DOCUMENT_SQL: &str = "SELECT 1 FROM w_docs w WHERE (w.eligible=0 OR w.failed=1) \
    AND EXISTS (SELECT 1 FROM claims c WHERE c.source_ord=w.source_ord) LIMIT 1";

const DOCUMENT_FLAGS_SQL: &str = "SELECT w.requested, w.failed, w.eligible, w.unsupported, \
    w.unsupported_claims, w.claims, c.exclusion, d.capped, w.gaps_macro_invocation, \
    w.gaps_attribute_item, w.gaps_macro_definition, w.gaps_other FROM sources s LEFT JOIN w_docs w ON \
    w.source_ord=s.ord LEFT JOIN coverage c ON c.source_ord=s.ord LEFT JOIN documents d ON \
    d.source_ord=s.ord WHERE s.language=?1 AND s.path=?2";

impl StagedJoin<'_> {
    fn reference_closure(&self, doc: Option<i64>) -> Result<()> {
        self.ctx.check_cancel()?;
        let authority: i64 = match doc {
            Some(doc) => self
                .conn()
                .prepare_cached("SELECT count(*) FROM out_reference_authority WHERE doc=?1")?
                .query_row([doc], |row| row.get(0))?,
            None => self.emitted.get()[REFERENCE_AUTHORITY],
        };
        self.ctx.charge(usize::try_from(authority)?)?;
        let scope = if doc.is_some() { "o.doc=?1 AND " } else { "" };
        let proof = format!(
            "SELECT 1 FROM out_producer_references o \
             LEFT JOIN out_provenance p ON p.id=o.provenance_id AND p.doc=o.doc \
             LEFT JOIN claims c ON c.claim_id=p.claim_id AND p.claim_id>0 \
             LEFT JOIN witness_proofs w ON w.identity_id=p.claim_id AND p.claim_id<0 \
             WHERE {scope}(p.kind IS NOT 2 OR \
             COALESCE(c.record_kind,w.record_kind) IS NOT json_extract(o.body,'$.derivedFrom.recordKind') OR \
             NOT CASE json_extract(o.body,'$.derivedFrom.recordKind') WHEN 'occurrence' THEN 1 \
             WHEN 'generatedUse' THEN json_extract(o.body,'$.extensionDerivedFrom') IS NULL ELSE 0 END OR \
             COALESCE(c.proof_id,w.proof_id) IS NOT json_extract(o.body,'$.derivedFrom.provenanceId') OR \
             COALESCE(c.fact_digest,w.fact_digest) IS NOT json_extract(o.body,'$.derivedFrom.factDigest') OR \
             (json_extract(o.body,'$.extensionDerivedFrom') IS NOT NULL AND \
             NOT EXISTS(SELECT 1 FROM claims e WHERE e.proof_id=json_extract(o.body,'$.extensionDerivedFrom.provenanceId') \
             AND e.record_kind='useExtension' \
             AND e.fact_digest=json_extract(o.body,'$.extensionDerivedFrom.factDigest')) AND \
             NOT EXISTS(SELECT 1 FROM witness_proofs e WHERE e.proof_id=json_extract(o.body,'$.extensionDerivedFrom.provenanceId') \
             AND e.record_kind='useExtension' \
             AND e.fact_digest=json_extract(o.body,'$.extensionDerivedFrom.factDigest')))) \
             LIMIT 1"
        );
        let values: Vec<&dyn rusqlite::ToSql> =
            doc.iter().map(|ord| ord as &dyn rusqlite::ToSql).collect();
        if exists(self.conn(), &proof, &values)? {
            return Err(closure_failure(
                "producer reference without its unique raw occurrence",
                None,
            ));
        }
        if !crate::store::staging::publication::reference_outputs_match(self.conn(), "", doc)? {
            return Err(closure_failure(
                "reference output differs from authenticated settlement",
                None,
            ));
        }
        let regions = format!(
            "SELECT 1 FROM out_reference_regions o LEFT JOIN out_coverage c ON c.ord=o.doc \
             LEFT JOIN nat_docs d ON d.language=c.language AND d.path=c.path AND d.rev=?{rev} \
             WHERE {scope}(d.content_hash IS NULL \
             OR d.content_hash IS NOT json_extract(o.body,'$.contentHash') \
             OR d.language IS NOT json_extract(o.body,'$.document.language') \
             OR d.path IS NOT json_extract(o.body,'$.document.path') \
             OR json_extract(c.body,'$.state') NOT IN ('complete','partial') \
             OR COALESCE(json_extract(c.body,'$.reasons.capped'),0)<>0) LIMIT 1",
            rev = values.len() + 1,
        );
        let mut values = values;
        values.push(&self.destination.rev);
        if exists(self.conn(), &regions, &values)? {
            return Err(closure_failure(
                "reference region without selected version",
                None,
            ));
        }
        self.ctx.check_cancel()
    }

    fn conn(&self) -> &Connection {
        self.ctx.conn
    }

    fn captured_id(&self) -> &str {
        &self.captured.header.revision.id
    }

    fn destination_id(&self) -> &str {
        &self.destination_header.revision.id
    }

    /// The `out_coverage.ord` of the document being settled: its coverage row follows its facts.
    fn current_document(&self) -> i64 {
        self.emitted.get()[COVERAGE]
    }

    fn next_ord(&self, table: usize) -> i64 {
        let mut counts = self.emitted.get();
        let ord = counts[table];
        counts[table] += 1;
        self.emitted.set(counts);
        ord
    }

    fn unchanged(&self, document: &native::DocumentKey) -> Result<bool> {
        if self.destination.rev == self.captured.rev {
            return Ok(true);
        }
        exists(
            self.conn(),
            "SELECT 1 FROM nat_docs a JOIN nat_docs b ON b.rev=1 AND b.language=a.language AND b.path=a.path \
             WHERE a.rev=0 AND a.language=?1 AND a.path=?2 AND b.content_hash=a.content_hash",
            &[&document.language, &document.path],
        )
    }

    /// Whether `syntax_id` is a captured exact definition of `document`: the anchor of an exact
    /// declaration-name join of the captured revision, so a named captured declaration or a
    /// root module (#1235).
    fn captured_definition(&self, document: &native::DocumentKey, syntax_id: &str) -> Result<bool> {
        self.ctx.charge(1)?;
        exists(
            self.conn(),
            "SELECT 1 FROM g_definitions WHERE side=0 AND owner_doc=\
             (SELECT ord FROM sources WHERE language=?1 AND path=?2) AND syntax_id=?3",
            &[&document.language, &document.path, &codec::sid(syntax_id)],
        )
    }

    /// The document ordinal and name facts of one declaration in a revision.
    fn declaration_status(
        &self,
        rev: u8,
        document: &native::DocumentKey,
        syntax_id: &str,
    ) -> Result<Vec<(bool, bool, bool)>> {
        self.ctx.charge(1)?;
        let mut statement = self.conn().prepare_cached(
            "SELECT n.named, n.name_ok, n.text_bound FROM nat_declarations n JOIN nat_docs d \
             ON d.rev=n.rev AND d.ord=n.doc_ord WHERE n.rev=?1 AND d.language=?2 AND d.path=?3 AND n.syntax_id=?4",
        )?;
        Ok(statement
            .query_map(
                params![rev, document.language, document.path, codec::sid(syntax_id)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Prepays the document-key copies of `views` document-local views before they are made.
    fn view_keys(&self, document: &native::DocumentKey, views: u64) -> Result<Reservation> {
        let key = sizes::sum(&[
            std::mem::size_of::<native::DocumentKey>() as u64,
            sizes::document(document)?,
        ])?;
        self.ctx.live.reserve(
            key.checked_mul(views)
                .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?,
        )
    }

    fn exclusion(&self, document: &native::DocumentKey) -> Result<Option<String>> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT c.exclusion FROM sources s JOIN coverage c ON c.source_ord=s.ord WHERE s.language=?1 AND s.path=?2",
            )?
            .query_row(params![document.language, document.path], |row| row.get(0))
            .optional()?
            .flatten())
    }

    fn covered_reference_input(&self, doc: &native::DocumentKey) -> Result<bool> {
        if self.descriptor.completion != crate::scip_raw::Completion::Complete {
            return Ok(false);
        }
        if let Some(base) = self.basis.base
            && self.basis.inherited(doc)?
            && base.descriptor.completion != crate::scip_raw::Completion::Complete
        {
            return Ok(false);
        }
        exists(
            self.conn(),
            "SELECT 1 FROM sources s JOIN coverage c ON c.source_ord=s.ord \
             JOIN documents d ON d.source_ord=s.ord AND d.artifact=c.artifact \
             WHERE s.language=?1 AND s.path=?2 AND c.exclusion IS NULL AND d.capped=0",
            &[&doc.language, &doc.path],
        )
    }

    /// Pass 2: with the complete captured context, joins one captured document at a time and
    /// decides its whole-document source eligibility. Only the decision row survives; the
    /// document's captured facts are released before the next document.
    fn eligibility(&self, global: &streaming::CompletedGlobal<'_>) -> Result<()> {
        if exists(self.conn(), UNLISTED_CLAIM_DOCUMENT_SQL, &[])? {
            anyhow::bail!("missing admitted claim document");
        }
        // Each document's decision is independent of the others, so the order is free.
        for document in self.captured.documents_reversed() {
            self.eligibility_document(&document?, global)?;
        }
        Ok(())
    }

    /// Decides one captured document's source eligibility and writes its `w_docs` row. Returns
    /// the decision and, for a document with claims, the captured join it was decided on, with
    /// its decoded claims and the join's charge.
    fn eligibility_document(
        &self,
        document: &native::DocumentKey,
        global: &streaming::CompletedGlobal<'_>,
    ) -> Result<(DocFlags, Option<CapturedJoin>)> {
        self.ctx.check_cancel()?;
        let mut flags = DocFlags::default();
        if self
            .producer
            .languages
            .contains(&language_of(&document.language)?)
        {
            let reason = self.exclusion(document)?;
            if reason.as_deref() != Some("notRequested") {
                flags.requested = true;
            }
            if reason.as_deref() == Some("failed")
                || (reason.as_deref() != Some("notRequested") && !self.unchanged(document)?)
            {
                flags.failed = true;
            }
        }
        let claims = DocumentClaims::load(&self.captured, document)?;
        if flags.requested && !flags.failed && self.covered_reference_input(document)? {
            flags.eligible = true;
        }
        let mut joined = None;
        if !claims.claims.is_empty() {
            flags.claims = claims.non_information();
            let claims = Rc::new(claims);
            let _keys = self.view_keys(document, 1)?;
            let local = streaming::claims_side(&self.captured, document.clone(), claims.clone())?;
            let (facts, reservation) =
                streaming::join_document(&local, global, self.admitted_encoding)?;
            #[cfg(feature = "test-support")]
            crate::semantic_batch::testing::run_document_common_observer(
                0,
                document,
                &facts,
                self.conn(),
            );
            self.classify(document, &local, &facts, &mut flags)?;
            #[cfg(feature = "test-support")]
            if crate::semantic_batch::testing::eligibility_forced_failed(document) {
                flags.failed = true;
            }
            joined = Some(CapturedJoin {
                claims,
                facts,
                reservation,
            });
        }
        self.ctx.row("w_docs")?;
        self.conn()
            .prepare_cached(
                "INSERT INTO w_docs SELECT ord,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12 FROM sources WHERE language=?1 AND path=?2",
            )?
            .execute(params![
                document.language,
                document.path,
                flags.requested,
                flags.failed,
                flags.eligible,
                flags.unsupported,
                i64::try_from(flags.unsupported_claims)?,
                i64::try_from(flags.claims)?,
                i64::try_from(flags.gaps[0])?,
                i64::try_from(flags.gaps[1])?,
                i64::try_from(flags.gaps[2])?,
                i64::try_from(flags.gaps[3])?,
            ])?;
        Ok((flags, joined))
    }

    /// Passes 2 and 4 in one walk, for a shared pin: each document's eligibility, then at
    /// once its settlement and coverage, reusing the captured join eligibility was decided
    /// on. Settling a document before every decision is made assumes every document with
    /// claims is eligible, so that the eligible destination context is the whole captured
    /// one and each destination join equals its captured join (`identical_joins`). The first
    /// document with claims that is not eligible ends the assumption: the remaining decisions
    /// are still made, the settled rows are discarded (their row attempts stay charged) and
    /// `None` asks the caller for the separate settlement pass.
    fn eligibility_and_settlement(
        &self,
        global: &streaming::CompletedGlobal<'_>,
    ) -> Result<Option<BTreeMap<semantic::Language, LanguageTally>>> {
        if exists(self.conn(), UNLISTED_CLAIM_DOCUMENT_SQL, &[])? {
            anyhow::bail!("missing admitted claim document");
        }
        let unchanged = self.producer_documents_unchanged()?;
        let mut tallies = BTreeMap::new();
        let mut settling = true;
        self.identical_joins.set(true);
        for document in self.destination.documents() {
            let document = document?;
            if self.copied_document(&document, settling.then_some(&mut tallies))? {
                continue;
            }
            let (_, joined) = self.eligibility_document(&document, global)?;
            if !settling {
                continue;
            }
            let (flags, excluded) = self.document_flags(&document)?;
            let settled = flags.eligible && !flags.failed;
            if joined.is_some() && !settled {
                settling = false;
                continue;
            }
            let outcome = if settled {
                self.settle_document(&document, global, global, unchanged, joined)?
            } else {
                settle::DocumentOutcome::default()
            };
            self.document_coverage(
                &document,
                flags,
                excluded.as_deref(),
                &outcome,
                &mut tallies,
            )?;
        }
        if settling {
            return Ok(Some(tallies));
        }
        self.identical_joins.set(false);
        // The separate settlement settles every document: nothing is copied.
        self.conn().execute("DELETE FROM delta_copies", [])?;
        for table in OUTPUT_TABLES.iter().chain(&["out_settlements"]) {
            self.conn().execute(&format!("DELETE FROM {table}"), [])?;
        }
        self.emitted.set([0; OUTPUT_TABLES.len()]);
        Ok(None)
    }

    /// Starts a delta's copy scan before captured discovery (#1656). The candidates are the
    /// inherited documents whose head tuples `join_staged` staged in `delta_copies`; the
    /// symbols are those whose discovery rows the documents the delta does not inherit can
    /// change: each symbol their claims (base and delta copies) give presence to. The symbol
    /// set is held within the scan's own allowance, apart from the batch's budgets; a set past
    /// it copies nothing. Returns whether the scan runs.
    fn prepare_copies(&self) -> Result<bool> {
        let conn = self.conn();
        if self.copies_disqualified()? {
            return Ok(false);
        }
        // A JavaScript file added or removed beside a TypeScript one changes what a JavaScript
        // call into that one proves (#2005), and no claim names it. So the inherited
        // JavaScript documents are settled.
        conn.execute_batch(&format!(
            "INSERT OR IGNORE INTO delta_affected SELECT c.source_ord FROM coverage c \
             JOIN sources s ON s.ord=c.source_ord WHERE c.inherited=1 AND s.language='javascript' \
             AND EXISTS(SELECT 1 FROM ( \
                 SELECT n.path FROM sources n WHERE n.language='javascript' AND NOT EXISTS( \
                     SELECT 1 FROM base_documents b WHERE b.language=n.language AND b.path=n.path) \
                 UNION ALL \
                 SELECT b.path FROM base_documents b WHERE b.language='javascript' AND NOT EXISTS( \
                     SELECT 1 FROM sources n WHERE n.language=b.language AND n.path=b.path) \
             ) x JOIN sources t ON t.language='typescript' \
               AND t.path IN {}); \
             DELETE FROM scratch.delta_copy_candidates WHERE source_ord IN (SELECT source_ord FROM delta_affected);",
            crate::semantic_records::typescript_twins_sql("x.path")
        ))?;
        // The set is optional work: it is held against the scan's own allowance, never the
        // batch's live budget, and a set past that allowance copies nothing.
        let allowance = crate::store::staging::scan_allowance();
        let mut held = 0u64;
        let mut symbols = HashSet::new();
        let mut statement = conn.prepare("SELECT symbol FROM scratch.delta_prior_symbols")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            self.ctx.check_cancel()?;
            let symbol = row.get_ref(0)?.as_str()?;
            held = held
                .saturating_add(sizes::map_entries::<String, ()>(1)?)
                .saturating_add(sizes::text(symbol));
            if held > allowance {
                return Ok(false);
            }
            symbols.insert(symbol.to_owned());
        }
        *self.ctx.delta_scan.borrow_mut() = Some(DeltaScan { symbols });
        Ok(true)
    }

    /// Marks every inherited document affected (#1656): none is copied, and none reuses its
    /// base payload by key, because the scan that would bound what the delta changed for it
    /// did not run or did not hold.
    fn all_inherited_affected(&self) -> Result<()> {
        self.conn().execute_batch(
            "INSERT OR IGNORE INTO delta_affected SELECT source_ord FROM coverage WHERE inherited=1; \
             DELETE FROM delta_copies; DELETE FROM scratch.delta_copy_candidates;",
        )?;
        Ok(())
    }

    /// Whether the documents the delta does not inherit change a language-wide fact the
    /// settlement reads (`has_unclaimed_source`): a capped document, or a source read as a
    /// placeholder at either capture. A base copy whose claims were not read is unknown.
    ///
    /// These also cover the names that become or stop being uncertain (#1995). A definition is
    /// lost only in such a document. A name is split by its documents' definitions, and those of a
    /// document the delta doesn't inherit are among the scan's symbols.
    fn copies_disqualified(&self) -> Result<bool> {
        let conn = self.conn();
        if !exists(conn, "SELECT 1 FROM scratch.delta_scan_ready", &[])?
            || exists(conn, "SELECT 1 FROM scratch.delta_scan_given_up", &[])?
        {
            return Ok(true);
        }
        if exists(
            conn,
            "SELECT 1 FROM documents d JOIN coverage v ON v.source_ord=d.source_ord \
             WHERE v.inherited=0 AND d.capped<>0 LIMIT 1",
            &[],
        )? {
            return Ok(true);
        }
        for language in &self.producer.languages {
            let language = language.as_str();
            let [oversized, not_utf8, non_regular] =
                crate::skipped_source::placeholder_hashes(language);
            if exists(
                conn,
                "SELECT 1 FROM sources s LEFT JOIN coverage v ON v.source_ord=s.ord \
                 WHERE s.language=?1 AND s.content_hash IN (?2,?3,?4) AND COALESCE(v.inherited,0)=0 LIMIT 1",
                &[&language, &oversized, &not_utf8, &non_regular],
            )? || exists(
                conn,
                "SELECT 1 FROM base_documents b WHERE b.language=?1 AND b.content_hash IN (?2,?3,?4) LIMIT 1",
                &[&language, &oversized, &not_utf8, &non_regular],
            )? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Ends the copy scan after captured discovery (#1656). Every discovery row the documents
    /// the delta does not inherit own must name a symbol the scan checked, or nothing is
    /// copied. Then each remaining candidate, one at a time, is copied when it settled, with
    /// its bases' freshness at the destination, or dropped and settled.
    fn finish_copies(&self) -> Result<()> {
        let Some(scan) = self.ctx.delta_scan.borrow_mut().take() else {
            return Ok(());
        };
        let conn = self.conn();
        {
            let mut owned = conn.prepare(
                "SELECT symbol FROM g_definitions WHERE side=0 AND owner_doc IN (SELECT source_ord FROM coverage WHERE inherited=0) \
                 UNION SELECT symbol FROM g_methods WHERE side=0 AND owner_doc IN (SELECT source_ord FROM coverage WHERE inherited=0)",
            )?;
            let mut rows = owned.query([])?;
            while let Some(row) = rows.next()? {
                self.ctx.check_cancel()?;
                let symbol = row.get_ref(0)?.as_str()?;
                if !symbol.starts_with("local ") && !scan.symbols.contains(symbol) {
                    return self.all_inherited_affected();
                }
            }
        }
        drop(scan);
        let unchanged = self.producer_documents_unchanged()?;
        let mut after = -1i64;
        loop {
            #[cfg(feature = "test-support")]
            crate::semantic_batch::testing::run_before_delta_copy();
            self.ctx.check_cancel()?;
            let row: Option<(i64, String, String, String, String, i64, i64)> = conn
                .prepare_cached(
                    "SELECT d.source_ord,s.language,s.path,d.record,d.bases,d.tuple_id,d.payload_id \
                     FROM scratch.delta_copy_candidates d JOIN sources s ON s.ord=d.source_ord \
                     WHERE d.source_ord>?1 ORDER BY d.source_ord LIMIT 1",
                )?
                .query_row([after], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                })
                .optional()?;
            let Some((ord, language, path, record, bases, tuple_id, payload_id)) = row else {
                return Ok(());
            };
            after = ord;
            // Each record is decoded within the scan's own allowance; one past it is settled.
            if sizes::sum(&[sizes::text(&record), sizes::text(&bases)])?
                > crate::store::staging::scan_allowance()
            {
                continue;
            }
            let document = native::DocumentKey {
                source_set_id: self.captured.source_set_id().to_owned(),
                language,
                path,
            };
            let record: SettlementRecord =
                serde_json::from_str(&record).context("settlement record")?;
            let captured = self.captured.doc_row(&document)?;
            let destination = self.destination.doc_row(&document)?;
            let (Some((_, captured)), Some((_, destination))) = (captured, destination) else {
                continue;
            };
            if !record.settled() {
                continue;
            }
            let bases: Vec<crate::store::delta_batch::CopyBasis> =
                serde_json::from_str(&bases).context("copy bases")?;
            let mut freshness = Vec::with_capacity(bases.len());
            for basis in &bases {
                let fresh = self.basis_freshness(
                    captured.content_hash != destination.content_hash,
                    unchanged,
                    &settle::BasisComponents {
                        toolchain_hash: &basis.toolchain_hash,
                        config_hash: &basis.config_hash,
                        dependency_hash: &basis.dependency_hash,
                        producer_version: &basis.producer_version,
                        producer_hash: &basis.producer_hash,
                        language: language_of(&basis.language)?,
                    },
                );
                freshness.push((basis.basis_id, fresh));
            }
            // Only a document actually copied writes to the stage, one row in place of the
            // settled rows it would have written.
            conn.execute(
                "INSERT INTO delta_copies(source_ord,tuple_id,payload_id,freshness) VALUES(?1,?2,?3,?4)",
                params![ord, tuple_id, payload_id, to_json(&freshness)?],
            )?;
        }
    }

    /// Writes a copied document's eligibility row and adds its report contribution, from its
    /// payload's settlement record (#1656), and returns whether `document` is copied. It emits
    /// no `out_*` row: the publication names its head tuple's payload.
    fn copied_document(
        &self,
        document: &native::DocumentKey,
        tallies: Option<&mut BTreeMap<semantic::Language, LanguageTally>>,
    ) -> Result<bool> {
        let record: Option<String> = self
            .conn()
            .prepare_cached(
                "SELECT c.record FROM delta_copies d JOIN scratch.delta_copy_candidates c ON c.source_ord=d.source_ord \
                 JOIN sources s ON s.ord=d.source_ord WHERE s.language=?1 AND s.path=?2",
            )?
            .query_row(params![document.language, document.path], |row| row.get(0))
            .optional()?;
        let Some(record) = record else {
            return Ok(false);
        };
        self.ctx.check_cancel()?;
        let record: SettlementRecord =
            serde_json::from_str(&record).context("settlement record")?;
        self.ctx.row("w_docs")?;
        let w = record
            .w
            .map(i64::try_from)
            .map(|value| value.unwrap_or(i64::MAX));
        self.conn()
            .prepare_cached(
                "INSERT INTO w_docs SELECT ord,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12 FROM sources WHERE language=?1 AND path=?2",
            )?
            .execute(params![
                document.language,
                document.path,
                w[0],
                w[1],
                w[2],
                w[3],
                w[4],
                w[5],
                w[6],
                w[7],
                w[8],
                w[9],
            ])?;
        let language = language_of(&document.language)?;
        if let Some(tallies) = tallies
            && self.producer.languages.contains(&language)
        {
            add_tally(tallies, language, &document.path, &record);
        }
        #[cfg(feature = "test-support")]
        crate::semantic_batch::testing::note_settlement(document, true);
        Ok(true)
    }

    /// Classifies each claim of one captured document against its captured facts and the
    /// destination's measured anchors. A later failing claim fails the whole document.
    fn classify(
        &self,
        document: &native::DocumentKey,
        local: &StagedSide<'_>,
        facts: &super::join::SettledFacts,
        flags: &mut DocFlags,
    ) -> Result<()> {
        let enc = self.admitted_encoding;
        let mut sets = local.operation()?;
        let entry = sizes::map_entries::<&str, ()>(1)?;
        let mut declarations = BTreeSet::new();
        let mut calls = BTreeMap::new();
        let mut associations = BTreeSet::new();
        for binding in &facts.declaration_bindings {
            if binding.syntax_id.is_some() {
                sets.grow(sizes::sum(&[entry, entry])?)?;
                declarations.insert(binding.provenance_id.as_str());
                associations.insert(binding.provenance_id.as_str());
            }
        }
        for proof in facts.reference_claims.keys() {
            sets.grow(entry)?;
            associations.insert(proof.as_str());
        }
        for binding in &facts.call_bindings {
            if binding.call_id.is_some() {
                sets.grow(sizes::sum(&[
                    entry,
                    sizes::map_entries::<&str, &semantic::CallBinding>(1)?,
                ])?)?;
                // The last binding of a proof is the one the whole-corpus map kept.
                calls.insert(binding.provenance_id.as_str(), binding);
                associations.insert(binding.provenance_id.as_str());
            }
        }
        for relationship in &facts.type_relationships {
            sets.grow(entry)?;
            associations.insert(relationship.provenance_id.as_str());
        }
        let unchanged = self.unchanged(document)?;
        let mut destination: Option<(Reservation, StagedSide<'_>)> = None;
        for claim in local.claims() {
            let claim = claim?;
            anyhow::ensure!(
                claim.language == document.language
                    && claim.envelope.relative_path == document.path,
                "captured claim outside its document"
            );
            flags.requested = true;
            local
                .bytes_of(document)?
                .context("missing captured claim source")?;
            if !unchanged {
                flags.failed = true;
                continue;
            }
            if claim.envelope.record_kind != "occurrence" {
                flags.eligible = true;
                continue;
            }
            let range = local.occurrence_range(&claim, enc)?;
            if range.start == range.end {
                flags.eligible = true;
                continue;
            }
            let roles = claim.envelope.raw["symbolRoles"]
                .as_u64()
                .context("invalid raw roles")?;
            let proof = claim.captured_proof_id.as_str();
            let captured_declaration = declarations.contains(proof);
            let captured_reference = facts.reference_claims.contains_key(proof);
            let required = if captured_declaration || (!captured_reference && roles & 1 != 0) {
                semantic::JoinKind::DeclarationName
            } else {
                semantic::JoinKind::Reference
            };
            if destination.is_none() {
                let keys = self.view_keys(document, 1)?;
                destination = Some((
                    keys,
                    streaming::native_document_side(&self.destination, document.clone())?,
                ));
            }
            let destination = &destination.as_ref().expect("destination native view").1;
            let mut captured_operation = local.operation()?;
            let mut destination_operation = destination.operation()?;
            let first =
                local.join_reserved(document, range.clone(), required, &mut captured_operation)?;
            let second =
                destination.join_reserved(document, range, required, &mut destination_operation)?;
            if roles & 1 == 0
                && let Some(associated) = super::join::producer_source_rejoins(
                    facts.producer_uses.get(proof),
                    associations.contains(proof),
                    destination,
                    &second,
                )?
            {
                flags.eligible |= associated;
                flags.failed |= !associated;
                continue;
            }
            let authored = associations.contains(proof);
            if !authored
                && first.status == semantic::JoinStatus::Unsupported
                && second.status == semantic::JoinStatus::Unsupported
            {
                flags.unsupported = true;
                flags.unsupported_claims += 1;
                flags.gaps[semantic::CoverageReasons::gap_kind(first.diagnostic.as_deref())] += 1;
                flags.eligible = true;
                continue;
            }
            if !authored
                && first.status == semantic::JoinStatus::Unmatched
                && second.status == semantic::JoinStatus::Unmatched
            {
                flags.eligible = true;
                continue;
            }
            let mut exact = first.status == semantic::JoinStatus::Exact
                && second.status == semantic::JoinStatus::Exact;
            if captured_reference && required != semantic::JoinKind::Reference {
                let first_reference = local.join_reserved(
                    document,
                    first.anchor.range.clone(),
                    semantic::JoinKind::Reference,
                    &mut captured_operation,
                )?;
                let second_reference = destination.join_reserved(
                    document,
                    first.anchor.range.clone(),
                    semantic::JoinKind::Reference,
                    &mut destination_operation,
                )?;
                exact &= first_reference.status == semantic::JoinStatus::Exact
                    && second_reference.status == semantic::JoinStatus::Exact;
            }
            if let Some(binding) = calls.get(proof) {
                let call = destination.join_reserved(
                    document,
                    binding.join.anchor.range.clone(),
                    binding.join.anchor.kind,
                    &mut destination_operation,
                )?;
                let first_call = local.join_reserved(
                    document,
                    binding.join.anchor.range.clone(),
                    binding.join.anchor.kind,
                    &mut captured_operation,
                )?;
                exact &= call.status == semantic::JoinStatus::Exact
                    && first_call.status == semantic::JoinStatus::Exact
                    && first_call.candidate_ids == binding.join.candidate_ids;
                let mut same_call = false;
                if let Some(id) = second.candidate_ids.first() {
                    let calls = match call.candidate_ids.first() {
                        Some(call_id) => destination.calls_with_id(
                            document,
                            call_id,
                            &mut destination_operation,
                        )?,
                        None => vec![],
                    };
                    same_call = destination
                        .references_with_id(document, id, &mut destination_operation)?
                        .iter()
                        .any(|reference| {
                            &reference.id == id
                                && calls.iter().any(|candidate| {
                                    call.candidate_ids == vec![candidate.id.clone()]
                                        && candidate.owner_syntax_id == reference.owner_syntax_id
                                        && candidate.range.start <= reference.range.start
                                        && reference.range.end <= candidate.range.end
                                        && candidate
                                            .callee_range
                                            .as_ref()
                                            .is_none_or(|callee| callee == &reference.range)
                                })
                        });
                }
                exact &= same_call;
            }
            if exact {
                flags.eligible = true;
            } else {
                flags.failed = true;
            }
        }
        Ok(())
    }

    /// The eligibility decision and producer exclusion recorded for one source document.
    fn document_flags(&self, document: &native::DocumentKey) -> Result<(DocFlags, Option<String>)> {
        type Row = (
            Option<bool>,
            Option<bool>,
            Option<bool>,
            Option<bool>,
            Option<i64>,
            Option<i64>,
            Option<String>,
            Option<i64>,
            [Option<i64>; 4],
        );
        let row: Option<Row> = self
            .conn()
            .prepare_cached(DOCUMENT_FLAGS_SQL)?
            .query_row(params![document.language, document.path], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    [row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?],
                ))
            })
            .optional()?;
        let Some((
            requested,
            failed,
            eligible,
            unsupported,
            unsupported_claims,
            claims,
            excluded,
            capped,
            stored_gaps,
        )) = row
        else {
            return Ok((DocFlags::default(), None));
        };
        let mut gaps = [0u64; 4];
        for (gap, stored) in gaps.iter_mut().zip(stored_gaps) {
            *gap = u64::try_from(stored.unwrap_or_default())?;
        }
        Ok((
            DocFlags {
                requested: requested.unwrap_or_default(),
                failed: failed.unwrap_or_default(),
                eligible: eligible.unwrap_or_default(),
                unsupported: unsupported.unwrap_or_default(),
                unsupported_claims: u64::try_from(unsupported_claims.unwrap_or_default())?,
                claims: u64::try_from(claims.unwrap_or_default())?,
                capped: capped.and_then(crate::scip_raw::DocumentCap::from_code),
                gaps,
            },
            excluded,
        ))
    }

    /// Pass 4: in destination document order, settles each eligible document's final rows and
    /// emits every document's coverage. Nothing of a document outlives its iteration except
    /// its emitted `out_*` rows and the bounded per-language tally.
    fn settle(
        &self,
        captured: &streaming::CompletedGlobal<'_>,
        destination: &streaming::CompletedGlobal<'_>,
    ) -> Result<BTreeMap<semantic::Language, LanguageTally>> {
        let unchanged = self.producer_documents_unchanged()?;
        let mut tallies = BTreeMap::new();
        for document in self.destination.documents() {
            let document = document?;
            self.ctx.check_cancel()?;
            let (flags, excluded) = self.document_flags(&document)?;
            let outcome = if flags.eligible && !flags.failed {
                self.settle_document(&document, captured, destination, unchanged, None)?
            } else {
                settle::DocumentOutcome::default()
            };
            self.document_coverage(
                &document,
                flags,
                excluded.as_deref(),
                &outcome,
                &mut tallies,
            )?;
        }
        Ok(tallies)
    }

    /// Emits a document's coverage row when the producer covers its language.
    fn document_coverage(
        &self,
        document: &native::DocumentKey,
        flags: DocFlags,
        excluded: Option<&str>,
        outcome: &settle::DocumentOutcome,
        tallies: &mut BTreeMap<semantic::Language, LanguageTally>,
    ) -> Result<()> {
        let language = language_of(&document.language)?;
        if self.producer.languages.contains(&language) {
            self.coverage(document, language, flags, excluded, outcome, tallies)?;
        }
        Ok(())
    }

    /// Whether the producer's languages have the same documents at the captured and the
    /// destination revision, which freshness rule 2 compares in place of the revision identity
    /// and the source-set-wide manifest (owner ruling 2026-11-25, #1327). A shared pin is one
    /// inventory.
    fn producer_documents_unchanged(&self) -> Result<bool> {
        if self.captured.rev == self.destination.rev {
            return Ok(true);
        }
        Ok(self.producer_manifest(&self.captured)? == self.producer_manifest(&self.destination)?)
    }

    /// The producer manifest of one side's streamed inventory.
    fn producer_manifest(&self, side: &StagedSide<'_>) -> Result<String> {
        let mut hasher =
            ProducerManifestHasher::new(side.source_set_id(), &self.producer.languages);
        let mut statement = self.conn().prepare_cached(
            "SELECT language, path, content_hash FROM nat_docs WHERE rev=?1 ORDER BY ord",
        )?;
        let mut rows = statement.query([side.rev])?;
        while let Some(row) = rows.next()? {
            hasher.push(
                &row.get::<_, String>(0)?,
                &row.get::<_, String>(1)?,
                &row.get::<_, String>(2)?,
            );
        }
        Ok(hasher.finish())
    }

    fn coverage(
        &self,
        doc: &native::DocumentKey,
        language: semantic::Language,
        flags: DocFlags,
        excluded: Option<&str>,
        outcome: &settle::DocumentOutcome,
        tallies: &mut BTreeMap<semantic::Language, LanguageTally>,
    ) -> Result<()> {
        let DocFlags {
            requested,
            failed,
            unsupported,
            ..
        } = flags;
        let mut gaps = flags.gaps;
        for (gap, recovered) in gaps.iter_mut().zip(outcome.opaque_gaps) {
            *gap += recovered;
        }
        let unsupported = unsupported || outcome.opaque_gaps.iter().any(|count| *count > 0);
        let reasons = semantic::CoverageReasons::new(
            gaps,
            flags.capped.is_some(),
            outcome.omitted,
            outcome.diagnostics,
        );
        anyhow::ensure!(
            unsupported == (reasons.native_gaps() > 0),
            "unsupported document without a native gap count"
        );
        let partial = excluded == Some("unsupported") || !reasons.is_empty();
        let state = if !requested {
            semantic::CoverageState::NotRequested
        } else if failed {
            semantic::CoverageState::Failed
        } else if excluded == Some("unsupported") {
            semantic::CoverageState::Omitted
        } else if partial {
            semantic::CoverageState::Partial
        } else {
            semantic::CoverageState::Complete
        };
        let row = semantic::Coverage {
            producer_id: self.producer.id.clone(),
            language,
            source_set_id: doc.source_set_id.clone(),
            document_path: doc.path.clone(),
            revision_id: self.destination_id().to_owned(),
            requested,
            selected: requested && state != semantic::CoverageState::Omitted,
            state,
            supported_roles: [
                semantic::Role::Definition,
                semantic::Role::Read,
                semantic::Role::Write,
                semantic::Role::Call,
                semantic::Role::Type,
                semantic::Role::Import,
                semantic::Role::Alias,
            ]
            .into_iter()
            .filter(|r| language != semantic::Language::Java || *r != semantic::Role::Alias)
            .collect(),
            observed_roles: outcome.observed.iter().copied().collect(),
            diagnostic: if failed {
                Some(
                    if excluded == Some("failed") {
                        "excluded_failed_by_producer"
                    } else {
                        "unmeasurable_source_anchor"
                    }
                    .into(),
                )
            } else if excluded == Some("unsupported") {
                Some("excluded_by_producer".into())
            } else if unsupported {
                Some("unsupported_native_gap".into())
            } else if let Some(cap) = flags.capped {
                Some(cap.diagnostic().into())
            } else if partial {
                Some("unmeasurable_internal_target".into())
            } else {
                None
            },
            reasons: (state == semantic::CoverageState::Partial).then_some(reasons),
        };
        let conn = self.conn();
        self.validator.coverage(&row, &|language, path| {
            exists(
                conn,
                "SELECT 1 FROM nat_docs WHERE rev=?1 AND language=?2 AND path=?3",
                &[&self.destination.rev, &language, &path],
            )
            .unwrap_or(false)
        })?;
        let body = to_json(&row)?;
        let ord = self.next_ord(COVERAGE);
        // An ineligible document bypasses settlement, but its selected gap payload still
        // carries a coverage decision and tally. Probe the destination inventory without
        // loading the document's measurements.
        let reference_relevant = outcome.reference_relevant
            || exists(
                conn,
                "SELECT 1 FROM out_reference_authority WHERE doc=?1",
                &[&ord],
            )?
            || (row.selected
                && (!flags.eligible || failed)
                && self.destination.reader.has_reference_gap(doc)?);
        self.emit(
            "out_coverage",
            "INSERT INTO out_coverage VALUES(?1,?2,?3,?4,?5,?6)",
            &[
                &ord,
                &doc.language,
                &doc.path,
                &body,
                &outcome.provenance,
                &reference_relevant,
            ],
        )?;
        // [requested, matched, skipped, ambiguous, unsupported]; every claim without a settled
        // outcome is skipped, and a failed document skips all of its claims.
        let mut counts = [flags.claims, 0, 0, 0, 0];
        if state == semantic::CoverageState::Failed {
            counts[2] = flags.claims;
        } else {
            counts[1] = outcome.matched;
            counts[3] = outcome.ambiguous;
            counts[4] = flags.unsupported_claims + outcome.opaque_gaps.iter().sum::<u64>();
            counts[2] = counts[1]
                .checked_add(counts[3])
                .and_then(|settled| settled.checked_add(counts[4]))
                .and_then(|settled| flags.claims.checked_sub(settled))
                .context("incomplete semantic import claim tally")?;
        }
        // The settlement record a delta reads back when it copies this document's payload
        // instead of settling it again (#1656).
        let record = SettlementRecord {
            w: [
                u64::from(flags.requested),
                u64::from(flags.failed),
                u64::from(flags.eligible),
                u64::from(flags.unsupported),
                counts[4],
                flags.claims,
                gaps[0],
                gaps[1],
                gaps[2],
                gaps[3],
            ],
            counts,
            unsupported,
            uncertain_uses: outcome.uncertain_uses,
            state: row.state,
            diagnostic: row.diagnostic.clone(),
            reasons: row.reasons.clone(),
        };
        let tally = to_json(&record)?;
        self.emit(
            "out_settlements",
            "INSERT INTO out_settlements VALUES(?1,?2,?3,?4)",
            &[&ord, &doc.language, &doc.path, &tally],
        )?;
        if reference_relevant {
            self.emit(
                "out_reference_settlement",
                "INSERT INTO out_reference_settlement VALUES(?1,?2,?3,?4,?5)",
                &[
                    &self.next_ord(REFERENCE_SETTLEMENT),
                    &ord,
                    &body,
                    &outcome.provenance,
                    &tally,
                ],
            )?;
        }
        add_tally(tallies, language, &doc.path, &record);
        Ok(())
    }

    fn emit(&self, table: &'static str, sql: &str, values: &[&dyn rusqlite::ToSql]) -> Result<()> {
        self.ctx.row(table)?;
        self.conn().prepare_cached(sql)?.execute(values)?;
        Ok(())
    }

    fn run(&self) -> Result<serde_json::Value> {
        let encoding = self.admitted_encoding;
        self.ctx.pass("native");
        let shared = self.destination.rev == self.captured.rev;
        #[cfg(feature = "test-support")]
        let fuse = shared && !crate::semantic_batch::testing::settlement_separated();
        #[cfg(not(feature = "test-support"))]
        let fuse = shared;
        // A delta copies only through the fused walk, whose settlement is the one it skips.
        let delta = exists(self.conn(), "SELECT 1 FROM delta_base", &[])?;
        let copying = delta && fuse && self.prepare_copies()?;
        if !copying {
            self.conn().execute("DELETE FROM delta_copies", [])?;
        }
        if delta && !copying {
            self.all_inherited_affected()?;
        }
        let captured = in_transaction(self.conn(), || {
            streaming::discover_side(
                &self.captured,
                encoding,
                if shared {
                    streaming::TargetStatus::Own
                } else {
                    streaming::TargetStatus::None
                },
            )
        })?;
        self.ctx.pass("captured discovery");
        let mut split = split::SplitNames::default();
        in_transaction(self.conn(), || {
            while !split.advance(self.ctx)? {}
            Ok(())
        })?;
        self.ctx.pass("split names");
        if copying {
            in_transaction(self.conn(), || self.finish_copies())?;
        }
        if fuse {
            let fused = in_transaction(self.conn(), || self.eligibility_and_settlement(&captured))?;
            self.ctx.pass("eligibility and settlement");
            if let Some(tallies) = fused {
                #[cfg(feature = "test-support")]
                crate::semantic_batch::testing::run_before_closure_hook(self.conn());
                self.closure()?;
                return self.report(tallies);
            }
        } else {
            in_transaction(self.conn(), || self.eligibility(&captured))?;
            self.ctx.pass("eligibility");
        }
        // With a shared pin both sides read the same native revision without destination
        // edits, and every global row stems from one claim's own document. Discovery over the
        // eligible claims would therefore write exactly the captured rows of eligible owner
        // documents: the eligible view of side 0 is that context, and no side-1 rows exist.
        // No known producer input leaves a document with claims ineligible on a shared pin
        // (that needs duplicate native anchors), so the filtering view is a fallback that only
        // a unit test exercises; the common case reuses the captured join.
        let destination = if shared {
            self.identical_joins
                .set(!exists(self.conn(), INELIGIBLE_CLAIM_DOCUMENT_SQL, &[])?);
            captured.eligible_view()?
        } else {
            in_transaction(self.conn(), || {
                let destination = streaming::discover_side(
                    &self.filtered,
                    encoding,
                    streaming::TargetStatus::OwnAndCaptured,
                )?;
                streaming::remaining_target_status(&self.captured, &self.destination)?;
                Ok(destination)
            })?
        };
        self.ctx.pass("destination discovery");
        let tallies = in_transaction(self.conn(), || self.settle(&captured, &destination))?;
        self.ctx.pass("settlement");
        #[cfg(feature = "test-support")]
        crate::semantic_batch::testing::run_before_closure_hook(self.conn());
        self.closure()?;
        self.ctx.timer.borrow_mut().mark("closure");
        let report = self.report(tallies);
        self.ctx.timer.borrow_mut().mark("report");
        report
    }
}

/// What a settled document adds to its eligibility row and the report (#1656): its `w_docs`
/// values, its claim counts `[requested, matched, skipped, ambiguous, unsupported]`, whether it
/// is an unsupported document, and its coverage row's state, diagnostic and reasons. Stored
/// with a new payload, so a delta that copies the payload reproduces the document's
/// eligibility and report contribution. It names no revision, source set or path.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SettlementRecord {
    w: [u64; 10],
    counts: [u64; 5],
    unsupported: bool,
    /// [`settle::DocumentOutcome::uncertain_uses`].
    uncertain_uses: u64,
    state: semantic::CoverageState,
    diagnostic: Option<String>,
    reasons: Option<semantic::CoverageReasons>,
}

impl SettlementRecord {
    /// Whether the document settled: requested or not, eligible and not failed.
    fn settled(&self) -> bool {
        self.w[2] == 1 && self.w[1] == 0
    }
}

/// Adds one document's settlement to its language's report tally.
fn add_tally(
    tallies: &mut BTreeMap<semantic::Language, LanguageTally>,
    language: semantic::Language,
    path: &str,
    record: &SettlementRecord,
) {
    let tally = tallies.entry(language).or_default();
    tally.documents += 1;
    for (total, count) in tally.counts.iter_mut().zip(record.counts) {
        *total += count;
    }
    match record.state {
        semantic::CoverageState::Complete => tally.complete += 1,
        semantic::CoverageState::Partial => tally.partial += 1,
        semantic::CoverageState::Failed => tally.failed += 1,
        semantic::CoverageState::Omitted => tally.omitted += 1,
        _ => {}
    }
    tally.unsupported_documents += u64::from(record.unsupported);
    tally.uncertain_uses += record.uncertain_uses;
    tally
        .reasons
        .add_document(path, record.diagnostic.as_deref(), record.reasons.as_ref());
}

/// The claim counts and document states of one language, for the bounded report.
#[derive(Default)]
struct LanguageTally {
    documents: u64,
    counts: [u64; 5],
    complete: u64,
    partial: u64,
    failed: u64,
    omitted: u64,
    unsupported_documents: u64,
    uncertain_uses: u64,
    reasons: super::LanguageReasons,
}

impl StagedJoin<'_> {
    fn closure(&self) -> Result<()> {
        self.ctx.check_output()?;
        let conn = self.conn();
        let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |row| row.get(0))?) };
        for table in [
            "out_symbols",
            "out_declaration_bindings",
            "out_references",
            "out_call_bindings",
            "out_type_relationships",
            "out_producer_references",
        ] {
            if count(&format!(
                "SELECT COUNT(*) FROM {table} o WHERE NOT EXISTS \
                 (SELECT 1 FROM out_provenance p WHERE p.id=o.provenance_id AND p.doc=o.doc)"
            ))? != 0
            {
                return Err(closure_failure("semantic row without provenance", None));
            }
        }
        self.reference_closure(None)?;
        // A provenance row derives from a staged claim of its own coverage document.
        if count(
            "SELECT COUNT(*) FROM out_provenance o LEFT JOIN claims c ON c.claim_id=o.claim_id \
             LEFT JOIN sources s ON s.ord=c.source_ord LEFT JOIN out_coverage v ON v.ord=o.doc \
             WHERE s.ord IS NULL OR v.ord IS NULL OR s.language<>v.language OR s.path<>v.path \
             OR o.kind NOT IN (0,1,2,3)",
        )? != 0
        {
            return Err(closure_failure(
                "derived provenance without staged claim",
                None,
            ));
        }
        // One fact per claim and identity: the first duplicate names its document and fact.
        for (table, identity, message) in [
            (
                "out_declaration_bindings",
                "json_extract(o.body,'$.join.anchor')",
                "duplicate declaration binding fact",
            ),
            (
                "out_call_bindings",
                "json_extract(o.body,'$.join.anchor')",
                "duplicate call binding fact",
            ),
            (
                "out_type_relationships",
                "json_extract(o.body,'$.kind'), json_extract(o.body,'$.source'), \
                 json_extract(o.body,'$.target')",
                "duplicate relationship fact",
            ),
        ] {
            let duplicate = conn
                .query_row(
                    &format!(
                        "SELECT c.language, c.path, MIN(o.body) FROM {table} o \
                         LEFT JOIN out_coverage c ON c.ord=o.doc \
                         GROUP BY o.provenance_id, {identity} HAVING COUNT(*)>1 LIMIT 1"
                    ),
                    [],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((language, path, fact)) = duplicate {
                let at = format!(
                    "{} document {}: {}",
                    language.as_deref().unwrap_or("unknown"),
                    path.as_deref().unwrap_or("unknown"),
                    closure_fact(&fact)
                );
                return Err(closure_failure(message, Some(at)));
            }
        }
        for (sql, message) in [
            (
                "SELECT COUNT(*) FROM (SELECT 1 FROM out_symbols s JOIN out_provenance p \
                 ON p.id=s.provenance_id JOIN claims c ON c.claim_id=p.claim_id \
                 GROUP BY c.artifact, json_extract(s.body,'$.key') HAVING COUNT(*)>1)",
                DUPLICATE_SYMBOL_KEY,
            ),
            // Keys are unique per Cargo target (#394), but a global key still conflicts with
            // the same key in any target.
            (
                "SELECT COUNT(*) FROM (SELECT 1 FROM out_symbols s JOIN out_provenance p \
                 ON p.id=s.provenance_id JOIN claims c ON c.claim_id=p.claim_id \
                 WHERE json_extract(s.body,'$.key.scope') IN ('global','target') \
                 GROUP BY c.artifact, json_extract(s.body,'$.key.symbol') \
                 HAVING SUM(json_extract(s.body,'$.key.scope')='global')>0 AND COUNT(*)>1)",
                DUPLICATE_SYMBOL_KEY,
            ),
            (
                "SELECT COUNT(*) FROM out_provenance p WHERE NOT EXISTS (SELECT 1 FROM out_coverage c \
                 WHERE c.ord=p.doc AND c.provenance IS NOT NULL \
                 AND json_extract(c.body,'$.state') IN ('complete','partial'))",
                "proof on non-fact-bearing coverage",
            ),
            (
                "SELECT COUNT(*) FROM out_coverage c WHERE c.provenance IS NOT NULL AND NOT EXISTS \
                 (SELECT 1 FROM nat_docs d WHERE d.rev=0 AND d.language=c.language AND d.path=c.path \
                 AND json_extract(c.provenance,'$.document.language')=c.language \
                 AND json_extract(c.provenance,'$.document.path')=c.path \
                 AND d.content_hash=json_extract(c.provenance,'$.contentHash'))",
                "captured proof document hash mismatch",
            ),
        ] {
            if count(sql)? != 0 {
                // The join leaves out every key a producer shares (#1602), so this guards
                // that invariant; it stays a typed artifact failure, never a partial result.
                if message == DUPLICATE_SYMBOL_KEY {
                    return Err(ScipCaptureError::InvalidArtifact(message.into()).into());
                }
                return Err(closure_failure(message, None));
            }
        }
        let languages = self
            .producer
            .languages
            .iter()
            .map(|language| {
                Ok(serde_json::to_value(language)?
                    .as_str()
                    .unwrap_or_default()
                    .to_owned())
            })
            .collect::<Result<Vec<String>>>()?;
        let requested: i64 = {
            let mut total = 0;
            for language in &languages {
                total += conn
                    .prepare_cached("SELECT COUNT(*) FROM nat_docs WHERE rev=?1 AND language=?2")?
                    .query_row(params![self.destination.rev, language], |row| {
                        row.get::<_, i64>(0)
                    })?;
            }
            total
        };
        // A delta's copied document has no coverage row here: its head tuple is its row
        // (#1656), and no document is both copied and emitted.
        if count(
            "SELECT COUNT(*) FROM delta_copies d JOIN sources s ON s.ord=d.source_ord \
             JOIN out_coverage c ON c.language=s.language AND c.path=s.path",
        )? != 0
        {
            return Err(closure_failure("copied document also emitted", None));
        }
        if count(
            "SELECT (SELECT COUNT(*) FROM out_coverage)+(SELECT COUNT(*) FROM delta_copies WHERE freshness IS NOT NULL)",
        )? != requested
        {
            return Err(closure_failure(
                "coverage count differs from the requested-language source count",
                None,
            ));
        }
        if count(
            "SELECT COUNT(*) FROM (SELECT 1 FROM out_coverage GROUP BY language, path HAVING COUNT(*)>1)",
        )? != 0
        {
            return Err(closure_failure("duplicate coverage row", None));
        }
        Ok(())
    }

    fn report(
        &self,
        tallies: BTreeMap<semantic::Language, LanguageTally>,
    ) -> Result<serde_json::Value> {
        let conn = self.conn();
        let artifacts = {
            let mut statement = conn.prepare(
                "SELECT ordinal, languages, sha256, documents, claims FROM artifacts ORDER BY ordinal",
            )?;
            statement
                .query_map([], |row| {
                    let languages: Vec<String> = serde_json::from_str(&row.get::<_, String>(1)?)
                        .map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                1,
                                rusqlite::types::Type::Text,
                                Box::new(error),
                            )
                        })?;
                    Ok(serde_json::json!({
                        "ordinal": row.get::<_, i64>(0)?, "languages": languages,
                        "artifactHash": row.get::<_, String>(2)?, "documents": row.get::<_, i64>(3)?,
                        "claims": row.get::<_, i64>(4)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let languages: Vec<_> = tallies
            .into_iter()
            .map(|(language, tally)| {
                serde_json::json!({
                    "language": language, "documents": tally.documents, "requested": tally.counts[0],
                    "matched": tally.counts[1], "skipped": tally.counts[2],
                    "ambiguous": tally.counts[3], "unsupported": tally.counts[4],
                    "complete": tally.complete, "partial": tally.partial, "failed": tally.failed,
                    "omitted": tally.omitted, "unsupportedDocuments": tally.unsupported_documents,
                    "uncertainUses": tally.uncertain_uses,
                    "partialReasons": tally.reasons.json(),
                })
            })
            .collect();
        #[allow(unused_mut)]
        let mut report = serde_json::json!({
            "producerId": self.producer.id,
            "identityKind": self.identity_kind,
            "sourceSetId": self.destination_header.revision.source_set_id,
            "capturedRevision": self.captured_id(),
            "destinationRevision": self.destination_id(),
            "descriptorSha256": self.descriptor_sha256,
            "artifacts": artifacts,
            "languages": languages,
        });
        #[cfg(feature = "test-support")]
        if let Ok(bytes) = std::env::var("TRELLIS_TEST_SEMANTIC_REPORT_PADDING")
            && let Ok(bytes) = bytes.parse::<usize>()
            && bytes <= 1024 * 1024
        {
            report["padding"] = serde_json::Value::String("x".repeat(bytes));
        }
        anyhow::ensure!(
            serde_json::to_vec(&report)?.len() <= 1024 * 1024,
            "semantic import report exceeds response bound"
        );
        Ok(report)
    }
}

/// The seed owner: native rows an earlier attempt left in the stage.
const RETAINED_SEED: &str = "seed:retained-native";

/// Opt-in (`TRELLIS_INDEX_DIAGNOSTICS=1`) table-by-table ledger of one successful join
/// attempt: charged row attempts by owner and the physical stage bytes of each table with its
/// indexes. Best effort; carries no IDs, paths or pins, and never stops the join.
fn emit_ledger_diagnostic(ctx: &JoinCtx<'_>, lookup_steps: u64) {
    if std::env::var("TRELLIS_INDEX_DIAGNOSTICS").as_deref() != Ok("1") {
        return;
    }
    let physical = (|| -> Result<BTreeMap<String, i64>> {
        let mut statement = ctx.conn.prepare(
            "SELECT COALESCE(s.tbl_name, d.name), SUM(d.pgsize) FROM dbstat d \
             LEFT JOIN sqlite_schema s ON s.name=d.name GROUP BY 1",
        )?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    })();
    let pages = (|| -> Result<(u64, i64)> {
        let freelist: i64 = ctx
            .conn
            .prepare_cached("PRAGMA freelist_count")?
            .query_row([], |row| row.get(0))?;
        Ok((stage_bytes(ctx.conn)?, freelist))
    })();
    let line = serde_json::json!({
        "rowAttempts": *ctx.ledger.borrow(),
        "rowAttemptTotal": ctx.rows.get(),
        "passes": ctx.passes.borrow().iter().map(|(pass, lookup, rows)| {
            serde_json::json!({"pass": pass, "lookupSteps": lookup, "rowAttempts": rows})
        }).collect::<Vec<_>>(),
        "lookupSteps": lookup_steps,
        "liveHighWaterBytes": ctx.live.high_water(),
        "stageBaseBytes": ctx.stage_base,
        "stageBytes": pages.as_ref().ok().map(|(bytes, _)| *bytes),
        "freelistPages": pages.as_ref().ok().map(|(_, pages)| *pages),
        "physicalBytes": physical.as_ref().ok(),
        "physicalBytesError": physical.as_ref().err().map(|error| format!("{error:#}")),
    });
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr().lock(), "semantic-join-ledger {line}");
}

/// Joins an admitted batch against the captured revision and `destination`, writing only
/// validated rows to the stage's `out_*` tables. The lookup budget and the counters outlive the
/// call, so a retry after a destination change keeps charging the same budget. Destination
/// edits apply only when the two revisions differ.
#[allow(clippy::too_many_arguments)]
pub fn join_staged(
    admitted: &mut AdmittedBatch,
    store: &Store,
    destination: IndexPin,
    limits: &BatchLimits,
    budget: &mut LookupBudget,
    counters: &mut BatchCounters,
    mutations: DestinationMutations,
    cancel: &CancelFlag,
) -> Result<JoinedBatch> {
    let captured_pin = admitted.captured_pin();
    stage_copy_candidates(admitted, store, destination, cancel)?;
    join_staged_using(
        admitted,
        destination,
        limits,
        budget,
        counters,
        mutations,
        cancel,
        |body| {
            if captured_pin == destination {
                store.with_native_reader(captured_pin, |reader| body(reader, reader))
            } else {
                store.with_native_reader(captured_pin, |captured| {
                    store.with_native_reader(destination, |reader| body(captured, reader))
                })
            }
        },
    )
}

/// Stages the head tuples a delta may copy instead of settling (#1656): for a delta joined at
/// its own capture, each inherited document's head tuple that names a keyed base payload
/// written at the document's version, whose rows name only inherited documents. A base copy
/// the delta replaces that was capped, read as no claims, makes every copy unknown.
fn stage_copy_candidates(
    admitted: &mut AdmittedBatch,
    store: &Store,
    destination: IndexPin,
    cancel: &CancelFlag,
) -> Result<()> {
    let captured_pin = admitted.captured_pin();
    let parts = admitted.join_parts()?;
    let conn = parts.conn;
    conn.execute_batch("DELETE FROM delta_copies; DELETE FROM scratch.delta_copy_candidates;")?;
    let Some(base) = parts.delta.as_ref() else {
        return Ok(());
    };
    if captured_pin != destination || parts.reimport_destination.is_some() {
        // No scan bounds this join's changes: every inherited document is affected.
        crate::store::staging::give_up_scan(conn)?;
        return Ok(());
    }
    let mut inherited = |language: &str, path: &str| -> Result<bool> {
        Ok(conn
            .prepare_cached(
                "SELECT c.inherited FROM coverage c JOIN sources s ON s.ord=c.source_ord WHERE s.language=?1 AND s.path=?2",
            )?
            .query_row(params![language, path], |row| row.get::<_, bool>(0))
            .optional()?
            .unwrap_or(false))
    };
    if store.delta_base_unread(base.batch_id, &mut inherited)? {
        crate::store::staging::give_up_scan(conn)?;
        return Ok(());
    }
    // Whether a package's crate root is declared decides whether its undefined names are
    // external (#1817). The manifest can stay the same while a root file is added or removed,
    // and any inherited document may name the package, so a root that appears or disappears
    // copies nothing. Only a definition declares it, as in `may_be_declared`. The scratch still
    // holds only the base copies' symbols here.
    if exists(
        conn,
        "SELECT 1 FROM scratch.delta_prior_symbols p \
         WHERE p.symbol GLOB 'rust-analyzer cargo * crate/' AND p.defined \
         AND NOT EXISTS(SELECT 1 FROM claims c WHERE c.symbol=p.symbol AND c.presence=1) \
         UNION ALL \
         SELECT 1 FROM claims c JOIN coverage v ON v.source_ord=c.source_ord \
         WHERE v.inherited=0 AND c.symbol GLOB 'rust-analyzer cargo * crate/' AND c.presence=1 \
         AND NOT EXISTS(SELECT 1 FROM scratch.delta_prior_symbols p \
                        WHERE p.symbol=c.symbol AND p.defined) \
         AND NOT EXISTS(SELECT 1 FROM claims i JOIN coverage w ON w.source_ord=i.source_ord \
                        WHERE i.symbol=c.symbol AND i.presence=1 AND w.inherited=1) \
         LIMIT 1",
        &[],
    )? {
        crate::store::staging::give_up_scan(conn)?;
        return Ok(());
    }
    // The delta copies' presence symbols join the base copies' in the in-memory scratch,
    // under its cap.
    if !crate::store::staging::scratch_write(conn, || {
        conn.execute(
            "INSERT OR IGNORE INTO scratch.delta_prior_symbols SELECT DISTINCT c.symbol,0 FROM claims c \
             JOIN coverage v ON v.source_ord=c.source_ord \
             WHERE v.inherited=0 AND c.symbol IS NOT NULL AND substr(c.symbol,1,6)<>'local '",
            [],
        )?;
        Ok(())
    })? {
        return Ok(());
    }
    // One inherited document at a time, by source ordinal.
    let mut after = -1i64;
    let mut next = || -> Result<Option<(String, String)>> {
        let row: Option<(i64, String, String)> = conn
            .prepare_cached(
                "SELECT s.ord,s.language,s.path FROM coverage c JOIN sources s ON s.ord=c.source_ord \
                 WHERE c.inherited=1 AND s.ord>?1 ORDER BY s.ord LIMIT 1",
            )?
            .query_row([after], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        Ok(row.map(|(ord, language, path)| {
            after = ord;
            (language, path)
        }))
    };
    // Each candidate goes to the in-memory scratch under its cap; past it the analysis gives
    // up and the stream stops.
    let mut staged = 0usize;
    let mut emit = |candidate: crate::store::delta_batch::CopyCandidate| -> Result<bool> {
        let bases = to_json(&candidate.bases)?;
        let written = crate::store::staging::scratch_write(conn, || {
            conn.prepare_cached(
                "INSERT INTO scratch.delta_copy_candidates(source_ord,tuple_id,payload_id,record,bases) SELECT ord,?3,?4,?5,?6 FROM sources WHERE language=?1 AND path=?2",
            )?
            .execute(params![
                candidate.language,
                candidate.path,
                candidate.tuple_id,
                candidate.payload_id,
                candidate.record,
                bases
            ])?;
            Ok(())
        })?;
        if written {
            staged += 1;
            return Ok(true);
        }
        #[cfg(feature = "test-support")]
        crate::semantic_batch::testing::note_scan_give_up(staged);
        Ok(false)
    };
    store.delta_copy_candidates(
        destination,
        &parts.producer.name,
        base.batch_id,
        &mut next,
        &mut inherited,
        &mut emit,
        cancel,
    )
}

/// The two retained revisions a join reads, each with its header.
struct JoinReaders<'a> {
    captured: &'a NativeReader<'a>,
    captured_header: &'a NativeHeader,
    destination: &'a NativeReader<'a>,
    destination_header: &'a NativeHeader,
}

/// What a join starts from: nothing for a one-shot join, the cursor's values for one unit of
/// a continuation.
struct JoinResume {
    emitted: [i64; OUTPUT_TABLES.len()],
    identical_joins: bool,
    witnessed: bool,
}

/// Assembles the join over an open context and the two revisions. It reads nothing and
/// charges nothing.
fn build_join<'a>(
    ctx: &'a JoinCtx<'a>,
    producer: &'a semantic::Producer,
    parts: &'a JoinParts<'a>,
    readers: JoinReaders<'a>,
    shared: bool,
    resume: JoinResume,
) -> StagedJoin<'a> {
    let descriptor = parts.descriptor;
    let destination_rev = if shared { 0 } else { 1 };
    let side = |reader, header, rev, side, filtered| StagedSide {
        ctx,
        reader,
        header,
        rev,
        side,
        filtered,
        document: None,
        local_claims: None,
        local_group: None,
    };
    StagedJoin {
        ctx,
        producer,
        descriptor,
        admitted_encoding: descriptor.producer.position_encoding,
        captured: side(readers.captured, readers.captured_header, 0, 0, false),
        destination: side(
            readers.destination,
            readers.destination_header,
            destination_rev,
            1,
            false,
        ),
        filtered: side(
            readers.destination,
            readers.destination_header,
            destination_rev,
            1,
            true,
        ),
        destination_header: readers.destination_header,
        reimport_context_matches: parts.reimport_destination
            == Some(readers.destination_header.revision.id.as_str()),
        validator: EmissionValidator::new(EmissionHeader {
            producer,
            captured_revision: readers.captured_header.revision.clone(),
            destination_revision: readers.destination_header.revision.clone(),
            source_set_languages: readers.destination_header.source_set.languages.clone(),
            artifact_hashes: descriptor
                .artifacts
                .iter()
                .map(|artifact| artifact.sha256.clone())
                .collect(),
            source_manifest_hash: descriptor.source_manifest_hash.clone(),
        }),
        base_validator: parts.delta.as_ref().map(|base| {
            EmissionValidator::new(EmissionHeader {
                producer,
                captured_revision: native::Revision {
                    id: base.descriptor.source_revision.clone(),
                    ..readers.captured_header.revision.clone()
                },
                destination_revision: readers.destination_header.revision.clone(),
                source_set_languages: readers.destination_header.source_set.languages.clone(),
                artifact_hashes: base
                    .descriptor
                    .artifacts
                    .iter()
                    .map(|artifact| artifact.sha256.clone())
                    .collect(),
                source_manifest_hash: base.descriptor.source_manifest_hash.clone(),
            })
        }),
        basis: StagedBasis {
            conn: ctx.conn,
            descriptor,
            producer,
            captured: &readers.captured_header.revision,
            base: parts.delta.as_ref(),
        },
        emitted: Cell::new(resume.emitted),
        identical_joins: Cell::new(resume.identical_joins),
        identity_kind: descriptor.producer.identity_kind.as_str(),
        descriptor_sha256: parts.descriptor_sha256,
        witnessed: resume.witnessed,
    }
}

#[allow(clippy::too_many_arguments)]
fn join_staged_using(
    admitted: &mut AdmittedBatch,
    destination: IndexPin,
    limits: &BatchLimits,
    budget: &mut LookupBudget,
    counters: &mut BatchCounters,
    mutations: DestinationMutations,
    cancel: &CancelFlag,
    with_readers: impl FnOnce(
        &dyn Fn(&NativeReader<'_>, &NativeReader<'_>) -> Result<JoinedBatch>,
    ) -> Result<JoinedBatch>,
) -> Result<JoinedBatch> {
    let captured_pin = admitted.captured_pin();
    let shared = captured_pin == destination;
    let parts = admitted.join_parts()?;
    let ctx = JoinCtx::new(
        parts.conn,
        limits,
        budget,
        stage_bytes(parts.conn)?,
        shared,
        mutations,
        cancel,
    );
    let producer = parts.producer.producer();
    let body =
        |attempt: i64, captured: &NativeReader<'_>, destination_reader: &NativeReader<'_>| {
            let captured_header = captured.header()?;
            let destination_header = destination_reader.header()?;
            native_pass(&ctx, captured, 0)?;
            if !shared {
                native_pass(&ctx, destination_reader, 1)?;
            }
            let join = build_join(
                &ctx,
                &producer,
                &parts,
                JoinReaders {
                    captured,
                    captured_header: &captured_header,
                    destination: destination_reader,
                    destination_header: &destination_header,
                },
                shared,
                JoinResume {
                    emitted: [0; OUTPUT_TABLES.len()],
                    identical_joins: false,
                    witnessed: false,
                },
            );
            let report = join.run()?;
            emit_ledger_diagnostic(&ctx, ctx.budget.borrow().used());
            Ok(JoinedBatch::seal(
                captured_pin,
                destination,
                destination_header.revision.id.clone(),
                parts.descriptor_sha256.to_owned(),
                attempt,
                report,
            ))
        };
    let result = reset_for_destination(ctx.conn, destination).and_then(|attempt| {
        ctx.reserve_rows(RETAINED_SEED, retained_rows(ctx.conn)?)?;
        ctx.check_output()?;
        with_readers(&|captured, destination_reader| body(attempt, captured, destination_reader))
    });
    *budget = ctx.budget.into_inner();
    {
        let mut join_counters = ctx.counters.borrow_mut();
        join_counters.join_reservation_high_water_bytes = ctx.live.high_water();
        join_counters.staged_row_attempts = ctx
            .ledger
            .borrow()
            .iter()
            .map(|(owner, rows)| ((*owner).to_owned(), *rows))
            .collect();
    }
    counters.absorb_join(&ctx.counters.borrow());
    result
}
