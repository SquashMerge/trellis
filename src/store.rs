//! SQLite index snapshots and request queues. Connections are never shared between threads.
pub mod admitted_capture;
pub mod anchors;
pub(crate) mod batch_input;
pub(crate) mod captured_witness;
pub(crate) mod delta_batch;
#[cfg(feature = "test-support")]
pub use delta_batch::SelectedBatchForTests;
pub(crate) mod id_codec;
pub(crate) mod mcp_read;
mod native_join_budget;
pub(crate) mod producer_retention;
pub(crate) mod producer_state;
mod published_admission;
#[cfg(feature = "test-support")]
pub(crate) mod read_counters;
pub mod requests;
mod search;
mod search_startup;
pub(crate) mod semantic_display;
pub(crate) mod semantic_payload;
mod semantic_retention;
pub(crate) mod spool_reader;
pub mod staging;
#[cfg(feature = "test-support")]
pub use crate::architecture_identity::SemanticReadCounts;
pub use crate::architecture_inputs::{
    ArchitectureFingerprints, DocumentFingerprint, NativeFingerprint, SemanticFreshnessState,
    SemanticInputState, SemanticTupleState,
};
pub(crate) use crate::architecture_inputs::{KeptNative, NativeIdentity, NativeRead, NativeTable};

/// One Read A: the snapshot, each document's control regions, the Architecture fingerprints
/// and each document's native table, in snapshot order.
pub(crate) type ReadA = (
    crate::architecture_inputs::Snapshot,
    Vec<Vec<crate::native_records::ControlRegion>>,
    ArchitectureFingerprints,
    Vec<NativeTable>,
);
pub(crate) use search::SEARCH_CARD_BATCH_SIZE;
pub use search::{
    HeadSearchCard, HeadSearchCards, McpSearchCandidates, SearchDeltaColdRebuild,
    SearchHeadChanged, SearchHeadDelta,
};
pub use search_startup::RecentSearchCheckout;
pub(crate) use semantic_display::RERUN_SCHEDULED;
#[cfg(feature = "test-support")]
pub use semantic_display::set_architecture_semantic_rows_for_tests;
#[cfg(feature = "test-support")]
pub(crate) use semantic_display::status_semantic_projections_on_thread_for_tests;
pub use semantic_display::{
    ArchitectureSemanticCounts, AutoRunLabels, BindingMatch, CallSemantic, CoverageDocument,
    LanguagePending, LanguageTier, McpSemantic, ProducerNotPublished, ProducerSelection,
    relabel_status,
};
#[cfg(feature = "test-support")]
pub use semantic_display::{
    set_architecture_semantic_lookups_for_tests, set_architecture_semantic_metadata_for_tests,
};
pub use semantic_retention::{AutoRunHead, DeltaReconcile, RECONCILE_BASE_AGE, RECONCILE_DELTAS};
pub(crate) mod symbol_trigrams;
pub mod topology;
pub(crate) mod unmeasured;
use crate::model::*;
use admitted_capture::AdmittedCapture;
use anyhow::{Context, Result, ensure};
pub use requests::{MaintenanceQueueProbe, MaintenanceQueueState, QueueProbeAdmission};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use spool_reader::{RawSpoolDocument, SpoolDecoder, SpoolReader};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::{Deref, DerefMut},
    path::Path,
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
type TestMetricsDocumentHook = Arc<dyn Fn(&str, MetricsDocumentStage) + Send + Sync>;
#[cfg(test)]
type TestStreamPreflightHook = Box<dyn FnOnce(&dyn SpoolReader) + Send>;
/// When a metrics document's test hook runs.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MetricsDocumentStage {
    /// Its metrics work is starting.
    Start,
    /// That work has returned, with success or failure.
    Done,
}
#[derive(Default)]
pub(crate) struct TestOneShotHook(Mutex<Option<Box<dyn FnOnce() + Send>>>);
impl std::fmt::Debug for TestOneShotHook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TestOneShotHook")
    }
}
impl TestOneShotHook {
    pub(crate) fn set(&self, hook: impl FnOnce() + Send + 'static) {
        *self.0.lock().unwrap() = Some(Box::new(hook));
    }
    pub(crate) fn run(&self) {
        let hook = self.0.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[derive(Debug)]
struct RetentionClock {
    origin_wall: i64,
    origin_mono: u64,
    started: Instant,
    injected: Option<(i64, u64)>,
}
impl RetentionClock {
    fn sample(&self) -> Result<(i64, u64)> {
        match self.injected {
            Some(pair) => Ok(pair),
            None => Ok((
                publication_second()?,
                self.origin_mono
                    .saturating_add(self.started.elapsed().as_secs()),
            )),
        }
    }
}

// A single process/root gate serializes maintenance with the entire publication
// lifetime, including terminal ACK. Independent Store instances share the gate,
// and through it the queue's in-process signals (Decision 0009 §8).
#[derive(Default)]
struct PublicationGate {
    state: Mutex<GateState>,
    changed: Condvar,
    /// Checkout workers to wake after any Store instance commits an enqueue.
    queue_wakers: Mutex<Vec<std::sync::Weak<dyn Fn() + Send + Sync>>>,
    /// Enqueues between their start and their wake, plus `CLOSING` while a
    /// runtime for this queue is closing (Decision 0009 §5). Retirement sets
    /// `CLOSING` only if no enqueue is in flight, in one compare-and-swap:
    /// every enqueue either counts before that instant (and the retirement
    /// cancels) or starts after it (and waits for the next activation).
    enqueue_word: std::sync::atomic::AtomicUsize,
    #[cfg(feature = "test-support")]
    test_after_enqueue_commit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// `state.waiting`, published for lock-free maintenance checks (#138
    /// item 12): a briefly held state lock never reads as a waiting publisher.
    waiting_published: std::sync::atomic::AtomicUsize,
    /// Wake generation after a confirmed terminal request COMMIT or loss of
    /// the queue's index directory, by any Store instance (Decision 0009 §8).
    /// A waiter re-reads its row after a wake; requests.db alone records outcomes.
    terminal_commits: Mutex<u64>,
    #[cfg(feature = "test-support")]
    test_before_terminal_wait: TestOneShotHook,
    terminal_changed: Condvar,
    /// Set while a live publication's transaction has spilled pages to
    /// `index.db`. In rollback-journal mode that spill takes EXCLUSIVE until
    /// COMMIT, so every reader of the prior head is locked out (#210).
    readers_blocked: Mutex<Option<SpilledPublication>>,
    /// Signalled when `readers_blocked` clears: the publication's transaction
    /// has committed or rolled back, so readers waiting on it can retry (#674).
    readers_unblocked: Condvar,
    /// Live publications that have raised their write intent and not yet ended their
    /// transaction (#1245). In rollback-journal mode a COMMIT waits out every reader's
    /// SHARED lock, so the Architecture owner's whole-checkout read gives way to these.
    writing: Mutex<usize>,
    /// Signalled when `writing` returns to zero: the owner may read again.
    writing_ended: Condvar,
    #[cfg(test)]
    test_after_readers_unblocked: TestOneShotHook,
    /// Runs when a reader starts waiting on a spilled publication.
    #[cfg(any(test, feature = "test-support"))]
    test_before_spill_wait: TestOneShotHook,
    /// Replaces `SPILLED_PUBLICATION_READ_WAIT` for this gate's readers.
    #[cfg(test)]
    test_spill_read_wait: Mutex<Option<Duration>>,
    #[cfg(feature = "test-support")]
    test_ambiguous_settlement_once: AtomicBool,
    #[cfg(feature = "test-support")]
    test_before_settlement_confirmation: TestOneShotHook,
}
#[derive(Debug, Default)]
struct GateState {
    active: bool,
    maintenance: bool,
    waiting: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationWaitReason {
    None,
    Maintenance,
    Publisher,
}
impl std::fmt::Debug for PublicationGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicationGate").finish_non_exhaustive()
    }
}
/// A live publication whose transaction has spilled to `index.db`.
#[derive(Clone, Debug)]
struct SpilledPublication {
    rebuild: RebuildInProgress,
    /// The publishing thread: its own reads cannot wait for its own COMMIT.
    publisher: std::thread::ThreadId,
}

/// How long an in-process read that finds a spilled publication holding the
/// index waits for it to commit before failing `rebuild_in_progress` (#674).
/// A normal S commit holds the lock for well under this; a full rebuild may
/// hold it longer, and its readers still fail typed and retry.
pub const SPILLED_PUBLICATION_READ_WAIT: Duration = Duration::from_secs(10);

thread_local! {
    /// The end of the current lock attempt's wait on a spilled publication.
    static SPILL_WAIT_UNTIL: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// When this thread's caller must have its answer (#905): a wait on a spilled
    /// publication ends by then, so the read fails typed `rebuild_in_progress` before its
    /// caller's own deadline instead of past it.
    static SPILL_ANSWER_BY: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Run `read` with every wait on a spilled publication ending by `answer_by` (#905). An MCP
/// call answers within its deadline (W1); the ordinary spill wait is longer than that.
/// Nested scopes keep the earlier instant.
pub fn with_spill_answer_by<T>(answer_by: Instant, read: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SPILL_ANSWER_BY.with(|cell| cell.set(self.0));
        }
    }
    let previous = SPILL_ANSWER_BY.with(std::cell::Cell::get);
    let _restore = Restore(previous);
    let effective = previous.map_or(answer_by, |earlier| earlier.min(answer_by));
    SPILL_ANSWER_BY.with(|cell| cell.set(Some(effective)));
    read()
}

impl Store {
    /// Whether a publication's transaction currently holds this checkout's readers out
    /// (#905). An advisory sample of the gate's own mark; it never waits.
    pub(crate) fn publication_holds_readers(&self) -> bool {
        self.publication_gate
            .readers_blocked
            .lock()
            .unwrap()
            .is_some()
    }

    /// Raise a live publication's write intent until the guard drops (#1245). Declare it
    /// before the write transaction, so it drops after that transaction on every exit.
    fn write_intent(&self) -> WriteIntent<'_> {
        *self.publication_gate.writing.lock().unwrap() += 1;
        WriteIntent(&self.publication_gate)
    }

    /// Whether a live publication has raised its write intent and not yet ended its
    /// transaction (#1245). The Architecture owner samples this at each of its read's checks
    /// and gives its snapshot up; the publication never waits for the owner.
    pub(crate) fn publication_writing(&self) -> bool {
        *self.publication_gate.writing.lock().unwrap() > 0
    }

    /// Wait on the gate's signal until no live publication is writing, at most `max`
    /// (#1245). `false` means the bound ran out first: a liveness backstop, not a proof that
    /// the publication ended. The caller holds no lock and no SQLite snapshot while it waits.
    pub(crate) fn await_publications_written(&self, max: Duration) -> bool {
        let gate = &self.publication_gate;
        let deadline = Instant::now() + max;
        let mut writing = gate.writing.lock().unwrap();
        while *writing > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            writing = gate
                .writing_ended
                .wait_timeout(writing, remaining)
                .unwrap()
                .0;
        }
        true
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publication_writing_for_tests(&self) -> bool {
        self.publication_writing()
    }
}

/// One live publication's write intent (#1245), from before its write connection until its
/// transaction has committed or rolled back. Dropping it on every exit, including errors and
/// unwinds, signals the Architecture owner once no publication is writing.
struct WriteIntent<'a>(&'a PublicationGate);
impl Drop for WriteIntent<'_> {
    fn drop(&mut self) {
        let mut writing = self.0.writing.lock().unwrap_or_else(|e| e.into_inner());
        *writing -= 1;
        if *writing == 0 {
            self.0.writing_ended.notify_all();
        }
    }
}

/// What a busy read found on its gate.
enum SpillWait {
    /// No spilled publication holds the index: ordinary contention.
    NotBlocked,
    /// The spilled publication ended; the read retries its lock.
    Cleared,
    /// The budget ran out (or the reader is the publisher): `rebuild_in_progress`.
    Expired,
}

impl PublicationGate {
    fn spill_read_wait(&self) -> Duration {
        #[cfg(test)]
        if let Some(wait) = *self.test_spill_read_wait.lock().unwrap() {
            return wait;
        }
        SPILLED_PUBLICATION_READ_WAIT
    }

    /// Wait on the gate's own signal for a spilled publication to end, up to
    /// the read budget of this lock attempt (`attempt` is SQLite's busy count;
    /// its first call starts the budget).
    fn wait_for_spilled_publication(&self, attempt: i32) -> SpillWait {
        if attempt == 0 {
            SPILL_WAIT_UNTIL.with(|until| until.set(None));
        }
        let publisher = match self.readers_blocked.lock().unwrap().as_ref() {
            None => return SpillWait::NotBlocked,
            Some(spill) => spill.publisher,
        };
        if publisher == std::thread::current().id() {
            return SpillWait::Expired;
        }
        let until = SPILL_WAIT_UNTIL.with(|until| {
            let end = until.get().unwrap_or_else(|| {
                let wait = Instant::now() + self.spill_read_wait();
                SPILL_ANSWER_BY
                    .with(std::cell::Cell::get)
                    .map_or(wait, |answer_by| answer_by.min(wait))
            });
            until.set(Some(end));
            end
        });
        #[cfg(any(test, feature = "test-support"))]
        self.test_before_spill_wait.run();
        let mut blocked = self.readers_blocked.lock().unwrap();
        loop {
            if blocked.is_none() {
                return SpillWait::Cleared;
            }
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return SpillWait::Expired;
            }
            blocked = self
                .readers_unblocked
                .wait_timeout(blocked, remaining)
                .unwrap()
                .0;
        }
    }

    fn publish_waiting(&self, state: &GateState) {
        self.waiting_published
            .store(state.waiting, std::sync::atomic::Ordering::Release);
    }

    fn notify_terminal(&self) {
        *self.terminal_commits.lock().unwrap() += 1;
        self.terminal_changed.notify_all();
    }

    fn wake_queue(&self) {
        let wakers: Vec<_> = {
            let mut wakers = self.queue_wakers.lock().unwrap();
            wakers.retain(|waker| waker.strong_count() > 0);
            wakers.iter().filter_map(std::sync::Weak::upgrade).collect()
        };
        for wake in wakers {
            wake();
        }
    }
}
/// The closing bit of a queue's enqueue word; the rest counts enqueues.
const CLOSING: usize = 1 << (usize::BITS - 1);

/// A read found the index locked by a publication that has spilled to the
/// file, which holds readers out until it commits (#210). An in-process read
/// waits up to `SPILLED_PUBLICATION_READ_WAIT` for that commit (#674), then
/// fails with this instead of waiting out its ordinary busy budget.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebuildInProgress {
    pub since: SystemTime,
    pub documents: usize,
}
impl std::fmt::Display for RebuildInProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let held = SystemTime::now()
            .duration_since(self.since)
            .unwrap_or_default()
            .as_secs();
        write!(
            f,
            "rebuild_in_progress: a publication of {} documents has locked the index for {held} s; retry after it commits",
            self.documents
        )
    }
}
impl std::error::Error for RebuildInProgress {}

thread_local! {
    /// The publication gate of the index this thread last opened for reading.
    /// SQLite's busy handler is a plain function, so it finds the gate here.
    static READ_GATE: std::cell::RefCell<Weak<PublicationGate>> = const { std::cell::RefCell::new(Weak::new()) };
}

/// The publication gate of the index this thread reads, if it is live.
fn read_gate() -> Option<Arc<PublicationGate>> {
    READ_GATE.with(|gate| gate.borrow().upgrade())
}

/// Whether the index this thread reads is locked by a spilled publication.
fn read_gate_blocked() -> Option<RebuildInProgress> {
    read_gate().and_then(|gate| {
        gate.readers_blocked
            .lock()
            .unwrap()
            .as_ref()
            .map(|spill| spill.rebuild.clone())
    })
}

/// Marks a live publication's transaction as blocking readers once SQLite
/// has spilled its dirty pages to the file, and clears the mark when the
/// transaction ends by commit, rollback, error or unwind.
struct ReadersBlockedWatch<'a> {
    gate: &'a PublicationGate,
    documents: usize,
    marked: bool,
}
impl<'a> ReadersBlockedWatch<'a> {
    fn new(gate: &'a PublicationGate, documents: usize) -> Self {
        Self {
            gate,
            documents,
            marked: false,
        }
    }
    fn check(&mut self, db: &Connection) {
        if self.marked {
            return;
        }
        let (mut current, mut highwater) = (0, 0);
        // SAFETY: the handle belongs to a live connection used on this thread,
        // and the out-pointers are valid locals.
        let status = unsafe {
            rusqlite::ffi::sqlite3_db_status(
                db.handle(),
                rusqlite::ffi::SQLITE_DBSTATUS_CACHE_SPILL,
                &mut current,
                &mut highwater,
                0,
            )
        };
        if status == rusqlite::ffi::SQLITE_OK && current > 0 {
            self.mark();
        }
    }
    /// Mark the transaction as holding readers out now, without waiting to observe a spill.
    /// The mark is read only by a reader SQLite has already found locked, and this daemon is
    /// the index's sole writer, so while the transaction is open any such lock is its own.
    fn mark(&mut self) {
        if self.marked {
            return;
        }
        *self.gate.readers_blocked.lock().unwrap() = Some(SpilledPublication {
            rebuild: RebuildInProgress {
                since: SystemTime::now(),
                documents: self.documents,
            },
            publisher: std::thread::current().id(),
        });
        self.marked = true;
    }
}
impl Drop for ReadersBlockedWatch<'_> {
    fn drop(&mut self) {
        if self.marked {
            *self.gate.readers_blocked.lock().unwrap() = None;
            self.gate.readers_unblocked.notify_all();
            #[cfg(test)]
            self.gate.test_after_readers_unblocked.run();
        }
    }
}

/// An enqueue counted as in flight on its queue's gate.
pub(crate) struct EnqueueInFlight(Arc<PublicationGate>);
impl Drop for EnqueueInFlight {
    fn drop(&mut self) {
        self.0
            .enqueue_word
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
#[must_use]
#[derive(Debug)]
pub struct PublishPermit {
    gate: Arc<PublicationGate>,
    waited_for: Duration,
    wait_reason: PublicationWaitReason,
}
impl PublishPermit {
    pub fn waited_for(&self) -> Duration {
        self.waited_for
    }
    pub fn wait_reason(&self) -> PublicationWaitReason {
        self.wait_reason
    }
}
#[must_use]
#[derive(Debug)]
pub struct MaintenancePermit {
    gate: Arc<PublicationGate>,
}
impl Drop for PublishPermit {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        state.active = false;
        state.maintenance = false;
        self.gate.changed.notify_all();
    }
}
impl Drop for MaintenancePermit {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        state.active = false;
        state.maintenance = false;
        self.gate.changed.notify_all();
    }
}
fn publication_gate(key: String) -> Arc<PublicationGate> {
    static GATES: OnceLock<Mutex<HashMap<String, Weak<PublicationGate>>>> = OnceLock::new();
    let mut gates = GATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    if let Some(gate) = gates.get(&key).and_then(Weak::upgrade) {
        return gate;
    }
    gates.retain(|_, weak| weak.strong_count() > 0);
    let gate = Arc::new(PublicationGate::default());
    gates.insert(key, Arc::downgrade(&gate));
    gate
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceOutcome {
    Idle,
    Deferred,
    Progress,
}

#[cfg(any(test, feature = "test-support"))]
struct TestTerminalNotify {
    id: String,
    notify: Arc<tokio::sync::Notify>,
}

#[cfg(feature = "test-support")]
pub type RetentionStateForTests = ((String, i64, i64), (i64, i64));

#[cfg(feature = "test-support")]
#[derive(Debug)]
#[doc(hidden)]
pub struct PrivateStageObservation {
    pub pin: IndexPin,
    pub semantic: crate::semantic_records::SemanticSnapshot,
    pub native_revision: crate::native_records::Revision,
    pub declarations: Vec<crate::native_records::Declaration>,
    pub calls: Vec<crate::native_records::Call>,
}

/// A retained tuple is presented at its own native revision. Freshness is a
/// separate comparison with the requested pin; captured provenance is unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticHistory {
    pub coverage: crate::semantic_records::Coverage,
    pub provenance: Vec<crate::semantic_records::Provenance>,
    pub presentation_freshness: crate::semantic_records::Freshness,
}

/// Test-support switches for one store's semantic publication (#893): the file S writes its
/// work counts to, the in-S FULL oracle, forced FULL re-join, and lowered batch and witnessed
/// settlement limits (each a `BatchLimits` JSON object; an unparsable one fails the operation
/// that applies it). A store opens with them from the `TRELLIS_TEST_*` environment, which
/// subprocess fixtures set. An in-process test sets them on its own store instead
/// ([`Store::update_semantic_test_hooks_for_tests`]), so tests sharing one test binary never
/// see each other's.
#[cfg(feature = "test-support")]
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct SemanticTestHooks {
    /// `TRELLIS_TEST_LOCAL_WORK_COUNTS_FILE`.
    pub work_counts_file: Option<std::path::PathBuf>,
    /// `TRELLIS_TEST_LOCAL_FULL_ORACLE`.
    pub full_oracle: bool,
    /// `TRELLIS_TEST_FORCE_FULL_REJOIN`: S takes the bounded FULL path without a witness.
    pub force_full_rejoin: bool,
    /// `TRELLIS_TEST_SEMANTIC_LIMITS`.
    pub semantic_limits: Option<String>,
    /// `TRELLIS_TEST_WITNESS_JOIN_LIMITS`: the witnessed settlement's limits alone.
    pub witness_join_limits: Option<String>,
}

#[cfg(feature = "test-support")]
impl SemanticTestHooks {
    fn from_env() -> Self {
        Self {
            work_counts_file: std::env::var_os("TRELLIS_TEST_LOCAL_WORK_COUNTS_FILE")
                .map(std::path::PathBuf::from),
            full_oracle: std::env::var_os("TRELLIS_TEST_LOCAL_FULL_ORACLE").is_some(),
            force_full_rejoin: std::env::var_os("TRELLIS_TEST_FORCE_FULL_REJOIN").is_some(),
            semantic_limits: std::env::var("TRELLIS_TEST_SEMANTIC_LIMITS").ok(),
            witness_join_limits: std::env::var("TRELLIS_TEST_WITNESS_JOIN_LIMITS").ok(),
        }
    }
}

#[derive(Clone)]
pub struct Store {
    roots: topology::TopologyRoots,
    identity: Arc<topology::WorkspaceIdentity>,
    publication_gate: Arc<PublicationGate>,
    maintenance_busy_attempts: Arc<AtomicU64>,
    #[cfg(feature = "test-support")]
    mcp_read_busy_attempts: Arc<std::sync::atomic::AtomicUsize>,
    workspace_root: String,
    recovery_required: Arc<AtomicBool>,
    recovery_disposition: Arc<AtomicU8>,
    obsolete_format_marker: Arc<Mutex<Option<ObsoleteIndexFormat>>>,
    pending_request_completion: Arc<Mutex<Option<requests::PendingCompletion>>>,
    request_file_witness: Arc<Mutex<Option<(u64, u64)>>>,
    aborted_staged_index: Arc<Mutex<Option<StagedIndex>>>,
    writer_counters: Arc<Mutex<Option<WriterCounters>>>,
    // This Store's leader may claim FIFO only after its own post-acquisition
    // selected reconciliation was observed committed under the synced EX.
    reconciled_writer: Arc<Mutex<Option<uuid::Uuid>>>,
    retention_clock: Arc<Mutex<RetentionClock>>,
    pub(crate) metrics_memo: Arc<Mutex<crate::metrics_records::MetricsMemo>>,
    /// Set only on an `EvidenceResponse`'s own Store, which is used only with
    /// that response's read snapshot: the pin it admitted and that revision's
    /// header values. A later read of the same pin in the response shares
    /// them after repeating its own status and pin checks.
    admitted: Option<(IndexPin, Arc<SelectedHeaders>)>,
    published_admission: Arc<published_admission::PublishedAdmission>,
    #[cfg(feature = "test-support")]
    test_after_claim_hook: Arc<TestOneShotHook>,
    #[cfg(test)]
    test_before_request_terminal_commit_hook: Arc<TestOneShotHook>,
    /// Runs before an evidence read opens its SQLite snapshot (#731).
    #[cfg(test)]
    test_before_evidence_snapshot_hook: Arc<TestOneShotHook>,
    maintenance_before_writer_hook: Arc<TestOneShotHook>,
    maintenance_after_first_delete_hook: Arc<TestOneShotHook>,
    /// `MAINTENANCE_UNIT_BUDGET` in microseconds; tests may shorten or lengthen it.
    maintenance_unit_budget_us: Arc<AtomicU64>,
    publication_before_commit_hook: Arc<TestOneShotHook>,
    #[cfg(feature = "test-support")]
    #[cfg(feature = "test-support")]
    semantic_publication_observer: Arc<Mutex<Option<SemanticPublicationObserver>>>,
    /// Test seam: runs between a batch publication's pre-write transactions (#995).
    #[cfg(feature = "test-support")]
    batch_prewrite_hook: Arc<Mutex<Option<BatchPrewriteHook>>>,
    /// Test seam: rows per pre-write transaction; zero keeps `PREWRITE_CHUNK_ROWS`.
    #[cfg(feature = "test-support")]
    prewrite_chunk_rows: Arc<AtomicU64>,
    /// Test seam: whether writers may key payloads for reuse. Per store, so one process can
    /// hold a reusing store and a non-reusing reference.
    #[cfg(feature = "test-support")]
    payload_reuse_disabled: Arc<std::sync::atomic::AtomicBool>,
    /// Test seam: the join-inputs digest payload keys carry instead of the build's.
    #[cfg(feature = "test-support")]
    payload_join_inputs: Arc<Mutex<Option<String>>>,
    /// Test seam: this store's semantic publication switches (#893).
    #[cfg(feature = "test-support")]
    semantic_test_hooks: Arc<Mutex<SemanticTestHooks>>,
    #[cfg(test)]
    test_stream_before_preflight_hook: Arc<Mutex<Option<TestStreamPreflightHook>>>,
    /// The publication page cache in KiB; only tests lower it.
    publication_cache_kib: Arc<std::sync::atomic::AtomicI64>,
    /// The read connections S continuations keep across yields (#671), so exclusive use
    /// transitions and retirement can close them first. Each continuation owns its own.
    semantic_reads: Arc<Mutex<Vec<std::sync::Weak<native_first::HeldIndexRead>>>>,
    writer_before_metadata_hook: Arc<TestOneShotHook>,
    #[cfg(test)]
    test_queue_before_shared_hook: Arc<TestOneShotHook>,
    /// Called with each metrics document's path as its metrics work starts.
    #[cfg(test)]
    test_metrics_document_hook: Arc<Mutex<Option<TestMetricsDocumentHook>>>,
    #[cfg(feature = "test-support")]
    test_queue_after_root_verify_hook: Arc<TestOneShotHook>,
    #[cfg(test)]
    test_queue_select_hook: Arc<TestOneShotHook>,
    #[cfg(test)]
    test_native_spool_hook: Arc<TestOneShotHook>,
    #[cfg(any(test, feature = "test-support"))]
    test_queue_terminal_notify: Arc<Mutex<Option<TestTerminalNotify>>>,
    #[cfg(feature = "test-support")]
    test_ambiguous_completion_once: Arc<AtomicBool>,
    #[cfg(test)]
    test_exclusive_recovery_hook: Arc<TestOneShotHook>,
    #[cfg(test)]
    test_queue_finish_failures: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    test_queue_post_commit_failures: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    test_publish_commit_busy_once: Arc<AtomicBool>,
    // Distinct direct typed SQLite BUSY fixture for mandatory startup reconciliation retries.
    // The older plain-string hook remains unchanged for classifier tests.
    #[cfg(test)]
    test_publish_commit_typed_busy_once: Arc<AtomicBool>,
    #[cfg(test)]
    test_publish_post_commit_busy_once: Arc<AtomicBool>,
}
impl std::fmt::Debug for Store {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Store")
            .field("workspace_root", &self.workspace_root)
            .finish_non_exhaustive()
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryDisposition {
    Ready = 0,
    UpgradePending = 1,
    Rebuild = 2,
    RecreatePending = 3,
    RootReplaced = 4,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MetadataColumn {
    SchemaVersion,
    ExtractorVersion,
    IndexGeneration,
    IndexRevision,
}
impl MetadataColumn {
    fn sql(self) -> (&'static str, &'static str, &'static str, &'static [u8]) {
        match self {
            Self::SchemaVersion => (
                "SELECT typeof(schema_version) FROM index_metadata WHERE singleton=1",
                "SELECT schema_version FROM index_metadata WHERE singleton=1",
                "schema_version",
                b"schema_version",
            ),
            Self::ExtractorVersion => (
                "SELECT typeof(extractor_version) FROM index_metadata WHERE singleton=1",
                "SELECT extractor_version FROM index_metadata WHERE singleton=1",
                "extractor_version",
                b"extractor_version",
            ),
            Self::IndexGeneration => (
                "SELECT typeof(index_generation) FROM index_metadata WHERE singleton=1",
                "SELECT index_generation FROM index_metadata WHERE singleton=1",
                "index_generation",
                b"index_generation",
            ),
            Self::IndexRevision => (
                "SELECT typeof(index_revision) FROM index_metadata WHERE singleton=1",
                "SELECT index_revision FROM index_metadata WHERE singleton=1",
                "index_revision",
                b"index_revision",
            ),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
enum MetadataAtom {
    Null,
    Integer(i64),
    Real(u64),
    Streamed {
        column: MetadataColumn,
        text: bool,
        byte_length: usize,
        sha256: [u8; 32],
    },
}
#[derive(Clone, Debug, Eq, PartialEq)]
struct RecoveryWitness {
    pragma_schema: u32,
    schema_version: MetadataAtom,
    extractor_version: MetadataAtom,
    index_generation: MetadataAtom,
    index_revision: MetadataAtom,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RecoveryBaseline {
    witness: RecoveryWitness,
    pin: Option<IndexPin>,
    compatible: bool,
}
impl RecoveryBaseline {
    pub(crate) fn pin(&self) -> Option<IndexPin> {
        self.pin
    }
}
#[derive(Clone, Debug)]
enum ExpectedPublication {
    Pin(IndexPin),
    Recovery(Box<RecoveryBaseline>),
}
impl ExpectedPublication {
    fn pin(&self) -> Option<IndexPin> {
        match self {
            Self::Pin(pin) => Some(*pin),
            Self::Recovery(baseline) => baseline.pin(),
        }
    }
}
#[derive(Clone, Copy)]
enum PublicationTarget<'a> {
    Live,
    Stage(&'a StagedIndex),
}
struct PublicationPlan<'a> {
    expected: ExpectedPublication,
    target: PublicationTarget<'a>,
}
#[derive(Debug)]
struct ForeignStagedIndex;
impl std::fmt::Display for ForeignStagedIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "unsafe_index: failed stage pathname occupied by a foreign inode; witness retained",
        )
    }
}
impl std::error::Error for ForeignStagedIndex {}
#[derive(Debug)]
struct ExceptionalIndexFormat;
impl std::fmt::Display for ExceptionalIndexFormat {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("exceptional index format recovery deferred")
    }
}
impl std::error::Error for ExceptionalIndexFormat {}
#[derive(Clone, Debug, Eq, PartialEq)]
struct IndexFormatMarker {
    schema_version: i64,
    extractor_version: String,
}
impl IndexFormatMarker {
    fn is_obsolete(&self) -> bool {
        self.schema_version != i64::from(DATABASE_SCHEMA_VERSION)
            || self.extractor_version != EXTRACTOR_VERSION
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
enum ObsoleteIndexFormat {
    EarlierSchema(u32),
    Metadata(IndexFormatMarker),
}
impl std::fmt::Display for ObsoleteIndexFormat {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("recovery_required: obsolete index format")
    }
}
impl std::error::Error for ObsoleteIndexFormat {}
/// The `index_not_ready` reason while an index of an earlier format is recreated (#1324).
/// The recreate of disposable derived state after an upgrade is ordinary, not a recovery.
pub const RECREATING_AFTER_UPGRADE: &str = "recreating index after upgrade";
#[derive(Debug)]
pub struct PinExpired;
impl std::fmt::Display for PinExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pin_expired: released native revision")
    }
}
impl std::error::Error for PinExpired {}
#[derive(Debug)]
pub(crate) struct SelectedIntegrity(pub(crate) String);
impl std::fmt::Display for SelectedIntegrity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl std::error::Error for SelectedIntegrity {}
#[derive(Debug)]
struct NativeProducerIncompatible;
impl std::fmt::Display for NativeProducerIncompatible {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("index_not_ready: native producer upgrade requires reconciliation")
    }
}
impl std::error::Error for NativeProducerIncompatible {}

#[derive(Debug)]
struct ControlIntegrity(String);
impl std::fmt::Display for ControlIntegrity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl std::error::Error for ControlIntegrity {}
macro_rules! selected_ensure {
    ($condition:expr, $($message:tt)+) => {
        if !$condition {
            return Err(SelectedIntegrity(format!($($message)+)).into());
        }
    };
}
pub(crate) use selected_ensure;
pub(crate) mod native_first;
macro_rules! control_ensure {
    ($condition:expr, $message:expr $(,)?) => {
        if !$condition {
            return Err(ControlIntegrity($message.into()).into());
        }
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PublishStage {
    #[cfg(test)]
    BeforeReuseAuthentication,
    BeforeTransaction,
    AfterFile,
    BeforeCommit,
}
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticPublicationStage {
    BeforeSemantic,
    AfterDocument,
}
#[cfg(feature = "test-support")]
type SemanticPublicationObserver = Box<dyn FnMut(SemanticPublicationStage, &Connection) + Send>;

#[derive(Clone, Copy, Eq, PartialEq)]
enum ActivationStage {
    BeforeRename,
    AfterJournalBackupBeforeDirFsync,
    AfterRenameBeforeDirFsync,
}
/// The full capture and document spool that exceptional recreation publishes, measured by
/// the indexing caller (`index_coordinator::recreate_capture`). Recreation calls it once, at
/// its own point under the recovery lock: for an in-place rebuild after the use lock is
/// downgraded to shared and the publication baseline is read, and for a replacement after the
/// private stage exists while use is still exclusive.
pub(crate) type RecreateCapture<'a, C, S> = dyn FnMut() -> Result<(C, S)> + 'a;
// Serde's compact JSON serializer writes exactly the bytes persisted by `json()`.
// Count and abort while streaming; never build an over-limit encoded source.
struct EncodedSourceBudget {
    bytes: usize,
    max_bytes: usize,
}
impl std::io::Write for EncodedSourceBudget {
    fn write(&mut self, chunk: &[u8]) -> std::io::Result<usize> {
        let next = self
            .bytes
            .checked_add(chunk.len())
            .filter(|size| *size <= self.max_bytes)
            .ok_or_else(|| std::io::Error::other("selected source JSON budget exceeded"))?;
        self.bytes = next;
        Ok(chunk.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// Architecture Read A's byte limits ([rules](../docs/rules.md#work-bounds-and-located-failures)).
/// Each refusal is `bounded_work` and names its limit and the observed value (#1321).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ArchitectureByteLimits {
    /// One document's captured source: a document over it is read as its file module only.
    pub(crate) document: u64,
    /// All stored bytes the read charges: each document's source and the native rows the read
    /// decodes, plus the retained dependency and config inputs (owner ruling 2026-11-26,
    /// #1321). Rows the read never decodes (references, class rows, capability, macro and
    /// coverage rows, the class extraction) are not charged.
    pub(crate) stored: u64,
}

#[cfg(test)]
thread_local! {
    static TEST_ARCHITECTURE_BYTE_LIMITS: std::cell::Cell<Option<ArchitectureByteLimits>> =
        const { std::cell::Cell::new(None) };
}

impl ArchitectureByteLimits {
    pub(crate) const READ_A: Self = Self {
        document: 2 * 1024 * 1024,
        stored: 2 * 1024 * 1024 * 1024,
    };

    /// The limits a read on this thread applies: [`Self::READ_A`], or a test's own.
    fn current() -> Self {
        #[cfg(test)]
        if let Some(limits) = TEST_ARCHITECTURE_BYTE_LIMITS.get() {
            return limits;
        }
        Self::READ_A
    }

    /// Lowers this thread's limits until the guard drops.
    #[cfg(test)]
    pub(crate) fn set_for_tests(limits: Self) -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_ARCHITECTURE_BYTE_LIMITS.set(None);
            }
        }
        TEST_ARCHITECTURE_BYTE_LIMITS.set(Some(limits));
        Reset
    }

    fn check_stored(self, total: u64) -> Result<()> {
        ensure!(
            total <= self.stored,
            "bounded_work: architecture stored total: {total} bytes, over the {} limit",
            limit_text(self.stored)
        );
        Ok(())
    }

    /// A present retained manifest or config input stays within capture's own input bound.
    fn check_retained(path: &str, bytes: u64) -> Result<()> {
        ensure!(
            bytes <= crate::skipped_config::CONFIG_INPUT_MAX_BYTES,
            "bounded_work: architecture retained input: {path} is {bytes} bytes, over the {} limit",
            limit_text(crate::skipped_config::CONFIG_INPUT_MAX_BYTES)
        );
        Ok(())
    }
}

/// `2 GiB` or `512 MiB` for a whole number of either, else `100-byte`.
fn limit_text(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes}-byte")
    }
}

const SELECTED_ANCILLARY_BYTE_SQL: &str = r#"SELECT COALESCE(max(row_bytes),0),COALESCE(sum(CASE WHEN NOT class THEN row_bytes END),0),COALESCE(sum(CASE WHEN class THEN row_bytes END),0),COALESCE(sum(CASE WHEN read_a THEN row_bytes END),0) FROM (
SELECT ?3+COALESCE(length(CAST(x.role_kind AS BLOB)),0)+COALESCE(length(CAST(x.role AS BLOB)),0)+COALESCE(length(CAST(x.ordinal AS BLOB)),0) AS row_bytes,0 AS class,0 AS read_a FROM native_version_coverage_roles x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+(CASE WHEN x.owner_syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.kind AS BLOB)),0)+COALESCE(length(CAST(x.name AS BLOB)),0)+COALESCE(length(CAST(x.lookup_key AS BLOB)),0)+COALESCE(length(CAST(x.key_signature_present AS BLOB)),0)+COALESCE(length(CAST(x.key_type_parameter_count AS BLOB)),0)+COALESCE(length(CAST(x.key_variadic AS BLOB)),0)+COALESCE(length(CAST(x.key_ordinal AS BLOB)),0)+COALESCE(length(CAST(x.start_byte AS BLOB)),0)+COALESCE(length(CAST(x.end_byte AS BLOB)),0)+COALESCE(length(CAST(x.name_start AS BLOB)),0)+COALESCE(length(CAST(x.name_end AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_declarations x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.kind AS BLOB)),0)+COALESCE(length(CAST(x.name AS BLOB)),0)+COALESCE(length(CAST(x.sibling_ordinal AS BLOB)),0)+COALESCE(length(CAST(x.signature_present AS BLOB)),0)+COALESCE(length(CAST(x.type_parameter_count AS BLOB)),0)+COALESCE(length(CAST(x.variadic AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_declaration_ancestors x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.type_name AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_own_signature_types x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ancestor_ordinal AS BLOB)),0)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.type_name AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_ancestor_signature_types x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.kind AS BLOB)),0)+COALESCE(length(CAST(x.name AS BLOB)),0)+COALESCE(length(CAST(x.result_type AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_headers x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.item_kind AS BLOB)),0)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.value AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_header_items x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.name AS BLOB)),0)+COALESCE(length(CAST(x.type_name AS BLOB)),0)+COALESCE(length(CAST(x.variadic AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_parameters x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.id IS NULL THEN 0 ELSE 39 END)+(CASE WHEN x.owner_syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.start_byte AS BLOB)),0)+COALESCE(length(CAST(x.end_byte AS BLOB)),0)+COALESCE(length(CAST(x.callee_start AS BLOB)),0)+COALESCE(length(CAST(x.callee_end AS BLOB)),0)+COALESCE(length(CAST(x.spelling AS BLOB)),0)+?4+COALESCE(length(CAST(x.language AS BLOB)),0)+COALESCE(length(CAST(x.callee_lookup_key AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_calls x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.id IS NULL THEN 0 ELSE 39 END)+(CASE WHEN x.owner_syntax_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.kind AS BLOB)),0)+COALESCE(length(CAST(x.start_byte AS BLOB)),0)+COALESCE(length(CAST(x.end_byte AS BLOB)),0)+(CASE WHEN x.parent_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.arm AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_control_regions x WHERE x.vid=?1
UNION ALL
SELECT ?3+(CASE WHEN x.call_id IS NULL THEN 0 ELSE 39 END)+(CASE WHEN x.region_id IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.ordinal AS BLOB)),0) AS row_bytes,0 AS class,1 AS read_a FROM native_version_call_regions x WHERE x.vid=?1
UNION ALL
SELECT ?3+78+COALESCE(length(CAST(x.ordinal AS BLOB)),0)+COALESCE(length(CAST(x.start_byte AS BLOB)),0)+COALESCE(length(CAST(x.end_byte AS BLOB)),0)+length(CAST(x.spelling AS BLOB))+length(CAST(COALESCE(x.lookup_key,x.spelling) AS BLOB)) AS row_bytes,0 AS class,0 AS read_a FROM native_version_references x WHERE x.vid=?1
UNION ALL
SELECT ?3+length(CAST(x.kind AS BLOB))+length(CAST(x.available AS BLOB))+COALESCE(length(CAST(x.diagnostic AS BLOB)),0)+length(CAST(x.ordinal AS BLOB)) AS row_bytes,0 AS class,0 AS read_a FROM native_version_capability_families x WHERE x.vid=?1
UNION ALL
SELECT ?3+length(CAST(x.kind AS BLOB))+length(CAST(x.ordinal AS BLOB))+length(CAST(x.start_byte AS BLOB))+length(CAST(x.end_byte AS BLOB))+length(CAST(x.diagnostic AS BLOB)) AS row_bytes,0 AS class,0 AS read_a FROM native_version_capability_gaps x WHERE x.vid=?1
UNION ALL
SELECT ?3+length(CAST(x.ordinal AS BLOB))+length(CAST(x.start_byte AS BLOB))+length(CAST(x.end_byte AS BLOB)) AS row_bytes,0 AS class,0 AS read_a FROM native_version_macro_expansions x WHERE x.vid=?1
UNION ALL
SELECT (SELECT length(content_hash)+20 FROM class_projections WHERE cid=x.cid)+(SELECT length(graph_hash)+9 FROM graph_projections WHERE gid=x.gid)+39+COALESCE(length(CAST(x.name AS BLOB)),0)+COALESCE(length(CAST(x.qualified_name AS BLOB)),0)+COALESCE(length(CAST(x.path AS BLOB)),0)+COALESCE(length(CAST(x.payload AS BLOB)),0) AS row_bytes,1 AS class,0 AS read_a FROM classes x WHERE x.cid=?2
UNION ALL
SELECT (SELECT length(content_hash)+20 FROM class_projections WHERE cid=x.cid)+COALESCE(length(CAST(x.id AS BLOB)),0)+39+(CASE WHEN x.target IS NULL THEN 0 ELSE 39 END)+COALESCE(length(CAST(x.payload AS BLOB)),0) AS row_bytes,1 AS class,0 AS read_a FROM class_relations x WHERE x.cid=?2
)"#;
const DATABASE_SCHEMA_VERSION: u32 = 54;
const EXTRACTOR_VERSION: &str = "native-v6-delta-v1";
const EVIDENCE_FORMAT: &str = "terminal-native-graph-v1";
const CACHE_SCHEMA_V54: &str = r#"
CREATE TABLE index_metadata(singleton INTEGER PRIMARY KEY CHECK(singleton=1), schema_version INTEGER NOT NULL CHECK(schema_version=54), extractor_version TEXT NOT NULL CHECK(extractor_version='native-v6-delta-v1'), root_spelling TEXT NOT NULL, root_device TEXT NOT NULL, root_inode TEXT NOT NULL, index_generation TEXT NOT NULL, index_revision INTEGER NOT NULL CHECK(index_revision BETWEEN 0 AND 9007199254740991), last_opened_at INTEGER NOT NULL CHECK(last_opened_at BETWEEN 0 AND 9007199254740991), indexed_at TEXT NOT NULL, stats TEXT NOT NULL, diagnostics TEXT NOT NULL, reconcile_options TEXT);
CREATE TABLE native_producers(id TEXT NOT NULL,version TEXT NOT NULL,executable_hash TEXT NOT NULL CHECK(length(executable_hash)=64),kind TEXT NOT NULL CHECK(kind='native'),position_encoding TEXT NOT NULL CHECK(position_encoding='utf8'),PRIMARY KEY(id,version));
CREATE TABLE native_producer_languages(producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,language TEXT NOT NULL,inventory_authenticated INTEGER NOT NULL CHECK(inventory_authenticated IN (0,1)),ordinal INTEGER NOT NULL CHECK(ordinal>=0),PRIMARY KEY(producer_id,producer_version,language),UNIQUE(producer_id,producer_version,ordinal),FOREIGN KEY(producer_id,producer_version) REFERENCES native_producers(id,version) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_producer_inputs(producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,language TEXT NOT NULL,component_name TEXT NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),PRIMARY KEY(producer_id,producer_version,language,component_name),UNIQUE(producer_id,producer_version,language,ordinal),FOREIGN KEY(producer_id,producer_version,language) REFERENCES native_producer_languages(producer_id,producer_version,language) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_source_sets(id TEXT PRIMARY KEY,root_id TEXT NOT NULL);
CREATE TABLE native_source_set_languages(source_set_id TEXT NOT NULL REFERENCES native_source_sets(id) DEFERRABLE INITIALLY DEFERRED,language TEXT NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),PRIMARY KEY(source_set_id,language),UNIQUE(source_set_id,ordinal));
CREATE TABLE native_source_set_dependencies(source_set_id TEXT NOT NULL REFERENCES native_source_sets(id) DEFERRABLE INITIALLY DEFERRED,dependency_id TEXT NOT NULL REFERENCES native_source_sets(id) DEFERRABLE INITIALLY DEFERRED,ordinal INTEGER NOT NULL CHECK(ordinal>=0),PRIMARY KEY(source_set_id,dependency_id),UNIQUE(source_set_id,ordinal));
CREATE TABLE native_revision_supersessions(revision_id TEXT PRIMARY KEY REFERENCES native_revisions(id),superseded_at INTEGER NOT NULL CHECK(superseded_at BETWEEN 0 AND 9007199254740991),state TEXT NOT NULL DEFAULT 'retained' CHECK(state IN ('retained','pending','released')));
CREATE INDEX native_supersessions_clock ON native_revision_supersessions(superseded_at,revision_id);
CREATE INDEX native_supersessions_due ON native_revision_supersessions(superseded_at,revision_id) WHERE state='retained';
CREATE TABLE native_revision_release_debt(revision_id TEXT PRIMARY KEY REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,phase TEXT NOT NULL CHECK(phase='pending'));
CREATE TABLE native_release_candidate_versions(revision_id TEXT NOT NULL REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,vid INTEGER NOT NULL REFERENCES document_versions(vid) DEFERRABLE INITIALLY DEFERRED,PRIMARY KEY(revision_id,vid));
CREATE TABLE native_release_candidate_graphs(revision_id TEXT NOT NULL REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,gid INTEGER NOT NULL REFERENCES graph_projections(gid) DEFERRABLE INITIALLY DEFERRED,PRIMARY KEY(revision_id,gid));
CREATE TABLE native_release_candidate_classes(revision_id TEXT NOT NULL REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,cid INTEGER NOT NULL REFERENCES class_projections(cid) DEFERRABLE INITIALLY DEFERRED,PRIMARY KEY(revision_id,cid));
CREATE TABLE native_revisions(id TEXT PRIMARY KEY,source_set_id TEXT NOT NULL REFERENCES native_source_sets(id) DEFERRABLE INITIALLY DEFERRED,toolchain_hash TEXT NOT NULL CHECK(length(toolchain_hash)=64),config_hash TEXT NOT NULL CHECK(length(config_hash)=64),dependency_hash TEXT NOT NULL CHECK(length(dependency_hash)=64),native_revision_id TEXT NOT NULL,source_inventory TEXT NOT NULL,dependency_observations TEXT NOT NULL,retained_toolchain TEXT NOT NULL,retained_config TEXT NOT NULL,retained_dependencies TEXT NOT NULL,reconcile_options TEXT,class_warnings TEXT NOT NULL,class_truncated INTEGER NOT NULL CHECK(class_truncated IN (0,1)),graph_stats TEXT NOT NULL CHECK(json_valid(graph_stats) AND json_type(graph_stats)='object'),graph_diagnostics TEXT NOT NULL CHECK(json_valid(graph_diagnostics) AND json_type(graph_diagnostics)='array'),published_index_revision INTEGER NOT NULL CHECK(published_index_revision BETWEEN 0 AND 9007199254740991));
CREATE UNIQUE INDEX native_revisions_pin ON native_revisions(published_index_revision);
CREATE INDEX native_revisions_header_cover ON native_revisions(source_set_id,published_index_revision,id);
CREATE TABLE revision_capture_inputs(revision_id TEXT NOT NULL REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,input_key TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(revision_id,input_key));
CREATE TABLE document_versions(vid INTEGER PRIMARY KEY,id TEXT NOT NULL UNIQUE,language TEXT NOT NULL,path TEXT NOT NULL,content_hash TEXT NOT NULL CHECK(length(content_hash)=64),extraction_context TEXT NOT NULL CHECK(length(extraction_context)=64),producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,byte_length INTEGER NOT NULL CHECK(byte_length>=0 AND byte_length=length(source_bytes)),source_bytes BLOB NOT NULL,native_witness TEXT NOT NULL CHECK(length(native_witness)=64),call_count INTEGER NOT NULL DEFAULT 0 CHECK(call_count BETWEEN 0 AND 9007199254740991),UNIQUE(language,path,content_hash,extraction_context,producer_id,producer_version),UNIQUE(vid,language,path),UNIQUE(vid,language),FOREIGN KEY(producer_id,producer_version,language) REFERENCES native_producer_languages(producer_id,producer_version,language) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE graph_projections(gid INTEGER PRIMARY KEY,vid INTEGER NOT NULL,language TEXT NOT NULL,graph_hash TEXT NOT NULL UNIQUE CHECK(length(graph_hash)=64),state TEXT NOT NULL CHECK(state IN ('staged','ready','unavailable')),class_extraction_state TEXT NOT NULL CHECK(class_extraction_state IN ('notApplicable','ready')),class_extraction_payload TEXT,class_summary_payload TEXT,CHECK((class_extraction_state='ready')=(class_extraction_payload IS NOT NULL)),CHECK((class_extraction_state='ready')=(class_summary_payload IS NOT NULL)),CHECK((language IN ('java','python','javascript','rust','typescript'))=(class_extraction_state IN ('ready'))),UNIQUE(vid,graph_hash),UNIQUE(gid,vid),FOREIGN KEY(vid,language) REFERENCES document_versions(vid,language) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE graph_nodes(gid INTEGER NOT NULL REFERENCES graph_projections(gid) DEFERRABLE INITIALLY DEFERRED,id BLOB NOT NULL,name TEXT NOT NULL,kind TEXT NOT NULL,PRIMARY KEY(gid,id));
CREATE INDEX graph_nodes_search_name ON graph_nodes(name COLLATE BINARY,id,gid);
CREATE INDEX graph_nodes_search_folded ON graph_nodes(lower(name),name COLLATE BINARY,id,gid);
CREATE TABLE graph_display_labels(gid INTEGER NOT NULL,id BLOB NOT NULL,label TEXT NOT NULL,PRIMARY KEY(gid,id),FOREIGN KEY(gid,id) REFERENCES graph_nodes(gid,id) DEFERRABLE INITIALLY DEFERRED);
CREATE VIRTUAL TABLE graph_node_trigrams USING fts5(name,content='',columnsize=0,tokenize='trigram case_sensitive 1');
CREATE TRIGGER graph_node_trigrams_delete AFTER DELETE ON graph_nodes BEGIN INSERT INTO graph_node_trigrams(graph_node_trigrams,rowid,name) VALUES('delete',old.rowid,lower(old.name)); END;
CREATE TRIGGER graph_node_trigrams_update AFTER UPDATE OF name ON graph_nodes BEGIN INSERT INTO graph_node_trigrams(graph_node_trigrams,rowid,name) VALUES('delete',old.rowid,lower(old.name)); INSERT INTO graph_node_trigrams(rowid,name) VALUES(new.rowid,lower(new.name)); END;
CREATE TABLE class_projections(cid INTEGER PRIMARY KEY,gid INTEGER NOT NULL REFERENCES graph_projections(gid) DEFERRABLE INITIALLY DEFERRED,content_hash TEXT NOT NULL UNIQUE CHECK(length(content_hash)=64),state TEXT NOT NULL CHECK(state IN ('ready','unavailable')),UNIQUE(gid,content_hash),UNIQUE(cid,gid));
CREATE TABLE classes(cid INTEGER NOT NULL,gid INTEGER NOT NULL,id BLOB NOT NULL,name TEXT NOT NULL,qualified_name TEXT NOT NULL,path TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(cid,id),FOREIGN KEY(cid,gid) REFERENCES class_projections(cid,gid) DEFERRABLE INITIALLY DEFERRED,FOREIGN KEY(gid,id) REFERENCES graph_nodes(gid,id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE class_relations(cid INTEGER NOT NULL,id TEXT NOT NULL,owner BLOB NOT NULL,target BLOB,payload TEXT NOT NULL,PRIMARY KEY(cid,id),FOREIGN KEY(cid,owner) REFERENCES classes(cid,id) DEFERRABLE INITIALLY DEFERRED,FOREIGN KEY(cid,target) REFERENCES classes(cid,id) DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX class_relations_owner ON class_relations(cid,owner,id);
CREATE INDEX class_relations_target ON class_relations(cid,target,id);
CREATE TABLE revision_documents(revision_id TEXT NOT NULL REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,language TEXT NOT NULL,path TEXT NOT NULL,vid INTEGER NOT NULL,gid INTEGER NOT NULL,cid INTEGER,capture_stat TEXT,coverage_requested INTEGER NOT NULL CHECK(coverage_requested IN (0,1)),coverage_selected INTEGER NOT NULL CHECK(coverage_selected IN (0,1)),coverage_state TEXT NOT NULL CHECK(coverage_state IN ('notRequested','omitted','unsupported','failed','partial','complete')),coverage_diagnostic TEXT,ordinal INTEGER NOT NULL CHECK(ordinal>=0),class_complete INTEGER NOT NULL CHECK(class_complete IN (0,1)),CHECK((coverage_state='complete')=(coverage_diagnostic IS NULL)),PRIMARY KEY(revision_id,language,path),UNIQUE(revision_id,ordinal),FOREIGN KEY(vid,language,path) REFERENCES document_versions(vid,language,path) DEFERRABLE INITIALLY DEFERRED,FOREIGN KEY(gid,vid) REFERENCES graph_projections(gid,vid) DEFERRABLE INITIALLY DEFERRED,FOREIGN KEY(cid,gid) REFERENCES class_projections(cid,gid) DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX revision_documents_version ON revision_documents(vid,revision_id);
CREATE INDEX revision_documents_graph ON revision_documents(gid,revision_id);
CREATE INDEX revision_documents_class ON revision_documents(cid,revision_id);
CREATE INDEX revision_documents_path ON revision_documents(revision_id,path);
CREATE TABLE native_version_coverage_roles(vid INTEGER NOT NULL REFERENCES document_versions(vid) DEFERRABLE INITIALLY DEFERRED,role_kind TEXT NOT NULL CHECK(role_kind IN ('supported','observed')),role TEXT NOT NULL CHECK(role IN ('definition','call')),ordinal INTEGER NOT NULL CHECK(ordinal>=0),PRIMARY KEY(vid,role_kind,ordinal),UNIQUE(vid,role_kind,role));
CREATE TABLE native_version_declarations(vid INTEGER NOT NULL REFERENCES document_versions(vid) DEFERRABLE INITIALLY DEFERRED,syntax_id BLOB NOT NULL,owner_syntax_id BLOB,kind TEXT NOT NULL,role TEXT NOT NULL CHECK(role IN ('test','production')),name TEXT,lookup_key TEXT,key_signature_present INTEGER NOT NULL CHECK(key_signature_present IN (0,1)),key_type_parameter_count INTEGER,key_variadic INTEGER,key_ordinal INTEGER NOT NULL CHECK(key_ordinal>=0),start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,name_start INTEGER,name_end INTEGER,CHECK(start_byte>=0 AND end_byte>=start_byte),CHECK((name IS NULL)=(lookup_key IS NULL) AND (name IS NULL)=(name_start IS NULL) AND (name_start IS NULL)=(name_end IS NULL)),CHECK(name_start IS NULL OR (name_start>=start_byte AND name_end<=end_byte AND name_end>name_start)),CHECK((key_signature_present=0 AND key_type_parameter_count IS NULL AND key_variadic IS NULL) OR (key_signature_present=1 AND key_type_parameter_count>=0 AND key_variadic IN (0,1))),PRIMARY KEY(vid,syntax_id),FOREIGN KEY(vid,owner_syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX native_version_declarations_lookup ON native_version_declarations(lookup_key,vid,syntax_id);
CREATE INDEX native_version_declarations_search_name ON native_version_declarations(name COLLATE BINARY,syntax_id,vid);
CREATE INDEX native_version_declarations_search_folded ON native_version_declarations(lower(name),name COLLATE BINARY,syntax_id,vid);
CREATE INDEX native_version_declarations_owner ON native_version_declarations(vid,owner_syntax_id);
CREATE TABLE native_version_search_cards(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,card_text TEXT NOT NULL,card_hash TEXT NOT NULL CHECK(length(card_hash)=64),facts_json TEXT NOT NULL CHECK(json_valid(facts_json)),terms TEXT NOT NULL,PRIMARY KEY(vid,syntax_id),FOREIGN KEY(vid,syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX native_version_search_cards_cursor ON native_version_search_cards(syntax_id,vid);
CREATE VIRTUAL TABLE head_search_fts USING fts5(terms,vid UNINDEXED,syntax_id UNINDEXED,tokenize='porter unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE native_declaration_trigrams USING fts5(name,content='',columnsize=0,tokenize='trigram case_sensitive 1');
CREATE TRIGGER native_declaration_trigrams_delete AFTER DELETE ON native_version_declarations BEGIN INSERT INTO native_declaration_trigrams(native_declaration_trigrams,rowid,name) VALUES('delete',old.rowid,lower(old.name)); END;
CREATE TRIGGER native_declaration_trigrams_update AFTER UPDATE OF name ON native_version_declarations BEGIN INSERT INTO native_declaration_trigrams(native_declaration_trigrams,rowid,name) VALUES('delete',old.rowid,lower(old.name)); INSERT INTO native_declaration_trigrams(rowid,name) VALUES(new.rowid,lower(new.name)); END;
CREATE TABLE native_version_declaration_ancestors(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),kind TEXT NOT NULL,name TEXT,sibling_ordinal INTEGER NOT NULL CHECK(sibling_ordinal>=0),signature_present INTEGER NOT NULL CHECK(signature_present IN (0,1)),type_parameter_count INTEGER,variadic INTEGER,CHECK((signature_present=0 AND type_parameter_count IS NULL AND variadic IS NULL) OR (signature_present=1 AND type_parameter_count>=0 AND variadic IN (0,1))),PRIMARY KEY(vid,syntax_id,ordinal),FOREIGN KEY(vid,syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_own_signature_types(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),type_name TEXT NOT NULL,PRIMARY KEY(vid,syntax_id,ordinal),FOREIGN KEY(vid,syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_ancestor_signature_types(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,ancestor_ordinal INTEGER NOT NULL CHECK(ancestor_ordinal>=0),ordinal INTEGER NOT NULL CHECK(ordinal>=0),type_name TEXT NOT NULL,PRIMARY KEY(vid,syntax_id,ancestor_ordinal,ordinal),FOREIGN KEY(vid,syntax_id,ancestor_ordinal) REFERENCES native_version_declaration_ancestors(vid,syntax_id,ordinal) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_headers(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,kind TEXT NOT NULL,name TEXT,result_type TEXT,PRIMARY KEY(vid,syntax_id),FOREIGN KEY(vid,syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_header_items(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,item_kind TEXT NOT NULL CHECK(item_kind IN ('modifier','typeParameter','base')),ordinal INTEGER NOT NULL CHECK(ordinal>=0),value TEXT NOT NULL,PRIMARY KEY(vid,syntax_id,item_kind,ordinal),FOREIGN KEY(vid,syntax_id) REFERENCES native_version_headers(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_parameters(vid INTEGER NOT NULL,syntax_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),name TEXT,type_name TEXT,variadic INTEGER NOT NULL CHECK(variadic IN (0,1)),PRIMARY KEY(vid,syntax_id,ordinal),FOREIGN KEY(vid,syntax_id) REFERENCES native_version_headers(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_references(vid INTEGER NOT NULL,id BLOB NOT NULL,owner_syntax_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,spelling TEXT NOT NULL,lookup_key TEXT,CHECK(start_byte>=0 AND end_byte>start_byte),PRIMARY KEY(vid,owner_syntax_id,ordinal),FOREIGN KEY(vid,owner_syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED) WITHOUT ROWID;
CREATE TABLE native_version_capability_families(vid INTEGER NOT NULL REFERENCES document_versions(vid) DEFERRABLE INITIALLY DEFERRED,kind TEXT NOT NULL CHECK(kind IN ('declarationName','callee','invocation','reference')),available INTEGER NOT NULL CHECK(available IN (0,1)),diagnostic TEXT,ordinal INTEGER NOT NULL CHECK(ordinal>=0),CHECK((available=1 AND diagnostic IS NULL) OR (available=0 AND length(diagnostic)>0)),PRIMARY KEY(vid,kind),UNIQUE(vid,ordinal));
CREATE TABLE native_version_capability_gaps(vid INTEGER NOT NULL,kind TEXT NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,diagnostic TEXT NOT NULL CHECK(length(diagnostic)>0),CHECK(start_byte>=0 AND end_byte>start_byte),PRIMARY KEY(vid,kind,ordinal),FOREIGN KEY(vid,kind) REFERENCES native_version_capability_families(vid,kind) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_version_macro_expansions(vid INTEGER NOT NULL REFERENCES document_versions(vid) DEFERRABLE INITIALLY DEFERRED,ordinal INTEGER NOT NULL CHECK(ordinal>=0),start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,CHECK(start_byte>=0 AND end_byte>start_byte),PRIMARY KEY(vid,ordinal));
CREATE TABLE native_version_calls(vid INTEGER NOT NULL,id BLOB NOT NULL,owner_syntax_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,callee_start INTEGER,callee_end INTEGER,spelling TEXT,language TEXT NOT NULL,callee_lookup_key TEXT,CHECK(start_byte>=0 AND end_byte>start_byte),CHECK((callee_start IS NULL)=(callee_end IS NULL)),CHECK(callee_start IS NULL OR (callee_start>=start_byte AND callee_end<=end_byte AND callee_end>callee_start)),PRIMARY KEY(vid,id),UNIQUE(vid,owner_syntax_id,ordinal),FOREIGN KEY(vid,owner_syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX native_version_calls_incoming ON native_version_calls(language,callee_lookup_key);
CREATE TABLE native_version_control_regions(vid INTEGER NOT NULL,id BLOB NOT NULL,owner_syntax_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),kind TEXT NOT NULL,start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,parent_id BLOB,arm TEXT,CHECK(start_byte>=0 AND end_byte>start_byte),PRIMARY KEY(vid,id),UNIQUE(vid,owner_syntax_id,ordinal),UNIQUE(vid,id,owner_syntax_id),FOREIGN KEY(vid,owner_syntax_id) REFERENCES native_version_declarations(vid,syntax_id) DEFERRABLE INITIALLY DEFERRED,FOREIGN KEY(vid,parent_id,owner_syntax_id) REFERENCES native_version_control_regions(vid,id,owner_syntax_id) DEFERRABLE INITIALLY DEFERRED);
CREATE INDEX native_version_regions_parent ON native_version_control_regions(vid,parent_id,owner_syntax_id);
CREATE TABLE native_version_call_regions(vid INTEGER NOT NULL,call_id BLOB NOT NULL,region_id BLOB NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal>=0),PRIMARY KEY(vid,call_id,ordinal),UNIQUE(vid,call_id,region_id),FOREIGN KEY(vid,call_id) REFERENCES native_version_calls(vid,id) DEFERRABLE INITIALLY DEFERRED,FOREIGN KEY(vid,region_id) REFERENCES native_version_control_regions(vid,id) DEFERRABLE INITIALLY DEFERRED);
CREATE TABLE native_binding_epoch(singleton INTEGER PRIMARY KEY CHECK(singleton=1),index_generation TEXT NOT NULL,first_revision INTEGER NOT NULL CHECK(first_revision BETWEEN 1 AND 9007199254740991));
CREATE TABLE revision_producer_bindings(revision_id TEXT PRIMARY KEY REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,producer_sha TEXT NOT NULL CHECK(length(producer_sha)=64),binding_sha TEXT NOT NULL CHECK(length(binding_sha)=64));
CREATE TABLE semantic_producers(id TEXT NOT NULL,version TEXT NOT NULL,executable_hash TEXT NOT NULL CHECK(length(executable_hash)=64),kind TEXT NOT NULL CHECK(kind='semantic'),position_encoding TEXT NOT NULL CHECK(position_encoding IN ('utf8','utf16','unicodeScalar')),identity_kind TEXT NOT NULL CHECK(identity_kind IN ('executable','generatorSource')),PRIMARY KEY(id,version));
CREATE TABLE semantic_producer_languages(id TEXT NOT NULL,version TEXT NOT NULL,language TEXT NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 9007199254740991),PRIMARY KEY(id,version,language),UNIQUE(id,version,ordinal),FOREIGN KEY(id,version) REFERENCES semantic_producers(id,version));
CREATE TABLE semantic_revision_producers(revision_id TEXT NOT NULL REFERENCES native_revisions(id),id TEXT NOT NULL,version TEXT NOT NULL,context_mode TEXT NOT NULL CHECK(context_mode IN ('fullCaptured','controlledProfile')),context_trust TEXT,context_input_hash TEXT,CHECK((context_mode='fullCaptured' AND context_trust IS NULL AND context_input_hash IS NULL) OR (context_mode='controlledProfile' AND context_trust IS NOT NULL AND context_trust IN ('restricted','trusted') AND context_input_hash IS NOT NULL AND length(context_input_hash)=64)),PRIMARY KEY(revision_id,id),UNIQUE(revision_id,id,version),FOREIGN KEY(id,version) REFERENCES semantic_producers(id,version));
CREATE TABLE semantic_requested_producers(revision_id TEXT NOT NULL REFERENCES native_revisions(id),id TEXT NOT NULL,version TEXT NOT NULL,executable_hash TEXT NOT NULL CHECK(length(executable_hash)=64),PRIMARY KEY(revision_id,id));
CREATE TABLE semantic_requested_producer_languages(revision_id TEXT NOT NULL,id TEXT NOT NULL,language TEXT NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 9007199254740991),PRIMARY KEY(revision_id,id,language),UNIQUE(revision_id,id,ordinal),FOREIGN KEY(revision_id,id) REFERENCES semantic_requested_producers(revision_id,id));
CREATE TABLE semantic_payloads(payload_id INTEGER PRIMARY KEY,payload_key TEXT UNIQUE CHECK(payload_key IS NULL OR length(payload_key)=64),producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,language TEXT NOT NULL,path TEXT NOT NULL,version_id TEXT NOT NULL,batch_id INTEGER REFERENCES semantic_raw_batches(batch_id),join_inputs TEXT,content_hash BLOB CHECK(content_hash IS NULL OR length(content_hash)=32),bound_calls INTEGER NOT NULL DEFAULT 0 CHECK(bound_calls BETWEEN 0 AND 9007199254740991),unresolved_calls INTEGER NOT NULL DEFAULT 0 CHECK(unresolved_calls BETWEEN 0 AND 9007199254740991),tally TEXT CHECK(tally IS NULL OR json_valid(tally)),CHECK(payload_key IS NULL OR batch_id IS NOT NULL),FOREIGN KEY(producer_id,producer_version,language) REFERENCES semantic_producer_languages(id,version,language));
CREATE INDEX semantic_payloads_reuse ON semantic_payloads(batch_id,language,path,version_id);
CREATE TABLE semantic_coverage(tuple_id INTEGER PRIMARY KEY,revision_id TEXT NOT NULL,producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,language TEXT NOT NULL,path TEXT NOT NULL,requested INTEGER NOT NULL CHECK(requested IN (0,1)),selected INTEGER NOT NULL CHECK(selected IN (0,1)),state TEXT NOT NULL CHECK(state IN ('notRequested','omitted','unsupported','failed','partial','complete')),diagnostic TEXT,payload_id INTEGER REFERENCES semantic_payloads(payload_id),UNIQUE(revision_id,producer_id,language,path),UNIQUE(tuple_id,revision_id),FOREIGN KEY(revision_id) REFERENCES native_revisions(id),FOREIGN KEY(producer_id,producer_version,language) REFERENCES semantic_producer_languages(id,version,language),FOREIGN KEY(revision_id,producer_id,producer_version) REFERENCES semantic_revision_producers(revision_id,id,version),FOREIGN KEY(revision_id,language,path) REFERENCES revision_documents(revision_id,language,path));
CREATE INDEX semantic_coverage_history ON semantic_coverage(producer_id,language,path,revision_id);
CREATE INDEX semantic_coverage_payload ON semantic_coverage(payload_id,revision_id);
CREATE TABLE semantic_coverage_roles(payload_id INTEGER REFERENCES semantic_payloads(payload_id),tuple_id INTEGER REFERENCES semantic_coverage(tuple_id),kind TEXT NOT NULL CHECK(kind IN ('supported','observed')),ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 9007199254740991),role TEXT NOT NULL CHECK(role IN ('definition','read','write','call','type','import','alias')),CHECK((payload_id IS NULL)<>(tuple_id IS NULL)),CHECK(tuple_id IS NULL OR kind='supported'));
CREATE UNIQUE INDEX semantic_coverage_roles_payload ON semantic_coverage_roles(payload_id,kind,ordinal) WHERE payload_id IS NOT NULL;
CREATE UNIQUE INDEX semantic_coverage_roles_payload_role ON semantic_coverage_roles(payload_id,kind,role) WHERE payload_id IS NOT NULL;
CREATE UNIQUE INDEX semantic_coverage_roles_tuple ON semantic_coverage_roles(tuple_id,kind,ordinal) WHERE tuple_id IS NOT NULL;
CREATE UNIQUE INDEX semantic_coverage_roles_tuple_role ON semantic_coverage_roles(tuple_id,kind,role) WHERE tuple_id IS NOT NULL;
CREATE TABLE semantic_coverage_reasons(payload_id INTEGER UNIQUE REFERENCES semantic_payloads(payload_id),tuple_id INTEGER UNIQUE REFERENCES semantic_coverage(tuple_id),macro_invocation INTEGER NOT NULL CHECK(macro_invocation BETWEEN 0 AND 9007199254740991),attribute_item INTEGER NOT NULL CHECK(attribute_item BETWEEN 0 AND 9007199254740991),macro_definition INTEGER NOT NULL CHECK(macro_definition BETWEEN 0 AND 9007199254740991),other INTEGER NOT NULL CHECK(other BETWEEN 0 AND 9007199254740991),capped INTEGER NOT NULL CHECK(capped IN (0,1)),omitted INTEGER NOT NULL CHECK(omitted IN (0,1)),captured_diagnostics INTEGER NOT NULL CHECK(captured_diagnostics IN (0,1)),CHECK((payload_id IS NULL)<>(tuple_id IS NULL)));
CREATE TABLE semantic_coverage_freshness(revision_id TEXT NOT NULL,tuple_id INTEGER NOT NULL,basis_id INTEGER NOT NULL REFERENCES semantic_basis(basis_id),freshness TEXT NOT NULL CHECK(freshness IN ('fresh','possiblyStale','stale')),PRIMARY KEY(revision_id,tuple_id,basis_id),FOREIGN KEY(tuple_id,revision_id) REFERENCES semantic_coverage(tuple_id,revision_id));
CREATE INDEX semantic_coverage_freshness_basis ON semantic_coverage_freshness(basis_id);
CREATE TABLE semantic_basis(basis_id INTEGER PRIMARY KEY,payload_id INTEGER NOT NULL REFERENCES semantic_payloads(payload_id),producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,producer_hash TEXT NOT NULL,artifact_hash TEXT NOT NULL,language TEXT NOT NULL,source_set_id TEXT NOT NULL,captured_native_revision_id TEXT NOT NULL,source_manifest_hash TEXT NOT NULL,toolchain_hash TEXT NOT NULL,config_hash TEXT NOT NULL,dependency_hash TEXT NOT NULL,UNIQUE(payload_id,basis_id));
CREATE TABLE semantic_basis_lookup_dependencies(basis_id INTEGER NOT NULL REFERENCES semantic_basis(basis_id),ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 9007199254740991),lookup_key TEXT NOT NULL,PRIMARY KEY(basis_id,ordinal),UNIQUE(basis_id,lookup_key));
CREATE TABLE semantic_raw_batches(batch_id INTEGER PRIMARY KEY,producer_id TEXT NOT NULL,producer_version TEXT NOT NULL,profile_id TEXT NOT NULL,source_set_id TEXT NOT NULL,captured_revision TEXT NOT NULL,source_manifest_hash TEXT NOT NULL CHECK(length(source_manifest_hash)=64),descriptor_sha256 TEXT NOT NULL CHECK(length(descriptor_sha256)=64),descriptor_bytes BLOB NOT NULL,decoder_version TEXT NOT NULL,base_batch_id INTEGER REFERENCES semantic_raw_batches(batch_id),UNIQUE(producer_id,descriptor_sha256,captured_revision));
CREATE INDEX semantic_raw_batches_base ON semantic_raw_batches(base_batch_id) WHERE base_batch_id IS NOT NULL;
CREATE TABLE semantic_raw_captures(capture_id INTEGER PRIMARY KEY,batch_id INTEGER NOT NULL REFERENCES semantic_raw_batches(batch_id),ordinal INTEGER NOT NULL,languages TEXT NOT NULL CHECK(json_valid(languages)),producer_id TEXT NOT NULL,artifact_hash TEXT NOT NULL CHECK(length(artifact_hash)=64),source_set_id TEXT NOT NULL,captured_revision TEXT NOT NULL,binary_bytes BLOB NOT NULL,decoder_version TEXT NOT NULL,UNIQUE(batch_id,ordinal),UNIQUE(producer_id,artifact_hash,source_set_id,captured_revision));
CREATE INDEX semantic_raw_captures_batch ON semantic_raw_captures(batch_id);
CREATE TABLE semantic_batch_witnesses(batch_id INTEGER PRIMARY KEY REFERENCES semantic_raw_batches(batch_id));
CREATE TABLE semantic_batch_witness_documents(batch_id INTEGER NOT NULL REFERENCES semantic_raw_batches(batch_id),language TEXT NOT NULL,path TEXT NOT NULL,snapshot_json TEXT NOT NULL CHECK(json_valid(snapshot_json)),PRIMARY KEY(batch_id,language,path));
CREATE TABLE semantic_raw_exclusions(batch_id INTEGER NOT NULL REFERENCES semantic_raw_batches(batch_id),language TEXT NOT NULL,path TEXT NOT NULL,reason TEXT NOT NULL CHECK(reason IN ('notRequested','unsupported','failed')),PRIMARY KEY(batch_id,language,path));
CREATE TABLE semantic_raw_inherited(batch_id INTEGER NOT NULL REFERENCES semantic_raw_batches(batch_id),language TEXT NOT NULL,path TEXT NOT NULL,affected INTEGER NOT NULL DEFAULT 0 CHECK(affected IN (0,1)),PRIMARY KEY(batch_id,language,path));
CREATE TABLE semantic_revision_raw_selections(revision_id TEXT NOT NULL REFERENCES native_revisions(id),producer_id TEXT NOT NULL,batch_id INTEGER NOT NULL REFERENCES semantic_raw_batches(batch_id),captured_pin TEXT NOT NULL REFERENCES native_revisions(id),base_batch_id INTEGER REFERENCES semantic_raw_batches(batch_id),base_captured_pin TEXT REFERENCES native_revisions(id),deltas_on_base INTEGER NOT NULL CHECK(deltas_on_base BETWEEN 0 AND 9007199254740991),CHECK((base_batch_id IS NULL)=(base_captured_pin IS NULL) AND (base_batch_id IS NULL)=(deltas_on_base=0)),PRIMARY KEY(revision_id,producer_id));
CREATE INDEX semantic_raw_selections_batch ON semantic_revision_raw_selections(batch_id);
CREATE INDEX semantic_raw_selections_captured_pin ON semantic_revision_raw_selections(captured_pin);
CREATE INDEX semantic_raw_selections_base ON semantic_revision_raw_selections(base_batch_id) WHERE base_batch_id IS NOT NULL;
CREATE INDEX semantic_raw_selections_base_pin ON semantic_revision_raw_selections(base_captured_pin) WHERE base_captured_pin IS NOT NULL;
CREATE TABLE semantic_raw_proofs(capture_id INTEGER NOT NULL REFERENCES semantic_raw_captures(capture_id),proof_id BLOB NOT NULL CHECK(length(proof_id)=32),record_kind TEXT NOT NULL CHECK(record_kind IN ('occurrence','symbolInformation','relationship')),fact_digest BLOB NOT NULL CHECK(length(fact_digest)=32),document_id INTEGER NOT NULL REFERENCES semantic_raw_proof_documents(document_id),UNIQUE(capture_id,proof_id),UNIQUE(document_id,record_kind,fact_digest));
CREATE TABLE semantic_raw_proof_documents(document_id INTEGER PRIMARY KEY,capture_id INTEGER NOT NULL REFERENCES semantic_raw_captures(capture_id) ON DELETE CASCADE,language TEXT NOT NULL,path TEXT NOT NULL,UNIQUE(capture_id,language,path));
CREATE TABLE semantic_raw_documents(capture_id INTEGER NOT NULL REFERENCES semantic_raw_captures(capture_id) ON DELETE CASCADE,language TEXT NOT NULL,path TEXT NOT NULL,source_hash TEXT NOT NULL CHECK(length(source_hash)=64),wire_digest TEXT NOT NULL CHECK(length(wire_digest)=64),capped INTEGER NOT NULL CHECK(capped IN (0,1,2,3)),PRIMARY KEY(capture_id,language,path));
CREATE TABLE semantic_raw_shared_keys(capture_id INTEGER NOT NULL REFERENCES semantic_raw_captures(capture_id) ON DELETE CASCADE,symbol TEXT NOT NULL,scope TEXT NOT NULL,language TEXT NOT NULL,path TEXT NOT NULL,fact_digest TEXT NOT NULL CHECK(length(fact_digest)=64),PRIMARY KEY(capture_id,symbol,scope,language,path,fact_digest)) WITHOUT ROWID;
CREATE INDEX semantic_raw_shared_keys_document ON semantic_raw_shared_keys(capture_id,language,path);
CREATE TABLE semantic_reimport(revision_id TEXT NOT NULL REFERENCES native_revisions(id) ON DELETE CASCADE,producer TEXT NOT NULL,language TEXT NOT NULL,reason TEXT NOT NULL,PRIMARY KEY(revision_id,producer,language));
CREATE TABLE semantic_import_reports(revision_id TEXT NOT NULL REFERENCES native_revisions(id),producer_id TEXT NOT NULL,report_json TEXT NOT NULL CHECK(json_valid(report_json)),PRIMARY KEY(revision_id,producer_id));
CREATE TABLE semantic_provenance(payload_id INTEGER NOT NULL,ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 9007199254740991),provenance_id TEXT,evidence_kind TEXT NOT NULL CHECK(evidence_kind IN ('measuredSyntax','declarationBinding','semanticReference','typeRelationship')),basis_id INTEGER NOT NULL,capture_id INTEGER,derived_from_provenance_id BLOB CHECK(length(derived_from_provenance_id)=32),CHECK((capture_id IS NULL)=(derived_from_provenance_id IS NULL)),CHECK((capture_id IS NULL)=(provenance_id IS NOT NULL)),PRIMARY KEY(payload_id,ordinal),UNIQUE(payload_id,provenance_id),FOREIGN KEY(payload_id) REFERENCES semantic_payloads(payload_id),FOREIGN KEY(payload_id,basis_id) REFERENCES semantic_basis(payload_id,basis_id),FOREIGN KEY(capture_id,derived_from_provenance_id) REFERENCES semantic_raw_proofs(capture_id,proof_id)) WITHOUT ROWID;
CREATE UNIQUE INDEX semantic_provenance_derivation ON semantic_provenance(payload_id,derived_from_provenance_id,evidence_kind);
CREATE INDEX semantic_provenance_derived ON semantic_provenance(capture_id,derived_from_provenance_id) WHERE capture_id IS NOT NULL;
CREATE TABLE semantic_symbols(symbol_id INTEGER PRIMARY KEY,payload_id INTEGER NOT NULL,ordinal INTEGER NOT NULL,key_scheme TEXT NOT NULL,key_symbol TEXT NOT NULL,key_scope TEXT NOT NULL CHECK(key_scope IN ('global','document','target')),key_document_language TEXT,key_document_path TEXT,display_name TEXT,provenance_ordinal INTEGER NOT NULL,UNIQUE(payload_id,ordinal),FOREIGN KEY(payload_id,provenance_ordinal) REFERENCES semantic_provenance(payload_id,ordinal));
CREATE UNIQUE INDEX semantic_symbols_key ON semantic_symbols(payload_id,key_scheme,key_symbol,key_scope,COALESCE(key_document_language,''),COALESCE(key_document_path,''));
CREATE TABLE semantic_symbol_targets(symbol_id INTEGER NOT NULL REFERENCES semantic_symbols(symbol_id),ordinal INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('internal','external')),internal_syntax_id BLOB,internal_language TEXT,internal_path TEXT,internal_native_revision_id TEXT,external_scheme TEXT,external_symbol TEXT,external_scope TEXT,external_language TEXT,external_path TEXT,CHECK((kind='internal' AND length(internal_syntax_id)=16 AND internal_language IS NOT NULL AND internal_path IS NOT NULL AND external_scheme IS NULL AND external_symbol IS NULL AND external_scope IS NULL AND external_language IS NULL AND external_path IS NULL) OR (kind='external' AND internal_syntax_id IS NULL AND internal_language IS NULL AND internal_path IS NULL AND internal_native_revision_id IS NULL AND external_scheme IS NOT NULL AND external_symbol IS NOT NULL AND external_scope IN ('global','document') AND ((external_scope='global' AND external_language IS NULL AND external_path IS NULL) OR (external_scope='document' AND external_language IS NOT NULL AND external_path IS NOT NULL)))),PRIMARY KEY(symbol_id,ordinal)) WITHOUT ROWID;
CREATE INDEX semantic_symbol_targets_internal_syntax ON semantic_symbol_targets(internal_syntax_id,internal_language,internal_path,symbol_id) WHERE kind='internal';
CREATE TABLE semantic_declaration_bindings(binding_id INTEGER PRIMARY KEY,payload_id INTEGER NOT NULL,ordinal INTEGER NOT NULL,syntax_id BLOB CHECK(syntax_id IS NULL OR length(syntax_id)=16),provenance_ordinal INTEGER NOT NULL,join_document_language TEXT NOT NULL,join_document_path TEXT NOT NULL,join_native_revision_id TEXT,join_content_hash BLOB NOT NULL CHECK(length(join_content_hash)=32),join_start INTEGER NOT NULL,join_end INTEGER NOT NULL,join_kind TEXT NOT NULL CHECK(join_kind='declarationName'),join_status TEXT NOT NULL CHECK(join_status IN ('exact','ambiguous','unmatched','unsupported')),join_diagnostic TEXT,UNIQUE(payload_id,ordinal),FOREIGN KEY(payload_id,provenance_ordinal) REFERENCES semantic_provenance(payload_id,ordinal));
CREATE INDEX semantic_declaration_bindings_syntax ON semantic_declaration_bindings(payload_id,syntax_id);
CREATE TABLE semantic_declaration_binding_symbols(binding_id INTEGER NOT NULL REFERENCES semantic_declaration_bindings(binding_id),ordinal INTEGER NOT NULL,scheme TEXT NOT NULL,symbol TEXT NOT NULL,scope TEXT NOT NULL,document_language TEXT,document_path TEXT,PRIMARY KEY(binding_id,ordinal)) WITHOUT ROWID;
CREATE TABLE semantic_declaration_join_candidates(binding_id INTEGER NOT NULL REFERENCES semantic_declaration_bindings(binding_id),ordinal INTEGER NOT NULL,candidate_id BLOB NOT NULL CHECK(length(candidate_id)=16),PRIMARY KEY(binding_id,ordinal),UNIQUE(binding_id,candidate_id)) WITHOUT ROWID;
CREATE TABLE semantic_references(payload_id INTEGER NOT NULL,reference_id BLOB NOT NULL CHECK(length(reference_id)=16),ordinal INTEGER NOT NULL,owner_id BLOB NOT NULL CHECK(length(owner_id)=16),start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,spelling TEXT NOT NULL,lookup_key TEXT NOT NULL,site TEXT NOT NULL CHECK(site IN ('declaration','use')),resolution TEXT NOT NULL CHECK(resolution IN ('resolved','external','ambiguous','unresolved')),declared_kind TEXT CHECK(declared_kind IS NULL OR declared_kind IN ('internal','external')),declared_internal_syntax_id BLOB,declared_internal_language TEXT,declared_internal_path TEXT,declared_internal_native_revision_id TEXT,declared_external_scheme TEXT,declared_external_symbol TEXT,declared_external_scope TEXT,declared_external_language TEXT,declared_external_path TEXT,provenance_ordinal INTEGER NOT NULL,CHECK((declared_kind IS NULL AND declared_internal_syntax_id IS NULL AND declared_internal_language IS NULL AND declared_internal_path IS NULL AND declared_internal_native_revision_id IS NULL AND declared_external_scheme IS NULL AND declared_external_symbol IS NULL AND declared_external_scope IS NULL AND declared_external_language IS NULL AND declared_external_path IS NULL) OR (declared_kind IS NOT NULL AND declared_kind='internal' AND length(declared_internal_syntax_id)=16 AND declared_internal_language IS NOT NULL AND declared_internal_path IS NOT NULL AND declared_external_scheme IS NULL AND declared_external_symbol IS NULL AND declared_external_scope IS NULL AND declared_external_language IS NULL AND declared_external_path IS NULL) OR (declared_kind IS NOT NULL AND declared_kind='external' AND declared_internal_syntax_id IS NULL AND declared_internal_language IS NULL AND declared_internal_path IS NULL AND declared_internal_native_revision_id IS NULL AND declared_external_scheme IS NOT NULL AND declared_external_symbol IS NOT NULL AND declared_external_scope IN ('global','document') AND ((declared_external_scope='global' AND declared_external_language IS NULL AND declared_external_path IS NULL) OR (declared_external_scope='document' AND declared_external_language IS NOT NULL AND declared_external_path IS NOT NULL)))),PRIMARY KEY(payload_id,reference_id),FOREIGN KEY(payload_id,provenance_ordinal) REFERENCES semantic_provenance(payload_id,ordinal));
CREATE INDEX semantic_references_owner ON semantic_references(payload_id,owner_id);
CREATE TABLE semantic_reference_roles(payload_id INTEGER NOT NULL,reference_id BLOB NOT NULL,ordinal INTEGER NOT NULL,role TEXT NOT NULL,PRIMARY KEY(payload_id,reference_id,ordinal),UNIQUE(payload_id,reference_id,role),FOREIGN KEY(payload_id,reference_id) REFERENCES semantic_references(payload_id,reference_id)) WITHOUT ROWID;
CREATE TABLE semantic_reference_candidates(payload_id INTEGER NOT NULL,reference_id BLOB NOT NULL,ordinal INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('internal','external')),internal_syntax_id BLOB,internal_language TEXT,internal_path TEXT,internal_native_revision_id TEXT,external_scheme TEXT,external_symbol TEXT,external_scope TEXT,external_language TEXT,external_path TEXT,CHECK((kind='internal' AND length(internal_syntax_id)=16 AND internal_language IS NOT NULL AND internal_path IS NOT NULL AND external_scheme IS NULL AND external_symbol IS NULL AND external_scope IS NULL AND external_language IS NULL AND external_path IS NULL) OR (kind='external' AND internal_syntax_id IS NULL AND internal_language IS NULL AND internal_path IS NULL AND internal_native_revision_id IS NULL AND external_scheme IS NOT NULL AND external_symbol IS NOT NULL AND external_scope IN ('global','document') AND ((external_scope='global' AND external_language IS NULL AND external_path IS NULL) OR (external_scope='document' AND external_language IS NOT NULL AND external_path IS NOT NULL)))),PRIMARY KEY(payload_id,reference_id,ordinal),FOREIGN KEY(payload_id,reference_id) REFERENCES semantic_references(payload_id,reference_id));
CREATE TABLE semantic_call_bindings(binding_id INTEGER PRIMARY KEY,payload_id INTEGER NOT NULL,ordinal INTEGER NOT NULL,call_id BLOB CHECK(call_id IS NULL OR length(call_id)=16),join_document_language TEXT NOT NULL,join_document_path TEXT NOT NULL,join_native_revision_id TEXT,join_content_hash BLOB NOT NULL CHECK(length(join_content_hash)=32),join_start INTEGER NOT NULL,join_end INTEGER NOT NULL,join_kind TEXT NOT NULL CHECK(join_kind IN ('callee','invocation')),join_status TEXT NOT NULL,join_diagnostic TEXT,resolution TEXT NOT NULL,declared_kind TEXT CHECK(declared_kind IS NULL OR declared_kind IN ('internal','external')),declared_internal_syntax_id BLOB,declared_internal_language TEXT,declared_internal_path TEXT,declared_internal_native_revision_id TEXT,declared_external_scheme TEXT,declared_external_symbol TEXT,declared_external_scope TEXT,declared_external_language TEXT,declared_external_path TEXT,dispatch TEXT NOT NULL,possible_dispatch_complete INTEGER NOT NULL CHECK(possible_dispatch_complete=0),stale_target INTEGER CHECK(stale_target IS NULL OR stale_target=0),provenance_ordinal INTEGER NOT NULL,capture_bound INTEGER NOT NULL DEFAULT 0 CHECK(capture_bound=0 OR (capture_bound=1 AND dispatch='direct' AND declared_kind='internal')),CHECK((declared_kind IS NULL AND declared_internal_syntax_id IS NULL AND declared_internal_language IS NULL AND declared_internal_path IS NULL AND declared_internal_native_revision_id IS NULL AND declared_external_scheme IS NULL AND declared_external_symbol IS NULL AND declared_external_scope IS NULL AND declared_external_language IS NULL AND declared_external_path IS NULL) OR (declared_kind IS NOT NULL AND declared_kind='internal' AND length(declared_internal_syntax_id)=16 AND declared_internal_language IS NOT NULL AND declared_internal_path IS NOT NULL AND declared_external_scheme IS NULL AND declared_external_symbol IS NULL AND declared_external_scope IS NULL AND declared_external_language IS NULL AND declared_external_path IS NULL) OR (declared_kind IS NOT NULL AND declared_kind='external' AND declared_internal_syntax_id IS NULL AND declared_internal_language IS NULL AND declared_internal_path IS NULL AND declared_internal_native_revision_id IS NULL AND declared_external_scheme IS NOT NULL AND declared_external_symbol IS NOT NULL AND declared_external_scope IN ('global','document') AND ((declared_external_scope='global' AND declared_external_language IS NULL AND declared_external_path IS NULL) OR (declared_external_scope='document' AND declared_external_language IS NOT NULL AND declared_external_path IS NOT NULL)))),UNIQUE(payload_id,ordinal),FOREIGN KEY(payload_id,provenance_ordinal) REFERENCES semantic_provenance(payload_id,ordinal));
CREATE INDEX semantic_call_bindings_call ON semantic_call_bindings(payload_id,call_id);
CREATE TABLE semantic_call_candidates(binding_id INTEGER NOT NULL REFERENCES semantic_call_bindings(binding_id),ordinal INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('internal','external')),internal_syntax_id BLOB,internal_language TEXT,internal_path TEXT,internal_native_revision_id TEXT,external_scheme TEXT,external_symbol TEXT,external_scope TEXT,external_language TEXT,external_path TEXT,CHECK((kind='internal' AND length(internal_syntax_id)=16 AND internal_language IS NOT NULL AND internal_path IS NOT NULL AND external_scheme IS NULL AND external_symbol IS NULL AND external_scope IS NULL AND external_language IS NULL AND external_path IS NULL) OR (kind='external' AND internal_syntax_id IS NULL AND internal_language IS NULL AND internal_path IS NULL AND internal_native_revision_id IS NULL AND external_scheme IS NOT NULL AND external_symbol IS NOT NULL AND external_scope IN ('global','document') AND ((external_scope='global' AND external_language IS NULL AND external_path IS NULL) OR (external_scope='document' AND external_language IS NOT NULL AND external_path IS NOT NULL)))),PRIMARY KEY(binding_id,ordinal));
CREATE TABLE semantic_call_possible_dispatch(binding_id INTEGER NOT NULL REFERENCES semantic_call_bindings(binding_id),ordinal INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('internal','external')),internal_syntax_id BLOB,internal_language TEXT,internal_path TEXT,internal_native_revision_id TEXT,external_scheme TEXT,external_symbol TEXT,external_scope TEXT,external_language TEXT,external_path TEXT,CHECK((kind='internal' AND length(internal_syntax_id)=16 AND internal_language IS NOT NULL AND internal_path IS NOT NULL AND external_scheme IS NULL AND external_symbol IS NULL AND external_scope IS NULL AND external_language IS NULL AND external_path IS NULL) OR (kind='external' AND internal_syntax_id IS NULL AND internal_language IS NULL AND internal_path IS NULL AND internal_native_revision_id IS NULL AND external_scheme IS NOT NULL AND external_symbol IS NOT NULL AND external_scope IN ('global','document') AND ((external_scope='global' AND external_language IS NULL AND external_path IS NULL) OR (external_scope='document' AND external_language IS NOT NULL AND external_path IS NOT NULL)))),PRIMARY KEY(binding_id,ordinal));
CREATE TABLE semantic_call_join_candidates(binding_id INTEGER NOT NULL REFERENCES semantic_call_bindings(binding_id),ordinal INTEGER NOT NULL,candidate_id BLOB NOT NULL CHECK(length(candidate_id)=16),PRIMARY KEY(binding_id,ordinal),UNIQUE(binding_id,candidate_id)) WITHOUT ROWID;
CREATE TABLE semantic_type_relationships(relationship_id INTEGER PRIMARY KEY,payload_id INTEGER NOT NULL,ordinal INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('extends','implements','overrides')),source_kind TEXT NOT NULL CHECK(source_kind IN ('internal','external')),source_internal_syntax_id BLOB,source_internal_language TEXT,source_internal_path TEXT,source_internal_native_revision_id TEXT,source_external_scheme TEXT,source_external_symbol TEXT,source_external_scope TEXT,source_external_language TEXT,source_external_path TEXT,target_kind TEXT NOT NULL CHECK(target_kind IN ('internal','external')),target_internal_syntax_id BLOB,target_internal_language TEXT,target_internal_path TEXT,target_internal_native_revision_id TEXT,target_external_scheme TEXT,target_external_symbol TEXT,target_external_scope TEXT,target_external_language TEXT,target_external_path TEXT,provenance_ordinal INTEGER NOT NULL,CHECK((source_kind='internal' AND length(source_internal_syntax_id)=16 AND source_internal_language IS NOT NULL AND source_internal_path IS NOT NULL AND source_external_scheme IS NULL AND source_external_symbol IS NULL AND source_external_scope IS NULL AND source_external_language IS NULL AND source_external_path IS NULL) OR (source_kind='external' AND source_internal_syntax_id IS NULL AND source_internal_language IS NULL AND source_internal_path IS NULL AND source_internal_native_revision_id IS NULL AND source_external_scheme IS NOT NULL AND source_external_symbol IS NOT NULL AND source_external_scope IN ('global','document') AND ((source_external_scope='global' AND source_external_language IS NULL AND source_external_path IS NULL) OR (source_external_scope='document' AND source_external_language IS NOT NULL AND source_external_path IS NOT NULL)))),CHECK((target_kind='internal' AND length(target_internal_syntax_id)=16 AND target_internal_language IS NOT NULL AND target_internal_path IS NOT NULL AND target_external_scheme IS NULL AND target_external_symbol IS NULL AND target_external_scope IS NULL AND target_external_language IS NULL AND target_external_path IS NULL) OR (target_kind='external' AND target_internal_syntax_id IS NULL AND target_internal_language IS NULL AND target_internal_path IS NULL AND target_internal_native_revision_id IS NULL AND target_external_scheme IS NOT NULL AND target_external_symbol IS NOT NULL AND target_external_scope IN ('global','document') AND ((target_external_scope='global' AND target_external_language IS NULL AND target_external_path IS NULL) OR (target_external_scope='document' AND target_external_language IS NOT NULL AND target_external_path IS NOT NULL)))),UNIQUE(payload_id,ordinal),FOREIGN KEY(payload_id,provenance_ordinal) REFERENCES semantic_provenance(payload_id,ordinal));
CREATE INDEX semantic_type_relationships_source ON semantic_type_relationships(payload_id,source_internal_syntax_id);
CREATE TABLE semantic_projection_origins(revision_id TEXT NOT NULL REFERENCES native_revisions(id),producer_id TEXT NOT NULL,basis_pin TEXT NOT NULL REFERENCES native_revisions(id),PRIMARY KEY(revision_id,producer_id));
CREATE INDEX semantic_projection_basis ON semantic_projection_origins(basis_pin,revision_id);
CREATE TABLE semantic_projection_documents(revision_id TEXT NOT NULL,producer_id TEXT NOT NULL,language TEXT NOT NULL,path TEXT NOT NULL,pending INTEGER NOT NULL CHECK(pending IN (0,1)),PRIMARY KEY(revision_id,producer_id,language,path),FOREIGN KEY(revision_id,producer_id) REFERENCES semantic_projection_origins(revision_id,producer_id));
CREATE TABLE semantic_pending_target(singleton INTEGER PRIMARY KEY CHECK(singleton=1),revision_id TEXT NOT NULL REFERENCES native_revisions(id),native_revision_id TEXT NOT NULL,root_id TEXT NOT NULL);
CREATE TABLE semantic_pending_selections(revision_id TEXT NOT NULL REFERENCES native_revisions(id),producer_id TEXT NOT NULL,batch_id INTEGER NOT NULL REFERENCES semantic_raw_batches(batch_id),captured_pin TEXT NOT NULL REFERENCES native_revisions(id),basis_pin TEXT NOT NULL REFERENCES native_revisions(id),base_batch_id INTEGER REFERENCES semantic_raw_batches(batch_id),base_captured_pin TEXT REFERENCES native_revisions(id),CHECK((base_batch_id IS NULL)=(base_captured_pin IS NULL)),PRIMARY KEY(revision_id,producer_id));
CREATE TABLE semantic_catchup_commits(revision_id TEXT PRIMARY KEY REFERENCES native_revisions(id),target_revision_id TEXT NOT NULL REFERENCES native_revisions(id));
CREATE TABLE semantic_projection_dependencies(payload_id INTEGER NOT NULL REFERENCES semantic_payloads(payload_id),language TEXT NOT NULL,path TEXT NOT NULL,term TEXT,captured_hash TEXT CHECK(captured_hash IS NULL OR length(captured_hash)=64),PRIMARY KEY(payload_id,language,path));
CREATE INDEX semantic_projection_reverse ON semantic_projection_dependencies(language,path,payload_id);
CREATE TABLE semantic_projection_dependency_targets(payload_id INTEGER NOT NULL REFERENCES semantic_payloads(payload_id),language TEXT NOT NULL,path TEXT NOT NULL,syntax_id BLOB NOT NULL,flags INTEGER NOT NULL CHECK(flags BETWEEN 0 AND 3),PRIMARY KEY(payload_id,language,path,syntax_id)) WITHOUT ROWID;
CREATE TABLE semantic_projection_contexts(payload_id INTEGER PRIMARY KEY REFERENCES semantic_payloads(payload_id));
CREATE TABLE semantic_projection_lookup_dependencies(payload_id INTEGER NOT NULL REFERENCES semantic_payloads(payload_id),lookup_key TEXT NOT NULL,PRIMARY KEY(payload_id,lookup_key));
CREATE TABLE semantic_release_candidate_payloads(revision_id TEXT NOT NULL REFERENCES native_revisions(id) DEFERRABLE INITIALLY DEFERRED,payload_id INTEGER NOT NULL REFERENCES semantic_payloads(payload_id) DEFERRABLE INITIALLY DEFERRED,PRIMARY KEY(revision_id,payload_id));

"#;
/// A normal connection keeps the verified index use lock until SQLite closes.
pub(crate) struct IndexConnection {
    db: ProtectedSqliteConnection,
    _use_guard: topology::UseGuard,
}
impl IndexConnection {
    /// The (device, inode) this connection's SQLite file was verified to be at open.
    fn file_id(&self) -> (u64, u64) {
        (self.db.key.1, self.db.key.2)
    }
}
impl Deref for IndexConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db
    }
}
impl DerefMut for IndexConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.db
    }
}
// Only the live variant owns a new shared-use guard. The stage variant keeps
// the caller's verified exclusive leader guard alive across its transaction.
/// Page cache for a publication's connection, in KiB (256 MiB).
const PUBLICATION_CACHE_KIB: i64 = 256 * 1024;

enum PublicationConnection {
    Live(IndexConnection),
    Stage(ProtectedSqliteConnection),
}
impl Deref for PublicationConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self {
            Self::Live(db) => &db.db,
            Self::Stage(db) => db,
        }
    }
}
impl DerefMut for PublicationConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        match self {
            Self::Live(db) => &mut db.db,
            Self::Stage(db) => db,
        }
    }
}

/// How often this thread computed each per-snapshot or per-file selected value.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SelectedReadCounts {
    producer_hashes: usize,
    source_reads: usize,
    document_reads: usize,
}
#[cfg(test)]
thread_local! {
    static SELECTED_READ_COUNTS: std::cell::Cell<SelectedReadCounts> =
        std::cell::Cell::new(SelectedReadCounts::default());
}
#[cfg(test)]
fn count_selected_read(update: impl FnOnce(&mut SelectedReadCounts)) {
    SELECTED_READ_COUNTS.with(|counts| {
        let mut value = counts.get();
        update(&mut value);
        counts.set(value);
    });
}
#[cfg(test)]
fn take_selected_read_counts() -> SelectedReadCounts {
    SELECTED_READ_COUNTS.with(|counts| counts.take())
}

/// One selected document's manifest row, after its SQL row and byte budgets
/// passed and before the rows they bound are read.
pub(crate) struct SelectedHeader {
    path: String,
    language: String,
    hash: String,
    bytes: i64,
    scope: V8NativeScope,
    /// The source, native and class ancillary rows, graph rows and F this
    /// document's rows hold, in stored bytes, as its budgets measured them.
    stored_bytes: u64,
    /// The part of `stored_bytes` an Architecture Read A decodes: the source and the
    /// declaration, call and control-region rows (owner ruling 2026-11-26, #1321).
    read_a_bytes: u64,
}

/// One selected document's stored source and native rows,
/// read from one snapshot. The indexer validated them before publishing, so
/// reads trust them (owner ruling 2026-10-23, #261).
pub(crate) struct FetchedDocument {
    pub(crate) file: SourceFile,
    pub(crate) declarations: Vec<crate::native_records::Declaration>,
    pub(crate) calls: Vec<crate::native_records::Call>,
    pub(crate) regions: Vec<crate::native_records::ControlRegion>,
    pub(crate) stored_bytes: u64,
}

/// Header of a retained native revision: everything but the document inventory.
pub struct NativeHeader {
    pub source_set: crate::native_records::SourceSet,
    pub revision: crate::native_records::Revision,
    pub producer: crate::native_records::Producer,
}

/// One retained native document: its exact source bytes and measured native rows.
pub struct NativeDocumentRows {
    pub source: Vec<u8>,
    pub coverage: crate::native_records::Coverage,
    pub provenance: crate::native_records::Provenance,
    pub declarations: Vec<crate::native_records::Declaration>,
    pub calls: Vec<crate::native_records::Call>,
    pub control_regions: Vec<crate::native_records::ControlRegion>,
    pub references: Vec<crate::native_records::Reference>,
    pub capability_report: crate::native_records::CapabilityReport,
    pub search_cards: Vec<crate::search_card_records::CapturedCard>,
}

#[derive(Default)]
pub(crate) struct CanonicalInventoryCursor {
    language: usize,
    after_path: String,
}

/// Reads one retained native revision inside a single read transaction, one document at a time.
pub struct NativeReader<'a> {
    store: &'a Store,
    db: &'a Connection,
    selected: &'a ReadRevision,
}

impl NativeReader<'_> {
    pub(crate) fn pin(&self) -> IndexPin {
        self.selected.pin
    }

    pub(crate) fn reuse_project_roots(
        &self,
        descriptor: &crate::batch_descriptor::Descriptor,
    ) -> Result<Vec<String>> {
        let workspace_uri = crate::scip_vocab::file_uri(&self.store.identity.root)?;
        Ok(descriptor.reuse_project_roots(&workspace_uri, &self.store.identity.root_key))
    }

    #[cfg(feature = "test-support")]
    pub fn cache_size_kib(&self) -> Result<i64> {
        let pages: i64 = self
            .db
            .pragma_query_value(None, "cache_size", |r| r.get(0))?;
        Ok(-pages)
    }

    pub fn header(&self) -> Result<NativeHeader> {
        Store::read_native_header(self.db, self.selected)
    }

    /// The original canonical toolchain, config and dependency root inputs
    /// retained with the selected revision.
    pub fn retained_components(
        &self,
    ) -> Result<(
        serde_json::Value,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    )> {
        self.store
            .retained_native_components_from_db(self.db, self.selected)
    }

    /// The retained source bytes of one inventory entry, checked against its identity.
    pub fn source_bytes(&self, document: &crate::native_records::Document) -> Result<Vec<u8>> {
        self.store
            .read_native_source(self.db, self.selected, document)
    }

    pub fn document(
        &self,
        document: &crate::native_records::Document,
    ) -> Result<NativeDocumentRows> {
        self.store
            .read_native_document(self.db, self.selected, document)
    }

    /// Native rows for staged joins, retaining the general reader's integrity checks. A join
    /// never reads control regions or search cards, so they are not loaded (left empty).
    pub(crate) fn join_document(
        &self,
        document: &crate::native_records::Document,
    ) -> Result<NativeDocumentRows> {
        self.store
            .read_native_document_rows(self.db, self.selected, document, false)
    }

    /// Logical peak estimate for native document loading, before owning its row bodies.
    pub(crate) fn document_reservation_bytes(
        &self,
        document: &crate::native_records::Document,
    ) -> Result<u64> {
        native_join_budget::document_bytes(self.db, self.selected, document)
    }

    /// Resume canonical language/path order without retaining a read snapshot.
    pub(crate) fn canonical_inventory_page(
        &self,
        cursor: &mut CanonicalInventoryCursor,
        limit: usize,
    ) -> Result<Vec<crate::native_records::Document>> {
        ensure!(limit > 0, "inventory page limit must be positive");
        let header = self.header()?;
        let mut documents = Vec::new();
        let mut statement = self.db.prepare(
            "SELECT d.path,v.content_hash,v.byte_length
             FROM revision_documents d JOIN document_versions v ON v.vid=d.vid
             WHERE d.revision_id=?1 AND d.language=?2 AND d.path>?3
             ORDER BY d.path LIMIT ?4",
        )?;
        while documents.len() < limit {
            let Some(language) = header.source_set.languages.get(cursor.language) else {
                break;
            };
            let remaining = limit - documents.len();
            let rows = statement
                .query_map(
                    params![
                        self.selected.key,
                        language,
                        cursor.after_path,
                        i64::try_from(remaining)?
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let exhausted = rows.len() < remaining;
            for (path, content_hash, byte_length) in rows {
                cursor.after_path.clone_from(&path);
                documents.push(crate::native_records::Document {
                    key: crate::native_records::DocumentKey {
                        source_set_id: header.source_set.id.clone(),
                        language: language.clone(),
                        path,
                    },
                    revision_id: header.revision.id.clone(),
                    content_hash,
                    byte_length: usize::try_from(byte_length)?,
                });
            }
            if exhausted {
                cursor.language += 1;
                cursor.after_path.clear();
            }
        }
        Ok(documents)
    }

    /// Streams the stored source inventory through SQLite incremental blob I/O and a 1 MiB
    /// buffer, yielding one entry at a time. The array is never held whole.
    pub fn inventory(&self) -> Result<InventoryStream<'_>> {
        let rowid: i64 = self.db.query_row(
            "SELECT rowid FROM native_revisions WHERE id=?1",
            [&self.selected.key],
            |row| row.get(0),
        )?;
        let blob = self.db.blob_open(
            rusqlite::MAIN_DB,
            "native_revisions",
            "source_inventory",
            rowid,
            true,
        )?;
        Ok(InventoryStream {
            reader: std::io::BufReader::with_capacity(1 << 20, blob),
            state: InventoryState::Start,
        })
    }
}

enum InventoryState {
    Start,
    Elements,
    Done,
}

/// Pull parser over the stored `[Document, ...]` array.
pub struct InventoryStream<'a> {
    reader: std::io::BufReader<rusqlite::blob::Blob<'a>>,
    state: InventoryState,
}

impl InventoryStream<'_> {
    fn corrupt<T>() -> Result<T> {
        Err(SelectedIntegrity("incompatible_index: corrupt retained native manifest".into()).into())
    }

    /// Next non-whitespace byte, consumed.
    fn token(&mut self) -> Result<Option<u8>> {
        use std::io::BufRead;
        loop {
            let buffer = self.reader.fill_buf()?;
            let Some(&byte) = buffer.first() else {
                return Ok(None);
            };
            self.reader.consume(1);
            if !byte.is_ascii_whitespace() {
                return Ok(Some(byte));
            }
        }
    }

    pub fn next_document(&mut self) -> Result<Option<crate::native_records::Document>> {
        loop {
            match self.state {
                InventoryState::Done => return Ok(None),
                InventoryState::Start => {
                    if self.token()? != Some(b'[') {
                        return Self::corrupt();
                    }
                    match self.peek()? {
                        Some(b']') => {
                            self.token()?;
                            self.state = InventoryState::Done;
                        }
                        _ => self.state = InventoryState::Elements,
                    }
                }
                InventoryState::Elements => {
                    let mut elements = serde_json::Deserializer::from_reader(&mut self.reader);
                    let document = match serde::Deserialize::deserialize(&mut elements) {
                        Ok(document) => document,
                        Err(_) => return Self::corrupt(),
                    };
                    match self.token()? {
                        Some(b',') => {}
                        Some(b']') => self.state = InventoryState::Done,
                        _ => return Self::corrupt(),
                    }
                    return Ok(Some(document));
                }
            }
        }
    }

    fn peek(&mut self) -> Result<Option<u8>> {
        use std::io::BufRead;
        loop {
            let buffer = self.reader.fill_buf()?;
            let Some(&byte) = buffer.first() else {
                return Ok(None);
            };
            if !byte.is_ascii_whitespace() {
                return Ok(Some(byte));
            }
            self.reader.consume(1);
        }
    }
}

/// One selected document's source and native rows with the graph projected
/// from them once.
pub(crate) struct SelectedDocument {
    pub(crate) file: SourceFile,
    pub(crate) nodes: Vec<Symbol>,
    pub(crate) graph_calls: Vec<CallSite>,
    graph_regions: Vec<ControlRegion>,
}

/// Immutable revision chosen inside an admitted read transaction. This is not
/// a surrogate for control metadata: status, root and schema remain live-only.
pub(crate) struct ReadRevision {
    pub(crate) pin: IndexPin,
    pub(crate) key: String,
    /// Header rows of this immutable selected revision, read once per snapshot
    /// and shared by every document read in it.
    headers: Arc<SelectedHeaders>,
}
#[derive(Default)]
struct SelectedHeaders {
    producer_hash: OnceLock<String>,
}
impl ReadRevision {
    fn new(pin: IndexPin, key: String) -> Self {
        Self {
            pin,
            key,
            headers: Arc::default(),
        }
    }
    /// [`Self::new`] for the query-layer tests that read through a selected revision.
    #[cfg(test)]
    pub(crate) fn for_tests(pin: IndexPin, key: String) -> Self {
        Self::new(pin, key)
    }
    /// `selected_producer_hash`, computed once for this selected revision.
    /// A failure is not memoized: it fails the read and is recomputed if retried.
    fn producer_hash(&self, db: &Connection) -> Result<String> {
        if let Some(hash) = self.headers.producer_hash.get() {
            return Ok(hash.clone());
        }
        let hash = selected_producer_hash(db, self)?;
        Ok(self.headers.producer_hash.get_or_init(|| hash).clone())
    }
    fn current(db: &Connection) -> Result<Self> {
        let (generation, revision): (String, i64) = db.query_row(
            "SELECT index_generation,index_revision FROM index_metadata WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let pin: IndexPin = serde_json::from_value(
            serde_json::json!({"indexGeneration": generation, "indexRevision": revision}),
        )
        .context(SelectedIntegrity(
            "incompatible_index: stored pin decode failed".into(),
        ))?;
        Ok(Self::new(
            pin,
            format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision),
        ))
    }
}

/// One coherent native read snapshot retained until its owned result passes T03.
pub struct EvidenceResponse {
    pub(crate) store: Store,
    pub(crate) db: IndexConnection,
    fence: ReadFence,
    optional_recovery: OptionalRecovery,
    stable_lookup_keys: std::cell::RefCell<
        BTreeMap<crate::native_records::DocumentKey, Arc<BTreeMap<String, String>>>,
    >,
    /// Runtime labels for automatic producer re-runs (#660); empty unless the daemon sets them.
    auto_run: AutoRunLabels,
}
/// Optional evidence cannot invalidate the required answer already being read.
/// Publish its repair request after that answer's fence, or on an early exit.
struct OptionalRecovery {
    store: Store,
    disposition: std::cell::Cell<Option<RecoveryDisposition>>,
}
impl OptionalRecovery {
    fn new(store: &Store) -> Self {
        Self {
            store: store.clone(),
            disposition: std::cell::Cell::new(None),
        }
    }
    fn record(&self, error: anyhow::Error) {
        let disposition = match recovery_class(&error) {
            RecoveryClass::Rebuild if error.is::<NativeProducerIncompatible>() => {
                RecoveryDisposition::UpgradePending
            }
            RecoveryClass::Rebuild => RecoveryDisposition::Rebuild,
            RecoveryClass::RecreatePending => RecoveryDisposition::RecreatePending,
            RecoveryClass::Hard => return,
        };
        self.disposition
            .set(Some(self.disposition.get().map_or(disposition, |old| {
                if old as u8 > disposition as u8 {
                    old
                } else {
                    disposition
                }
            })));
    }
    fn publish(&self) {
        if let Some(disposition) = self.disposition.take() {
            self.store.mark_recovery(disposition);
        }
    }
}
impl Drop for OptionalRecovery {
    fn drop(&mut self) {
        self.publish();
    }
}
/// A response owns one validated SQLite snapshot until its root and selected
/// revision have been fenced at finish.
struct ReadFence(IndexPin);
impl ReadFence {
    fn verify(&self, store: &Store, db: Option<&Connection>) -> Result<()> {
        store.identity.verify()?;
        if let Some(db) = db {
            // Every read of a response shares one SQLite read transaction, so
            // the pin is the only state that can move underneath it. The
            // admitted head was fully validated once, at admission; the fence
            // does not repeat that validation (owner-accepted relaxation under
            // #261: reads trust what the indexer published).
            ensure!(
                ReadRevision::current(db)?.pin == self.0,
                "index_not_ready: selected snapshot changed"
            );
        }
        store.identity.verify()
    }
}
type TreeOverlays = Vec<(usize, String, usize)>;

impl EvidenceResponse {
    /// The head this admitted read's snapshot has a semantic catch-up queued for, if any. It
    /// reads the response's own snapshot, so no second snapshot opens while this one is held
    /// (#1313 T10b review).
    pub(crate) fn pending_semantic_target_pin(&self) -> Result<Option<IndexPin>> {
        Ok(
            native_first::pending_target_of(&self.db, &self.store.identity.root_key)?
                .map(|target| target.pin),
        )
    }

    /// Carry the runtime automatic re-run labels into `mcp_language_tiers` (#660).
    pub fn with_auto_run_labels(mut self, labels: AutoRunLabels) -> Self {
        self.auto_run = labels;
        self
    }

    /// The runtime automatic re-run labels, for the reads that word a language's note (#1255).
    pub(crate) fn auto_run_labels(&self) -> &AutoRunLabels {
        &self.auto_run
    }

    /// Read each selected native document once; never reopen source from the checkout.
    pub(crate) fn architecture_snapshot(
        &self,
        pin: Option<IndexPin>,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<crate::architecture_inputs::Snapshot> {
        self.architecture_snapshot_regions(pin, check, &|_, _| {})
            .map(|(snapshot, _)| snapshot)
    }

    /// The snapshot and each document's control regions, in snapshot order: read A, then
    /// read B, in this one transaction.
    pub(crate) fn architecture_snapshot_regions(
        &self,
        pin: Option<IndexPin>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &dyn Fn(usize, usize),
    ) -> Result<(
        crate::architecture_inputs::Snapshot,
        Vec<Vec<crate::native_records::ControlRegion>>,
    )> {
        let (mut snapshot, regions) = self.architecture_native_regions(pin, check, progress)?;
        self.architecture_semantic_rows(&mut snapshot, check)?;
        Ok((snapshot, regions))
    }

    /// Read B of an Architecture build (#1301): the semantic rows of `snapshot`'s documents at
    /// its pin. Every revision's rows are its own, so this may run in a later transaction than
    /// the read that returned `snapshot`, and reads the same rows.
    pub(crate) fn architecture_semantic_rows(
        &self,
        snapshot: &mut crate::architecture_inputs::Snapshot,
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        let selected = self.selected(Some(snapshot.pin))?;
        semantic_display::architecture_semantic(
            &self.db,
            &selected.key,
            &mut snapshot.documents,
            check,
        )?;
        check()
    }

    pub(crate) fn architecture_semantic_for_sources(
        &self,
        snapshot: &mut crate::architecture_inputs::Snapshot,
        sources: semantic_display::ArchitectureSemanticSources,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<ArchitectureSemanticCounts> {
        let selected = self.selected(Some(snapshot.pin))?;
        let counts = semantic_display::architecture_semantic_for_sources(
            &self.db,
            &selected.key,
            &mut snapshot.documents,
            sources,
            check,
            semantic_display::architecture_metadata_limit(),
        )?;
        check()?;
        Ok(counts)
    }

    /// Read A and its Architecture-only sidecar under this same admitted revision.
    #[cfg(feature = "test-support")]
    pub(crate) fn architecture_read_a_fingerprinted(
        &self,
        pin: Option<IndexPin>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &dyn Fn(usize, usize),
    ) -> Result<(
        crate::architecture_inputs::Snapshot,
        Vec<Vec<crate::native_records::ControlRegion>>,
        ArchitectureFingerprints,
    )> {
        let (snapshot, regions, fingerprints, _) =
            self.architecture_read_a_kept(pin, None, check, progress)?;
        Ok((snapshot, regions, fingerprints))
    }

    /// Read A with the documents an earlier Read A kept (#1315): a kept document whose
    /// stored identity is unchanged is not read again. Its rows are rebased to this
    /// revision's native revision, so the snapshot equals the one a full Read A returns.
    pub(crate) fn architecture_read_a_kept(
        &self,
        pin: Option<IndexPin>,
        mut kept: Option<&mut KeptNative>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &dyn Fn(usize, usize),
    ) -> Result<ReadA> {
        let NativeRead {
            mut snapshot,
            regions,
            tables,
        } = self.architecture_native_read(pin, kept.as_deref_mut(), check, progress)?;
        match self.architecture_fingerprints(&mut snapshot, &tables, check) {
            Ok(fingerprints) => Ok((snapshot, regions, fingerprints, tables)),
            Err(error) => {
                // The kept documents were taken: a Read A that stops or fails after that hands
                // back every document it holds, as a dropped input does (#1315).
                if let Some(kept) = kept
                    && let Some(back) = KeptNative::of(
                        snapshot.pin.index_generation,
                        std::mem::take(&mut snapshot.documents),
                        regions,
                        tables,
                        kept.packed,
                    )
                {
                    *kept = back;
                }
                Err(error)
            }
        }
    }

    /// Read A's Architecture-only sidecar for `snapshot`'s documents, which it gives their
    /// Read A semantic state.
    fn architecture_fingerprints(
        &self,
        snapshot: &mut crate::architecture_inputs::Snapshot,
        tables: &[NativeTable],
        check: &mut (impl FnMut() -> Result<()> + Send),
    ) -> Result<ArchitectureFingerprints> {
        let key = semantic_pin_key(snapshot.pin);
        let defaults = semantic_display::default_producers(&self.db, &key)?;
        let (producers, selections) =
            native_first::architecture_inventory_fingerprints(&self.db, &key)?;
        // The same row Read B's payload projection mints rejoined provenance IDs from.
        let native_revision: String = self.db.query_row(
            "SELECT native_revision_id FROM native_revisions WHERE id=?1",
            [&key],
            |row| row.get(0),
        )?;
        // Every producer that projects at this pin: a projected source reads its endpoints'
        // eligibility under its own producer, whatever theirs is (#934, #1310).
        let projecting: Vec<String> = self
            .db
            .prepare_cached(
                "SELECT producer_id FROM semantic_projection_origins WHERE revision_id=?1 ORDER BY producer_id",
            )?
            .query_map([&key], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut documents = BTreeMap::new();
        let mut semantic_states = BTreeMap::new();
        for (document, table) in snapshot.documents.iter_mut().zip(tables) {
            check()?;
            // Native read above already applied selected-header, graph and class validation,
            // and its listing carried each document's fingerprint.
            let native = table.fingerprint.clone();
            let (semantic, state) = semantic_display::architecture_document_fingerprint(
                &self.db,
                snapshot.pin,
                &defaults,
                &document.key,
            )?;
            let pending = state
                .projection
                .as_ref()
                .is_some_and(|projection| projection.semantic_status.is_pending());
            document.semantic.producer_id = state.default_producer.clone();
            document.semantic.projection = state.projection.clone();
            document.semantic.boundary = pending;
            document.semantic.reading =
                crate::architecture_inputs::SemanticReading::of(&state, &native_revision);
            if !pending {
                document.semantic.coverage_state =
                    state.tuple.as_ref().map(|tuple| tuple.state.clone());
                document.semantic.complete = state.projection.is_none()
                    && state
                        .tuple
                        .as_ref()
                        .is_some_and(|tuple| tuple.selected && tuple.state == "complete");
            }
            documents.insert(
                document.key.clone(),
                DocumentFingerprint {
                    native,
                    semantic,
                    projected: state.projection.is_some(),
                    producer_projections: projecting
                        .iter()
                        .map(|producer| {
                            Ok((
                                producer.clone(),
                                crate::architecture_identity::producer_projection_digest(
                                    native_first::semantic_projection_for(
                                        &self.db,
                                        snapshot.pin,
                                        producer,
                                        &document.key.language,
                                        &document.key.path,
                                    )?
                                    .as_ref(),
                                ),
                            ))
                        })
                        .collect::<Result<_>>()?,
                    sids: crate::architecture_identity::sid_digest(
                        document
                            .declarations
                            .iter()
                            .map(|declaration| declaration.syntax_id.as_str()),
                    ),
                },
            );
            semantic_states.insert(document.key.clone(), state);
        }
        check()?;
        Ok(ArchitectureFingerprints {
            documents,
            semantic_states,
            producers,
            selections,
            native_revision,
        })
    }

    /// Read A of an Architecture build (#1301): each selected native document once with its
    /// control regions, the retained manifests and the root TypeScript config. Documents have
    /// no semantic rows yet; [`Self::architecture_semantic_rows`] adds them.
    pub(crate) fn architecture_native_regions(
        &self,
        pin: Option<IndexPin>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &dyn Fn(usize, usize),
    ) -> Result<(
        crate::architecture_inputs::Snapshot,
        Vec<Vec<crate::native_records::ControlRegion>>,
    )> {
        let NativeRead {
            snapshot, regions, ..
        } = self.architecture_native_read(pin, None, check, progress)?;
        Ok((snapshot, regions))
    }

    /// Read A's native documents. A document `kept` holds with the same stored identity is
    /// taken from it instead of read (#1315); it is drained only once the whole read succeeds.
    fn architecture_native_read(
        &self,
        pin: Option<IndexPin>,
        mut kept: Option<&mut KeptNative>,
        check: &mut (impl FnMut() -> Result<()> + Send),
        progress: &dyn Fn(usize, usize),
    ) -> Result<NativeRead> {
        use crate::native_records::DocumentKey;
        check()?;
        let selected = self.selected(pin)?;
        let total = self.db.query_row(
            "SELECT count(*) FROM revision_documents WHERE revision_id=?1",
            [&selected.key],
            |row| row.get::<_, i64>(0),
        )? as usize;
        // The left joins keep every inventory row: a document whose stored identity is
        // incomplete is read, and fails, as before.
        let mut statement = self.db.prepare(
            "SELECT r.source_set_id,m.language,m.path,m.coverage_diagnostic,
               d.id,g.graph_hash,c.content_hash,d.producer_id,
               m.coverage_requested,m.coverage_selected,m.coverage_state
             FROM revision_documents m
             JOIN native_revisions r ON r.id=m.revision_id
             LEFT JOIN document_versions d ON d.vid=m.vid AND d.language=m.language AND d.path=m.path
             LEFT JOIN graph_projections g ON g.gid=m.gid AND g.vid=d.vid AND g.language=d.language
             LEFT JOIN class_projections c ON c.cid=m.cid AND c.gid=g.gid
             WHERE m.revision_id=?1 ORDER BY r.source_set_id,m.language,m.path",
        )?;
        let native_revision: String = self.db.query_row(
            "SELECT native_revision_id FROM native_revisions WHERE id=?1",
            [&selected.key],
            |row| row.get(0),
        )?;
        if kept
            .as_ref()
            .is_some_and(|kept| kept.generation != selected.pin.index_generation)
        {
            kept = None;
        }
        let mut cursor = statement.query([&selected.key])?;
        let mut documents = Vec::new();
        let mut regions = Vec::new();
        let mut tables = Vec::new();
        let mut evidence_gaps = BTreeMap::new();
        let mut unparsed = BTreeSet::new();
        let mut pending = Vec::new();
        let mut stored_bytes = 0u64;
        // Documents over the per-document bound, read only for their file module.
        let mut module_only = BTreeSet::new();
        // A refusal names the limit it hit and the whole revision's total (#1321). Once the
        // stored total is over its limit the read can only fail: it frees the rows it fetched,
        // fetches no more, and charges the remaining documents' sizes for the total it reports.
        let limits = ArchitectureByteLimits::current();
        let mut over = false;
        let mut documents_seen = 0usize;
        // Fetched rows are decoded a chunk at a time (#1321), so only one chunk of raw rows is
        // held beside the decoded documents. A decode failure is reported only after every
        // bound, as when all rows were decoded after the loop; no row is fetched after it.
        let mut fetched_documents = Vec::new();
        let mut decoded_through = 0usize;
        let mut chunk_bytes = 0u64;
        let mut decode_failure = None;
        while let Some(row) = cursor.next()? {
            check()?;
            documents_seen += 1;
            ensure!(
                documents_seen <= 100_000,
                "bounded_work: architecture documents"
            );
            let key = DocumentKey {
                source_set_id: row.get(0)?,
                language: row.get(1)?,
                path: row.get(2)?,
            };
            let diagnostic: Option<String> = row.get(3)?;
            let identity = match (
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ) {
                (Some(version_id), Some(graph_hash), class_hash, Some(producer_id)) => {
                    Some(NativeIdentity {
                        version_id,
                        graph_hash,
                        class_hash,
                        producer_id,
                    })
                }
                _ => None,
            };
            let fingerprint = NativeFingerprint {
                version_id: identity
                    .as_ref()
                    .map(|identity| identity.version_id.clone())
                    .unwrap_or_default(),
                coverage_requested: row.get(8)?,
                coverage_selected: row.get(9)?,
                coverage_state: row.get(10)?,
                coverage_diagnostic: diagnostic.clone(),
            };
            let reused = kept
                .as_ref()
                .and_then(|kept| kept.documents.get(&key))
                .filter(|document| Some(&document.table.identity) == identity.as_ref())
                .map(|document| (document.table.bytes, document.table.stored_bytes));
            let header = match reused {
                // The same budgets as a read, from the sizes this identity was read with.
                Some(_) => None,
                None => {
                    let progress_failure = Mutex::new(None);
                    let check = Mutex::new(&mut *check);
                    let expired = || match (*check.lock().unwrap())() {
                        Ok(()) => false,
                        Err(error) => {
                            *progress_failure.lock().unwrap() = Some(error);
                            true
                        }
                    };
                    let header = self.store.fetch_selected_header(
                        &self.db,
                        &key.path,
                        &selected,
                        Some(&expired),
                    );
                    if let Some(error) = progress_failure.lock().unwrap().take() {
                        return Err(error);
                    }
                    Some(header?)
                }
            };
            let (bytes, stored) = match (reused, &header) {
                (Some(sizes), _) => sizes,
                (None, Some(header)) => (header.bytes, header.read_a_bytes),
                (None, None) => unreachable!("a document is kept or has a header"),
            };
            let oversized = bytes.max(0) as u64 > limits.document;
            stored_bytes = stored_bytes.saturating_add(stored);
            if !over && stored_bytes > limits.stored {
                over = true;
                pending = Vec::new();
                tables = Vec::new();
                fetched_documents = Vec::new();
                decoded_through = 0;
            }
            if over || decode_failure.is_some() {
                continue;
            }
            if oversized {
                // A source over the snapshot's per-document bound (owner ruling 2026-11-26,
                // #1321) is kept as its file module, as capture keeps one over
                // `--max-file-bytes`, and is never parsed: `partialFiles` names it `oversized`.
                evidence_gaps.insert(key.clone(), crate::skipped_source::Skip::Oversized.reason());
                unparsed.insert(key.clone());
                module_only.insert(key.clone());
            } else if let Some(reason) =
                crate::syntax_bounds::module_only_reason(diagnostic.as_deref())
            {
                evidence_gaps.insert(key.clone(), reason);
            }
            if crate::syntax_bounds::past_parse_work(diagnostic.as_deref()) {
                unparsed.insert(key.clone());
            }
            let Some(header) = header else {
                tables.push(NativeTable {
                    identity: identity.expect("a kept document matched its identity"),
                    fingerprint,
                    bytes,
                    stored_bytes: stored,
                    read: false,
                    packed: None,
                });
                pending.push((key, None));
                progress(pending.len(), total);
                continue;
            };
            let fetched = {
                let progress_failure = Mutex::new(None);
                let check = Mutex::new(&mut *check);
                let expired = || match (*check.lock().unwrap())() {
                    Ok(()) => false,
                    Err(error) => {
                        *progress_failure.lock().unwrap() = Some(error);
                        true
                    }
                };
                let fetched =
                    self.store
                        .fetch_selected_raw(&self.db, header, &selected, Some(&expired));
                if let Some(error) = progress_failure.lock().unwrap().take() {
                    return Err(error);
                }
                fetched?
            };
            // A row whose identity is incomplete failed its header above.
            tables.push(NativeTable {
                identity: identity.context(SelectedIntegrity(
                    "incompatible_index: selected native identity missing".into(),
                ))?,
                fingerprint,
                bytes,
                stored_bytes: stored,
                read: true,
                packed: None,
            });
            pending.push((key, Some(std::sync::Mutex::new(Some(fetched)))));
            progress(pending.len(), total);
            chunk_bytes = chunk_bytes.saturating_add(stored);
            if chunk_bytes >= read_a_decode_chunk_bytes() {
                decode_failure = decode_read_a(
                    &pending[decoded_through..],
                    &module_only,
                    &mut *check,
                    &mut fetched_documents,
                )?
                .err();
                decoded_through = pending.len();
                chunk_bytes = 0;
            }
        }
        drop(cursor);
        // The retained dependency and config inputs are charged by their stored length with
        // the documents, so a refusal reports the whole stored total.
        for (column, corrupt) in [
            (
                "retained_dependencies",
                "incompatible_index: invalid retained dependencies length",
            ),
            (
                "retained_config",
                "incompatible_index: invalid retained config length",
            ),
        ] {
            let length: i64 = self.db.query_row(
                &format!("SELECT length(CAST({column} AS BLOB)) FROM native_revisions WHERE id=?1"),
                [&selected.key],
                |row| row.get(0),
            )?;
            let length = u64::try_from(length).context(SelectedIntegrity(corrupt.into()))?;
            stored_bytes = stored_bytes.saturating_add(length);
        }
        limits.check_stored(stored_bytes)?;
        if decode_failure.is_none() {
            decode_failure = decode_read_a(
                &pending[decoded_through..],
                &module_only,
                &mut *check,
                &mut fetched_documents,
            )?
            .err();
        }
        if let Some(failure) = decode_failure {
            return Err(failure);
        }
        // Retained manifests belong to this selected row and this admitted transaction.
        let (manifests, root_tsconfig) =
            self.retained_manifests(&selected.key, &|_| true, &mut *check)?;
        // Every fallible step is done: only now are kept documents taken, so a read that
        // stops or fails anywhere leaves them where they were (#1315). The rest of the kept
        // set is superseded by this read.
        ensure!(
            fetched_documents.len()
                == pending
                    .iter()
                    .filter(|(_, decode)| decode.is_some())
                    .count()
                && pending.iter().all(|(key, decode)| {
                    decode.is_some()
                        || kept
                            .as_ref()
                            .is_some_and(|kept| kept.documents.contains_key(key))
                }),
            "store_unavailable: architecture decode inventory"
        );
        let mut kept_documents = kept
            .map(|kept| std::mem::take(&mut kept.documents))
            .unwrap_or_default();
        // Kept documents are restored first, on workers: a packed one (#1430) is decoded.
        let restoring: Vec<_> = pending
            .iter()
            .zip(&tables)
            .filter(|((_, decode), _)| decode.is_none())
            .filter_map(|((key, _), table)| {
                let document = kept_documents.remove(key)?;
                let proof = native_proof_id(&table.identity.producer_id, key, &native_revision);
                Some(Mutex::new(Some((document, proof))))
            })
            .collect();
        let restored = crate::parallel::map_ordered(
            &restoring,
            crate::parallel::default_workers(),
            &std::sync::atomic::AtomicBool::new(false),
            |_, job| {
                let (document, proof) = job
                    .lock()
                    .unwrap()
                    .take()
                    .expect("each kept document is restored once");
                document.restore(&native_revision, &proof)
            },
        );
        let mut restored = restored.into_iter();
        let mut fetched_documents = fetched_documents.into_iter();
        for ((key, decode), table) in pending.into_iter().zip(&mut tables) {
            if decode.is_none() {
                let (input, kept_regions, packed) = restored
                    .next()
                    .flatten()
                    .context("store_unavailable: architecture decode inventory")??;
                ensure!(
                    input.key == key,
                    "store_unavailable: architecture decode inventory"
                );
                table.packed = packed;
                regions.push(kept_regions);
                documents.push(input);
                continue;
            }
            let fetched = fetched_documents
                .next()
                .expect("one decoded document per read row");
            regions.push(fetched.regions);
            documents.push(crate::architecture_inputs::DocumentInput {
                key,
                file: fetched.file,
                declarations: fetched.declarations,
                calls: fetched.calls,
                semantic: Default::default(),
            });
        }
        Ok(NativeRead {
            snapshot: crate::architecture_inputs::Snapshot {
                pin: selected.pin,
                documents,
                manifests: manifests.into_values().collect(),
                root_tsconfig,
                specifiers: Default::default(),
                evidence_gaps,
                unparsed,
            },
            regions,
            tables,
        })
    }

    /// The retained build manifests and root TypeScript config of the selected native revision
    /// `key` whose paths `keep` accepts, read in this admitted transaction. The caller has
    /// charged their stored bytes; source bytes are checked before hex decoding, and an input
    /// `keep` refuses is never decoded.
    #[allow(clippy::type_complexity)]
    fn retained_manifests(
        &self,
        key: &str,
        keep: &dyn Fn(&str) -> bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<(
        BTreeMap<String, crate::architecture_inputs::ManifestInput>,
        Option<crate::architecture_inputs::RootTsconfigInput>,
    )> {
        // Their stored bytes were charged with the documents; source bytes are charged
        // before hex decoding.
        check()?;
        let (source_set_id, native_revision_id, dependency_hash, retained): (String, String, String, String) = self.db.query_row(
            "SELECT source_set_id,native_revision_id,dependency_hash,retained_dependencies FROM native_revisions WHERE id=?1",
            [key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        #[derive(serde::Deserialize)]
        #[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
        enum RetainedInput<'a> {
            Present {
                #[serde(borrow)]
                path: &'a str,
                #[serde(borrow)]
                bytes: &'a str,
                #[serde(rename = "byteLength")]
                byte_length: u64,
            },
            Absent {
                #[serde(borrow)]
                path: &'a str,
            },
        }
        let inputs: Vec<RetainedInput<'_>> = serde_json::from_str(&retained).context(
            SelectedIntegrity("incompatible_index: corrupt retained dependencies".into()),
        )?;
        check()?;
        let mut manifests = BTreeMap::new();
        for input in inputs {
            check()?;
            let path = match &input {
                RetainedInput::Present { path, .. } | RetainedInput::Absent { path } => *path,
            };
            // pyproject.toml declares Python source roots (#771), pnpm-workspace.yaml pnpm
            // workspace packages (#773), and the Maven and Gradle files Java apps (#854);
            // none is required.
            let label = match path {
                "Cargo.toml" => "Cargo",
                "package.json" => "package.json",
                "pyproject.toml" => "pyproject",
                "pnpm-workspace.yaml" => "pnpm workspace",
                "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "settings.gradle"
                | "settings.gradle.kts" => "Java build",
                _ => continue,
            };
            if !keep(path) {
                continue;
            }
            selected_ensure!(
                !manifests.contains_key(path),
                "incompatible_index: duplicate retained {} manifest",
                label
            );
            let (bytes, content_hash) = match input {
                RetainedInput::Absent { .. } => (None, None),
                RetainedInput::Present {
                    bytes, byte_length, ..
                } => {
                    ArchitectureByteLimits::check_retained(path, byte_length)?;
                    selected_ensure!(
                        byte_length.checked_mul(2) == Some(bytes.len() as u64),
                        "incompatible_index: corrupt retained {} length",
                        label
                    );
                    check()?;
                    let bytes = hex::decode(bytes).context(SelectedIntegrity(format!(
                        "incompatible_index: corrupt retained {label} bytes"
                    )))?;
                    use sha2::{Digest, Sha256};
                    let hash = hex::encode(Sha256::digest(&bytes));
                    (Some(bytes), Some(hash))
                }
            };
            manifests.insert(
                path.to_owned(),
                crate::architecture_inputs::ManifestInput {
                    source_set_id: source_set_id.clone(),
                    native_revision_id: native_revision_id.clone(),
                    dependency_hash: dependency_hash.clone(),
                    path: path.into(),
                    bytes,
                    content_hash,
                },
            );
        }
        for path in ["Cargo.toml", "package.json"]
            .into_iter()
            .filter(|path| keep(path))
        {
            let label = if path == "Cargo.toml" {
                "Cargo"
            } else {
                "package.json"
            };
            selected_ensure!(
                manifests.contains_key(path),
                "incompatible_index: missing retained {} entry",
                label
            );
        }
        // The root TypeScript config rides the retained native config: a present
        // `tsconfig.json`, else a present `jsconfig.json`.
        check()?;
        let retained_config: String = self.db.query_row(
            "SELECT retained_config FROM native_revisions WHERE id=?1",
            [key],
            |row| row.get(0),
        )?;
        // Entries of other inputs have shapes this read does not need. A root config
        // entry it does need is strictly `present` with bytes or `absent`.
        #[derive(serde::Deserialize)]
        struct ConfigEntry<'a> {
            #[serde(borrow, default)]
            path: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow, default, rename = "type")]
            kind: Option<std::borrow::Cow<'a, str>>,
            #[serde(borrow, default)]
            bytes: Option<std::borrow::Cow<'a, str>>,
            #[serde(default, rename = "byteLength")]
            byte_length: Option<u64>,
        }
        let configs: Vec<ConfigEntry<'_>> = serde_json::from_str(&retained_config).context(
            SelectedIntegrity("incompatible_index: corrupt retained config".into()),
        )?;
        check()?;
        let mut root_tsconfig: Option<crate::architecture_inputs::RootTsconfigInput> = None;
        for entry in configs {
            check()?;
            let ConfigEntry {
                path: Some(path),
                kind,
                bytes,
                byte_length,
            } = entry
            else {
                continue;
            };
            let path = path.as_ref();
            // Present nested manifests feed app detection (#784, #807, #854) and workspace
            // member resolution (#772, #773); other consumers ignore them, as they do every
            // path that is not a root input.
            let nested = [
                "/package.json",
                "/Cargo.toml",
                "/pyproject.toml",
                "/pom.xml",
                "/build.gradle",
                "/build.gradle.kts",
            ]
            .iter()
            .any(|suffix| path.ends_with(suffix));
            if (!nested && !matches!(path, "tsconfig.json" | "jsconfig.json")) || !keep(path) {
                continue;
            }
            let (bytes, byte_length) = match (kind.as_deref(), bytes, byte_length) {
                (Some("absent"), None, None) => continue,
                (Some("present"), Some(bytes), Some(byte_length)) => (bytes, byte_length),
                _ => {
                    return Err(SelectedIntegrity(format!(
                        "incompatible_index: corrupt retained {path} entry"
                    ))
                    .into());
                }
            };
            if path == "jsconfig.json" && root_tsconfig.is_some() {
                continue;
            }
            ArchitectureByteLimits::check_retained(path, byte_length)?;
            selected_ensure!(
                byte_length.checked_mul(2) == Some(bytes.len() as u64),
                "incompatible_index: corrupt retained {} length",
                path
            );
            check()?;
            let bytes = hex::decode(bytes.as_ref()).context(SelectedIntegrity(format!(
                "incompatible_index: corrupt retained {path} bytes"
            )))?;
            if nested {
                use sha2::{Digest, Sha256};
                let content_hash = hex::encode(Sha256::digest(&bytes));
                selected_ensure!(
                    manifests
                        .insert(
                            path.to_owned(),
                            crate::architecture_inputs::ManifestInput {
                                source_set_id: source_set_id.clone(),
                                native_revision_id: native_revision_id.clone(),
                                dependency_hash: dependency_hash.clone(),
                                path: path.into(),
                                bytes: Some(bytes),
                                content_hash: Some(content_hash),
                            },
                        )
                        .is_none(),
                    "incompatible_index: duplicate retained nested manifest"
                );
                continue;
            }
            root_tsconfig = Some(crate::architecture_inputs::RootTsconfigInput {
                source_set_id: source_set_id.clone(),
                path: path.to_owned(),
                bytes,
            });
        }
        Ok((manifests, root_tsconfig))
    }

    /// The retained `Cargo.toml` files of the admitted head, for `rules_for` (#1569): which
    /// nested Cargo workspaces are apps, with no snapshot or projection. The two retained
    /// inputs are charged by their stored length against the architecture read's bound
    /// before either is loaded, and no other manifest is decoded.
    pub(crate) fn head_manifests(
        &self,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Vec<crate::architecture_inputs::ManifestInput>> {
        let selected = self.selected(None)?;
        check()?;
        let (dependencies, config): (i64, i64) = self.db.query_row(
            "SELECT length(CAST(retained_dependencies AS BLOB)),length(CAST(retained_config AS BLOB)) FROM native_revisions WHERE id=?1",
            [&selected.key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let stored = u64::try_from(dependencies)
            .ok()
            .zip(u64::try_from(config).ok())
            .map(|(a, b)| a.saturating_add(b))
            .context(SelectedIntegrity(
                "incompatible_index: invalid retained input length".into(),
            ))?;
        ArchitectureByteLimits::current().check_stored(stored)?;
        let cargo = |path: &str| path == "Cargo.toml" || path.ends_with("/Cargo.toml");
        let (manifests, _) = self.retained_manifests(&selected.key, &cargo, check)?;
        Ok(manifests.into_values().collect())
    }

    pub(crate) fn report_index_failure(&self, error: anyhow::Error) -> anyhow::Error {
        self.store.report_index_failure(error)
    }
    pub(crate) fn report_optional_corruption(&self, error: anyhow::Error) {
        self.optional_recovery.record(error);
    }
    pub fn finish<T>(&self, value: T) -> Result<T> {
        let result = self.fence.verify(&self.store, Some(&self.db));
        self.optional_recovery.publish();
        result?;
        Ok(value)
    }
    pub fn status(&self) -> Result<IndexStatus> {
        let status = self.store.read_status_for(&self.db, true)?;
        self.store.status_with_semantics(&self.db, status)
    }
    /// The admitted head's control status for the browser's `/status/head` digest
    /// (#666): the same validated, per-admission cached read as [`Self::status`],
    /// without the per-language semantic projection, which the digest never shows.
    pub fn status_head(&self) -> Result<IndexStatus> {
        self.store.read_status_for(&self.db, true)
    }
    pub fn validate_pin(&self, pin: IndexPin) -> Result<()> {
        self.selected(Some(pin))?;
        Ok(())
    }
    /// The response's selected revision: its admitted head, or `pin` after the
    /// usual conflict and expiry checks, without re-validating the index.
    pub(crate) fn selected(&self, pin: Option<IndexPin>) -> Result<ReadRevision> {
        self.store.read_revision_for(&self.db, pin, true)
    }
    pub fn source_at(
        &self,
        path: &str,
        expected: Option<IndexPin>,
    ) -> Result<Option<(IndexPin, SourceFile)>> {
        let selected = self.selected(expected)?;
        let source = self
            .store
            .selected_source_row_for(&self.db, path, &selected)?;
        Ok(source.map(|source| (selected.pin, source)))
    }
    pub fn tree_metadata(
        &self,
        root: &Path,
        items: &mut [crate::source_dir::Entry],
    ) -> Result<(IndexPin, String)> {
        let (revision, workspace_root, overlays) =
            self.store.tree_metadata_in(&self.db, root, items, true)?;
        for (index, path, count) in overlays {
            items[index].indexed_path = Some(path);
            items[index].method_count = Some(count);
        }
        Ok((revision, workspace_root))
    }
    pub fn files_at(
        &self,
        expected: Option<IndexPin>,
        offset: usize,
        limit: usize,
    ) -> Result<serde_json::Value> {
        self.store
            .files_in(&self.db, expected, None, offset, limit, true)
    }
    /// One catalog page of indexed paths that contain `query`, ASCII
    /// case-insensitively. The whole pinned catalog is searched, so a filter
    /// finds files in folders the browser has not opened.
    pub fn files_matching_at(
        &self,
        expected: Option<IndexPin>,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<serde_json::Value> {
        self.store
            .files_in(&self.db, expected, Some(query), offset, limit, true)
    }
    pub fn methods_at(
        &self,
        path: &str,
        expected: Option<IndexPin>,
    ) -> Result<Option<serde_json::Value>> {
        self.store.methods_in(&self.db, path, expected, true)
    }
    pub fn symbols_at(&self, query: &str, limit: usize) -> Result<(IndexPin, Vec<Symbol>)> {
        self.store.symbols_in(&self.db, query, limit, true)
    }
    pub fn graph(&self) -> Result<Graph> {
        let selected = self.selected(None)?;
        self.store.read_graph_for(&self.db, &selected)
    }
    pub fn symbol_at(
        &self,
        id: &str,
        expected_revision: Option<IndexPin>,
    ) -> Result<Option<(IndexPin, Symbol)>> {
        self.store.symbol_in(&self.db, id, expected_revision, true)
    }
    /// A predecessor permit is read-only. Mutations require a current strict
    /// read, with the root and publication fence checked before sidecar work.
    pub fn require_mutation_ready(&self) -> Result<()> {
        self.store.ensure_public_read_ready()?;
        self.finish(())
    }
    /// Ordinary reads release the snapshot before slow response assembly.
    /// A transitional exact-pin fence retains its predecessor snapshot; T03
    /// releases it after materialization so startup reconciliation may commit before finish.
    pub fn into_fence(self, policy: EvidenceFencePolicy) -> EvidenceFence {
        let Self {
            store,
            db,
            fence,
            optional_recovery,
            stable_lookup_keys: _,
            auto_run: _,
        } = self;
        let snapshot_valid = fence.verify(&store, Some(&db)).is_ok();
        let snapshot = if matches!(policy, EvidenceFencePolicy::ExactPin(_)) {
            Some(db)
        } else {
            drop(db);
            None
        };
        EvidenceFence {
            store,
            fence,
            snapshot,
            snapshot_valid,
            policy,
            optional_recovery,
        }
    }
}
/// Unpinned responses need T03 only; pinned responses also require their exact pin.
#[derive(Clone, Copy)]
pub enum EvidenceFencePolicy {
    T03,
    ExactPin(IndexPin),
}
pub struct EvidenceFence {
    store: Store,
    fence: ReadFence,
    snapshot: Option<IndexConnection>,
    snapshot_valid: bool,
    policy: EvidenceFencePolicy,
    optional_recovery: OptionalRecovery,
}
impl EvidenceFence {
    pub fn finish<T>(&self, value: T) -> Result<T> {
        let result = self.finish_required(value);
        self.optional_recovery.publish();
        result
    }
    fn finish_required<T>(&self, value: T) -> Result<T> {
        self.fence.verify(&self.store, self.snapshot.as_deref())?;
        if !self.snapshot_valid {
            return Err(topology::IndexNotReady::new(
                "selected snapshot changed during materialization",
            )
            .into());
        }
        if let EvidenceFencePolicy::ExactPin(pin) = self.policy {
            let db = self
                .snapshot
                .as_ref()
                .expect("exact-pin fence retains snapshot");
            self.store.read_revision_for(db, Some(pin), true)?;
            self.fence.verify(&self.store, Some(db))?;
        }
        Ok(value)
    }
}

/// Refuse sidecars this open must not let SQLite act on. WAL and shared-memory
/// files are never supported, nor is a journal that is not a regular file
/// (symlink, FIFO or other type, refused before any byte is read). A writable
/// open refuses a regular rollback journal only if it may be hot: a cold one
/// (empty or zeroed header, left by a writer killed before its commit phase,
/// #220) never changed index.db, and SQLite ignores it and reuses it at the
/// next write. A hot journal is rolled back only by activation's recovery
/// under exclusive use (#122).
fn reject_sidecars(path: &Path, writable: bool) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        if suffix == "-journal" && !writable {
            continue;
        }
        let sidecar = path.with_file_name(format!(
            "{}{suffix}",
            path.file_name()
                .context("index filename missing")?
                .to_string_lossy()
        ));
        match std::fs::symlink_metadata(&sidecar) {
            Ok(meta) if suffix != "-journal" || !meta.file_type().is_file() => anyhow::bail!(
                "recovery_required: unsupported index sidecar: {}",
                sidecar.display()
            ),
            Ok(_) if journal_may_be_hot(&sidecar) => {
                anyhow::bail!("{HOT_INDEX_JOURNAL}: {}", sidecar.display())
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
// On POSIX, closing ANY fd for a SQLite database inode discards every
// fcntl lock held by this process for that inode, including another thread's
// SQLite writer. A check handle is therefore process-lifetime, not scoped to
// a read or a Store clone. One mutex serializes lookup/open/insert: a losing
// concurrent opener must never close a duplicate live-inode handle either.
// The fixed cap fails closed; never evict or close a live SQLite witness.
const MAX_RETAINED_SQLITE_WITNESSES: usize = 4096;
#[derive(Default)]
struct RetainedSqliteWitnesses {
    by_path: std::collections::HashMap<std::path::PathBuf, Vec<Arc<std::fs::File>>>,
    live: std::collections::HashMap<(std::path::PathBuf, u64, u64), usize>,
    count: usize,
    retired: std::collections::HashSet<std::path::PathBuf>,
}
static RETAINED_SQLITE_WITNESSES: std::sync::OnceLock<Mutex<RetainedSqliteWitnesses>> =
    std::sync::OnceLock::new();
fn sqlite_witnesses() -> &'static Mutex<RetainedSqliteWitnesses> {
    RETAINED_SQLITE_WITNESSES.get_or_init(|| Mutex::new(RetainedSqliteWitnesses::default()))
}

#[doc(hidden)]
pub fn retained_sqlite_witness_count_for_tests() -> usize {
    sqlite_witnesses()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .count
}

// The opener mutex serializes the last-connection close and retired witness
// removal. Closing any descriptor for a live SQLite inode releases all this
// process's fcntl locks, so skip the entire path if any connection or borrower
// still holds a handle. A later connection drop finishes deferred retirement.
fn clean_retired_sqlite_witness(registry: &mut RetainedSqliteWitnesses, path: &Path) {
    if !registry.retired.contains(path) {
        return;
    }
    let Some(files) = registry.by_path.get(path) else {
        registry.retired.remove(path);
        return;
    };
    let safe = files.iter().all(|file| {
        use std::os::unix::fs::MetadataExt;
        file.metadata().is_ok_and(|m| {
            registry
                .live
                .get(&(path.to_owned(), m.dev(), m.ino()))
                .copied()
                .unwrap_or(0)
                == 0
                && Arc::strong_count(file) == 1
        })
    });
    if safe {
        let files = registry.by_path.remove(path).expect("retired witness path");
        registry.count -= files.len();
        registry.retired.remove(path);
        drop(files);
    }
}

struct SqliteWitnessRetirement(Vec<std::path::PathBuf>);
impl Drop for SqliteWitnessRetirement {
    fn drop(&mut self) {
        let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
        for path in &self.0 {
            registry.retired.insert(path.clone());
            clean_retired_sqlite_witness(&mut registry, path);
        }
    }
}

// Every managed SQLite opener carries a live-inode registration until SQLite closes.
pub(crate) struct ProtectedSqliteConnection {
    db: Option<Connection>,
    key: (std::path::PathBuf, u64, u64),
}
impl Deref for ProtectedSqliteConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.db.as_ref().expect("closed SQLite connection")
    }
}
impl DerefMut for ProtectedSqliteConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        self.db.as_mut().expect("closed SQLite connection")
    }
}
impl Drop for ProtectedSqliteConnection {
    fn drop(&mut self) {
        let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
        drop(self.db.take());
        let live = registry
            .live
            .get_mut(&self.key)
            .expect("registered SQLite connection");
        *live -= 1;
        if *live == 0 {
            registry.live.remove(&self.key);
        }
        clean_retired_sqlite_witness(&mut registry, &self.key.0);
    }
}
pub(crate) fn protected_sqlite_open(
    path: &Path,
    flags: rusqlite::OpenFlags,
) -> Result<ProtectedSqliteConnection> {
    use std::os::unix::fs::MetadataExt;
    ensure!(
        path.is_absolute(),
        "unsafe_index: SQLite path must be absolute"
    );
    let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    let named = std::fs::symlink_metadata(path)?;
    ensure!(
        named.is_file() && !named.file_type().is_symlink(),
        "unsafe_index: SQLite pathname changed"
    );
    let file = registry
        .by_path
        .get(path)
        .and_then(|files| {
            files.iter().find(|file| {
                file.metadata()
                    .is_ok_and(|m| (m.dev(), m.ino()) == (named.dev(), named.ino()))
            })
        })
        .context("unsafe_index: SQLite witness missing")?;
    let held = file.metadata()?;
    ensure!(
        (held.dev(), held.ino()) == (named.dev(), named.ino()),
        "unsafe_index: SQLite witness changed"
    );
    let db = Connection::open_with_flags(path, flags)?;
    let after = std::fs::symlink_metadata(path)?;
    ensure!(
        (after.dev(), after.ino()) == (named.dev(), named.ino()),
        "unsafe_index: SQLite pathname changed during open"
    );
    let key = (path.to_owned(), named.dev(), named.ino());
    *registry.live.entry(key.clone()).or_default() += 1;
    Ok(ProtectedSqliteConnection { db: Some(db), key })
}

/// Rename and release only the exact obsolete inode while holding verified EX
/// and the process-wide opener mutex. No managed connection can slip between
/// the live-count proof, rename and descriptor close.
fn replace_index_and_release_obsolete(
    old: IndexFileWitness,
    stage: &Path,
    leader: &topology::WriterGuard,
    roots: &topology::TopologyRoots,
    identity: &topology::WorkspaceIdentity,
) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let old_path = old.path.clone();
    let path = old_path.as_path();
    leader.verify_exclusive_use(&roots.index_use_lock(identity))?;
    ensure!(
        path == roots.index_db(identity),
        "unsafe_index: wrong obsolete index path"
    );
    old.verify()?;
    let held = old.file.metadata()?;
    let inode = (held.dev(), held.ino());
    let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    ensure!(
        registry
            .live
            .get(&(path.to_owned(), inode.0, inode.1))
            .copied()
            .unwrap_or(0)
            == 0,
        "storage_busy: obsolete index has live SQLite connections"
    );
    let files = registry
        .by_path
        .get_mut(path)
        .context("unsafe_index: obsolete witness missing")?;
    let position = files
        .iter()
        .position(|file| file.metadata().is_ok_and(|m| (m.dev(), m.ino()) == inode))
        .context("unsafe_index: obsolete witness identity changed")?;
    ensure!(
        Arc::strong_count(&files[position]) == 2,
        "storage_busy: obsolete index witness still borrowed"
    );
    ensure!(
        registry.live.keys().all(|(named, _, _)| named != stage),
        "storage_busy: staged index still has live SQLite connections"
    );
    let staged_files = registry
        .by_path
        .get(stage)
        .context("unsafe_index: staged witness missing")?;
    ensure!(
        staged_files.len() == 1,
        "unsafe_index: unexpected staged witness count"
    );
    std::fs::rename(stage, path)?;
    drop(old);
    let files = registry
        .by_path
        .get_mut(path)
        .expect("verified obsolete witness");
    let file = files.remove(position);
    if files.is_empty() {
        registry.by_path.remove(path);
    }
    registry.count -= 1;
    drop(file);
    let staged = registry
        .by_path
        .remove(stage)
        .expect("verified staged witness");
    registry
        .by_path
        .entry(path.to_owned())
        .or_default()
        .extend(staged);
    Ok(())
}

/// Destructive GC holds the candidate's verified EX use lock and the opener
/// mutex across the final witness check and unlink. No protected connection or
/// borrowed witness may outlive the removed inode in this process.
///
/// `stages` are dead recreation stages (`index.db.tmp-<uuid>` and its sidecars,
/// #1316). The EX use lock excludes every other process, and the opener mutex
/// proves no connection or witness of this process holds the stage database, so
/// they are removed after the databases.
pub(crate) fn gc_unlink_sqlite(
    paths: &[(std::path::PathBuf, (u64, u64))],
    stages: &[(std::path::PathBuf, (u64, u64))],
    exclusive: &topology::UseGuard,
    current: &topology::WorkspaceIdentity,
    leader: &topology::WriterGuard,
    after_first_unlink: &mut dyn FnMut() -> Result<()>,
) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    let preflight = (|| -> Result<()> {
        for (path, inode) in paths {
            ensure!(
                matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("index.db" | "requests.db")
                ),
                "unsafe_index: GC SQLite path"
            );
            exclusive.verify_exclusive_path(
                &path
                    .parent()
                    .context("GC index parent missing")?
                    .with_extension("lock"),
            )?;
            let named = std::fs::symlink_metadata(path)?;
            ensure!(
                named.is_file()
                    && !named.file_type().is_symlink()
                    && (named.dev(), named.ino()) == *inode
                    && named.nlink() == 1
                    && named.mode() & 0o777 == 0o600,
                "unsafe_index: GC SQLite inode changed"
            );
            ensure!(
                registry.live.keys().all(|(name, _, _)| name != path),
                "storage_busy: GC SQLite connection still live"
            );
            let files = registry
                .by_path
                .get(path)
                .context("unsafe_index: GC witness missing")?;
            ensure!(
                files.len() == 1
                    && files[0]
                        .metadata()
                        .is_ok_and(|m| (m.dev(), m.ino()) == *inode)
                    && Arc::strong_count(&files[0]) == 1,
                "storage_busy: GC SQLite witness borrowed or changed"
            );
        }
        for (path, inode) in stages {
            let stage = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(topology::index_stage_name)
                .context("unsafe_index: GC stage path")?;
            let parent = path.parent().context("GC index parent missing")?;
            exclusive.verify_exclusive_path(&parent.with_extension("lock"))?;
            let named = std::fs::symlink_metadata(path)?;
            ensure!(
                named.is_file()
                    && !named.file_type().is_symlink()
                    && (named.dev(), named.ino()) == *inode
                    && named.nlink() == 1,
                "unsafe_index: GC stage inode changed"
            );
            let database = parent.join(stage);
            ensure!(
                registry.live.keys().all(|(name, _, _)| *name != database)
                    && !registry.by_path.contains_key(&database),
                "storage_busy: GC stage still held"
            );
        }
        Ok(())
    })();
    if preflight.is_err() {
        // Busy, borrowed, replaced and unknown inodes are skips BEFORE any
        // unlink. The process-wide opener mutex still owns every witness.
        return Ok(false);
    }
    for (number, (path, _)) in paths.iter().enumerate() {
        // Keep proof current for every unlink, not only the first. Losing
        // authority after a partial deletion must fail rather than continue.
        current.verify()?;
        leader.verify()?;
        exclusive.verify()?;
        std::fs::remove_file(path)?;
        let files = registry.by_path.remove(path).expect("preflight GC witness");
        registry.count -= files.len();
        drop(files);
        if number == 0 {
            after_first_unlink()?;
        }
    }
    for (path, _) in stages {
        current.verify()?;
        leader.verify()?;
        exclusive.verify()?;
        std::fs::remove_file(path)?;
    }
    Ok(true)
}

/// Called only after GC has unlinked an exact managed SQLite inode while it
/// still holds the nonblocking verified EX index-use guard. Unrelated witnesses
/// (including another incarnation at the same name) are never released.
#[allow(dead_code)] // Also exercised by the retained SQLite witness lifecycle tests.
pub(crate) fn release_deleted_sqlite_witness(
    path: &Path,
    inode: (u64, u64),
    exclusive: &topology::UseGuard,
) -> Result<()> {
    release_deleted_sqlite_witness_kind(path, inode, exclusive, false)
}

fn release_deleted_sqlite_witness_kind(
    path: &Path,
    inode: (u64, u64),
    exclusive: &topology::UseGuard,
    failed_stage: bool,
) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    ensure!(
        path.is_absolute() && inode.0 != 0 && inode.1 != 0,
        "unsafe_index: unproved SQLite inode identity"
    );
    let name = path.file_name().and_then(|s| s.to_str());
    ensure!(
        if failed_stage {
            name.and_then(|s| s.strip_prefix("index.db.tmp-"))
                .is_some_and(|uuid| uuid::Uuid::parse_str(uuid).is_ok())
        } else {
            matches!(name, Some("index.db" | "requests.db"))
        },
        "unsafe_index: not an exact managed SQLite database"
    );
    let parent = path
        .parent()
        .context("unsafe_index: missing index directory")?;
    let lock = parent.with_extension("lock");
    exclusive.verify_exclusive_path(&lock)?;
    let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    let named = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
        Ok(named) => Some(named),
    };
    ensure!(
        registry
            .live
            .get(&(path.to_owned(), inode.0, inode.1))
            .copied()
            .unwrap_or(0)
            == 0,
        "storage_busy: deleted SQLite inode has live connections"
    );
    let files = registry
        .by_path
        .get_mut(path)
        .context("unsafe_index: deleted SQLite witness missing")?;
    let position = files
        .iter()
        .position(|file| file.metadata().is_ok_and(|m| (m.dev(), m.ino()) == inode))
        .context("unsafe_index: deleted SQLite witness identity changed")?;
    let held = files[position].metadata()?;
    ensure!(
        held.nlink() == 0,
        "unsafe_index: obsolete SQLite inode is still linked"
    );
    if named.is_some() {
        if failed_stage {
            return Err(ForeignStagedIndex.into());
        }
        anyhow::bail!("unsafe_index: SQLite pathname occupied; obsolete witness retained");
    }
    ensure!(
        Arc::strong_count(&files[position]) == 1,
        "storage_busy: deleted SQLite witness still borrowed"
    );
    let file = files.remove(position);
    if files.is_empty() {
        registry.by_path.remove(path);
    }
    registry.count -= 1;
    drop(file);
    Ok(())
}

/// Discard a disposable cache only after all local SQLite openers have closed.
/// Retained descriptors are released under the same opener registry, never
/// while a connection or an in-progress opener could still depend on its locks.
pub(crate) fn discard_sqlite_cache(path: &Path) -> Result<()> {
    let path = std::fs::canonicalize(path.parent().context("cache parent missing")?)?
        .join(path.file_name().context("cache filename missing")?);
    let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    if registry.live.keys().any(|(named, _, _)| named == &path)
        || registry
            .by_path
            .get(&path)
            .is_some_and(|files| files.iter().any(|file| Arc::strong_count(file) != 1))
    {
        return Err(topology::StorageBusy.into());
    }
    let removed = (|| -> Result<()> {
        for suffix in ["-journal", "-wal", "-shm", ""] {
            let file = path.with_file_name(format!(
                "{}{suffix}",
                path.file_name().unwrap().to_string_lossy()
            ));
            match std::fs::remove_file(file) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    })();
    registry.retired.insert(path.clone());
    clean_retired_sqlite_witness(&mut registry, &path);
    removed
}

pub(crate) fn retained_sqlite_file(
    path: &Path,
    writable: bool,
    create: bool,
    nonblocking: bool,
) -> Result<Arc<std::fs::File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut witnesses = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    // Always check the current pathname, not just a previously held inode.
    // A replaced pathname gets another retained handle; the old one remains
    // open until process exit because its SQLite connection may still be live.
    if let Ok(named) = std::fs::symlink_metadata(path)
        && named.is_file()
        && !named.file_type().is_symlink()
        && let Some(files) = witnesses.by_path.get(path)
    {
        for file in files {
            if let Ok(held) = file.metadata()
                && (held.dev(), held.ino()) == (named.dev(), named.ino())
            {
                return Ok(file.clone());
            }
        }
    }
    // A staged inode may have been renamed to index.db. Reuse its exact
    // descriptor rather than open a second fd for the same SQLite inode.
    if let Ok(named) = std::fs::symlink_metadata(path)
        && named.is_file()
        && !named.file_type().is_symlink()
        && let Some(file) = witnesses.by_path.values().flatten().find(|file| {
            file.metadata()
                .is_ok_and(|m| (m.dev(), m.ino()) == (named.dev(), named.ino()))
        })
    {
        let file = file.clone();
        witnesses
            .by_path
            .entry(path.to_owned())
            .or_default()
            .push(file.clone());
        return Ok(file);
    }
    ensure!(
        witnesses.count < MAX_RETAINED_SQLITE_WITNESSES,
        "incompatible_index: verified SQLite file witness capacity reached"
    );
    let file = Arc::new(
        std::fs::OpenOptions::new()
            .read(true)
            .write(writable)
            .create(create)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | if nonblocking { libc::O_NONBLOCK } else { 0 })
            .open(path)?,
    );
    witnesses
        .by_path
        .entry(path.to_owned())
        .or_default()
        .push(file.clone());
    witnesses.count += 1;
    Ok(file)
}

/// Stage creation is single-flight with the same cache. Check capacity
/// BEFORE opening so no failure branch closes even a just-created SQLite fd.
fn create_retained_staged_sqlite_file(path: &Path) -> Result<Arc<std::fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut witnesses = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
    ensure!(
        witnesses.count < MAX_RETAINED_SQLITE_WITNESSES,
        "incompatible_index: verified SQLite file witness capacity reached"
    );
    let file = Arc::new(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?,
    );
    witnesses
        .by_path
        .entry(path.to_owned())
        .or_default()
        .push(file.clone());
    witnesses.count += 1;
    Ok(file)
}

fn verify_index_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::{FileExt, MetadataExt};
    let file = retained_sqlite_file(path, false, false, false)
        .context("incompatible_index: missing or unreadable database")?;
    let meta = file.metadata()?;
    let named = std::fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o777 == 0o600
            && meta.nlink() == 1
            && named.is_file()
            && !named.file_type().is_symlink()
            && meta.dev() == named.dev()
            && meta.ino() == named.ino(),
        "unsafe_index: {}",
        path.display()
    );
    // A shared retained File has no mutable seek cursor. Positional reads
    // preserve exact SQLite-header validation without opening another fd.
    let mut header = [0u8; 20];
    let mut filled = 0;
    while filled < header.len() {
        match file.read_at(&mut header[filled..], filled as u64) {
            Ok(0) => return Err(ExceptionalIndexFormat.into()),
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    if &header[..16] != b"SQLite format 3\0" {
        return Err(ExceptionalIndexFormat.into());
    }
    // WAL (2,2) and other valid-header journaling modes are operational or
    // incompatible state, not permission to replace this inode.
    ensure!(
        header[18] == 1 && header[19] == 1,
        "incompatible_index: unsupported SQLite journaling mode"
    );
    Ok(())
}
// Treat dangling symlinks as existing, so a first open never replaces an unsafe path.
fn index_path_present(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn restore_index_journal(journal: &IndexFileWitness, backup: &Path, dir: &Path) -> Result<()> {
    journal.verify_at(backup)?;
    ensure!(
        !index_path_present(&journal.path)?,
        "unsafe_index: journal pathname reappeared"
    );
    std::fs::rename(backup, &journal.path)?;
    std::fs::File::open(dir)?.sync_all()?;
    journal.verify()
}

// A corrupt index can be witnessed without trusting its SQLite header or payload.
struct IndexFileWitness {
    path: std::path::PathBuf,
    file: Arc<std::fs::File>,
}
impl IndexFileWitness {
    fn open(path: &Path) -> Result<Self> {
        let file = retained_sqlite_file(path, false, false, true)?;
        let witness = Self {
            path: path.to_owned(),
            file,
        };
        witness.verify()?;
        Ok(witness)
    }
    fn verify(&self) -> Result<()> {
        self.verify_at(&self.path)
    }
    fn verify_at(&self, path: &Path) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let held = self.file.metadata()?;
        let named = std::fs::symlink_metadata(path)?;
        ensure!(
            held.is_file()
                && held.uid() == unsafe { libc::geteuid() }
                && held.mode() & 0o777 == 0o600
                && held.nlink() == 1
                && named.is_file()
                && !named.file_type().is_symlink()
                && held.dev() == named.dev()
                && held.ino() == named.ino(),
            "unsafe_index: protected index pathname changed"
        );
        Ok(())
    }
}
// The staged file is private to this attempt. On failure, only unlink our own inode.
#[derive(Debug)]
struct StagedIndex {
    path: std::path::PathBuf,
    file: Arc<std::fs::File>,
    published: bool,
}
impl StagedIndex {
    fn verify_path(&self) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let held = self.file.metadata()?;
        let named = std::fs::symlink_metadata(&self.path)?;
        ensure!(
            held.is_file()
                && held.uid() == unsafe { libc::geteuid() }
                && held.mode() & 0o777 == 0o600
                && held.nlink() == 1
                && named.is_file()
                && !named.file_type().is_symlink()
                && held.dev() == named.dev()
                && held.ino() == named.ino(),
            "unsafe_index: staged pathname changed"
        );
        Ok(())
    }
}
// Aborted stages are explicitly unlinked and unwitnessed under verified EX by
// Store::cleanup_failed_staged_index. An unexpected drop leaves the temporary
// file on disk rather than silently creating a retained, deleted inode.
/// Match every cache object, including type, name, owning table, SQL, and
/// autoindexes. Unknown views and triggers cannot run during a publication.
fn validate_cache_shape(db: &Connection) -> Result<()> {
    let version: u32 = storage_result(db.pragma_query_value(None, "user_version", |r| r.get(0)))?;
    ensure!(
        version <= DATABASE_SCHEMA_VERSION,
        "incompatible_index: unsupported newer schema cannot be rebaselined"
    );
    control_ensure!(
        version == DATABASE_SCHEMA_VERSION,
        "incompatible_index: unknown schema version"
    );
    let expected = expected_cache_objects()?;
    control_ensure!(
        &cache_objects(db)? == expected,
        "incompatible_index: unknown cache object type, name or shape"
    );
    Ok(())
}

type CacheObject = (String, String, String, Option<String>);

#[cfg(test)]
thread_local! {
    /// Expected-shape builds started on this thread.
    static EXPECTED_CACHE_SHAPE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The expected shape is process-wide and immutable. A failed build is
/// returned to the caller and not cached, so the next call retries.
fn expected_cache_objects() -> Result<&'static Vec<CacheObject>> {
    static EXPECTED: std::sync::OnceLock<Vec<CacheObject>> = std::sync::OnceLock::new();
    if let Some(objects) = EXPECTED.get() {
        return Ok(objects);
    }
    #[cfg(test)]
    EXPECTED_CACHE_SHAPE_BUILDS.with(|count| count.set(count.get() + 1));
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(CACHE_SCHEMA_V54)?;
    let built = cache_objects(&expected)?;
    Ok(EXPECTED.get_or_init(|| built))
}

fn cache_objects(db: &Connection) -> Result<Vec<CacheObject>> {
    // sqlite_master preparation also reads the schema. With journal_mode
    // DELETE it can meet the owner's write transaction before a follower
    // has elected or read its accepted request's DONE pin. Only direct
    // SQLite BUSY/LOCKED is typed for the coordinator's bounded retry.
    let mut statement = storage_result(
        db.prepare("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name"),
    )?;
    let rows = storage_result(statement.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    }))?;
    storage_result(rows.collect::<rusqlite::Result<Vec<_>>>())
}
#[cfg(test)]
mod cache_shape_once_tests {
    use super::*;

    fn current_schema_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CACHE_SCHEMA_V54).unwrap();
        db.pragma_update(None, "user_version", DATABASE_SCHEMA_VERSION)
            .unwrap();
        db
    }

    #[test]
    fn expected_shape_is_built_once_across_calls() {
        let first = expected_cache_objects().unwrap();
        let builds = EXPECTED_CACHE_SHAPE_BUILDS.with(std::cell::Cell::get);
        assert!(builds <= 1, "built {builds} times");
        for _ in 0..3 {
            validate_cache_shape(&current_schema_db()).unwrap();
        }
        assert!(std::ptr::eq(first, expected_cache_objects().unwrap()));
        assert_eq!(
            EXPECTED_CACHE_SHAPE_BUILDS.with(std::cell::Cell::get),
            builds
        );
    }

    #[test]
    fn drifted_schema_is_still_rejected() {
        for drift in [
            "ALTER TABLE revision_documents ADD COLUMN drift_extra TEXT",
            "CREATE INDEX drift_extra_idx ON revision_documents(path)",
            "DROP INDEX native_revisions_header_cover",
        ] {
            let db = current_schema_db();
            db.execute_batch(drift).unwrap();
            let failure = validate_cache_shape(&db).unwrap_err();
            assert!(
                failure
                    .to_string()
                    .contains("incompatible_index: unknown cache object type, name or shape"),
                "{drift}: {failure:#}"
            );
        }
    }
}

fn publication_second() -> Result<i64> {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    ensure!(
        seconds <= 9_007_199_254_740_991,
        "invalid_supersession_time"
    );
    Ok(seconds as i64)
}

// SQLite's progress callback only tests whether a publisher has entered the
// gate's waiting state. The expensive queue/session probe belongs at unit
// boundaries, not on every 256 VM operations. Large rows must never be
// rolled back forever because a fixed wall-clock interval elapsed.
struct MaintenanceProgress<'a> {
    gate: &'a PublicationGate,
}
impl MaintenanceProgress<'_> {
    fn check(&self) -> bool {
        self.gate
            .waiting_published
            .load(std::sync::atomic::Ordering::Acquire)
            == 0
    }
}
unsafe extern "C" fn maintenance_progress_callback(arg: *mut std::ffi::c_void) -> libc::c_int {
    // SAFETY: the shared stack context outlives its registered SQLite handler.
    // RefCell permits only one active FnMut borrow, including reentrant calls.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let context = unsafe { &*(arg as *const MaintenanceProgress<'_>) };
        if context.check() { 0 } else { 1 }
    }))
    .unwrap_or(1)
}
struct MaintenanceProgressGuard(*mut rusqlite::ffi::sqlite3);
impl Drop for MaintenanceProgressGuard {
    fn drop(&mut self) {
        // SAFETY: writer DB outlives this guard. Remove before context drops.
        unsafe { rusqlite::ffi::sqlite3_progress_handler(self.0, 0, None, std::ptr::null_mut()) };
    }
}
fn install_maintenance_progress(
    db: &Connection,
    context: &MaintenanceProgress<'_>,
) -> MaintenanceProgressGuard {
    // SAFETY: SQLite invokes this callback on the current connection's thread;
    // the guard removes it before `context` or `db` may be dropped.
    let handle = unsafe { db.handle() };
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(
            handle,
            256,
            Some(maintenance_progress_callback),
            (context as *const MaintenanceProgress<'_>)
                .cast_mut()
                .cast(),
        );
    }
    MaintenanceProgressGuard(handle)
}

#[cfg(test)]
mod maintenance_progress_ffi_tests;

fn maintenance_sqlite_busy(error: &anyhow::Error) -> bool {
    error.downcast_ref::<SqliteContention>().is_some()
        || error
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|sqlite| {
                matches!(sqlite,
            rusqlite::Error::SqliteFailure(info, _) if matches!(info.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))
            })
}

fn maintenance_contention(error: &anyhow::Error) -> bool {
    error.downcast_ref::<SqliteContention>().is_some()
        || error.downcast_ref::<topology::StorageBusy>().is_some()
        || error.downcast_ref::<rusqlite::Error>().is_some_and(|sqlite| matches!(sqlite,
            rusqlite::Error::SqliteFailure(info, _) if matches!(info.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked | rusqlite::ErrorCode::OperationInterrupted)))
}

fn cleanup_release_candidate(tx: &Connection, revision: &str, kind: &str) -> Result<()> {
    let (candidate, parent, reference, children, child_key, key) = match kind {
        "class" => (
            "native_release_candidate_classes",
            "class_projections",
            "cid",
            &["class_relations", "classes"][..],
            "cid",
            "cid",
        ),
        "graph" => (
            "native_release_candidate_graphs",
            "graph_projections",
            "gid",
            &["graph_display_labels", "graph_nodes"][..],
            "gid",
            "gid",
        ),
        "version" => (
            "native_release_candidate_versions",
            "document_versions",
            "vid",
            &[
                "native_version_call_regions",
                "native_version_references",
                "native_version_capability_gaps",
                "native_version_macro_expansions",
                "native_version_capability_families",
                "native_version_calls",
                "native_version_control_regions",
                "native_version_header_items",
                "native_version_parameters",
                "native_version_headers",
                "native_version_ancestor_signature_types",
                "native_version_own_signature_types",
                "native_version_declaration_ancestors",
                "native_version_search_cards",
                "native_version_declarations",
                "native_version_coverage_roles",
            ][..],
            "vid",
            "vid",
        ),
        _ => unreachable!("fixed cleanup kind"),
    };
    // A release unit can retire many small candidates. Referenced candidates
    // need just the indexed EXISTS probe and an un-journal; large child trees
    // retain the candidate while small committed DELETE batches resume later.
    for _ in 0..64 {
        let candidate_id: Option<i64> = tx
            .query_row(
                &format!(
                    "SELECT {key} FROM {candidate} WHERE revision_id=?1 ORDER BY {key} LIMIT 1"
                ),
                [revision],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = candidate_id else {
            return Ok(());
        };
        let still_referenced: bool = tx.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM revision_documents WHERE {reference}=?1 LIMIT 1)"
            ),
            [id],
            |r| r.get(0),
        )?;
        if !still_referenced {
            // A projection absent from the manifest may still own another
            // projection. Journal its dependent before removing the parent.
            let dependent = match kind {
                "graph" => Some((
                    "class_projections",
                    "gid",
                    "native_release_candidate_classes",
                )),
                "version" => Some((
                    "graph_projections",
                    "vid",
                    "native_release_candidate_graphs",
                )),
                _ => None,
            };
            if let Some((table, field, queue)) = dependent {
                let child: Option<i64> = tx
                    .query_row(
                        &format!(
                            "SELECT {} FROM {table} WHERE {field}=?1 ORDER BY {} LIMIT 1",
                            if kind == "graph" { "cid" } else { "gid" },
                            if kind == "graph" { "cid" } else { "gid" }
                        ),
                        [id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(child) = child {
                    tx.execute(
                        &format!(
                            "INSERT OR IGNORE INTO {queue}(revision_id,{}) VALUES(?1,?2)",
                            if kind == "graph" { "cid" } else { "gid" }
                        ),
                        params![revision, child],
                    )?;
                    return Ok(());
                }
            }
            for child in children {
                // Self-referential declarations and control regions must be
                // removed together: a partial parent DELETE cannot commit with
                // references from still-present descendants.
                let self_referential = matches!(
                    *child,
                    "native_version_declarations" | "native_version_control_regions"
                );
                let changed = if self_referential {
                    tx.execute(&format!("DELETE FROM {child} WHERE {child_key}=?1"), [id])?
                } else if *child == "native_version_references" {
                    tx.execute(
                        "DELETE FROM native_version_references WHERE (vid,owner_syntax_id,ordinal) IN (
                         SELECT vid,owner_syntax_id,ordinal FROM native_version_references
                         WHERE vid=?1 ORDER BY owner_syntax_id,ordinal LIMIT 256)",
                        [id],
                    )?
                } else {
                    tx.execute(
                        &format!("DELETE FROM {child} WHERE rowid IN (SELECT rowid FROM {child} WHERE {child_key}=?1 LIMIT 256)"),
                        [id],
                    )?
                };
                if !self_referential && changed == 256 {
                    return Ok(());
                }
            }
            tx.execute(&format!("DELETE FROM {parent} WHERE {key}=?1"), [id])?;
        }
        tx.execute(
            &format!("DELETE FROM {candidate} WHERE revision_id=?1 AND {key}=?2"),
            params![revision, id],
        )?;
    }
    Ok(())
}

fn retention_due(now: i64, superseded_at: i64) -> bool {
    now.saturating_sub(superseded_at) >= 900
}

fn retention_clock_plausible(start: i64, wall: i64, elapsed: u64) -> bool {
    wall <= start
        .saturating_add(i64::try_from(elapsed).unwrap_or(i64::MAX))
        .saturating_add(5)
}

#[cfg(test)]
mod retention_clock_tests;

fn validate_supersessions(db: &Connection) -> Result<()> {
    let bad: i64 = db.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM native_revision_supersessions s
           LEFT JOIN native_revisions r ON r.id=s.revision_id
           CROSS JOIN index_metadata m
           WHERE r.id IS NULL OR typeof(s.superseded_at)!='integer'
             OR s.superseded_at NOT BETWEEN 0 AND 9007199254740991
             OR s.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision
           UNION ALL
           SELECT 1 FROM native_revisions r CROSS JOIN index_metadata m
           WHERE r.id!='pin:v1:'||m.index_generation||':'||m.index_revision
             AND NOT EXISTS(SELECT 1 FROM revision_capture_inputs c
               WHERE c.revision_id=r.id AND c.input_key='__released:v1')
             AND NOT EXISTS(SELECT 1 FROM native_revision_supersessions s WHERE s.revision_id=r.id)
         )",
        [],
        |r| r.get(0),
    )?;
    control_ensure!(
        bad == 0,
        "incompatible_index: invalid revision supersession inventory"
    );
    Ok(())
}

fn stamp_predecessor(db: &Connection, old: &str, now: i64) -> Result<()> {
    ensure!(
        db.execute(
            "INSERT INTO native_revision_supersessions(revision_id,superseded_at,state) VALUES(?1,?2,'retained')",
            params![old, now],
        )? == 1,
        "incompatible_index: predecessor supersession missing"
    );
    Ok(())
}

thread_local! {
    static READ_DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn read_deadline() -> Option<Instant> {
    READ_DEADLINE.with(std::cell::Cell::get)
}

/// Run one read under a single deadline (#142). Every SQLite busy wait of a
/// read-only index connection opened on this thread inside `read` draws on
/// that one deadline, so waits cannot stack per statement; when it passes,
/// SQLite reports BUSY and the read fails with typed `storage_busy`. Nested
/// scopes keep the earlier deadline.
pub fn with_read_deadline<T>(deadline: Instant, read: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            READ_DEADLINE.with(|cell| cell.set(self.0));
        }
    }
    let previous = read_deadline();
    let _restore = Restore(previous);
    let effective = previous.map_or(deadline, |earlier| earlier.min(deadline));
    READ_DEADLINE.with(|cell| cell.set(Some(effective)));
    read()
}

/// SQLite busy handler for read-scope connections: back off briefly while the
/// scope's deadline allows, then give up (BUSY). A connection used after its
/// scope ended falls back to a bounded wait (as `busy_timeout` would). A
/// spilled in-process publication is waited out on its own signal, for up to
/// `SPILLED_PUBLICATION_READ_WAIT` even past the scope's deadline (#674).
fn read_deadline_busy(attempt: i32) -> bool {
    // A spilled publication holds readers out until COMMIT (#210): wait for
    // that on its own signal, not the ordinary backoff (#674).
    if let Some(gate) = read_gate() {
        match gate.wait_for_spilled_publication(attempt) {
            SpillWait::NotBlocked => {}
            SpillWait::Cleared => return true,
            SpillWait::Expired => return false,
        }
    }
    let pause = Duration::from_millis((1_u64 << attempt.clamp(0, 4) as u32).min(20));
    let remaining = match read_deadline() {
        Some(deadline) => deadline.saturating_duration_since(Instant::now()),
        None => Duration::from_secs(5).saturating_sub(pause * attempt.max(0) as u32),
    };
    if remaining.is_zero() {
        return false;
    }
    std::thread::sleep(pause.min(remaining));
    true
}

/// Page cache of a read-only index connection, in KiB (SQLite's negative form).
const READ_CACHE_KIB: i64 = -64 * 1024;

fn open_index_marker_probe(
    path: &Path,
    writable: bool,
    busy_wait: Duration,
) -> Result<ProtectedSqliteConnection> {
    use rusqlite::OpenFlags;
    reject_sidecars(path, writable)?;
    verify_index_file(path)?;
    // The writer attaches a batch stage by `file:` URI with `mode=ro`, so it must parse URIs. The
    // main path is absolute and never starts with `file:`, so it is always taken literally.
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut db = protected_sqlite_open(path, flags)?;
    // Inside a read scope a read-only connection's waits share the scope's one
    // deadline (#142); otherwise each SQLite call waits up to `busy_wait`.
    // A standard read outside a scope uses the same handler with its own 5 s
    // budget, so it too waits on a spilled publication's own signal (#210, #674).
    if !writable
        && !busy_wait.is_zero()
        && (read_deadline().is_some() || busy_wait == Duration::from_secs(5))
    {
        storage_result(db.busy_handler(Some(read_deadline_busy)))?;
    } else {
        storage_result(db.busy_timeout(busy_wait))?;
    }
    storage_result(db.pragma_update(None, "temp_store", "MEMORY"))?;
    storage_result(db.pragma_update(None, "foreign_keys", "ON"))?;
    if writable {
        storage_result(db.pragma_update(None, "synchronous", "FULL"))?;
    } else {
        storage_result(db.pragma_update(None, "query_only", "ON"))?;
        // One selected document read touches the same native pages several
        // times (row budgets, byte budgets, then decoding). A
        // page cache that holds a document's working set serves those repeats
        // from memory. Negative is KiB; pages are allocated only as used, and
        // the cache is freed with the per-request connection. No mmap: an
        // mmap'd I/O error would be a signal, not a typed error.
        storage_result(db.pragma_update(None, "cache_size", READ_CACHE_KIB))?;
        // Per-document read statements stay prepared for the request.
        db.set_prepared_statement_cache_capacity(64);
    }
    let mode: String = storage_result(db.pragma_query_value(None, "journal_mode", |r| r.get(0)))?;
    control_ensure!(mode == "delete", "incompatible_index: journal mode");
    Ok(db)
}

/// Inspect only the bounded control marker, never historical evidence or schema objects.
fn read_index_format_marker(db: &Connection) -> Result<IndexFormatMarker> {
    let mut statement = storage_result(db.prepare(
        "SELECT typeof(schema_version),schema_version,typeof(extractor_version),
                length(CAST(extractor_version AS BLOB)),
                CASE WHEN length(CAST(extractor_version AS BLOB))<=256
                     THEN extractor_version END
         FROM index_metadata LIMIT 2",
    ))?;
    let mut rows = storage_result(statement.query([]))?;
    let row = storage_result(rows.next())?.ok_or_else(|| {
        anyhow::Error::from(ControlIntegrity(
            "incompatible_index: missing index metadata marker".into(),
        ))
    })?;
    let schema_type: String = row.get(0)?;
    let schema: i64 = row.get(1)?;
    let extractor_type: String = row.get(2)?;
    let length: i64 = row.get(3)?;
    let extractor: Option<String> = row.get(4)?;
    control_ensure!(
        schema_type == "integer"
            && extractor_type == "text"
            && (0..=256).contains(&length)
            && extractor
                .as_ref()
                .is_some_and(|s| s.len() == length as usize)
            && storage_result(rows.next())?.is_none(),
        "incompatible_index: malformed index metadata marker"
    );
    Ok(IndexFormatMarker {
        schema_version: schema,
        extractor_version: extractor.expect("typed extractor checked"),
    })
}

fn open_index(path: &Path, writable: bool) -> Result<ProtectedSqliteConnection> {
    // Request-path schema/read admission waits through a normal writer commit.
    // The finite busy timeout is per SQLite call; the accepted FIFO request
    // keeps its durable ID if contention outlives this call.
    let db = open_index_marker_probe(path, writable, Duration::from_secs(5))?;
    let version: u32 = storage_result(db.pragma_query_value(None, "user_version", |r| r.get(0)))?;
    ensure!(
        version <= DATABASE_SCHEMA_VERSION,
        "incompatible_index: unsupported newer schema cannot be rebaselined"
    );
    // Earlier derived schemas are disposable regardless of their metadata layout
    // or recorded root identity (Decision 0006 §2).
    if (1..DATABASE_SCHEMA_VERSION).contains(&version) {
        return Err(ObsoleteIndexFormat::EarlierSchema(version).into());
    }
    let marker = read_index_format_marker(&db)?;
    ensure!(
        marker.schema_version <= i64::from(DATABASE_SCHEMA_VERSION),
        "incompatible_index: unsupported newer schema cannot be rebaselined"
    );
    if marker.is_obsolete() {
        return Err(ObsoleteIndexFormat::Metadata(marker).into());
    }
    control_ensure!(
        version == DATABASE_SCHEMA_VERSION,
        "incompatible_index: unsupported disposable schema version"
    );
    storage_result(db.prepare(
        "SELECT index_generation,index_revision,indexed_at,stats,diagnostics FROM index_metadata",
    ))?;
    storage_result(db.prepare(
        "SELECT revision_id,language,path,vid,gid,cid,class_complete FROM revision_documents",
    ))?;
    storage_result(
        db.prepare("SELECT vid,id,language,path,content_hash,source_bytes FROM document_versions"),
    )?;
    storage_result(
        db.prepare("SELECT gid,vid,language,class_extraction_state,class_summary_payload FROM graph_projections"),
    )?;
    storage_result(db.prepare("SELECT gid,id,name,kind FROM graph_nodes"))?;
    storage_result(db.prepare("SELECT gid,id,label FROM graph_display_labels"))?;
    storage_result(db.prepare("SELECT cid,gid FROM class_projections"))?;
    storage_result(db.prepare("SELECT cid,id,payload FROM classes"))?;
    storage_result(db.prepare("SELECT cid,id,payload FROM class_relations"))?;
    validate_cache_shape(&db)?;
    Ok(db)
}

/// A fault in the unpublished scratch spool is not evidence that index.db is
/// corrupt. Do not retain a SQLite/JSON source in this wrapper: the live-index
/// recovery classifier examines the full error chain.
#[derive(Debug)]
struct NativeSpoolReadFailure(String);
impl std::fmt::Display for NativeSpoolReadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "native_spool_failure: {}", self.0)
    }
}
impl std::error::Error for NativeSpoolReadFailure {}
fn native_spool_read_failure(error: anyhow::Error) -> anyhow::Error {
    NativeSpoolReadFailure(format!("{error:#}")).into()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryClass {
    Rebuild,
    RecreatePending,
    Hard,
}
fn recovery_class(error: &anyhow::Error) -> RecoveryClass {
    if error.downcast_ref::<ExceptionalIndexFormat>().is_some() {
        return RecoveryClass::RecreatePending;
    }
    if error.downcast_ref::<ObsoleteIndexFormat>().is_some() {
        return RecoveryClass::RecreatePending;
    }
    if error.is::<NativeProducerIncompatible>()
        || error.downcast_ref::<SelectedIntegrity>().is_some()
        || error.downcast_ref::<ControlIntegrity>().is_some()
    {
        return RecoveryClass::Rebuild;
    }
    if let Some(sqlite) = error.downcast_ref::<rusqlite::Error>() {
        return match sqlite {
            rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::Utf8Error(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::QueryReturnedNoRows
            | rusqlite::Error::QueryReturnedMoreThanOneRow => RecoveryClass::Rebuild,
            rusqlite::Error::SqliteFailure(info, _)
                if matches!(
                    info.code,
                    rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
                ) =>
            {
                RecoveryClass::RecreatePending
            }
            _ => RecoveryClass::Hard,
        };
    }
    RecoveryClass::Hard
}
#[derive(Debug)]
pub(crate) struct OptionalHintExpired;
impl std::fmt::Display for OptionalHintExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("optional hint work budget expired")
    }
}
impl std::error::Error for OptionalHintExpired {}

pub(crate) fn optional_hint_check(progress: Option<&dyn Fn() -> bool>) -> Result<()> {
    if progress.is_some_and(|expired| expired()) {
        return Err(OptionalHintExpired.into());
    }
    Ok(())
}

/// Opt-in, best-effort diagnostic stage; never carries IDs, paths, or pins.
pub(crate) fn index_diagnostic_stage(stage: &'static str) {
    if std::env::var("TRELLIS_INDEX_DIAGNOSTICS").as_deref() == Ok("1") {
        use std::io::Write as _;
        let stderr = std::io::stderr();
        let mut locked = stderr.lock();
        let _ = writeln!(locked, "index-phase {stage}");
    }
}
/// Only direct typed SQLite BUSY/LOCKED from terminal selected status reads.
/// A wrapped cause can belong to a higher-priority guard and is not retryable.
pub fn terminal_status_sqlite_contention(error: &anyhow::Error) -> bool {
    // Inspect only the outermost error. A direct rusqlite::Error may itself
    // expose a natural ffi::Error source; that is not an external guard context.
    let Some(direct) = error.chain().next() else {
        return false;
    };
    direct.downcast_ref::<SqliteContention>().is_some()
        || matches!(
            direct.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(info, _))
                if matches!(
                    info.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        )
}

#[cfg(test)]
mod admit_once_tests;
#[cfg(test)]
mod control_memo_tests;
#[cfg(test)]
mod published_admission_tests;
#[cfg(test)]
mod terminal_status_contention_tests;
#[cfg(test)]
thread_local! {
    /// Full status validations run on this thread; tests assert one per response.
    static STATUS_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A SQLite error from a full disk or a failed read or write.
fn storage_fault(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(info, _))
                if matches!(info.code,
                    rusqlite::ErrorCode::DiskFull | rusqlite::ErrorCode::SystemIoFailure))
    })
}

/// SQLite reported a full disk (SQLITE_FULL) while writing staged or published rows. The
/// request settles `storage_full`; the full cause stays in the error chain for diagnostics.
#[derive(Debug)]
pub struct StorageFull(());

impl std::fmt::Display for StorageFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("storage_full: database or disk is full")
    }
}

impl std::error::Error for StorageFull {}

/// Types a SQLITE_FULL anywhere in `error`'s chain as `StorageFull`; any other error is returned
/// unchanged.
pub(crate) fn typed_storage_full(error: anyhow::Error) -> anyhow::Error {
    let full = error.chain().any(|cause| {
        matches!(cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(info, _))
                if info.code == rusqlite::ErrorCode::DiskFull)
    });
    if full && !error.is::<StorageFull>() {
        error.context(StorageFull(()))
    } else {
        error
    }
}

/// Publication contention only. A cached-claim mismatch or unresolved
/// completion also uses the `storage_busy` prefix, but is not a retryable
/// SQLite/lock conflict and must never be silently requeued.
pub(crate) fn transient_storage_contention(error: &anyhow::Error) -> bool {
    if error.chain().any(|cause| {
        cause.downcast_ref::<topology::StorageBusy>().is_some()
            || cause.downcast_ref::<SqliteContention>().is_some()
            || cause.downcast_ref::<RebuildInProgress>().is_some()
            || matches!(cause.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(info, _))
                    if matches!(info.code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))
    }) {
        return true;
    }
    matches!(
        error.to_string().as_str(),
        "storage_busy: SQLite lock contention"
            | "storage_busy: index journal sidecar present"
            | "storage_busy: requests.db initialization in progress"
    )
}

/// A `storage_busy` error is never an accepted client's terminal failure,
/// even if its subtype is an invariant error rather than retryable contention.
pub(crate) fn nonterminal_storage_busy(error: &anyhow::Error) -> bool {
    transient_storage_contention(error) || error.to_string().starts_with("storage_busy")
}

/// A read-only CLI command may retry direct SQLite contention and exact
/// operational sidecar/initialization contention, but never a wrapped root,
/// incarnation, pin or selected-integrity guard or an invariant-busy string.
pub fn cli_read_retryable_contention(error: &anyhow::Error) -> bool {
    terminal_status_sqlite_contention(error)
        || error
            .chain()
            .next()
            .is_some_and(|direct| direct.downcast_ref::<topology::StorageBusy>().is_some())
        || (error.chain().count() == 1
            && matches!(
                error.to_string().as_str(),
                "storage_busy: index journal sidecar present"
                    | "storage_busy: requests.db initialization in progress"
            ))
}

/// A terminal typed error after the CLI read/admission wait expires. It is
/// distinct from a direct SQLite failure because sidecar contention also waits.
#[derive(Debug)]
pub struct CliReadBusy;

impl std::fmt::Display for CliReadBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("storage_busy: CLI read contention wait expired")
    }
}

impl std::error::Error for CliReadBusy {}

pub fn cli_read_busy_expired() -> anyhow::Error {
    CliReadBusy.into()
}

/// A transient SQLite writer-lock conflict, distinct from invariant-busy
/// control errors. The private constructor admits only exact SQLite BUSY/LOCKED.
#[derive(Debug)]
pub struct SqliteContention(());

impl std::fmt::Display for SqliteContention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("storage_busy: SQLite lock contention")
    }
}

impl std::error::Error for SqliteContention {}

const HOT_INDEX_JOURNAL: &str = "recovery_required: hot index journal";

/// SQLite refused a read-only connection because `index.db-journal` looked hot.
#[derive(Debug)]
struct HotIndexJournal;

impl std::fmt::Display for HotIndexJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(HOT_INDEX_JOURNAL)
    }
}

impl std::error::Error for HotIndexJournal {}

/// A read-only hot-journal verdict can be a false positive (SQLite ticket
/// #3883, #183): SQLite saw a live writer's journal, then the writer rolled
/// back, deleting it and dropping RESERVED before SQLite looked for a RESERVED
/// holder, so the vanished journal read as hot. If the journal is no longer
/// hot by SQLite's own test (a non-empty first byte), the verdict was
/// contention: wait as a busy handler would and retry `read`, then report typed
/// contention once `busy_wait` (or the read scope's deadline) is spent. A
/// journal that is still hot keeps the verdict.
fn retry_stale_hot_journal<T>(
    index: &Path,
    busy_wait: Duration,
    mut read: impl FnMut() -> Result<T>,
) -> Result<T> {
    let deadline = Instant::now() + busy_wait;
    let mut attempt = 0;
    loop {
        match read() {
            Err(error)
                if error.downcast_ref::<HotIndexJournal>().is_some()
                    && !sqlite_journal_may_be_hot(index)? =>
            {
                let waited = if read_deadline().is_some() {
                    read_deadline_busy(attempt)
                } else {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let pause = Duration::from_millis((1_u64 << attempt.clamp(0, 4)).min(20));
                    std::thread::sleep(pause.min(remaining));
                    !remaining.is_zero()
                };
                if !waited {
                    return Err(SqliteContention(()).into());
                }
                attempt += 1;
            }
            other => return other,
        }
    }
}

/// Take the read snapshot of a deferred transaction on a read-only index
/// connection: its first read acquires SHARED, the one point where SQLite's
/// hot-journal check runs. Later reads in the transaction keep that lock.
/// `busy_wait` matches the connection's own SQLite busy wait.
fn begin_read_snapshot(db: &Connection, index: &Path, busy_wait: Duration) -> Result<()> {
    retry_stale_hot_journal(index, busy_wait, || {
        storage_result(db.pragma_query_value(None, "schema_version", |row| row.get::<_, i64>(0)))
            .map(|_| ())
    })
}

/// Whether `index.db-journal` may be hot: starting with SQLite's journal
/// magic. A journal shorter than the magic is cold. An otherwise unreadable
/// journal counts, so its recovery attempt reports a typed deferral instead of
/// skipping it.
fn hot_index_journal_present(index: &Path) -> Result<bool> {
    use std::io::Read;
    const MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
    let journal = index.with_file_name("index.db-journal");
    match std::fs::symlink_metadata(&journal) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
        Ok(meta) if meta.len() == 0 => return Ok(false),
        Ok(_) => {}
    }
    let mut magic = [0u8; 8];
    match std::fs::File::open(&journal).and_then(|mut file| file.read_exact(&mut magic)) {
        Ok(()) => Ok(magic == MAGIC),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(_) => Ok(true),
    }
}

/// SQLite's hot test on `index.db-journal` without its lock check: present
/// with a non-zero first byte. An unreadable journal counts as hot.
fn sqlite_journal_may_be_hot(index: &Path) -> Result<bool> {
    Ok(journal_may_be_hot(
        &index.with_file_name("index.db-journal"),
    ))
}

/// SQLite's hot test on one rollback journal, without its lock check.
fn journal_may_be_hot(journal: &Path) -> bool {
    use std::io::Read;
    let mut first = [0u8; 1];
    match std::fs::File::open(journal).and_then(|mut file| file.read(&mut first)) {
        Ok(read) => read == 1 && first[0] != 0,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

fn storage_result<T>(result: rusqlite::Result<T>) -> Result<T> {
    match result {
        Err(rusqlite::Error::SqliteFailure(info, _))
            if info.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK =>
        {
            Err(HotIndexJournal.into())
        }
        Err(rusqlite::Error::SqliteFailure(info, _))
            if matches!(
                info.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            match read_gate_blocked() {
                Some(rebuild) => Err(rebuild.into()),
                None => Err(SqliteContention(()).into()),
            }
        }
        other => Ok(other?),
    }
}
#[cfg(test)]
mod digest_blob_tests;
#[cfg(test)]
mod rebuild_in_progress_tests;
#[cfg(test)]
mod sqlite_contention_type_tests;

fn json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}
fn check_cancel(cancel: &CancelFlag) -> Result<()> {
    ensure!(
        !cancel.load(Ordering::Acquire),
        "index publication cancelled"
    );
    Ok(())
}

fn validate_graph(graph: &Graph, cancel: &CancelFlag) -> Result<IndexStats> {
    let mut files = BTreeMap::new();
    for file in &graph.files {
        check_cancel(cancel)?;
        ensure!(
            !file.path.is_empty()
                && !Path::new(&file.path).is_absolute()
                && !file.path.split('/').any(|p| p == ".." || p.is_empty()),
            "invalid source path"
        );
        let mut lines = vec![0usize];
        lines.extend(
            file.text
                .bytes()
                .enumerate()
                .filter_map(|(i, b)| (b == b'\n').then_some(i + 1)),
        );
        ensure!(
            files.insert(file.path.as_str(), (file, lines)).is_none(),
            "duplicate file path"
        );
    }
    let span = |path: &str, range: &SourceRange| -> Result<()> {
        let (file, lines) = files
            .get(path)
            .context("graph references missing source file")?;
        ensure!(
            range.start_byte <= range.end_byte
                && range.end_byte <= file.text.len()
                && file.text.is_char_boundary(range.start_byte)
                && file.text.is_char_boundary(range.end_byte),
            "invalid source byte span"
        );
        for (byte, line, column) in [
            (range.start_byte, range.start_line, range.start_column),
            (range.end_byte, range.end_line, range.end_column),
        ] {
            let index = lines.partition_point(|start| *start <= byte) - 1;
            ensure!(
                line == index + 1 && column == byte - lines[index] + 1,
                "invalid source line/column span"
            );
        }
        Ok(())
    };
    let id = |id: &str| -> Result<()> {
        ensure!(
            !id.is_empty() && id.len() <= 8192 && !id.contains('\0'),
            "invalid graph id"
        );
        Ok(())
    };
    let mut nodes = BTreeMap::new();
    for node in &graph.nodes {
        check_cancel(cancel)?;
        id(&node.id)?;
        span(&node.path, &node.range)?;
        ensure!(
            nodes.insert(node.id.as_str(), node).is_none(),
            "duplicate node id"
        );
    }
    for node in &graph.nodes {
        if let Some(parent) = &node.parent {
            ensure!(nodes.contains_key(parent.as_str()), "dangling node parent");
        }
    }
    let mut regions = BTreeMap::new();
    for region in &graph.regions {
        check_cancel(cancel)?;
        id(&region.id)?;
        span(&region.path, &region.range)?;
        ensure!(
            nodes.contains_key(region.owner.as_str()),
            "dangling region owner"
        );
        ensure!(
            regions.insert(region.id.as_str(), region).is_none(),
            "duplicate region id"
        );
    }
    for region in &graph.regions {
        if let Some(parent) = &region.parent {
            ensure!(
                regions
                    .get(parent.as_str())
                    .is_some_and(|r| r.owner == region.owner),
                "dangling or foreign region parent"
            );
        }
    }
    let mut calls = BTreeSet::new();
    let mut stats = graph.stats.clone();
    stats.files = graph.files.len();
    stats.symbols = graph.nodes.len();
    stats.calls = graph.calls.len();
    stats.regions = graph.regions.len();
    stats.internal = 0;
    stats.external = 0;
    stats.unresolved = 0;
    stats.ambiguous = 0;
    ensure!(
        stats.parse_error_files <= stats.files,
        "parse error count exceeds source files"
    );
    for call in &graph.calls {
        check_cancel(cancel)?;
        id(&call.id)?;
        span(&call.path, &call.range)?;
        ensure!(calls.insert(call.id.as_str()), "duplicate call id");
        ensure!(
            nodes.contains_key(call.caller.as_str()),
            "dangling call caller"
        );
        // A call is a source-witnessed terminal occurrence, never a graph edge.
        // Production indexers project validated native IDs; shape-only Store
        // fixtures exercise graph integrity without replaying the extractor.
        stats.unresolved += 1;
        for region in &call.regions {
            ensure!(
                regions
                    .get(region.as_str())
                    .is_some_and(|r| r.owner == call.caller),
                "dangling or foreign call region"
            );
        }
    }
    Ok(stats)
}

pub(crate) fn class_metadata(
    db: &Connection,
    selected: &ReadRevision,
) -> Result<(Vec<String>, bool)> {
    let length: i64 = db.query_row(
        "SELECT length(CAST(class_warnings AS BLOB)) FROM native_revisions WHERE id=?1",
        [&selected.key],
        |r| r.get(0),
    )?;
    selected_ensure!(
        (0..=256 * 1024).contains(&length),
        "incompatible_index: class catalog byte budget exceeded"
    );
    let (warnings, mut truncated): (String, bool) = db.query_row(
        "SELECT class_warnings,class_truncated FROM native_revisions WHERE id=?1",
        [&selected.key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let warnings: Vec<String> = serde_json::from_str(&warnings).context(SelectedIntegrity(
        "incompatible_index: stored JSON decode failed".into(),
    ))?;
    let mut bytes = 0;
    let mut visible = Vec::new();
    for warning in warnings {
        bytes += serde_json::to_vec(&warning)?.len() + 1;
        if bytes > 256 * 1024 {
            truncated = true;
            visible.push("Further catalog warnings omitted by the presentation byte limit.".into());
            break;
        }
        visible.push(warning);
    }
    Ok((visible, truncated))
}

fn v8_id(prefix: &str, domain: &[u8], value: serde_json::Value) -> String {
    format!(
        "{prefix}:{}",
        crate::native_ids::digest(domain, &crate::native_ids::canonical(&value))
    )
}
#[derive(Clone)]
struct V8DocumentProjection {
    version_id: String,
    graph_id: String,
    class_id: String,
    graph_hash: String,
    class_hash: String,
}

// Group immutable publication facts once, outside the IMMEDIATE writer transaction.
// The original slices retain source order; projection hashing applies its own ID order.
#[derive(Default)]
struct PublicationRows<'a> {
    nodes: Vec<&'a Symbol>,
    calls: Vec<&'a CallSite>,
    regions: Vec<&'a ControlRegion>,
    classes: Vec<&'a crate::model::ClassDefinition>,
    relations: Vec<&'a crate::model::ClassRelation>,
    native_declarations: Vec<&'a crate::native_records::Declaration>,
    native_calls: Vec<&'a crate::native_records::Call>,
    native_regions: Vec<&'a crate::native_records::ControlRegion>,
    native_references: Vec<&'a crate::native_records::Reference>,
    capability_report: Option<&'a crate::native_records::CapabilityReport>,
}
fn publication_native_witness(
    document: &crate::native_records::Document,
    producer: &crate::native_records::Producer,
    coverage: &crate::native_records::Coverage,
    grouped: &PublicationRows<'_>,
) -> Result<String> {
    crate::native_records::document_witness(
        document,
        producer,
        coverage,
        grouped.native_declarations.iter().copied(),
        grouped.native_calls.iter().copied(),
        grouped.native_regions.iter().copied(),
        grouped.native_references.iter().copied(),
        grouped
            .capability_report
            .context("native capability report missing")?,
    )
}

#[cfg(test)]
#[test]
fn publication_witness_requires_capability_report() {
    use crate::native_records::{Coverage, Document, DocumentKey, Producer};

    let document = Document {
        key: DocumentKey {
            source_set_id: "source-set".into(),
            language: "javascript".into(),
            path: "a.js".into(),
        },
        revision_id: "revision".into(),
        content_hash: "a".repeat(64),
        byte_length: 0,
    };
    let producer = Producer {
        id: crate::native_records::PRODUCER.into(),
        version: crate::native_records::NATIVE_VERSION.into(),
        executable_hash: "e".repeat(64),
        kind: "native".into(),
        languages: vec!["javascript".into()],
        position_encoding: "utf8".into(),
    };
    let coverage = Coverage {
        producer_id: producer.id.clone(),
        language: document.key.language.clone(),
        source_set_id: document.key.source_set_id.clone(),
        document_path: document.key.path.clone(),
        revision_id: document.revision_id.clone(),
        requested: true,
        selected: true,
        state: "complete".into(),
        supported_roles: Vec::new(),
        observed_roles: Vec::new(),
        diagnostic: None,
    };
    let error =
        publication_native_witness(&document, &producer, &coverage, &PublicationRows::default())
            .unwrap_err();
    assert_eq!(error.to_string(), "native capability report missing");
}

fn publication_rows<'a>(
    graph: &'a Graph,
    native: &'a crate::native_records::Artifact,
    classes: &'a crate::class_catalog::Catalog,
) -> Result<BTreeMap<&'a str, PublicationRows<'a>>> {
    let mut rows = BTreeMap::<&str, PublicationRows>::new();
    for file in &graph.files {
        ensure!(
            rows.insert(&file.path, PublicationRows::default())
                .is_none(),
            "duplicate graph path"
        );
    }
    for node in &graph.nodes {
        rows.get_mut(node.path.as_str())
            .context("graph node path missing")?
            .nodes
            .push(node);
    }
    for call in &graph.calls {
        rows.get_mut(call.path.as_str())
            .context("graph call path missing")?
            .calls
            .push(call);
    }
    for region in &graph.regions {
        rows.get_mut(region.path.as_str())
            .context("graph region path missing")?
            .regions
            .push(region);
    }
    let mut owners = BTreeMap::new();
    for class in &classes.classes {
        rows.get_mut(class.symbol.path.as_str())
            .context("class path missing")?
            .classes
            .push(class);
        ensure!(
            owners
                .insert(class.symbol.id.as_str(), class.symbol.path.as_str())
                .is_none(),
            "duplicate class owner"
        );
    }
    for relation in &classes.relations {
        let path = owners
            .get(relation.owner.as_str())
            .context("class relation owner missing")?;
        rows.get_mut(path)
            .context("class relation path missing")?
            .relations
            .push(relation);
    }
    for decl in &native.declarations {
        rows.get_mut(decl.document.path.as_str())
            .context("native declaration path missing")?
            .native_declarations
            .push(decl);
    }
    for call in &native.calls {
        rows.get_mut(call.document.path.as_str())
            .context("native call path missing")?
            .native_calls
            .push(call);
    }
    for region in &native.control_regions {
        rows.get_mut(region.document.path.as_str())
            .context("native control path missing")?
            .native_regions
            .push(region);
    }
    for reference in &native.references {
        rows.get_mut(reference.document.path.as_str())
            .context("native reference path missing")?
            .native_references
            .push(reference);
    }
    for report in &native.capability_reports {
        let grouped = rows
            .get_mut(report.document.path.as_str())
            .context("native capability path missing")?;
        ensure!(
            grouped.capability_report.replace(report).is_none(),
            "duplicate native capability report"
        );
    }
    Ok(rows)
}

// Catalog composition has global limits and warnings, while each SQL family
// and projection hash uses only rows owned by the current document.
/// Each relation's owner document, in `catalog.relations` order. Composition
/// groups relations by owner document (a Rust `impl Trait for T` relation may
/// sit in another file than T).
fn relation_owner_paths(catalog: &crate::class_catalog::Catalog) -> Vec<&str> {
    let owners: BTreeMap<&str, &str> = catalog
        .classes
        .iter()
        .map(|c| (c.symbol.id.as_str(), c.symbol.path.as_str()))
        .collect();
    catalog
        .relations
        .iter()
        .map(|r| {
            owners
                .get(r.owner.as_str())
                .copied()
                .unwrap_or(r.path.as_str())
        })
        .collect()
}
fn stream_document_classes(
    catalog: &crate::class_catalog::Catalog,
    owner_paths: &[&str],
    path: &str,
) -> crate::class_catalog::Catalog {
    // CatalogComposer::finish sorts both vectors by document path before their
    // within-document key (the same order as Catalog::compose). Keep that
    // invariant if either composer changes: partition_point requires it.
    // Find that path's range without rescanning the
    // bounded workspace catalog for each streamed document.
    let first_class = catalog
        .classes
        .partition_point(|c| c.symbol.path.as_str() < path);
    let first_relation = owner_paths.partition_point(|owner| *owner < path);
    crate::class_catalog::Catalog {
        classes: catalog.classes[first_class..]
            .iter()
            .take_while(|c| c.symbol.path == path)
            .cloned()
            .collect(),
        relations: catalog.relations[first_relation..]
            .iter()
            .zip(&owner_paths[first_relation..])
            .take_while(|(_, owner)| **owner == path)
            .map(|(r, _)| r.clone())
            .collect(),
        warnings: Vec::new(),
        truncated: catalog.truncated,
        ..Default::default()
    }
}

fn v8_class_projection(graph_id: &str, grouped: &PublicationRows<'_>) -> (String, String) {
    let mut selected_classes = grouped.classes.clone();
    selected_classes.sort_by(|a, b| a.symbol.id.cmp(&b.symbol.id));
    let mut selected_relations = grouped.relations.clone();
    selected_relations.sort_by(|a, b| a.id.cmp(&b.id));
    let class_hash = v8_id(
        "",
        b"trellis.class-projection.v1\0",
        serde_json::json!({
            "graphProjectionId": graph_id,
            "classes": selected_classes, "relations": selected_relations,
        }),
    );
    let class_hash = class_hash.trim_start_matches(':').to_owned();
    let class_id = format!("class-projection:v1:{class_hash}");
    (class_id, class_hash)
}

fn v8_document_projection(
    file: &SourceFile,
    native: &crate::native_records::Artifact,
    grouped: &PublicationRows<'_>,
) -> Result<V8DocumentProjection> {
    let context = crate::native_records::native_extraction_context(
        &native.producer,
        &file.language,
        &native.revision,
    )?;
    let version_id = v8_id(
        "document:v1",
        b"trellis.document-version.v1\0",
        serde_json::json!({
            "sourceSetId": native.source_set.id, "language": file.language, "path": file.path,
            "contentHash": file.hash, "extractionContext": context,
            "producerId": native.producer.id, "producerVersion": native.producer.version,
        }),
    );
    let mut nodes = grouped.nodes.clone();
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    let mut calls = grouped.calls.clone();
    calls.sort_by(|a, b| a.id.cmp(&b.id));
    let mut regions = grouped.regions.clone();
    regions.sort_by(|a, b| a.id.cmp(&b.id));
    let graph_hash = v8_id(
        "",
        b"trellis.graph-projection.v1\0",
        serde_json::json!({
            "documentVersionId": version_id,
            "nodes": nodes, "calls": calls, "regions": regions,
        }),
    );
    let graph_hash = graph_hash.trim_start_matches(':').to_owned();
    let graph_id = format!("graph:v1:{graph_hash}");
    let (class_id, class_hash) = v8_class_projection(&graph_id, grouped);
    Ok(V8DocumentProjection {
        version_id,
        graph_id,
        class_id,
        graph_hash,
        class_hash,
    })
}

// Reuse decisions are made against one authenticated head before BEGIN IMMEDIATE.
// The writer checks the witnessed pin again under its CAS before using these IDs.
#[derive(Clone, Copy, Debug, Default)]
struct ReusedFamilies {
    native: bool,
    graph: bool,
    class: bool,
}

#[derive(Default)]
struct PreflightReuse {
    pin: Option<IndexPin>,
    families: BTreeMap<String, ReusedFamilies>,
    // The fast local route carries IDs only from the selected validated head.
    // No unchanged occurrence row is decoded or re-derived for publication.
    existing_ids: BTreeMap<String, V8DocumentProjection>,
}

pub(crate) struct LocalPrepared {
    pub(crate) changed_paths: BTreeSet<String>,
    removed_paths: BTreeSet<String>,
    pub(crate) native: crate::native_records::Artifact,
    prior_pin: IndexPin,
    prior_ids: BTreeMap<String, V8DocumentProjection>,
    prior_coverage: BTreeMap<String, crate::native_records::Coverage>,
    prior_summaries: BTreeMap<String, crate::class_catalog::FileSummary>,
    prior_class_complete: BTreeMap<String, bool>,
    old_stats: IndexStats,
    old_diagnostics: Vec<Diagnostic>,
    old_changed_counts: (usize, usize, usize),
}
impl LocalPrepared {
    /// Rust impl blocks merge into classes of other documents (#452). A changed,
    /// removed or previously incomplete Rust document therefore recomposes the
    /// revision from every stored F, and no prior class projection is reused
    /// without comparing its recomposed rows.
    fn recomposes_rust(&self) -> bool {
        let rust = |path: &String| path.ends_with(".rs");
        self.changed_paths
            .iter()
            .chain(&self.removed_paths)
            .any(rust)
            || self.prior_class_complete.iter().any(|(path, complete)| {
                rust(path) && !complete && !self.changed_paths.contains(path)
            })
    }
}
impl PreflightReuse {
    fn for_path(&self, path: &str) -> ReusedFamilies {
        self.families.get(path).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowByteCount {
    pub rows: u64,
    pub bytes: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WriterCounters {
    pub manifest: RowByteCount,
    pub native: RowByteCount,
    pub graph: RowByteCount,
    pub class: RowByteCount,
    pub total: RowByteCount,
    pub reused_occurrence_reads: u64,
}
impl WriterCounters {
    fn record(&mut self, family: &str, values: &[&dyn rusqlite::ToSql]) -> Result<()> {
        use rusqlite::types::{ToSqlOutput, Value, ValueRef};
        let mut bytes = 0u64;
        for value in values {
            bytes += match value.to_sql()? {
                ToSqlOutput::Borrowed(ValueRef::Null) | ToSqlOutput::Owned(Value::Null) => 0,
                ToSqlOutput::Borrowed(ValueRef::Integer(_) | ValueRef::Real(_))
                | ToSqlOutput::Owned(Value::Integer(_) | Value::Real(_)) => 8,
                ToSqlOutput::Borrowed(ValueRef::Text(v) | ValueRef::Blob(v)) => v.len() as u64,
                ToSqlOutput::Owned(Value::Text(v)) => v.len() as u64,
                ToSqlOutput::Owned(Value::Blob(v)) => v.len() as u64,
                _ => anyhow::bail!("unsupported SQLite writer counter value"),
            };
        }
        let group = match family {
            "manifest" => &mut self.manifest,
            "native" => &mut self.native,
            "graph" => &mut self.graph,
            "class" => &mut self.class,
            _ => anyhow::bail!("unknown writer counter family"),
        };
        group.rows += 1;
        group.bytes += bytes;
        self.total.rows += 1;
        self.total.bytes += bytes;
        Ok(())
    }
}

// New and historical version/projection IDs are canonical. A changed document
// can collide with retained history; those non-preflight collisions are compared
// before reuse rather than silently accepting corrupt or incomplete evidence.
#[derive(Default)]
struct ImmutableAppend {
    shapes: HashMap<String, ImmutableShape>,
    reused: BTreeMap<String, BTreeSet<String>>,
    expected: BTreeMap<(String, String), i64>,
    counters: WriterCounters,
}
/// One immutable insert statement's table, key and derived statement text, built
/// once per statement rather than once per row.
struct ImmutableShape {
    table: String,
    columns: usize,
    keys: Vec<usize>,
    /// `SELECT EXISTS` on the natural key, bound to the key values in key order.
    probe: String,
    /// `SELECT EXISTS` on every column, bound to the whole row.
    exact: String,
    /// The caller's insert with `ON CONFLICT(<natural key>) DO NOTHING`.
    upsert: String,
    /// The parent surrogate lookup of the three projection parents.
    parent: Option<&'static str>,
}
impl ImmutableShape {
    fn new(db: &Connection, sql: &str) -> Result<Self> {
        let table = ImmutableAppend::table(sql)?;
        let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
        let mut columns = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(1)?, row.get::<_, i64>(5)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Parent surrogates are SQLite rowids, not caller-supplied values.
        // Equality and dedupe still use the canonical natural key.
        if matches!(
            table,
            "document_versions" | "graph_projections" | "class_projections"
        ) {
            columns.remove(0);
        }
        let keys = if matches!(table, "graph_projections") {
            vec![2] // graph_hash
        } else if matches!(table, "class_projections") {
            vec![1] // content_hash
        } else if table == "document_versions" {
            vec![0] // id
        } else {
            columns
                .iter()
                .enumerate()
                .filter(|(_, (_, order))| *order > 0)
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        ensure!(
            !keys.is_empty(),
            "incompatible_index: immutable table has no key"
        );
        let names = columns.drain(..).map(|(name, _)| name).collect::<Vec<_>>();
        let predicate = |indices: &mut dyn Iterator<Item = (usize, usize)>| {
            indices
                .map(|(parameter, i)| format!("{} IS ?{}", names[i], parameter + 1))
                .collect::<Vec<_>>()
                .join(" AND ")
        };
        let key_predicate = predicate(&mut keys.iter().copied().enumerate());
        let row_predicate = predicate(&mut (0..names.len()).map(|i| (i, i)));
        let insert = sql.trim_end();
        ensure!(
            insert.starts_with("INSERT INTO ")
                && insert.ends_with(')')
                && !insert.to_ascii_uppercase().contains(" ON CONFLICT"),
            "incompatible_index: immutable insert is not a plain INSERT .. VALUES"
        );
        let key_columns = keys
            .iter()
            .map(|i| names[*i].as_str())
            .collect::<Vec<_>>()
            .join(",");
        Ok(Self {
            table: table.to_owned(),
            columns: names.len(),
            probe: format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE {key_predicate})"),
            exact: format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE {row_predicate})"),
            upsert: format!("{insert} ON CONFLICT({key_columns}) DO NOTHING"),
            parent: match table {
                "document_versions" => Some("SELECT vid FROM document_versions WHERE id=?1"),
                "graph_projections" => {
                    Some("SELECT gid FROM graph_projections WHERE graph_hash=?1")
                }
                "class_projections" => {
                    Some("SELECT cid FROM class_projections WHERE content_hash=?1")
                }
                _ => None,
            },
            keys,
        })
    }
}
impl ImmutableAppend {
    fn insert_manifest(
        &mut self,
        db: &Connection,
        sql: &str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<()> {
        ensure!(
            db.execute(sql, values)? == 1,
            "incompatible_index: missing manifest row"
        );
        self.counters.record("manifest", values)
    }
    fn table(sql: &str) -> Result<&str> {
        let table = sql
            .split_whitespace()
            .nth(2)
            .context("missing immutable table")?
            .split('(')
            .next()
            .context("missing immutable table name")?;
        ensure!(
            matches!(
                table,
                "native_producers"
                    | "native_producer_languages"
                    | "native_source_sets"
                    | "native_source_set_languages"
                    | "native_source_set_dependencies"
                    | "document_versions"
                    | "graph_projections"
                    | "class_projections"
                    | "graph_nodes"
                    | "graph_display_labels"
                    | "classes"
                    | "class_relations"
                    | "native_version_coverage_roles"
                    | "native_version_search_cards"
                    | "native_version_declarations"
                    | "native_version_declaration_ancestors"
                    | "native_version_own_signature_types"
                    | "native_version_ancestor_signature_types"
                    | "native_version_headers"
                    | "native_version_header_items"
                    | "native_version_parameters"
                    | "native_version_references"
                    | "native_version_capability_families"
                    | "native_version_capability_gaps"
                    | "native_version_macro_expansions"
                    | "native_version_calls"
                    | "native_version_control_regions"
                    | "native_version_call_regions"
            ),
            "incompatible_index: unrecognized immutable table"
        );
        Ok(table)
    }
    /// `CAST(? AS TEXT)` of one value. Integer and UTF-8 text keys convert in Rust;
    /// any other value still asks SQLite.
    fn key(db: &Connection, values: &[&dyn rusqlite::ToSql], i: usize) -> Result<String> {
        use rusqlite::types::{ToSqlOutput, Value, ValueRef};
        match values[i].to_sql()? {
            ToSqlOutput::Borrowed(ValueRef::Integer(value))
            | ToSqlOutput::Owned(Value::Integer(value)) => return Ok(value.to_string()),
            ToSqlOutput::Borrowed(ValueRef::Text(value)) => {
                if let Ok(value) = std::str::from_utf8(value) {
                    return Ok(value.to_owned());
                }
            }
            ToSqlOutput::Owned(Value::Text(value)) => return Ok(value),
            _ => {}
        }
        Ok(db
            .prepare_cached("SELECT CAST(?1 AS TEXT)")?
            .query_row([values[i]], |row| row.get(0))?)
    }
    fn group(
        table: &str,
        db: &Connection,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<Option<String>> {
        let key = match table {
            "native_producer_languages" => Some(format!(
                "{}\u{1f}{}",
                Self::key(db, values, 0)?,
                Self::key(db, values, 1)?
            )),
            "native_source_set_languages"
            | "native_source_set_dependencies"
            | "graph_nodes"
            | "graph_display_labels"
            | "classes"
            | "class_relations"
            | "native_version_coverage_roles"
            | "native_version_search_cards"
            | "native_version_declarations"
            | "native_version_declaration_ancestors"
            | "native_version_own_signature_types"
            | "native_version_ancestor_signature_types"
            | "native_version_headers"
            | "native_version_header_items"
            | "native_version_parameters"
            | "native_version_references"
            | "native_version_capability_families"
            | "native_version_capability_gaps"
            | "native_version_macro_expansions"
            | "native_version_calls"
            | "native_version_control_regions"
            | "native_version_call_regions" => Some(Self::key(db, values, 0)?),
            _ => None,
        };
        Ok(key)
    }
    fn insert(
        &mut self,
        db: &Connection,
        sql: &str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<usize> {
        use rusqlite::types::{ToSqlOutput, Value, ValueRef};
        if !self.shapes.contains_key(sql) {
            let shape = ImmutableShape::new(db, sql)?;
            self.shapes.insert(sql.to_owned(), shape);
        }
        let shape = &self.shapes[sql];
        let table = shape.table.as_str();
        ensure!(
            shape.columns == values.len(),
            "incompatible_index: immutable column count"
        );
        let key_values = shape.keys.iter().map(|i| values[*i]).collect::<Vec<_>>();
        let stored_key = || -> Result<bool> {
            Ok(db
                .prepare_cached(&shape.probe)?
                .query_row(key_values.as_slice(), |row| row.get::<_, i64>(0))?
                != 0)
        };
        // A NULL key matches a stored row under `IS` but never conflicts with a
        // uniqueness constraint, so it keeps the key probe before the plain insert.
        let null_key = shape.keys.iter().any(|i| {
            matches!(
                values[*i].to_sql(),
                Ok(ToSqlOutput::Borrowed(ValueRef::Null) | ToSqlOutput::Owned(Value::Null))
                    | Err(_)
            )
        });
        let (exists, inserted) = if null_key {
            if stored_key()? {
                (true, 0)
            } else {
                (false, db.prepare_cached(sql)?.execute(values)?)
            }
        } else {
            // A skipped insert is a stored row with the same key. A row that fails
            // another constraint (CHECK or NOT NULL run before the key's uniqueness
            // check) is still compared when its key is stored, as the probe did.
            match db.prepare_cached(&shape.upsert)?.execute(values) {
                Ok(0) => (true, 0),
                Ok(inserted) => (false, inserted),
                Err(error)
                    if error.sqlite_error_code()
                        == Some(rusqlite::ErrorCode::ConstraintViolation)
                        && stored_key()? =>
                {
                    (true, 0)
                }
                Err(error) => return Err(error.into()),
            }
        };
        if exists {
            if !matches!(
                table,
                "native_producers"
                    | "native_producer_languages"
                    | "native_source_sets"
                    | "native_source_set_languages"
                    | "native_source_set_dependencies"
            ) {
                self.counters.reused_occurrence_reads += 1;
            }
            let exact: i64 = db
                .prepare_cached(&shape.exact)?
                .query_row(values, |row| row.get(0))?;
            control_ensure!(
                exact == 1,
                format!("incompatible_index: immutable {table} differs from captured evidence")
            );
        }
        if inserted != 0 {
            let family = if table.starts_with("native_") || table == "document_versions" {
                "native"
            } else if table.starts_with("graph_") {
                "graph"
            } else {
                "class"
            };
            self.counters.record(family, values)?;
        }
        let parent = match table {
            "native_producers" => Some(format!(
                "{}\u{1f}{}",
                Self::key(db, values, 0)?,
                Self::key(db, values, 1)?
            )),
            "native_source_sets" => Some(Self::key(db, values, 0)?),
            "document_versions" | "graph_projections" | "class_projections" => {
                let index = match table {
                    "document_versions" => 0,
                    "graph_projections" => 2,
                    _ => 1,
                };
                let parent = shape.parent.context("immutable parent query")?;
                Some(
                    db.prepare_cached(parent)?
                        .query_row([values[index]], |row| row.get::<_, i64>(0))?
                        .to_string(),
                )
            }
            _ => None,
        };
        if exists && let Some(parent) = parent {
            self.reused
                .entry(table.to_owned())
                .or_default()
                .insert(parent);
        }
        if let Some(parent) = Self::group(table, db, values)? {
            *self.expected.entry((table.to_owned(), parent)).or_default() += 1;
        }
        Ok(inserted)
    }
    fn finish(&self, db: &Connection) -> Result<()> {
        const FAMILIES: &[(&str, &[(&str, &str)])] = &[
            (
                "native_producers",
                &[
                    ("native_producer_languages", "producer"),
                    ("native_producer_inputs", "producer"),
                ],
            ),
            (
                "native_source_sets",
                &[
                    ("native_source_set_languages", "source_set_id"),
                    ("native_source_set_dependencies", "source_set_id"),
                ],
            ),
            (
                "document_versions",
                &[
                    ("native_version_coverage_roles", "vid"),
                    ("native_version_search_cards", "vid"),
                    ("native_version_declarations", "vid"),
                    ("native_version_declaration_ancestors", "vid"),
                    ("native_version_own_signature_types", "vid"),
                    ("native_version_ancestor_signature_types", "vid"),
                    ("native_version_headers", "vid"),
                    ("native_version_header_items", "vid"),
                    ("native_version_parameters", "vid"),
                    ("native_version_references", "vid"),
                    ("native_version_capability_families", "vid"),
                    ("native_version_capability_gaps", "vid"),
                    ("native_version_macro_expansions", "vid"),
                    ("native_version_calls", "vid"),
                    ("native_version_control_regions", "vid"),
                    ("native_version_call_regions", "vid"),
                ],
            ),
            (
                "graph_projections",
                &[("graph_nodes", "gid"), ("graph_display_labels", "gid")],
            ),
            (
                "class_projections",
                &[("classes", "cid"), ("class_relations", "cid")],
            ),
        ];
        for (parent_table, children) in FAMILIES {
            if let Some(reused) = self.reused.get(*parent_table) {
                for parent in reused {
                    for (child, column) in *children {
                        let actual: i64 = if *column == "producer" {
                            let (id, version) = parent
                                .split_once('\u{1f}')
                                .context("invalid producer key")?;
                            db.query_row(
                                &format!("SELECT count(*) FROM {child} WHERE producer_id=?1 AND producer_version=?2"),
                                params![id, version], |row| row.get(0),
                            )?
                        } else {
                            db.query_row(
                                &format!("SELECT count(*) FROM {child} WHERE {column}=?1"),
                                [parent],
                                |row| row.get(0),
                            )?
                        };
                        let expected = self
                            .expected
                            .get(&(child.to_string(), parent.clone()))
                            .copied()
                            .unwrap_or(0);
                        control_ensure!(
                            actual == expected,
                            format!(
                                "incompatible_index: incomplete immutable {child} for {parent_table}"
                            )
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

fn graph_id_row(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    row.get::<_, String>(index)
        .map(|hash| format!("graph:v1:{hash}"))
}
fn class_id_row(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<String>> {
    row.get::<_, Option<String>>(index)
        .map(|hash| hash.map(|hash| format!("class-projection:v1:{hash}")))
}

fn stored_sid(id: &str) -> Result<Vec<u8>> {
    id_codec::encode_sid(id).context("native_evidence_required: invalid syntax ID")
}
fn stored_occ(id: &str) -> Result<Vec<u8>> {
    id_codec::encode_occ(id).context("native_evidence_required: invalid occurrence ID")
}

// Emit exactly one document's graph and class rows under the caller's transaction.
fn write_graph_document(
    db: &Connection,
    grouped: &PublicationRows<'_>,
    ids: &V8DocumentProjection,
    reused: ReusedFamilies,
    immutable: &mut ImmutableAppend,
) -> Result<()> {
    let gid: i64 = db
        .prepare_cached("SELECT gid FROM graph_projections WHERE graph_hash=?1")?
        .query_row([&ids.graph_hash], |row| row.get(0))?;
    let cid: i64 = db
        .prepare_cached("SELECT cid FROM class_projections WHERE content_hash=?1")?
        .query_row([&ids.class_hash], |row| row.get(0))?;
    for n in &grouped.nodes {
        if reused.graph {
            continue;
        }
        let kind = serde_json::to_value(n.kind)?;
        let kind = kind
            .as_str()
            .context("incompatible_index: selected graph kind invalid")?;
        immutable.insert(
            db,
            "INSERT INTO graph_nodes VALUES(?1,?2,?3,?4)",
            params![gid, stored_sid(&n.id)?, n.name, kind],
        )?;
    }
    for class in &grouped.classes {
        if reused.class {
            continue;
        }
        immutable.insert(
            db,
            "INSERT INTO classes VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                cid,
                gid,
                stored_sid(&class.symbol.id)?,
                class.symbol.name,
                class.qualified_name,
                class.symbol.path,
                json(class)?,
            ],
        )?;
    }
    for relation in &grouped.relations {
        if reused.class {
            continue;
        }
        immutable.insert(
            db,
            "INSERT INTO class_relations VALUES(?1,?2,?3,?4,?5)",
            params![
                cid,
                relation.id,
                stored_sid(&relation.owner)?,
                relation.target.as_deref().map(stored_sid).transpose()?,
                json(relation)?,
            ],
        )?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static WRITER_SOURCE_SQL_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOCAL_CLASS_EXTRACTION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOCAL_CLASS_PROJECTION_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
fn writer_source_sql_reads_for_tests() -> usize {
    WRITER_SOURCE_SQL_READS.with(std::cell::Cell::get)
}

/// A document's projection IDs and native witness, computed off the SQL
/// thread. `None` means the reuse path supplies it, or it is recomputed inline.
type PrecomputedDocument = (Option<Result<V8DocumentProjection>>, Option<Result<String>>);

/// One document's projection and witness, under write_native's reuse conditions.
fn precompute_document(
    file: &SourceFile,
    native: &crate::native_records::Artifact,
    grouped: Option<&PublicationRows<'_>>,
    document: Option<&crate::native_records::Document>,
    coverage: Option<&crate::native_records::Coverage>,
    reuse: &PreflightReuse,
) -> PrecomputedDocument {
    let projection = if reuse.existing_ids.contains_key(&file.path) {
        None
    } else {
        grouped.map(|grouped| v8_document_projection(file, native, grouped))
    };
    let witness =
        if reuse.for_path(&file.path).native {
            None
        } else {
            match (document, coverage, grouped) {
                (Some(document), Some(coverage), Some(grouped)) => Some(
                    publication_native_witness(document, &native.producer, coverage, grouped),
                ),
                _ => None,
            }
        };
    (projection, witness)
}

/// One streamed document, decoded from the spool and checked against the capture.
struct StreamedDocument {
    ordinal: usize,
    artifact: crate::native_records::Artifact,
    graph: Graph,
    classes: crate::class_catalog::Catalog,
    extractions: BTreeMap<String, crate::model::FileExtraction>,
}

/// The raw spool bytes one prepared publication batch may hold (#1313). A batch takes
/// documents until it holds `batch_len` of them or this many bytes, whichever comes
/// first, and always at least one. Two batches are decoded at once (one written while the
/// next is prepared), so this bounds the first index's decode working set. At 8 MiB the
/// medium synthetic cohort's first-index peak halved (1.2 to 0.6 GiB) for about 2% more
/// time.
const STREAM_BATCH_RAW_BYTES: usize = 8 << 20;

/// The next prepared batch from `order` at `cursor`: documents in order, read with `read`
/// (which also gives each one's raw bytes), until the batch holds `max_documents`, or its
/// bytes reach `max_bytes` after at least one document. Advances `cursor` past them.
fn next_stream_batch<T>(
    order: &[usize],
    cursor: &mut usize,
    max_documents: usize,
    max_bytes: usize,
    mut read: impl FnMut(usize) -> (T, usize),
) -> Vec<(usize, T)> {
    let mut batch = Vec::new();
    let mut bytes = 0usize;
    while *cursor < order.len()
        && batch.len() < max_documents
        && (batch.is_empty() || bytes < max_bytes)
    {
        let index = order[*cursor];
        let (item, size) = read(index);
        bytes = bytes.saturating_add(size);
        batch.push((index, item));
        *cursor += 1;
    }
    batch
}

#[cfg(test)]
mod stream_batch_tests;

/// What preparing a streamed batch reads; all of it is shared with worker threads.
struct StreamBatchContext<'a> {
    decoder: &'a dyn SpoolDecoder,
    native: &'a crate::native_records::Artifact,
    source_files: &'a [SourceFile],
    classes: &'a crate::class_catalog::Catalog,
    owner_paths: &'a [&'a str],
    reuse: &'a PreflightReuse,
    max_graph_json_bytes: usize,
    cancel: &'a CancelFlag,
}

/// Decode and check one streamed batch's spool rows and precompute each document's
/// projection and witness, on workers. Holds no SQLite handle. The first failure in
/// document order is returned, at the same step as the serial publisher: a document's
/// read, decode, revision and capture checks, admission and extraction, then the
/// batch's rows.
fn prepare_stream_batch(
    context: StreamBatchContext<'_>,
    ordinal_start: usize,
    raws: Vec<(usize, RawSpoolDocument)>,
) -> Result<Vec<(StreamedDocument, PrecomputedDocument)>> {
    let StreamBatchContext {
        decoder,
        native,
        source_files,
        classes,
        owner_paths,
        reuse,
        max_graph_json_bytes,
        cancel,
    } = context;
    let workers = crate::parallel::default_workers();
    // `native_spool_read_failure` keeps only the message, so a kept read failure is
    // typed exactly as the serial `spool.read(..).map_err(..)`.
    let read_failure =
        |error: &anyhow::Error| native_spool_read_failure(anyhow::anyhow!("{error:#}"));
    let decoded = crate::parallel::map_ordered(&raws, workers, cancel, |offset, (index, raw)| {
        check_cancel(cancel)?;
        let index = *index;
        let ordinal = ordinal_start + offset;
        let (facts, graph) = raw.document.as_ref().map_err(read_failure)?;
        let (artifact, document_graph) = decoder
            .decode(index, facts, graph)
            .map_err(native_spool_read_failure)?;
        ensure!(
            artifact.producer == native.producer
                && artifact.source_set == native.source_set
                && artifact.revision.id == native.revision.id
                && artifact.revision.source_set_id == native.revision.source_set_id
                && artifact.revision.toolchain_hash == native.revision.toolchain_hash
                && artifact.revision.config_hash == native.revision.config_hash
                && artifact.revision.dependency_hash == native.revision.dependency_hash
                && artifact.revision.documents.as_slice()
                    == std::slice::from_ref(&native.revision.documents[index]),
            "native_evidence_required: streamed revision header differs"
        );
        let file = document_graph
            .files
            .first()
            .context("stream graph document absent")?;
        ensure!(
            document_graph.files.len() == 1 && source_files.get(ordinal) == Some(file),
            "native_evidence_required: streamed graph document differs from capture"
        );
        Store::enforce_selected_source_admission(
            &document_graph,
            &document_graph.files,
            max_graph_json_bytes,
        )?;
        let selected_classes = stream_document_classes(classes, owner_paths, &file.path);
        let extractions = if crate::class_catalog::supports_language(&file.language) {
            let payload = raw.extraction.as_ref().map_err(read_failure)?;
            BTreeMap::from([(
                file.path.clone(),
                decoder
                    .decode_extraction(index, payload)
                    .map_err(native_spool_read_failure)?,
            )])
        } else {
            BTreeMap::new()
        };
        Ok(StreamedDocument {
            ordinal,
            artifact,
            graph: document_graph,
            classes: selected_classes,
            extractions,
        })
    })
    .into_iter()
    // A slot is empty only when `cancel` was set before its item started; the serial
    // publisher's own check then fails the same way.
    .map(|slot| slot.context("index publication cancelled")?)
    .collect::<Result<Vec<_>>>()?;
    // The undecoded rows are not kept beside the decoded batch.
    drop(raws);
    let rows = decoded
        .iter()
        .map(|document| publication_rows(&document.graph, &document.artifact, &document.classes))
        .collect::<Result<Vec<_>>>()?;
    let precomputed =
        crate::parallel::map_ordered(&decoded, workers, cancel, |offset, document| {
            let file = &document.graph.files[0];
            precompute_document(
                file,
                &document.artifact,
                rows[offset].get(file.path.as_str()),
                document.artifact.revision.documents.first(),
                document.artifact.coverage.first(),
                reuse,
            )
        })
        .into_iter()
        .map(|slot| slot.context("indexing cancelled"))
        .collect::<Result<Vec<_>>>()?;
    // The rows borrow the documents; the caller derives its own after the move.
    drop(rows);
    Ok(decoded.into_iter().zip(precomputed).collect())
}

// The full-artifact caller writes its header and all documents together.
// The streamed caller writes its header once, then one checked document at a
// time; these distinct modes cannot be mixed by positional flags.
enum NativeWrite<'a> {
    Header {
        ordinal_start: usize,
    },
    Document {
        ordinal: usize,
        captured_file: &'a SourceFile,
        precomputed: PrecomputedDocument,
    },
}

fn semantic_variant<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_value(value)?
        .as_str()
        .context("invalid semantic variant")?
        .to_owned())
}

/// The stored columns of a target. An internal target at the writing revision stores NULL,
/// which reads as the reading revision's native revision (D1).
fn semantic_target_values(
    target: &crate::semantic_records::Target,
    writing: &str,
) -> Result<Vec<rusqlite::types::Value>> {
    use crate::semantic_records::Target;
    use rusqlite::types::Value;
    Ok(match target {
        Target::Internal {
            syntax_id,
            document,
            revision_id,
        } => vec![
            Value::Text("internal".into()),
            Value::Blob(
                id_codec::encode_sid(syntax_id)
                    .context("invalid semantic syntax ID")?
                    .to_vec(),
            ),
            Value::Text(document.language.clone()),
            Value::Text(document.path.clone()),
            if revision_id == writing {
                Value::Null
            } else {
                Value::Text(revision_id.clone())
            },
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ],
        Target::External { symbol } => vec![
            Value::Text("external".into()),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Text(semantic_variant(&symbol.scheme)?),
            Value::Text(symbol.symbol.clone()),
            Value::Text(semantic_variant(&symbol.scope)?),
            symbol
                .document
                .as_ref()
                .map(|d| Value::Text(d.language.clone()))
                .unwrap_or(Value::Null),
            symbol
                .document
                .as_ref()
                .map(|d| Value::Text(d.path.clone()))
                .unwrap_or(Value::Null),
        ],
    })
}

/// `Connection::execute` through the statement cache: the semantic writers run the same few
/// statements once per row of every publication.
fn execute_cached(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<usize> {
    db.prepare_cached(sql)?.execute(params)
}

/// `Connection::query_row` through the statement cache.
fn query_row_cached<T>(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    db.prepare_cached(sql)?.query_row(params, map)
}

fn insert_semantic_target(
    db: &Connection,
    table: &str,
    parent: &[rusqlite::types::Value],
    target: &crate::semantic_records::Target,
    writing: &str,
) -> Result<()> {
    let mut values = parent.to_vec();
    values.extend(semantic_target_values(target, writing)?);
    let placeholders = (1..=values.len())
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(",");
    execute_cached(
        db,
        &format!("INSERT INTO {table} VALUES({placeholders})"),
        rusqlite::params_from_iter(values),
    )?;
    Ok(())
}

/// Metadata authenticated at admission; no decoded claim payload is available in LOCAL reuse.
#[derive(Debug, Clone)]
pub(crate) struct AttestedProfileProducer {
    id: String,
    version: String,
    executable_hash: String,
    position_encoding: crate::semantic_records::PositionEncoding,
    languages: Vec<crate::semantic_records::Language>,
}

impl AttestedProfileProducer {
    /// The profile pin of `producer`, for tests that run the whole-publication validator over a
    /// publication without a stored raw batch.
    #[cfg(feature = "test-support")]
    pub(crate) fn pinned_for_tests(producer: &crate::semantic_records::Producer) -> Self {
        Self {
            id: producer.id.clone(),
            version: producer.version.clone(),
            executable_hash: producer.executable_hash.clone(),
            position_encoding: producer.position_encoding,
            languages: producer.languages.clone(),
        }
    }

    pub(crate) fn matches(&self, producer: &crate::semantic_records::Producer) -> bool {
        producer.id == self.id
            && producer.version == self.version
            && producer.executable_hash == self.executable_hash
            && producer.position_encoding == self.position_encoding
            && producer.kind == crate::semantic_records::SemanticKind::Semantic
            && producer.languages == self.languages
    }
}

/// Every original artifact of a stored batch, keyed for `CapturedComponents`.
#[cfg(feature = "test-support")]
fn captured_artifacts(raw: &SelectedRawBatch) -> BTreeMap<(String, String), Vec<u8>> {
    raw.captures
        .iter()
        .map(|capture| {
            (
                (raw.producer_id.clone(), capture.artifact_hash.clone()),
                capture.binary_bytes.clone(),
            )
        })
        .collect()
}

/// Re-authenticates a stored batch against its retained captured revision: the pinned
/// producer and header binding, the source manifest, then a streaming decode of every
/// original artifact, whose claims must equal the stored proof inventory.
#[cfg(feature = "test-support")]
fn authenticate_stored_batch(
    raw: &SelectedRawBatch,
    inventory: &mut crate::scip_raw::CapturedScipInventory,
    captured: &crate::semantic_records::CapturedComponents,
    r1: &crate::native_records::Artifact,
    sources: &BTreeMap<crate::native_records::DocumentKey, Vec<u8>>,
    store: &Store,
    cancel: &CancelFlag,
) -> Result<AttestedProfileProducer> {
    let identity = &*store.identity;
    use crate::batch_descriptor::{FORMAT_VERSION, SourceManifestHasher};
    use crate::native_ids::digest;
    use crate::scip_raw::{
        self, AuthenticatedArtifact, AuthenticatedScipDocument, DocumentSource, VecSink,
    };
    use crate::semantic_batch::counters::BatchCounters;
    let descriptor = &raw.descriptor;
    ensure!(
        descriptor.format_version == FORMAT_VERSION
            && descriptor.decoder_version == scip_raw::DECODER_VERSION
            && raw.decoder_version == scip_raw::DECODER_VERSION,
        "raw batch descriptor version"
    );
    let pinned = descriptor
        .check_producer()
        .context("raw producer not pinned")?;
    // Every spelling admission accepts for the descriptor's origin is accepted here, so a
    // batch that was admitted can always be re-authenticated against its retained root.
    let workspace_uri = crate::scip_vocab::file_uri(&identity.root).context("raw project root")?;
    descriptor
        .bind_header(
            &descriptor.reuse_project_roots(&workspace_uri, &identity.root_key),
            &r1.source_set,
            &r1.revision,
        )
        .context("raw batch header binding")?;
    let mut manifest_hash = SourceManifestHasher::new(&r1.source_set.id);
    for doc in &r1.revision.documents {
        manifest_hash.push(&doc.key.language, &doc.key.path, &doc.content_hash);
    }
    ensure!(
        descriptor.source_manifest_hash == raw.source_manifest_hash
            && descriptor.source_manifest_hash == manifest_hash.finish()
            && descriptor.totals.source_documents == r1.revision.documents.len() as u64,
        "raw batch does not bind captured revision source manifest"
    );
    ensure!(
        raw.producer_id == pinned.name
            && raw.source_set_id == r1.source_set.id
            && raw.captured_revision == r1.revision.id
            && captured.captured_revision == r1.revision
            && captured.sources == *sources,
        "raw captured native/source identity differs"
    );
    let uri = descriptor.metadata.project_root.clone();
    let module_roots = scip_raw::ModuleRoots::from_native_config(&captured.native_config);
    // Cargo targets read from every captured Rust document, as admission read them (#394).
    let mut cargo_targets =
        scip_raw::CargoTargetsBuilder::from_native_config(&captured.native_config);
    if !cargo_targets.is_empty() && pinned.languages.iter().any(|l| l == "rust") {
        for doc in r1
            .revision
            .documents
            .iter()
            .filter(|d| d.key.language == "rust")
        {
            let bytes = sources
                .get(&doc.key)
                .context("raw retained document missing")?;
            cargo_targets.add_document(&doc.key.path, bytes);
        }
    }
    // A queued `cfg_if!` document is read again from the retained sources, once a document
    // (#1614).
    let rust_sources: BTreeMap<&str, &crate::native_records::DocumentKey> = r1
        .revision
        .documents
        .iter()
        .filter(|document| document.key.language == "rust")
        .map(|document| (document.key.path.as_str(), &document.key))
        .collect();
    let cargo_targets = cargo_targets.finish(&mut |path| {
        let key = rust_sources
            .get(path)
            .context("raw retained document missing")?;
        Ok(sources
            .get(*key)
            .context("raw retained document missing")?
            .clone())
    })?;
    // The limits admission ran under, so a document capped there is capped here.
    let limits = &store.batch_limits().map_err(anyhow::Error::msg)?;
    let mut claims = Vec::new();
    let mut capped = scip_raw::CappedDocuments::new();
    for capture in &raw.captures {
        // The artifact covers every retained document of its language that the batch did not
        // exclude, unless a stored document row assigns it to another artifact.
        let excluded: BTreeSet<_> = raw
            .exclusions
            .iter()
            .map(|exclusion| {
                (
                    exclusion.language.as_str(),
                    exclusion.relative_path.as_str(),
                )
            })
            .collect();
        let mut docs = Vec::new();
        for doc in &r1.revision.documents {
            let (language, path) = (&doc.key.language, &doc.key.path);
            if !capture.languages.contains(language)
                || excluded.contains(&(language.as_str(), path.as_str()))
                || raw
                    .documents
                    .get(&(language.clone(), path.clone()))
                    .is_some_and(|(_, _, capture_id)| *capture_id != capture.capture_id)
            {
                continue;
            }
            let bytes = sources
                .get(&doc.key)
                .context("raw retained document missing")?;
            #[cfg(feature = "test-support")]
            crate::semantic_import::note_original_source_hash(&doc.key);
            ensure!(
                digest(b"", bytes) == doc.content_hash
                    && raw
                        .documents
                        .get(&(language.clone(), path.clone()))
                        .is_none_or(|(source_hash, _, _)| *source_hash == doc.content_hash),
                "raw retained document differs"
            );
            docs.push(AuthenticatedScipDocument {
                language: language.clone(),
                relative_path: path.clone(),
                source_bytes: bytes,
                content_hash: doc.content_hash.clone(),
            });
        }
        #[cfg(feature = "test-support")]
        crate::semantic_import::note_original_raw_decode();
        ensure!(
            scip_raw::sha(&capture.binary_bytes) == capture.artifact_hash,
            "raw original binary admission: artifact digest"
        );
        let artifact = AuthenticatedArtifact {
            artifact_hash: &capture.artifact_hash,
            producer_id: &raw.producer_id,
            producer_version: &pinned.version,
            source_set_id: &raw.source_set_id,
            source_revision: &raw.captured_revision,
            position_encoding: pinned.position_encoding,
            protocol_version: 0,
            text_document_encoding: 1,
            project_root_uri: &uri,
            module_roots: &module_roots,
            cargo_targets: &cargo_targets,
            assigned_documents: docs.len() as u64,
        };
        let by_path: BTreeMap<&str, &AuthenticatedScipDocument<'_>> = docs
            .iter()
            .map(|doc| (doc.relative_path.as_str(), doc))
            .collect();
        ensure!(
            by_path.len() == docs.len(),
            "raw original binary admission: duplicate source document"
        );
        let mut resolve = |path: &str, language: &str| {
            let source = by_path.get(path).ok_or_else(|| {
                scip_raw::ScipCaptureError::InvalidArtifact("unlisted document".into())
            })?;
            let language =
                scip_raw::bind_document_language(language, &source.language, &pinned.languages)?;
            Ok(DocumentSource {
                language: language.to_owned(),
                bytes: std::borrow::Cow::Borrowed(source.source_bytes),
                content_hash: source.content_hash.clone(),
            })
        };
        let mut sink = VecSink::default();
        scip_raw::decode_streaming(
            capture.binary_bytes.as_slice(),
            capture.binary_bytes.len() as u64,
            &artifact,
            &mut resolve,
            &mut BatchCounters::default(),
            limits,
            &mut sink,
            cancel,
        )
        .map_err(anyhow::Error::from)
        .context("raw original binary admission")?;
        capped.extend(sink.capped_documents().clone());
        claims.extend(sink.finish().context("raw original binary admission")?);
    }
    // The decoded claims must name exactly the stored proofs: a proof ID commits to its fact
    // digest, the SHA-256 of the envelope's canonical bytes (#1248 PR 3).
    claims.sort_by(|a, b| a.captured_proof_id.cmp(&b.captured_proof_id));
    let decoded = claims.iter().map(|claim| {
        (
            claim.captured_proof_id.as_str(),
            claim.envelope.record_kind.as_str(),
            claim.fact_digest.as_str(),
            claim.language.as_str(),
            claim.envelope.relative_path.as_str(),
            claim.artifact_hash.as_str(),
        )
    });
    let stored = raw.proofs.iter().map(|(id, proof)| {
        (
            id.as_str(),
            proof.record_kind.as_str(),
            proof.fact_digest.as_str(),
            proof.language.as_str(),
            proof.path.as_str(),
            proof.artifact_hash.as_str(),
        )
    });
    ensure!(
        inventory.artifact_hashes
            == raw
                .captures
                .iter()
                .map(|capture| capture.artifact_hash.clone())
                .collect::<Vec<_>>()
            && inventory.decoder_version == scip_raw::DECODER_VERSION
            && inventory.source_manifest_hash == raw.source_manifest_hash
            && inventory.completion == descriptor.completion
            && inventory.exclusions == raw.exclusions
            && inventory.capped_documents == capped
            && decoded.eq(stored),
        "raw inventory differs from authenticated binary"
    );
    // The decoder's (language, path, canonical bytes) order, as `VecSink::finish` sorts each
    // artifact's claims, so a rejoin meets each document's claims together (#494).
    claims.sort_by(|a, b| {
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
    inventory.claims = claims;
    let attested = pinned.producer();
    Ok(AttestedProfileProducer {
        id: raw.producer_id.clone(),
        version: attested.version,
        executable_hash: attested.executable_hash,
        position_encoding: attested.position_encoding,
        languages: attested.languages,
    })
}

#[cfg(test)]
mod selected_raw_batch_tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRawProof {
    pub record_kind: String,
    pub fact_digest: String,
    pub language: String,
    pub path: String,
    pub artifact_hash: String,
}

/// One original artifact of a selected batch.
#[derive(Debug, Clone)]
pub struct SelectedRawCapture {
    pub capture_id: i64,
    pub ordinal: u32,
    pub languages: Vec<String>,
    pub artifact_hash: String,
    pub binary_bytes: Vec<u8>,
}

/// One accepted raw batch selected by a publication pin. The proof inventory is
/// the original capture, not the subset that contributed selected provenance.
#[derive(Debug, Clone)]
pub struct SelectedRawBatch {
    pub producer: crate::semantic_records::Producer,
    pub requested_documents: Vec<crate::native_records::DocumentKey>,
    pub producer_id: String,
    pub source_set_id: String,
    pub captured_revision: String,
    pub batch_id: i64,
    pub descriptor: crate::batch_descriptor::Descriptor,
    pub source_manifest_hash: String,
    pub decoder_version: String,
    /// In ordinal order.
    pub captures: Vec<SelectedRawCapture>,
    pub exclusions: Vec<crate::scip_raw::Exclusion>,
    /// Documents admitted under a per-document cap (`scip_raw::DocumentCap`).
    pub capped_documents: crate::scip_raw::CappedDocuments,
    pub proofs: Vec<(String, StoredRawProof)>,
    /// `(language, path)` to `(source_hash, wire_digest, capture_id)`.
    pub documents: BTreeMap<(String, String), (String, String, i64)>,
    pub captured_pin: IndexPin,
}

impl SelectedRawBatch {
    /// The artifact that carries a document's basis (§4.4 e): its assigned artifact when
    /// covered, otherwise the lowest-ordinal artifact of its language, otherwise artifact 0.
    pub fn artifact_hash_for(&self, doc: &crate::native_records::DocumentKey) -> &str {
        let assigned = self
            .documents
            .get(&(doc.language.clone(), doc.path.clone()))
            .and_then(|(_, _, capture_id)| {
                self.captures
                    .iter()
                    .find(|capture| capture.capture_id == *capture_id)
            })
            .map(|capture| capture.ordinal);
        let ordinal = crate::batch_descriptor::basis_artifact_ordinal(
            &self.descriptor.artifacts,
            &doc.language,
            assigned,
        );
        self.captures
            .iter()
            .find(|capture| capture.ordinal == ordinal)
            .or_else(|| self.captures.first())
            .map_or("", |capture| capture.artifact_hash.as_str())
    }
}

type SelectedRawBatchResult = (
    crate::semantic_records::Producer,
    Vec<crate::native_records::DocumentKey>,
    Result<SelectedRawBatch>,
);

/// What keeps a superseded revision past the grace, rooted at the head (owner ruling
/// 2026-11-01): the captured pin of a batch the head selects, and the revision that took that
/// batch's import, whose admitted tuples every witnessed rejoin reuses. A selection on any other
/// revision holds nothing, so sequential imports leave no chain. Raw cleanup stays scoped to
/// every remaining selection, so a revision in its grace keeps its own evidence.
macro_rules! revision_release_holds {
    () => {
        "AND NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s
            JOIN index_metadata m ON m.singleton=1
            WHERE (s.captured_pin=native_revision_supersessions.revision_id
                OR s.base_captured_pin=native_revision_supersessions.revision_id)
            AND s.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision)
         AND NOT EXISTS(SELECT 1 FROM semantic_projection_origins o
            WHERE o.basis_pin=native_revision_supersessions.revision_id
            AND o.revision_id<>native_revision_supersessions.revision_id)
         AND NOT EXISTS(SELECT 1 FROM semantic_pending_selections s
            JOIN semantic_pending_target t ON t.revision_id=s.revision_id
            WHERE (s.captured_pin=native_revision_supersessions.revision_id
                OR s.base_captured_pin=native_revision_supersessions.revision_id)
            AND s.revision_id<>native_revision_supersessions.revision_id)
         AND NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s
            WHERE s.revision_id=native_revision_supersessions.revision_id
            AND EXISTS(SELECT 1 FROM semantic_revision_raw_selections head
                JOIN index_metadata m ON m.singleton=1
                WHERE (head.batch_id=s.batch_id OR head.base_batch_id=s.batch_id)
                AND head.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision)
            AND NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections earlier
                JOIN native_revisions r ON r.id=earlier.revision_id
                JOIN native_revisions self ON self.id=s.revision_id
                WHERE earlier.batch_id=s.batch_id
                AND r.published_index_revision<self.published_index_revision))"
    };
}

/// Up to 64 stored proofs of a capture no selection names and no proof derives from. Captures
/// come first: a scan over every stored proof, each checked against every provenance row, held
/// one release step for tens of minutes once several large batches were retained (#567).
/// `semantic_provenance_derived` serves both the provenance probe here and the foreign-key
/// check SQLite runs for each deleted proof; without it each proof scanned every provenance
/// row (#583).
const RAW_PROOF_RELEASE_SQL: &str = "SELECT p.rowid FROM semantic_raw_captures c
    CROSS JOIN semantic_raw_proofs p ON p.capture_id=c.capture_id
    WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=c.batch_id OR s.base_batch_id=c.batch_id)
    AND NOT EXISTS(SELECT 1 FROM semantic_provenance v
        WHERE v.capture_id=p.capture_id AND v.derived_from_provenance_id=p.proof_id)
    LIMIT 64";

/// How long one maintenance unit keeps releasing chunks before it commits. This bounds the
/// chunk loop only: a unit also spends time on its last chunk, its opens and its commit. A
/// waiting publisher still interrupts mid-statement, and a higher class of work ends the unit
/// at the next chunk, which rolls the unit back (#583).
const MAINTENANCE_UNIT_BUDGET: Duration = Duration::from_millis(100);

/// Whether a pending revision is held again and still whole. Its release starts by deleting
/// its selections, so one that still selects a batch has had nothing released.
fn pending_release_reheld(db: &Connection, revision: &str) -> Result<bool> {
    Ok(db.query_row(
        concat!(
            "SELECT EXISTS(SELECT 1 FROM native_revision_supersessions
                WHERE revision_id=?1 AND state='pending')
             AND EXISTS(SELECT 1 FROM semantic_revision_raw_selections WHERE revision_id=?1)
             AND NOT EXISTS(SELECT 1 FROM native_revision_supersessions
                WHERE revision_id=?1 ",
            revision_release_holds!(),
            ")"
        ),
        [revision],
        |row| row.get(0),
    )?)
}

pub(crate) fn semantic_pin_key(pin: IndexPin) -> String {
    format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision)
}

/// Publishes `prior`'s manifest at `next` (D2). An exact copy names the same payloads and
/// copies freshness verbatim; a non-exact copy keeps only the supported roles and names no
/// payload. `except` is a producer the caller replaces.
fn copy_semantic_manifest(
    db: &Connection,
    prior: &str,
    next: &str,
    exact: bool,
    except: Option<&str>,
) -> Result<()> {
    const CARRIED: &str = "JOIN semantic_coverage n ON n.revision_id=?2 AND n.producer_id=o.producer_id AND n.language=o.language AND n.path=o.path WHERE o.revision_id=?1 AND (?3 IS NULL OR o.producer_id<>?3)";
    if exact {
        match except {
            Some(except) => native_first::context::validate_except(db, prior, except)?,
            None => native_first::context::validate(db, prior)?,
        }
        db.execute(
            "INSERT INTO semantic_coverage(revision_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic,payload_id) SELECT ?2,c.producer_id,c.producer_version,c.language,c.path,c.requested,c.selected,c.state,c.diagnostic,c.payload_id FROM semantic_coverage c JOIN revision_documents d ON d.revision_id=?2 AND d.language=c.language AND d.path=c.path WHERE c.revision_id=?1 AND (?3 IS NULL OR c.producer_id<>?3) ORDER BY c.tuple_id",
            params![prior, next, except],
        )?;
        db.execute(
            "INSERT INTO semantic_coverage_freshness SELECT ?2,n.tuple_id,f.basis_id,f.freshness FROM semantic_coverage_freshness f JOIN semantic_coverage o ON o.tuple_id=f.tuple_id AND o.revision_id=f.revision_id JOIN semantic_coverage n ON n.revision_id=?2 AND n.producer_id=o.producer_id AND n.language=o.language AND n.path=o.path WHERE f.revision_id=?1 AND (?3 IS NULL OR o.producer_id<>?3)",
            params![prior, next, except],
        )?;
        db.execute(
            &format!("INSERT INTO semantic_coverage_roles(payload_id,tuple_id,kind,ordinal,role) SELECT NULL,n.tuple_id,r.kind,r.ordinal,r.role FROM semantic_coverage_roles r JOIN semantic_coverage o ON o.tuple_id=r.tuple_id {CARRIED}"),
            params![prior, next, except],
        )?;
        db.execute(
            &format!("INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) SELECT NULL,n.tuple_id,r.macro_invocation,r.attribute_item,r.macro_definition,r.other,r.capped,r.omitted,r.captured_diagnostics FROM semantic_coverage_reasons r JOIN semantic_coverage o ON o.tuple_id=r.tuple_id {CARRIED}"),
            params![prior, next, except],
        )?;
    } else {
        db.execute(
            "INSERT INTO semantic_coverage(revision_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic,payload_id) SELECT ?2,c.producer_id,c.producer_version,c.language,c.path,c.requested,0,CASE WHEN c.requested THEN 'omitted' ELSE 'notRequested' END,CASE WHEN c.requested THEN 'semantic producer not run for this revision' END,NULL FROM semantic_coverage c JOIN revision_documents d ON d.revision_id=?2 AND d.language=c.language AND d.path=c.path WHERE c.revision_id=?1 AND (?3 IS NULL OR c.producer_id<>?3) ORDER BY c.tuple_id",
            params![prior, next, except],
        )?;
        for owner in ["o.payload_id=r.payload_id", "o.tuple_id=r.tuple_id"] {
            db.execute(
                &format!("INSERT INTO semantic_coverage_roles(payload_id,tuple_id,kind,ordinal,role) SELECT NULL,n.tuple_id,'supported',r.ordinal,r.role FROM semantic_coverage_roles r JOIN semantic_coverage o ON {owner} JOIN semantic_coverage n ON n.revision_id=?2 AND n.producer_id=o.producer_id AND n.language=o.language AND n.path=o.path WHERE o.revision_id=?1 AND (?3 IS NULL OR o.producer_id<>?3) AND r.kind='supported'"),
                params![prior, next, except],
            )?;
        }
    }
    if except.is_none() {
        fill_semantic_coverage(db, prior, next)?;
    }
    Ok(())
}

fn fill_semantic_coverage(db: &Connection, prior: &str, next: &str) -> Result<()> {
    let missing = db
        .prepare(
            "SELECT p.id,p.version,d.language,d.path,
        EXISTS(SELECT 1 FROM semantic_coverage old WHERE old.revision_id=?1
            AND old.producer_id=p.id AND old.language=d.language
            AND old.path=d.path AND old.requested=1)
        FROM semantic_revision_producers p
        JOIN semantic_producer_languages l ON l.id=p.id AND l.version=p.version
        JOIN revision_documents d ON d.revision_id=?2 AND d.language=l.language
        WHERE p.revision_id=?2
        AND NOT EXISTS(SELECT 1 FROM semantic_projection_origins o
            WHERE o.revision_id=?1 AND o.producer_id=p.id)
        AND NOT EXISTS(SELECT 1 FROM semantic_coverage current
            WHERE current.revision_id=?2 AND current.producer_id=p.id
            AND current.language=d.language AND current.path=d.path)
        ORDER BY p.id,d.language,d.path",
        )?
        .query_map(params![prior, next], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (producer, version, language, path, requested) in missing {
        db.execute("INSERT INTO semantic_coverage(revision_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic) VALUES(?1,?2,?3,?4,?5,?6,0,?7,?8)",
            params![next,producer,version,language,path,requested,if requested {"omitted"} else {"notRequested"},
                if requested {Some("semantic producer not run for this revision")} else {None}])?;
    }
    Ok(())
}
fn semantic_enum<T: serde::de::DeserializeOwned>(value: String) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(value)).map_err(|error| {
        SelectedIntegrity(format!(
            "incompatible_index: invalid semantic enum: {error}"
        ))
        .into()
    })
}
fn semantic_target_read(
    row: &rusqlite::Row<'_>,
    start: usize,
    scope: &semantic_payload::TargetScope<'_>,
) -> Result<Option<crate::semantic_records::Target>> {
    let source_set = scope.source_set;
    use crate::semantic_records as sem;
    let kind: Option<String> = row.get(start)?;
    Ok(match kind.as_deref() {
        None => {
            for column in start + 1..=start + 9 {
                selected_ensure!(
                    row.get::<_, Option<rusqlite::types::Value>>(column)?
                        .is_none(),
                    "incompatible_index: corrupt semantic target payload"
                );
            }
            None
        }
        Some("internal") => {
            let id: Vec<u8> = row.get(start + 1)?;
            Some(sem::Target::Internal {
                syntax_id: id_codec::decode_sid(&id).context(SelectedIntegrity(
                    "incompatible_index: corrupt semantic internal ID".into(),
                ))?,
                document: crate::native_records::DocumentKey {
                    source_set_id: source_set.into(),
                    language: row.get(start + 2)?,
                    path: row.get(start + 3)?,
                },
                revision_id: row
                    .get::<_, Option<String>>(start + 4)?
                    .unwrap_or_else(|| scope.native.to_owned()),
            })
        }
        Some("external") => {
            let language: Option<String> = row.get(start + 8)?;
            let path: Option<String> = row.get(start + 9)?;
            Some(sem::Target::External {
                symbol: sem::SymbolKey {
                    scheme: semantic_enum(row.get(start + 5)?)?,
                    symbol: row.get(start + 6)?,
                    scope: semantic_enum(row.get(start + 7)?)?,
                    document: match (language, path) {
                        (Some(language), Some(path)) => Some(crate::native_records::DocumentKey {
                            source_set_id: source_set.into(),
                            language,
                            path,
                        }),
                        (None, None) => None,
                        _ => {
                            return Err(SelectedIntegrity(
                                "incompatible_index: corrupt semantic target document".into(),
                            )
                            .into());
                        }
                    },
                },
            })
        }
        _ => {
            return Err(SelectedIntegrity(
                "incompatible_index: corrupt semantic target kind".into(),
            )
            .into());
        }
    })
}
#[cfg(test)]
thread_local! {
    static SEMANTIC_CHILD_REPREPARES: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

fn semantic_targets(
    stmt: &mut rusqlite::Statement<'_>,
    start: usize,
    values: &[&dyn rusqlite::ToSql],
    scope: &semantic_payload::TargetScope<'_>,
) -> Result<Vec<crate::semantic_records::Target>> {
    let rows = stmt
        .query_map(values, |row| {
            let target = semantic_target_read(row, start, scope).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    start,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(e.to_string())),
                )
            })?;
            Ok((row.get::<_, i64>(start - 1)?, target))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    #[cfg(test)]
    SEMANTIC_CHILD_REPREPARES.with(|count| {
        count.set(count.get() + stmt.reset_status(rusqlite::StatementStatus::RePrepare));
    });
    let mut targets = Vec::new();
    for (ordinal, target) in rows {
        selected_ensure!(
            ordinal == targets.len() as i64,
            "incompatible_index: corrupt semantic target ordinal"
        );
        targets.push(target.context(SelectedIntegrity(
            "incompatible_index: corrupt null semantic target".into(),
        ))?);
    }
    Ok(targets)
}
fn semantic_ordered<T>(
    db: &Connection,
    sql: &str,
    values: &[&dyn rusqlite::ToSql],
) -> Result<Vec<T>>
where
    T: serde::de::DeserializeOwned,
{
    let mut stmt = db.prepare_cached(sql)?;
    semantic_ordered_rows(&mut stmt, values)
}

fn semantic_ordered_rows<T>(
    stmt: &mut rusqlite::Statement<'_>,
    values: &[&dyn rusqlite::ToSql],
) -> Result<Vec<T>>
where
    T: serde::de::DeserializeOwned,
{
    let raw = stmt
        .query_map(values, |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut output = Vec::new();
    for (ordinal, value) in raw {
        selected_ensure!(
            ordinal == output.len() as i64,
            "incompatible_index: corrupt semantic child ordinal"
        );
        output.push(semantic_enum(value)?)
    }
    Ok(output)
}
/// A semantic basis's lookup dependencies in ordinal order; a gap or duplicate ordinal is a
/// typed corrupt child ordinal.
pub(crate) fn semantic_lookup_dependencies(db: &Connection, basis_id: i64) -> Result<Vec<String>> {
    let mut stmt = db.prepare_cached(
        "SELECT ordinal,lookup_key FROM semantic_basis_lookup_dependencies WHERE basis_id=?1 ORDER BY ordinal",
    )?;
    semantic_ordered_rows(&mut stmt, &[&basis_id])
}
fn semantic_symbol_key_read(
    scheme: String,
    symbol: String,
    scope: String,
    language: Option<String>,
    path: Option<String>,
    source_set: &str,
) -> Result<crate::semantic_records::SymbolKey> {
    use crate::semantic_records as sem;
    let scope = semantic_enum(scope)?;
    let document = match (scope, language, path) {
        (sem::SymbolScope::Global, None, None) => None,
        (sem::SymbolScope::Document | sem::SymbolScope::Target, Some(language), Some(path)) => {
            Some(crate::native_records::DocumentKey {
                source_set_id: source_set.into(),
                language,
                path,
            })
        }
        _ => {
            return Err(SelectedIntegrity(
                "incompatible_index: corrupt semantic symbol scope/document".into(),
            )
            .into());
        }
    };
    Ok(sem::SymbolKey {
        scheme: semantic_enum(scheme)?,
        symbol,
        scope,
        document,
    })
}
fn semantic_symbol_keys(
    stmt: &mut rusqlite::Statement<'_>,
    id: i64,
    source_set: &str,
) -> Result<Vec<crate::semantic_records::SymbolKey>> {
    let rows = stmt
        .query_map([id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut keys = Vec::new();
    for (ordinal, scheme, symbol, scope, language, path) in rows {
        selected_ensure!(
            ordinal == keys.len() as i64,
            "incompatible_index: corrupt semantic symbol ordinal"
        );
        keys.push(semantic_symbol_key_read(
            scheme, symbol, scope, language, path, source_set,
        )?);
    }
    Ok(keys)
}
fn semantic_candidate_ids(
    stmt: &mut rusqlite::Statement<'_>,
    parent: i64,
    kind: &str,
) -> Result<Vec<String>> {
    let rows = stmt
        .query_map([parent], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut ids = Vec::new();
    for (ordinal, bytes) in rows {
        selected_ensure!(
            ordinal == ids.len() as i64,
            "incompatible_index: corrupt semantic join ordinal"
        );
        ids.push(
            if kind == "declaration" {
                id_codec::decode_sid(&bytes)
            } else {
                id_codec::decode_occ(&bytes)
            }
            .context(SelectedIntegrity(
                "incompatible_index: corrupt semantic join candidate ID".into(),
            ))?,
        );
    }
    Ok(ids)
}

/// The import-time partial reasons stored for one coverage tuple (#520).
fn read_coverage_reasons(
    db: &Connection,
    payload: Option<i64>,
    tuple: i64,
) -> Result<Option<crate::semantic_records::CoverageReasons>> {
    let row: Option<([i64; 4], [bool; 3])> = db
        .prepare_cached(
            "SELECT macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics
             FROM semantic_coverage_reasons WHERE payload_id=?1 OR tuple_id=?2",
        )?
        .query_row(params![payload, tuple], |r| {
            Ok((
                [r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?],
                [r.get(4)?, r.get(5)?, r.get(6)?],
            ))
        })
        .optional()?;
    row.map(|(gaps, [capped, omitted, diagnostics])| {
        let mut counts = [0u64; 4];
        for (count, stored) in counts.iter_mut().zip(gaps) {
            *count = u64::try_from(stored).context(SelectedIntegrity(
                "incompatible_index: invalid stored coverage reason count".into(),
            ))?;
        }
        Ok(crate::semantic_records::CoverageReasons::new(
            counts,
            capped,
            omitted,
            diagnostics,
        ))
    })
    .transpose()
}

fn read_semantic(db: &Connection, key: &str) -> Result<crate::semantic_records::SemanticSnapshot> {
    read_semantic_tuple(db, key, None, None, false)
}

pub(crate) fn read_semantic_tuple(
    db: &Connection,
    key: &str,
    selected_tuple: Option<i64>,
    history_syntax: Option<&str>,
    trusted_admitted_raw: bool,
) -> Result<crate::semantic_records::SemanticSnapshot> {
    read_semantic_tuple_for_call(
        db,
        key,
        selected_tuple,
        history_syntax,
        trusted_admitted_raw,
        None,
    )
}

pub(crate) fn read_semantic_tuple_for_call(
    db: &Connection,
    key: &str,
    selected_tuple: Option<i64>,
    history_syntax: Option<&str>,
    trusted_admitted_raw: bool,
    call_id: Option<&[u8]>,
) -> Result<crate::semantic_records::SemanticSnapshot> {
    let source_set: String = db.query_row(
        "SELECT source_set_id FROM native_revisions WHERE id=?1",
        [key],
        |r| r.get(0),
    )?;
    read_semantic_tuple_with_reasons(
        db,
        key,
        selected_tuple,
        history_syntax,
        trusted_admitted_raw,
        call_id,
        selected_tuple.is_none(),
        source_set,
        None,
    )
}

/// A tuple of one revision read as evidence of another (#680 T1): the other revision's native
/// revision, and the freshness its manifest row will carry.
#[cfg_attr(not(feature = "test-support"), allow(dead_code))]
struct ReadAs<'a> {
    revision: &'a str,
    native: &'a str,
    freshness: &'a BTreeMap<i64, crate::semantic_records::Freshness>,
}

/// The stored fields a provenance row's raw-proof link is checked against: the tuple's
/// document and producer, the reading source set, and the row's basis.
pub(crate) struct RawProofContext<'a> {
    pub language: &'a str,
    pub path: &'a str,
    pub producer_id: &'a str,
    pub source_set: &'a str,
    pub basis_revision: &'a str,
    pub artifact_hash: &'a str,
}

/// A provenance row's `derived_from`, from its capture, derived proof ID and its raw proof's
/// record kind and fact digest (`row`). Any other shape, or a raw proof bound elsewhere, is a
/// typed corrupt link. Shared by the tuple reader and #1638's external-target check.
pub(crate) fn semantic_derived_from(
    db: &Connection,
    trusted_admitted_raw: bool,
    row: (Option<i64>, Option<String>, Option<String>, Option<Vec<u8>>),
    context: &RawProofContext<'_>,
) -> Result<Option<crate::semantic_records::DerivedFrom>> {
    use crate::semantic_records as sem;
    let (capture_id, derived, record_kind, fact_digest) = row;
    let fact_digest = fact_digest
        .map(|digest| id_codec::decode_digest(&digest))
        .transpose()?;
    // A derived row's record kind and fact digest are its raw proof's (#1248 PR 2): a
    // missing proof leaves them NULL and fails as a corrupt raw proof link below.
    Ok(match (capture_id, derived, record_kind, fact_digest) {
        (None, None, None, None) => None,
        (Some(_), Some(proof), Some(kind), Some(digest)) if trusted_admitted_raw => {
            Some(sem::DerivedFrom {
                provenance_id: proof,
                record_kind: semantic_enum(kind)?,
                fact_digest: digest,
            })
        }
        (Some(capture), Some(proof), Some(kind), Some(digest)) => {
            // Reads trust the raw proof rows admission validated and published (#261):
            // the envelope bytes are not stored (#1248 PR 3), so this checks only the
            // row's binding to its capture and the proof ID it commits to. A missing
            // proof fails typed.
            type RawRow = (String, String, String, String, String, String);
            let raw: Option<RawRow> = db.query_row(
                "SELECT d.language,d.path,c.producer_id,c.source_set_id,c.captured_revision,c.artifact_hash FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id JOIN semantic_raw_captures c ON c.capture_id=p.capture_id WHERE p.capture_id=?1 AND p.proof_id=?2",
                params![capture, id_codec::encode_digest(&proof)],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
            ).optional()?;
            let (
                stored_language,
                stored_path,
                stored_producer,
                stored_source_set,
                stored_revision,
                stored_artifact,
            ) = raw.context(SelectedIntegrity(
                "incompatible_index: missing raw proof".into(),
            ))?;
            // The record kind and fact digest are this row's own, read by the join above.
            selected_ensure!(
                stored_language == context.language
                    && stored_path == context.path
                    && stored_producer == context.producer_id
                    && stored_source_set == context.source_set
                    && stored_revision == context.basis_revision
                    && stored_artifact == context.artifact_hash
                    && crate::native_ids::digest(
                        b"trellis.capture-proof.v1\0",
                        &crate::native_ids::canonical(
                            &serde_json::json!({"producerId":stored_producer,"artifactHash":stored_artifact,"sourceSetId":stored_source_set,"sourceRevision":stored_revision,"language":stored_language,"relativePath":stored_path,"factDigest":digest})
                        )
                    ) == proof,
                "incompatible_index: corrupt raw proof binding"
            );
            Some(sem::DerivedFrom {
                provenance_id: proof,
                record_kind: semantic_enum(kind)?,
                fact_digest: digest,
            })
        }
        _ => {
            return Err(
                SelectedIntegrity("incompatible_index: corrupt raw proof link".into()).into(),
            );
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn read_semantic_tuple_with_reasons(
    db: &Connection,
    key: &str,
    selected_tuple: Option<i64>,
    history_syntax: Option<&str>,
    trusted_admitted_raw: bool,
    call_id: Option<&[u8]>,
    with_reasons: bool,
    source_set: String,
    read_as: Option<ReadAs<'_>>,
) -> Result<crate::semantic_records::SemanticSnapshot> {
    use crate::native_records::DocumentKey;
    use crate::semantic_records as sem;
    let mut result = sem::SemanticSnapshot {
        producers: vec![],
        coverage: vec![],
        provenance: vec![],
        symbols: vec![],
        declaration_bindings: vec![],
        references: vec![],
        call_bindings: vec![],
        type_relationships: vec![],
    };
    let descriptors=db.prepare("SELECT p.id,p.version,p.executable_hash,p.kind,p.position_encoding FROM semantic_revision_producers h JOIN semantic_producers p ON p.id=h.id AND p.version=h.version WHERE h.revision_id=?1 AND (?2 IS NULL OR EXISTS(SELECT 1 FROM semantic_coverage c WHERE c.tuple_id=?2 AND c.revision_id=h.revision_id AND c.producer_id=h.id AND c.producer_version=h.version)) ORDER BY p.id,p.version")?.query_map(params![key, selected_tuple],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, version, executable_hash, kind, encoding) in descriptors {
        let languages = semantic_ordered(
            db,
            "SELECT ordinal,language FROM semantic_producer_languages WHERE id=?1 AND version=?2 ORDER BY ordinal",
            &[&id, &version],
        )?;
        result.producers.push(sem::Producer {
            id,
            version,
            executable_hash,
            kind: semantic_enum(kind)?,
            languages,
            position_encoding: semantic_enum(encoding)?,
        });
    }
    let tuples=db.prepare("SELECT tuple_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic,payload_id FROM semantic_coverage WHERE revision_id=?1 AND (?2 IS NULL OR tuple_id=?2) ORDER BY tuple_id")?.query_map(params![key, selected_tuple],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,bool>(5)?,r.get::<_,bool>(6)?,r.get::<_,String>(7)?,r.get::<_,Option<String>>(8)?,r.get::<_,Option<i64>>(9)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (
        tuple,
        producer_id,
        _version,
        language,
        path,
        requested,
        selected,
        state,
        diagnostic,
        payload,
    ) in tuples
    {
        native_first::context::validate_tuple(db, key, &producer_id, payload)?;
        let projection = match &read_as {
            Some(read_as) => semantic_payload::project_payload(
                db,
                key,
                tuple,
                semantic_payload::FreshnessSource::Publication(read_as.freshness),
            )?
            .read_as(read_as.revision, read_as.native),
            None => semantic_payload::project_payload(
                db,
                key,
                tuple,
                semantic_payload::FreshnessSource::Stored,
            )?,
        };
        let supported_roles = semantic_ordered(
            db,
            "SELECT ordinal,role FROM semantic_coverage_roles WHERE kind='supported' AND (payload_id=?1 OR tuple_id=?2) ORDER BY ordinal",
            &[&payload, &tuple],
        )?;
        let observed_roles = semantic_ordered(
            db,
            "SELECT ordinal,role FROM semantic_coverage_roles WHERE kind='observed' AND (payload_id=?1 OR tuple_id=?2) ORDER BY ordinal",
            &[&payload, &tuple],
        )?;
        result.coverage.push(sem::Coverage {
            producer_id: producer_id.clone(),
            language: semantic_enum(language.clone())?,
            source_set_id: source_set.clone(),
            document_path: path.clone(),
            revision_id: projection.native().to_owned(),
            requested,
            selected,
            state: semantic_enum(state)?,
            supported_roles,
            observed_roles,
            diagnostic,
            // Import-time reasons belong to whole-revision snapshots, not answer projections.
            // The witnessed rejoin explicitly reads its required tuple metadata.
            reasons: if with_reasons {
                read_coverage_reasons(db, payload, tuple)?
            } else {
                None
            },
        });
        let document = DocumentKey {
            source_set_id: source_set.clone(),
            language: language.clone(),
            path: path.clone(),
        };
        // #1638: with one call, drive the read from that call's bindings, a keyed lookup,
        // instead of filtering every provenance row of the payload.
        let call_filter = if call_id.is_some() {
            "AND p.ordinal IN (SELECT provenance_ordinal FROM semantic_call_bindings WHERE payload_id=?1 AND call_id=?5)"
        } else {
            "AND ?5 IS NULL"
        };
        let rows=db.prepare(&format!("SELECT p.ordinal,pay.content_hash,p.evidence_kind,CASE WHEN p.derived_from_provenance_id IS NULL THEN NULL ELSE lower(hex(p.derived_from_provenance_id)) END,b.producer_id,b.producer_version,b.producer_hash,b.artifact_hash,b.language,b.source_set_id,b.captured_native_revision_id,b.source_manifest_hash,b.toolchain_hash,b.config_hash,b.dependency_hash,b.basis_id,p.capture_id,r.record_kind,r.fact_digest FROM semantic_provenance p LEFT JOIN semantic_payloads pay ON pay.payload_id=p.payload_id JOIN semantic_basis b ON b.payload_id=p.payload_id AND b.basis_id=p.basis_id LEFT JOIN semantic_raw_proofs r ON r.capture_id=p.capture_id AND r.proof_id=p.derived_from_provenance_id WHERE p.payload_id=?1 {call_filter} AND (?2 IS NULL OR p.ordinal IN (SELECT provenance_ordinal FROM semantic_declaration_bindings WHERE payload_id=?1 AND syntax_id=?2 UNION SELECT s.provenance_ordinal FROM semantic_symbols s JOIN semantic_symbol_targets t ON t.symbol_id=s.symbol_id WHERE s.payload_id=?1 AND t.kind='internal' AND t.internal_syntax_id=?2 AND t.internal_language=?3 AND t.internal_path=?4 UNION SELECT provenance_ordinal FROM semantic_type_relationships WHERE payload_id=?1 AND source_kind='internal' AND source_internal_syntax_id=?2 AND source_internal_language=?3 AND source_internal_path=?4)) ORDER BY p.ordinal"))?.query_map(params![payload, history_syntax.and_then(id_codec::encode_sid), language, path, call_id],|r|{
            Ok((r.get::<_,i64>(0)?,r.get::<_,Option<Vec<u8>>>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,String>(9)?,r.get::<_,String>(10)?,r.get::<_,String>(11)?,r.get::<_,String>(12)?,r.get::<_,String>(13)?,r.get::<_,String>(14)?,r.get::<_,i64>(15)?,r.get::<_,Option<i64>>(16)?,r.get::<_,Option<String>>(17)?,r.get::<_,Option<Vec<u8>>>(18)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        for (
            ordinal,
            content_hash,
            evidence_kind,
            derived,
            producer,
            version,
            producer_hash,
            artifact_hash,
            basis_language,
            basis_source_set,
            basis_revision,
            source_manifest_hash,
            toolchain_hash,
            config_hash,
            dependency_hash,
            basis_id,
            capture_id,
            record_kind,
            fact_digest,
        ) in rows
        {
            // Both digests are decoded strictly: a BLOB of the wrong length is corruption.
            let content_hash =
                id_codec::decode_digest(&content_hash.context(SelectedIntegrity(
                    "incompatible_index: semantic payload without its content hash".into(),
                ))?)?;
            let derived_from = semantic_derived_from(
                db,
                trusted_admitted_raw,
                (capture_id, derived, record_kind, fact_digest),
                &RawProofContext {
                    language: &language,
                    path: &path,
                    producer_id: &producer_id,
                    source_set: &source_set,
                    basis_revision: &basis_revision,
                    artifact_hash: &artifact_hash,
                },
            )?;
            let lookup_dependencies = semantic_lookup_dependencies(db, basis_id)?;
            result.provenance.push(sem::Provenance {
                id: projection.provenance_id(ordinal)?,
                producer_id: producer_id.clone(),
                document: document.clone(),
                revision_id: projection.native().to_owned(),
                content_hash,
                evidence_kind: semantic_enum(evidence_kind)?,
                basis: Some(sem::SemanticBasis {
                    producer_id: producer,
                    producer_version: version,
                    producer_hash,
                    artifact_hash,
                    language: semantic_enum(basis_language)?,
                    source_set_id: basis_source_set,
                    revision_id: basis_revision,
                    source_manifest_hash,
                    toolchain_hash,
                    config_hash,
                    dependency_hash,
                    lookup_dependencies,
                }),
                freshness: projection.freshness(basis_id)?,
                derived_from,
            });
        }
        if history_syntax.is_none() {
            read_semantic_facts(db, &projection, &document, &mut result, call_id)?;
        }
    }
    Ok(result)
}

pub(crate) fn read_semantic_history(
    db: &Connection,
    key: &str,
    index_revision: u64,
    producer_id: &str,
    document: &crate::native_records::DocumentKey,
    syntax_id: &str,
) -> Result<Option<SemanticHistory>> {
    use crate::semantic_records::{CoverageState, Freshness};
    let source_set: String = db.query_row(
        "SELECT source_set_id FROM native_revisions WHERE id=?1",
        [key],
        |r| r.get(0),
    )?;
    if source_set != document.source_set_id {
        return Ok(None);
    }
    let selected_tuple: Option<i64> = db.query_row(
        "SELECT tuple_id FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND language=?3 AND path=?4",
        params![key, producer_id, document.language, document.path], |r| r.get(0),
    ).optional()?;
    if let Some(selected_tuple) = selected_tuple {
        let selected_snapshot = read_semantic_tuple(db, key, Some(selected_tuple), None, false)?;
        let [selected_coverage] = <[_; 1]>::try_from(selected_snapshot.coverage).map_err(|_| {
            SelectedIntegrity("incompatible_index: corrupt selected semantic coverage".into())
        })?;
        let state: CoverageState = selected_coverage.state;
        if !matches!(state, CoverageState::Failed | CoverageState::Omitted) {
            return Ok(None);
        }
        selected_ensure!(
            selected_snapshot.provenance.is_empty()
                && selected_snapshot.symbols.is_empty()
                && selected_snapshot.declaration_bindings.is_empty()
                && selected_snapshot.references.is_empty()
                && selected_snapshot.call_bindings.is_empty()
                && selected_snapshot.type_relationships.is_empty(),
            "incompatible_index: corrupt unselected semantic tuple contains facts"
        );
    } else {
        // Native-first N has no current tuple for a projected document: its retained history
        // is served as before, labelled by presentation freshness (#620 ruling on A6).
        let pin = IndexPin {
            index_generation: key
                .strip_prefix("pin:v1:")
                .and_then(|rest| rest.rsplit_once(':'))
                .and_then(|(generation, _)| generation.parse().ok())
                .context("invalid semantic history pin")?,
            index_revision,
        };
        if native_first::semantic_projection_for(
            db,
            pin,
            producer_id,
            &document.language,
            &document.path,
        )?
        .is_none()
        {
            return Ok(None);
        }
    }
    let selected_document: Option<String> = db.query_row(
        "SELECT v.content_hash FROM revision_documents d JOIN document_versions v ON v.vid=d.vid WHERE d.revision_id=?1 AND d.language=?2 AND d.path=?3",
        params![key, document.language, document.path], |r| r.get(0),
    ).optional()?;
    let selected_header: (String, String, String, String) = db.query_row(
        "SELECT native_revision_id,toolchain_hash,config_hash,dependency_hash FROM native_revisions WHERE id=?1",
        [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let selected_descriptor: Option<(String, String)> = db.query_row(
        "SELECT p.version,p.executable_hash FROM semantic_requested_producers p JOIN semantic_requested_producer_languages l ON l.revision_id=p.revision_id AND l.id=p.id WHERE p.revision_id=?1 AND p.id=?2 AND l.language=?3",
        params![key, producer_id, document.language], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    // published_index_revision orders storage pins; never order immutable IDs or
    // fall through to an older tuple when the newest eligible one has no fact.
    let previous: Option<(String, i64)> = db.query_row(
        "SELECT r.id,c.tuple_id FROM semantic_coverage c JOIN native_revisions r ON r.id=c.revision_id JOIN native_revision_supersessions s ON s.revision_id=r.id AND s.state='retained' WHERE c.producer_id=?1 AND c.language=?2 AND c.path=?3 AND r.source_set_id=?4 AND c.state IN ('complete','partial') AND r.published_index_revision<?5 AND NOT EXISTS (SELECT 1 FROM revision_capture_inputs i WHERE i.revision_id=r.id AND i.input_key IN ('__released:v1','__pending_release:v1')) ORDER BY r.published_index_revision DESC LIMIT 1",
        params![producer_id, document.language, document.path, document.source_set_id, index_revision as i64],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    let Some((previous_key, tuple)) = previous else {
        return Ok(None);
    };
    let snapshot = read_semantic_tuple(db, &previous_key, Some(tuple), Some(syntax_id), false)?;
    let [coverage] = <[_; 1]>::try_from(snapshot.coverage).map_err(|_| {
        SelectedIntegrity("incompatible_index: corrupt semantic history coverage".into())
    })?;
    let provenance = snapshot.provenance;
    let historical_descriptor = snapshot
        .producers
        .first()
        .map(|p| (&p.version, &p.executable_hash));
    let historical_bases = db.prepare("SELECT producer_version,producer_hash,source_set_id,captured_native_revision_id,source_manifest_hash,toolchain_hash,config_hash,dependency_hash FROM semantic_basis WHERE payload_id=(SELECT payload_id FROM semantic_coverage WHERE tuple_id=?1)")?
        .query_map([tuple], |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, String>(2)?,r.get::<_, String>(3)?,r.get::<_, String>(4)?,r.get::<_, String>(5)?,r.get::<_, String>(6)?,r.get::<_, String>(7)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let rows = db.prepare("SELECT d.ordinal,d.language,d.path,v.content_hash FROM revision_documents d JOIN document_versions v ON v.vid=d.vid WHERE d.revision_id=?1 ORDER BY d.ordinal")?
        .query_map([key], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut manifest = Vec::with_capacity(rows.len());
    for (ordinal, language, path, content_hash) in rows {
        selected_ensure!(
            ordinal == manifest.len() as i64,
            "incompatible_index: corrupt semantic history manifest ordinal"
        );
        manifest.push(serde_json::json!({"document":{"sourceSetId":document.source_set_id,"language":language,"path":path},"contentHash":content_hash}));
    }
    let manifest_hash = crate::native_ids::digest(
        b"",
        &crate::native_ids::canonical(&serde_json::json!(manifest)),
    );
    let historical_document_hash: String = db.query_row(
        "SELECT v.content_hash FROM revision_documents d JOIN document_versions v ON v.vid=d.vid WHERE d.revision_id=?1 AND d.language=?2 AND d.path=?3",
        params![previous_key, document.language, document.path], |r| r.get(0),
    )?;
    let presentation_freshness = if selected_document.as_ref() != Some(&historical_document_hash) {
        Freshness::Stale
    } else if historical_bases.iter().any(
        |(version, hash, source_set, revision, manifest, toolchain, config, dependency)| {
            selected_descriptor
                .as_ref()
                .is_none_or(|(current_version, current_hash)| {
                    version != current_version || hash != current_hash
                })
                || source_set != &document.source_set_id
                || revision != &selected_header.0
                || manifest != &manifest_hash
                || toolchain != &selected_header.1
                || config != &selected_header.2
                || dependency != &selected_header.3
        },
    ) || (historical_bases.is_empty()
        && (coverage.revision_id != selected_header.0
            || selected_descriptor
                .as_ref()
                .is_none_or(|(version, hash)| historical_descriptor != Some((version, hash)))))
    {
        Freshness::PossiblyStale
    } else {
        Freshness::Fresh
    };
    Ok(Some(SemanticHistory {
        coverage,
        provenance,
        presentation_freshness,
    }))
}

fn read_semantic_facts(
    db: &Connection,
    projection: &semantic_payload::PayloadProjection<'_>,
    document: &crate::native_records::DocumentKey,
    result: &mut crate::semantic_records::SemanticSnapshot,
    selected_call: Option<&[u8]>,
) -> Result<()> {
    use crate::semantic_records as sem;
    let source_set = &document.source_set_id;
    let Some(tuple) = projection.payload_id else {
        return Ok(());
    };
    if selected_call.is_some() {
        return read_semantic_call_facts(db, projection, document, result, selected_call);
    }
    let symbol_rows=db.prepare("SELECT symbol_id,ordinal,key_scheme,key_symbol,key_scope,key_document_language,key_document_path,display_name,provenance_ordinal FROM semantic_symbols WHERE payload_id=?1 ORDER BY ordinal")?.query_map([tuple],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,Option<String>>(5)?,r.get::<_,Option<String>>(6)?,r.get::<_,Option<String>>(7)?,r.get::<_,i64>(8)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    // Keep child statements alive across their fact loops: cache return clears bindings.
    let mut symbol_targets = db.prepare_cached(
        "SELECT * FROM semantic_symbol_targets WHERE symbol_id=?1 ORDER BY ordinal",
    )?;
    for (
        ordinal,
        (id, stored, scheme, symbol, scope, language, path, display_name, provenance_id),
    ) in symbol_rows.into_iter().enumerate()
    {
        selected_ensure!(
            ordinal as i64 == stored,
            "incompatible_index: corrupt semantic symbol ordinal"
        );
        result.symbols.push(sem::Symbol {
            key: semantic_symbol_key_read(scheme, symbol, scope, language, path, source_set)?,
            display_name,
            declarations: semantic_targets(&mut symbol_targets, 2, &[&id], &projection.scope())?,
            provenance_id: projection.provenance_id(provenance_id)?,
        });
    }
    let binding_rows=db.prepare("SELECT binding_id,ordinal,syntax_id,provenance_ordinal,join_document_language,join_document_path,join_native_revision_id,lower(hex(join_content_hash)),join_start,join_end,join_kind,join_status,join_diagnostic FROM semantic_declaration_bindings WHERE payload_id=?1 ORDER BY ordinal")?.query_map([tuple],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<Vec<u8>>>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,Option<String>>(6)?,r.get::<_,String>(7)?,r.get::<_,i64>(8)?,r.get::<_,i64>(9)?,r.get::<_,String>(10)?,r.get::<_,String>(11)?,r.get::<_,Option<String>>(12)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut declaration_symbols = db.prepare_cached(
        "SELECT ordinal,scheme,symbol,scope,document_language,document_path FROM semantic_declaration_binding_symbols WHERE binding_id=?1 ORDER BY ordinal",
    )?;
    let mut declaration_candidates = db.prepare_cached(
        "SELECT ordinal,candidate_id FROM semantic_declaration_join_candidates WHERE binding_id=?1 ORDER BY ordinal",
    )?;
    for (
        ordinal,
        (
            id,
            stored,
            syntax,
            provenance_id,
            language,
            path,
            revision_id,
            content_hash,
            start,
            end,
            kind,
            status,
            diagnostic,
        ),
    ) in binding_rows.into_iter().enumerate()
    {
        selected_ensure!(
            ordinal as i64 == stored,
            "incompatible_index: corrupt semantic declaration ordinal"
        );
        result.declaration_bindings.push(sem::DeclarationBinding {
            syntax_id: syntax
                .map(|id| {
                    id_codec::decode_sid(&id).context(SelectedIntegrity(
                        "incompatible_index: corrupt semantic syntax ID".into(),
                    ))
                })
                .transpose()?,
            symbols: semantic_symbol_keys(&mut declaration_symbols, id, source_set)?,
            join: sem::Join {
                anchor: sem::MeasuredAnchor {
                    document: crate::native_records::DocumentKey {
                        source_set_id: source_set.clone(),
                        language,
                        path,
                    },
                    revision_id: projection.revision(revision_id),
                    content_hash,
                    range: crate::native_records::Range {
                        start: start.try_into().context(SelectedIntegrity(
                            "incompatible_index: invalid semantic start".into(),
                        ))?,
                        end: end.try_into().context(SelectedIntegrity(
                            "incompatible_index: invalid semantic end".into(),
                        ))?,
                    },
                    kind: semantic_enum(kind)?,
                },
                status: semantic_enum(status)?,
                candidate_ids: semantic_candidate_ids(
                    &mut declaration_candidates,
                    id,
                    "declaration",
                )?,
                diagnostic,
            },
            provenance_id: projection.provenance_id(provenance_id)?,
        });
    }
    let reference_rows = db
        .prepare("SELECT * FROM semantic_references WHERE payload_id=?1 ORDER BY rowid")?
        .query_map([tuple], |r| {
            let target = semantic_target_read(r, 10, &projection.scope()).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(e.to_string())),
                )
            })?;
            Ok((
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                target,
                r.get::<_, i64>(20)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut reference_roles = db.prepare_cached(
        "SELECT ordinal,role FROM semantic_reference_roles WHERE payload_id=?1 AND reference_id=?2 ORDER BY ordinal",
    )?;
    let mut reference_candidates = db.prepare_cached(
        "SELECT * FROM semantic_reference_candidates WHERE payload_id=?1 AND reference_id=?2 ORDER BY ordinal",
    )?;
    for (
        id,
        ordinal,
        owner,
        start,
        end,
        spelling,
        lookup_key,
        site,
        resolution,
        declared_target,
        provenance_id,
    ) in reference_rows
    {
        let roles = semantic_ordered_rows(&mut reference_roles, &[&tuple, &id])?;
        let candidates = semantic_targets(
            &mut reference_candidates,
            3,
            &[&tuple, &id],
            &projection.scope(),
        )?;
        result.references.push(sem::Reference {
            id: id_codec::decode_occ(&id).context(SelectedIntegrity(
                "incompatible_index: corrupt semantic reference ID".into(),
            ))?,
            owner_syntax_id: id_codec::decode_sid(&owner).context(SelectedIntegrity(
                "incompatible_index: corrupt semantic owner ID".into(),
            ))?,
            ordinal: ordinal.try_into().context(SelectedIntegrity(
                "incompatible_index: invalid semantic ordinal".into(),
            ))?,
            document: document.clone(),
            revision_id: projection.native().to_owned(),
            range: crate::native_records::Range {
                start: start.try_into().context(SelectedIntegrity(
                    "incompatible_index: invalid semantic start".into(),
                ))?,
                end: end.try_into().context(SelectedIntegrity(
                    "incompatible_index: invalid semantic end".into(),
                ))?,
            },
            spelling,
            lookup_key,
            site: semantic_enum(site)?,
            roles,
            resolution: semantic_enum(resolution)?,
            declared_target,
            candidates,
            provenance_id: projection.provenance_id(provenance_id)?,
        });
    }
    read_semantic_call_facts(db, projection, document, result, None)?;
    let relationship_rows = db
        .prepare("SELECT * FROM semantic_type_relationships WHERE payload_id=?1 ORDER BY ordinal")?
        .query_map([tuple], |r| {
            let source = semantic_target_read(r, 4, &projection.scope()).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(e.to_string())),
                )
            })?;
            let target = semantic_target_read(r, 14, &projection.scope()).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    14,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(e.to_string())),
                )
            })?;
            Ok((
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                source,
                target,
                r.get::<_, i64>(24)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (ordinal, (stored, kind, source, target, provenance_id)) in
        relationship_rows.into_iter().enumerate()
    {
        selected_ensure!(
            ordinal as i64 == stored,
            "incompatible_index: corrupt semantic relationship ordinal"
        );
        result.type_relationships.push(sem::TypeRelationship {
            kind: semantic_enum(kind)?,
            source: source.context(SelectedIntegrity(
                "incompatible_index: missing semantic source".into(),
            ))?,
            target: target.context(SelectedIntegrity(
                "incompatible_index: missing semantic target".into(),
            ))?,
            provenance_id: projection.provenance_id(provenance_id)?,
        });
    }
    Ok(())
}

fn read_semantic_call_facts(
    db: &Connection,
    projection: &semantic_payload::PayloadProjection<'_>,
    document: &crate::native_records::DocumentKey,
    result: &mut crate::semantic_records::SemanticSnapshot,
    selected_call: Option<&[u8]>,
) -> Result<()> {
    let Some(tuple) = projection.payload_id else {
        return Ok(());
    };
    // #1638: a selected call is a keyed lookup on (payload_id, call_id). Its few rows are sorted
    // after the lookup (`ordinal+0`); ordering by the bare column would walk the payload's
    // ordinal index instead.
    let (call_filter, order) = if selected_call.is_some() {
        ("call_id=?2", "ordinal+0")
    } else {
        ("?2 IS NULL", "ordinal")
    };
    let call_rows = db
        .prepare(&format!(
            "SELECT * FROM semantic_call_bindings WHERE payload_id=?1 AND {call_filter} ORDER BY {order}"
        ))?
        .query_map(params![tuple, selected_call], |r| {
            semantic_call_binding_row(r, projection)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut children = SemanticCallChildren::prepare(db)?;
    for (ordinal, row) in call_rows.into_iter().enumerate() {
        selected_ensure!(
            selected_call.is_some() || ordinal as i64 == row.stored,
            "incompatible_index: corrupt semantic call ordinal"
        );
        let provenance = projection.provenance_id(row.provenance)?;
        result.call_bindings.push(decode_semantic_call_binding(
            row,
            projection,
            &document.source_set_id,
            &mut children,
            provenance,
        )?);
    }
    Ok(())
}

/// One stored call-binding row (`SELECT *`, columns 0 to 28), its declared target
/// already read through the payload projection's scope.
pub(crate) struct SemanticCallBindingRow {
    id: i64,
    stored: i64,
    call_id: Option<Vec<u8>>,
    language: String,
    path: String,
    revision_id: Option<String>,
    content_hash: Vec<u8>,
    start: i64,
    end: i64,
    kind: String,
    status: String,
    diagnostic: Option<String>,
    resolution: String,
    declared_target: Option<crate::semantic_records::Target>,
    dispatch: String,
    possible_dispatch_complete: bool,
    stale_target: Option<bool>,
    /// The provenance row's ordinal.
    pub provenance: i64,
    capture_bound: bool,
}

/// Reads a call-binding row's columns from `r` (0 to 28, in table order).
pub(crate) fn semantic_call_binding_row(
    r: &rusqlite::Row<'_>,
    projection: &semantic_payload::PayloadProjection<'_>,
) -> rusqlite::Result<SemanticCallBindingRow> {
    let declared_target = semantic_target_read(r, 14, &projection.scope()).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            14,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(e.to_string())),
        )
    })?;
    Ok(SemanticCallBindingRow {
        id: r.get(0)?,
        stored: r.get(2)?,
        call_id: r.get(3)?,
        language: r.get(4)?,
        path: r.get(5)?,
        revision_id: r.get(6)?,
        content_hash: r.get(7)?,
        start: r.get(8)?,
        end: r.get(9)?,
        kind: r.get(10)?,
        status: r.get(11)?,
        diagnostic: r.get(12)?,
        resolution: r.get(13)?,
        declared_target,
        dispatch: r.get(24)?,
        possible_dispatch_complete: r.get(25)?,
        stale_target: r.get(26)?,
        provenance: r.get(27)?,
        capture_bound: r.get(28)?,
    })
}

/// The cached statements a call binding's child rows are read with.
pub(crate) struct SemanticCallChildren<'c> {
    join_candidates: rusqlite::CachedStatement<'c>,
    candidates: rusqlite::CachedStatement<'c>,
    possible_dispatch: rusqlite::CachedStatement<'c>,
}

impl<'c> SemanticCallChildren<'c> {
    pub(crate) fn prepare(db: &'c Connection) -> Result<Self> {
        Ok(Self {
            join_candidates: db.prepare_cached(
                "SELECT ordinal,candidate_id FROM semantic_call_join_candidates WHERE binding_id=?1 ORDER BY ordinal",
            )?,
            candidates: db.prepare_cached(
                "SELECT * FROM semantic_call_candidates WHERE binding_id=?1 ORDER BY ordinal",
            )?,
            possible_dispatch: db.prepare_cached(
                "SELECT * FROM semantic_call_possible_dispatch WHERE binding_id=?1 ORDER BY ordinal",
            )?,
        })
    }
}

/// Decodes one stored call binding as the reading revision sees it: call ID, join (document,
/// revision, hash, range, kind, status, candidate IDs), resolution, declared target, candidates,
/// dispatch (#1279, through the projection) and possible dispatch. Every malformed field fails
/// as `SelectedIntegrity`. `provenance` is the row's provenance ID. Shared by the tuple reader
/// and #1638's external-target check.
pub(crate) fn decode_semantic_call_binding(
    row: SemanticCallBindingRow,
    projection: &semantic_payload::PayloadProjection<'_>,
    source_set: &str,
    children: &mut SemanticCallChildren<'_>,
    provenance: String,
) -> Result<crate::semantic_records::CallBinding> {
    use crate::semantic_records as sem;
    let SemanticCallBindingRow {
        id,
        stored: _,
        call_id,
        language,
        path,
        revision_id,
        content_hash,
        start,
        end,
        kind,
        status,
        diagnostic,
        resolution,
        declared_target,
        dispatch,
        possible_dispatch_complete,
        stale_target,
        provenance: _,
        capture_bound,
    } = row;
    // #1279: the reading revision's dispatch, through the shared projection.
    let dispatch = projection.dispatch(
        semantic_enum(dispatch)?,
        capture_bound,
        declared_target.as_ref(),
    )?;
    Ok(sem::CallBinding {
        call_id: call_id
            .map(|id| {
                id_codec::decode_occ(&id).context(SelectedIntegrity(
                    "incompatible_index: corrupt semantic call ID".into(),
                ))
            })
            .transpose()?,
        join: sem::Join {
            anchor: sem::MeasuredAnchor {
                document: crate::native_records::DocumentKey {
                    source_set_id: source_set.to_owned(),
                    language,
                    path,
                },
                revision_id: projection.revision(revision_id),
                content_hash: id_codec::decode_digest(&content_hash)?,
                range: crate::native_records::Range {
                    start: start.try_into().context(SelectedIntegrity(
                        "incompatible_index: invalid semantic start".into(),
                    ))?,
                    end: end.try_into().context(SelectedIntegrity(
                        "incompatible_index: invalid semantic end".into(),
                    ))?,
                },
                kind: semantic_enum(kind)?,
            },
            status: semantic_enum(status)?,
            candidate_ids: semantic_candidate_ids(&mut children.join_candidates, id, "call")?,
            diagnostic,
        },
        resolution: semantic_enum(resolution)?,
        declared_target,
        candidates: semantic_targets(&mut children.candidates, 2, &[&id], &projection.scope())?,
        dispatch,
        possible_dispatch: semantic_targets(
            &mut children.possible_dispatch,
            2,
            &[&id],
            &projection.scope(),
        )?,
        possible_dispatch_complete,
        stale_target,
        provenance_id: provenance,
    })
}

/// The pinned identity kind of a producer id; every producer outside the synthetic pin is an executable.
fn producer_identity_kind(producer_id: &str) -> &'static str {
    crate::producer_pin::pinned_producer_by_id(producer_id)
        .map_or(
            crate::batch_descriptor::IdentityKind::Executable,
            |pinned| pinned.identity_kind,
        )
        .as_str()
}

/// The `document_versions.id` of a document at `key`.
fn document_version_id(
    db: &Connection,
    key: &str,
    language: &str,
    path: &str,
) -> Result<Option<String>> {
    Ok(db
        .prepare_cached("SELECT v.id FROM revision_documents d JOIN document_versions v ON v.vid=d.vid WHERE d.revision_id=?1 AND d.language=?2 AND d.path=?3")?
        .query_row(params![key, language, path], |r| r.get(0))
        .optional()?)
}

fn insert_coverage_reasons(
    db: &Connection,
    payload: Option<i64>,
    tuple: Option<i64>,
    reasons: &crate::semantic_records::CoverageReasons,
) -> Result<()> {
    let gaps = reasons.gaps();
    execute_cached(
        db,
        "INSERT INTO semantic_coverage_reasons(payload_id,tuple_id,macro_invocation,attribute_item,macro_definition,other,capped,omitted,captured_diagnostics) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            payload,
            tuple,
            i64::try_from(gaps[0])?,
            i64::try_from(gaps[1])?,
            i64::try_from(gaps[2])?,
            i64::try_from(gaps[3])?,
            reasons.capped,
            reasons.omitted,
            reasons.captured_diagnostics
        ],
    )?;
    Ok(())
}

/// The columns that identify a basis, plus its lookup dependencies.
fn basis_identity(basis: &crate::semantic_records::SemanticBasis) -> Result<Vec<String>> {
    let mut identity = vec![
        basis.producer_id.clone(),
        basis.producer_version.clone(),
        basis.producer_hash.clone(),
        basis.artifact_hash.clone(),
        semantic_variant(&basis.language)?,
        basis.source_set_id.clone(),
        basis.revision_id.clone(),
        basis.source_manifest_hash.clone(),
        basis.toolchain_hash.clone(),
        basis.config_hash.clone(),
        basis.dependency_hash.clone(),
    ];
    identity.extend(basis.lookup_dependencies.iter().cloned());
    Ok(identity)
}

/// Writes every coverage tuple of `publication`: a manifest row per document that names a
/// payload, unless the row is unrequested or omitted with no facts (D1). `batch` is the raw
/// batch the publication was joined from and the revision it captured; only a batch-written
/// payload can be reused.
fn write_import_coverage(
    db: &Connection,
    key: &str,
    publication: &crate::semantic_records::SemanticPublication,
    batch: Option<PayloadBatch<'_>>,
    inputs: &semantic_payload::KeyInputs,
) -> Result<()> {
    for coverage in &publication.coverage {
        let plan = prewrite_coverage(db, key, coverage, publication, batch, inputs, None)?;
        write_coverage_manifest(db, key, &plan)?;
    }
    Ok(())
}

/// The raw batch a publication's payloads are keyed by (D4): its id and the pin of its
/// capture, and for a delta the base's (#1416). A delta's inherited document is keyed by its
/// base first, so it reuses the base payload when that key matches (R1).
#[derive(Clone, Copy)]
pub(crate) struct PayloadBatch<'a> {
    pub batch: i64,
    pub captured_pin: &'a str,
    pub base: Option<(i64, &'a str)>,
}

impl<'a> PayloadBatch<'a> {
    /// The `(batch, captured pin)` keys a document tries, in order: an inherited document's
    /// base, then the batch itself; a document the batch emitted, the batch only.
    fn candidates(
        self,
        db: &Connection,
        language: &str,
        path: &str,
    ) -> Result<Vec<(i64, &'a str)>> {
        let own = (self.batch, self.captured_pin);
        let Some(base) = self.base else {
            return Ok(vec![own]);
        };
        // An inherited document the delta may affect through a changed symbol's presence is
        // keyed by the delta only: its base key does not capture that change (#1656). The
        // marking is the delta's, so every settlement of its effective batch withholds it.
        let reusable: bool = query_row_cached(
            db,
            "SELECT EXISTS(SELECT 1 FROM semantic_raw_inherited WHERE batch_id=?1 AND language=?2 AND path=?3 AND affected=0)",
            params![self.batch, language, path],
            |r| r.get(0),
        )?;
        Ok(if reusable { vec![base, own] } else { vec![own] })
    }
}

/// One coverage tuple whose payload is written and whose manifest row is not (#995): what the
/// publishing transaction still writes for it.
struct CoveragePlan {
    coverage: crate::semantic_records::Coverage,
    producer_version: String,
    /// The payload the manifest row names; none for a payload-less tuple.
    payload: Option<i64>,
    /// The freshness of each basis the payload records, by its stored basis ID.
    freshness: Vec<(i64, crate::semantic_records::Freshness)>,
    /// Test seam: a reused payload the FULL oracle checks once its manifest row is written.
    #[cfg(feature = "test-support")]
    oracle: Option<(String, crate::semantic_records::SemanticPublication)>,
}

/// Names each head tuple a delta copied (#1656) from a manifest row of revision `key`, with the
/// freshness the join gave each of its payload's bases. The publication's compare-and-swap
/// holds the head the join read, which still names every copied tuple.
fn publish_delta_copies(db: &Connection, key: &str, producer: &str) -> Result<()> {
    let mut statement = db.prepare(
        "SELECT s.language,s.path,d.tuple_id,d.payload_id,d.freshness FROM stage.delta_copies d \
         JOIN stage.sources s ON s.ord=d.source_ord WHERE d.freshness IS NOT NULL ORDER BY d.source_ord",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let (language, path, tuple, payload): (String, String, i64, i64) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        let freshness: Vec<(i64, crate::semantic_records::Freshness)> =
            serde_json::from_str(row.get_ref(4)?.as_str()?).context("delta copy freshness")?;
        let copied = execute_cached(
            db,
            "INSERT INTO semantic_coverage(revision_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic,payload_id) \
             SELECT ?1,producer_id,producer_version,language,path,requested,selected,state,diagnostic,payload_id FROM semantic_coverage \
             WHERE tuple_id=?2 AND producer_id=?3 AND language=?4 AND path=?5 AND payload_id=?6",
            params![key, tuple, producer, language, path, payload],
        )?;
        ensure!(copied == 1, "revision conflict: delta copy source changed");
        let tuple = db.last_insert_rowid();
        for (basis, fresh) in freshness {
            execute_cached(
                db,
                "INSERT INTO semantic_coverage_freshness(revision_id,tuple_id,basis_id,freshness) VALUES(?1,?2,?3,?4)",
                params![key, tuple, basis, semantic_variant(&fresh)?],
            )?;
        }
    }
    Ok(())
}

/// Writes `coverage`'s payload, or finds the stored one its input key names, and returns what
/// its manifest row needs. Nothing it writes is part of any revision until a manifest row
/// names the payload (Decision 0021 item 1), so it may commit before the publication that
/// names it (#995). Every revision row it reads is read at `documents_at`, which has the
/// destination's documents and native revision: the destination itself, or the head whose
/// documents the destination copies unchanged.
fn prewrite_coverage(
    db: &Connection,
    documents_at: &str,
    coverage: &crate::semantic_records::Coverage,
    publication: &crate::semantic_records::SemanticPublication,
    batch: Option<PayloadBatch<'_>>,
    inputs: &semantic_payload::KeyInputs,
    settlement: Option<&str>,
) -> Result<CoveragePlan> {
    use crate::semantic_records as sem;
    let key = documents_at;
    let native: String = query_row_cached(
        db,
        "SELECT native_revision_id FROM native_revisions WHERE id=?1",
        [key],
        |r| r.get(0),
    )?;
    {
        let producer = publication
            .producers
            .iter()
            .find(|p| p.id == coverage.producer_id)
            .context("missing semantic producer")?;
        let language = semantic_variant(&coverage.language)?;
        let owns = semantic_payload::owned_provenance(coverage, publication);
        let plan = |payload: Option<i64>, freshness| CoveragePlan {
            coverage: coverage.clone(),
            producer_version: producer.version.clone(),
            payload,
            freshness,
            #[cfg(feature = "test-support")]
            oracle: None,
        };
        if matches!(
            coverage.state,
            sem::CoverageState::NotRequested | sem::CoverageState::Omitted
        ) && owns.is_empty()
        {
            ensure!(
                coverage.observed_roles.is_empty(),
                "payload-less coverage observed roles"
            );
            return Ok(plan(None, Vec::new()));
        }
        let mut bases: BTreeMap<String, (&sem::SemanticBasis, sem::Freshness)> = BTreeMap::new();
        for proof in publication
            .provenance
            .iter()
            .filter(|p| owns.contains(p.id.as_str()) && p.producer_id == coverage.producer_id)
        {
            let basis = proof
                .basis
                .as_ref()
                .context("missing captured semantic basis")?;
            let known = bases
                .entry(serde_json::to_string(basis)?)
                .or_insert((basis, proof.freshness));
            ensure!(
                known.1 == proof.freshness,
                "semantic freshness differs within a basis"
            );
        }
        let own_version = document_version_id(db, key, &language, &coverage.document_path)?
            .context("semantic document missing from its revision")?;
        let omitted = coverage.reasons.as_ref().is_some_and(|r| r.omitted);
        // #1279: a capture-bound call keeps its `direct`, and every read demotes it while its
        // target's document differs from the capture. Only a batch-written payload has a
        // capture; keyed or not, its settlement kept such a `direct`.
        let mut bound_calls = BTreeSet::new();
        let mut bound_documents = BTreeSet::new();
        if batch.is_some() {
            for (index, call) in publication.call_bindings.iter().enumerate() {
                if owns.contains(call.provenance_id.as_str())
                    && semantic_payload::capture_bound(
                        db,
                        key,
                        &language,
                        &coverage.document_path,
                        call,
                    )?
                    && let Some(sem::Target::Internal { document, .. }) = &call.declared_target
                {
                    bound_calls.insert(index);
                    bound_documents.insert((document.language.clone(), document.path.clone()));
                }
            }
        }
        let projection = semantic_payload::projection_dependencies(&owns, publication);
        // Each candidate batch keys the document with its own capture (D4; #1416 R1). The
        // first whose key names a stored payload is reused; otherwise the last one keys the
        // new payload.
        let candidates = match batch {
            Some(batch) if !omitted => batch.candidates(db, &language, &coverage.document_path)?,
            _ => Vec::new(),
        };
        let keyed_dependencies =
            |captured: Option<&str>| -> Result<Vec<semantic_payload::DependencyRecord>> {
                let mut dependencies = Vec::new();
                for ((dep_language, dep_path), targets) in &projection {
                    selected_ensure!(
                        document_version_id(db, key, dep_language, dep_path)?.is_some(),
                        "incompatible_index: semantic dependency endpoint missing"
                    );
                    let own = *dep_language == language && *dep_path == coverage.document_path;
                    let targets = targets
                        .iter()
                        .map(|(syntax_id, flags)| {
                            Ok((
                                id_codec::encode_sid(syntax_id)
                                    .context("invalid semantic dependency syntax ID")?,
                                *flags,
                            ))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let term = match captured {
                        Some(captured_pin) if !own => Some(semantic_payload::dependency_term(
                            db,
                            key,
                            captured_pin,
                            dep_language,
                            dep_path,
                            &targets,
                        )?),
                        _ => None,
                    };
                    let captured_hash = match batch {
                        Some(_)
                            if bound_documents
                                .contains(&(dep_language.clone(), dep_path.clone())) =>
                        {
                            semantic_payload::content_hash_at(
                                db,
                                captured.unwrap_or(batch.map_or("", |b| b.captured_pin)),
                                dep_language,
                                dep_path,
                            )?
                        }
                        _ => None,
                    };
                    dependencies.push(semantic_payload::DependencyRecord {
                        language: dep_language.clone(),
                        path: dep_path.clone(),
                        term,
                        targets,
                        captured_hash,
                    });
                }
                Ok(dependencies)
            };
        let mut chosen = None;
        for (index, (candidate, captured_pin)) in candidates.iter().enumerate() {
            let dependencies = keyed_dependencies(Some(captured_pin))?;
            // A base payload's capture-bound calls name their targets' hashes at C; it is
            // reused only while those documents are unchanged at the delta's capture.
            if index + 1 < candidates.len()
                && let Some(own) = batch
            {
                let mut unchanged = true;
                for (dep_language, dep_path) in &bound_documents {
                    unchanged &= semantic_payload::content_hash_at(
                        db,
                        captured_pin,
                        dep_language,
                        dep_path,
                    )? == semantic_payload::content_hash_at(
                        db,
                        own.captured_pin,
                        dep_language,
                        dep_path,
                    )?;
                }
                if !unchanged {
                    continue;
                }
            }
            let terms: Vec<(String, String, String)> = dependencies
                .iter()
                .filter_map(|d| Some((d.language.clone(), d.path.clone(), d.term.clone()?)))
                .collect();
            let (descriptor, captured): (String, String) = query_row_cached(
                db,
                "SELECT descriptor_sha256,captured_revision FROM semantic_raw_batches WHERE batch_id=?1",
                [candidate],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            // A rejoin restores a key the original shared once its destination keeps one
            // claim of it (#1611), which changes this document's rows while every other input
            // stays: the restored keys are part of its payload key.
            let restored = semantic_payload::restored_shared_keys(
                db,
                *candidate,
                &language,
                &coverage.document_path,
                publication
                    .symbols
                    .iter()
                    .filter(|symbol| owns.contains(symbol.provenance_id.as_str())),
            )?;
            let payload_key = semantic_payload::payload_key(
                inputs,
                producer,
                &descriptor,
                &captured,
                &language,
                &coverage.document_path,
                &own_version,
                &terms,
                &restored,
            );
            let hit: Option<i64> = match &payload_key {
                Some(payload_key) => query_row_cached(
                    db,
                    "SELECT payload_id FROM semantic_payloads WHERE payload_key=?1",
                    [payload_key],
                    |r| r.get(0),
                )
                .optional()?,
                None => None,
            };
            let last = index + 1 == candidates.len();
            if hit.is_some() || last {
                chosen = Some((*candidate, *captured_pin, dependencies, payload_key, hit));
                break;
            }
        }
        let (payload_batch, _captured_pin, dependencies, payload_key, hit) = match chosen {
            Some(chosen) => {
                let (candidate, captured_pin, dependencies, payload_key, hit) = chosen;
                (
                    Some(candidate),
                    Some(captured_pin),
                    dependencies,
                    payload_key,
                    hit,
                )
            }
            None => (
                batch.map(|batch| batch.batch),
                batch.map(|batch| batch.captured_pin),
                keyed_dependencies(None)?,
                None,
                None,
            ),
        };
        let (payload, basis_ids) = if let Some(payload) = hit {
            let mut stored: Vec<(i64, Vec<String>)> = Vec::new();
            let mut rows = db.prepare_cached("SELECT basis_id,producer_id,producer_version,producer_hash,artifact_hash,language,source_set_id,captured_native_revision_id,source_manifest_hash,toolchain_hash,config_hash,dependency_hash FROM semantic_basis WHERE payload_id=?1 ORDER BY basis_id")?;
            let mut rows = rows.query([payload])?;
            while let Some(row) = rows.next()? {
                let mut identity = Vec::with_capacity(11);
                for column in 1..12 {
                    identity.push(row.get::<_, String>(column)?);
                }
                let id: i64 = row.get(0)?;
                let mut lookups = db.prepare_cached("SELECT lookup_key FROM semantic_basis_lookup_dependencies WHERE basis_id=?1 ORDER BY ordinal")?;
                identity.extend(
                    lookups
                        .query_map([id], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?,
                );
                stored.push((id, identity));
            }
            let mut ids = BTreeMap::new();
            for (encoded, (basis, _)) in &bases {
                let identity = basis_identity(basis)?;
                let found = stored.iter().find(|(_, other)| *other == identity);
                selected_ensure!(
                    found.is_some(),
                    "incompatible_index: reused payload basis differs"
                );
                ids.insert(encoded.clone(), found.map_or(0, |(id, _)| *id));
            }
            // A payload written before its settlement was recorded takes this one's: equal
            // keys settle equally (#1656).
            if let Some(settlement) = settlement {
                execute_cached(
                    db,
                    "UPDATE semantic_payloads SET tally=?2 WHERE payload_id=?1 AND tally IS NULL",
                    params![payload, settlement],
                )?;
            }
            (payload, ids)
        } else {
            execute_cached(
                db,
                "INSERT INTO semantic_payloads(payload_key,producer_id,producer_version,language,path,version_id,batch_id,join_inputs,tally) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    payload_key,
                    coverage.producer_id,
                    producer.version,
                    language,
                    coverage.document_path,
                    own_version,
                    payload_batch,
                    payload_key.as_ref().map(|_| inputs.join_inputs()),
                    payload_key.as_ref().and(settlement)
                ],
            )?;
            let payload = db.last_insert_rowid();
            let ids = write_semantic_tuple(
                db,
                payload,
                &native,
                coverage,
                publication,
                &owns,
                &dependencies,
                &bound_calls,
            )?;
            (payload, ids)
        };
        let mut freshness = Vec::with_capacity(bases.len());
        for (encoded, (_, fresh)) in &bases {
            let basis_id = basis_ids.get(encoded).context("missing payload basis")?;
            freshness.push((*basis_id, *fresh));
        }
        #[allow(unused_mut)]
        let mut plan = plan(Some(payload), freshness);
        #[cfg(feature = "test-support")]
        if let (Some(_), Some(captured)) = (hit, _captured_pin)
            && inputs.check_hits()
        {
            plan.oracle = Some((captured.to_owned(), publication.clone()));
        }
        Ok(plan)
    }
}

/// Writes the manifest row of a coverage tuple at revision `key`, with its freshness rows or,
/// for a payload-less tuple, its roles and reasons. This is what makes the payload part of
/// `key` (Decision 0021 item 1).
fn write_coverage_manifest(db: &Connection, key: &str, plan: &CoveragePlan) -> Result<()> {
    let coverage = &plan.coverage;
    execute_cached(
        db,
        "INSERT INTO semantic_coverage(revision_id,producer_id,producer_version,language,path,requested,selected,state,diagnostic,payload_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            key,
            coverage.producer_id,
            plan.producer_version,
            semantic_variant(&coverage.language)?,
            coverage.document_path,
            coverage.requested,
            coverage.selected,
            semantic_variant(&coverage.state)?,
            coverage.diagnostic,
            plan.payload
        ],
    )?;
    let tuple = db.last_insert_rowid();
    if plan.payload.is_none() {
        for (ordinal, role) in coverage.supported_roles.iter().enumerate() {
            execute_cached(
                db,
                "INSERT INTO semantic_coverage_roles(payload_id,tuple_id,kind,ordinal,role) VALUES(NULL,?1,'supported',?2,?3)",
                params![tuple, ordinal as i64, semantic_variant(role)?],
            )?;
        }
        if let Some(reasons) = &coverage.reasons {
            insert_coverage_reasons(db, None, Some(tuple), reasons)?;
        }
        return Ok(());
    }
    for (basis_id, freshness) in &plan.freshness {
        execute_cached(
            db,
            "INSERT INTO semantic_coverage_freshness VALUES(?1,?2,?3,?4)",
            params![key, tuple, basis_id, semantic_variant(freshness)?],
        )?;
    }
    #[cfg(feature = "test-support")]
    if let Some((captured, publication)) = &plan.oracle {
        native_first::oracle::check_hit(db, key, captured, tuple, coverage, publication)?;
    }
    Ok(())
}

/// Faults the store-level batch publication tests inject.
#[cfg(feature = "test-support")]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchPublishFault {
    /// A forced SQL error inside the transaction.
    SqlFault,
    /// The cancel flag is raised after the last statement, before commit.
    PrecommitCancel,
    /// COMMIT succeeds but its result is reported lost.
    CommitLostAfterCommit,
    /// COMMIT never happens and its result is reported lost.
    CommitLostBeforeCommit,
    /// COMMIT fails with SQLite contention and the transaction rolls back.
    CommitBusyBeforeCommit,
    /// An INSERT inside the transaction hits SQLITE_FULL.
    InsertDiskFull,
}

/// What a durable re-read says about a batch COMMIT whose result was not seen.
enum BatchCommitState {
    Committed,
    RolledBack,
    Moved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "test-support"), allow(dead_code))]
enum CommitLoss {
    After,
    Before,
    BusyBefore,
    DiskFullBefore,
}

/// `file:` URI that attaches `stage.db` read-only.
fn stage_attach_uri(path: &Path) -> String {
    use std::fmt::Write as _;
    let mut uri = String::from("file:");
    for byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(*byte as char);
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.push_str("?mode=ro");
    uri
}

/// Detaches the batch stage on every exit. Declared before the transaction so it drops after
/// the rollback or commit, which is the only time SQLite permits DETACH.
struct StageAttachment<'a>(&'a Connection);
impl Drop for StageAttachment<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("DETACH DATABASE stage");
    }
}

/// Fills a zero-filled capture blob from the staged artifact file in `IO_BUFFER_BYTES` chunks.
fn fill_capture_blob(
    db: &Connection,
    capture_id: i64,
    path: &Path,
    length: i64,
    cancel_between_chunks: &dyn Fn() -> Result<()>,
) -> Result<()> {
    use std::io::{Read, Write};
    let mut file = std::fs::File::open(path).context("staged artifact")?;
    ensure!(
        i64::try_from(file.metadata()?.len())? == length,
        "staged artifact length differs"
    );
    let mut blob = db.blob_open(
        "main",
        "semantic_raw_captures",
        "binary_bytes",
        capture_id,
        false,
    )?;
    let mut buffer = vec![0u8; crate::semantic_batch::limits::IO_BUFFER_BYTES as usize];
    let mut written = 0i64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        blob.write_all(&buffer[..read])?;
        written += read as i64;
        cancel_between_chunks()?;
    }
    ensure!(written == length, "staged artifact length differs");
    Ok(())
}

/// Raw rows of a batch. The document and proof statements join the ordinal-to-capture pairs of
/// `with_capture_ids`; `CROSS JOIN` keeps the staged table as the driver, so every select reads in
/// the order that table is stored and needs no sorter.
const RAW_DOCUMENTS_SQL: &str = "INSERT OR IGNORE INTO semantic_raw_documents SELECT m.capture_id,s.language,s.path,s.content_hash,d.wire_digest,d.capped FROM stage.documents d CROSS JOIN stage.sources s ON s.ord=d.source_ord CROSS JOIN capture_ids m ON m.ordinal=d.artifact ORDER BY d.source_ord";
/// The documents raw proofs name, by an integer key internal to the index (#1248 PR 4). Every
/// staged claim belongs to a staged document. These rows are kept apart from the document
/// accelerators above, whose absence stays recoverable by FULL.
const RAW_PROOF_DOCUMENTS_SQL: &str = "INSERT OR IGNORE INTO semantic_raw_proof_documents(capture_id,language,path) SELECT m.capture_id,s.language,s.path FROM stage.documents d CROSS JOIN stage.sources s ON s.ord=d.source_ord CROSS JOIN capture_ids m ON m.ordinal=d.artifact ORDER BY d.source_ord";
/// The symbol information claims with `?1 < claim_id <= ?2` that define a key their artifact
/// shares (#1602), one row per claim: its symbol, its namespace (`''` for a local symbol, whose
/// namespace is its document, and for a global key; else the Cargo target's crate root), its
/// document and its fact digest. A witnessed rejoin reads them to find a key its destination
/// would restore (#1611). It runs over the raw proofs' claim ranges, in their pre-write
/// transactions (#995): the claim key drives it, and the staged counts decide each claim with
/// two keyed reads.
const RAW_SHARED_KEYS_SQL: &str = "INSERT INTO semantic_raw_shared_keys SELECT m.capture_id,c.symbol,CASE WHEN substr(c.symbol,1,6)='local ' THEN '' ELSE COALESCE(r.path,'') END,s.language,s.path,c.fact_digest FROM stage.claims c CROSS JOIN stage.sources s ON s.ord=c.source_ord CROSS JOIN capture_ids m ON m.ordinal=c.artifact LEFT JOIN stage.sources r ON r.ord=c.target_root WHERE c.claim_id>?1 AND c.claim_id<=?2 AND c.symbol IS NOT NULL AND c.presence=2 AND (EXISTS(SELECT 1 FROM stage.info_keys k WHERE k.artifact=c.artifact AND k.symbol=c.symbol AND k.scope=CASE WHEN substr(c.symbol,1,6)='local ' THEN c.source_ord ELSE COALESCE(c.target_root,-1) END AND k.claims>1) OR EXISTS(SELECT 1 FROM stage.info_symbols i WHERE i.artifact=c.artifact AND i.symbol=c.symbol AND i.global>0 AND i.total>1)) ON CONFLICT DO NOTHING";
const RAW_EXCLUSIONS_SQL: &str = "INSERT OR IGNORE INTO semantic_raw_exclusions SELECT ?1,s.language,s.path,c.exclusion FROM stage.coverage c JOIN stage.sources s ON s.ord=c.source_ord WHERE c.exclusion IS NOT NULL AND c.inherited=0 ORDER BY c.source_ord";
/// A delta's inherited documents (#1416), which keep their base dispositions, each marked when
/// the delta may affect it (#1656): such a document is never reused by its base key, by the
/// import or by any later settlement of the delta's effective batch.
const RAW_INHERITED_SQL: &str = "INSERT OR IGNORE INTO semantic_raw_inherited SELECT ?1,s.language,s.path,EXISTS(SELECT 1 FROM stage.delta_affected a WHERE a.source_ord=c.source_ord) FROM stage.coverage c JOIN stage.sources s ON s.ord=c.source_ord WHERE c.inherited=1 ORDER BY c.source_ord";
/// A proof's ID and fact digest are stored as their 32 bytes. `unhex` takes only hex digits,
/// and lowercase ones only once the text equals its `lower`; any other staged text becomes
/// NULL or the wrong length and fails the columns' NOT NULL and CHECK constraints. Unlike
/// `INSERT OR IGNORE`, `ON CONFLICT DO NOTHING` skips only the uniqueness conflicts of a stored
/// batch's refill, so a malformed staged digest fails the publication instead of dropping its
/// row. A proof names its document by its `semantic_raw_proof_documents` key, written first from
/// the same staged document (#1248 PR 4); a proof without one would be NULL and fail too.
const RAW_PROOFS_SQL: &str = "INSERT INTO semantic_raw_proofs(capture_id,proof_id,record_kind,fact_digest,document_id) SELECT m.capture_id,CASE WHEN c.proof_id=lower(c.proof_id) THEN unhex(c.proof_id) END,c.record_kind,CASE WHEN c.fact_digest=lower(c.fact_digest) THEN unhex(c.fact_digest) END,(SELECT d.document_id FROM semantic_raw_proof_documents d WHERE d.capture_id=m.capture_id AND d.language=s.language AND d.path=s.path) FROM stage.claims c CROSS JOIN stage.sources s ON s.ord=c.source_ord CROSS JOIN capture_ids m ON m.ordinal=c.artifact WHERE c.claim_id>?1 AND c.claim_id<=?2 ORDER BY c.claim_id ON CONFLICT DO NOTHING";

fn with_capture_ids(values: &str, statement: &str) -> String {
    format!("WITH capture_ids(ordinal,capture_id) AS (VALUES {values}) {statement}")
}

/// Every staged proof of the captures `values` pairs, for tests of the proof statement.
#[cfg(test)]
fn write_raw_proofs(db: &Connection, values: &str) -> Result<()> {
    write_raw_proofs_range(db, values, i64::MIN, i64::MAX)
}

/// Writes the staged proofs with `low < claim_id <= high` of the captures `values` pairs
/// (`RAW_PROOFS_SQL`), one pre-write transaction's range (#995). A staged row a raw proof
/// column refuses, such as a proof ID or fact digest that is not 64 lowercase hex digits, is a
/// typed failure of the publication, never a skipped row.
fn write_raw_proofs_range(db: &Connection, values: &str, low: i64, high: i64) -> Result<()> {
    match db.execute(&with_capture_ids(values, RAW_PROOFS_SQL), [low, high]) {
        Err(rusqlite::Error::SqliteFailure(info, message))
            if matches!(
                info.extended_code,
                rusqlite::ffi::SQLITE_CONSTRAINT_NOTNULL | rusqlite::ffi::SQLITE_CONSTRAINT_CHECK
            ) =>
        {
            anyhow::bail!(
                "invalid staged raw proof: {}",
                message.unwrap_or_else(|| info.to_string())
            )
        }
        result => result.map(drop).map_err(Into::into),
    }
}

/// The statements batch publication runs against the attached stage, for query-plan tests.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn batch_publication_statements_for_tests() -> Vec<String> {
    let mut statements = vec![
        with_capture_ids("(0,1)", RAW_DOCUMENTS_SQL),
        RAW_EXCLUSIONS_SQL.to_owned(),
        with_capture_ids("(0,1)", RAW_PROOF_DOCUMENTS_SQL),
        with_capture_ids("(0,1)", RAW_PROOFS_SQL),
        with_capture_ids("(0,1)", RAW_SHARED_KEYS_SQL),
    ];
    statements.extend(staging::publication::statements("stage."));
    statements
}

/// A batch publication's checks against the head and its stage (#995).
struct BatchAdmission {
    descriptor: crate::batch_descriptor::Descriptor,
    descriptor_bytes: Vec<u8>,
    header_sha: String,
    producer: crate::semantic_records::Producer,
    old_key: String,
    captured_key: String,
    documents: usize,
    /// A delta's base (#1416): its raw batch, the pin of its capture C as the head selection
    /// names it, and the number of deltas published on that base once this one is.
    delta: Option<DeltaPublication>,
}

/// What a delta publication writes beside its selection (#1416).
struct DeltaPublication {
    base_batch_id: i64,
    base_captured_key: String,
    deltas_on_base: i64,
}

/// Changed rows per pre-write transaction of a batch publication (#995). Such a transaction still
/// spills past the 16 MiB batch writer cache, but holds readers out for about two seconds at
/// most, which a read waits out. Measured on a rust-analyzer import of this repository: 8,192
/// rows made about 390 transactions and multiplied the write time by 7 (each one rewrote and
/// journaled the random index pages it touched); 65,536 rows made about 73, each held at most
/// 1.9 s, and the import's wall time stayed within 12% of one transaction's.
const PREWRITE_CHUNK_ROWS: u64 = 65_536;

/// Where a batch publication's pre-write is, for a test that reads or fails there (#995).
#[cfg(feature = "test-support")]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchPrewriteStage {
    /// A pre-write transaction has committed and the next has not begun.
    BetweenChunks,
    /// Every pre-write transaction has committed; the publishing transaction has not begun.
    Prewritten,
}
#[cfg(feature = "test-support")]
type BatchPrewriteHook = Box<dyn FnMut(BatchPrewriteStage) -> Result<()> + Send>;

/// The short transactions a batch publication writes its unnamed rows in, before the one
/// transaction that names them (#995): the raw batch, which only a selection makes part of a
/// revision, and each document's payload, which only a manifest row does (Decision 0021 item
/// 1). They run inside the publication's own permit, so no maintenance unit can collect them
/// before that transaction. If the publication fails, they stay unnamed and the maintenance
/// sweep collects them.
struct PrewriteTransactions<'a> {
    db: &'a Connection,
    gate: &'a PublicationGate,
    documents: usize,
    chunk_rows: u64,
    /// The open transaction's watch and the connection's change count when it began.
    open: std::cell::RefCell<Option<(ReadersBlockedWatch<'a>, u64)>>,
    #[cfg(feature = "test-support")]
    hook: &'a Mutex<Option<BatchPrewriteHook>>,
}
impl<'a> PrewriteTransactions<'a> {
    fn begin(&self) -> Result<()> {
        let mut open = self.open.borrow_mut();
        if open.is_none() {
            // Declared before the transaction so it drops after it.
            let watch = ReadersBlockedWatch::new(self.gate, self.documents);
            storage_result(self.db.execute_batch("BEGIN IMMEDIATE"))?;
            *open = Some((watch, self.db.total_changes()));
        }
        Ok(())
    }
    /// Marks the open transaction as holding readers out once it has spilled.
    fn check(&self) {
        if let Some((watch, _)) = self.open.borrow_mut().as_mut() {
            watch.check(self.db);
        }
    }
    fn commit(&self) -> Result<()> {
        let mut open = self.open.borrow_mut();
        if let Some((watch, _)) = open.as_mut() {
            watch.check(self.db);
            storage_result(self.db.execute_batch("COMMIT"))?;
            // COMMIT released the lock: the watch clears its mark only now.
            *open = None;
        }
        Ok(())
    }
    /// Commits the open transaction and opens the next.
    fn next(&self) -> Result<()> {
        self.commit()?;
        #[cfg(feature = "test-support")]
        if let Some(hook) = self.hook.lock().unwrap().as_mut() {
            hook(BatchPrewriteStage::BetweenChunks)?;
        }
        self.begin()
    }
    /// [`Self::next`] once the open transaction has changed `chunk_rows` rows.
    fn next_if_full(&self) -> Result<()> {
        let full =
            self.open.borrow().as_ref().is_some_and(|(_, at)| {
                self.db.total_changes().saturating_sub(*at) >= self.chunk_rows
            });
        if full {
            self.next()?;
        }
        Ok(())
    }
}
impl Drop for PrewriteTransactions<'_> {
    fn drop(&mut self) {
        // Roll back before the watch drops, so a reader is released only once the lock is.
        if self.open.get_mut().is_some() {
            let _ = self.db.execute_batch("ROLLBACK");
            *self.open.get_mut() = None;
        }
    }
}

/// Writes the batch row, one capture per staged artifact, and the document, exclusion and proof
/// rows, in pre-write transactions (#995). Each capture commits with its whole BLOB, so a
/// stored capture is always complete. Rows of a batch that is already stored are refilled and
/// never compared. Returns the batch id.
fn prewrite_raw_rows(
    prewrite: &PrewriteTransactions<'_>,
    stage: &crate::store::staging::Stage,
    descriptor: &crate::batch_descriptor::Descriptor,
    descriptor_bytes: &[u8],
    descriptor_sha256: &str,
    base_batch_id: Option<i64>,
    gate: &dyn Fn() -> Result<()>,
) -> Result<i64> {
    let db = prewrite.db;
    let producer_id = &descriptor.producer.name;
    let source_set_id = &descriptor.source_set.id;
    let captured_revision = &descriptor.source_revision;
    db.execute("INSERT INTO semantic_raw_batches(producer_id,producer_version,profile_id,source_set_id,captured_revision,source_manifest_hash,descriptor_sha256,descriptor_bytes,decoder_version,base_batch_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(producer_id,descriptor_sha256,captured_revision) DO NOTHING", params![producer_id,descriptor.producer.version,descriptor.profile_id,source_set_id,captured_revision,descriptor.source_manifest_hash,descriptor_sha256,descriptor_bytes,descriptor.decoder_version,base_batch_id])?;
    let batch_id: i64 = db.query_row("SELECT batch_id FROM semantic_raw_batches WHERE producer_id=?1 AND descriptor_sha256=?2 AND captured_revision=?3", params![producer_id,descriptor_sha256,captured_revision], |r| r.get(0))?;
    // A delta's base artifacts are the base batch's captures; only its own are written.
    let artifacts: Vec<(i64, String, String, i64)> = db
        .prepare(
            "SELECT ordinal,languages,sha256,byte_length FROM stage.artifacts WHERE base=0 ORDER BY ordinal",
        )?
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    ensure!(!artifacts.is_empty(), "staged batch has no artifacts");
    let mut capture_ids = Vec::with_capacity(artifacts.len());
    for (ordinal, languages, sha256, length) in &artifacts {
        let captured_by = || -> Result<Option<i64>> {
            Ok(db.query_row("SELECT batch_id FROM semantic_raw_captures WHERE producer_id=?1 AND artifact_hash=?2 AND source_set_id=?3 AND captured_revision=?4", params![producer_id,sha256,source_set_id,captured_revision], |r| r.get(0)).optional()?)
        };
        let mut other = captured_by()?;
        if let Some(abandoned) = other.filter(|other| *other != batch_id)
            && batch_unselected(db, abandoned)?
        {
            // Another batch's pre-write that never published (#995) holds the artifact. Nothing
            // selects it, and this publication's permit keeps every other publication and
            // maintenance out, so collect it now: an abandoned pre-write never rejects an import
            // its rollback would have admitted. Rows a revision still names stay, and so does
            // the rejection they cause.
            while collect_unselected_batch_chunk(db, abandoned)? {
                gate()?;
                prewrite.next_if_full()?;
            }
            other = captured_by()?;
        }
        ensure!(
            other.is_none_or(|other| other == batch_id),
            "invalid_request: artifact already captured by another batch"
        );
        let existing: Option<i64> = db
            .query_row(
                "SELECT capture_id FROM semantic_raw_captures WHERE batch_id=?1 AND ordinal=?2",
                params![batch_id, ordinal],
                |r| r.get(0),
            )
            .optional()?;
        let capture_id = if let Some(existing) = existing {
            existing
        } else {
            db.execute("INSERT INTO semantic_raw_captures(batch_id,ordinal,languages,producer_id,artifact_hash,source_set_id,captured_revision,binary_bytes,decoder_version) VALUES(?1,?2,?3,?4,?5,?6,?7,zeroblob(?8),?9)", params![batch_id,ordinal,languages,producer_id,sha256,source_set_id,captured_revision,length,descriptor.decoder_version])?;
            let capture_id = db.last_insert_rowid();
            fill_capture_blob(
                db,
                capture_id,
                &stage.artifact_path(u32::try_from(*ordinal)?),
                *length,
                &|| {
                    gate()?;
                    prewrite.check();
                    Ok(())
                },
            )?;
            prewrite.next()?;
            capture_id
        };
        capture_ids.push((*ordinal, capture_id));
        gate()?;
    }
    let values = capture_ids
        .iter()
        .map(|(ordinal, capture_id)| format!("({ordinal},{capture_id})"))
        .collect::<Vec<_>>()
        .join(",");
    db.execute(&with_capture_ids(&values, RAW_DOCUMENTS_SQL), [])?;
    gate()?;
    db.execute(RAW_EXCLUSIONS_SQL, [batch_id])?;
    db.execute(RAW_INHERITED_SQL, [batch_id])?;
    gate()?;
    db.execute(&with_capture_ids(&values, RAW_PROOF_DOCUMENTS_SQL), [])?;
    prewrite.next()?;
    // Proofs, and the claims of shared keys (#1611), in claim ranges of one pre-write
    // transaction each.
    let (first, last): (Option<i64>, Option<i64>) = db.query_row(
        "SELECT min(claim_id),max(claim_id) FROM stage.claims",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if let (Some(first), Some(last)) = (first, last) {
        let step = i64::try_from(prewrite.chunk_rows.max(1)).unwrap_or(i64::MAX);
        let mut low = first.saturating_sub(1);
        while low < last {
            let high = low.saturating_add(step).min(last);
            write_raw_proofs_range(db, &values, low, high)?;
            db.execute(&with_capture_ids(&values, RAW_SHARED_KEYS_SQL), [low, high])?;
            prewrite.check();
            gate()?;
            prewrite.next()?;
            low = high;
        }
    }
    Ok(batch_id)
}

/// Streams the staged `out_*` rows into payloads one coverage tuple at a time, in pre-write
/// transactions (#995): each family is read by one cursor in emission order, so memory is
/// bounded by one document, and a transaction commits only between documents. Returns what
/// the publishing transaction writes for each tuple; the rows equal what the in-memory writer
/// produces. `documents_at` is the head the destination copies its documents from.
#[allow(clippy::too_many_arguments)]
fn prewrite_staged_semantic(
    prewrite: &PrewriteTransactions<'_>,
    documents_at: &str,
    producer: &crate::semantic_records::Producer,
    batch: PayloadBatch<'_>,
    inputs: &semantic_payload::KeyInputs,
    gate: &dyn Fn() -> Result<()>,
) -> Result<Vec<CoveragePlan>> {
    let db = prewrite.db;
    // The tuple writers' statements, each target table's included, stay prepared.
    db.set_prepared_statement_cache_capacity(64);
    let mut plans = Vec::new();
    let mut index = 0u64;
    staging::publication::read_documents(db, "stage.", producer, &mut |publication| {
        for coverage in &publication.coverage {
            let settlement: Option<String> = query_row_cached(
                db,
                "SELECT record FROM stage.out_settlements WHERE language=?1 AND path=?2",
                params![
                    semantic_variant(&coverage.language)?,
                    coverage.document_path
                ],
                |r| r.get(0),
            )
            .optional()?;
            plans.push(prewrite_coverage(
                db,
                documents_at,
                coverage,
                &publication,
                Some(batch),
                inputs,
                settlement.as_deref(),
            )?);
        }
        if index % 1000 == 999 {
            gate()?;
        }
        index += 1;
        prewrite.check();
        prewrite.next_if_full()
    })?;
    Ok(plans)
}

#[cfg(feature = "test-support")]
#[derive(Debug)]
struct RejoinOracleMismatch;
#[cfg(feature = "test-support")]
impl std::fmt::Display for RejoinOracleMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LOCAL publication differs from independent FULL rejoin oracle")
    }
}
#[cfg(feature = "test-support")]
impl std::error::Error for RejoinOracleMismatch {}
/// A publication's rows as sorted serialized tables: the staged join emits them document by
/// document, FULL in whole-publication order.
#[cfg(feature = "test-support")]
fn sorted_publication_rows(
    publication: &crate::semantic_records::SemanticPublication,
) -> Result<Vec<Vec<Vec<u8>>>> {
    fn sorted<T: serde::Serialize>(rows: &[T]) -> Result<Vec<Vec<u8>>> {
        let mut rows = rows
            .iter()
            .map(serde_json::to_vec)
            .collect::<serde_json::Result<Vec<_>>>()?;
        rows.sort();
        Ok(rows)
    }
    Ok(vec![
        sorted(&publication.producers)?,
        sorted(&publication.coverage)?,
        sorted(&publication.provenance)?,
        sorted(&publication.symbols)?,
        sorted(&publication.declaration_bindings)?,
        sorted(&publication.references)?,
        sorted(&publication.call_bindings)?,
        sorted(&publication.type_relationships)?,
    ])
}
#[cfg(feature = "test-support")]
thread_local! {
    static TEST_REJOIN_ORACLE_MISMATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Makes every S step on this thread fail with a content error, so S ends unavailable.
    static TEST_SEMANTIC_CONTENT_FAULT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn rejoin_storage_failure(error: &anyhow::Error) -> bool {
    error.is::<rusqlite::Error>()
        || error.is::<std::io::Error>()
        || error.is::<SelectedIntegrity>()
        || error.is::<ControlIntegrity>()
        || error.is::<SqliteContention>()
        || error.is::<HotIndexJournal>()
}

fn rejoin_storage_error(error: anyhow::Error) -> anyhow::Error {
    match error.downcast::<rusqlite::Error>() {
        Ok(sqlite) => storage_result::<()>(Err(sqlite)).expect_err("SQLite error remains an error"),
        Err(error) => error,
    }
}

/// The stored inventory of a selected batch, without its claims: their envelopes are not
/// stored (#1248 PR 3), and [`authenticate_stored_batch`] re-derives them from the retained
/// binary with the pinned decoder.
#[cfg(feature = "test-support")]
fn decoded_selected_inventory(raw: &SelectedRawBatch) -> crate::scip_raw::CapturedScipInventory {
    crate::scip_raw::CapturedScipInventory {
        artifact_hashes: raw
            .captures
            .iter()
            .map(|capture| capture.artifact_hash.clone())
            .collect(),
        decoder_version: raw.decoder_version.clone(),
        source_manifest_hash: raw.source_manifest_hash.clone(),
        completion: raw.descriptor.completion,
        exclusions: raw.exclusions.clone(),
        capped_documents: raw.capped_documents.clone(),
        claims: Vec::new(),
    }
}

/// Records one producer descriptor, its languages and its binding to revision `key`. An
/// existing descriptor must be identical.
fn write_producer_descriptor(
    db: &Connection,
    key: &str,
    producer: &crate::semantic_records::Producer,
) -> Result<()> {
    write_producer_identity(db, producer)?;
    db.execute(
        "INSERT INTO semantic_revision_producers VALUES(?1,?2,?3,'fullCaptured',NULL,NULL)",
        params![key, producer.id, producer.version],
    )?;
    Ok(())
}

/// The revision-neutral producer and producer-language rows a payload names, checked against
/// any stored ones. A batch import writes them before its payloads (#995).
fn write_producer_identity(
    db: &Connection,
    producer: &crate::semantic_records::Producer,
) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO semantic_producers VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            producer.id,
            producer.version,
            producer.executable_hash,
            semantic_variant(&producer.kind)?,
            semantic_variant(&producer.position_encoding)?,
            producer_identity_kind(&producer.id),
        ],
    )?;
    let descriptor: (String,String,String,String) = db.query_row(
        "SELECT executable_hash,kind,position_encoding,identity_kind FROM semantic_producers WHERE id=?1 AND version=?2",
        params![producer.id,producer.version], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
    )?;
    ensure!(
        descriptor
            == (
                producer.executable_hash.clone(),
                semantic_variant(&producer.kind)?,
                semantic_variant(&producer.position_encoding)?,
                producer_identity_kind(&producer.id).to_owned()
            ),
        "incompatible_index: semantic producer descriptor changed"
    );
    for (ordinal, language) in producer.languages.iter().enumerate() {
        db.execute(
            "INSERT OR IGNORE INTO semantic_producer_languages VALUES(?1,?2,?3,?4)",
            params![
                producer.id,
                producer.version,
                semantic_variant(language)?,
                ordinal as i64
            ],
        )?;
    }
    let persisted: Vec<String> = semantic_ordered(
        db,
        "SELECT ordinal,language FROM semantic_producer_languages WHERE id=?1 AND version=?2 ORDER BY ordinal",
        &[&producer.id, &producer.version],
    )?;
    let supplied = producer
        .languages
        .iter()
        .map(semantic_variant)
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        persisted == supplied,
        "incompatible_index: semantic producer languages changed"
    );
    Ok(())
}

fn write_semantic(
    db: &Connection,
    native: &crate::native_records::Artifact,
    prior: Option<IndexPin>,
    pin: IndexPin,
    supplied: Option<(
        &crate::semantic_records::SemanticPublication,
        &crate::semantic_records::CapturedComponents,
    )>,
    inputs: &semantic_payload::KeyInputs,
) -> Result<()> {
    let key = semantic_pin_key(pin);
    let prior_key = prior
        .map(semantic_pin_key)
        .map(|previous| -> Result<_> {
            let source_set: String = db.query_row(
                "SELECT source_set_id FROM native_revisions WHERE id=?1",
                [&previous],
                |row| row.get(0),
            )?;
            Ok((source_set == native.revision.source_set_id).then_some(previous))
        })
        .transpose()?
        .flatten();
    let same_native = if let Some(previous) = &prior_key {
        let old: Option<(String, String)> = db
            .query_row(
                "SELECT native_revision_id,source_inventory FROM native_revisions WHERE id=?1",
                [previous],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        old.is_some_and(|(id, inventory)| {
            id == native.revision.id
                && inventory
                    == serde_json::to_string(&native.revision.documents).unwrap_or_default()
        })
    } else {
        false
    };
    if let Some((publication, captured)) = supplied {
        for producer in &publication.producers {
            write_producer_descriptor(db, &key, producer)?;
        }
        for producer in &captured.requested_producers {
            db.execute(
                "INSERT INTO semantic_requested_producers VALUES(?1,?2,?3,?4)",
                params![key, producer.id, producer.version, producer.executable_hash],
            )?;
            for (ordinal, language) in producer.languages.iter().enumerate() {
                db.execute(
                    "INSERT INTO semantic_requested_producer_languages VALUES(?1,?2,?3,?4)",
                    params![
                        key,
                        producer.id,
                        semantic_variant(language)?,
                        ordinal as i64
                    ],
                )?;
            }
        }
        write_import_coverage(db, &key, publication, None, inputs)?;
    }
    if let Some(previous) = prior_key {
        db.execute(
            "INSERT INTO semantic_revision_producers SELECT ?1,id,version,context_mode,context_trust,context_input_hash FROM semantic_revision_producers old WHERE revision_id=?2 AND NOT EXISTS(SELECT 1 FROM semantic_revision_producers current WHERE current.revision_id=?1 AND current.id=old.id)",
            params![key, previous],
        )?;
        if supplied.is_none() {
            db.execute(
                "INSERT INTO semantic_requested_producers SELECT ?1,id,version,executable_hash FROM semantic_requested_producers WHERE revision_id=?2",
                params![key, previous],
            )?;
            db.execute(
                "INSERT INTO semantic_requested_producer_languages SELECT ?1,id,language,ordinal FROM semantic_requested_producer_languages WHERE revision_id=?2",
                params![key, previous],
            )?;
            copy_semantic_manifest(db, &previous, &key, same_native, None)?;
        } else {
            fill_semantic_coverage(db, &previous, &key)?;
        }
    }
    Ok(())
}

/// Writes the payload rows of one new payload. Returns the payload's basis IDs by encoded basis.
/// `bound_calls` are the indexes in `publication.call_bindings` of its capture-bound calls.
#[allow(clippy::too_many_arguments)]
fn write_semantic_tuple(
    db: &Connection,
    payload: i64,
    native: &str,
    coverage: &crate::semantic_records::Coverage,
    publication: &crate::semantic_records::SemanticPublication,
    owns: &BTreeSet<&str>,
    dependencies: &[semantic_payload::DependencyRecord],
    bound_calls: &BTreeSet<usize>,
) -> Result<BTreeMap<String, i64>> {
    for (kind, roles) in [
        ("supported", &coverage.supported_roles),
        ("observed", &coverage.observed_roles),
    ] {
        for (ordinal, role) in roles.iter().enumerate() {
            execute_cached(
                db,
                "INSERT INTO semantic_coverage_roles(payload_id,tuple_id,kind,ordinal,role) VALUES(?1,NULL,?2,?3,?4)",
                params![payload, kind, ordinal as i64, semantic_variant(role)?],
            )?;
        }
    }
    if let Some(reasons) = &coverage.reasons {
        insert_coverage_reasons(db, Some(payload), None, reasons)?;
    }
    for dependency in dependencies {
        execute_cached(
            db,
            "INSERT INTO semantic_projection_dependencies(payload_id,language,path,term,captured_hash) VALUES(?1,?2,?3,?4,?5)",
            params![
                payload,
                dependency.language,
                dependency.path,
                dependency.term,
                dependency.captured_hash
            ],
        )?;
        for (syntax_id, flags) in &dependency.targets {
            if dependency.term.is_some() {
                execute_cached(
                    db,
                    "INSERT INTO semantic_projection_dependency_targets VALUES(?1,?2,?3,?4,?5)",
                    params![
                        payload,
                        dependency.language,
                        dependency.path,
                        syntax_id,
                        flags
                    ],
                )?;
            }
        }
    }
    let mut basis_ids = BTreeMap::new();
    let mut provenance: BTreeMap<&str, i64> = BTreeMap::new();
    let mut content_hash: Option<Vec<u8>> = None;
    for proof in publication
        .provenance
        .iter()
        .filter(|p| owns.contains(p.id.as_str()) && p.producer_id == coverage.producer_id)
    {
        let basis = proof
            .basis
            .as_ref()
            .context("missing captured semantic basis")?;
        let encoded = serde_json::to_string(basis)?;
        let basis_id = if let Some(&id) = basis_ids.get(&encoded) {
            id
        } else {
            execute_cached(
                db,
                "INSERT INTO semantic_basis(payload_id,producer_id,producer_version,producer_hash,artifact_hash,language,source_set_id,captured_native_revision_id,source_manifest_hash,toolchain_hash,config_hash,dependency_hash) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    payload,
                    basis.producer_id,
                    basis.producer_version,
                    basis.producer_hash,
                    basis.artifact_hash,
                    semantic_variant(&basis.language)?,
                    basis.source_set_id,
                    basis.revision_id,
                    basis.source_manifest_hash,
                    basis.toolchain_hash,
                    basis.config_hash,
                    basis.dependency_hash,
                ],
            )?;
            let id = db.last_insert_rowid();
            for (ordinal, lookup) in basis.lookup_dependencies.iter().enumerate() {
                execute_cached(
                    db,
                    "INSERT INTO semantic_basis_lookup_dependencies VALUES(?1,?2,?3)",
                    params![id, ordinal as i64, lookup],
                )?;
                execute_cached(
                    db,
                    "INSERT OR IGNORE INTO semantic_projection_lookup_dependencies VALUES(?1,?2)",
                    params![payload, lookup],
                )?;
            }
            basis_ids.insert(encoded, id);
            id
        };
        let derived = proof.derived_from.as_ref();
        let capture_id: Option<i64> = if derived.is_some() {
            Some(query_row_cached(
                db,
                "SELECT capture_id FROM semantic_raw_captures WHERE producer_id=?1 AND artifact_hash=?2 AND source_set_id=?3 AND captured_revision=?4",
                params![
                    proof.producer_id,
                    basis.artifact_hash,
                    basis.source_set_id,
                    basis.revision_id
                ],
                |row| row.get(0),
            )?)
        } else {
            None
        };
        if let Some(derived) = derived {
            ensure!(
                proof.id
                    == crate::semantic_records::rejoin_provenance_id(
                        &derived.provenance_id,
                        native,
                        proof.evidence_kind
                    ),
                "derived provenance ID differs from its rejoin"
            );
        }
        // Every provenance row of one payload names its one document version, so the
        // content hash is stored once, on the payload (#1248 PR 2).
        let hash = id_codec::digest(&proof.content_hash)?;
        match &content_hash {
            None => content_hash = Some(hash),
            Some(stored) => ensure!(
                *stored == hash,
                "semantic provenance content hashes differ within a payload"
            ),
        }
        // A derived row stores only the raw proof it names; reads take its record kind and
        // fact digest from that proof (#1248 PR 2, owner ruling 2026-11-21).
        let ordinal = provenance.len() as i64;
        execute_cached(
            db,
            "INSERT INTO semantic_provenance(payload_id,ordinal,provenance_id,evidence_kind,basis_id,capture_id,derived_from_provenance_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                payload,
                ordinal,
                derived.is_none().then_some(&proof.id),
                semantic_variant(&proof.evidence_kind)?,
                basis_id,
                capture_id,
                derived
                    .map(|d| id_codec::digest(&d.provenance_id))
                    .transpose()?,
            ],
        )?;
        provenance.insert(proof.id.as_str(), ordinal);
    }
    if let Some(hash) = content_hash {
        let changed = execute_cached(
            db,
            "UPDATE semantic_payloads SET content_hash=?2 WHERE payload_id=?1",
            params![payload, hash],
        )?;
        ensure!(changed == 1, "semantic provenance names no payload");
    }
    if !basis_ids.is_empty() {
        execute_cached(
            db,
            "INSERT INTO semantic_projection_contexts VALUES(?1)",
            [payload],
        )?;
    }
    let ordinal_of = |proof: &str| -> Result<i64> {
        provenance
            .get(proof)
            .copied()
            .context("semantic fact names provenance outside its tuple")
    };
    for (ordinal, symbol) in publication
        .symbols
        .iter()
        .filter(|s| provenance.contains_key(s.provenance_id.as_str()))
        .enumerate()
    {
        execute_cached(
            db,
            "INSERT INTO semantic_symbols(payload_id,ordinal,key_scheme,key_symbol,key_scope,key_document_language,key_document_path,display_name,provenance_ordinal) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                payload,
                ordinal as i64,
                semantic_variant(&symbol.key.scheme)?,
                symbol.key.symbol,
                semantic_variant(&symbol.key.scope)?,
                symbol.key.document.as_ref().map(|d| d.language.as_str()),
                symbol.key.document.as_ref().map(|d| d.path.as_str()),
                symbol.display_name,
                ordinal_of(&symbol.provenance_id)?,
            ],
        )?;
        let id = db.last_insert_rowid();
        for (ordinal, target) in symbol.declarations.iter().enumerate() {
            insert_semantic_target(
                db,
                "semantic_symbol_targets",
                &[id.into(), (ordinal as i64).into()],
                target,
                native,
            )?;
        }
    }
    for (ordinal, binding) in publication
        .declaration_bindings
        .iter()
        .filter(|b| provenance.contains_key(b.provenance_id.as_str()))
        .enumerate()
    {
        let anchor = &binding.join.anchor;
        execute_cached(
            db,
            "INSERT INTO semantic_declaration_bindings(payload_id,ordinal,syntax_id,provenance_ordinal,join_document_language,join_document_path,join_native_revision_id,join_content_hash,join_start,join_end,join_kind,join_status,join_diagnostic) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                payload,
                ordinal as i64,
                binding
                    .syntax_id
                    .as_ref()
                    .map(|id| id_codec::encode_sid(id)
                        .context("invalid semantic syntax ID")
                        .map(|b| b.to_vec()))
                    .transpose()?,
                ordinal_of(&binding.provenance_id)?,
                anchor.document.language,
                anchor.document.path,
                (anchor.revision_id != native).then_some(&anchor.revision_id),
                id_codec::digest(&anchor.content_hash)?,
                anchor.range.start as i64,
                anchor.range.end as i64,
                semantic_variant(&anchor.kind)?,
                semantic_variant(&binding.join.status)?,
                binding.join.diagnostic,
            ],
        )?;
        let id = db.last_insert_rowid();
        for (ordinal, key) in binding.symbols.iter().enumerate() {
            execute_cached(
                db,
                "INSERT INTO semantic_declaration_binding_symbols VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    id,
                    ordinal as i64,
                    semantic_variant(&key.scheme)?,
                    key.symbol,
                    semantic_variant(&key.scope)?,
                    key.document.as_ref().map(|d| d.language.as_str()),
                    key.document.as_ref().map(|d| d.path.as_str()),
                ],
            )?;
        }
        for (ordinal, candidate) in binding.join.candidate_ids.iter().enumerate() {
            execute_cached(
                db,
                "INSERT INTO semantic_declaration_join_candidates VALUES(?1,?2,?3)",
                params![
                    id,
                    ordinal as i64,
                    id_codec::encode_sid(candidate)
                        .context("invalid semantic syntax ID")?
                        .to_vec(),
                ],
            )?;
        }
    }
    for reference in publication
        .references
        .iter()
        .filter(|r| provenance.contains_key(r.provenance_id.as_str()))
    {
        let id = id_codec::encode_occ(&reference.id)
            .context("invalid semantic reference ID")?
            .to_vec();
        let owner = id_codec::encode_sid(&reference.owner_syntax_id)
            .context("invalid semantic owner ID")?
            .to_vec();
        let mut values: Vec<rusqlite::types::Value> = vec![
            payload.into(),
            id.clone().into(),
            (reference.ordinal as i64).into(),
            owner.into(),
            (reference.range.start as i64).into(),
            (reference.range.end as i64).into(),
            reference.spelling.clone().into(),
            reference.lookup_key.clone().into(),
            semantic_variant(&reference.site)?.into(),
            semantic_variant(&reference.resolution)?.into(),
        ];
        values.extend(if let Some(target) = &reference.declared_target {
            semantic_target_values(target, native)?
        } else {
            vec![rusqlite::types::Value::Null; 10]
        });
        values.push(ordinal_of(&reference.provenance_id)?.into());
        execute_cached(
            db,
            &format!(
                "INSERT INTO semantic_references VALUES({})",
                (1..=values.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            rusqlite::params_from_iter(values),
        )?;
        for (ordinal, role) in reference.roles.iter().enumerate() {
            execute_cached(
                db,
                "INSERT INTO semantic_reference_roles VALUES(?1,?2,?3,?4)",
                params![payload, id, ordinal as i64, semantic_variant(role)?],
            )?;
        }
        for (ordinal, target) in reference.candidates.iter().enumerate() {
            insert_semantic_target(
                db,
                "semantic_reference_candidates",
                &[payload.into(), id.clone().into(), (ordinal as i64).into()],
                target,
                native,
            )?;
        }
    }
    for (ordinal, (index, binding)) in publication
        .call_bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| provenance.contains_key(b.provenance_id.as_str()))
        .enumerate()
    {
        let anchor = &binding.join.anchor;
        let mut values: Vec<rusqlite::types::Value> = vec![
            payload.into(),
            (ordinal as i64).into(),
            binding
                .call_id
                .as_ref()
                .map(|id| {
                    id_codec::encode_occ(id)
                        .context("invalid semantic call ID")
                        .map(|b| rusqlite::types::Value::Blob(b.to_vec()))
                })
                .transpose()?
                .unwrap_or(rusqlite::types::Value::Null),
            anchor.document.language.clone().into(),
            anchor.document.path.clone().into(),
            (anchor.revision_id != native)
                .then(|| anchor.revision_id.clone())
                .into(),
            id_codec::digest(&anchor.content_hash)?.into(),
            (anchor.range.start as i64).into(),
            (anchor.range.end as i64).into(),
            semantic_variant(&anchor.kind)?.into(),
            semantic_variant(&binding.join.status)?.into(),
            binding.join.diagnostic.clone().into(),
            semantic_variant(&binding.resolution)?.into(),
        ];
        values.extend(if let Some(target) = &binding.declared_target {
            semantic_target_values(target, native)?
        } else {
            vec![rusqlite::types::Value::Null; 10]
        });
        values.extend([
            semantic_variant(&binding.dispatch)?.into(),
            (binding.possible_dispatch_complete as i64).into(),
            binding.stale_target.map(|value| value as i64).into(),
            ordinal_of(&binding.provenance_id)?.into(),
            i64::from(bound_calls.contains(&index)).into(),
        ]);
        execute_cached(
            db,
            &format!(
                "INSERT INTO semantic_call_bindings(payload_id,ordinal,call_id,join_document_language,join_document_path,join_native_revision_id,join_content_hash,join_start,join_end,join_kind,join_status,join_diagnostic,resolution,declared_kind,declared_internal_syntax_id,declared_internal_language,declared_internal_path,declared_internal_native_revision_id,declared_external_scheme,declared_external_symbol,declared_external_scope,declared_external_language,declared_external_path,dispatch,possible_dispatch_complete,stale_target,provenance_ordinal,capture_bound) VALUES({})",
                (1..=values.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            rusqlite::params_from_iter(values),
        )?;
        let id = db.last_insert_rowid();
        for (table, targets) in [
            ("semantic_call_candidates", &binding.candidates),
            (
                "semantic_call_possible_dispatch",
                &binding.possible_dispatch,
            ),
        ] {
            for (ordinal, target) in targets.iter().enumerate() {
                insert_semantic_target(
                    db,
                    table,
                    &[id.into(), (ordinal as i64).into()],
                    target,
                    native,
                )?;
            }
        }
        for (ordinal, candidate) in binding.join.candidate_ids.iter().enumerate() {
            execute_cached(
                db,
                "INSERT INTO semantic_call_join_candidates VALUES(?1,?2,?3)",
                params![
                    id,
                    ordinal as i64,
                    id_codec::encode_occ(candidate)
                        .context("invalid semantic candidate ID")?
                        .to_vec()
                ],
            )?;
        }
    }
    // The payload's joined calls by outcome, which site summaries sum (#1637).
    let [bound, unresolved] = semantic_display::call_sites(
        publication
            .call_bindings
            .iter()
            .filter(|b| provenance.contains_key(b.provenance_id.as_str())),
    );
    let changed = execute_cached(
        db,
        "UPDATE semantic_payloads SET bound_calls=?2,unresolved_calls=?3 WHERE payload_id=?1",
        params![payload, i64::try_from(bound)?, i64::try_from(unresolved)?],
    )?;
    ensure!(changed == 1, "semantic call sites name no payload");
    for (ordinal, relationship) in publication
        .type_relationships
        .iter()
        .filter(|r| provenance.contains_key(r.provenance_id.as_str()))
        .enumerate()
    {
        let mut values: Vec<rusqlite::types::Value> = vec![
            payload.into(),
            (ordinal as i64).into(),
            semantic_variant(&relationship.kind)?.into(),
        ];
        values.extend(semantic_target_values(&relationship.source, native)?);
        values.extend(semantic_target_values(&relationship.target, native)?);
        values.push(ordinal_of(&relationship.provenance_id)?.into());
        execute_cached(
            db,
            &format!(
                "INSERT INTO semantic_type_relationships VALUES(NULL,{})",
                (1..=values.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            rusqlite::params_from_iter(values),
        )?;
    }
    Ok(basis_ids)
}

fn release_semantic_tuple(db: &Connection, revision: &str) -> Result<bool> {
    // The selection goes first, in a chunk of its own that later chunks of the unit commit
    // with: a pending revision that still selects a batch has had nothing released, so a
    // reselection can still return it to retained.
    if db.execute(
        "DELETE FROM semantic_revision_raw_selections WHERE revision_id=?1",
        [revision],
    )? > 0
    {
        return Ok(true);
    }
    for table in [
        "semantic_projection_documents",
        "semantic_pending_selections",
        "semantic_projection_origins",
    ] {
        if db.execute(&format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE revision_id=?1 LIMIT 64)"), [revision])? > 0 {
            return Ok(true);
        }
    }
    // The manifest goes first, journaling the payloads it names: a payload is collected only
    // after no manifest row of any revision names it.
    let manifest: Vec<(i64, Option<i64>)> = db
        .prepare_cached("SELECT tuple_id,payload_id FROM semantic_coverage WHERE revision_id=?1 ORDER BY tuple_id LIMIT 64")?
        .query_map([revision], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if !manifest.is_empty() {
        for (tuple, payload) in manifest {
            if let Some(payload) = payload {
                db.execute(
                    "INSERT OR IGNORE INTO semantic_release_candidate_payloads VALUES(?1,?2)",
                    params![revision, payload],
                )?;
            }
            db.execute(
                "DELETE FROM semantic_coverage_freshness WHERE revision_id=?1 AND tuple_id=?2",
                params![revision, tuple],
            )?;
            db.execute(
                "DELETE FROM semantic_coverage_roles WHERE tuple_id=?1",
                [tuple],
            )?;
            db.execute(
                "DELETE FROM semantic_coverage_reasons WHERE tuple_id=?1",
                [tuple],
            )?;
            db.execute("DELETE FROM semantic_coverage WHERE tuple_id=?1", [tuple])?;
        }
        return Ok(true);
    }
    if semantic_payload::cleanup_payload_candidates(db, revision)? {
        return Ok(true);
    }
    for table in [
        "semantic_import_reports",
        "semantic_revision_raw_selections",
        "semantic_requested_producer_languages",
        "semantic_requested_producers",
        "semantic_revision_producers",
    ] {
        let removed = db.execute(
                &format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE revision_id=?1 LIMIT 64)"),
                [revision],
            )?;
        if removed > 0 {
            return Ok(true);
        }
    }
    release_unselected_raw_chunk(db)
}

/// A raw batch no revision selects and no pending selection names: written by a batch
/// publication that did not publish, or left by a released revision (#995).
const UNSELECTED_BATCH_SQL: &str = "SELECT b.batch_id FROM semantic_raw_batches b
    WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=b.batch_id OR s.base_batch_id=b.batch_id)
    AND NOT EXISTS(SELECT 1 FROM semantic_pending_selections p WHERE p.batch_id=b.batch_id OR p.base_batch_id=b.batch_id)";

/// A payload no manifest row names and no release journals. Whether its raw batch is selected
/// does not matter: a failed replay of a selected batch can leave one (#995).
const UNNAMED_PAYLOAD_SQL: &str = "SELECT p.payload_id FROM semantic_payloads p
    WHERE NOT EXISTS(SELECT 1 FROM semantic_coverage c WHERE c.payload_id=p.payload_id)
    AND NOT EXISTS(SELECT 1 FROM semantic_release_candidate_payloads r WHERE r.payload_id=p.payload_id)";

/// One bounded chunk of collecting what a batch publication wrote and never named (#995):
/// first a payload no manifest row names and no release journals, whatever its batch, then the
/// raw rows of an unselected batch. True if it deleted anything. Only a maintenance unit runs
/// it, and a maintenance unit never runs inside a publication's permit, so no live publication
/// owns what it collects.
fn collect_unpublished_chunk(db: &Connection) -> Result<bool> {
    let payload: Option<i64> = db
        .query_row(&format!("{UNNAMED_PAYLOAD_SQL} LIMIT 1"), [], |r| r.get(0))
        .optional()?;
    if let Some(payload) = payload {
        semantic_payload::collect_payload_chunk(db, payload)?;
        return Ok(true);
    }
    let batches: Vec<i64> = db
        .prepare(&format!("{UNSELECTED_BATCH_SQL} LIMIT 8"))?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for batch in batches {
        if collect_unselected_batch_chunk(db, batch)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether no revision selects `batch` and no pending target names it.
fn batch_unselected(db: &Connection, batch: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections WHERE batch_id=?1 OR base_batch_id=?1)
             AND NOT EXISTS(SELECT 1 FROM semantic_pending_selections WHERE batch_id=?1 OR base_batch_id=?1)",
        [batch],
        |r| r.get(0),
    )?)
}

/// One bounded chunk of collecting unselected raw batch `batch` (#995): one of its payloads no
/// manifest row names and no release journals, else up to 4096 of its witness documents,
/// proofs no provenance derives from and exclusions, its captures left without proofs (with
/// their documents), its witness and its batch row once nothing names them. True if it
/// deleted anything. The caller has checked that the batch is unselected and holds what keeps
/// any live publication out: a maintenance permit, or the publication's own permit.
fn collect_unselected_batch_chunk(db: &Connection, batch: i64) -> Result<bool> {
    let payload: Option<i64> = db
        .query_row(
            &format!("{UNNAMED_PAYLOAD_SQL} AND p.batch_id=?1 LIMIT 1"),
            [batch],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(payload) = payload {
        semantic_payload::collect_payload_chunk(db, payload)?;
        return Ok(true);
    }
    let mut deleted = 0;
    for statement in [
        "DELETE FROM semantic_batch_witness_documents WHERE rowid IN (SELECT rowid FROM semantic_batch_witness_documents WHERE batch_id=?1 LIMIT 4096)",
        "DELETE FROM semantic_batch_witnesses WHERE batch_id=?1 AND NOT EXISTS(SELECT 1 FROM semantic_batch_witness_documents WHERE batch_id=?1)",
        "DELETE FROM semantic_raw_proofs WHERE rowid IN (SELECT p.rowid FROM semantic_raw_captures c CROSS JOIN semantic_raw_proofs p ON p.capture_id=c.capture_id WHERE c.batch_id=?1 AND NOT EXISTS(SELECT 1 FROM semantic_provenance v WHERE v.capture_id=p.capture_id AND v.derived_from_provenance_id=p.proof_id) LIMIT 4096)",
        "DELETE FROM semantic_raw_captures WHERE capture_id IN (SELECT c.capture_id FROM semantic_raw_captures c WHERE c.batch_id=?1 AND NOT EXISTS(SELECT 1 FROM semantic_raw_proofs p WHERE p.capture_id=c.capture_id) LIMIT 64)",
        "DELETE FROM semantic_raw_exclusions WHERE rowid IN (SELECT rowid FROM semantic_raw_exclusions WHERE batch_id=?1 LIMIT 4096)",
        "DELETE FROM semantic_raw_inherited WHERE rowid IN (SELECT rowid FROM semantic_raw_inherited WHERE batch_id=?1 LIMIT 4096)",
        "DELETE FROM semantic_raw_batches WHERE batch_id=?1
         AND NOT EXISTS(SELECT 1 FROM semantic_raw_captures WHERE batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_raw_exclusions WHERE batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_raw_inherited WHERE batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_raw_batches delta WHERE delta.base_batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections WHERE batch_id=?1 OR base_batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_pending_selections WHERE batch_id=?1 OR base_batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_batch_witnesses WHERE batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_batch_witness_documents WHERE batch_id=?1)
         AND NOT EXISTS(SELECT 1 FROM semantic_payloads WHERE batch_id=?1)",
    ] {
        deleted += db.execute(statement, [batch])?;
    }
    Ok(deleted > 0)
}

/// Up to 64 rows of each raw table that only unselected batches own. True if it deleted any.
fn release_unselected_raw_chunk(db: &Connection) -> Result<bool> {
    db.execute(
            "DELETE FROM semantic_batch_witnesses WHERE batch_id IN (
                SELECT d.batch_id FROM semantic_batch_witness_documents d
                WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=d.batch_id OR s.base_batch_id=d.batch_id)
                ORDER BY d.rowid LIMIT 64)", [],
        )?;
    let witnesses = db.execute(
            "DELETE FROM semantic_batch_witness_documents WHERE rowid IN (
                SELECT d.rowid FROM semantic_batch_witness_documents d
                WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=d.batch_id OR s.base_batch_id=d.batch_id)
                ORDER BY d.rowid LIMIT 64)", [],
        )?;
    if witnesses > 0 {
        return Ok(true);
    }
    let witness_headers = db.execute(
            "DELETE FROM semantic_batch_witnesses WHERE batch_id IN (
                SELECT w.batch_id FROM semantic_batch_witnesses w
                WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=w.batch_id OR s.base_batch_id=w.batch_id)
                AND NOT EXISTS(SELECT 1 FROM semantic_batch_witness_documents d WHERE d.batch_id=w.batch_id)
                LIMIT 64)", [],
        )?;
    let proofs = db.execute(
        &format!("DELETE FROM semantic_raw_proofs WHERE rowid IN ({RAW_PROOF_RELEASE_SQL})"),
        [],
    )?;
    let captures = db.execute("DELETE FROM semantic_raw_captures WHERE capture_id IN (SELECT c.capture_id FROM semantic_raw_captures c WHERE NOT EXISTS(SELECT 1 FROM semantic_raw_proofs p WHERE p.capture_id=c.capture_id) AND NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=c.batch_id OR s.base_batch_id=c.batch_id) LIMIT 64)",[])?;
    let exclusions = db.execute("DELETE FROM semantic_raw_exclusions WHERE rowid IN (SELECT e.rowid FROM semantic_raw_exclusions e WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=e.batch_id OR s.base_batch_id=e.batch_id) LIMIT 64)",[])?;
    let inherited = db.execute("DELETE FROM semantic_raw_inherited WHERE rowid IN (SELECT i.rowid FROM semantic_raw_inherited i WHERE NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=i.batch_id OR s.base_batch_id=i.batch_id) LIMIT 64)",[])?;
    let batches = db.execute("DELETE FROM semantic_raw_batches WHERE batch_id IN (SELECT b.batch_id FROM semantic_raw_batches b WHERE NOT EXISTS(SELECT 1 FROM semantic_raw_captures c WHERE c.batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_raw_exclusions e WHERE e.batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_raw_inherited i WHERE i.batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_raw_batches delta WHERE delta.base_batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s WHERE s.batch_id=b.batch_id OR s.base_batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_batch_witnesses w WHERE w.batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_batch_witness_documents d WHERE d.batch_id=b.batch_id) AND NOT EXISTS(SELECT 1 FROM semantic_payloads p WHERE p.batch_id=b.batch_id) LIMIT 64)",[])?;
    Ok(witness_headers > 0
        || proofs > 0
        || captures > 0
        || exclusions > 0
        || inherited > 0
        || batches > 0)
}

#[allow(clippy::too_many_arguments)]
fn write_native(
    db: &Connection,
    bundle: (
        &crate::native_records::Artifact,
        &dyn AdmittedCapture,
        &Graph,
        &crate::class_catalog::Catalog,
        &BTreeMap<String, crate::model::FileExtraction>,
    ),
    revision: IndexPin,
    stats: &IndexStats,
    cancel: &CancelFlag,
    immutable: &mut ImmutableAppend,
    reuse: &PreflightReuse,
    rows: &BTreeMap<&str, PublicationRows<'_>>,
    full_diagnostics: &[Diagnostic],
    class_complete: bool,
    mode: NativeWrite<'_>,
    components: &(
        serde_json::Value,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    ),
) -> Result<BTreeMap<String, V8DocumentProjection>> {
    let (write_header, ordinal_start, captured_file, precomputed) = match mode {
        NativeWrite::Header { ordinal_start } => (true, ordinal_start, None, None),
        NativeWrite::Document {
            ordinal,
            captured_file,
            precomputed,
        } => (false, ordinal, Some(captured_file), Some(precomputed)),
    };
    let (artifact, capture, graph, classes, extractions) = bundle;
    let a = artifact;
    let revision_key = format!(
        "pin:v1:{}:{}",
        revision.index_generation, revision.index_revision
    );
    if write_header {
        let (retained_toolchain, retained_config, retained_dependencies) = components;
        for (expected, canonical) in [
            (
                &a.revision.toolchain_hash,
                crate::native_ids::canonical(retained_toolchain),
            ),
            (
                &a.revision.config_hash,
                crate::native_ids::canonical(&serde_json::json!(retained_config)),
            ),
            (
                &a.revision.dependency_hash,
                crate::native_ids::canonical(&serde_json::json!(retained_dependencies)),
            ),
        ] {
            ensure!(
                expected == &crate::native_ids::digest(b"", &canonical),
                "native_evidence_required: retained component differs from measured revision"
            );
        }
        let origin: Option<(String,String,String,String,String)> = db.query_row(
        "SELECT id,version,executable_hash,kind,position_encoding FROM native_producers LIMIT 1",
        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    ).optional()?;
        if let Some((id, version, _, kind, encoding)) = &origin {
            ensure!(
                id == &a.producer.id
                    && version == &a.producer.version
                    && kind == &a.producer.kind
                    && encoding == &a.producer.position_encoding,
                "incompatible_index: native producer schema/extractor descriptor differs"
            );
        } else {
            immutable.insert(
                db,
                "INSERT INTO native_producers VALUES(?1,?2,?3,?4,?5)",
                params![
                    a.producer.id,
                    a.producer.version,
                    a.producer.executable_hash,
                    a.producer.kind,
                    a.producer.position_encoding
                ],
            )?;
        }
        // The immutable row is the generation origin. Each NEW revision records the
        // validated executing hash in revision_capture_inputs + its SHA binding.

        for (ordinal, language) in a.producer.languages.iter().enumerate() {
            immutable.insert(
                db,
                "INSERT INTO native_producer_languages VALUES(?1,?2,?3,?4,?5)",
                params![
                    a.producer.id,
                    a.producer.version,
                    language,
                    1,
                    ordinal as i64
                ],
            )?;
        }
        immutable.insert(
            db,
            "INSERT INTO native_source_sets VALUES(?1,?2)",
            params![a.source_set.id, a.source_set.root_id],
        )?;
        for (ordinal, language) in a.source_set.languages.iter().enumerate() {
            immutable.insert(
                db,
                "INSERT INTO native_source_set_languages VALUES(?1,?2,?3)",
                params![a.source_set.id, language, ordinal as i64],
            )?;
        }
        for (ordinal, dependency) in a.source_set.dependencies.iter().enumerate() {
            immutable.insert(
                db,
                "INSERT INTO native_source_set_dependencies VALUES(?1,?2,?3)",
                params![a.source_set.id, dependency, ordinal as i64],
            )?;
        }
        immutable.insert_manifest(
            db,
            "INSERT INTO native_revisions VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            params![
                revision_key,
                a.revision.source_set_id,
                a.revision.toolchain_hash,
                a.revision.config_hash,
                a.revision.dependency_hash,
                a.revision.id,
                json(&a.revision.documents)?,
                json(&a.source_set.dependencies)?,
                json(&retained_toolchain)?,
                json(&retained_config)?,
                json(&retained_dependencies)?,
                json(capture.reconcile_options())?,
                json(&classes.warnings)?,
                classes.truncated,
                json(stats)?,
                json(full_diagnostics)?,
                revision.index_revision as i64,
            ],
        )?;
        for (key, observation) in capture.persisted_inputs()? {
            check_cancel(cancel)?;
            ensure!(
                key != "__released:v1" && key != "__pending_release:v1",
                "native_evidence_required: reserved release marker"
            );
            immutable.insert_manifest(
                db,
                "INSERT INTO revision_capture_inputs VALUES(?1,?2,?3)",
                params![revision_key, key, json(&observation)?],
            )?;
        }
    }
    let selected_documents = if write_header {
        a.revision
            .documents
            .get(ordinal_start..ordinal_start.saturating_add(graph.files.len()))
            .context("native document ordinal outside revision header")?
    } else {
        ensure!(
            graph.files.len() == 1 && a.revision.documents.len() == 1,
            "native_evidence_required: streamed document inventory differs"
        );
        &a.revision.documents
    };
    let documents: BTreeMap<_, _> = selected_documents
        .iter()
        .map(|doc| (doc.key.path.as_str(), doc))
        .collect();
    let coverages: BTreeMap<_, _> = a
        .coverage
        .iter()
        .map(|coverage| (coverage.document_path.as_str(), coverage))
        .collect();
    let captured_by_key: HashMap<(&str, &str), &SourceFile> =
        if captured_file.is_none() && !graph.files.is_empty() {
            capture
                .files()
                .iter()
                .map(|source| ((source.language.as_str(), source.path.as_str()), source))
                .collect()
        } else {
            HashMap::new()
        };
    // Projection IDs and native witnesses are pure per-document values. They
    // are computed on workers before the insert loop, under the same reuse
    // conditions, and each is consumed below exactly where it was computed
    // before, so every earlier check still runs first. SQL stays here.
    let mut precomputed = match precomputed {
        // A streamed caller already computed this one document on a worker.
        Some(one) => vec![Some(one)],
        None => crate::parallel::map_ordered(
            &graph.files,
            crate::parallel::default_workers(),
            cancel,
            |_, file| {
                precompute_document(
                    file,
                    a,
                    rows.get(file.path.as_str()),
                    documents.get(file.path.as_str()).copied(),
                    coverages.get(file.path.as_str()).copied(),
                    reuse,
                )
            },
        ),
    }
    .into_iter();
    let mut projections = BTreeMap::new();
    let mut storage_ids = BTreeMap::new();
    for (offset, file) in graph.files.iter().enumerate() {
        let ordinal = ordinal_start + offset;
        check_cancel(cancel)?;
        let (mut projection, mut witness) = precomputed.next().flatten().unwrap_or_default();
        let doc = documents
            .get(file.path.as_str())
            .context("native document missing")?;
        ensure!(
            doc.key.language == file.language
                && doc.content_hash == file.hash
                && doc.byte_length == file.text.len(),
            "native document bytes differ from captured graph"
        );
        let source = captured_file
            .or_else(|| {
                captured_by_key
                    .get(&(file.language.as_str(), file.path.as_str()))
                    .copied()
            })
            .filter(|source| *source == file)
            .context("native source missing immutable capture")?;
        ensure!(
            source.hash == file.hash,
            "native captured source hash differs"
        );
        let grouped = rows
            .get(file.path.as_str())
            .context("publication rows missing")?;
        let ids = if let Some(existing) = reuse.existing_ids.get(&file.path) {
            V8DocumentProjection {
                version_id: existing.version_id.clone(),
                graph_id: existing.graph_id.clone(),
                class_id: existing.class_id.clone(),
                graph_hash: existing.graph_hash.clone(),
                class_hash: existing.class_hash.clone(),
            }
        } else {
            projection
                .take()
                .unwrap_or_else(|| v8_document_projection(file, a, grouped))?
        };
        let context = crate::native_records::native_extraction_context(
            &a.producer,
            &file.language,
            &a.revision,
        )?;
        if !reuse.for_path(&file.path).native {
            immutable.insert(
                db,
                "INSERT INTO document_versions(id,language,path,content_hash,extraction_context,producer_id,producer_version,byte_length,source_bytes,native_witness,call_count) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    ids.version_id,
                    file.language,
                    file.path,
                    file.hash,
                    context,
                    a.producer.id,
                    a.producer.version,
                    file.text.len() as i64,
                    file.text.as_bytes(),
                    match witness.take() {
                        Some(witness) => witness?,
                        None => publication_native_witness(
                            doc,
                            &a.producer,
                            coverages
                                .get(file.path.as_str())
                                .context("missing native coverage")?,
                            grouped,
                        )?,
                    },
                    // The version's measured calls, which site summaries sum (#1637).
                    grouped.native_calls.len() as i64,
                ],
            )?;
        }
        let vid: i64 = db
            .prepare_cached("SELECT vid FROM document_versions WHERE id=?1")?
            .query_row([&ids.version_id], |row| row.get(0))?;
        if !reuse.for_path(&file.path).graph {
            immutable.insert(
                db,
                "INSERT INTO graph_projections(vid,language,graph_hash,state,class_extraction_state,class_extraction_payload,class_summary_payload) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    vid,
                    file.language,
                    ids.graph_hash,
                    "ready",
                    if crate::class_catalog::supports_language(&file.language) {
                        "ready"
                    } else {
                        "notApplicable"
                    },
                    extractions.get(&file.path).map(json).transpose()?,
                    extractions.get(&file.path).map(|extraction| json(&extraction.summary())).transpose()?,
                ],
            )?;
        }
        let gid: i64 = db
            .prepare_cached("SELECT gid FROM graph_projections WHERE graph_hash=?1")?
            .query_row([&ids.graph_hash], |row| row.get(0))?;
        if !reuse.for_path(&file.path).class {
            immutable.insert(
                db,
                "INSERT INTO class_projections(gid,content_hash,state) VALUES(?1,?2,?3)",
                params![gid, ids.class_hash, "ready"],
            )?;
        }
        let cid: i64 = db
            .prepare_cached("SELECT cid FROM class_projections WHERE content_hash=?1")?
            .query_row([&ids.class_hash], |row| row.get(0))?;
        storage_ids.insert(file.path.clone(), (vid, gid, cid));
        let coverage = coverages
            .get(file.path.as_str())
            .context("missing native coverage")?;
        ensure!(
            coverage.source_set_id == a.source_set.id
                && coverage.language == file.language
                && coverage.revision_id == a.revision.id,
            "native coverage document mismatch"
        );
        immutable.insert_manifest(
            db,
            "INSERT INTO revision_documents VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                revision_key,
                file.language,
                file.path,
                vid,
                gid,
                cid,
                json(&capture.source_stat(&file.path)?)?,
                coverage.requested,
                coverage.selected,
                coverage.state,
                coverage.diagnostic,
                ordinal as i64,
                (class_complete && !classes.fitted.contains(&file.path))
                    || !crate::class_catalog::supports_language(&file.language),
            ],
        )?;
        for (kind, roles) in [
            ("supported", &coverage.supported_roles),
            ("observed", &coverage.observed_roles),
        ] {
            for (ordinal, role) in roles.iter().enumerate() {
                if reuse.for_path(&file.path).native {
                    continue;
                }
                immutable.insert(
                    db,
                    "INSERT INTO native_version_coverage_roles VALUES(?1,?2,?3,?4)",
                    params![vid, kind, role, ordinal as i64],
                )?;
            }
        }
        ensure!(
            projections.insert(file.path.clone(), ids).is_none(),
            "duplicate projected path"
        );
    }
    let mut owners = BTreeMap::new();
    for d in &a.declarations {
        let key = (d.document.path.clone(), json(&d.ancestors)?, json(&d.key)?);
        ensure!(
            owners.insert(key, d.syntax_id.clone()).is_none(),
            "duplicate native owner key"
        );
    }
    for d in &a.declarations {
        check_cancel(cancel)?;
        let vid = storage_ids
            .get(&d.document.path)
            .context("native declaration missing document")?
            .0;
        if reuse.for_path(&d.document.path).native {
            continue;
        }
        let owner = d
            .ancestors
            .last()
            .map(|last| -> Result<String> {
                let prefix = json(&d.ancestors[..d.ancestors.len() - 1])?;
                let key = json(last)?;
                owners
                    .get(&(d.document.path.clone(), prefix.clone(), key.clone()))
                    .cloned()
                    .with_context(||format!("native declaration parent missing: path={} syntax={} ancestor={} key={}",d.document.path,d.syntax_id,prefix,key))
            })
            .transpose()?;
        let sig = d.key.signature.as_ref();
        immutable.insert(db,"INSERT INTO native_version_declarations VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",params![
            vid,stored_sid(&d.syntax_id)?,owner.as_deref().map(stored_sid).transpose()?,d.kind,d.role.as_str(),d.name,d.lookup_key,sig.is_some(),sig.map(|s|s.type_parameter_count as i64),
            sig.map(|s|s.variadic),d.key.ordinal as i64,d.range.start as i64,d.range.end as i64,
            d.name_range.as_ref().map(|r|r.start as i64),d.name_range.as_ref().map(|r|r.end as i64),
        ])?;
        if let Some(sig) = sig {
            for (ordinal, parameter) in sig.parameter_types.iter().enumerate() {
                immutable.insert(
                    db,
                    "INSERT INTO native_version_own_signature_types VALUES(?1,?2,?3,?4)",
                    params![vid, stored_sid(&d.syntax_id)?, ordinal as i64, parameter],
                )?;
            }
        }
        for (ordinal, key) in d.ancestors.iter().enumerate() {
            let sig = key.signature.as_ref();
            immutable.insert(db,"INSERT INTO native_version_declaration_ancestors VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![
                vid,stored_sid(&d.syntax_id)?,ordinal as i64,key.kind,key.name,key.ordinal as i64,sig.is_some(),
                sig.map(|s|s.type_parameter_count as i64),sig.map(|s|s.variadic),
            ])?;
            if let Some(sig) = sig {
                for (parameter_ordinal, parameter) in sig.parameter_types.iter().enumerate() {
                    immutable.insert(db,"INSERT INTO native_version_ancestor_signature_types VALUES(?1,?2,?3,?4,?5)",params![
                        vid,stored_sid(&d.syntax_id)?,ordinal as i64,parameter_ordinal as i64,parameter,
                    ])?;
                }
            }
        }
        immutable.insert(
            db,
            "INSERT INTO native_version_headers VALUES(?1,?2,?3,?4,?5)",
            params![
                vid,
                stored_sid(&d.syntax_id)?,
                d.header.kind,
                d.header.name,
                d.header.result_type,
            ],
        )?;
        for (kind, items) in [
            ("modifier", &d.header.modifiers),
            ("typeParameter", &d.header.type_parameters),
            ("base", &d.header.bases),
        ] {
            for (ordinal, item) in items.iter().enumerate() {
                immutable.insert(
                    db,
                    "INSERT INTO native_version_header_items VALUES(?1,?2,?3,?4,?5)",
                    params![vid, stored_sid(&d.syntax_id)?, kind, ordinal as i64, item],
                )?;
            }
        }
        for (ordinal, parameter) in d.header.parameters.iter().enumerate() {
            immutable.insert(
                db,
                "INSERT INTO native_version_parameters VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    vid,
                    stored_sid(&d.syntax_id)?,
                    ordinal as i64,
                    parameter.name,
                    parameter.type_name,
                    parameter.variadic,
                ],
            )?;
        }
    }
    search::write_cards(db, a, &storage_ids, reuse, immutable, cancel)?;
    for report in &a.capability_reports {
        check_cancel(cancel)?;
        if reuse.for_path(&report.document.path).native {
            continue;
        }
        let vid = storage_ids
            .get(&report.document.path)
            .context("native capability missing document")?
            .0;
        for (ordinal, family) in report.families.iter().enumerate() {
            let kind = semantic_variant(&family.kind)?;
            immutable.insert(
                db,
                "INSERT INTO native_version_capability_families VALUES(?1,?2,?3,?4,?5)",
                params![
                    vid,
                    kind,
                    family.available,
                    family.diagnostic,
                    ordinal as i64
                ],
            )?;
            for (gap_ordinal, gap) in family.gaps.iter().enumerate() {
                immutable.insert(
                    db,
                    "INSERT INTO native_version_capability_gaps VALUES(?1,?2,?3,?4,?5,?6)",
                    params![
                        vid,
                        kind,
                        gap_ordinal as i64,
                        gap.range.start as i64,
                        gap.range.end as i64,
                        gap.diagnostic
                    ],
                )?;
            }
        }
        for (ordinal, range) in report.macro_expansions.iter().enumerate() {
            immutable.insert(
                db,
                "INSERT INTO native_version_macro_expansions VALUES(?1,?2,?3,?4)",
                params![vid, ordinal as i64, range.start as i64, range.end as i64],
            )?;
        }
    }
    for reference in &a.references {
        check_cancel(cancel)?;
        if reuse.for_path(&reference.document.path).native {
            continue;
        }
        let vid = storage_ids
            .get(&reference.document.path)
            .context("native reference missing document")?
            .0;
        immutable.insert(
            db,
            "INSERT INTO native_version_references VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                vid,
                stored_occ(&reference.id)?,
                stored_sid(&reference.owner_syntax_id)?,
                reference.ordinal as i64,
                reference.range.start as i64,
                reference.range.end as i64,
                reference.spelling,
                (reference.lookup_key != reference.spelling).then_some(&reference.lookup_key)
            ],
        )?;
    }
    for r in &a.control_regions {
        check_cancel(cancel)?;
        if reuse.for_path(&r.document.path).native {
            continue;
        }
        let vid = storage_ids
            .get(&r.document.path)
            .context("native region missing document")?
            .0;
        immutable.insert(
            db,
            "INSERT INTO native_version_control_regions VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                vid,
                stored_occ(&r.id)?,
                stored_sid(&r.owner_syntax_id)?,
                r.ordinal as i64,
                r.kind,
                r.range.start as i64,
                r.range.end as i64,
                r.parent_id.as_deref().map(stored_occ).transpose()?,
                r.arm,
            ],
        )?;
    }
    let documents_by_key: BTreeMap<_, _> = selected_documents
        .iter()
        .map(|document| (&document.key, document))
        .collect();
    let mut stored_sources: BTreeMap<i64, String> = BTreeMap::new();
    for c in &a.calls {
        check_cancel(cancel)?;
        if reuse.for_path(&c.document.path).native {
            continue;
        }
        let vid = storage_ids
            .get(&c.document.path)
            .context("native call missing document")?
            .0;
        let document = documents_by_key
            .get(&*c.document)
            .copied()
            .context("native call missing validated document")?;
        // These versions were inserted above from the admitted captured files.
        // Streamed writes borrow that text; plain artifacts read and decode each
        // call-bearing version once. Reused native versions skip this loop.
        let source = if let Some(file) = captured_file {
            file.text.as_str()
        } else {
            match stored_sources.entry(vid) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut().as_str(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    #[cfg(test)]
                    WRITER_SOURCE_SQL_READS.with(|reads| reads.set(reads.get() + 1));
                    let bytes: Vec<u8> = db.query_row(
                        "SELECT source_bytes FROM document_versions WHERE vid=?1 AND language=?2 AND path=?3",
                        params![vid, document.key.language, document.key.path],
                        |row| row.get(0),
                    )?;
                    let source = String::from_utf8(bytes)
                        .map_err(|error| error.utf8_error())
                        .context("native stored source is not UTF-8")?;
                    entry.insert(source).as_str()
                }
            }
        };
        let callee_lookup_key =
            crate::native_records::verified_callee_lookup(&document.key.language, c, source);
        immutable.insert(
            db,
            "INSERT INTO native_version_calls VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                vid,
                stored_occ(&c.id)?,
                stored_sid(&c.owner_syntax_id)?,
                c.ordinal as i64,
                c.range.start as i64,
                c.range.end as i64,
                c.callee_range.as_ref().map(|r| r.start as i64),
                c.callee_range.as_ref().map(|r| r.end as i64),
                c.spelling,
                document.key.language,
                callee_lookup_key,
            ],
        )?;
        for (ordinal, region) in c.region_ids.iter().enumerate() {
            immutable.insert(
                db,
                "INSERT INTO native_version_call_regions VALUES(?1,?2,?3,?4)",
                params![vid, stored_occ(&c.id)?, stored_occ(region)?, ordinal as i64],
            )?;
        }
    }
    // Deferred FKs are enforced by COMMIT. A full foreign_key_check here would
    // read every unchanged occurrence while holding BEGIN IMMEDIATE.
    Ok(projections)
}

/// Bounded readiness check for a pair installed by the verified writer. This does not
/// attest every stored BLOB after out-of-band SQLite mutation. Ordinary Store open stays
/// bounded; pinned source reads verify the selected BLOB inside their read snapshot.
/// Schema-9 revision zero is a deliberately empty bootstrap, not a published
/// native pair. Refuse any staged evidence that appears before the first commit.
fn validate_v8_bootstrap(db: &Connection) -> Result<()> {
    let (indexed_at, options): (String, Option<String>) = db.query_row(
        "SELECT indexed_at,reconcile_options FROM index_metadata WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    control_ensure!(
        indexed_at.is_empty() && options.is_none(),
        "incompatible_index: invalid v8 bootstrap metadata"
    );
    // Fixed identifiers from CACHE_SCHEMA_V54 only. Do not read table names from
    // sqlite_master or treat a partial publication as a valid empty bootstrap.
    for name in [
        "class_projections",
        "class_relations",
        "classes",
        "document_versions",
        "graph_display_labels",
        "graph_nodes",
        "graph_projections",
        "native_producer_inputs",
        "native_producer_languages",
        "native_producers",
        "native_revisions",
        "native_source_set_dependencies",
        "native_source_set_languages",
        "native_source_sets",
        "native_version_ancestor_signature_types",
        "native_version_call_regions",
        "native_version_references",
        "native_version_capability_gaps",
        "native_version_macro_expansions",
        "native_version_capability_families",
        "native_version_calls",
        "native_version_control_regions",
        "native_version_coverage_roles",
        "native_version_declaration_ancestors",
        "native_version_declarations",
        "native_version_search_cards",
        "head_search_fts",
        "native_version_header_items",
        "native_version_headers",
        "native_version_own_signature_types",
        "native_version_parameters",
        "revision_capture_inputs",
        "revision_documents",
        "semantic_producers",
        "semantic_producer_languages",
        "semantic_revision_producers",
        "semantic_requested_producers",
        "semantic_requested_producer_languages",
        "semantic_payloads",
        "semantic_coverage",
        "semantic_coverage_roles",
        "semantic_coverage_reasons",
        "semantic_coverage_freshness",
        "semantic_basis",
        "semantic_basis_lookup_dependencies",
        "semantic_provenance",
        "semantic_symbols",
        "semantic_symbol_targets",
        "semantic_declaration_bindings",
        "semantic_declaration_binding_symbols",
        "semantic_declaration_join_candidates",
        "semantic_references",
        "semantic_reference_roles",
        "semantic_reference_candidates",
        "semantic_call_bindings",
        "semantic_call_candidates",
        "semantic_call_possible_dispatch",
        "semantic_call_join_candidates",
        "semantic_type_relationships",
        "semantic_projection_origins",
        "semantic_projection_documents",
        "semantic_projection_dependencies",
        "semantic_projection_dependency_targets",
        "semantic_projection_lookup_dependencies",
        "semantic_projection_contexts",
        "semantic_release_candidate_payloads",
        "semantic_pending_target",
        "semantic_pending_selections",
        "semantic_catchup_commits",
    ] {
        let present: i64 =
            db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {name})"), [], |row| {
                row.get(0)
            })?;
        control_ensure!(present == 0, "incompatible_index: partial v8 bootstrap");
    }
    Ok(())
}

const GRAPH_FIELD_MAX_BYTES: i64 = 4 * 1024 * 1024;
const GRAPH_PAIR_MAX_BYTES: i64 = 6 * 1024 * 1024;

fn bounded_graph_pair(db: &Connection, sql: &str) -> Result<()> {
    let (stats_type, stats_len, diagnostics_type, diagnostics_len): (String, i64, String, i64) = db
        .query_row(sql, [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    control_ensure!(
        stats_type == "text"
            && diagnostics_type == "text"
            && (0..=GRAPH_FIELD_MAX_BYTES).contains(&stats_len)
            && (0..=GRAPH_FIELD_MAX_BYTES).contains(&diagnostics_len)
            && stats_len + diagnostics_len <= GRAPH_PAIR_MAX_BYTES,
        "incompatible_index: graph metadata field or pair budget exceeded"
    );
    Ok(())
}

/// Unkeyed, recomputable consistency binding for post-upgrade revisions.
/// Publication has already authenticated the actual executable and raw capture;
/// selected reads compare only immutable persisted SHA identities and header.
/// This does not resist a coordinated rewrite of all fields by the same user.
fn revision_producer_binding(db: &Connection, revision_key: &str) -> Result<(String, String)> {
    let (source_set, native_revision, toolchain, config, dependency, published): (
        String,
        String,
        String,
        String,
        String,
        i64,
    ) = db.query_row(
        "SELECT source_set_id,native_revision_id,toolchain_hash,config_hash,
                dependency_hash,published_index_revision FROM native_revisions WHERE id=?1",
        [revision_key],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )?;
    selected_ensure!(
        native_revision.starts_with("revision:v2:")
            && [toolchain.as_str(), config.as_str(), dependency.as_str()]
                .iter()
                .all(|hash| hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "incompatible_index: invalid selected producer header"
    );
    let (producer_id, producer_version, origin_hash, kind, encoding): (
        String,
        String,
        String,
        String,
        String,
    ) = db.query_row(
        "SELECT id,version,executable_hash,kind,position_encoding FROM native_producers LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    selected_ensure!(
        producer_id == crate::native_records::PRODUCER
            && producer_version == crate::native_records::NATIVE_VERSION
            && kind == "native"
            && encoding == "utf8",
        "incompatible_index: selected native producer descriptor differs"
    );
    let mut identities = Vec::new();
    let mut selectors = BTreeSet::new();
    let mut executable = None;
    let mut rows = db.prepare(
        "SELECT input_key,payload FROM revision_capture_inputs WHERE revision_id=?1
         AND (input_key LIKE 'toolchain:%' OR input_key LIKE 'executable:%') ORDER BY input_key",
    )?;
    for row in rows.query_map([revision_key], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (key, raw) = row?;
        selected_ensure!(
            key.len() <= 8192 && raw.len() <= 8192,
            "incompatible_index: selected producer input byte budget exceeded"
        );
        let observation: crate::capture_records::CaptureInputObservation =
            serde_json::from_str(&raw).context(SelectedIntegrity(
                "incompatible_index: stored JSON decode failed".into(),
            ))?;
        selected_ensure!(
            json(&observation)? == raw,
            "incompatible_index: noncanonical producer input"
        );
        if let Some(relative) = key.strip_prefix("toolchain:") {
            selected_ensure!(
                crate::capture_records::is_root_toolchain_input(relative)
                    && selectors.insert(relative.to_owned())
                    && matches!(
                        observation,
                        crate::capture_records::CaptureInputObservation::Present { .. }
                            | crate::capture_records::CaptureInputObservation::Absent
                    ),
                "incompatible_index: selected producer selector role differs"
            );
        } else if let Some(path) = key.strip_prefix("executable:") {
            let crate::capture_records::CaptureInputObservation::Present { ref hash, .. } =
                observation
            else {
                return Err(SelectedIntegrity(
                    "incompatible_index: selected executable input absent".into(),
                )
                .into());
            };
            selected_ensure!(
                Path::new(path).is_absolute()
                    && hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && executable.replace(hash.clone()).is_none(),
                "incompatible_index: selected executable input differs"
            );
        } else {
            return Err(SelectedIntegrity(
                "incompatible_index: selected producer input role differs".into(),
            )
            .into());
        }
        identities.push(serde_json::json!({"key":key,"observation":observation}));
    }
    selected_ensure!(
        selectors.len() == crate::capture_records::ROOT_TOOLCHAIN_INPUTS.len()
            && identities.len() == selectors.len() + 1,
        "incompatible_index: selected producer input inventory incomplete"
    );
    let executable = executable.context(SelectedIntegrity(
        "incompatible_index: selected executable input missing".into(),
    ))?;
    let canonical = crate::native_ids::canonical(&serde_json::json!({
        "revisionKey":revision_key, "sourceSetId":source_set,
        "nativeRevisionId":native_revision, "publishedIndexRevision":published,
        "toolchainHash":toolchain, "configHash":config, "dependencyHash":dependency,
        "producerId":producer_id, "producerVersion":producer_version,
        "originExecutableHash":origin_hash, "kind":kind, "positionEncoding":encoding,
        "executingHash":executable, "selectorsAndExecutable":identities,
    }));
    Ok((
        executable,
        crate::native_ids::digest(b"trellis.revision-producer-binding.v1\0", &canonical),
    ))
}

fn selected_producer_hash(db: &Connection, selected: &ReadRevision) -> Result<String> {
    #[cfg(test)]
    count_selected_read(|counts| counts.producer_hashes += 1);
    let (executable, derived) = revision_producer_binding(db, &selected.key)?;
    let origin: String = db.query_row(
        "SELECT executable_hash FROM native_producers LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    let epoch: Vec<(String, i64)> = db
        .prepare("SELECT index_generation,first_revision FROM native_binding_epoch LIMIT 2")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let head_revision: i64 = db.query_row(
        "SELECT index_revision FROM index_metadata WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    selected_ensure!(
        epoch.len() == 1
            && epoch[0].0 == selected.pin.index_generation.to_string()
            && epoch[0].1 >= 1
            && epoch[0].1 <= head_revision,
        "incompatible_index: selected producer binding epoch invalid"
    );
    let persisted: Option<(String, String)> = db
        .query_row(
            "SELECT producer_sha,binding_sha FROM revision_producer_bindings WHERE revision_id=?1",
            [&selected.key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if selected.pin.index_revision < epoch[0].1 as u64 {
        selected_ensure!(
            executable == origin && persisted.is_none(),
            "incompatible_index: legacy selected producer provenance differs"
        );
    } else {
        let (producer_sha, binding_sha) = persisted.ok_or_else(|| {
            SelectedIntegrity(
                "incompatible_index: selected revision producer binding missing".into(),
            )
        })?;
        selected_ensure!(
            producer_sha == executable && binding_sha == derived,
            "incompatible_index: selected revision producer binding differs"
        );
    }
    Ok(executable)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PairedManifestScope {
    // A new Store admits the entire retained history once; staged replacement does too.
    Full,
    // Authored revisions were checked when published. Recheck the head, its newly
    // superseded predecessor, and in-flight maintenance rather than every manifest.
    Changing,
    // Private publication preflight only. Store::open has admitted the prior
    // history; the same publication checks the new head under its writer lock
    // before COMMIT. Never use this scope for a public status or staged index.
    Preflight,
}

// The schema-12 covering index lets this header query avoid wide JSON rows.
const HEADER_SQL: &str = "SELECT count(r.id),min(r.published_index_revision),max(r.published_index_revision),
            coalesce(sum(CASE WHEN r.id IS NULL THEN 0 WHEN r.id='pin:v1:'||m.index_generation||':'||r.published_index_revision
              AND r.source_set_id=?1 AND r.published_index_revision BETWEEN 1 AND m.index_revision
              THEN 0 ELSE 1 END),0),m.index_revision
         FROM index_metadata m LEFT JOIN native_revisions r ON true WHERE m.singleton=1";

fn paired_manifest_query(scope: PairedManifestScope) -> String {
    // Full admission walks every revision. During ordinary publication the
    // small set of mutable keys drives primary-key lookups, not a history scan.
    let candidates = match scope {
        PairedManifestScope::Full => "SELECT id FROM native_revisions",
        PairedManifestScope::Preflight => unreachable!("preflight cannot validate paired manifests"),
        PairedManifestScope::Changing => "SELECT 'pin:v1:'||index_generation||':'||index_revision FROM index_metadata WHERE singleton=1
           UNION SELECT 'pin:v1:'||index_generation||':'||(index_revision-1) FROM index_metadata WHERE singleton=1 AND index_revision>1
           UNION SELECT revision_id FROM native_revision_supersessions WHERE state='pending'
           UNION SELECT revision_id FROM native_revision_release_debt",
    };
    format!(
        "WITH checked_ids(id) AS MATERIALIZED ({candidates})
             SELECT EXISTS(SELECT 1 FROM checked_ids chosen
             CROSS JOIN index_metadata h
             LEFT JOIN native_revisions r ON r.id=chosen.id
             LEFT JOIN native_revision_supersessions s ON s.revision_id=r.id
             LEFT JOIN native_revision_release_debt debt ON debt.revision_id=r.id
             WHERE h.singleton=1 AND (r.id IS NULL OR
               (r.id='pin:v1:'||h.index_generation||':'||h.index_revision
                    AND (s.revision_id IS NOT NULL OR debt.revision_id IS NOT NULL
                         OR (SELECT count(*) FROM revision_documents d WHERE d.revision_id=r.id)
                              != json_array_length(r.source_inventory)))
               OR (r.id!='pin:v1:'||h.index_generation||':'||h.index_revision
                    AND s.revision_id IS NULL)
               OR (debt.revision_id IS NOT NULL AND (s.state!='pending' OR debt.phase!='pending'))
               OR (s.state='pending' AND debt.revision_id IS NULL)
               OR (s.state='retained' AND (debt.revision_id IS NOT NULL
                    OR EXISTS(SELECT 1 FROM revision_capture_inputs i WHERE i.revision_id=r.id
                      AND i.input_key IN ('__pending_release:v1','__released:v1'))
                    OR (SELECT count(*) FROM revision_documents d WHERE d.revision_id=r.id)
                       != json_array_length(r.source_inventory)))
               OR (s.state='pending' AND (NOT EXISTS(SELECT 1 FROM revision_capture_inputs i
                         WHERE i.revision_id=r.id AND i.input_key='__pending_release:v1'
                           AND i.payload='pending_release:v1')
                    OR EXISTS(SELECT 1 FROM revision_capture_inputs i WHERE i.revision_id=r.id
                        AND i.input_key='__released:v1')
                    OR (SELECT count(*) FROM revision_documents d WHERE d.revision_id=r.id)
                       > json_array_length(r.source_inventory)))
               OR (s.state='released' AND (debt.revision_id IS NOT NULL
                    OR (SELECT count(*) FROM revision_capture_inputs i WHERE i.revision_id=r.id)!=1
                    OR NOT EXISTS(SELECT 1 FROM revision_capture_inputs i WHERE i.revision_id=r.id
                         AND i.input_key='__released:v1' AND i.payload='released:v1')
                    OR EXISTS(SELECT 1 FROM revision_documents d WHERE d.revision_id=r.id)))
               OR EXISTS(SELECT 1 FROM revision_capture_inputs i WHERE i.revision_id=r.id
                    AND ((i.input_key='__pending_release:v1' AND (i.payload!='pending_release:v1'
                          OR s.state!='pending'))
                         OR (i.input_key='__released:v1' AND (i.payload!='released:v1'
                          OR s.state!='released'))))))"
    )
}

#[cfg(test)]
thread_local! {
    static PAIRED_CHECK_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn validate_paired_metadata(
    db: &Connection,
    root_id: &str,
    scope: PairedManifestScope,
) -> Result<()> {
    #[cfg(test)]
    PAIRED_CHECK_COUNT.with(|count| count.set(count.get() + 1));
    fn one_row(db: &Connection, sql: &str) -> Result<Option<(String, String)>> {
        let mut rows = db
            .prepare(sql)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        control_ensure!(
            rows.len() <= 1,
            "incompatible_index: duplicate native pair metadata"
        );
        Ok(rows.pop())
    }
    let producer = one_row(db, "SELECT id,kind FROM native_producers LIMIT 2")?;
    // Occurrence IDs bind the native producer version (Decision 0003). An index persisted by
    // another native producer version holds IDs this binary cannot reproduce, so it is never
    // served; the integrity failure forces an in-place rebaseline from fresh measurement.
    let producer_version = one_row(db, "SELECT id,version FROM native_producers LIMIT 2")?;
    if producer_version
        .as_ref()
        .is_some_and(|(_, version)| version != crate::native_records::NATIVE_VERSION)
    {
        return Err(NativeProducerIncompatible.into());
    }
    let source = one_row(db, "SELECT id,root_id FROM native_source_sets LIMIT 2")?;
    let revision = one_row(
        db,
        "SELECT r.native_revision_id,r.source_set_id FROM native_revisions r JOIN index_metadata m ON m.singleton=1 AND r.published_index_revision=m.index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision LIMIT 2",
    )?;
    let expected_source = format!("source-set:v1:{root_id}");
    control_ensure!(
        producer
            .as_ref()
            .is_some_and(|(id, kind)| id == "trellis.native.syntax" && kind == "native")
            && source
                .as_ref()
                .is_some_and(|(id, root)| id == &expected_source && root == root_id)
            && revision.as_ref().is_some_and(
                |(id, source)| id.starts_with("revision:v2:") && source == &expected_source
            ),
        "incompatible_index: missing native pair metadata"
    );
    // The planner uses the narrow covering index from the base schema.
    let (count, first, last, mismatched, current): (i64, Option<i64>, Option<i64>, i64, i64) =
        db.query_row(HEADER_SQL, [&expected_source], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
    // Released revisions retain their headers and an FK-bound release marker.
    // A missing header remains corruption, never permission to skip a pin.
    control_ensure!(
        count == current && first == Some(1) && last == Some(current) && mismatched == 0,
        "incompatible_index: native header pin mismatch"
    );
    let malformed_sql = paired_manifest_query(scope);
    let malformed: bool = db.query_row(&malformed_sql, [], |row| row.get(0))?;
    control_ensure!(
        !malformed,
        "incompatible_index: retained manifest/release mismatch"
    );
    let stray_candidates: bool = db.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM native_release_candidate_versions c
             LEFT JOIN native_revision_supersessions s ON s.revision_id=c.revision_id
             WHERE s.state IS NOT 'pending'
           UNION ALL
           SELECT 1 FROM native_release_candidate_graphs c
             LEFT JOIN native_revision_supersessions s ON s.revision_id=c.revision_id
             WHERE s.state IS NOT 'pending'
           UNION ALL
           SELECT 1 FROM native_release_candidate_classes c
             LEFT JOIN native_revision_supersessions s ON s.revision_id=c.revision_id
             WHERE s.state IS NOT 'pending'
         )",
        [],
        |row| row.get(0),
    )?;
    control_ensure!(
        !stray_candidates,
        "incompatible_index: release candidates without pending debt"
    );
    bounded_graph_pair(
        db,
        "SELECT typeof(r.graph_stats),length(CAST(r.graph_stats AS BLOB)),
        typeof(r.graph_diagnostics),length(CAST(r.graph_diagnostics AS BLOB))
        FROM index_metadata m JOIN native_revisions r
          ON r.id='pin:v1:'||m.index_generation||':'||m.index_revision
             AND r.published_index_revision=m.index_revision WHERE m.singleton=1",
    )?;
    bounded_graph_pair(
        db,
        "SELECT typeof(stats),length(CAST(stats AS BLOB)),
        typeof(diagnostics),length(CAST(diagnostics AS BLOB))
        FROM index_metadata WHERE singleton=1",
    )?;
    let (header_stats, header_diagnostics, head_stats, head_diagnostics): (
        String,
        String,
        String,
        String,
    ) = db.query_row(
        "SELECT r.graph_stats,r.graph_diagnostics,m.stats,m.diagnostics
         FROM index_metadata m JOIN native_revisions r
           ON r.id='pin:v1:'||m.index_generation||':'||m.index_revision
              AND r.published_index_revision=m.index_revision WHERE m.singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    control_ensure!(
        header_stats == head_stats && header_diagnostics == head_diagnostics,
        "incompatible_index: native header/control graph metadata mismatch"
    );
    let _: IndexStats = serde_json::from_str(&header_stats).context(SelectedIntegrity(
        "incompatible_index: stored JSON decode failed".into(),
    ))?;
    let _: Vec<Diagnostic> = serde_json::from_str(&header_diagnostics).context(
        SelectedIntegrity("incompatible_index: stored JSON decode failed".into()),
    )?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ScanComparison {
    pub(crate) examined: usize,
    pub(crate) added: usize,
    pub(crate) deleted: usize,
    pub(crate) stat_changed: usize,
    pub(crate) hash_changed: usize,
    pub(crate) ctime_changed: usize,
    pub(crate) unchanged_stat_input_hash_changed: usize,
    pub(crate) uncertain_timestamp_hashed: usize,
}
impl ScanComparison {
    fn changed(self) -> bool {
        self.added + self.deleted + self.stat_changed + self.hash_changed > 0
    }
}

/// One status diagnostic per config input the published head admitted unread because it
/// is over the config input cap (#581), and per ignore file likewise (#586). Its recorded
/// hash is the placeholder's.
fn skipped_config_diagnostics(db: &Connection, status: &mut IndexStatus) -> Result<()> {
    let placeholder = crate::skipped_config::placeholder_hash();
    let non_regular = crate::skipped_config::non_regular_ignore_placeholder_hash();
    let mut statement = db.prepare_cached(
        "SELECT i.input_key,i.payload FROM revision_capture_inputs i JOIN native_revisions r ON r.id=i.revision_id JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision WHERE i.input_key LIKE 'config:%' OR i.input_key LIKE 'toolchain:%' OR i.input_key LIKE 'ignore:%' ORDER BY i.input_key",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let payload: String = row.get(1)?;
        let observation: crate::capture_records::CaptureInputObservation =
            serde_json::from_str(&payload).context(SelectedIntegrity(
                "incompatible_index: stored JSON decode failed".into(),
            ))?;
        if let crate::capture_records::CaptureInputObservation::Present { hash, stat } = observation
        {
            let (code, message) = if key.starts_with("ignore:")
                && matches!(stat.kind.as_str(), "other" | "directory")
                && hash == non_regular
            {
                (
                    crate::skipped_config::NON_REGULAR_IGNORE_DIAGNOSTIC_CODE,
                    "ignore file is not a regular file and was not opened; its rules were not applied".to_owned(),
                )
            } else if hash != placeholder {
                continue;
            } else if key.starts_with("ignore:") {
                (
                    crate::skipped_config::IGNORE_DIAGNOSTIC_CODE,
                    crate::skipped_config::ignore_diagnostic_message(),
                )
            } else {
                (
                    crate::skipped_config::DIAGNOSTIC_CODE,
                    crate::skipped_config::diagnostic_message(),
                )
            };
            status.diagnostics.push(Diagnostic {
                path: key.split_once(':').map(|(_, path)| path.to_owned()),
                code: code.into(),
                message,
            });
        }
    }
    Ok(())
}

pub(crate) type SourceObservations =
    BTreeMap<String, (String, crate::capture_records::CaptureStat)>;
pub(crate) type InputObservations =
    BTreeMap<String, crate::capture_records::CaptureInputObservation>;

pub(crate) fn compare_capture_observations(
    previous_sources: &SourceObservations,
    current_sources: &SourceObservations,
    previous_inputs: &InputObservations,
    current_inputs: &InputObservations,
) -> ScanComparison {
    let uncertain = |stat: &crate::capture_records::CaptureStat| {
        stat.mtime_seconds.is_none()
            || stat.mtime_nanoseconds.is_none()
            || stat.ctime_seconds.is_none()
            || stat.ctime_nanoseconds.is_none()
    };
    let mut comparison = ScanComparison::default();
    let source_keys: BTreeSet<_> = previous_sources
        .keys()
        .chain(current_sources.keys())
        .cloned()
        .collect();
    for key in &source_keys {
        comparison.examined += 1;
        match (previous_sources.get(key), current_sources.get(key)) {
            (None, Some(_)) => comparison.added += 1,
            (Some(_), None) => comparison.deleted += 1,
            (Some((old_hash, old_stat)), Some((new_hash, new_stat))) => {
                comparison.stat_changed += usize::from(old_stat != new_stat);
                comparison.hash_changed += usize::from(old_hash != new_hash);
                comparison.ctime_changed += usize::from(
                    old_stat.size == new_stat.size
                        && old_stat.device == new_stat.device
                        && old_stat.inode == new_stat.inode
                        && old_stat.mtime_seconds == new_stat.mtime_seconds
                        && old_stat.mtime_nanoseconds == new_stat.mtime_nanoseconds
                        && (old_stat.ctime_seconds != new_stat.ctime_seconds
                            || old_stat.ctime_nanoseconds != new_stat.ctime_nanoseconds),
                );
                comparison.uncertain_timestamp_hashed +=
                    usize::from(uncertain(old_stat) || uncertain(new_stat));
            }
            (None, None) => unreachable!(),
        }
    }
    let input_keys: BTreeSet<_> = previous_inputs
        .keys()
        .chain(current_inputs.keys())
        .cloned()
        .collect();
    for key in &input_keys {
        comparison.examined += 1;
        match (previous_inputs.get(key), current_inputs.get(key)) {
            (None, Some(_)) => comparison.added += 1,
            (Some(_), None) => comparison.deleted += 1,
            (Some(old), Some(new)) => match (old, new) {
                (
                    crate::capture_records::CaptureInputObservation::Present {
                        stat: old_stat,
                        hash: old_hash,
                    },
                    crate::capture_records::CaptureInputObservation::Present {
                        stat: new_stat,
                        hash: new_hash,
                    },
                ) => {
                    comparison.stat_changed += usize::from(old_stat != new_stat);
                    comparison.hash_changed += usize::from(old_hash != new_hash);
                    comparison.unchanged_stat_input_hash_changed +=
                        usize::from(old_stat == new_stat && old_hash != new_hash);
                    comparison.uncertain_timestamp_hashed +=
                        usize::from(uncertain(old_stat) || uncertain(new_stat));
                }
                (
                    crate::capture_records::CaptureInputObservation::Directory { stat: old },
                    crate::capture_records::CaptureInputObservation::Directory { stat: new },
                )
                | (
                    crate::capture_records::CaptureInputObservation::Root { stat: old },
                    crate::capture_records::CaptureInputObservation::Root { stat: new },
                ) => comparison.stat_changed += usize::from(old != new),
                (
                    crate::capture_records::CaptureInputObservation::Absent,
                    crate::capture_records::CaptureInputObservation::Absent,
                ) => {}
                (
                    crate::capture_records::CaptureInputObservation::Extractor { hash: old },
                    crate::capture_records::CaptureInputObservation::Extractor { hash: new },
                ) => comparison.hash_changed += usize::from(old != new),
                _ => comparison.stat_changed += 1,
            },
            (None, None) => unreachable!(),
        }
    }
    comparison
}

// Keep the selected manifest indexed even when many older revisions are retained.
// The revision join still verifies that this is the exact metadata-selected head.
const SELECTED_CAPTURE_SNAPSHOT_SQL: &str = "SELECT d.path,v.content_hash,d.capture_stat FROM revision_documents d JOIN document_versions v ON v.vid=d.vid JOIN native_revisions r ON r.id=d.revision_id JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision WHERE d.revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision FROM index_metadata WHERE singleton=1) ORDER BY d.path";

fn compare_capture_snapshot(
    db: &Connection,
    capture: &dyn AdmittedCapture,
) -> Result<ScanComparison> {
    compare_capture_snapshot_with(db, capture, true)
}

/// UNCHANGED trusts the indexer's published source hashes and projection links.
/// Fresh Capture hashes are still compared; stored source BLOBs are not read.
fn compare_capture_snapshot_for_unchanged(
    db: &Connection,
    capture: &dyn AdmittedCapture,
    include_executable: bool,
    cancel: &CancelFlag,
) -> Result<ScanComparison> {
    compare_capture_snapshot_inner(db, capture, include_executable, Some(cancel))
}

fn compare_capture_snapshot_with(
    db: &Connection,
    capture: &dyn AdmittedCapture,
    include_executable: bool,
) -> Result<ScanComparison> {
    compare_capture_snapshot_inner(db, capture, include_executable, None)
}

fn compare_capture_snapshot_inner(
    db: &Connection,
    capture: &dyn AdmittedCapture,
    include_executable: bool,
    unchanged: Option<&CancelFlag>,
) -> Result<ScanComparison> {
    let mut previous_sources = BTreeMap::new();
    let sql = if unchanged.is_some() {
        "SELECT d.path,v.content_hash,d.capture_stat,v.language,v.path,v.byte_length,
            g.state,c.state,v.extraction_context,v.producer_id,v.producer_version
         FROM revision_documents d
         LEFT JOIN document_versions v ON v.vid=d.vid AND v.language=d.language AND v.path=d.path
         LEFT JOIN graph_projections g ON g.gid=d.gid AND g.vid=d.vid AND g.language=d.language
         LEFT JOIN class_projections c ON c.cid=d.cid AND c.gid=d.gid
         WHERE d.revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision
             FROM index_metadata WHERE singleton=1) ORDER BY d.path"
    } else {
        SELECTED_CAPTURE_SNAPSHOT_SQL
    };
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query([])?;
    let mut reuse_metadata = BTreeMap::new();
    while let Some(row) = rows.next()? {
        if let Some(cancel) = unchanged {
            check_cancel(cancel)?;
        }
        let path: String = row.get(0)?;
        let hash: Option<String> = row.get(1)?;
        let hash = hash.ok_or_else(|| {
            SelectedIntegrity("incompatible_index: selected reused source missing".into())
        })?;
        let stat: String = row.get(2)?;
        let stat: crate::capture_records::CaptureStat = serde_json::from_str(&stat).context(
            SelectedIntegrity("incompatible_index: stored JSON decode failed".into()),
        )?;
        if unchanged.is_some() {
            reuse_metadata.insert(
                path.clone(),
                (
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                ),
            );
        }
        selected_ensure!(
            previous_sources.insert(path, (hash, stat)).is_none(),
            "incompatible_index: duplicate captured source observation"
        );
    }
    let mut current_sources = BTreeMap::new();
    for source in capture.files() {
        current_sources.insert(
            source.path.clone(),
            (source.hash.clone(), capture.source_stat(&source.path)?),
        );
    }

    let mut previous_inputs = BTreeMap::new();
    let mut statement =
        db.prepare("SELECT i.input_key,i.payload FROM revision_capture_inputs i JOIN native_revisions r ON r.id=i.revision_id JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision ORDER BY i.input_key")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (key, payload) = row?;
        let observation: crate::capture_records::CaptureInputObservation =
            serde_json::from_str(&payload).context(SelectedIntegrity(
                "incompatible_index: stored JSON decode failed".into(),
            ))?;
        selected_ensure!(
            previous_inputs.insert(key, observation).is_none(),
            "incompatible_index: duplicate captured input observation"
        );
    }
    let mut current_inputs = capture.persisted_inputs()?;
    if !include_executable {
        previous_inputs.retain(|key: &String, _| !key.starts_with("executable:"));
        current_inputs.retain(|key, _| !key.starts_with("executable:"));
    }
    let comparison = compare_capture_observations(
        &previous_sources,
        &current_sources,
        &previous_inputs,
        &current_inputs,
    );
    if !comparison.changed()
        && let Some(cancel) = unchanged
    {
        for source in capture.files() {
            check_cancel(cancel)?;
            let (language, path, length, graph, class, context, producer, version) =
                reuse_metadata.get(&source.path).ok_or_else(|| {
                    SelectedIntegrity("incompatible_index: selected reused source missing".into())
                })?;
            selected_ensure!(
                language == &source.language
                    && path == &source.path
                    && usize::try_from(*length).ok() == Some(source.text.len()),
                "incompatible_index: selected reused source metadata differs"
            );
            selected_ensure!(
                graph.as_deref() == Some("ready")
                    && class.as_deref() == Some("ready")
                    && producer == crate::native_records::PRODUCER
                    && version == crate::native_records::NATIVE_VERSION
                    && context
                        == &crate::native_records::declared_selected_extraction_context(
                            producer,
                            version,
                            &source.language,
                        )?,
                "incompatible_index: selected reusable projection link or extraction context invalid"
            );
        }
    }
    Ok(comparison)
}

fn validate_capture_stat(
    stat: &crate::capture_records::CaptureStat,
    expected_kind: &str,
) -> Result<()> {
    let nanos = |value: Option<i64>| value.is_some_and(|n| (0..1_000_000_000).contains(&n));
    control_ensure!(
        stat.version == 1
            && stat.kind == expected_kind
            && stat.device.is_some() == stat.inode.is_some()
            && stat.mtime_seconds.is_some() == stat.mtime_nanoseconds.is_some()
            && stat.ctime_seconds.is_some() == stat.ctime_nanoseconds.is_some()
            && stat.mtime_seconds.is_some() == stat.ctime_seconds.is_some(),
        "incompatible_index: invalid capture stat"
    );
    #[cfg(unix)]
    control_ensure!(
        stat.device.is_some_and(|n| n > 0)
            && stat.inode.is_some_and(|n| n > 0)
            && nanos(stat.mtime_nanoseconds)
            && nanos(stat.ctime_nanoseconds),
        "incompatible_index: incomplete Unix capture stat"
    );
    #[cfg(not(unix))]
    control_ensure!(
        stat.device.is_none()
            && stat.inode.is_none()
            && stat.mtime_seconds.is_none()
            && stat.ctime_seconds.is_none(),
        "incompatible_index: invalid portable capture stat"
    );
    Ok(())
}

// The same selected-pin anchor keeps reconciliation independent of retained manifests.
const SELECTED_RECONCILE_FILES_SQL: &str = "SELECT d.path,d.capture_stat FROM revision_documents d JOIN native_revisions r ON r.id=d.revision_id JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision WHERE d.revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision FROM index_metadata WHERE singleton=1) ORDER BY d.path";

fn validate_reconcile_inventory(db: &Connection) -> Result<()> {
    let options: Option<String> = db.query_row(
        "SELECT reconcile_options FROM index_metadata WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    let options = options
        .ok_or_else(|| ControlIntegrity("incompatible_index: missing reconcile options".into()))?;
    let decoded_options: crate::model::ReconcileOptions = serde_json::from_str(&options)
        .context(SelectedIntegrity(
            "incompatible_index: stored JSON decode failed".into(),
        ))
        .context("incompatible_index: invalid reconcile options")?;
    control_ensure!(
        json(&decoded_options)? == options
            && decoded_options.version == 2
            && decoded_options.max_file_bytes > 0
            && decoded_options.max_file_bytes <= 256 * 1024 * 1024,
        "incompatible_index: unsupported reconcile options"
    );

    let mut source_paths = BTreeSet::new();
    let mut file_statement = db.prepare(SELECTED_RECONCILE_FILES_SQL)?;
    let mut files = file_statement.query([])?;
    while let Some(row) = files.next()? {
        let path: String = row.get(0)?;
        control_ensure!(
            !path.is_empty()
                && !Path::new(&path).is_absolute()
                && !path.split('/').any(|part| part.is_empty() || part == ".."),
            "incompatible_index: invalid captured source path"
        );
        control_ensure!(
            source_paths.insert(path.clone()),
            "incompatible_index: duplicate captured source path"
        );
        let payload: String = row.get(1)?;
        let decoded: crate::capture_records::CaptureStat = serde_json::from_str(&payload)
            .context(SelectedIntegrity(
                "incompatible_index: stored JSON decode failed".into(),
            ))
            .context("incompatible_index: invalid capture stat")?;
        // Non-regular source candidates are retained as unread coverage gaps.
        // The writer never records a source symlink as a document.
        let expected_kind = if decoded.kind == "other" {
            "other"
        } else {
            "file"
        };
        validate_capture_stat(&decoded, expected_kind)?;
        control_ensure!(
            json(&decoded)? == payload,
            "incompatible_index: invalid capture stat"
        );
    }

    let mut input_statement =
        db.prepare("SELECT i.input_key,i.payload FROM revision_capture_inputs i JOIN native_revisions r ON r.id=i.revision_id JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision ORDER BY i.input_key")?;
    let mut inputs = input_statement.query([])?;
    let mut actual = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut executable = None;
    while let Some(row) = inputs.next()? {
        let key: String = row.get(0)?;
        let payload: String = row.get(1)?;
        control_ensure!(
            !key.is_empty() && key.len() <= 8192 && actual.insert(key.clone()),
            "incompatible_index: invalid capture input key"
        );
        let observation: crate::capture_records::CaptureInputObservation =
            serde_json::from_str(&payload)
                .context(SelectedIntegrity(
                    "incompatible_index: stored JSON decode failed".into(),
                ))
                .context("incompatible_index: invalid capture input")?;
        control_ensure!(
            json(&observation)? == payload,
            "incompatible_index: noncanonical capture input"
        );
        match (&key[..], &observation) {
            ("root:.", crate::capture_records::CaptureInputObservation::Root { stat }) => {
                validate_capture_stat(stat, "directory")?;
            }
            (key, crate::capture_records::CaptureInputObservation::Directory { stat })
                if key.starts_with("directory:") =>
            {
                validate_capture_stat(stat, "directory")?;
                let relative = key.trim_start_matches("directory:");
                control_ensure!(
                    relative.is_empty()
                        || (!Path::new(relative).is_absolute()
                            && !relative
                                .split('/')
                                .any(|part| part.is_empty() || part == "..")),
                    "incompatible_index: invalid captured directory"
                );
                directories.insert(relative.to_owned());
            }
            (key, crate::capture_records::CaptureInputObservation::Present { stat, hash })
                if key.starts_with("config:")
                    || key.starts_with("toolchain:")
                    || key.starts_with("ignore:")
                    || key.starts_with("executable:") =>
            {
                if key.starts_with("ignore:") && matches!(stat.kind.as_str(), "other" | "directory")
                {
                    validate_capture_stat(stat, &stat.kind)?;
                    control_ensure!(
                        hash == &crate::skipped_config::non_regular_ignore_placeholder_hash(),
                        "incompatible_index: invalid unread ignore hash"
                    );
                } else {
                    validate_capture_stat(stat, "file")?;
                }
                control_ensure!(
                    hash.len() == 64
                        && hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
                    "incompatible_index: invalid capture input hash"
                );
                if key.starts_with("executable:") {
                    control_ensure!(
                        executable.replace(key.to_owned()).is_none(),
                        "incompatible_index: duplicate executable input"
                    );
                }
            }
            (key, crate::capture_records::CaptureInputObservation::Extractor { hash })
                if key == crate::capture_records::EXTRACTOR_INPUT_KEY =>
            {
                control_ensure!(
                    hash.len() == 64
                        && hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
                    "incompatible_index: invalid extractor producer hash"
                );
            }
            (key, crate::capture_records::CaptureInputObservation::Absent)
                if key.starts_with("config:")
                    || key.starts_with("toolchain:")
                    || key.starts_with("ignore:") => {}
            _ => {
                return Err(ControlIntegrity(
                    "incompatible_index: capture input role mismatch".into(),
                )
                .into());
            }
        }
    }

    control_ensure!(
        directories.contains(""),
        "incompatible_index: missing root directory inventory"
    );
    for source in &source_paths {
        let mut parent = Path::new(source).parent();
        while let Some(path) = parent {
            let relative = path
                .to_str()
                .ok_or_else(|| {
                    ControlIntegrity("incompatible_index: non-UTF8 source parent".into())
                })?
                .replace('\\', "/");
            control_ensure!(
                directories.contains(&relative),
                "incompatible_index: missing source directory inventory"
            );
            parent = path.parent();
        }
    }
    let mut expected = BTreeSet::from(["root:.".to_owned()]);
    for name in crate::capture_records::ROOT_CONFIG_INPUTS {
        expected.insert(format!("config:{name}"));
    }
    for name in crate::capture_records::ROOT_TOOLCHAIN_INPUTS {
        expected.insert(format!("toolchain:{name}"));
    }
    for directory in &directories {
        for name in [".gitignore", ".ignore"] {
            expected.insert(if directory.is_empty() {
                format!("ignore:{name}")
            } else {
                format!("ignore:{directory}/{name}")
            });
        }
        expected.insert(format!("directory:{directory}"));
    }
    // The nested config inputs above each source (`capture_records::NESTED_CONFIG_INPUTS`); a
    // non-regular one is not admitted.
    for source in &source_paths {
        let Some(extension) = Path::new(source).extension().and_then(|x| x.to_str()) else {
            continue;
        };
        for manifest in crate::capture_records::nested_config_names(extension) {
            for dir in Path::new(source).ancestors().skip(1) {
                let key = format!("config:{}/{manifest}", dir.to_string_lossy());
                if !dir.as_os_str().is_empty() && actual.contains(&key) {
                    expected.insert(key);
                }
            }
        }
    }
    // The `tsconfig.<name>.json` project configs (#1511), at the root and above each
    // JavaScript or TypeScript source; a non-regular one is not admitted.
    let mut script_dirs = BTreeSet::from([String::new()]);
    for source in &source_paths {
        let script = Path::new(source)
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| crate::capture_records::SCRIPT_EXTENSIONS.contains(&x));
        if script {
            for dir in Path::new(source).ancestors().skip(1) {
                script_dirs.insert(dir.to_string_lossy().into_owned());
            }
        }
    }
    for key in &actual {
        let Some(path) = key.strip_prefix("config:") else {
            continue;
        };
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        if crate::capture_records::is_project_config_name(name) && script_dirs.contains(dir) {
            expected.insert(key.clone());
        }
    }
    expected.insert(
        executable.ok_or_else(|| {
            ControlIntegrity("incompatible_index: missing executable input".into())
        })?,
    );
    // Revisions published before the extractor producer hash lack it; they
    // stay readable and simply never qualify for rebuilt-executable reuse.
    if actual.contains(crate::capture_records::EXTRACTOR_INPUT_KEY) {
        expected.insert(crate::capture_records::EXTRACTOR_INPUT_KEY.to_owned());
    }
    control_ensure!(
        actual == expected,
        "incompatible_index: incomplete or unknown capture inventory"
    );
    Ok(())
}

fn validate_bounded_control(
    db: &Connection,
    root_id: &str,
    scope: PairedManifestScope,
) -> Result<()> {
    validate_supersessions(db)?;
    bounded_graph_pair(
        db,
        "SELECT typeof(stats),length(CAST(stats AS BLOB)),
        typeof(diagnostics),length(CAST(diagnostics AS BLOB))
        FROM index_metadata WHERE singleton=1",
    )?;
    let (stats, diagnostics): (String, String) = db.query_row(
        "SELECT stats,diagnostics FROM index_metadata WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let _: IndexStats = serde_json::from_str(&stats).context(SelectedIntegrity(
        "incompatible_index: stored JSON decode failed".into(),
    ))?;
    let _: Vec<Diagnostic> = serde_json::from_str(&diagnostics).context(SelectedIntegrity(
        "incompatible_index: stored JSON decode failed".into(),
    ))?;
    if scope != PairedManifestScope::Preflight {
        validate_paired_metadata(db, root_id, scope)?;
    }
    validate_reconcile_inventory(db)?;
    let warnings_bytes: Option<i64> = db
        .query_row(
            "SELECT length(CAST(r.class_warnings AS BLOB)) FROM native_revisions r JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision",
            [],
            |row| row.get(0),
        )
        .optional()?;
    selected_ensure!(
        warnings_bytes.is_some_and(|bytes| (0..=256 * 1024).contains(&bytes)),
        "incompatible_index: class catalog byte budget exceeded or missing"
    );
    Ok(())
}

fn validate_paired_rows(db: &Connection) -> Result<()> {
    validate_supersessions(db)?;
    let count = |table: &str| -> Result<i64> {
        Ok(db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?)
    };
    selected_ensure!(
        count("native_producers")? == 1
            && count("native_source_sets")? == 1
            && count("native_revisions")? >= 1,
        "incompatible_index: missing native pair"
    );
    let (manifest_rows, projection_rows, inventory_rows): (i64, i64, i64) = db.query_row(
        "SELECT (SELECT count(*) FROM revision_documents d WHERE d.revision_id=r.id),
                (SELECT count(*) FROM revision_documents d WHERE d.revision_id=r.id AND d.cid IS NOT NULL),
                json_array_length(r.source_inventory)
         FROM native_revisions r JOIN index_metadata m ON m.singleton=1
           AND r.published_index_revision=m.index_revision
           AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    selected_ensure!(
        manifest_rows == inventory_rows && projection_rows == manifest_rows,
        "incompatible_index: incomplete revision manifest"
    );
    let mut stmt=db.prepare("SELECT d.source_bytes,d.content_hash,d.byte_length,r.path,r.language,n.source_set_id,g.language
        FROM revision_documents r JOIN native_revisions n ON n.id=r.revision_id
        JOIN document_versions d ON d.vid=r.vid
        JOIN graph_projections g ON g.gid=r.gid")?;
    let mut matched = 0;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        use sha2::{Digest, Sha256};
        let bytes: Vec<u8> = row.get(0)?;
        let hash: String = row.get(1)?;
        let length: i64 = row.get(2)?;
        let _ = String::from_utf8(bytes.clone()).context(SelectedIntegrity(
            "incompatible_index: stored source encoding".into(),
        ))?;
        selected_ensure!(
            length == bytes.len() as i64
                && hash == hex::encode(Sha256::digest(&bytes))
                && row.get::<_, String>(4)? == row.get::<_, String>(6)?
                && row.get::<_, String>(5)?.starts_with("source-set:v1:")
                && !row.get::<_, String>(3)?.is_empty(),
            "incompatible_index: manifest source mismatch"
        );
        matched += 1;
    }
    selected_ensure!(
        matched == count("revision_documents")?,
        "incompatible_index: missing manifest document"
    );
    selected_ensure!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none(),
        "incompatible_index: native foreign key mismatch"
    );
    validate_reconcile_inventory(db)?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct V8NativeScope {
    revision_key: String, // internal pin:v1 generation/revision key
    pub(crate) version_id: String,
    pub(crate) vid: i64,
    pub(crate) key: crate::native_records::DocumentKey,
    pub(crate) native_revision_id: String,
    pub(crate) producer_id: String,
    /// The identity every row read through this scope shares, made on first use (#1431),
    /// so a document's declarations, calls, regions and references hold one copy.
    identity: OnceLock<crate::native_records::RowIdentity>,
}
impl V8NativeScope {
    /// A scope built field by field, for the query-layer tests that read through one.
    #[cfg(test)]
    pub(crate) fn for_tests(
        revision_key: String,
        version_id: String,
        vid: i64,
        key: crate::native_records::DocumentKey,
        native_revision_id: String,
        producer_id: String,
    ) -> Self {
        Self {
            revision_key,
            version_id,
            vid,
            key,
            native_revision_id,
            producer_id,
            identity: OnceLock::new(),
        }
    }
    pub(crate) fn proof_id(&self) -> String {
        native_proof_id(&self.producer_id, &self.key, &self.native_revision_id)
    }
    /// The identity every row read through this scope shares (#1431): the document's key,
    /// its native revision ID and its proof ID, unless [`Self::sharing`] gave another.
    pub(crate) fn row_identity(&self) -> crate::native_records::RowIdentity {
        self.identity
            .get_or_init(|| {
                crate::native_records::RowIdentity::new(
                    self.key.clone(),
                    &self.native_revision_id,
                    &self.proof_id(),
                )
            })
            .clone()
    }
    /// This scope, with its rows read under `identity` instead of their own.
    pub(crate) fn sharing(self, identity: crate::native_records::RowIdentity) -> Self {
        Self {
            identity: OnceLock::from(identity),
            ..self
        }
    }
}

/// The native proof ID of one document's rows at one native revision.
pub(crate) fn native_proof_id(
    producer_id: &str,
    key: &crate::native_records::DocumentKey,
    native_revision_id: &str,
) -> String {
    format!(
        "native-proof:v1:{}",
        crate::native_ids::digest(
            b"trellis.native-proof.v1\0",
            &crate::native_ids::canonical(&serde_json::json!({
                "producerId":producer_id,"document":key,
                "revisionId":native_revision_id
            })),
        )
    )
}
// Decode compact ID columns at the SQLite row boundary. A malformed stored
// BLOB is a corrupt index, not a malformed caller selector.
pub(crate) fn stored_id_row(
    row: &rusqlite::Row<'_>,
    index: usize,
    occurrence: bool,
) -> rusqlite::Result<String> {
    let blob: Vec<u8> = row.get(index)?;
    let text = if occurrence {
        id_codec::decode_occ(&blob)
    } else {
        id_codec::decode_sid(&blob)
    };
    text.map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Blob,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                error.to_string(),
            )),
        )
    })
}
fn optional_stored_id_row(
    row: &rusqlite::Row<'_>,
    index: usize,
    occurrence: bool,
) -> rusqlite::Result<Option<String>> {
    if row.get::<_, Option<Vec<u8>>>(index)?.is_none() {
        return Ok(None);
    }
    stored_id_row(row, index, occurrence).map(Some)
}

pub(crate) fn v8_native_scope_for(
    db: &Connection,
    key: &crate::native_records::DocumentKey,
    selected: &ReadRevision,
) -> Result<Option<V8NativeScope>> {
    let mut stmt = db.prepare_cached(
        "SELECT rd.revision_id,d.id,d.vid,r.native_revision_id,d.producer_id
        FROM native_revisions r JOIN revision_documents rd ON rd.revision_id=r.id
        JOIN document_versions d ON d.vid=rd.vid
          AND d.language=rd.language AND d.path=rd.path
        WHERE r.id=?4 AND r.source_set_id=?1 AND rd.language=?2 AND rd.path=?3 LIMIT 2",
    )?;
    let rows = stmt
        .query_map(
            params![key.source_set_id, key.language, key.path, selected.key],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        rows.len() <= 1,
        SelectedIntegrity("incompatible_index: duplicate selected document manifest".into())
    );
    Ok(rows.into_iter().next().map(
        |(revision_key, version_id, vid, native_revision_id, producer_id)| V8NativeScope {
            revision_key,
            version_id,
            vid,
            key: key.clone(),
            native_revision_id,
            producer_id,
            identity: OnceLock::new(),
        },
    ))
}

pub(crate) fn v8_owner_scope_for(
    db: &Connection,
    owner: &str,
    selected: &ReadRevision,
) -> Result<Option<V8NativeScope>> {
    use crate::native_records::DocumentKey;
    let mut stmt = db.prepare_cached(
        "SELECT r.source_set_id,m.language,m.path
        FROM native_version_declarations d JOIN revision_documents m
          ON m.revision_id=?2 AND m.vid=d.vid
        JOIN native_revisions r ON r.id=m.revision_id
        WHERE d.syntax_id=?1 LIMIT 2",
    )?;
    let Some(owner) = id_codec::encode_sid(owner) else {
        return Ok(None);
    };
    let keys: Vec<DocumentKey> = stmt
        .query_map(params![owner, selected.key], |r| {
            Ok(DocumentKey {
                source_set_id: r.get(0)?,
                language: r.get(1)?,
                path: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    ensure!(
        keys.len() <= 1,
        SelectedIntegrity("incompatible_index: duplicate native owner identity".into())
    );
    keys.first()
        .map(|key| {
            v8_native_scope_for(db, key, selected)?.ok_or_else(|| {
                SelectedIntegrity("incompatible_index: native owner manifest missing".into()).into()
            })
        })
        .transpose()
}
/// Decode rows already read from one snapshot, polling `progress`; it needs no connection.
trait Decode<T>: FnOnce(Option<&dyn Fn() -> bool>) -> Result<T> + Send {}

/// Read A decodes its fetched rows after each chunk of this many read bytes (#1321).
const READ_A_DECODE_CHUNK_BYTES: u64 = 256 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    static TEST_READ_A_DECODE_CHUNK_BYTES: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

/// The decode chunk a read on this thread uses: [`READ_A_DECODE_CHUNK_BYTES`], or a test's.
fn read_a_decode_chunk_bytes() -> u64 {
    #[cfg(test)]
    if let Some(bytes) = TEST_READ_A_DECODE_CHUNK_BYTES.get() {
        return bytes;
    }
    READ_A_DECODE_CHUNK_BYTES
}

/// Lowers this thread's Read A decode chunk until the guard drops.
#[cfg(test)]
pub(crate) fn set_read_a_decode_chunk_bytes_for_tests(bytes: u64) -> impl Drop {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_READ_A_DECODE_CHUNK_BYTES.set(None);
        }
    }
    TEST_READ_A_DECODE_CHUNK_BYTES.set(Some(bytes));
    Reset
}

/// Decode `chunk`'s fetched documents in parallel, appending them to `out` in document order.
/// SQLite reads stay on the caller's connection; decoding needs none. A document in
/// `module_only` keeps only its file module (#1321). The request callback's own failure is the
/// outer error; the first decode failure in document order is the inner.
fn decode_read_a<D: Decode<FetchedDocument>>(
    chunk: &[(
        crate::native_records::DocumentKey,
        Option<std::sync::Mutex<Option<D>>>,
    )],
    module_only: &BTreeSet<crate::native_records::DocumentKey>,
    check: &mut (impl FnMut() -> Result<()> + Send),
    out: &mut Vec<FetchedDocument>,
) -> Result<Result<()>> {
    let stopped = std::sync::atomic::AtomicBool::new(false);
    let progress_failure = Mutex::new(None);
    let check = Mutex::new(check);
    let expired = || {
        if stopped.load(std::sync::atomic::Ordering::Acquire) {
            return true;
        }
        match (*check.lock().unwrap())() {
            Ok(()) => false,
            Err(error) => {
                *progress_failure.lock().unwrap() = Some(error);
                stopped.store(true, std::sync::atomic::Ordering::Release);
                true
            }
        }
    };
    let fresh: Vec<_> = chunk
        .iter()
        .filter_map(|(_, decode)| decode.as_ref())
        .collect();
    let decoded = crate::parallel::map_ordered(
        &fresh,
        crate::parallel::default_workers(),
        &stopped,
        |_, decode| {
            let decode = decode
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .expect("each fetched document is decoded once");
            // Poll the shared request callback once per 256 rows per worker.
            let polls = std::cell::Cell::new(0usize);
            let poll = || {
                let due = polls.get() == 0;
                polls.set((polls.get() + 1) % 256);
                if due {
                    expired()
                } else {
                    stopped.load(std::sync::atomic::Ordering::Acquire)
                }
            };
            // Read A's rows are the snapshot's and then the owner's kept documents (#1406).
            decode(Some(&poll)).map(|mut fetched: FetchedDocument| {
                fetched
                    .declarations
                    .iter_mut()
                    .for_each(crate::native_records::Declaration::shrink_to_fit);
                fetched
                    .calls
                    .iter_mut()
                    .for_each(crate::native_records::Call::shrink_to_fit);
                fetched
            })
        },
    );
    if let Some(error) = progress_failure.lock().unwrap().take() {
        return Err(error);
    }
    let mut decoded = decoded.into_iter();
    out.reserve(fresh.len());
    for (key, decode) in chunk {
        if decode.is_none() {
            continue;
        }
        let fetched = (|| -> Result<FetchedDocument> {
            let mut fetched = decoded
                .next()
                .flatten()
                .context("cancelled: architecture decode not started")??;
            if module_only.contains(key) {
                fetched.declarations.retain(|declaration| {
                    declaration.kind == "module" && declaration.ancestors.is_empty()
                });
                fetched.declarations.shrink_to_fit();
                fetched.calls = Vec::new();
                fetched.regions = Vec::new();
            }
            selected_ensure!(
                fetched.file.language == key.language,
                "incompatible_index: architecture language mismatch"
            );
            Ok(fetched)
        })();
        match fetched {
            Ok(fetched) => out.push(fetched),
            Err(failure) => return Ok(Err(failure)),
        }
    }
    Ok(Ok(()))
}
impl<T, F: FnOnce(Option<&dyn Fn() -> bool>) -> Result<T> + Send> Decode<T> for F {}
/// A decoder of one document's native rows, which share the identity it is given (#1431).
trait DecodeRows<T>:
    FnOnce(Option<&dyn Fn() -> bool>, &crate::native_records::RowIdentity) -> Result<T> + Send
{
}
impl<T, F> DecodeRows<T> for F where
    F: FnOnce(Option<&dyn Fn() -> bool>, &crate::native_records::RowIdentity) -> Result<T> + Send
{
}
/// Pin a rows decoder's argument lifetimes, as [`decoder`] does.
fn rows_decoder<T, F>(decode: F) -> F
where
    F: FnOnce(Option<&dyn Fn() -> bool>, &crate::native_records::RowIdentity) -> Result<T>,
{
    decode
}
/// Pin a decoder's argument lifetime: any `progress` borrow, not one inferred.
fn decoder<T, F>(decode: F) -> F
where
    F: FnOnce(Option<&dyn Fn() -> bool>) -> Result<T>,
{
    decode
}
fn contiguous(ordinal: i64, expected: usize, what: &str) -> Result<()> {
    selected_ensure!(
        ordinal == i64::try_from(expected)?,
        "incompatible_index: {what} ordinal gap"
    );
    Ok(())
}
fn decode_signature(
    types: &mut BTreeMap<String, Vec<String>>,
    id: &str,
    present: bool,
    count: Option<i64>,
    variadic: Option<bool>,
) -> Result<Option<crate::native_records::Signature>> {
    let values = types.remove(id).unwrap_or_default();
    if !present {
        selected_ensure!(
            values.is_empty(),
            "incompatible_index: orphan native signature types"
        );
        return Ok(None);
    }
    Ok(Some(crate::native_records::Signature {
        parameter_types: values,
        type_parameter_count: usize::try_from(
            count.ok_or_else(|| SelectedIntegrity("missing native signature count".into()))?,
        )
        .map_err(|error| SelectedIntegrity(error.to_string()))?,
        variadic: variadic
            .ok_or_else(|| SelectedIntegrity("missing native signature variadic".into()))?,
    }))
}
// This reads the WHOLE selected version, checks every child, THEN filters lookup keys.
// It cannot accidentally skip bad children attached to a declaration outside a lookup filter.
pub(crate) fn read_native_declarations_v8(
    db: &Connection,
    scope: &V8NativeScope,
    lookup_key: Option<&str>,
    all_lookup_keys: bool,
) -> Result<Vec<crate::native_records::Declaration>> {
    read_native_declarations_v8_inner(db, scope, lookup_key, all_lookup_keys, None)
}

fn read_native_declarations_v8_optional(
    db: &Connection,
    scope: &V8NativeScope,
    lookup_key: Option<&str>,
    all_lookup_keys: bool,
    expired: &dyn Fn() -> bool,
) -> Result<Vec<crate::native_records::Declaration>> {
    read_native_declarations_v8_inner(db, scope, lookup_key, all_lookup_keys, Some(expired))
}

/// Read every row of one selected version; the returned decoder checks and
/// assembles them without the connection, so callers may decode in parallel.
fn fetch_native_declarations_v8(
    db: &Connection,
    scope: &V8NativeScope,
    progress: Option<&dyn Fn() -> bool>,
) -> Result<impl DecodeRows<Vec<crate::native_records::Declaration>> + use<>> {
    optional_hint_check(progress)?;
    let v = &scope.vid;
    let rows0 = db.prepare_cached("SELECT syntax_id,ordinal,type_name FROM native_version_own_signature_types WHERE vid=?1 ORDER BY syntax_id,ordinal")?
        .query_map([v],|r|Ok((stored_id_row(r,0,false)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows1 = db.prepare_cached("SELECT syntax_id,ancestor_ordinal,ordinal,type_name FROM native_version_ancestor_signature_types WHERE vid=?1 ORDER BY syntax_id,ancestor_ordinal,ordinal")?
        .query_map([v],|r|Ok((stored_id_row(r,0,false)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows2 = db.prepare_cached("SELECT syntax_id,ordinal,kind,name,sibling_ordinal,signature_present,type_parameter_count,variadic FROM native_version_declaration_ancestors WHERE vid=?1 ORDER BY syntax_id,ordinal")?
        .query_map([v],|r|Ok((stored_id_row(r,0,false)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,i64>(4)?,r.get::<_,bool>(5)?,r.get::<_,Option<i64>>(6)?,r.get::<_,Option<bool>>(7)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows3 = db.prepare_cached("SELECT syntax_id,kind,name,result_type FROM native_version_headers WHERE vid=?1 ORDER BY syntax_id")?
        .query_map([v],|r|Ok((stored_id_row(r,0,false)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows4 = db.prepare_cached("SELECT syntax_id,item_kind,ordinal,value FROM native_version_header_items WHERE vid=?1 ORDER BY syntax_id,item_kind,ordinal")?
        .query_map([v],|r|Ok((stored_id_row(r,0,false)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows5 = db.prepare_cached("SELECT syntax_id,ordinal,name,type_name,variadic FROM native_version_parameters WHERE vid=?1 ORDER BY syntax_id,ordinal")?
        .query_map([v],|r|Ok((stored_id_row(r,0,false)?,r.get::<_,i64>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,bool>(4)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows6 = db.prepare_cached("SELECT syntax_id,owner_syntax_id,kind,role,name,lookup_key,key_signature_present,key_type_parameter_count,key_variadic,key_ordinal,start_byte,end_byte,name_start,name_end FROM native_version_declarations WHERE vid=?1 ORDER BY syntax_id")?
      .query_map([v],|r|Ok((stored_id_row(r,0,false)?,optional_stored_id_row(r,1,false)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<String>>(5)?,r.get::<_,bool>(6)?,r.get::<_,Option<i64>>(7)?,r.get::<_,Option<bool>>(8)?,r.get::<_,i64>(9)?,r.get::<_,i64>(10)?,r.get::<_,i64>(11)?,r.get::<_,Option<i64>>(12)?,r.get::<_,Option<i64>>(13)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(rows_decoder(move |progress, identity| {
        use crate::native_records::{Declaration, Header, Key, Parameter, Range};
        optional_hint_check(progress)?;
        let mut own_types: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in rows0 {
            optional_hint_check(progress)?;
            let (id, ord, value) = row;
            let entry = own_types.entry(id).or_default();
            contiguous(ord, entry.len(), "own signature")?;
            entry.push(value);
        }
        let mut ancestor_types: BTreeMap<(String, i64), Vec<String>> = BTreeMap::new();
        for row in rows1 {
            optional_hint_check(progress)?;
            let (id, ancestor, ord, value) = row;
            let entry = ancestor_types.entry((id, ancestor)).or_default();
            contiguous(ord, entry.len(), "ancestor signature")?;
            entry.push(value);
        }
        type Ancestor = (
            i64,
            String,
            Option<String>,
            i64,
            bool,
            Option<i64>,
            Option<bool>,
        );
        let mut ancestors: BTreeMap<String, Vec<Ancestor>> = BTreeMap::new();
        for row in rows2 {
            optional_hint_check(progress)?;
            let (id, ord, kind, name, sibling, present, count, variadic) = row;
            let entry = ancestors.entry(id).or_default();
            contiguous(ord, entry.len(), "ancestor")?;
            entry.push((ord, kind, name, sibling, present, count, variadic));
        }
        let mut headers: BTreeMap<String, Header> = BTreeMap::new();
        for row in rows3 {
            optional_hint_check(progress)?;
            let (id, kind, name, result_type) = row;
            selected_ensure!(
                headers
                    .insert(
                        id,
                        Header {
                            kind,
                            name,
                            modifiers: vec![],
                            type_parameters: vec![],
                            parameters: vec![],
                            result_type,
                            bases: vec![]
                        }
                    )
                    .is_none(),
                "duplicate native header"
            );
        }
        // Separate ordinal spaces for each (syntax_id,item_kind); don't collapse them.
        let mut item_ordinals: BTreeMap<(String, String), usize> = BTreeMap::new();
        for row in rows4 {
            optional_hint_check(progress)?;
            let (id, kind, ordinal, value) = row;
            let n = item_ordinals.entry((id.clone(), kind.clone())).or_default();
            contiguous(ordinal, *n, "header item")?;
            *n += 1;
            let h = headers
                .get_mut(&id)
                .ok_or_else(|| SelectedIntegrity("orphan native header item".into()))?;
            match kind.as_str() {
                "modifier" => h.modifiers.push(value),
                "typeParameter" => h.type_parameters.push(value),
                "base" => h.bases.push(value),
                _ => return Err(SelectedIntegrity("unknown header item".into()).into()),
            }
        }
        let mut param_ordinals: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows5 {
            optional_hint_check(progress)?;
            let (id, ordinal, name, type_name, variadic) = row;
            let n = param_ordinals.entry(id.clone()).or_default();
            contiguous(ordinal, *n, "header parameter")?;
            *n += 1;
            headers
                .get_mut(&id)
                .ok_or_else(|| SelectedIntegrity("orphan native header parameter".into()))?
                .parameters
                .push(Parameter {
                    name,
                    type_name,
                    variadic,
                });
        }
        // One row per declaration: exact capacity, since an Architecture owner keeps these
        // rows between builds (#1313).
        let mut result = Vec::with_capacity(rows6.len());
        let mut recorded_owners: BTreeMap<String, Option<String>> = BTreeMap::new();
        for row in rows6 {
            optional_hint_check(progress)?;
            let (
                id,
                owner,
                kind,
                role,
                name,
                lookup,
                present,
                count,
                variadic,
                ordinal,
                start,
                end,
                name_start,
                name_end,
            ) = row;
            let role = crate::native_records::DeclarationRole::from_stored(&role)
                .map_err(|error| SelectedIntegrity(error.to_string()))?;
            selected_ensure!(
                recorded_owners.insert(id.clone(), owner).is_none(),
                "duplicate native declaration"
            );
            let key = Key {
                kind: kind.clone(),
                name: name.clone(),
                signature: decode_signature(&mut own_types, &id, present, count, variadic)?,
                ordinal: usize::try_from(ordinal)
                    .map_err(|error| SelectedIntegrity(error.to_string()))?,
            };
            let mut a = Vec::new();
            for (ancestor_ord, kind, name, sibling, present, count, variadic) in
                ancestors.remove(&id).unwrap_or_default()
            {
                contiguous(ancestor_ord, a.len(), "ancestor")?;
                let sig_types = ancestor_types
                    .remove(&(id.clone(), ancestor_ord))
                    .unwrap_or_default();
                if !present {
                    selected_ensure!(sig_types.is_empty(), "orphan ancestor signature types");
                }
                let signature = if present {
                    Some(crate::native_records::Signature {
                        parameter_types: sig_types,
                        type_parameter_count: usize::try_from(count.ok_or_else(|| {
                            SelectedIntegrity("missing ancestor signature count".into())
                        })?)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                        variadic: variadic.ok_or_else(|| {
                            SelectedIntegrity("missing ancestor signature variadic".into())
                        })?,
                    })
                } else {
                    None
                };
                a.push(Key {
                    kind,
                    name,
                    signature,
                    ordinal: usize::try_from(sibling)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                });
            }
            let name_range = name_start
                .zip(name_end)
                .map(|(start, end)| -> Result<Range> {
                    Ok(Range {
                        start: usize::try_from(start)
                            .map_err(|error| SelectedIntegrity(error.to_string()))?,
                        end: usize::try_from(end)
                            .map_err(|error| SelectedIntegrity(error.to_string()))?,
                    })
                })
                .transpose()?;
            selected_ensure!(
                name_start.is_some() == name_end.is_some(),
                "half native name range"
            );
            result.push(Declaration {
                role,
                syntax_id: id.clone(),
                document: identity.document.clone(),
                revision_id: identity.revision_id.clone(),
                kind,
                name,
                lookup_key: lookup,
                ancestors: a,
                key,
                range: Range {
                    start: usize::try_from(start)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                    end: usize::try_from(end)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                },
                name_range,
                header: headers
                    .remove(&id)
                    .ok_or_else(|| SelectedIntegrity("missing native header".into()))?,
                provenance_id: identity.provenance_id.clone(),
            });
        }
        selected_ensure!(
            own_types.is_empty()
                && ancestor_types.is_empty()
                && ancestors.is_empty()
                && headers.is_empty(),
            "orphan native declaration children"
        );
        // Verify stored owner_syntax_id, a column absent from the public DTO. Writer maps parent
        // from serialized ancestor prefix and final Key; compare against complete decoded tree.
        let mut by_key: BTreeMap<(String, String), String> = BTreeMap::new();
        for d in &result {
            optional_hint_check(progress)?;
            let identity = (
                serde_json::to_string(&d.ancestors)?,
                serde_json::to_string(&d.key)?,
            );
            selected_ensure!(
                by_key.insert(identity, d.syntax_id.clone()).is_none(),
                "duplicate native owner key"
            );
        }
        for d in &result {
            optional_hint_check(progress)?;
            let expected = d
                .ancestors
                .last()
                .map(|last| -> Result<String> {
                    by_key
                        .get(&(
                            serde_json::to_string(&d.ancestors[..d.ancestors.len() - 1])?,
                            serde_json::to_string(last)?,
                        ))
                        .cloned()
                        .ok_or_else(|| {
                            anyhow::Error::from(SelectedIntegrity("missing native parent".into()))
                        })
                })
                .transpose()?;
            selected_ensure!(
                recorded_owners.get(&d.syntax_id) == Some(&expected),
                "native parent differs from ancestor key"
            );
        }
        Ok(result)
    }))
}
fn read_native_declarations_v8_inner(
    db: &Connection,
    scope: &V8NativeScope,
    lookup_key: Option<&str>,
    all_lookup_keys: bool,
    progress: Option<&dyn Fn() -> bool>,
) -> Result<Vec<crate::native_records::Declaration>> {
    let mut result =
        fetch_native_declarations_v8(db, scope, progress)?(progress, &scope.row_identity())?;
    if !all_lookup_keys {
        result.retain(|d| d.lookup_key.as_deref() == lookup_key);
    }
    Ok(result)
}

pub(crate) fn read_native_coverage_v8(
    db: &Connection,
    scope: &V8NativeScope,
) -> Result<crate::native_records::Coverage> {
    use crate::native_records::Coverage;
    let (requested,selected,state,diagnostic):(bool,bool,String,Option<String>)=
        db.query_row("SELECT coverage_requested,coverage_selected,coverage_state,coverage_diagnostic FROM revision_documents WHERE revision_id=?1 AND language=?2 AND path=?3 AND vid=?4",
            params![scope.revision_key,scope.key.language,scope.key.path,scope.vid],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let (mut supported_roles, mut observed_roles) = (vec![], vec![]);
    for row in db.prepare_cached("SELECT role_kind,role,ordinal FROM native_version_coverage_roles WHERE vid=?1 ORDER BY role_kind,ordinal")?
        .query_map([&scope.vid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?)))? {
        let (kind,role,ordinal)=row?;
        let out=match kind.as_str(){"supported"=>&mut supported_roles,"observed"=>&mut observed_roles,_=>return Err(SelectedIntegrity("invalid native coverage role kind".into()).into())};
        contiguous(ordinal,out.len(),"coverage role")?;out.push(role);
    }
    Ok(Coverage {
        producer_id: scope.producer_id.clone(),
        language: scope.key.language.clone(),
        source_set_id: scope.key.source_set_id.clone(),
        document_path: scope.key.path.clone(),
        revision_id: scope.native_revision_id.clone(),
        requested,
        selected,
        state,
        supported_roles,
        observed_roles,
        diagnostic,
    })
}
// Reads all version rows, verifies all child edges, then selects the requested owner.
pub(crate) fn read_native_calls_v8(
    db: &Connection,
    scope: &V8NativeScope,
    owner: Option<&str>,
) -> Result<Vec<crate::native_records::Call>> {
    read_native_calls_v8_inner(db, scope, owner, None)
}
/// Read every row of one selected version; the returned decoder checks and
/// assembles them without the connection, so callers may decode in parallel.
fn fetch_native_calls_v8(
    db: &Connection,
    scope: &V8NativeScope,
    progress: Option<&dyn Fn() -> bool>,
) -> Result<impl DecodeRows<Vec<crate::native_records::Call>> + use<>> {
    optional_hint_check(progress)?;
    let version = &scope.vid;
    let rows0 = db
        .prepare_cached("SELECT syntax_id FROM native_version_declarations WHERE vid=?1")?
        .query_map([version], |r| stored_id_row(r, 0, false))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows1 = db
        .prepare_cached(
            "SELECT id,owner_syntax_id FROM native_version_control_regions WHERE vid=?1",
        )?
        .query_map([version], |r| {
            Ok((stored_id_row(r, 0, true)?, stored_id_row(r, 1, false)?))
        })?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows2 = db.prepare_cached("SELECT id,owner_syntax_id,ordinal,start_byte,end_byte,callee_start,callee_end,spelling,language,callee_lookup_key FROM native_version_calls WHERE vid=?1 ORDER BY owner_syntax_id,ordinal")?
        .query_map([version],|r|Ok((stored_id_row(r,0,true)?,stored_id_row(r,1,false)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,r.get::<_,Option<i64>>(5)?,r.get::<_,Option<i64>>(6)?,r.get::<_,Option<String>>(7)?,r.get::<_,String>(8)?,r.get::<_,Option<String>>(9)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows3 = db.prepare_cached("SELECT call_id,region_id,ordinal FROM native_version_call_regions WHERE vid=?1 ORDER BY call_id,ordinal")?
        .query_map([version],|r|Ok((stored_id_row(r,0,true)?,stored_id_row(r,1,true)?,r.get::<_,i64>(2)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(rows_decoder(move |progress, identity| {
        optional_hint_check(progress)?;
        use crate::native_records::{Call, Range};
        let mut known = BTreeSet::new();
        for row in rows0 {
            optional_hint_check(progress)?;
            known.insert(row);
        }
        let mut region_owner = BTreeMap::new();
        for row in rows1 {
            optional_hint_check(progress)?;
            let (id, owner) = row;
            region_owner.insert(id, owner);
        }
        // One row per call: exact capacity, as for declarations (#1313).
        let mut calls: Vec<Call> = Vec::with_capacity(rows2.len());
        let mut indexes: BTreeMap<String, usize> = BTreeMap::new();
        let mut ordinals: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows2 {
            optional_hint_check(progress)?;
            let (
                id,
                call_owner,
                ordinal,
                start,
                end,
                callee_start,
                callee_end,
                spelling,
                language,
                callee_lookup_key,
            ) = row;
            selected_ensure!(
                language == identity.document.language,
                "native call document mismatch"
            );
            selected_ensure!(
                callee_lookup_key.is_none() || callee_start.is_some() && spelling.is_some(),
                "invalid native call lookup key"
            );
            selected_ensure!(known.contains(&call_owner), "orphan native call owner");
            let n = ordinals.entry(call_owner.clone()).or_default();
            contiguous(ordinal, *n, "call")?;
            *n += 1;
            selected_ensure!(
                callee_start.is_some() == callee_end.is_some(),
                "half callee range"
            );
            let callee_range = callee_start
                .zip(callee_end)
                .map(|(start, end)| -> Result<Range> {
                    Ok(Range {
                        start: usize::try_from(start)
                            .map_err(|error| SelectedIntegrity(error.to_string()))?,
                        end: usize::try_from(end)
                            .map_err(|error| SelectedIntegrity(error.to_string()))?,
                    })
                })
                .transpose()?;
            selected_ensure!(
                indexes.insert(id.clone(), calls.len()).is_none(),
                "duplicate native call ID"
            );
            calls.push(Call {
                id,
                owner_syntax_id: call_owner,
                ordinal: usize::try_from(ordinal)
                    .map_err(|error| SelectedIntegrity(error.to_string()))?,
                document: identity.document.clone(),
                revision_id: identity.revision_id.clone(),
                range: Range {
                    start: usize::try_from(start)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                    end: usize::try_from(end)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                },
                callee_range,
                spelling,
                region_ids: vec![],
                provenance_id: identity.provenance_id.clone(),
            });
        }
        for row in rows3 {
            optional_hint_check(progress)?;
            let (call_id, region_id, ordinal) = row;
            let call = &mut calls[*indexes
                .get(&call_id)
                .ok_or_else(|| SelectedIntegrity("orphan native call region".into()))?];
            selected_ensure!(
                region_owner.get(&region_id) == Some(&call.owner_syntax_id),
                "cross-owner native call region"
            );
            contiguous(ordinal, call.region_ids.len(), "call region")?;
            call.region_ids.push(region_id);
        }
        Ok(calls)
    }))
}
fn read_native_calls_v8_inner(
    db: &Connection,
    scope: &V8NativeScope,
    owner: Option<&str>,
    progress: Option<&dyn Fn() -> bool>,
) -> Result<Vec<crate::native_records::Call>> {
    let calls = fetch_native_calls_v8(db, scope, progress)?(progress, &scope.row_identity())?;
    if owner.is_none() {
        optional_hint_check(progress)?;
        return Ok(calls);
    }
    let mut selected = Vec::new();
    for call in calls {
        optional_hint_check(progress)?;
        if owner.is_some_and(|id| call.owner_syntax_id == id) {
            selected.push(call);
        }
    }
    Ok(selected)
}
fn read_native_control_regions_v8(
    db: &Connection,
    scope: &V8NativeScope,
    owner: Option<&str>,
) -> Result<Vec<crate::native_records::ControlRegion>> {
    read_native_control_regions_v8_inner(db, scope, owner, None)
}
/// Read every row of one selected version; the returned decoder checks and
/// assembles them without the connection, so callers may decode in parallel.
fn fetch_native_control_regions_v8(
    db: &Connection,
    scope: &V8NativeScope,
    progress: Option<&dyn Fn() -> bool>,
) -> Result<impl DecodeRows<Vec<crate::native_records::ControlRegion>> + use<>> {
    optional_hint_check(progress)?;
    let rows0 = db
        .prepare_cached("SELECT syntax_id FROM native_version_declarations WHERE vid=?1")?
        .query_map([&scope.vid], |r| stored_id_row(r, 0, false))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    let rows1 = db.prepare_cached("SELECT id,owner_syntax_id,ordinal,kind,start_byte,end_byte,parent_id,arm FROM native_version_control_regions WHERE vid=?1 ORDER BY owner_syntax_id,ordinal")?
        .query_map([&scope.vid],|r|Ok((stored_id_row(r,0,true)?,stored_id_row(r,1,false)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?,r.get::<_,i64>(4)?,r.get::<_,i64>(5)?,optional_stored_id_row(r,6,true)?,r.get::<_,Option<String>>(7)?)))?
        .map(|row| -> Result<_> {
            optional_hint_check(progress)?;
            Ok(row?)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(rows_decoder(move |progress, identity| {
        optional_hint_check(progress)?;
        use crate::native_records::{ControlRegion, Range};
        let mut known = BTreeSet::new();
        for row in rows0 {
            optional_hint_check(progress)?;
            known.insert(row);
        }
        // One row per region: exact capacity, as for declarations (#1313).
        let mut regions = Vec::<ControlRegion>::with_capacity(rows1.len());
        let mut indexes = BTreeMap::<String, usize>::new();
        let mut ordinals = BTreeMap::<String, usize>::new();
        for row in rows1 {
            optional_hint_check(progress)?;
            let (id, region_owner, ordinal, kind, start, end, parent_id, arm) = row;
            selected_ensure!(known.contains(&region_owner), "orphan native region owner");
            let n = ordinals.entry(region_owner.clone()).or_default();
            contiguous(ordinal, *n, "region")?;
            *n += 1;
            selected_ensure!(
                indexes.insert(id.clone(), regions.len()).is_none(),
                "duplicate native region ID"
            );
            regions.push(ControlRegion {
                id,
                owner_syntax_id: region_owner,
                ordinal: usize::try_from(ordinal)
                    .map_err(|error| SelectedIntegrity(error.to_string()))?,
                document: identity.document.clone(),
                revision_id: identity.revision_id.clone(),
                kind,
                range: Range {
                    start: usize::try_from(start)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                    end: usize::try_from(end)
                        .map_err(|error| SelectedIntegrity(error.to_string()))?,
                },
                parent_id,
                arm,
                provenance_id: identity.provenance_id.clone(),
            });
        }
        for region in &regions {
            optional_hint_check(progress)?;
            if let Some(parent_id) = &region.parent_id {
                let parent = &regions[*indexes
                    .get(parent_id)
                    .ok_or_else(|| SelectedIntegrity("missing native parent region".into()))?];
                selected_ensure!(
                    region.owner_syntax_id == parent.owner_syntax_id
                        && parent.range.start <= region.range.start
                        && region.range.end <= parent.range.end,
                    "invalid native parent region"
                );
            }
        }
        Ok(regions)
    }))
}
fn read_native_control_regions_v8_inner(
    db: &Connection,
    scope: &V8NativeScope,
    owner: Option<&str>,
    progress: Option<&dyn Fn() -> bool>,
) -> Result<Vec<crate::native_records::ControlRegion>> {
    let regions =
        fetch_native_control_regions_v8(db, scope, progress)?(progress, &scope.row_identity())?;
    if owner.is_none() {
        optional_hint_check(progress)?;
        return Ok(regions);
    }
    let mut selected = Vec::new();
    for region in regions {
        optional_hint_check(progress)?;
        if owner.is_some_and(|id| region.owner_syntax_id == id) {
            selected.push(region);
        }
    }
    Ok(selected)
}

fn read_native_references(
    db: &Connection,
    scope: &V8NativeScope,
    owner: Option<&str>,
) -> Result<Vec<crate::native_records::Reference>> {
    use crate::native_records::{Range, Reference};
    let mut known = BTreeSet::new();
    for row in db
        .prepare("SELECT syntax_id FROM native_version_declarations WHERE vid=?1")?
        .query_map([scope.vid], |r| stored_id_row(r, 0, false))?
    {
        known.insert(row?);
    }
    let mut references = vec![];
    let mut ordinals = BTreeMap::<String, usize>::new();
    // One document's references share one identity: digest the proof once, not per row.
    let identity = scope.row_identity();
    for row in db.prepare("SELECT id,owner_syntax_id,ordinal,start_byte,end_byte,spelling,COALESCE(lookup_key,spelling) FROM native_version_references WHERE vid=?1 ORDER BY owner_syntax_id,ordinal")?
        .query_map([scope.vid], |r| Ok((stored_id_row(r, 0, true)?, stored_id_row(r, 1, false)?,
            r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)))? {
        let (id, reference_owner, ordinal, start, end, spelling, lookup_key) = row?;
        selected_ensure!(known.contains(&reference_owner), "orphan native reference owner");
        selected_ensure!(start >= 0 && end > start, "invalid native reference range");
        let n = ordinals.entry(reference_owner.clone()).or_default();
        contiguous(ordinal, *n, "reference")?;
        *n += 1;
        references.push(Reference {
            id, owner_syntax_id: reference_owner, ordinal: ordinal as usize,
            document: identity.document.clone(), revision_id: identity.revision_id.clone(),
            range: Range { start: start as usize, end: end as usize }, spelling, lookup_key,
            provenance_id: identity.provenance_id.clone(),
        });
    }
    if let Some(owner) = owner {
        references.retain(|reference| reference.owner_syntax_id == owner);
    }
    Ok(references)
}

fn read_native_capability_report(
    db: &Connection,
    scope: &V8NativeScope,
) -> Result<crate::native_records::CapabilityReport> {
    use crate::native_records::{
        CapabilityReport, MeasurementGap, MeasurementKind, MeasurementSupport, Range,
    };
    let mut families = vec![];
    let mut kinds = BTreeMap::new();
    for row in db.prepare("SELECT kind,available,diagnostic,ordinal FROM native_version_capability_families WHERE vid=?1 ORDER BY ordinal")?
        .query_map([scope.vid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?)))? {
        let (kind, available, diagnostic, ordinal) = row?;
        let decoded: MeasurementKind = serde_json::from_value(serde_json::Value::String(kind.clone()))
            .context(SelectedIntegrity("invalid native capability kind".into()))?;
        selected_ensure!(matches!(available, 0 | 1) &&
            (if available == 1 { diagnostic.is_none() } else { diagnostic.as_ref().is_some_and(|d| !d.is_empty()) }),
            "invalid native capability availability");
        contiguous(ordinal, families.len(), "capability family")?;
        selected_ensure!(kinds.insert(kind, families.len()).is_none(), "duplicate native capability family");
        families.push(MeasurementSupport { kind: decoded, available: available == 1, diagnostic, gaps: vec![] });
    }
    selected_ensure!(families.len() == 4, "incomplete native capability report");
    for row in db.prepare("SELECT kind,ordinal,start_byte,end_byte,diagnostic FROM native_version_capability_gaps WHERE vid=?1 ORDER BY kind,ordinal")?
        .query_map([scope.vid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?)))? {
        let (kind, ordinal, start, end, diagnostic) = row?;
        let family = &mut families[*kinds.get(&kind).ok_or_else(|| SelectedIntegrity("orphan native capability gap".into()))?];
        contiguous(ordinal, family.gaps.len(), "capability gap")?;
        selected_ensure!(family.available && start >= 0 && end > start && !diagnostic.is_empty(), "invalid native capability gap");
        family.gaps.push(MeasurementGap { range: Range { start: start as usize, end: end as usize }, diagnostic });
    }
    let mut macro_expansions = vec![];
    for row in db.prepare("SELECT ordinal,start_byte,end_byte FROM native_version_macro_expansions WHERE vid=?1 ORDER BY ordinal")?
        .query_map([scope.vid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))? {
        let (ordinal, start, end) = row?;
        contiguous(ordinal, macro_expansions.len(), "macro expansion")?;
        selected_ensure!(start >= 0 && end > start, "invalid native macro expansion");
        macro_expansions.push(Range { start: start as usize, end: end as usize });
    }
    Ok(CapabilityReport {
        document: scope.key.clone(),
        revision_id: scope.native_revision_id.clone(),
        families,
        macro_expansions,
    })
}

impl Store {
    /// Wake `waker` after every enqueue COMMIT on this checkout's queue, by any
    /// Store instance in this process. Held weakly: dropping it unregisters.
    pub fn register_queue_waker(&self, waker: &Arc<dyn Fn() + Send + Sync>) {
        self.publication_gate
            .queue_wakers
            .lock()
            .unwrap()
            .push(Arc::downgrade(waker));
    }

    pub(crate) fn wake_queue_workers(&self) {
        self.publication_gate.wake_queue();
    }

    /// Retirement's linearization point: mark this queue's runtime closing,
    /// only if no enqueue is in flight (one atomic step).
    pub(crate) fn try_begin_closing(&self) -> bool {
        self.publication_gate
            .enqueue_word
            .compare_exchange(
                0,
                CLOSING,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
    }

    /// The closing runtime has retired; a fresh one may activate.
    pub(crate) fn end_closing(&self) {
        self.publication_gate
            .enqueue_word
            .fetch_and(!CLOSING, std::sync::atomic::Ordering::AcqRel);
    }

    /// Count an enqueue as in flight until the returned guard drops.
    pub(crate) fn enqueue_in_flight(&self) -> EnqueueInFlight {
        self.publication_gate
            .enqueue_word
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        EnqueueInFlight(Arc::clone(&self.publication_gate))
    }

    /// Pause the next enqueue on this queue after its COMMIT, before its wake.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_after_enqueue_commit_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        *self
            .publication_gate
            .test_after_enqueue_commit
            .lock()
            .unwrap() = Some(Box::new(hook));
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn run_after_enqueue_commit_hook(&self) {
        let hook = self
            .publication_gate
            .test_after_enqueue_commit
            .lock()
            .unwrap()
            .take();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Signal waiters after a confirmed terminal request COMMIT.
    pub(crate) fn notify_terminal_waiters(&self) {
        self.publication_gate.notify_terminal();
        crate::diagnostic_markers::diagnostic_marker(
            "-",
            "terminal_notify",
            &format!("generation={}", self.terminal_generation()),
        );
    }

    /// The terminal/queue-loss wake generation to record before re-reading a row.
    pub fn terminal_generation(&self) -> u64 {
        *self.publication_gate.terminal_commits.lock().unwrap()
    }

    /// Block until a terminal or queue-loss wake after `seen`; then re-read the row.
    pub fn wait_terminal_change(&self, seen: u64) {
        let gate = &self.publication_gate;
        let commits = gate.terminal_commits.lock().unwrap();
        #[cfg(feature = "test-support")]
        gate.test_before_terminal_wait.run();
        drop(
            gate.terminal_changed
                .wait_while(commits, |current| *current == seen)
                .unwrap(),
        );
    }

    /// The waiting count is registered before waiting, giving new publications
    /// priority over the next maintenance unit. The permit is owned across ACK.
    pub fn enter_publication(
        &self,
        cancel: &CancelFlag,
        max_wait: Duration,
    ) -> Result<PublishPermit> {
        let started = Instant::now();
        let deadline = started + max_wait;
        let gate = &self.publication_gate;
        let mut state = gate.state.lock().unwrap();
        let mut wait_reason = PublicationWaitReason::None;
        state.waiting += 1;
        gate.publish_waiting(&state);
        loop {
            if cancel.load(Ordering::Acquire) {
                state.waiting -= 1;
                gate.publish_waiting(&state);
                gate.changed.notify_all();
                anyhow::bail!("index publication cancelled");
            }
            if !state.active {
                state.waiting -= 1;
                gate.publish_waiting(&state);
                state.active = true;
                state.maintenance = false;
                return Ok(PublishPermit {
                    gate: Arc::clone(gate),
                    waited_for: started.elapsed(),
                    wait_reason,
                });
            }
            if wait_reason == PublicationWaitReason::None {
                wait_reason = if state.maintenance {
                    PublicationWaitReason::Maintenance
                } else {
                    PublicationWaitReason::Publisher
                };
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                state.waiting -= 1;
                gate.publish_waiting(&state);
                gate.changed.notify_all();
                return Err(SqliteContention(()).into());
            }
            // Woken when a permit is released (#138 item 14); no caller cancels
            // a gate wait from outside, so cancellation is checked per wake.
            state = gate.changed.wait_timeout(state, remaining).unwrap().0;
        }
    }

    pub fn maintenance_try_enter(&self) -> Option<MaintenancePermit> {
        let gate = &self.publication_gate;
        // An O(1) section: wait for the lock rather than reading a briefly
        // held one as busy (#138 item 13).
        let mut state = gate.state.lock().unwrap();
        if state.active || state.waiting != 0 {
            return None;
        }
        state.active = true;
        state.maintenance = true;
        Some(MaintenancePermit {
            gate: Arc::clone(gate),
        })
    }

    fn maintenance_priority(
        &self,
        permit: &MaintenancePermit,
        probe: &QueueProbeAdmission,
        priority: &mut impl FnMut() -> bool,
    ) -> bool {
        let waiting = self.publication_gate.state.lock().unwrap().waiting;
        Arc::ptr_eq(&self.publication_gate, &permit.gate)
            && waiting == 0
            && probe.check() == MaintenanceQueueState::Clear
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(priority)).unwrap_or(false)
    }
    pub fn open(
        roots: topology::TopologyRoots,
        identity: topology::WorkspaceIdentity,
    ) -> Result<Self> {
        Self::open_with_stage_hook(roots, identity, |_| Ok(()))
    }
    fn open_with_stage_hook(
        roots: topology::TopologyRoots,
        identity: topology::WorkspaceIdentity,
        before_publish: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Self> {
        identity.verify()?;
        // Activation alone provisions the directory and its sibling use lock.
        // Release SH before recovery may need EX admission.
        drop(roots.index_use(&identity)?);
        let store = Self::unopened(roots, identity)?;
        if !index_path_present(&store.roots.index_db(&store.identity))? {
            let leader = store.roots.writer(store.identity.clone())?;
            let initialized = store.initialize(&leader, before_publish);
            drop(leader);
            if let Some(stage) = store.aborted_staged_index.lock().unwrap().take()
                && let Err(cleanup) = store.cleanup_failed_staged_index(stage, None)
            {
                return Err(match initialized {
                    Err(original) => {
                        cleanup.context(format!("{original}: failed stage cleanup refused"))
                    }
                    Ok(()) => cleanup,
                });
            }
            initialized?;
        }
        let admit = || -> Result<()> {
            let mut db = store.cache()?;
            let tx = storage_result(db.transaction())?;
            let _ = store.recovery_baseline_full(&tx)?;
            Ok(())
        };
        // Recover a killed publication's hot journal before the first admission:
        // a torn page-1 header must be restored by rollback, never classified
        // as corruption by the header check that admission runs first.
        if hot_index_journal_present(&store.roots.index_db(&store.identity))? {
            store.recover_hot_index_journal()?;
        }
        // Best effort: contention or an I/O error leaves the residue for a later
        // activation, and never stops this one.
        let _ = store.remove_dead_index_stages();
        let admission = match admit() {
            // A daemon killed mid-COMMIT leaves a hot journal that a read-only
            // connection cannot roll back. Recover it, then admit normally.
            Err(error) if error.to_string() == HOT_INDEX_JOURNAL => {
                store.recover_hot_index_journal()?;
                admit()
            }
            other => other,
        };
        match admission {
            Ok(()) => Ok(store),
            Err(error) if recovery_class(&error) == RecoveryClass::RecreatePending => {
                if let Some(obsolete) = error.downcast_ref::<ObsoleteIndexFormat>() {
                    *store.obsolete_format_marker.lock().unwrap() = Some(obsolete.clone());
                }
                store.mark_recovery(RecoveryDisposition::RecreatePending);
                Ok(store)
            }
            Err(error) if recovery_class(&error) == RecoveryClass::Rebuild => {
                if let Some(obsolete) = error.downcast_ref::<ObsoleteIndexFormat>() {
                    *store.obsolete_format_marker.lock().unwrap() = Some(obsolete.clone());
                }
                store.note_index_failure(&error);
                Ok(store)
            }
            Err(error) if error.to_string() == "root_changed: index root identity mismatch" => {
                store.mark_recovery(RecoveryDisposition::RootReplaced);
                Ok(store)
            }
            Err(error) => Err(error),
        }
    }
    fn unopened(
        roots: topology::TopologyRoots,
        identity: topology::WorkspaceIdentity,
    ) -> Result<Self> {
        Ok(Self {
            workspace_root: identity
                .root
                .to_str()
                .context("workspace path is not UTF-8")?
                .to_owned(),
            publication_gate: publication_gate(format!(
                "{}:{}:{}",
                identity.root.display(),
                identity.device,
                identity.inode
            )),
            roots,
            identity: Arc::new(identity),
            maintenance_busy_attempts: Arc::new(AtomicU64::new(0)),
            #[cfg(feature = "test-support")]
            mcp_read_busy_attempts: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            recovery_required: Arc::new(AtomicBool::new(false)),
            recovery_disposition: Arc::new(AtomicU8::new(RecoveryDisposition::Ready as u8)),
            obsolete_format_marker: Arc::new(Mutex::new(None)),
            pending_request_completion: Arc::new(Mutex::new(None)),
            request_file_witness: Arc::new(Mutex::new(None)),
            aborted_staged_index: Arc::new(Mutex::new(None)),
            writer_counters: Arc::new(Mutex::new(None)),
            reconciled_writer: Arc::new(Mutex::new(None)),
            metrics_memo: Arc::new(Mutex::new(crate::metrics_records::MetricsMemo::new(
                64 * 1024 * 1024,
            ))),
            admitted: None,
            published_admission: Arc::default(),
            retention_clock: Arc::new(Mutex::new(RetentionClock {
                origin_wall: publication_second()?,
                origin_mono: 0,
                started: Instant::now(),
                injected: None,
            })),
            #[cfg(feature = "test-support")]
            test_after_claim_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_before_request_terminal_commit_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_before_evidence_snapshot_hook: Arc::new(TestOneShotHook::default()),
            maintenance_before_writer_hook: Arc::new(TestOneShotHook::default()),
            maintenance_after_first_delete_hook: Arc::new(TestOneShotHook::default()),
            maintenance_unit_budget_us: Arc::new(AtomicU64::new(
                MAINTENANCE_UNIT_BUDGET.as_micros() as u64,
            )),
            publication_before_commit_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(feature = "test-support")]
            #[cfg(feature = "test-support")]
            semantic_publication_observer: Arc::default(),
            #[cfg(feature = "test-support")]
            batch_prewrite_hook: Arc::default(),
            #[cfg(feature = "test-support")]
            prewrite_chunk_rows: Arc::default(),
            #[cfg(feature = "test-support")]
            payload_reuse_disabled: Arc::default(),
            #[cfg(feature = "test-support")]
            payload_join_inputs: Arc::default(),
            #[cfg(feature = "test-support")]
            semantic_test_hooks: Arc::new(Mutex::new(SemanticTestHooks::from_env())),
            #[cfg(test)]
            test_stream_before_preflight_hook: Arc::new(Mutex::new(None)),
            publication_cache_kib: Arc::new(std::sync::atomic::AtomicI64::new(
                PUBLICATION_CACHE_KIB,
            )),
            semantic_reads: Arc::default(),
            writer_before_metadata_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_queue_before_shared_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_metrics_document_hook: Arc::new(Mutex::new(None)),
            #[cfg(feature = "test-support")]
            test_queue_after_root_verify_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_queue_select_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_native_spool_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(any(test, feature = "test-support"))]
            test_queue_terminal_notify: Arc::new(Mutex::new(None)),
            #[cfg(feature = "test-support")]
            test_ambiguous_completion_once: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            test_exclusive_recovery_hook: Arc::new(TestOneShotHook::default()),
            #[cfg(test)]
            test_queue_finish_failures: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(test)]
            test_queue_post_commit_failures: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(test)]
            test_publish_commit_busy_once: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            test_publish_commit_typed_busy_once: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            test_publish_post_commit_busy_once: Arc::new(AtomicBool::new(false)),
        })
    }
    /// Read only bounded index identity metadata for browser discovery. This
    /// existing-only probe shares the process-wide SQLite witness with readers
    /// and writers. It does not run recovery or inspect evidence rows.
    pub fn browser_index_root_existing(
        roots: &topology::TopologyRoots,
        key: &str,
    ) -> std::result::Result<String, &'static str> {
        use sha2::Digest;
        if key.len() != 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("unavailable");
        }
        let parent = roots.cache.join("indexes");
        let directory = parent.join(key);
        for path in [&roots.cache, &parent, &directory] {
            match std::fs::symlink_metadata(path) {
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
                _ => return Err("unavailable"),
            }
        }
        let lock = parent.join(format!("{key}.lock"));
        let _use_guard = topology::UseGuard::acquire_existing_readonly(&lock).map_err(|error| {
            if error.is::<topology::StorageBusy>() {
                "storage_busy"
            } else {
                "unavailable"
            }
        })?;
        let index = directory.join("index.db");
        let observed = (|| -> std::result::Result<String, &'static str> {
            for suffix in ["-wal", "-shm", "-journal"] {
                let sidecar = directory.join(format!("index.db{suffix}"));
                match std::fs::symlink_metadata(sidecar) {
                    Ok(_) => return Err("storage_busy"),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err("unavailable"),
                }
            }
            // Both the header witness and SQLite descriptor remain registered for
            // this inode throughout the read, including concurrent active Stores.
            let db = open_index_marker_probe(&index, false, Duration::from_millis(20)).map_err(
                |error| {
                    if error.is::<topology::StorageBusy>()
                        || error.to_string().starts_with("storage_busy")
                    {
                        "storage_busy"
                    } else if error.to_string().starts_with("incompatible_index")
                        || error.is::<ExceptionalIndexFormat>()
                    {
                        "corrupt"
                    } else {
                        "unavailable"
                    }
                },
            )?;
            let marker = read_index_format_marker(&db).map_err(|error| {
                if error.is::<topology::StorageBusy>() {
                    "storage_busy"
                } else {
                    "corrupt"
                }
            })?;
            let version: u32 =
                storage_result(db.pragma_query_value(None, "user_version", |row| row.get(0)))
                    .map_err(|error| {
                        if error.is::<topology::StorageBusy>() {
                            "storage_busy"
                        } else {
                            "unavailable"
                        }
                    })?;
            if version == 0
                || version > DATABASE_SCHEMA_VERSION
                || marker.schema_version > i64::from(DATABASE_SCHEMA_VERSION)
            {
                return Err("corrupt");
            }
            let (length, spelling): (i64, Option<String>) = storage_result(db.query_row(
            "SELECT length(CAST(root_spelling AS BLOB)), CASE WHEN length(CAST(root_spelling AS BLOB))<=8192 THEN root_spelling END FROM index_metadata WHERE singleton=1 LIMIT 2",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        )).map_err(|error| if error.is::<topology::StorageBusy>() { "storage_busy" } else { "corrupt" })?;
            if !(1..=8192).contains(&length) {
                return Err("corrupt");
            }
            let spelling = spelling.ok_or("corrupt")?;
            if !Path::new(&spelling).is_absolute()
                || hex::encode(sha2::Sha256::digest(spelling.as_bytes())) != key
            {
                return Err("corrupt");
            }
            Ok(spelling)
        })();
        drop(_use_guard);
        // An active checkout holds SH on the use lock between its SQLite
        // operations. Only an idle EX proof permits dropping its retained fd;
        // a concurrent active Store or live connection keeps its own witness.
        if let Ok(_exclusive) = topology::UseGuard::acquire_existing_readonly_exclusive(&lock) {
            drop(SqliteWitnessRetirement(vec![index]));
        }
        observed
    }

    /// Observe only an already-published index. In particular, this path may
    /// not create HOME/cache, a Git identity marker, an index or a use lock.
    pub fn status_existing_readonly(
        roots: topology::TopologyRoots,
        identity: topology::WorkspaceIdentity,
    ) -> Result<IndexStatus> {
        let identity = identity.attach_existing_marker_readonly()?;
        roots.reject_root_overlap(&identity)?;
        let index = roots.index_db(&identity);
        ensure!(
            index_path_present(&index)?,
            "index_not_ready: no published index"
        );
        let store = Self::unopened(roots, identity)?;
        let guard = store.roots.index_use_existing_readonly(&store.identity)?;
        let observed = (|| {
            // Even a read-only SQLite open can try to recover a hot journal or
            // create WAL shared-memory sidecars. Status explicitly reports busy
            // instead of recovering, creating sidecars or ignoring live WAL.
            for suffix in ["-wal", "-shm", "-journal"] {
                let sidecar = index.with_file_name(format!(
                    "{}{}",
                    index
                        .file_name()
                        .context("index filename missing")?
                        .to_string_lossy(),
                    suffix
                ));
                match std::fs::symlink_metadata(sidecar) {
                    Ok(_) => anyhow::bail!("storage_busy: index journal sidecar present"),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let db = open_index(&index, false).map_err(|error| {
                if error.is::<ObsoleteIndexFormat>() {
                    topology::IndexNotReady::new("index upgrade requires reconciliation").into()
                } else if recovery_class(&error) == RecoveryClass::RecreatePending {
                    anyhow::anyhow!(
                        "recovery_required: exceptional index format; run explicit trellis index"
                    )
                } else {
                    error
                }
            })?;
            // Status does not replay saved options, but malformed/relative saved
            // inputs must still refuse rather than look like a healthy publication.
            let (revision, raw_options): (i64, Option<String>) = db.query_row(
                "SELECT index_revision,reconcile_options FROM index_metadata WHERE singleton=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            ensure!(revision > 0, "index_not_ready: no published revision");
            let raw_options =
                raw_options.context("incompatible_index: missing reconcile options")?;
            let options: crate::model::ReconcileOptions = serde_json::from_str(&raw_options)
                .context(SelectedIntegrity(
                    "incompatible_index: stored JSON decode failed".into(),
                ))
                .context("incompatible_index: invalid reconcile options")?;
            ensure!(
                json(&options)? == raw_options && options.version == 2,
                "incompatible_index: unsupported reconcile options"
            );
            let status = store.read_status(&db).map_err(|error| {
                if error.is::<NativeProducerIncompatible>() {
                    topology::IndexNotReady::new("native producer upgrade requires reconciliation")
                        .into()
                } else {
                    error
                }
            })?;
            store.identity.verify_readonly()?;
            guard.verify()?;
            Ok(status)
        })();
        drop(guard);
        let lock = store
            .roots
            .cache
            .join("indexes")
            .join(format!("{}.lock", store.identity.root_key));
        if let Ok(_exclusive) = topology::UseGuard::acquire_existing_readonly_exclusive(&lock) {
            drop(SqliteWitnessRetirement(vec![index]));
        }
        observed
    }
    /// Isolated roots for integration fixtures; production startup calls `open` with ProjectDirs.
    #[cfg(test)]
    pub(crate) fn fail_next_live_publish_commit_busy(&self) {
        assert!(
            !self
                .test_publish_commit_typed_busy_once
                .load(Ordering::Acquire),
            "only one live pre-commit BUSY fixture may be armed"
        );
        self.test_publish_commit_busy_once
            .store(true, Ordering::Release);
    }
    /// Direct typed BUSY at the same live pre-COMMIT point. Do not arm this
    /// alongside the legacy plain-string fixture in one Store.
    #[cfg(test)]
    pub(crate) fn fail_next_live_publish_commit_typed_busy(&self) {
        assert!(
            !self.test_publish_commit_busy_once.load(Ordering::Acquire)
                && !self
                    .test_publish_commit_typed_busy_once
                    .load(Ordering::Acquire),
            "only one live pre-commit BUSY fixture may be armed"
        );
        self.test_publish_commit_typed_busy_once
            .store(true, Ordering::Release);
    }
    #[cfg(test)]
    pub(crate) fn fail_next_live_publish_post_commit_busy(&self) {
        self.test_publish_post_commit_busy_once
            .store(true, Ordering::Release);
    }
    pub fn open_for_tests(state: &Path, workspace: &Path) -> Result<Self> {
        let identity = topology::WorkspaceIdentity::discover(Some(workspace), workspace)?;
        let roots =
            topology::TopologyRoots::isolated_for_tests(state.join("cache"), state.join("data"));
        Self::open(roots, identity)
    }
    /// Fixture barrier after building a staged index, before its validation and publication.
    pub fn open_for_tests_with_index_stage_hook(
        state: &Path,
        workspace: &Path,
        before_publish: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Self> {
        let identity = topology::WorkspaceIdentity::discover(Some(workspace), workspace)?;
        let roots =
            topology::TopologyRoots::isolated_for_tests(state.join("cache"), state.join("data"));
        Self::open_with_stage_hook(roots, identity, before_publish)
    }
    /// Build a private schema-10 bootstrap only; the caller must validate and publish it.
    /// The returned guard unlinks only its own stage inode if it is not published.
    fn cleanup_failed_staged_index(
        &self,
        staged: StagedIndex,
        exclusive_leader: Option<&topology::WriterGuard>,
    ) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            !staged.published,
            "unsafe_index: cannot discard published stage"
        );
        let path = staged.path.clone();
        let metadata = staged.file.metadata()?;
        let inode = (metadata.dev(), metadata.ino());
        let use_path = self.roots.index_use_lock(&self.identity);
        // Never unlink until exclusive admission; inability to prove this
        // leaves a named temporary file rather than leaked deleted-file space.
        let acquired = if exclusive_leader.is_none() {
            Some(self.index_use_exclusive()?)
        } else {
            None
        };
        let guard = match exclusive_leader {
            Some(leader) => leader.exclusive_use_guard(&use_path)?,
            None => acquired.as_ref().expect("verified exclusive guard"),
        };
        match std::fs::symlink_metadata(&path) {
            Ok(named) if (named.dev(), named.ino()) == inode => staged.verify_path()?,
            Ok(_) => return Err(ForeignStagedIndex.into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ensure!(
                metadata.nlink() == 0,
                "unsafe_index: failed stage inode location not proved"
            ),
            Err(error) => return Err(error.into()),
        }
        {
            let registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                registry
                    .live
                    .get(&(path.clone(), inode.0, inode.1))
                    .copied()
                    .unwrap_or(0)
                    == 0,
                "storage_busy: failed stage still has live SQLite connections"
            );
            let files = registry
                .by_path
                .get(&path)
                .context("unsafe_index: failed stage witness missing")?;
            ensure!(
                files.len() == 1 && Arc::strong_count(&staged.file) == 2,
                "storage_busy: failed stage witness still borrowed"
            );
            match std::fs::symlink_metadata(&path) {
                Ok(named) if (named.dev(), named.ino()) == inode => {
                    std::fs::remove_file(&path)?;
                }
                Ok(_) => return Err(ForeignStagedIndex.into()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        drop(staged); // release only the stage's Arc, never a live SQLite fd
        release_deleted_sqlite_witness_kind(&path, inode, guard, true)
    }
    fn create_staged_index(
        &self,
        leader: &topology::WriterGuard,
        under_exclusive: bool,
    ) -> Result<StagedIndex> {
        use rusqlite::OpenFlags;
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        let path = self.roots.index_db(&self.identity);
        let staged_path = path.with_file_name(format!("index.db.tmp-{}", uuid::Uuid::new_v4()));
        let file = create_retained_staged_sqlite_file(&staged_path)?;
        let staged = StagedIndex {
            path: staged_path,
            file,
            published: false,
        };
        let creation = (|| -> Result<()> {
            let db = protected_sqlite_open(
                &staged.path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            db.busy_timeout(Duration::ZERO)?;
            db.pragma_update(None, "journal_mode", "DELETE")?;
            db.pragma_update(None, "synchronous", "FULL")?;
            db.execute_batch("BEGIN IMMEDIATE")?;
            let result = (|| -> Result<()> {
                db.execute_batch(CACHE_SCHEMA_V54)?;
                let age = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
                ensure!(age <= 9_007_199_254_740_991, "invalid_open_age");
                db.execute(
                    "INSERT INTO index_metadata VALUES(1,?9,?1,?2,?3,?4,?5,0,?6,'',?7,?8,NULL)",
                    params![
                        EXTRACTOR_VERSION,
                        self.workspace_root,
                        self.identity.device.to_string(),
                        self.identity.inode.to_string(),
                        uuid::Uuid::new_v4().to_string(),
                        age as i64,
                        json(&IndexStats::default())?,
                        json(&Vec::<Diagnostic>::new())?,
                        DATABASE_SCHEMA_VERSION
                    ],
                )?;
                db.pragma_update(None, "user_version", DATABASE_SCHEMA_VERSION)?;
                db.execute_batch("COMMIT")?;
                Ok(())
            })();
            if result.is_err() {
                let _ = db.execute_batch("ROLLBACK");
            }
            result?;
            drop(db);
            Ok(())
        })();
        match creation {
            Ok(()) => Ok(staged),
            Err(error) => {
                if under_exclusive {
                    self.cleanup_failed_staged_index(staged, Some(leader))?;
                } else {
                    *self.aborted_staged_index.lock().unwrap() = Some(staged);
                }
                Err(error)
            }
        }
    }
    fn validate_replacement_index(
        &self,
        path: &Path,
        stage: &StagedIndex,
        leader: &topology::WriterGuard,
        pin: IndexPin,
    ) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let named = std::fs::symlink_metadata(path)?;
        let held = stage.file.metadata()?;
        ensure!(
            named.is_file()
                && !named.file_type().is_symlink()
                && (named.dev(), named.ino()) == (held.dev(), held.ino()),
            "unsafe_index: replacement inode changed"
        );
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        self.identity.verify()?;
        let db = open_index(path, false)?;
        let status = self.decode_control_status_raw(&db)?;
        ensure!(
            status.revision == pin && status.evidence_format.is_some(),
            "incompatible_index: staged pair or evidence format changed"
        );
        validate_bounded_control(&db, &self.identity.record_id, PairedManifestScope::Full)?;
        validate_paired_rows(&db)?;
        let integrity: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        ensure!(
            integrity == "ok",
            "incompatible_index: staged integrity check failed"
        );
        drop(db);
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        self.identity.verify()?;
        let named = std::fs::symlink_metadata(path)?;
        ensure!(
            named.is_file()
                && !named.file_type().is_symlink()
                && (named.dev(), named.ino()) == (held.dev(), held.ino()),
            "unsafe_index: replacement inode changed"
        );
        Ok(())
    }
    /// Only an already-classified corrupt index under a fresh exclusive leader may enter.
    /// `capture_and_spool` is the caller's full capture; see [`RecreateCapture`] for where it
    /// runs.
    pub(crate) fn recreate_index_exclusive<C: AdmittedCapture, S: SpoolReader>(
        &self,
        options: &crate::model::IndexOptions,
        leader: &mut topology::WriterGuard,
        cancel: &CancelFlag,
        capture_and_spool: &mut RecreateCapture<'_, C, S>,
    ) -> Result<IndexPin> {
        self.recreate_index_exclusive_with_hook(options, leader, cancel, capture_and_spool, |_| {
            Ok(())
        })
    }
    fn recreate_index_exclusive_with_hook<C: AdmittedCapture, S: SpoolReader>(
        &self,
        options: &crate::model::IndexOptions,
        leader: &mut topology::WriterGuard,
        cancel: &CancelFlag,
        capture_and_spool: &mut RecreateCapture<'_, C, S>,
        mut at: impl FnMut(ActivationStage) -> Result<()>,
    ) -> Result<IndexPin> {
        ensure!(
            matches!(
                self.disposition(),
                RecoveryDisposition::RecreatePending | RecoveryDisposition::RootReplaced
            ) && self.recovery_required.load(Ordering::Acquire),
            "recovery_required: exceptional recreation not classified"
        );
        leader.belongs_to(&self.identity)?;
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        self.identity.verify()?;
        ensure!(
            std::fs::canonicalize(&options.workspace_root)? == self.identity.root,
            "root_changed: index options select another workspace"
        );
        check_cancel(cancel)?;
        let path = self.roots.index_db(&self.identity);
        let old = IndexFileWitness::open(&path)?;
        for suffix in ["-wal", "-shm"] {
            let sidecar = path.with_file_name(format!("index.db{suffix}"));
            ensure!(
                !index_path_present(&sidecar)?,
                "recovery_required: unsupported index sidecar: {}",
                sidecar.display()
            );
        }
        let journal_path = path.with_file_name("index.db-journal");
        let journal = index_path_present(&journal_path)?
            .then(|| IndexFileWitness::open(&journal_path))
            .transpose()?;
        // Reclassify after EX admission. A later repair, root mismatch, hot journal,
        // or ordinary format/schema mismatch cannot authorize inode replacement.
        // Bind the marker classified at admission to this EX attempt. A different
        // obsolete marker on the same inode cannot borrow the earlier authority.
        let initial_marker = self.obsolete_format_marker.lock().unwrap().clone();
        let mut obsolete = None;
        let cause = match open_index(&path, false) {
            Err(error) => {
                if let Some(found) = error.downcast_ref::<ObsoleteIndexFormat>() {
                    ensure!(
                        initial_marker.as_ref() == Some(found),
                        "recovery_required: obsolete marker changed since admission"
                    );
                    let db = open_index_marker_probe(&path, false, Duration::ZERO)?;
                    self.verify_obsolete_format(&db, found)?;
                    obsolete = Some(found.clone());
                }
                let class = recovery_class(&error);
                if class == RecoveryClass::Hard
                    && self.disposition() != RecoveryDisposition::RootReplaced
                {
                    return Err(error);
                }
                class
            }
            Ok(db) => {
                let result = self.recovery_baseline_full(&db);
                drop(db);
                match result {
                    Err(error) => {
                        let class = recovery_class(&error);
                        if class == RecoveryClass::Hard
                            && self.disposition() != RecoveryDisposition::RootReplaced
                        {
                            return Err(error);
                        }
                        class
                    }
                    Ok(_) if self.disposition() == RecoveryDisposition::RecreatePending => {
                        // Control reads cannot detect corruption inside FTS segments.
                        // Reconfirm it under EX without changing the live index.
                        let checked = (|| -> Result<()> {
                            let db = open_index(&path, true)?;
                            let integrity: String =
                                storage_result(
                                    db.query_row("PRAGMA quick_check", [], |row| row.get(0)),
                                )?;
                            ensure!(integrity == "ok", ExceptionalIndexFormat);
                            symbol_trigrams::verify_integrity(&db)
                        })();
                        match checked {
                            Err(error)
                                if recovery_class(&error) == RecoveryClass::RecreatePending =>
                            {
                                RecoveryClass::RecreatePending
                            }
                            Err(error) => return Err(error),
                            Ok(()) => RecoveryClass::Rebuild,
                        }
                    }
                    Ok(_) => RecoveryClass::Rebuild,
                }
            }
        };
        if self.disposition() == RecoveryDisposition::RootReplaced {
            // A new inode at the same canonical spelling is a root transition, not
            // corruption. Recheck the old derived index under EX before replacing it.
            let db = open_index(&path, false)?;
            match self.recovery_baseline_full(&db) {
                Err(error) if error.to_string() == "root_changed: index root identity mismatch" => {
                }
                _ => anyhow::bail!("root_changed: replacement authority changed"),
            }
            ensure!(
                journal.is_none(),
                "recovery_required: root replacement has hot journal"
            );
        } else if cause == RecoveryClass::Rebuild {
            // The exclusive probe did not confirm file-level damage. Keep the
            // recovery fence, but rebuild in place instead of replacing the inode.
            check_cancel(cancel)?;
            old.verify()?;
            self.identity.verify()?;
            leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
            leader.downgrade_use_to_shared()?;
            self.recovery_disposition
                .compare_exchange(
                    RecoveryDisposition::RecreatePending as u8,
                    RecoveryDisposition::Rebuild as u8,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .map_err(|_| anyhow::anyhow!("recovery_required: disposition changed under EX"))?;
            // The index opened, so no earlier format is being replaced (#1324).
            *self.obsolete_format_marker.lock().unwrap() = None;
            let _publication = self.enter_publication(cancel, Duration::from_millis(250))?;
            let expected = self.publication_index_baseline()?;
            let (capture, spool) = capture_and_spool()?;
            return self
                .publish_validated_stream_recovery(&spool, &capture, leader, expected, cancel);
        } else {
            ensure!(
                cause == RecoveryClass::RecreatePending,
                "recovery_required: corruption/obsolete marker authority not verified"
            );
        }
        old.verify()?;
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        if let Some(marker) = &obsolete {
            old.verify()?;
            let db = open_index_marker_probe(&path, false, Duration::ZERO)?;
            self.verify_obsolete_format(&db, marker)?;
        }
        let mut stage = self.create_staged_index(leader, true)?;
        let result = (|| -> Result<IndexPin> {
            // Rebuild from the same bounded, sorted document spool as a normal
            // full publication. No facts or projections from the old index are
            // usable here; the private stage remains the sole SQL target.
            let (capture, spool) = capture_and_spool()?;
            let pin =
                self.publish_validated_stream_to_stage(&spool, &capture, &stage, leader, cancel)?;
            ensure!(
                pin.index_revision == 1,
                "recovery_required: replacement must start at revision one"
            );
            self.validate_replacement_index(&stage.path, &stage, leader, pin)?;
            stage.file.sync_all()?;
            stage.verify_path()?;
            old.verify()?;
            if let Some(journal) = &journal {
                journal.verify()?;
            }
            check_cancel(cancel)?;
            capture.verify(cancel)?;
            self.identity.verify()?;
            leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
            at(ActivationStage::BeforeRename)?;
            old.verify()?;
            stage.verify_path()?;
            // The publisher's earlier validation is not enough: a failed or hot
            // staged journal appearing at this barrier must never reach index.db.
            reject_sidecars(&stage.path, true)?;
            check_cancel(cancel)?;
            capture.verify(cancel)?;
            self.identity.verify()?;
            leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
            let dir = self.roots.index_dir(&self.identity);
            let backup = if let Some(journal) = &journal {
                let backup = dir.join(format!("index.db-journal.tmp-{}", uuid::Uuid::new_v4()));
                ensure!(
                    !index_path_present(&backup)?,
                    "unsafe_index: journal backup exists"
                );
                journal.verify()?;
                std::fs::rename(&journal.path, &backup)?;
                if let Err(error) = journal.verify_at(&backup) {
                    restore_index_journal(journal, &backup, &dir)
                        .context("incomplete_recovery: journal restoration failed")?;
                    return Err(error);
                }
                // Make the retained journal backup durable before replacing its old
                // index. On any failure before the live rename, restore its pathname.
                let durable_backup = at(ActivationStage::AfterJournalBackupBeforeDirFsync)
                    .and_then(|_| reject_sidecars(&stage.path, true))
                    .and_then(|_| {
                        std::fs::File::open(&dir)?.sync_all()?;
                        Ok(())
                    });
                if let Err(error) = durable_backup {
                    restore_index_journal(journal, &backup, &dir)
                        .context("incomplete_recovery: journal restoration failed")?;
                    return Err(error);
                }
                Some(backup)
            } else {
                None
            };
            if let Some(marker) = &obsolete {
                let recheck = (|| -> Result<()> {
                    old.verify()?;
                    let db = open_index_marker_probe(&path, false, Duration::ZERO)?;
                    self.verify_obsolete_format(&db, marker)?;
                    stage.verify_path()?;
                    reject_sidecars(&stage.path, true)?;
                    reject_sidecars(&path, true)?;
                    leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
                    check_cancel(cancel)
                })();
                if let Err(error) = recheck {
                    if let (Some(journal), Some(backup)) = (&journal, &backup) {
                        restore_index_journal(journal, backup, &dir)
                            .context("incomplete_recovery: journal restoration failed")?;
                    }
                    return Err(error);
                }
            }
            if let Err(error) = replace_index_and_release_obsolete(
                old,
                &stage.path,
                leader,
                &self.roots,
                &self.identity,
            ) {
                if let (Some(journal), Some(backup)) = (&journal, &backup) {
                    restore_index_journal(journal, backup, &dir)
                        .context("incomplete_recovery: journal restoration failed")?;
                }
                return Err(error);
            }
            // The atomic rename may already be durable even if any later step fails.
            // Never let the stage guard unlink the now-live replacement inode.
            stage.published = true;
            at(ActivationStage::AfterRenameBeforeDirFsync)?;
            std::fs::File::open(&dir)?.sync_all()?;
            if let (Some(journal), Some(backup)) = (&journal, &backup) {
                journal.verify_at(backup)?;
                std::fs::remove_file(backup)?;
                std::fs::File::open(&dir)?.sync_all()?;
            }
            self.published_admission.invalidate();
            self.validate_replacement_index(&path, &stage, leader, pin)?;
            leader.downgrade_use_to_shared()?;
            leader.belongs_to(&self.identity)?;
            self.identity.verify()?;
            // This order means every clone still refuses while recovery_required is true.
            self.recovery_disposition
                .store(RecoveryDisposition::Ready as u8, Ordering::Release);
            self.recovery_required.store(false, Ordering::Release);
            // Only after Ready: a refusal while pending still names the upgrade (#1324).
            *self.obsolete_format_marker.lock().unwrap() = None;
            Ok(pin)
        })();
        if result.is_err() && !stage.published {
            self.cleanup_failed_staged_index(stage, Some(leader))?;
        }
        result
    }
    fn initialize(
        &self,
        leader: &topology::WriterGuard,
        before_publish: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        let path = self.roots.index_db(&self.identity);
        reject_sidecars(&path, true)?;
        if index_path_present(&path)? {
            return Ok(());
        }
        // Stage creation precedes SH admission so its own failure can seek EX
        // to release a deleted inode without upgrading a held shared guard.
        let mut staged = self.create_staged_index(leader, false)?;
        let use_guard = match self.roots.index_use_existing(&self.identity) {
            Ok(guard) => guard,
            Err(error) => {
                *self.aborted_staged_index.lock().unwrap() = Some(staged);
                return Err(error);
            }
        };
        let result = (|| -> Result<()> {
            before_publish(&staged.path)?;
            verify_index_file(&staged.path)?;
            let mut checked = open_index(&staged.path, true)?;
            let checked_snapshot = storage_result(checked.transaction())?;
            self.decode_control_status_raw(&checked_snapshot)?;
            let integrity: String =
                storage_result(checked_snapshot.query_row("PRAGMA quick_check", [], |r| r.get(0)))?;
            ensure!(
                integrity == "ok",
                "incompatible_index: staged integrity check failed"
            );
            drop(checked_snapshot);
            drop(checked);
            staged.file.sync_all()?;
            // The verified pathname must still refer to the inode we created.
            use std::os::unix::fs::MetadataExt;
            let named = std::fs::symlink_metadata(&staged.path)?;
            let opened = staged.file.metadata()?;
            ensure!(
                named.is_file() && named.dev() == opened.dev() && named.ino() == opened.ino(),
                "unsafe_index: staged pathname changed"
            );
            leader.verify()?;
            use_guard.verify()?;
            self.identity.verify()?;
            ensure!(
                !index_path_present(&path)?,
                "incompatible_index: index appeared during initialization"
            );
            {
                let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
                ensure!(
                    registry
                        .live
                        .keys()
                        .all(|(named, _, _)| named != &staged.path),
                    "storage_busy: staged index still has live SQLite connections"
                );
                ensure!(
                    registry.live.keys().all(|(named, _, _)| named != &path),
                    "storage_busy: prior index incarnation still has live SQLite connections"
                );
                let files = registry
                    .by_path
                    .get(&staged.path)
                    .context("unsafe_index: staged witness missing")?;
                ensure!(
                    files.len() == 1,
                    "unsafe_index: unexpected staged witness count"
                );
                std::fs::rename(&staged.path, &path)?;
                let files = registry
                    .by_path
                    .remove(&staged.path)
                    .expect("verified staged witness");
                registry
                    .by_path
                    .entry(path.clone())
                    .or_default()
                    .extend(files);
            }
            staged.published = true;
            std::fs::File::open(self.roots.index_dir(&self.identity))?.sync_all()?;
            Ok(())
        })();
        drop(use_guard);
        if result.is_err() && !staged.published {
            *self.aborted_staged_index.lock().unwrap() = Some(staged);
        }
        result
    }
    pub(crate) fn writer(&self) -> Result<topology::WriterGuard> {
        self.ensure_not_recreate_pending()?;
        self.roots.writer(self.identity.clone())
    }

    /// Direct publication fixture; production callers use the daemon scheduler.
    #[cfg(feature = "test-support")]
    pub fn publication_for_tests(&self) -> Result<topology::WriterGuard> {
        self.writer()
    }

    /// Exercise daemon-local startup reconciliation and FIFO in isolated integration fixtures.
    #[cfg(feature = "test-support")]
    pub fn writer_session_for_tests(&self) -> Result<Arc<topology::WriterSession>> {
        self.writer_session()
    }

    pub(crate) fn writer_session(&self) -> Result<Arc<topology::WriterSession>> {
        let writer = self.writer()?;
        // startup reconciliation must commit and attest a selected head before this local session
        // may claim a durable request. Reads admit the validated prior head.
        self.published_admission.invalidate();
        self.recovery_required.store(true, Ordering::Release);
        Ok(Arc::new(topology::WriterSession::writer(writer)))
    }
    fn cache(&self) -> Result<IndexConnection> {
        self.connect_index(false)
    }
    /// Roll back the hot journal a killed publication left (Decision 0008 §3).
    /// Under the exclusive use lock no connection in any process uses this
    /// index, so the journal belongs to the witnessed `index.db` inode: SQLite
    /// rolls it back on the first read of one writable connection. That open
    /// neither rejects the journal nor requires a valid header first, since
    /// rollback may restore the header. Busy, full-disk and I/O failures return
    /// typed errors and defer recovery; none of them authorizes recreation.
    /// The recovered head is then admitted and validated as usual.
    fn recover_hot_index_journal(&self) -> Result<()> {
        let path = self.roots.index_db(&self.identity);
        let journal = path.with_file_name("index.db-journal");
        let exclusive = self.index_use_exclusive()?;
        if !index_path_present(&journal)? {
            return Ok(());
        }
        self.published_admission.invalidate();
        for suffix in ["-wal", "-shm"] {
            let sidecar = path.with_file_name(format!("index.db{suffix}"));
            ensure!(
                !index_path_present(&sidecar)?,
                "recovery_required: unsupported index sidecar: {}",
                sidecar.display()
            );
        }
        let witness = IndexFileWitness::open(&path)?;
        self.identity.verify()?;
        (|| -> Result<()> {
            let db = protected_sqlite_open(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            storage_result(db.busy_timeout(Duration::from_secs(5)))?;
            storage_result(
                db.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
                    row.get::<_, i64>(0)
                }),
            )?;
            Ok(())
        })()
        .map_err(|error| {
            // Contention keeps its direct type so callers retry it.
            if error.downcast_ref::<SqliteContention>().is_some() {
                error
            } else {
                error.context("recovery_deferred: hot index journal rollback failed")
            }
        })?;
        witness.verify()?;
        ensure!(
            !index_path_present(&journal)?,
            "{HOT_INDEX_JOURNAL}: rollback left the journal in place"
        );
        self.published_admission.invalidate();
        drop(exclusive);
        Ok(())
    }
    /// A failed or killed recreation can leave its private `index.db.tmp-<uuid>`
    /// stage and that stage's own journal (#1316). Under this index's exclusive use
    /// no other process can hold one, and the opener mutex proves this process
    /// holds none, so each is removed. A held shared use defers the removal.
    fn remove_dead_index_stages(&self) -> Result<usize> {
        let dir = self.roots.index_dir(&self.identity);
        let names: Vec<String> = std::fs::read_dir(&dir)?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| topology::index_stage_name(name).is_some())
            .collect();
        if names.is_empty() {
            return Ok(0);
        }
        let exclusive = self.index_use_exclusive()?;
        let registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
        let mut removed = 0;
        for name in names {
            let stage = dir.join(topology::index_stage_name(&name).expect("a stage name"));
            if registry.live.keys().any(|(held, _, _)| *held == stage)
                || registry.by_path.contains_key(&stage)
            {
                continue;
            }
            exclusive.verify()?;
            let path = dir.join(&name);
            match std::fs::symlink_metadata(&path) {
                Ok(named) if named.is_file() && !named.file_type().is_symlink() => {
                    std::fs::remove_file(&path)?;
                    removed += 1;
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        drop(registry);
        if removed > 0 {
            std::fs::File::open(&dir)?.sync_all()?;
        }
        Ok(removed)
    }
    /// Exclusive use of this checkout's index. A held S read connection (#671) closes
    /// first, so a connection kept across yields never blocks recreation or recovery.
    fn index_use_exclusive(&self) -> Result<topology::UseGuard> {
        self.release_semantic_reads();
        self.roots.index_use_exclusive_existing(&self.identity)
    }
    fn cache_write(&self) -> Result<IndexConnection> {
        self.connect_index(true)
    }
    fn connect_index(&self, writable: bool) -> Result<IndexConnection> {
        (|| {
            self.ensure_not_recreate_pending()?;
            self.identity.verify()?;
            let use_guard = self.roots.index_use_existing(&self.identity)?;
            let path = self.roots.index_db(&self.identity);
            if !writable {
                READ_GATE.with(|gate| *gate.borrow_mut() = Arc::downgrade(&self.publication_gate));
            }
            let opened = if writable {
                open_index(&path, writable)
            } else {
                retry_stale_hot_journal(&path, Duration::from_secs(5), || open_index(&path, false))
            };
            let db = match opened {
                Ok(db) => db,
                Err(error)
                    if self.needs_rebuild() && recovery_class(&error) == RecoveryClass::Rebuild =>
                {
                    open_index_marker_probe(&path, writable, Duration::from_secs(5))?
                }
                Err(error) => return Err(error),
            };
            self.identity.verify()?;
            use_guard.verify()?;
            Ok(IndexConnection {
                db,
                _use_guard: use_guard,
            })
        })()
        .inspect_err(|error| {
            self.note_index_failure(error);
        })
    }
    fn needs_rebuild(&self) -> bool {
        matches!(
            self.disposition(),
            RecoveryDisposition::UpgradePending | RecoveryDisposition::Rebuild
        )
    }

    fn disposition(&self) -> RecoveryDisposition {
        match self.recovery_disposition.load(Ordering::Acquire) {
            0 => RecoveryDisposition::Ready,
            1 => RecoveryDisposition::UpgradePending,
            2 => RecoveryDisposition::Rebuild,
            3 => RecoveryDisposition::RecreatePending,
            4 => RecoveryDisposition::RootReplaced,
            _ => unreachable!("invalid recovery disposition"),
        }
    }
    fn mark_recovery(&self, disposition: RecoveryDisposition) {
        self.recovery_disposition
            .fetch_max(disposition as u8, Ordering::AcqRel);
        let wake = !self.recovery_required.swap(true, Ordering::AcqRel);
        self.published_admission.invalidate();
        if wake {
            self.wake_queue_workers();
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn recovery_pending_for_tests(&self) -> bool {
        self.recovery_required.load(Ordering::Acquire)
    }
    fn ensure_not_recreate_pending(&self) -> Result<()> {
        match self.disposition() {
            RecoveryDisposition::RecreatePending => Err(self.recreate_pending_refusal()),
            RecoveryDisposition::RootReplaced => {
                anyhow::bail!("recovery_required: exceptional index recovery deferred")
            }
            _ => Ok(()),
        }
    }
    /// The refusal while recreation is pending. An index of an earlier format, classified at
    /// open, is being recreated as an upgrade does: the ordinary `index_not_ready` a first
    /// index gives (#1324). Corruption keeps `recovery_required`.
    fn recreate_pending_refusal(&self) -> anyhow::Error {
        if self.obsolete_format_marker.lock().unwrap().is_some() {
            topology::IndexNotReady::new(RECREATING_AFTER_UPGRADE).into()
        } else {
            anyhow::anyhow!("recovery_required: exceptional index recovery deferred")
        }
    }
    fn classify_admission_error(&self, error: anyhow::Error) -> Result<bool> {
        match self.note_index_failure(&error) {
            RecoveryClass::Rebuild | RecoveryClass::RecreatePending => Ok(false),
            RecoveryClass::Hard => Err(error),
        }
    }
    /// Only errors from derived-index reads enter this boundary. Caller,
    /// durable-record and operational failures retain their original meaning.
    pub(crate) fn report_index_failure(&self, error: anyhow::Error) -> anyhow::Error {
        self.note_index_failure(&error);
        error
    }
    pub(crate) fn is_rebuild_failure(error: &anyhow::Error) -> bool {
        recovery_class(error) == RecoveryClass::Rebuild
    }
    fn note_index_failure(&self, error: &anyhow::Error) -> RecoveryClass {
        let class = recovery_class(error);
        match class {
            RecoveryClass::Rebuild => {
                self.mark_recovery(if error.is::<NativeProducerIncompatible>() {
                    RecoveryDisposition::UpgradePending
                } else {
                    RecoveryDisposition::Rebuild
                })
            }
            RecoveryClass::RecreatePending => {
                self.mark_recovery(RecoveryDisposition::RecreatePending)
            }
            RecoveryClass::Hard => {}
        }
        class
    }
    fn verify_obsolete_format(&self, db: &Connection, marker: &ObsoleteIndexFormat) -> Result<()> {
        match marker {
            ObsoleteIndexFormat::EarlierSchema(expected) => {
                let version: u32 =
                    storage_result(db.pragma_query_value(None, "user_version", |row| row.get(0)))?;
                ensure!(
                    version == *expected && (1..DATABASE_SCHEMA_VERSION).contains(&version),
                    "recovery_required: obsolete schema changed since admission"
                );
            }
            ObsoleteIndexFormat::Metadata(expected) => {
                self.verify_metadata_root(db)?;
                ensure!(
                    read_index_format_marker(db)?.eq(expected),
                    "recovery_required: obsolete marker changed since admission"
                );
            }
        }
        Ok(())
    }
    fn verify_metadata_root(&self, db: &Connection) -> Result<()> {
        let (count, typed): (i64, bool) = db.query_row(
            "SELECT count(*),coalesce(min(singleton=1 AND typeof(root_spelling)='text' AND typeof(root_device)='text' AND typeof(root_inode)='text'),0) FROM index_metadata",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        control_ensure!(
            count == 1,
            "incompatible_index: index root identity is not a singleton"
        );
        // The persisted root identity is the spelling and inode, never `st_dev`: APFS
        // renumbers it across reboots, so a device-only difference is the same root (#813).
        // `root_device` must still be text; the writer's startup attestation adopts the
        // current device (`adopt_root_device`).
        let inode = self.identity.inode.to_string();
        for (column, expected, mismatch) in [
            (
                "root_spelling",
                self.workspace_root.as_bytes(),
                "root_key_collision: index belongs to a different spelling",
            ),
            (
                "root_inode",
                inode.as_bytes(),
                "root_changed: index root identity mismatch",
            ),
        ] {
            let text: bool = typed
                || db.query_row(
                    &format!(
                        "SELECT typeof({column})='text' FROM index_metadata WHERE singleton=1"
                    ),
                    [],
                    |row| row.get(0),
                )?;
            if !text {
                continue;
            }
            let blob = db.blob_open(rusqlite::MAIN_DB, "index_metadata", column, 1, true)?;
            ensure!(blob.len() == expected.len(), "{mismatch}");
            for (offset, chunk) in expected.chunks(64 * 1024).enumerate() {
                let offset = offset
                    .checked_mul(64 * 1024)
                    .context("root identity offset overflow")?;
                let mut actual = vec![0; chunk.len()];
                blob.read_at_exact(&mut actual, offset)?;
                ensure!(actual == chunk, "{mismatch}");
            }
            blob.close()?;
        }
        control_ensure!(
            typed,
            "incompatible_index: index root identity is not typed"
        );
        Ok(())
    }

    fn metadata_atom(&self, db: &Connection, column: MetadataColumn) -> Result<MetadataAtom> {
        use rusqlite::types::ValueRef;
        use sha2::{Digest, Sha256};
        let (type_sql, value_sql, column_name, tag) = column.sql();
        let storage: String = db.query_row(type_sql, [], |row| row.get(0))?;
        match storage.as_str() {
            "null" => Ok(MetadataAtom::Null),
            "integer" => db
                .query_row(value_sql, [], |row| match row.get_ref(0)? {
                    ValueRef::Integer(value) => Ok(MetadataAtom::Integer(value)),
                    _ => Err(rusqlite::Error::InvalidQuery),
                })
                .map_err(Into::into),
            "real" => db
                .query_row(value_sql, [], |row| match row.get_ref(0)? {
                    ValueRef::Real(value) => Ok(MetadataAtom::Real(value.to_bits())),
                    _ => Err(rusqlite::Error::InvalidQuery),
                })
                .map_err(Into::into),
            "text" | "blob" => {
                let text = storage == "text";
                let blob =
                    db.blob_open(rusqlite::MAIN_DB, "index_metadata", column_name, 1, true)?;
                let byte_length = blob.len();
                let mut digest = Sha256::new();
                digest.update(b"trellis-index-metadata-witness-v1\0");
                digest.update(tag);
                digest.update([u8::from(text)]);
                digest.update((byte_length as u64).to_le_bytes());
                let mut offset = 0usize;
                let mut buffer = vec![0; (64 * 1024).min(byte_length)];
                while offset < byte_length {
                    let count = buffer.len().min(byte_length - offset);
                    blob.read_at_exact(&mut buffer[..count], offset)?;
                    digest.update(&buffer[..count]);
                    offset = offset
                        .checked_add(count)
                        .context("metadata offset overflow")?;
                }
                blob.close()?;
                Ok(MetadataAtom::Streamed {
                    column,
                    text,
                    byte_length,
                    sha256: digest.finalize().into(),
                })
            }
            _ => anyhow::bail!("incompatible_index: unknown SQLite metadata storage class"),
        }
    }

    fn metadata_witness(&self, db: &Connection, schema: u32) -> Result<RecoveryWitness> {
        Ok(RecoveryWitness {
            pragma_schema: schema,
            schema_version: self.metadata_atom(db, MetadataColumn::SchemaVersion)?,
            extractor_version: self.metadata_atom(db, MetadataColumn::ExtractorVersion)?,
            index_generation: self.metadata_atom(db, MetadataColumn::IndexGeneration)?,
            index_revision: self.metadata_atom(db, MetadataColumn::IndexRevision)?,
        })
    }

    fn recovery_baseline(&self, db: &Connection) -> Result<RecoveryBaseline> {
        self.recovery_baseline_scoped(db, PairedManifestScope::Changing, None)
    }

    fn recovery_baseline_preflight(&self, db: &Connection) -> Result<RecoveryBaseline> {
        self.recovery_baseline_scoped(db, PairedManifestScope::Preflight, None)
    }

    fn recovery_baseline_full(&self, db: &Connection) -> Result<RecoveryBaseline> {
        self.recovery_baseline_scoped(db, PairedManifestScope::Full, None)
    }

    /// `file` is the live index's (device, inode) for a read-only snapshot of it, which
    /// lets an unchanged committed state skip bounded control validation (#1245).
    fn recovery_baseline_scoped(
        &self,
        db: &Connection,
        scope: PairedManifestScope,
        file: Option<(u64, u64)>,
    ) -> Result<RecoveryBaseline> {
        let schema: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let metadata_missing: bool = db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM index_metadata)",
            [],
            |row| row.get(0),
        )?;
        if metadata_missing && schema == DATABASE_SCHEMA_VERSION {
            self.mark_recovery(RecoveryDisposition::Rebuild);
            return Ok(RecoveryBaseline {
                witness: RecoveryWitness {
                    pragma_schema: schema,
                    schema_version: MetadataAtom::Null,
                    extractor_version: MetadataAtom::Null,
                    index_generation: MetadataAtom::Null,
                    index_revision: MetadataAtom::Null,
                },
                pin: None,
                compatible: false,
            });
        }
        let root_valid = match self.verify_metadata_root(db) {
            Ok(()) => true,
            Err(error) if error.is::<ControlIntegrity>() => false,
            Err(error) => return Err(error),
        };
        let witness = self.metadata_witness(db, schema)?;
        if schema > DATABASE_SCHEMA_VERSION {
            anyhow::bail!("incompatible_index: unsupported newer schema cannot be rebaselined");
        }
        if !root_valid || schema != DATABASE_SCHEMA_VERSION {
            self.mark_recovery(RecoveryDisposition::Rebuild);
            return Ok(RecoveryBaseline {
                witness,
                pin: None,
                compatible: false,
            });
        }
        if let Err(error) = validate_cache_shape(db) {
            if recovery_class(&error) != RecoveryClass::Rebuild {
                return Err(error);
            }
            self.mark_recovery(RecoveryDisposition::Rebuild);
            return Ok(RecoveryBaseline {
                witness,
                pin: None,
                compatible: false,
            });
        }
        let bounded_text = |atom: &MetadataAtom, max: usize| matches!(atom, MetadataAtom::Streamed { text: true, byte_length, .. } if *byte_length <= max);
        if !bounded_text(&witness.extractor_version, 256)
            || !bounded_text(&witness.index_generation, 64)
            || matches!(
                witness.schema_version,
                MetadataAtom::Streamed { .. } | MetadataAtom::Null
            )
            || matches!(
                witness.index_revision,
                MetadataAtom::Streamed { .. } | MetadataAtom::Null
            )
        {
            self.mark_recovery(RecoveryDisposition::Rebuild);
            return Ok(RecoveryBaseline {
                witness,
                pin: None,
                compatible: false,
            });
        }
        let decoded: rusqlite::Result<(i64, String, String, i64)> = db.query_row(
            "SELECT schema_version,extractor_version,index_generation,index_revision FROM index_metadata WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        );
        let (metadata_schema, extractor, generation, revision) = match decoded {
            Ok(row) => row,
            Err(error) => {
                let compatible = self.classify_admission_error(error.into())?;
                debug_assert!(!compatible);
                return Ok(RecoveryBaseline {
                    witness,
                    pin: None,
                    compatible: false,
                });
            }
        };
        let generation = match uuid::Uuid::parse_str(&generation) {
            Ok(generation) => generation,
            Err(error) => {
                let compatible = self.classify_admission_error(
                    SelectedIntegrity(format!("incompatible_index: invalid generation: {error}"))
                        .into(),
                )?;
                debug_assert!(!compatible);
                return Ok(RecoveryBaseline {
                    witness,
                    pin: None,
                    compatible: false,
                });
            }
        };
        if !(0..=9_007_199_254_740_991).contains(&revision) {
            self.mark_recovery(RecoveryDisposition::Rebuild);
            return Ok(RecoveryBaseline {
                witness,
                pin: None,
                compatible: false,
            });
        }
        let pin = IndexPin {
            index_generation: generation,
            index_revision: revision as u64,
        };
        let marker_matches = metadata_schema == i64::from(schema);
        let compatible = if marker_matches
            && schema == DATABASE_SCHEMA_VERSION
            && extractor == EXTRACTOR_VERSION
        {
            // Revision zero is the empty v8 bootstrap. It has no native pair
            // yet; the first successful publication creates that metadata.
            let validation = if pin.index_revision == 0 {
                self.decode_control_status_raw(db).and_then(|status| {
                    control_ensure!(
                        status.evidence_format.is_none(),
                        "incompatible_index: bootstrap exposed evidence"
                    );
                    Ok(())
                })
            } else {
                self.validate_bounded_control_once(db, file, scope)
            };
            match validation {
                Ok(()) => true,
                Err(error) => self.classify_admission_error(error)?,
            }
        } else {
            self.mark_recovery(RecoveryDisposition::Rebuild);
            false
        };
        Ok(RecoveryBaseline {
            witness,
            pin: Some(pin),
            compatible,
        })
    }

    fn decode_control_status_raw(&self, db: &Connection) -> Result<IndexStatus> {
        // This check must run INSIDE the caller's read snapshot or writer lock.
        // The open_index admission check alone cannot protect against later DDL.
        validate_cache_shape(db)?;
        let schema_version: i64 =
            storage_result(db.pragma_query_value(None, "user_version", |r| r.get(0)))?;
        if schema_version == i64::from(DATABASE_SCHEMA_VERSION) {
            bounded_graph_pair(
                db,
                "SELECT typeof(stats),length(CAST(stats AS BLOB)),
                typeof(diagnostics),length(CAST(diagnostics AS BLOB))
                FROM index_metadata WHERE singleton=1",
            )?;
        }
        let row: (i64,String,String,String,String,String,i64,String,String,String) = storage_result(db.query_row(
            "SELECT schema_version,extractor_version,root_spelling,root_device,root_inode,index_generation,index_revision,indexed_at,stats,diagnostics FROM index_metadata WHERE singleton=1",
            [],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?,r.get(9)?))))?;
        control_ensure!(
            schema_version == i64::from(DATABASE_SCHEMA_VERSION)
                && row.0 == schema_version
                && row.1 == EXTRACTOR_VERSION,
            "incompatible_index: extractor or schema"
        );
        ensure!(
            row.2 == self.workspace_root,
            "root_key_collision: index belongs to a different spelling"
        );
        // Spelling and inode are the persisted root identity; `root_device` (row.3) is not (#813).
        ensure!(
            row.4 == self.identity.inode.to_string(),
            "root_changed: index root identity mismatch"
        );
        let pin: IndexPin = serde_json::from_value(
            serde_json::json!({"indexGeneration":row.5,"indexRevision":row.6}),
        )
        .context(SelectedIntegrity(
            "incompatible_index: stored pin decode failed".into(),
        ))?;
        if schema_version == i64::from(DATABASE_SCHEMA_VERSION) {
            if pin.index_revision == 0 {
                validate_v8_bootstrap(db)?;
            } else {
                validate_paired_metadata(
                    db,
                    &self.identity.record_id,
                    PairedManifestScope::Changing,
                )?;
            }
        }
        Ok(IndexStatus {
            workspace_root: self.workspace_root.clone(),
            catching_up: false,
            revision: pin,
            indexed_at: if row.7.is_empty() { None } else { Some(row.7) },
            stats: serde_json::from_str(&row.8).context(SelectedIntegrity(
                "incompatible_index: stored JSON decode failed".into(),
            ))?,
            diagnostics: serde_json::from_str(&row.9).context(SelectedIntegrity(
                "incompatible_index: stored JSON decode failed".into(),
            ))?,
            evidence_format: (row.0 == i64::from(DATABASE_SCHEMA_VERSION) && row.6 > 0)
                .then(|| EVIDENCE_FORMAT.to_owned()),
            watcher: None,
            semantic_producer_id: None,
            semantic_note: None,
            semantic_languages: Vec::new(),
        })
    }
    fn ensure_public_read_ready(&self) -> Result<()> {
        if !self.recovery_required.load(Ordering::Acquire) {
            return Ok(());
        }
        match self.disposition() {
            RecoveryDisposition::Ready => {
                index_diagnostic_stage("public_read_latched");
                Err(topology::IndexNotReady::new("reconciliation required").into())
            }
            RecoveryDisposition::UpgradePending => {
                Err(topology::IndexNotReady::new("native producer upgrade pending").into())
            }
            RecoveryDisposition::Rebuild => {
                anyhow::bail!(
                    "incompatible_index: reconciliation required after invalid current index"
                )
            }
            RecoveryDisposition::RecreatePending => Err(self.recreate_pending_refusal()),
            RecoveryDisposition::RootReplaced => {
                anyhow::bail!("recovery_required: replacement-root index recovery deferred")
            }
        }
    }
    fn read_public_control_status(&self, db: &Connection) -> Result<IndexStatus> {
        self.verify_metadata_root(db)
            .map_err(|error| self.report_index_failure(error))?;
        self.ensure_public_read_ready()?;
        self.decode_control_status_raw(db)
            .map_err(|error| self.report_index_failure(error))
    }

    fn read_status(&self, db: &Connection) -> Result<IndexStatus> {
        self.read_status_for(db, false)
    }
    fn read_status_for(&self, db: &Connection, pre_startup: bool) -> Result<IndexStatus> {
        self.cached_read_status_for(db, pre_startup)
            .map_err(|error| self.report_index_failure(error))
    }
    fn read_status_uncached(&self, db: &Connection, pre_startup: bool) -> Result<IndexStatus> {
        #[cfg(test)]
        STATUS_VALIDATIONS.with(|count| count.set(count.get() + 1));
        let status = if pre_startup {
            self.verify_metadata_root(db)
                .map_err(|error| self.report_index_failure(error))?;
            // startup reconciliation may keep a valid prior head readable, but a selected document
            // already proved corrupt cannot be admitted by that same path.
            if self.disposition() == RecoveryDisposition::UpgradePending {
                return Err(topology::IndexNotReady::new("native producer upgrade pending").into());
            }
            if self.needs_rebuild() {
                anyhow::bail!(
                    "incompatible_index: reconciliation required after invalid current index"
                );
            }
            self.decode_control_status_raw(db)
                .map_err(|error| self.report_index_failure(error))?
        } else {
            self.read_public_control_status(db)?
        };
        if status.evidence_format.is_none() {
            let schema: i64 =
                storage_result(db.pragma_query_value(None, "user_version", |row| row.get(0)))?;
            // read_public_control_status has already validated the exact empty
            // v8 bootstrap in this snapshot. Only that state can make durable
            // saved reads available without an index; legacy/partial evidence
            // must not take this typed fallback.
            if schema == i64::from(DATABASE_SCHEMA_VERSION) && status.revision.index_revision == 0 {
                return Err(topology::IndexNotReady::new("reindex required").into());
            }
            anyhow::bail!("index_not_ready: reindex required");
        }
        (|| -> Result<()> {
            validate_reconcile_inventory(db)?;
            // Every public v8 derived read needs the same bounded catalog
            // singleton. Missing/oversized live metadata is corruption, never an
            // old-index "requireIndex" fallback. This is one indexed metadata row.
            let warnings_bytes: Option<i64> = db
                .query_row(
                    "SELECT length(CAST(r.class_warnings AS BLOB)) FROM native_revisions r JOIN index_metadata m ON m.index_revision=r.published_index_revision AND r.id='pin:v1:'||m.index_generation||':'||m.index_revision",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if !warnings_bytes.is_some_and(|bytes| (0..=256 * 1024).contains(&bytes)) {
                return Err(SelectedIntegrity(
                    "incompatible_index: class catalog byte budget exceeded or missing".into(),
                )
                .into());
            }
            Ok(())
        })()
        .map_err(|error| self.report_index_failure(error))?;
        let mut status = status;
        skipped_config_diagnostics(db, &mut status)
            .map_err(|error| self.report_index_failure(error))?;
        Ok(status)
    }

    /// Internal control baseline, never returned by public status or evidence reads.
    pub fn index_baseline(&self) -> Result<IndexPin> {
        self.recovery_index_baseline()?
            .pin
            .context("index_not_ready: prior index pin is not decodable")
    }
    pub(crate) fn recovery_index_baseline(&self) -> Result<RecoveryBaseline> {
        (|| {
            self.ensure_not_recreate_pending()?;
            let mut db = self.cache()?;
            let file = db.file_id();
            let tx = storage_result(db.transaction())?;
            begin_read_snapshot(
                &tx,
                &self.roots.index_db(&self.identity),
                Duration::from_secs(5),
            )?;
            self.recovery_baseline_scoped(&tx, PairedManifestScope::Changing, Some(file))
        })()
        .map_err(|error| self.report_index_failure(error))
    }
    // Only publication callers may defer retained/header checks: the selected
    // head is verified at open and the resulting head is checked before commit.
    pub(crate) fn publication_index_baseline(&self) -> Result<RecoveryBaseline> {
        (|| {
            self.ensure_not_recreate_pending()?;
            let mut db = self.cache()?;
            let file = db.file_id();
            let tx = storage_result(db.transaction())?;
            begin_read_snapshot(
                &tx,
                &self.roots.index_db(&self.identity),
                Duration::from_secs(5),
            )?;
            self.recovery_baseline_scoped(&tx, PairedManifestScope::Preflight, Some(file))
        })()
        .map_err(|error| self.report_index_failure(error))
    }
    #[cfg(feature = "test-support")]
    pub fn set_ambiguous_settlement_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.publication_gate
            .test_before_settlement_confirmation
            .set(hook);
        self.publication_gate
            .test_ambiguous_settlement_once
            .store(true, Ordering::Release);
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn run_ambiguous_settlement_hook_for_tests(&self) -> bool {
        if self
            .publication_gate
            .test_ambiguous_settlement_once
            .swap(false, Ordering::AcqRel)
        {
            self.publication_gate
                .test_before_settlement_confirmation
                .run();
            return true;
        }
        false
    }

    #[cfg(feature = "test-support")]
    #[cfg(test)]
    pub fn set_before_request_terminal_commit_hook_for_tests(
        &self,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.test_before_request_terminal_commit_hook.set(hook);
    }

    #[cfg(feature = "test-support")]
    #[cfg(test)]
    pub(crate) fn set_before_evidence_snapshot_hook_for_tests(
        &self,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.test_before_evidence_snapshot_hook.set(hook);
    }

    #[cfg(feature = "test-support")]
    pub fn set_after_claim_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.test_after_claim_hook.set(hook);
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn run_after_claim_hook_for_tests(&self) {
        self.test_after_claim_hook.run();
    }

    pub fn root_id(&self) -> &str {
        &self.identity.record_id
    }
    pub(crate) fn root_key(&self) -> &str {
        &self.identity.root_key
    }
    pub fn workspace_root(&self) -> &str {
        &self.workspace_root
    }
    /// The topology inputs of path-only derived state such as producer state.
    pub fn state_topology(&self) -> (&topology::TopologyRoots, &topology::WorkspaceIdentity) {
        (&self.roots, &self.identity)
    }
    pub fn recorded_index_options(&self) -> Result<Option<crate::model::IndexOptions>> {
        (|| {
            let mut db = self.cache()?;
            let file = db.file_id();
            let tx = storage_result(db.transaction())?;
            begin_read_snapshot(
                &tx,
                &self.roots.index_db(&self.identity),
                Duration::from_secs(5),
            )?;
            let schema: u32 =
                storage_result(tx.pragma_query_value(None, "user_version", |row| row.get(0)))?;
            if schema != DATABASE_SCHEMA_VERSION {
                return Ok(None);
            }
            // One snapshot must bind the shape, revision and options. A fresh v8
            // bootstrap has no options or evidence; a published revision never may.
            validate_cache_shape(&tx)?;
            if self
                .recovery_baseline_scoped(&tx, PairedManifestScope::Preflight, Some(file))?
                .pin
                .is_none()
            {
                return Ok(None);
            }
            let revision: i64 = storage_result(tx.query_row(
                "SELECT index_revision FROM index_metadata WHERE singleton=1",
                [],
                |row| row.get(0),
            ))?;
            if revision == 0 {
                validate_v8_bootstrap(&tx)?;
                return Ok(None);
            }
            let payload: Option<String> = storage_result(tx.query_row(
                "SELECT reconcile_options FROM index_metadata WHERE singleton=1",
                [],
                |row| row.get(0),
            ))?;
            let payload = payload.ok_or_else(|| {
                ControlIntegrity("incompatible_index: missing reconcile options".into())
            })?;
            let options: crate::model::ReconcileOptions = serde_json::from_str(&payload)
                .context(SelectedIntegrity(
                    "incompatible_index: stored JSON decode failed".into(),
                ))
                .context("incompatible_index: invalid reconcile options")?;
            selected_ensure!(
                json(&options)? == payload && options.version == 2,
                "incompatible_index: unsupported reconcile options"
            );
            let mut result =
                crate::model::IndexOptions::new(Path::new(&self.workspace_root).to_owned());
            result.max_file_bytes = options.max_file_bytes;
            Ok(Some(result))
        })()
        .map_err(|error| self.report_index_failure(error))
    }
    pub fn verify_root(&self) -> Result<()> {
        self.identity.verify()
    }
    /// Called after the checkout's worker streams stop and its last read ends.
    /// Other Store users may still hold a connection: defer that exact witness
    /// until its protected connection closes, never discard their fcntl locks.
    pub(crate) fn retire_checkout_sqlite_witnesses(&self) {
        let mut registry = sqlite_witnesses().lock().unwrap_or_else(|e| e.into_inner());
        for path in [
            self.roots.index_db(&self.identity),
            self.roots.requests_db(&self.identity),
        ] {
            registry.retired.insert(path.clone());
            clean_retired_sqlite_witness(&mut registry, &path);
        }
    }

    pub(crate) fn root_path_replaced(&self) -> Result<bool> {
        self.identity.root_path_replaced()
    }
    pub(crate) fn is_root_replaced(&self) -> bool {
        self.disposition() == RecoveryDisposition::RootReplaced
    }
    pub(crate) fn is_ready_disposition(&self) -> bool {
        self.disposition() == RecoveryDisposition::Ready
    }
    pub(crate) fn is_recreate_pending(&self) -> bool {
        matches!(
            self.disposition(),
            RecoveryDisposition::RecreatePending | RecoveryDisposition::RootReplaced
        ) && self.recovery_required.load(Ordering::Acquire)
    }
    pub(crate) fn recreate_pending_writer_session<C: AdmittedCapture, S: SpoolReader>(
        &self,
        options: &crate::model::IndexOptions,
        cancel: &CancelFlag,
        capture_and_spool: &mut RecreateCapture<'_, C, S>,
    ) -> Result<(IndexPin, Arc<topology::WriterSession>)> {
        ensure!(
            self.is_recreate_pending(),
            "recovery_required: exceptional recreation not classified"
        );
        // The queue's protected open rolls back a hot journal. No replacement
        // publication or claim is admitted until every foreign-root row is
        // confirmed terminal by a separate queue reread.
        self.settle_foreign_root_requests()?;
        let exclusive = self.index_use_exclusive()?;
        let mut writer = self
            .roots
            .writer_under_exclusive(self.identity.clone(), exclusive)?;
        #[cfg(test)]
        self.test_exclusive_recovery_hook.run();
        let pin = self.recreate_index_exclusive(options, &mut writer, cancel, capture_and_spool)?;
        let session = Arc::new(topology::WriterSession::writer(writer));
        self.verify_writer_session(&session)?;
        ensure!(
            self.status()?.revision == pin,
            "index_not_ready: exceptional recovery pair not admitted"
        );
        self.attest_post_acquisition_reconciliation(&session, pin)?;
        Ok((pin, session))
    }
    pub(crate) fn verify_writer_session(&self, session: &topology::WriterSession) -> Result<()> {
        session.belongs_to(&self.identity)
    }
    /// Mint a claim proof only from a selected post-COMMIT revision carrying
    /// this exact synced leader incarnation. Merely acquiring EX cannot mint it.
    pub(crate) fn attest_post_acquisition_reconciliation(
        &self,
        session: &topology::WriterSession,
        committed_pin: IndexPin,
    ) -> Result<()> {
        self.verify_writer_session(session)?;
        self.attest_post_acquisition_reconciliation_guard(session.writer_guard()?, committed_pin)
    }
    /// The public full-native publication API also performs a complete guarded
    /// capture and COMMIT. Its callers must receive the same claim authority as
    /// coordinator callers, including an already-held daemon owner.
    fn attest_post_acquisition_reconciliation_guard(
        &self,
        writer: &topology::WriterGuard,
        committed_pin: IndexPin,
    ) -> Result<()> {
        writer.belongs_to(&self.identity)?;
        self.adopt_root_device(writer)?;
        let db = self.cache()?;
        storage_result(db.execute_batch("BEGIN DEFERRED"))?;
        begin_read_snapshot(
            &db,
            &self.roots.index_db(&self.identity),
            Duration::from_secs(5),
        )?;
        let selected = self.read_revision_for(&db, Some(committed_pin), true)?;
        ensure!(
            selected.pin == committed_pin,
            "index_not_ready: mandatory writer reconciliation not committed"
        );
        self.identity.verify()?;
        writer.belongs_to(&self.identity)?;
        *self.reconciled_writer.lock().unwrap() = Some(writer.incarnation);
        self.recovery_required.store(false, Ordering::Release);
        Ok(())
    }
    /// Rewrite a stored `root_device` that differs from the captured root only in device
    /// (#813). APFS renumbers `st_dev` across reboots; spelling and inode are the persisted
    /// identity, so the index is the same root's and is kept. One UPDATE, so it is atomic;
    /// a stored identity of another spelling or inode is left for the root checks to refuse.
    ///
    /// It writes only when the stored device differs (#1245). An UPDATE that matches no row
    /// still takes the write lock, and in rollback-journal mode that waits out every reader
    /// while holding new readers out. This daemon is the only writer and the UPDATE keeps its
    /// own guard, so a race between the look and the write can only make the write a no-op.
    fn adopt_root_device(&self, writer: &topology::WriterGuard) -> Result<()> {
        writer.belongs_to(&self.identity)?;
        let device = self.identity.device.to_string();
        let inode = self.identity.inode.to_string();
        let differs: bool = storage_result(self.cache()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM index_metadata WHERE singleton=1 AND root_spelling=?2 AND root_inode=?3 AND root_device<>?1)",
            params![device, self.workspace_root, inode],
            |row| row.get(0),
        ))?;
        if !differs {
            return Ok(());
        }
        let _intent = self.write_intent();
        let db = self.cache_write()?;
        storage_result(db.execute(
            "UPDATE index_metadata SET root_device=?1 WHERE singleton=1 AND root_spelling=?2 AND root_inode=?3 AND root_device<>?1",
            params![device, self.workspace_root, inode],
        ))?;
        Ok(())
    }
    /// The public Store::claim_request entry point must refuse pre-COMMIT
    /// claims, including the leader's own request and direct API callers.
    pub(crate) fn verify_committed_writer_claim(
        &self,
        session: &topology::WriterSession,
    ) -> Result<()> {
        self.verify_writer_session(session)?;
        if *self.reconciled_writer.lock().unwrap() != Some(session.incarnation()) {
            return Err(
                topology::IndexNotReady::new("mandatory reconciliation not committed").into(),
            );
        }
        self.verify_writer_session(session)
    }
    fn compose_selected_class_catalog(
        graph: &Graph,
        extractions: &BTreeMap<String, crate::model::FileExtraction>,
        limits: crate::class_catalog::Limits,
    ) -> Result<crate::class_catalog::Catalog> {
        // The local graph materializes only the changed document's nodes.
        // Apply the unchanged class cap to the selected FULL revision's
        // authenticated prior+delta symbol count, not graph.nodes.len().
        crate::class_catalog::Catalog::compose(
            &extractions.values().cloned().collect::<Vec<_>>(),
            graph.files.len(),
            graph.stats.symbols,
            limits,
        )
    }

    #[allow(dead_code)] // Internal diagnostics; exercised by the writer-lock regression test.
    pub(crate) fn last_writer_counters(&self) -> Option<WriterCounters> {
        *self.writer_counters.lock().unwrap()
    }

    /// Release CLI evidence for the last successful publication. Counts are
    /// SQLite bound values, not whole-database payloads or file-system bytes.
    pub fn last_writer_diagnostic(&self) -> Option<String> {
        let counters = (*self.writer_counters.lock().unwrap())?;
        Some(format!(
            "index-writer manifest_rows={} manifest_bind_bytes={} native_rows={} native_bind_bytes={} graph_rows={} graph_bind_bytes={} class_rows={} class_bind_bytes={} total_rows={} total_bind_bytes={} reused_occurrence_reads={}",
            counters.manifest.rows,
            counters.manifest.bytes,
            counters.native.rows,
            counters.native.bytes,
            counters.graph.rows,
            counters.graph.bytes,
            counters.class.rows,
            counters.class.bytes,
            counters.total.rows,
            counters.total.bytes,
            counters.reused_occurrence_reads,
        ))
    }
    #[cfg(test)]
    pub(crate) fn set_native_spool_hook(&self, hook: impl FnOnce() + Send + 'static) {
        self.test_native_spool_hook.set(hook);
    }

    /// Existing private scratch directory for an unpublished full-document spool.
    /// Only Store activation provisions this topology.
    pub(crate) fn native_spool_dir(&self) -> Result<std::path::PathBuf> {
        #[cfg(test)]
        self.test_native_spool_hook.run();
        // The coordinator already owns SH or recovery EX. A second SH
        // admission would conflict with its own exclusive recovery lock.
        self.roots.existing_index_dir(&self.identity)
    }

    /// Directory that holds per-operation semantic stages: the existing index directory.
    pub(crate) fn semantic_stage_parent(&self) -> Result<std::path::PathBuf> {
        self.roots.existing_index_dir(&self.identity)
    }

    /// The canonical private directory of one generated batch: a run directory or a pickup
    /// directory under the producer state directory. The worker derives every generated input
    /// root here; no caller-supplied path is ever a root.
    pub fn producer_generation_dir(
        &self,
        origin: crate::semantic_batch::origin::GenerationOrigin,
        generation_id: &str,
    ) -> Result<std::path::PathBuf> {
        ensure!(
            generation_id.len() == 32
                && generation_id
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "invalid_request: generation directory"
        );
        self.roots
            .producer_state_dir(&self.identity)
            .join(origin.subdir())
            .join(generation_id)
            .canonicalize()
            .map_err(|_| anyhow::anyhow!("invalid_request: generation directory"))
    }

    /// The generation directories named by queued or running generated imports, which the
    /// producer state sweep must keep.
    pub fn pending_generation_dirs(
        &self,
    ) -> Result<std::collections::BTreeSet<std::path::PathBuf>> {
        let mut dirs = std::collections::BTreeSet::new();
        for (origin, id) in self.pending_generation_ids()? {
            if let Ok(dir) = self.producer_generation_dir(origin, &id) {
                dirs.insert(dir);
            }
        }
        Ok(dirs)
    }

    pub(crate) fn begin_writer_publication(&self, session: &topology::WriterSession) -> Result<()> {
        // A routine capture does not invalidate the committed head. Public
        // readers keep their own selected snapshot while the writer prepares
        // the next revision; only actual recovery closes that read path.
        // Claim authority still requires the separate reconciled-leader proof.
        self.verify_writer_session(session)
    }
    /// Admit one validated committed head on the daemon's selected SQLite
    /// snapshot. The root and selected revision are rechecked at finish.
    pub fn evidence_response_daemon_local(&self) -> Result<EvidenceResponse> {
        (|| {
            self.ensure_evidence_admissible()?;
            let db = self.open_evidence_snapshot()?;
            self.admit_evidence(db)
        })()
        .map_err(|error| self.report_index_failure(error))
    }
    fn ensure_evidence_admissible(&self) -> Result<()> {
        if self.is_recreate_pending() && self.obsolete_format_marker.lock().unwrap().is_some() {
            return Err(topology::IndexNotReady::new(RECREATING_AFTER_UPGRADE).into());
        }
        if self.disposition() == RecoveryDisposition::UpgradePending || self.is_recreate_pending() {
            return Err(
                topology::IndexNotReady::new("exceptional index reconciliation pending").into(),
            );
        }
        self.identity.verify()
    }
    /// A read-only index connection inside a deferred transaction that holds its snapshot.
    fn open_evidence_snapshot(&self) -> Result<IndexConnection> {
        #[cfg(test)]
        self.test_before_evidence_snapshot_hook.run();
        let db = self
            .cache()
            .map_err(|error| self.report_index_failure(error))?;
        storage_result(db.execute_batch("BEGIN DEFERRED"))?;
        begin_read_snapshot(
            &db,
            &self.roots.index_db(&self.identity),
            Duration::from_secs(5),
        )?;
        Ok(db)
    }
    fn admit_evidence(&self, db: IndexConnection) -> Result<EvidenceResponse> {
        let schema: u32 =
            storage_result(db.pragma_query_value(None, "user_version", |row| row.get(0)))?;
        if schema != DATABASE_SCHEMA_VERSION {
            return Err(topology::IndexNotReady::new("reconciliation required").into());
        }
        let selected = self.read_revision_for(&db, None, true)?;
        self.identity.verify()?;
        let mut store = self.clone();
        store.admitted = Some((selected.pin, selected.headers));
        let optional_recovery = OptionalRecovery::new(&store);
        Ok(EvidenceResponse {
            store,
            db,
            fence: ReadFence(selected.pin),
            optional_recovery,
            stable_lookup_keys: std::cell::RefCell::new(BTreeMap::new()),
            auto_run: AutoRunLabels::default(),
        })
    }

    pub fn evidence_response(&self) -> Result<EvidenceResponse> {
        self.evidence_response_daemon_local()
    }

    /// Where this checkout's index database is, for tests that edit it directly.
    #[cfg(test)]
    pub(crate) fn index_db_path_for_tests(&self) -> std::path::PathBuf {
        self.roots.index_db(&self.identity)
    }

    #[cfg(test)]
    pub(crate) fn set_metrics_document_hook(
        &self,
        hook: impl Fn(&str, MetricsDocumentStage) + Send + Sync + 'static,
    ) {
        *self.test_metrics_document_hook.lock().unwrap() = Some(Arc::new(hook));
    }
    #[cfg(test)]
    pub(crate) fn run_metrics_document_hook(&self, path: &str, stage: MetricsDocumentStage) {
        let hook = self.test_metrics_document_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(path, stage);
        }
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn metrics_memo_entries_for_tests(&self) -> usize {
        self.metrics_memo.lock().unwrap().len()
    }

    pub(crate) fn with_evidence<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.with_evidence_hook(read, || Ok(()))
    }
    fn with_evidence_hook<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T>,
        before_finish: impl FnOnce() -> Result<()>,
    ) -> Result<T> {
        self.with_evidence_observed(read, before_finish, |_| {})
    }
    fn with_evidence_observed<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T>,
        before_finish: impl FnOnce() -> Result<()>,
        observe_finish: impl FnOnce(&Result<()>),
    ) -> Result<T> {
        self.with_evidence_response(|response| read(&response.db), before_finish, observe_finish)
    }
    /// `with_evidence`, reading through the response's own Store, which shares
    /// the admitted revision's header values with reads of the same pin.
    fn with_evidence_response<T>(
        &self,
        read: impl FnOnce(&EvidenceResponse) -> Result<T>,
        before_finish: impl FnOnce() -> Result<()>,
        observe_finish: impl FnOnce(&Result<()>),
    ) -> Result<T> {
        self.finish_evidence_response(
            self.evidence_response()?,
            read,
            before_finish,
            observe_finish,
        )
    }
    fn finish_evidence_response<T>(
        &self,
        response: EvidenceResponse,
        read: impl FnOnce(&EvidenceResponse) -> Result<T>,
        before_finish: impl FnOnce() -> Result<()>,
        observe_finish: impl FnOnce(&Result<()>),
    ) -> Result<T> {
        let value = read(&response).map_err(|error| self.report_index_failure(error));
        let hook = before_finish();
        let fence = response.finish(());
        observe_finish(&fence);
        match value {
            Err(error) => Err(error),
            Ok(value) => {
                hook?;
                fence?;
                Ok(value)
            }
        }
    }
    pub fn status(&self) -> Result<IndexStatus> {
        self.status_with_open_hook(|_| Ok(()))
    }
    // Private barrier after the admission check, before the read transaction.
    // A second SQLite connection can add DDL here in regression tests.
    fn status_with_open_hook(
        &self,
        before_snapshot: impl FnOnce(&Connection) -> Result<()>,
    ) -> Result<IndexStatus> {
        self.ensure_not_recreate_pending()?;
        let db = self
            .cache()
            .map_err(|error| self.report_index_failure(error))?;
        before_snapshot(&db)?;
        drop(db);
        self.with_evidence(|db| {
            let status = self.read_status(db)?;
            self.status_with_semantics(db, status)
        })
    }
    pub fn publish(
        &self,
        graph: &Graph,
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let _ = (graph, leader, expected_revision, cancel);
        anyhow::bail!("native_evidence_required: graph-only publication refused")
    }
    pub fn publish_captured(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let _ = (graph, capture, leader, expected_revision, cancel);
        anyhow::bail!("native_evidence_required: captured graph-only publication refused")
    }
    pub fn publish_native(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let pin = self.publish_native_expected(
            graph,
            capture,
            native,
            leader,
            ExpectedPublication::Pin(expected_revision),
            cancel,
            false,
        )?;
        self.attest_post_acquisition_reconciliation_guard(leader, pin)?;
        Ok(pin)
    }
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn publish_native_recovery_for_tests(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let expected = self.publication_index_baseline()?;
        let pin = self.publish_native_expected(
            graph,
            capture,
            native,
            leader,
            ExpectedPublication::Recovery(Box::new(expected)),
            cancel,
            false,
        )?;
        self.attest_post_acquisition_reconciliation_guard(leader, pin)?;
        Ok(pin)
    }
    /// Publishes one joined batch as the next revision: raw rows, semantic rows, selection and
    /// report in a single transaction against `expected`.
    pub fn publish_semantic_batch(
        &self,
        joined: &batch_input::JoinedBatch,
        stage: &mut crate::store::staging::Stage,
        expected: IndexPin,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        self.publish_semantic_batch_inner(joined, stage, expected, leader, cancel, |_| Ok(()), None)
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_semantic_batch_with_fault_for_tests(
        &self,
        joined: &batch_input::JoinedBatch,
        stage: &mut crate::store::staging::Stage,
        expected: IndexPin,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        fault: BatchPublishFault,
    ) -> Result<IndexPin> {
        let loss = match fault {
            BatchPublishFault::CommitLostAfterCommit => Some(CommitLoss::After),
            BatchPublishFault::CommitLostBeforeCommit => Some(CommitLoss::Before),
            BatchPublishFault::CommitBusyBeforeCommit => Some(CommitLoss::BusyBefore),
            _ => None,
        };
        self.publish_semantic_batch_inner(
            joined,
            stage,
            expected,
            leader,
            cancel,
            |db| {
                match fault {
                    BatchPublishFault::PrecommitCancel => {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed)
                    }
                    BatchPublishFault::SqlFault => {
                        db.execute(
                            "INSERT INTO semantic_import_reports(revision_id) VALUES ('forced-sql-fault')",
                            [],
                        )?;
                    }
                    BatchPublishFault::InsertDiskFull => {
                        db.execute("CREATE TABLE full_probe(payload BLOB)", [])?;
                        let pages: i64 = db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
                        let limit: i64 =
                            db.query_row("PRAGMA max_page_count", [], |row| row.get(0))?;
                        db.query_row(&format!("PRAGMA max_page_count={pages}"), [], |_| Ok(()))?;
                        let inserted =
                            db.execute("INSERT INTO full_probe VALUES (zeroblob(1 << 22))", []);
                        db.query_row(&format!("PRAGMA max_page_count={limit}"), [], |_| Ok(()))?;
                        inserted?;
                    }
                    _ => {}
                }
                Ok(())
            },
            loss,
        )
    }

    /// Publishes like `publish_semantic_batch` and lets `observe` read the writer connection just
    /// before commit.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_semantic_batch_observing_for_tests(
        &self,
        joined: &batch_input::JoinedBatch,
        stage: &mut crate::store::staging::Stage,
        expected: IndexPin,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        observe: impl FnOnce(&Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        let mut observe = Some(observe);
        self.publish_semantic_batch_inner(
            joined,
            stage,
            expected,
            leader,
            cancel,
            |db| observe.take().map_or(Ok(()), |observe| observe(db)),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_semantic_batch_inner(
        &self,
        joined: &batch_input::JoinedBatch,
        stage: &mut crate::store::staging::Stage,
        expected: IndexPin,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        before_commit: impl FnMut(&Connection) -> Result<()>,
        commit_loss: Option<CommitLoss>,
    ) -> Result<IndexPin> {
        self.publish_semantic_batch_statements(
            joined,
            stage,
            expected,
            leader,
            cancel,
            before_commit,
            commit_loss,
        )
        .map_err(typed_storage_full)
    }

    /// The pre-write transactions of one batch publication on writer connection `db` (#995).
    fn prewrite_transactions<'a>(&'a self, db: &'a Connection) -> PrewriteTransactions<'a> {
        #[allow(unused_mut)]
        let mut chunk_rows = PREWRITE_CHUNK_ROWS;
        #[cfg(feature = "test-support")]
        {
            let rows = self.prewrite_chunk_rows.load(Ordering::Acquire);
            if rows > 0 {
                chunk_rows = rows;
            }
        }
        PrewriteTransactions {
            db,
            gate: &self.publication_gate,
            documents: 0,
            chunk_rows,
            open: std::cell::RefCell::new(None),
            #[cfg(feature = "test-support")]
            hook: &self.batch_prewrite_hook,
        }
    }

    #[cfg(feature = "test-support")]
    fn run_batch_prewrite_hook(&self, stage: BatchPrewriteStage) -> Result<()> {
        match self.batch_prewrite_hook.lock().unwrap().as_mut() {
            Some(hook) => hook(stage),
            None => Ok(()),
        }
    }

    /// What a batch publication checks against the head and the attached stage before it
    /// writes: once in its first pre-write transaction and again in its publishing transaction,
    /// whose exact-head check is the publication's compare-and-swap (#995).
    fn batch_publication_admission(
        &self,
        db: &Connection,
        joined: &batch_input::JoinedBatch,
        expected: IndexPin,
    ) -> Result<BatchAdmission> {
        use crate::batch_descriptor::Descriptor;
        let current = self.recovery_baseline_preflight(db)?;
        ensure!(
            current.pin == Some(expected),
            "revision conflict: semantic batch destination changed"
        );
        let (header_sha, descriptor_bytes): (String, Vec<u8>) = db.query_row(
            "SELECT descriptor_sha256,descriptor_bytes FROM stage.header",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let attempt: i64 =
            db.query_row("SELECT attempt FROM stage.join_state", [], |row| row.get(0))?;
        ensure!(
            attempt == joined.attempt() && header_sha == joined.descriptor_sha256(),
            "joined batch superseded by a later join attempt"
        );
        let descriptor = Descriptor::parse(&descriptor_bytes)?;
        let documents = usize::try_from(descriptor.totals.source_documents).unwrap_or(usize::MAX);
        let producer = descriptor.check_producer()?.producer();
        let old_key = semantic_pin_key(expected);
        let head_native: String = db.query_row(
            "SELECT native_revision_id FROM native_revisions WHERE id=?1",
            [&old_key],
            |row| row.get(0),
        )?;
        ensure!(
            head_native == joined.destination_revision_id(),
            "revision conflict: semantic batch destination changed"
        );
        let captured_key = semantic_pin_key(joined.captured_pin());
        let retained: Option<String> = db
            .query_row(
                "SELECT native_revision_id FROM native_revisions r WHERE id=?1 AND source_set_id=?2 AND NOT EXISTS(SELECT 1 FROM revision_capture_inputs WHERE revision_id=r.id AND input_key IN ('__released:v1','__pending_release:v1'))",
                params![captured_key, descriptor.source_set.id],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            retained.as_deref() == Some(descriptor.source_revision.as_str()),
            "capture_unavailable: captured revision not retained"
        );
        // A delta's base must still be the base of the producer's selection at the head,
        // on every attempt and in the publishing transaction (#1416 strict basis).
        let base: Option<i64> = db
            .query_row("SELECT batch_id FROM stage.delta_base", [], |row| {
                row.get(0)
            })
            .optional()?;
        ensure!(
            base.is_some() == descriptor.delta.is_some(),
            "delta stage does not match its descriptor"
        );
        let delta = match base {
            Some(base_batch_id) => {
                if delta_batch::selection_base(db, &old_key, &producer.id)? != Some(base_batch_id) {
                    anyhow::bail!(crate::semantic_batch::delta::BASE_BATCH_CHANGED);
                }
                let (base_captured_key, deltas_on_base) =
                    delta_batch::delta_selection(db, &old_key, &producer.id, base_batch_id)?;
                Some(DeltaPublication {
                    base_batch_id,
                    base_captured_key,
                    deltas_on_base,
                })
            }
            None => None,
        };
        Ok(BatchAdmission {
            descriptor,
            descriptor_bytes,
            header_sha,
            producer,
            old_key,
            captured_key,
            documents,
            delta,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_semantic_batch_statements(
        &self,
        joined: &batch_input::JoinedBatch,
        stage: &mut crate::store::staging::Stage,
        expected: IndexPin,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        mut before_commit: impl FnMut(&Connection) -> Result<()>,
        commit_loss: Option<CommitLoss>,
    ) -> Result<IndexPin> {
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        check_cancel(cancel)?;
        ensure!(
            joined.destination_pin() == expected,
            "revision conflict: semantic batch destination changed"
        );
        let report_json = serde_json::to_string(joined.report())?;
        ensure!(
            report_json.len() <= 1024 * 1024,
            "semantic import report exceeds response bound"
        );
        let batch_limits = self.batch_publication_limits();
        // No handle on stage.db may exist while the writer has it attached.
        stage.release_connection();
        let stage_uri = stage_attach_uri(&stage.db_path());
        // Declared before the connection and its transaction, so it drops after both (#1245).
        let _intent = self.write_intent();
        let conn = self.cache_write()?;
        let db: &Connection = &conn;
        let cache_kib = i64::try_from(crate::semantic_batch::limits::BATCH_WRITER_CACHE_KIB)?;
        storage_result(db.pragma_update(None, "cache_size", -cache_kib))?;
        storage_result(db.execute("ATTACH DATABASE ?1 AS stage", [&stage_uri]))?;
        let attachment = StageAttachment(db);
        let retained_state = self.attach_retention(db)?;
        storage_result(db.pragma_update(
            Some("stage"),
            "cache_size",
            -i64::try_from(crate::semantic_batch::limits::STAGE_ATTACH_CACHE_KIB)?,
        ))?;
        let gate = || -> Result<()> {
            check_cancel(cancel)?;
            stage.budget(&batch_limits).check()?;
            Ok(())
        };
        let mut timer = crate::diagnostic_markers::PhaseTimer::new("publish");
        // #995: everything no revision names yet, the raw batch and the documents' payloads,
        // commits first in short transactions, so readers of the prior head wait out only
        // those COMMITs. The publishing transaction below names them.
        let mut prewrite = self.prewrite_transactions(db);
        prewrite.begin()?;
        let admitted = self.batch_publication_admission(db, joined, expected)?;
        let documents = admitted.documents;
        prewrite.documents = documents;
        // The producer rows every payload names.
        write_producer_identity(db, &admitted.producer)?;
        let plans = {
            let (descriptor, header_sha, descriptor_bytes) = (
                &admitted.descriptor,
                &admitted.header_sha,
                &admitted.descriptor_bytes,
            );
            gate()?;
            let batch_id = prewrite_raw_rows(
                &prewrite,
                stage,
                descriptor,
                descriptor_bytes,
                header_sha,
                admitted.delta.as_ref().map(|delta| delta.base_batch_id),
                &gate,
            )?;
            timer.mark("raw_rows");
            gate()?;
            let plans = prewrite_staged_semantic(
                &prewrite,
                &admitted.old_key,
                &admitted.producer,
                PayloadBatch {
                    batch: batch_id,
                    captured_pin: &admitted.captured_key,
                    base: admitted
                        .delta
                        .as_ref()
                        .map(|delta| (delta.base_batch_id, delta.base_captured_key.as_str())),
                },
                &self.payload_key_inputs(),
                &gate,
            )?;
            prewrite.commit()?;
            timer.mark("staged_semantic");
            (batch_id, plans)
        };
        let (batch_id, plans) = plans;
        drop(prewrite);
        #[cfg(feature = "test-support")]
        self.run_batch_prewrite_hook(BatchPrewriteStage::Prewritten)?;
        // Declared before the transaction so it drops after it: on an error or unwind the
        // mark stays set until the rollback has released the lock (#905). The transaction
        // writes only the manifest, freshness, selection and revision rows, so it is marked
        // only if it spills.
        let mut blocked = ReadersBlockedWatch::new(&self.publication_gate, documents);
        let tx = storage_result(Transaction::new_unchecked(
            db,
            TransactionBehavior::Immediate,
        ))?;
        let BatchAdmission {
            descriptor,
            header_sha,
            producer,
            old_key,
            captured_key,
            delta,
            ..
        } = self.batch_publication_admission(&tx, joined, expected)?;
        gate()?;
        let next = IndexPin {
            index_generation: expected.index_generation,
            index_revision: expected
                .index_revision
                .checked_add(1)
                .filter(|n| *n <= 9_007_199_254_740_991)
                .context("revision overflow")?,
        };
        let next_key = semantic_pin_key(next);
        tx.execute("INSERT INTO native_revisions SELECT ?1,source_set_id,toolchain_hash,config_hash,dependency_hash,native_revision_id,source_inventory,dependency_observations,retained_toolchain,retained_config,retained_dependencies,reconcile_options,class_warnings,class_truncated,graph_stats,graph_diagnostics,?2 FROM native_revisions WHERE id=?3",params![next_key,next.index_revision as i64,old_key])?;
        tx.execute("INSERT INTO revision_documents SELECT ?1,language,path,vid,gid,cid,capture_stat,coverage_requested,coverage_selected,coverage_state,coverage_diagnostic,ordinal,class_complete FROM revision_documents WHERE revision_id=?2",params![next_key,old_key])?;
        tx.execute("INSERT INTO revision_capture_inputs SELECT ?1,input_key,payload FROM revision_capture_inputs WHERE revision_id=?2",params![next_key,old_key])?;
        let (producer_sha, binding_sha) = revision_producer_binding(&tx, &next_key)?;
        tx.execute(
            "INSERT INTO revision_producer_bindings VALUES(?1,?2,?3)",
            params![next_key, producer_sha, binding_sha],
        )?;
        gate()?;
        tx.execute("INSERT INTO semantic_revision_producers SELECT ?1,id,version,context_mode,context_trust,context_input_hash FROM semantic_revision_producers WHERE revision_id=?2 AND id<>?3",params![next_key,old_key,producer.id])?;
        tx.execute("INSERT INTO semantic_requested_producers SELECT ?1,id,version,executable_hash FROM semantic_requested_producers WHERE revision_id=?2 AND id<>?3",params![next_key,old_key,producer.id])?;
        tx.execute("INSERT INTO semantic_requested_producer_languages SELECT ?1,id,language,ordinal FROM semantic_requested_producer_languages WHERE revision_id=?2 AND id<>?3",params![next_key,old_key,producer.id])?;
        tx.execute("INSERT INTO semantic_revision_raw_selections SELECT ?1,producer_id,batch_id,captured_pin,base_batch_id,base_captured_pin,deltas_on_base FROM semantic_revision_raw_selections WHERE revision_id=?2 AND producer_id<>?3",params![next_key,old_key,producer.id])?;
        copy_semantic_manifest(&tx, &old_key, &next_key, true, Some(&producer.id))?;
        write_producer_descriptor(&tx, &next_key, &producer)?;
        tx.execute(
            "INSERT INTO semantic_requested_producers VALUES(?1,?2,?3,?4)",
            params![
                next_key,
                producer.id,
                producer.version,
                producer.executable_hash
            ],
        )?;
        for (ordinal, language) in producer.languages.iter().enumerate() {
            tx.execute(
                "INSERT INTO semantic_requested_producer_languages VALUES(?1,?2,?3,?4)",
                params![
                    next_key,
                    producer.id,
                    semantic_variant(language)?,
                    ordinal as i64
                ],
            )?;
        }
        gate()?;
        timer.mark("revision_copy");
        for plan in &plans {
            write_coverage_manifest(&tx, &next_key, plan)?;
        }
        publish_delta_copies(&tx, &next_key, &producer.id)?;
        timer.mark("coverage_manifest");
        blocked.check(&tx);
        tx.execute(
            "INSERT INTO semantic_revision_raw_selections VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                next_key,
                producer.id,
                batch_id,
                captured_key,
                delta.as_ref().map(|delta| delta.base_batch_id),
                delta.as_ref().map(|delta| delta.base_captured_key.as_str()),
                delta.as_ref().map_or(0, |delta| delta.deltas_on_base),
            ],
        )?;
        tx.execute("INSERT INTO semantic_import_reports(revision_id,producer_id,report_json) VALUES(?1,?2,?3)",params![next_key,producer.id,report_json])?;
        tx.execute("INSERT INTO semantic_import_reports SELECT ?1,producer_id,report_json FROM semantic_import_reports WHERE revision_id=?2 AND producer_id<>?3",params![next_key,old_key,producer.id])?;
        native_first::copy_projection_except(&tx, &old_key, &next_key, &producer.id)?;
        timer.mark("projection_copy");
        native_first::context::publish(self, &tx, &next_key, &producer.id, &descriptor, cancel)?;
        timer.mark("context_publish");
        native_first::context::validate(&tx, &next_key)?;
        timer.mark("context_validate");
        semantic_retention::copy(&tx, &old_key, &next_key, Some(&producer.id))?;
        for language in &descriptor.producer.languages {
            tx.execute("DELETE FROM semantic_reimport WHERE revision_id=?1 AND producer='' AND language=?2",params![next_key,language])?;
        }
        producer_retention::publish_run(&tx, &retained_state, &descriptor, &header_sha)?;
        search::publish_head(&tx, &next_key)?;
        let published_at = self.retention_time()?;
        stamp_predecessor(&tx, &old_key, published_at.as_secs() as i64)?;
        tx.execute("UPDATE index_metadata SET index_revision=?1,indexed_at=?2 WHERE singleton=1 AND index_generation=?3 AND index_revision=?4", params![next.index_revision as i64,published_at.as_millis().to_string(),expected.index_generation.to_string(),expected.index_revision as i64])?;
        gate()?;
        before_commit(&tx)?;
        leader.verify()?;
        self.identity.verify()?;
        check_cancel(cancel)?;
        blocked.check(&tx);
        #[cfg(all(feature = "test-support", unix))]
        if let Some(path) = std::env::var_os("TRELLIS_TEST_SEMANTIC_PAUSE_BEFORE_COMMIT_SOCKET") {
            use std::os::unix::net::UnixListener;
            let path = std::path::PathBuf::from(path);
            if !path.exists() {
                let listener = UnixListener::bind(&path)?;
                std::fs::write(path.with_extension("ready"), [])?;
                let (_stream, _) = listener.accept()?;
            }
        }
        #[allow(unused_mut)]
        let mut loss = commit_loss;
        #[cfg(feature = "test-support")]
        if loss.is_none()
            && std::env::var_os("TRELLIS_TEST_SEMANTIC_AMBIGUOUS_COMMIT").is_some_and(|marker| {
                let marker = std::path::PathBuf::from(marker);
                !marker.exists() && std::fs::write(marker, b"semantic commit succeeded").is_ok()
            })
        {
            loss = Some(CommitLoss::After);
        }
        #[cfg(feature = "test-support")]
        if loss.is_none()
            && std::env::var_os("TRELLIS_TEST_SEMANTIC_COMMIT_BUSY").is_some_and(|marker| {
                let marker = std::path::PathBuf::from(marker);
                !marker.exists() && std::fs::write(marker, b"semantic commit busy").is_ok()
            })
        {
            loss = Some(CommitLoss::BusyBefore);
        }
        #[cfg(feature = "test-support")]
        if loss.is_none()
            && std::env::var_os("TRELLIS_TEST_SEMANTIC_COMMIT_DISK_FULL").is_some_and(|marker| {
                let marker = std::path::PathBuf::from(marker);
                !marker.exists() && std::fs::write(marker, b"semantic commit disk full").is_ok()
            })
        {
            loss = Some(CommitLoss::DiskFullBefore);
        }
        let committed = match loss {
            Some(CommitLoss::DiskFullBefore) => {
                drop(tx);
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
                    Some("database or disk is full".into()),
                )
                .into())
            }
            Some(CommitLoss::Before) => {
                drop(tx);
                Err(anyhow::anyhow!("semantic batch commit result lost"))
            }
            Some(CommitLoss::BusyBefore) => {
                drop(tx);
                Err(topology::StorageBusy.into())
            }
            _ => {
                let outcome = storage_result(tx.commit());
                if outcome.is_ok() && loss == Some(CommitLoss::After) {
                    Err(anyhow::anyhow!("semantic batch commit result lost"))
                } else {
                    outcome
                }
            }
        };
        timer.mark("retention_and_commit");
        match committed {
            Ok(()) => Ok(next),
            Err(commit_error) => {
                drop(attachment);
                drop(conn);
                // The transaction has ended: its own settlement read is ordinary contention.
                drop(blocked);
                let state = self.batch_commit_state(expected, next, joined.descriptor_sha256())?;
                match state {
                    BatchCommitState::Committed => Ok(next),
                    // A rolled-back COMMIT that failed from contention stays typed
                    // `storage_busy`, so the request is requeued rather than re-joined, which
                    // would charge the shared lookup budget again.
                    BatchCommitState::RolledBack if transient_storage_contention(&commit_error) => {
                        Err(commit_error)
                    }
                    // A full disk or I/O error rolled the COMMIT back. Re-joining cannot help,
                    // so the request fails with the real cause and the prior head stays.
                    BatchCommitState::RolledBack if storage_fault(&commit_error) => {
                        Err(commit_error.context("semantic batch commit rolled back"))
                    }
                    BatchCommitState::RolledBack => {
                        anyhow::bail!("revision conflict: semantic batch commit did not persist")
                    }
                    BatchCommitState::Moved => {
                        anyhow::bail!("revision conflict: semantic batch destination changed")
                    }
                }
            }
        }
    }

    /// Settles a COMMIT whose outcome is unknown by re-reading durable state. It reports success
    /// only when the next revision is the head and selects this descriptor, and a conflict only
    /// when the head is still `expected` or has moved on.
    pub fn resolve_ambiguous_batch_commit(
        &self,
        expected: IndexPin,
        new_pin: IndexPin,
        descriptor_sha256: &str,
    ) -> Result<IndexPin> {
        match self.batch_commit_state(expected, new_pin, descriptor_sha256)? {
            BatchCommitState::Committed => Ok(new_pin),
            BatchCommitState::RolledBack => {
                anyhow::bail!("revision conflict: semantic batch commit did not persist")
            }
            BatchCommitState::Moved => {
                anyhow::bail!("revision conflict: semantic batch destination changed")
            }
        }
    }

    fn batch_commit_state(
        &self,
        expected: IndexPin,
        new_pin: IndexPin,
        descriptor_sha256: &str,
    ) -> Result<BatchCommitState> {
        let head = self.index_baseline()?;
        if head == new_pin {
            let selected = self.with_evidence(|db| {
                Ok(db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM semantic_revision_raw_selections s JOIN semantic_raw_batches b ON b.batch_id=s.batch_id AND b.producer_id=s.producer_id WHERE s.revision_id=?1 AND b.descriptor_sha256=?2)",
                    params![semantic_pin_key(head), descriptor_sha256],
                    |row| row.get::<_, bool>(0),
                )?)
            })?;
            if selected {
                return Ok(BatchCommitState::Committed);
            }
        }
        Ok(if head == expected {
            BatchCommitState::RolledBack
        } else {
            BatchCommitState::Moved
        })
    }

    /// The report committed with the batch whose descriptor digest is `descriptor_sha256`, if
    /// that batch is selected at `pin`.
    pub fn semantic_batch_report_at(
        &self,
        pin: IndexPin,
        descriptor_sha256: &str,
    ) -> Result<Option<serde_json::Value>> {
        self.native_at(pin, |db, selected| {
            let report: Option<String> = db
                .query_row(
                    "SELECT r.report_json FROM semantic_import_reports r JOIN semantic_revision_raw_selections s ON s.revision_id=r.revision_id AND s.producer_id=r.producer_id JOIN semantic_raw_batches b ON b.batch_id=s.batch_id AND b.producer_id=s.producer_id WHERE r.revision_id=?1 AND b.descriptor_sha256=?2",
                    params![selected.key, descriptor_sha256],
                    |row| row.get(0),
                )
                .optional()?;
            report
                .map(|payload| {
                    serde_json::from_str(&payload).context(SelectedIntegrity(
                        "incompatible_index: corrupt semantic import report".into(),
                    ))
                })
                .transpose()
        })
    }

    /// The `(descriptor_sha256, captured_revision)` of the batch selected for `producer_id` at
    /// `pin`, when that batch captured an artifact whose digest is `artifact_hash`.
    pub fn selected_semantic_capture_at(
        &self,
        pin: IndexPin,
        producer_id: &str,
        artifact_hash: &str,
    ) -> Result<Option<(String, String)>> {
        self.native_at(pin, |db, selected| {
            Ok(db
                .query_row(
                    "SELECT b.descriptor_sha256,b.captured_revision FROM semantic_revision_raw_selections s JOIN semantic_raw_batches b ON b.batch_id=s.batch_id AND b.producer_id=s.producer_id JOIN semantic_raw_captures c ON c.batch_id=b.batch_id WHERE s.revision_id=?1 AND s.producer_id=?2 AND c.artifact_hash=?3 LIMIT 1",
                    params![selected.key, producer_id, artifact_hash],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?)
        })
    }

    /// Publish captured semantic evidence with a native revision in the same transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_native_semantic(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        semantic: &crate::semantic_records::SemanticPublication,
        captured: &crate::semantic_records::CapturedComponents,
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        self.publish_native_semantic_with_tx_hook(
            graph,
            capture,
            native,
            semantic,
            captured,
            leader,
            expected_revision,
            cancel,
            |_| Ok(()),
        )
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_native_semantic_with_sql_fault_for_tests(
        &self,
        evidence: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
            &crate::semantic_records::SemanticPublication,
            &crate::semantic_records::CapturedComponents,
        ),
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let (graph, capture, native, semantic, captured) = evidence;
        self.publish_native_semantic_with_tx_hook(
            graph,
            capture,
            native,
            semantic,
            captured,
            leader,
            expected_revision,
            cancel,
            |db| {
                db.execute(
                    "INSERT INTO semantic_coverage(revision_id) VALUES ('forced-sql-fault')",
                    [],
                )?;
                Ok(())
            },
        )
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_native_semantic_with_precommit_cancel_for_tests(
        &self,
        evidence: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
            &crate::semantic_records::SemanticPublication,
            &crate::semantic_records::CapturedComponents,
        ),
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let (graph, capture, native, semantic, captured) = evidence;
        self.publish_native_semantic_with_tx_hook(
            graph,
            capture,
            native,
            semantic,
            captured,
            leader,
            expected_revision,
            cancel,
            |_| {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_native_semantic_with_tx_hook(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        semantic: &crate::semantic_records::SemanticPublication,
        captured: &crate::semantic_records::CapturedComponents,
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
        mut hook: impl FnMut(&Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        self.validate_native_bundle(graph, capture, native, cancel)?;
        let pin = self.publish_inner_checked_target_with_local(
            (graph, capture, native),
            leader,
            PublicationPlan {
                expected: ExpectedPublication::Pin(expected_revision),
                target: PublicationTarget::Live,
            },
            cancel,
            (256 * 1024 * 1024 + 16 * 1024, None, None),
            |stage, db| {
                if matches!(stage, PublishStage::BeforeCommit) {
                    hook(db)
                } else {
                    Ok(())
                }
            },
            Some((semantic, captured)),
        )?;
        self.attest_post_acquisition_reconciliation_guard(leader, pin)?;
        Ok(pin)
    }

    /// Publish a validated full revision from document-local evidence. The spool is
    /// private, repeatable and never part of the visible index; SQL remains one
    /// all-or-nothing revision transaction.
    pub(crate) fn publish_validated_stream_recovery(
        &self,
        spool: &dyn SpoolReader,
        capture: &dyn AdmittedCapture,
        leader: &topology::WriterGuard,
        expected: RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        self.publish_validated_stream_target(
            spool,
            capture,
            leader,
            expected,
            PublicationTarget::Live,
            cancel,
            None,
            |_, _| Ok(()),
        )
    }

    /// A replacement starts from an empty bootstrap under exclusive use. In
    /// particular, it never consults corrupt live rows for reuse or baseline.
    fn publish_validated_stream_to_stage(
        &self,
        spool: &dyn SpoolReader,
        capture: &dyn AdmittedCapture,
        stage: &StagedIndex,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        leader.belongs_to(&self.identity)?;
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        stage.verify_path()?;
        self.identity.verify()?;
        let index_dir = self.roots.index_dir(&self.identity);
        let stage_id = stage
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("index.db.tmp-"));
        ensure!(
            stage.path.parent() == Some(index_dir.as_path())
                && stage_id.is_some_and(|value| uuid::Uuid::parse_str(value).is_ok()),
            "unsafe_index: stage is outside the managed index directory"
        );
        let bootstrap = open_index(&stage.path, false)?;
        let version: u32 = bootstrap.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            version == DATABASE_SCHEMA_VERSION,
            "incompatible_index: stage is not an unpublished bootstrap"
        );
        validate_v8_bootstrap(&bootstrap)?;
        let expected = self.recovery_baseline(&bootstrap)?;
        ensure!(
            expected.pin().is_some_and(|pin| pin.index_revision == 0) && expected.compatible,
            "incompatible_index: invalid private stage baseline"
        );
        drop(bootstrap);
        stage.verify_path()?;
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        self.publish_validated_stream_target(
            spool,
            capture,
            leader,
            expected,
            PublicationTarget::Stage(stage),
            cancel,
            None,
            |_, _| Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_validated_stream_target(
        &self,
        spool: &dyn SpoolReader,
        capture: &dyn AdmittedCapture,
        leader: &topology::WriterGuard,
        expected: RecoveryBaseline,
        target: PublicationTarget<'_>,
        cancel: &CancelFlag,
        semantic: Option<(
            &crate::semantic_records::SemanticPublication,
            &crate::semantic_records::CapturedComponents,
        )>,
        during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        capture.verify(cancel)?;
        ensure!(
            capture.graph_projection_count() == 1,
            "native_evidence_required: capture must have one graph projection"
        );
        ensure!(
            capture.source_operations().len() == capture.files().len()
                && capture
                    .source_operations()
                    .values()
                    .all(crate::capture_records::SourceOperations::read_once),
            "native_evidence_required: each source must open and read at most once, and hash once"
        );
        ensure!(
            spool.len() == spool.header().revision.documents.len()
                && spool.len() == capture.files().len(),
            "native_evidence_required: streamed document count mismatch"
        );
        let documents: BTreeMap<_, _> = spool
            .header()
            .revision
            .documents
            .iter()
            .map(|doc| (doc.key.path.as_str(), doc))
            .collect();
        ensure!(
            documents.len() == spool.len(),
            "native_evidence_required: duplicate revision document path"
        );
        // The full source set remains borrowed from the attested capture. Only
        // each one-document graph decoded from the spool owns a source copy.
        let graph = Graph {
            stats: spool.stats().clone(),
            diagnostics: spool.diagnostics().to_vec(),
            ..Graph::default()
        };
        let mut unique_paths = BTreeSet::new();
        for source in capture.files() {
            ensure!(
                unique_paths.insert(source.path.as_str()),
                "native_evidence_required: duplicate captured source path"
            );
            let doc = documents
                .get(source.path.as_str())
                .context("native document missing captured source")?;
            ensure!(
                doc.key.language == source.language
                    && doc.content_hash == source.hash
                    && doc.byte_length == source.text.len(),
                "native document bytes differ from captured graph"
            );
        }
        // The coordinator attests this committed pin once before it returns.
        self.publish_inner_checked_target_with_local(
            (&graph, capture, spool.header()),
            leader,
            PublicationPlan {
                expected: ExpectedPublication::Recovery(Box::new(expected)),
                target,
            },
            cancel,
            (256 * 1024 * 1024 + 16 * 1024, None, Some(spool)),
            during_tx,
            semantic,
        )
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_private_stage_semantic_for_tests(
        &self,
        options: &crate::model::IndexOptions,
        capture: &crate::capture::Capture,
        semantic: &crate::semantic_records::SemanticPublication,
        captured: &crate::semantic_records::CapturedComponents,
        cancel: &CancelFlag,
        fail_before_commit: bool,
    ) -> Result<PrivateStageObservation> {
        self.publish_private_stage_for_tests(
            options,
            capture,
            Some((semantic, captured)),
            cancel,
            fail_before_commit,
        )
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_private_stage_native_for_tests(
        &self,
        options: &crate::model::IndexOptions,
        capture: &crate::capture::Capture,
        cancel: &CancelFlag,
    ) -> Result<PrivateStageObservation> {
        self.publish_private_stage_for_tests(options, capture, None, cancel, false)
    }

    #[cfg(feature = "test-support")]
    fn publish_private_stage_for_tests(
        &self,
        options: &crate::model::IndexOptions,
        capture: &crate::capture::Capture,
        semantic: Option<(
            &crate::semantic_records::SemanticPublication,
            &crate::semantic_records::CapturedComponents,
        )>,
        cancel: &CancelFlag,
        fail_before_commit: bool,
    ) -> Result<PrivateStageObservation> {
        let use_guard = self.index_use_exclusive()?;
        let leader = self
            .roots
            .writer_under_exclusive(self.identity.clone(), use_guard)?;
        let stage = self.create_staged_index(&leader, true)?;
        let result = (|| {
            let spool = crate::native_evidence::spool_full_capture(
                options,
                capture,
                Path::new(&self.workspace_root),
                self.root_id(),
                cancel,
                &|_| {},
                |_, _| {},
                &self.native_spool_dir()?,
            )?;
            let bootstrap = open_index(&stage.path, false)?;
            validate_v8_bootstrap(&bootstrap)?;
            let baseline = self.recovery_baseline(&bootstrap)?;
            drop(bootstrap);
            let published = self.publish_validated_stream_target(
                &spool,
                capture,
                &leader,
                baseline,
                PublicationTarget::Stage(&stage),
                cancel,
                semantic,
                |point, _| {
                    ensure!(
                        !fail_before_commit || !matches!(point, PublishStage::BeforeCommit),
                        "injected semantic stage failure"
                    );
                    Ok(())
                },
            );
            if let Err(error) = published {
                if fail_before_commit {
                    let staged = open_index(&stage.path, false)?;
                    for table in [
                        "native_revisions",
                        "revision_documents",
                        "semantic_coverage",
                        "semantic_references",
                    ] {
                        let count: i64 = staged.query_row(
                            &format!("SELECT count(*) FROM {table}"),
                            [],
                            |row| row.get(0),
                        )?;
                        ensure!(
                            count == 0,
                            "failed staged transaction retained {table} rows"
                        );
                    }
                }
                return Err(error);
            }
            let pin = published?;
            self.validate_replacement_index(&stage.path, &stage, &leader, pin)?;
            let staged = open_index(&stage.path, false)?;
            let key = format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision);
            let snapshot = read_semantic(&staged, &key)?;
            let (source_set_id, native_revision_id, toolchain_hash, config_hash, dependency_hash):
                (String, String, String, String, String) = staged.query_row(
                "SELECT source_set_id,native_revision_id,toolchain_hash,config_hash,dependency_hash FROM native_revisions WHERE id=?1",
                [&key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )?;
            let documents = staged
                .prepare(
                    "SELECT m.language,m.path,d.content_hash,d.byte_length
                 FROM revision_documents m JOIN document_versions d ON d.vid=m.vid
                 WHERE m.revision_id=?1 ORDER BY m.language,m.path",
                )?
                .query_map([&key], |row| {
                    Ok(crate::native_records::Document {
                        key: crate::native_records::DocumentKey {
                            source_set_id: source_set_id.clone(),
                            language: row.get(0)?,
                            path: row.get(1)?,
                        },
                        revision_id: native_revision_id.clone(),
                        content_hash: row.get(2)?,
                        byte_length: row.get::<_, i64>(3)? as usize,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let selected = ReadRevision::new(pin, key);
            let mut declarations = vec![];
            let mut calls = vec![];
            for document in &documents {
                let scope = v8_native_scope_for(&staged, &document.key, &selected)?
                    .context("staged native document missing")?;
                declarations.extend(read_native_declarations_v8(&staged, &scope, None, true)?);
                calls.extend(read_native_calls_v8(&staged, &scope, None)?);
            }
            let revision = crate::native_records::Revision {
                id: native_revision_id,
                source_set_id,
                documents,
                toolchain_hash,
                config_hash,
                dependency_hash,
            };
            Ok(PrivateStageObservation {
                pin,
                semantic: snapshot,
                native_revision: revision,
                declarations,
                calls,
            })
        })();
        self.cleanup_failed_staged_index(stage, Some(&leader))?;
        result
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn publish_stream_semantic_for_tests(
        &self,
        options: &crate::model::IndexOptions,
        capture: &crate::capture::Capture,
        semantic: &crate::semantic_records::SemanticPublication,
        captured: &crate::semantic_records::CapturedComponents,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        fail_before_commit: bool,
    ) -> Result<IndexPin> {
        let spool = crate::native_evidence::spool_full_capture(
            options,
            capture,
            Path::new(&self.workspace_root),
            self.root_id(),
            cancel,
            &|_| {},
            |_, _| {},
            &self.native_spool_dir()?,
        )?;
        self.publish_validated_stream_target(
            &spool,
            capture,
            leader,
            self.publication_index_baseline()?,
            PublicationTarget::Live,
            cancel,
            Some((semantic, captured)),
            |stage, _| {
                ensure!(
                    !fail_before_commit || !matches!(stage, PublishStage::BeforeCommit),
                    "injected semantic stream failure"
                );
                Ok(())
            },
        )
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn publish_native_recovery_selective_for_tests(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        let baseline = self.publication_index_baseline()?;
        self.publish_native_recovery_selective(graph, capture, native, leader, baseline, cancel)
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn publish_selective_semantic_for_tests(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        semantic: &crate::semantic_records::SemanticPublication,
        captured: &crate::semantic_records::CapturedComponents,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        fail_before_commit: bool,
    ) -> Result<IndexPin> {
        self.validate_native_bundle_with_mode(graph, capture, native, cancel, true)?;
        self.publish_inner_checked_target_with_local(
            (graph, capture, native),
            leader,
            PublicationPlan {
                expected: ExpectedPublication::Recovery(Box::new(
                    self.publication_index_baseline()?,
                )),
                target: PublicationTarget::Live,
            },
            cancel,
            (256 * 1024 * 1024 + 16 * 1024, None, None),
            |stage, _| {
                ensure!(
                    !fail_before_commit || !matches!(stage, PublishStage::BeforeCommit),
                    "injected semantic selective failure"
                );
                Ok(())
            },
            Some((semantic, captured)),
        )
    }

    /// Keep the synchronous, same-thread oracle mismatch hook active across N and S.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn with_local_oracle_mismatch_for_tests<T>(
        &self,
        run: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                TEST_REJOIN_ORACLE_MISMATCH.set(self.0);
            }
        }
        let _restore = Restore(TEST_REJOIN_ORACLE_MISMATCH.replace(true));
        run()
    }

    /// Run `run` with every S step on this thread failing with a content error (#826), so
    /// each producer S rejoins ends unavailable, as a corrupt retained selection would.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn with_semantic_content_fault_for_tests<T>(
        &self,
        run: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                TEST_SEMANTIC_CONTENT_FAULT.set(self.0);
            }
        }
        let _restore = Restore(TEST_SEMANTIC_CONTENT_FAULT.replace(true));
        run()
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn publish_local_semantic_for_tests(
        &self,
        options: &crate::model::IndexOptions,
        capture: &crate::capture::Capture,
        semantic: &crate::semantic_records::SemanticPublication,
        captured: &crate::semantic_records::CapturedComponents,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        fail_before_commit: bool,
    ) -> Result<IndexPin> {
        let expected = self.publication_index_baseline()?;
        let prepared = self
            .prepare_local_revision(capture, &expected, cancel)?
            .context("document-local publication unavailable")?;
        let changed = crate::indexer::project_native_documents(
            options,
            capture,
            &prepared.native,
            &prepared.changed_paths,
            cancel,
            &|_| {},
        )?;
        let graph = self.compose_local_revision(capture, &prepared, changed, cancel)?;
        self.publish_local_native_recovery_with_semantic(
            &graph,
            capture,
            prepared,
            leader,
            expected,
            cancel,
            Some((semantic, captured)),
            fail_before_commit,
        )
    }

    #[allow(dead_code)] // Test seam for the original full-artifact selective rollback matrix.
    pub(crate) fn publish_native_recovery_selective(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        leader: &topology::WriterGuard,
        expected: RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        self.publish_native_expected(
            graph,
            capture,
            native,
            leader,
            ExpectedPublication::Recovery(Box::new(expected)),
            cancel,
            true,
        )
    }
    pub(crate) fn publish_local_native_recovery(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        prepared: LocalPrepared,
        leader: &topology::WriterGuard,
        expected: RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        self.publish_local_native_recovery_with_semantic(
            graph, capture, prepared, leader, expected, cancel, None, false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_local_native_recovery_with_semantic(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        prepared: LocalPrepared,
        leader: &topology::WriterGuard,
        expected: RecoveryBaseline,
        cancel: &CancelFlag,
        semantic: Option<(
            &crate::semantic_records::SemanticPublication,
            &crate::semantic_records::CapturedComponents,
        )>,
        fail_before_commit: bool,
    ) -> Result<IndexPin> {
        ensure!(
            capture.files() == graph.files && expected.pin() == Some(prepared.prior_pin),
            "revision conflict: changed-only graph or expected head differs"
        );
        capture.claim_graph_projection()?;
        ensure!(
            capture.graph_projection_count() == 1
                && capture.source_operations().len() == capture.files().len()
                && capture
                    .source_operations()
                    .values()
                    .all(crate::capture_records::SourceOperations::read_once),
            "native_evidence_required: incomplete selected capture"
        );
        let mut native = prepared.native.clone();
        if semantic.is_some() {
            // Reused versions belong to the selected, previously validated pin.
            // Read their measured rows through that pin, not from the changed-only
            // artifact or from a newly fabricated measurement.
            self.native_at_reconcile(prepared.prior_pin, |db, selected| {
                for document in &native.revision.documents {
                    if prepared.changed_paths.contains(&document.key.path) {
                        continue;
                    }
                    let scope = v8_native_scope_for(db, &document.key, selected)?
                        .context("reused native document missing from selected pin")?;
                    ensure!(
                        scope.version_id == prepared.prior_ids[&document.key.path].version_id,
                        "reused native version differs from selected pin"
                    );
                    let mut coverage = read_native_coverage_v8(db, &scope)?;
                    coverage.revision_id.clone_from(&native.revision.id);
                    native.coverage.push(coverage);
                    // The document's rows keep their prior proof ID and take the new
                    // revision ID; every row family shares that one identity (#1431).
                    let identity = crate::native_records::RowIdentity {
                        document: Arc::new(scope.key.clone()),
                        revision_id: native.revision.id.as_str().into(),
                        provenance_id: scope.proof_id().into(),
                    };
                    let scope = scope.sharing(identity);
                    native
                        .declarations
                        .extend(read_native_declarations_v8(db, &scope, None, true)?);
                    native.calls.extend(read_native_calls_v8(db, &scope, None)?);
                    native
                        .control_regions
                        .extend(read_native_control_regions_v8(db, &scope, None)?);
                    // Native-v9 candidates and reports retain their measured inventory;
                    // only their containing revision changes for semantic validation.
                    native
                        .references
                        .extend(read_native_references(db, &scope, None)?);
                    let mut report = read_native_capability_report(db, &scope)?;
                    report.revision_id.clone_from(&native.revision.id);
                    native.capability_reports.push(report);
                    native.search_cards.extend(search::read_cards(
                        db,
                        scope.vid,
                        &document.key.path,
                    )?);
                }
                Ok(())
            })?;
        } else {
            for file in capture.files() {
                if prepared.changed_paths.contains(&file.path) {
                    continue;
                }
                let mut coverage = prepared
                    .prior_coverage
                    .get(&file.path)
                    .context("reused document coverage missing from selected head")?
                    .clone();
                coverage.revision_id.clone_from(&native.revision.id);
                native.coverage.push(coverage);
            }
        }
        let order: BTreeMap<_, _> = native
            .revision
            .documents
            .iter()
            .enumerate()
            .map(|(ordinal, document)| (document.key.path.as_str(), ordinal))
            .collect();
        native
            .coverage
            .sort_by_key(|coverage| order.get(coverage.document_path.as_str()).copied());
        self.publish_inner_checked_target_with_local(
            (graph, capture, &native),
            leader,
            PublicationPlan {
                expected: ExpectedPublication::Recovery(Box::new(expected)),
                target: PublicationTarget::Live,
            },
            cancel,
            (256 * 1024 * 1024 + 16 * 1024, Some(&prepared), None),
            |stage, _| {
                ensure!(
                    !fail_before_commit || !matches!(stage, PublishStage::BeforeCommit),
                    "injected semantic local failure"
                );
                Ok(())
            },
            semantic,
        )
    }

    #[allow(clippy::too_many_arguments)] // The selective proof is internal to this publication seam.
    fn publish_native_expected(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        leader: &topology::WriterGuard,
        expected: ExpectedPublication,
        cancel: &CancelFlag,
        selective: bool,
    ) -> Result<IndexPin> {
        self.validate_native_bundle_with_mode(graph, capture, native, cancel, selective)?;
        self.publish_inner_expected(graph, capture, native, leader, expected, cancel)
    }
    fn validate_native_bundle(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        cancel: &CancelFlag,
    ) -> Result<()> {
        self.validate_native_bundle_with_mode(graph, capture, native, cancel, false)
    }
    fn validate_native_bundle_with_mode(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        cancel: &CancelFlag,
        selective: bool,
    ) -> Result<()> {
        if selective {
            native.validate_selective(
                capture,
                Path::new(&self.workspace_root),
                &self.identity.record_id,
                cancel,
            )?;
        } else {
            native.validate(
                capture,
                Path::new(&self.workspace_root),
                &self.identity.record_id,
                cancel,
            )?;
        }
        self.validate_bundle_projection(graph, capture, native, cancel)
    }
    fn validate_bundle_projection(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        cancel: &CancelFlag,
    ) -> Result<()> {
        ensure!(
            capture.graph_projection_count() == 1,
            "native_evidence_required: capture must have one graph projection"
        );
        ensure!(
            capture.source_operations().len() == capture.files().len()
                && capture
                    .source_operations()
                    .values()
                    .all(crate::capture_records::SourceOperations::read_once),
            "native_evidence_required: each source must open and read at most once, and hash once"
        );
        crate::indexer::validate_native_graph(graph, capture, native, cancel)?;
        Ok(())
    }
    /// Publish to an unpublished private bootstrap while the caller retains EX use.
    /// This stages the full pair without admitting evidence from the corrupt live DB.
    #[allow(dead_code)] // The exceptional recovery entry point is wired after this scoped seam.
    fn publish_native_to_stage(
        &self,
        bundle: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
        ),
        stage: &StagedIndex,
        leader: &topology::WriterGuard,
        cancel: &CancelFlag,
        during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        let (graph, capture, native) = bundle;
        leader.belongs_to(&self.identity)?;
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        stage.verify_path()?;
        self.identity.verify()?;
        let index_dir = self.roots.index_dir(&self.identity);
        let stage_id = stage
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("index.db.tmp-"));
        ensure!(
            stage.path.parent() == Some(index_dir.as_path())
                && stage_id.is_some_and(|value| uuid::Uuid::parse_str(value).is_ok()),
            "unsafe_index: stage is outside the managed index directory"
        );
        let bootstrap = open_index(&stage.path, false)?;
        let version: u32 = bootstrap.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            version == DATABASE_SCHEMA_VERSION,
            "incompatible_index: stage is not an unpublished bootstrap"
        );
        // The stage must be the exact empty v8 bootstrap we just created.
        // A published or partially written stage is never a recovery source.
        validate_v8_bootstrap(&bootstrap)?;
        let expected = self.recovery_baseline(&bootstrap)?;
        ensure!(
            expected.pin().is_some_and(|pin| pin.index_revision == 0) && expected.compatible,
            "incompatible_index: invalid private stage baseline"
        );
        drop(bootstrap);
        stage.verify_path()?;
        leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
        self.validate_native_bundle(graph, capture, native, cancel)?;
        self.publish_inner_checked_target(
            bundle,
            leader,
            PublicationPlan {
                expected: ExpectedPublication::Recovery(Box::new(expected)),
                target: PublicationTarget::Stage(stage),
            },
            cancel,
            256 * 1024 * 1024 + 16 * 1024,
            during_tx,
        )
    }
    fn publish_inner_expected(
        &self,
        graph: &Graph,
        capture: &dyn AdmittedCapture,
        native: &crate::native_records::Artifact,
        leader: &topology::WriterGuard,
        expected: ExpectedPublication,
        cancel: &CancelFlag,
    ) -> Result<IndexPin> {
        self.publish_inner_checked_expected(
            (graph, capture, native),
            leader,
            expected,
            cancel,
            256 * 1024 * 1024 + 16 * 1024,
            |_, _| Ok(()),
        )
    }

    // Admission/read parity: only publish SourceFile JSON that pinned reads can
    // select under the same encoded-byte ceiling. This inspects the immutable
    // captured graph; it neither opens source files nor reprojects the graph.
    fn enforce_selected_source_admission(
        graph: &Graph,
        files: &[SourceFile],
        max_graph_json_bytes: usize,
    ) -> Result<()> {
        fn encoded_len<T: Serialize>(value: &T, max: usize) -> Result<usize> {
            let mut sink = EncodedSourceBudget {
                bytes: 0,
                max_bytes: max,
            };
            serde_json::to_writer(&mut sink, value)?;
            Ok(sink.bytes)
        }
        let mut selected: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for file in files {
            let raw = file.text.len();
            ensure!(
                raw <= 256 * 1024 * 1024,
                "incompatible_index: selected source byte budget exceeded before publication"
            );
            let envelope =
                max_graph_json_bytes.min(raw.saturating_mul(6).saturating_add(16 * 1024));
            encoded_len(file,envelope).map_err(|e|anyhow::anyhow!(
                "incompatible_index: selected source byte budget exceeded before publication: {e}"))?;
            ensure!(
                selected.insert(&file.path, (raw, 0)).is_none(),
                "incompatible_index: duplicate captured graph source"
            );
        }
        fn account<T: Serialize>(
            selected: &mut BTreeMap<&str, (usize, usize)>,
            path: &str,
            metadata_bytes: usize,
            value: &T,
        ) -> Result<()> {
            let (raw, total) = selected
                .get_mut(path)
                .context("incompatible_index: graph row without captured source")?;
            let row_cap = raw
                .saturating_mul(6)
                .saturating_add(16 * 1024)
                .min(256 * 1024 * 1024 + 16 * 1024);
            let bytes=encoded_len(value,row_cap).map_err(|e|anyhow::anyhow!(
                "incompatible_index: selected graph row byte budget exceeded before publication: {e}"))?;
            let row_bytes = metadata_bytes.checked_add(bytes).context(
                "incompatible_index: selected graph row byte budget exceeded before publication",
            )?;
            *total = total.checked_add(row_bytes).context(
                "incompatible_index: selected graph row byte budget exceeded before publication",
            )?;
            let total_cap = raw
                .saturating_mul(64)
                .saturating_add(256 * 1024)
                .min(512 * 1024 * 1024);
            ensure!(
                row_bytes <= row_cap && *total <= total_cap,
                "incompatible_index: selected graph row byte budget exceeded before publication"
            );
            Ok(())
        }
        for n in &graph.nodes {
            account(
                &mut selected,
                &n.path,
                n.id.len()
                    .saturating_add(n.name.len())
                    .saturating_add(n.path.len()),
                n,
            )?;
        }
        for c in &graph.calls {
            account(
                &mut selected,
                &c.path,
                c.id.len()
                    .saturating_add(c.caller.len())
                    .saturating_add(c.path.len()),
                c,
            )?;
        }
        for r in &graph.regions {
            account(
                &mut selected,
                &r.path,
                r.id.len()
                    .saturating_add(r.owner.len())
                    .saturating_add(r.path.len()),
                r,
            )?;
        }
        Ok(())
    }
    // Private transaction seam used by the in-module rollback tests. Normal callers
    // always pass a no-op; no SQL-fault control is exposed to API or CLI clients.
    #[cfg(test)]
    fn publish_inner_checked(
        &self,
        bundle: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
        ),
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
        during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        self.publish_inner_checked_with_source_cap(
            bundle,
            leader,
            expected_revision,
            cancel,
            256 * 1024 * 1024 + 16 * 1024,
            during_tx,
        )
    }
    // This test-only injection exercises the production admission path with a
    // small graph-JSON cap, without creating a 256MiB escaped source fixture.
    #[cfg(test)]
    fn publish_inner_checked_with_source_cap(
        &self,
        bundle: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
        ),
        leader: &topology::WriterGuard,
        expected_revision: IndexPin,
        cancel: &CancelFlag,
        max_graph_json_bytes: usize,
        during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        self.publish_inner_checked_expected(
            bundle,
            leader,
            ExpectedPublication::Pin(expected_revision),
            cancel,
            max_graph_json_bytes,
            during_tx,
        )
    }
    fn publish_inner_checked_expected(
        &self,
        bundle: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
        ),
        leader: &topology::WriterGuard,
        expected: ExpectedPublication,
        cancel: &CancelFlag,
        max_graph_json_bytes: usize,
        during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        self.publish_inner_checked_target(
            bundle,
            leader,
            PublicationPlan {
                expected,
                target: PublicationTarget::Live,
            },
            cancel,
            max_graph_json_bytes,
            during_tx,
        )
    }
    /// A publishing writer may read its prior snapshot after begin_writer_publication
    /// has made public reads not-ready. This private snapshot never serves clients.
    fn with_prior_publication_snapshot<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        (|| {
            let db = self.cache()?;
            db.execute_batch("BEGIN DEFERRED")?;
            begin_read_snapshot(
                &db,
                &self.roots.index_db(&self.identity),
                Duration::from_secs(5),
            )?;
            let baseline = self.recovery_baseline_preflight(&db)?;
            ensure!(
                baseline.compatible && baseline.pin().is_some_and(|p| p.index_revision > 0),
                "incompatible_index: prior publication is not a current head"
            );
            let result = read(&db);
            let identity = self.identity.verify();
            db.execute_batch("ROLLBACK")?;
            identity?;
            result
        })()
        .map_err(|error| self.report_index_failure(error))
    }

    /// Read a prior immutable native version without running the native parser.
    /// Its source bytes must be exactly the newly admitted immutable source. The
    /// normalized rows are checked against the witness written at full admission.
    /// Only the test seam `prepare_local_native` calls it.
    #[cfg(test)]
    fn selected_reusable_native(
        &self,
        db: &Connection,
        selected: &ReadRevision,
        file: &SourceFile,
    ) -> Result<crate::native_evidence::SelectedDocument> {
        use crate::native_evidence::SelectedDocument;
        use crate::native_records::{
            Document, DocumentKey, Producer, Provenance, Revision, SourceSet,
        };
        use sha2::{Digest, Sha256};
        let key = DocumentKey {
            source_set_id: format!("source-set:v1:{}", self.root_id()),
            language: file.language.clone(),
            path: file.path.clone(),
        };
        let scope = v8_native_scope_for(db, &key, selected)?.ok_or_else(|| {
            SelectedIntegrity("incompatible_index: reusable native version absent".into())
        })?;
        let (hash, length, bytes, context, producer_id, producer_version, witness): (
            String,
            i64,
            Vec<u8>,
            String,
            String,
            String,
            String,
        ) = db.query_row(
            "SELECT d.content_hash,d.byte_length,d.source_bytes,d.extraction_context,
                d.producer_id,d.producer_version,d.native_witness FROM document_versions d
                WHERE d.vid=?1 AND d.language=?2 AND d.path=?3",
            params![scope.vid, key.language, key.path],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )?;
        selected_ensure!(
            hash == file.hash
                && bytes == file.text.as_bytes()
                && length == bytes.len() as i64
                && hash == hex::encode(Sha256::digest(&bytes))
                && context
                    == crate::native_records::declared_selected_extraction_context(
                        &producer_id,
                        &producer_version,
                        &file.language,
                    )?
                && producer_id == scope.producer_id
                && producer_version == crate::native_records::NATIVE_VERSION,
            "incompatible_index: reusable native source/context differs from capture"
        );
        let (_origin, kind, position_encoding): (String, String, String) = db.query_row(
            "SELECT executable_hash,kind,position_encoding FROM native_producers
                WHERE id=?1 AND version=?2",
            params![producer_id, producer_version],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let executable_hash = selected_producer_hash(db, selected)?;
        let producer = Producer { id:producer_id,version:producer_version,executable_hash,
            kind,languages:db.prepare("SELECT language FROM native_producer_languages WHERE producer_id=?1 AND producer_version=?2 ORDER BY ordinal")?
                .query_map(params![scope.producer_id,crate::native_records::NATIVE_VERSION],|r|r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,position_encoding };
        let source_set = SourceSet { id:key.source_set_id.clone(),root_id:self.root_id().to_owned(),
            languages:db.prepare("SELECT language FROM native_source_set_languages WHERE source_set_id=?1 ORDER BY ordinal")?
                .query_map([&key.source_set_id],|r|r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?,
            dependencies:db.prepare("SELECT dependency_id FROM native_source_set_dependencies WHERE source_set_id=?1 ORDER BY ordinal")?
                .query_map([&key.source_set_id],|r|r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()? };
        let (toolchain_hash,config_hash,dependency_hash):(String,String,String)=db.query_row(
            "SELECT toolchain_hash,config_hash,dependency_hash FROM native_revisions WHERE id=?1",
            [&selected.key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let document = Document {
            key: key.clone(),
            revision_id: scope.native_revision_id.clone(),
            content_hash: hash,
            byte_length: bytes.len(),
        };
        let revision = Revision {
            id: scope.native_revision_id.clone(),
            source_set_id: key.source_set_id.clone(),
            documents: vec![document.clone()],
            toolchain_hash,
            config_hash,
            dependency_hash,
        };
        let coverage = read_native_coverage_v8(db, &scope)?;
        let mut declarations = read_native_declarations_v8(db, &scope, None, true)?;
        // Normalized SQL keys are syntax-ID ordered. Projection expects the
        // producer's preorder (outer ranges and ancestors before children).
        declarations.sort_by_key(|d| {
            (
                d.range.start,
                std::cmp::Reverse(d.range.end),
                d.ancestors.len(),
            )
        });
        let calls = read_native_calls_v8(db, &scope, None)?;
        let control_regions = read_native_control_regions_v8(db, &scope, None)?;
        let references = read_native_references(db, &scope, None)?;
        let capability_report = read_native_capability_report(db, &scope)?;
        let observed = crate::native_records::document_witness(
            &document,
            &producer,
            &coverage,
            &declarations,
            &calls,
            &control_regions,
            &references,
            &capability_report,
        )?;
        selected_ensure!(
            observed == witness,
            "incompatible_index: reusable normalized native witness mismatch"
        );
        let provenance = Provenance {
            id: scope.proof_id(),
            producer_id: producer.id.clone(),
            document: key,
            revision_id: scope.native_revision_id,
            content_hash: file.hash.clone(),
            evidence_kind: "measuredSyntax".into(),
            basis: None,
            freshness: "fresh".into(),
            derived_from: None,
        };
        Ok(SelectedDocument {
            producer,
            source_set,
            revision,
            document,
            coverage,
            provenance,
            declarations,
            calls,
            control_regions,
            references,
            capability_report,
            search_cards: search::read_cards(db, scope.vid, &file.path)?,
        })
    }

    /// Option C: admit a proven single-document body edit without decoding any
    /// unchanged occurrence or projection row. IDs must come from the selected
    /// same-generation head, never an orphan or a matching historical version.
    /// A leader Serve can advance an unchanged, already-validated head without
    /// re-extracting native facts. This is deliberately stricter than stat
    /// equality: Capture::admit has freshly read and SHA-256 hashed every source,
    /// and the indexer's saved content hashes identify the validated versions.
    /// Stored source bytes are not re-attested by these UNCHANGED writer paths.
    /// A leader's final full inventory may avoid a redundant publication only
    /// when the freshly hashed capture is still exactly the selected head.
    /// This read-only guard is not an explicit-request completion path.
    pub(crate) fn selected_capture_unchanged(
        &self,
        capture: &dyn AdmittedCapture,
        leader: &topology::WriterGuard,
        expected: &RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<bool> {
        if !expected.compatible
            || self.disposition() != RecoveryDisposition::Ready
            || !expected.pin().is_some_and(|pin| pin.index_revision > 0)
        {
            return Ok(false);
        }
        check_cancel(cancel)?;
        ensure!(
            capture.source_operations().len() == capture.files().len()
                && capture
                    .source_operations()
                    .values()
                    .all(crate::capture_records::SourceOperations::read_once),
            "native_evidence_required: final inventory must freshly read and hash every admitted source"
        );
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        let db = self.cache_write()?;
        let admitted_version: i64 =
            storage_result(db.pragma_query_value(None, "data_version", |row| row.get(0)))?;
        let selected = ReadRevision::current(&db)?;
        ensure!(
            expected.pin() == Some(selected.pin),
            "revision conflict: final inventory selected head changed"
        );
        let baseline = self.recovery_baseline_preflight(&db)?;
        ensure!(
            baseline.compatible
                && baseline.pin == Some(selected.pin)
                && baseline.witness == expected.witness,
            "revision conflict: final inventory baseline changed"
        );
        validate_reconcile_inventory(&db)?;
        let executing_hash = capture
            .executable_digest(capture.executable_path())
            .context("native_evidence_required: final inventory executable not hashed")?;
        if selected_producer_hash(&db, &selected)? != executing_hash {
            return Ok(false);
        }
        let prior_options: String = db.query_row(
            "SELECT reconcile_options FROM index_metadata WHERE singleton=1",
            [],
            |row| row.get(0),
        )?;
        if prior_options != json(capture.reconcile_options())? {
            return Ok(false);
        }
        let comparison = compare_capture_snapshot_for_unchanged(&db, capture, true, cancel)?;
        if comparison.examined == 0 || comparison.changed() {
            return Ok(false);
        }
        capture.verify(cancel)?;
        leader.verify()?;
        self.identity.verify()?;
        let after: i64 =
            storage_result(db.pragma_query_value(None, "data_version", |row| row.get(0)))?;
        ensure!(
            admitted_version == after
                && self.recovery_baseline_preflight(&db)?.witness == expected.witness
                && ReadRevision::current(&db)?.pin == selected.pin,
            "revision conflict: final inventory changed at cutoff"
        );
        Ok(true)
    }

    pub(crate) fn reuse_unchanged_native_head(
        &self,
        capture: &dyn AdmittedCapture,
        leader: &topology::WriterGuard,
        expected: &RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<Option<IndexPin>> {
        if !expected.compatible
            || self.disposition() != RecoveryDisposition::Ready
            || !expected.pin().is_some_and(|pin| pin.index_revision > 0)
        {
            return Ok(None);
        }
        check_cancel(cancel)?;
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        ensure!(
            capture.source_operations().len() == capture.files().len()
                && capture
                    .source_operations()
                    .values()
                    .all(crate::capture_records::SourceOperations::read_once),
            "native_evidence_required: every unchanged source must be read and hashed"
        );
        let db = self.cache_write()?;
        let admitted_version: i64 =
            storage_result(db.pragma_query_value(None, "data_version", |row| row.get(0)))?;
        let selected = ReadRevision::current(&db)?;
        if expected.pin() != Some(selected.pin) {
            anyhow::bail!("revision conflict: Serve selected head changed");
        }
        // Public reads are deliberately blocked while a leader is publishing.
        // Apply their paired metadata/inventory checks in this private fenced
        // snapshot instead of calling read_status, which requires public-ready.
        let selected_baseline = self.recovery_baseline_preflight(&db)?;
        selected_ensure!(
            selected_baseline.compatible && selected_baseline.pin == Some(selected.pin),
            "incompatible_index: selected Serve head is not validated"
        );
        validate_reconcile_inventory(&db)?;
        let class_warning_bytes: Option<i64> = db
            .query_row(
                "SELECT length(CAST(class_warnings AS BLOB)) FROM native_revisions WHERE id=?1",
                [&selected.key],
                |row| row.get(0),
            )
            .optional()?;
        selected_ensure!(
            class_warning_bytes.is_some_and(|bytes| (0..=256 * 1024).contains(&bytes)),
            "incompatible_index: selected class catalog budget exceeded or missing"
        );
        let executing_hash = capture
            .executable_digest(capture.executable_path())
            .context("native_evidence_required: executable was not hashed at admission")?;
        // Decision 0005 (2026-10 amendment): a rebuilt executable keeps the
        // selected facts only while its build-time extractor producer hash
        // equals the one the selected head recorded. The reuse comparison
        // below includes that hash and leaves out the executable observation;
        // a changed or unrecorded hash is a change, so FULL measurement wins.
        let drift = selected_producer_hash(&db, &selected)? != executing_hash;
        let prior_options: String = db.query_row(
            "SELECT reconcile_options FROM index_metadata WHERE singleton=1",
            [],
            |row| row.get(0),
        )?;
        if prior_options != json(capture.reconcile_options())? {
            return Ok(None);
        }
        let comparison = compare_capture_snapshot_for_unchanged(&db, capture, false, cancel)?;
        if comparison.changed() || comparison.examined == 0 {
            // This compares the freshly hashed source content AND the captured
            // root, directory, config, selector, presentation and extractor
            // observations.
            return Ok(None);
        }
        // A rebuilt executable changes only the toolchain part of the revision
        // header (its SHA is revision provenance). Build the fresh header from
        // this capture; every other header field must equal the selected one.
        let fresh_header = if drift {
            let (source_set, header) = crate::native_evidence::captured_revision_header(
                capture,
                Path::new(&self.workspace_root),
                self.root_id(),
            )?;
            let (source_set_id, config_hash, dependency_hash, dependencies): (
                String,
                String,
                String,
                String,
            ) = db.query_row(
                "SELECT source_set_id,config_hash,dependency_hash,dependency_observations
                 FROM native_revisions WHERE id=?1",
                [&selected.key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            if source_set_id != header.source_set_id
                || config_hash != header.config_hash
                || dependency_hash != header.dependency_hash
                || dependencies != json(&source_set.dependencies)?
            {
                return Ok(None);
            }
            Some(header)
        } else {
            None
        };
        // The same connection fences the authenticated preflight against a
        // concurrent direct SQL rewrite. The leader/use guards exclude normal
        // writers, while the metadata CAS excludes stale in-process requests.
        let after_preflight: i64 =
            storage_result(db.pragma_query_value(None, "data_version", |row| row.get(0)))?;
        ensure!(
            after_preflight == admitted_version,
            "incompatible_index: index changed during unchanged preflight"
        );
        check_cancel(cancel)?;
        leader.verify()?;
        self.identity.verify()?;
        // Decision 0006 §3 (amended 2026-10-20): an unchanged capture publishes
        // nothing. A copied revision would equal the head except for its
        // number, so the request or startup reconciliation keeps the head.
        self.ensure_not_recreate_pending()?;
        let after: i64 =
            storage_result(db.pragma_query_value(None, "data_version", |row| row.get(0)))?;
        let current = self.recovery_baseline_preflight(&db)?;
        ensure!(
            after == admitted_version
                && current.compatible
                && current.pin == expected.pin()
                && current.witness == expected.witness
                && ReadRevision::current(&db)?.pin == selected.pin,
            "revision conflict: unchanged baseline changed"
        );
        let Some(header) = fresh_header else {
            // Capture::admit already verified this fresh inventory. UNCHANGED
            // publishes nothing, so it needs no second full filesystem walk.
            return Ok(Some(selected.pin));
        };
        capture.verify(cancel)?;
        leader.verify()?;
        self.identity.verify()?;
        // Decision 0005 (2026-10 amendment): a rebuilt executable with an
        // unchanged extractor producer hash keeps every selected fact, but
        // the head must carry this executable's provenance and binding. Publish
        // one metadata-only revision: the selected manifest under a fresh
        // header (toolchain hash and native revision ID) and fresh inputs.
        let mut db = db;
        let retained_state = match self.attach_retention(&db) {
            Ok(state) => Some(state),
            Err(error) if producer_retention::unavailable_catalog(&error) => {
                let _ = db.execute_batch("DETACH DATABASE retained");
                None
            }
            Err(error) => return Err(typed_storage_full(error)),
        };
        // Declared before the transaction, so it drops after it (#1245).
        let _intent = self.write_intent();
        let tx = storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let locked = self.recovery_baseline_preflight(&tx)?;
        let locked_version: i64 =
            storage_result(tx.pragma_query_value(None, "data_version", |row| row.get(0)))?;
        ensure!(
            locked_version == admitted_version
                && locked.pin == expected.pin()
                && locked.witness == expected.witness
                && locked.compatible,
            "revision conflict: rebuilt-executable baseline changed"
        );
        let revision = IndexPin {
            index_generation: selected.pin.index_generation,
            index_revision: selected
                .pin
                .index_revision
                .checked_add(1)
                .context("revision overflow")?,
        };
        let revision_key = format!(
            "pin:v1:{}:{}",
            revision.index_generation, revision.index_revision
        );
        let (retained_toolchain, _, _) =
            crate::native_evidence::captured_components(capture, executing_hash)?;
        ensure!(
            header.toolchain_hash
                == crate::native_ids::digest(
                    b"",
                    &crate::native_ids::canonical(&retained_toolchain)
                ),
            "native_evidence_required: rebuilt toolchain component differs"
        );
        let copied = tx.execute(
                "INSERT INTO native_revisions SELECT ?1,source_set_id,?4,config_hash,             dependency_hash,?5,?6,dependency_observations,?7,retained_config,retained_dependencies,             reconcile_options,class_warnings,class_truncated,graph_stats,graph_diagnostics,?2             FROM native_revisions WHERE id=?3",
                params![
                    revision_key,
                    revision.index_revision as i64,
                    selected.key,
                    header.toolchain_hash,
                    header.id,
                    json(&header.documents)?,
                    json(&retained_toolchain)?
                ],
            )?;
        selected_ensure!(
            copied == 1,
            "incompatible_index: selected native header missing"
        );
        // This capture's own observations: equal to the selected ones except
        // for the executable, whose fresh SHA the new binding records.
        for (key, observation) in capture.persisted_inputs()? {
            ensure!(
                key != "__released:v1" && key != "__pending_release:v1",
                "native_evidence_required: reserved release marker"
            );
            tx.execute(
                "INSERT INTO revision_capture_inputs VALUES(?1,?2,?3)",
                params![revision_key, key, json(&observation)?],
            )?;
        }
        let copied = tx.execute(
            "INSERT INTO revision_documents SELECT ?1,language,path,vid,             gid,cid,capture_stat,coverage_requested,             coverage_selected,coverage_state,coverage_diagnostic,ordinal,class_complete             FROM revision_documents WHERE revision_id=?2",
            params![revision_key, selected.key],
        )?;
        selected_ensure!(
            copied == capture.files().len(),
            "incompatible_index: incomplete unchanged revision manifest"
        );
        tx.execute(
            "INSERT INTO semantic_revision_producers SELECT ?1,id,version,context_mode,context_trust,context_input_hash FROM semantic_revision_producers WHERE revision_id=?2",
            params![revision_key, selected.key],
        )?;
        tx.execute(
            "INSERT INTO semantic_requested_producers SELECT ?1,id,version,executable_hash FROM semantic_requested_producers WHERE revision_id=?2",
            params![revision_key, selected.key],
        )?;
        tx.execute(
            "INSERT INTO semantic_requested_producer_languages SELECT ?1,id,language,ordinal FROM semantic_requested_producer_languages WHERE revision_id=?2",
            params![revision_key, selected.key],
        )?;
        copy_semantic_manifest(&tx, &selected.key, &revision_key, false, None)?;
        semantic_retention::copy(&tx, &selected.key, &revision_key, None)?;
        semantic_retention::discarded(&tx, &selected.key, &revision_key, retained_state.is_some())?;
        self.materialize_reimport(
            &tx,
            &revision_key,
            retained_state.as_ref(),
            false,
            Some(&selected.key),
        )?;
        let (bound_hash, binding_sha) = revision_producer_binding(&tx, &revision_key)?;
        selected_ensure!(
            bound_hash == executing_hash,
            "incompatible_index: executing producer binding changed"
        );
        tx.execute(
            "INSERT INTO revision_producer_bindings VALUES(?1,?2,?3)",
            params![revision_key, bound_hash, binding_sha],
        )?;
        let publication_time = self.retention_time()?;
        ensure!(
            publication_time.as_secs() <= 9_007_199_254_740_991,
            "invalid_supersession_time"
        );
        let timestamp = publication_time.as_millis().to_string();
        search::publish_head(&tx, &revision_key)?;
        stamp_predecessor(&tx, &selected.key, publication_time.as_secs() as i64)?;
        selected_ensure!(
            tx.execute(
                "UPDATE index_metadata SET index_revision=?1,indexed_at=?2 WHERE singleton=1",
                params![revision.index_revision as i64, timestamp],
            )? == 1,
            "incompatible_index: missing metadata head"
        );
        validate_paired_metadata(&tx, &self.identity.record_id, PairedManifestScope::Changing)?;
        check_cancel(cancel)?;
        capture.verify(cancel)?;
        leader.verify()?;
        self.identity.verify()?;
        storage_result(tx.commit())?;
        self.published_admission.invalidate();
        self.recovery_disposition
            .store(RecoveryDisposition::Ready as u8, Ordering::Release);
        self.recovery_required.store(false, Ordering::Release);
        Ok(Some(revision))
    }

    pub(crate) fn prepare_local_revision(
        &self,
        capture: &dyn AdmittedCapture,
        expected: &RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<Option<LocalPrepared>> {
        use crate::native_evidence;
        use sha2::Digest;
        if !expected.compatible
            || self.disposition() != RecoveryDisposition::Ready
            || !expected.pin().is_some_and(|pin| pin.index_revision > 0)
        {
            return Ok(None);
        }
        self.with_prior_publication_snapshot(|db| {
            let selected = ReadRevision::current(db)?;
            ensure!(expected.pin() == Some(selected.pin),
                "revision conflict: local source snapshot changed");
            // Decision 0005: changed documents may
            // reuse unchanged documents under a rebuilt executable only while
            // the extractor producer hash is unchanged. measure_persisted_change
            // compares that recorded hash; a changed one takes the full path.
            // The selected head is a prior validated publication. Do not decode
            // its unchanged fact/projection rows; the changed captured source
            // bytes are checked below.
            let previous_options: crate::model::ReconcileOptions = db.query_row(
                "SELECT reconcile_options FROM index_metadata WHERE singleton=1", [],
                |r| r.get::<_, String>(0))?.parse::<serde_json::Value>()
                    .and_then(serde_json::from_value).context(SelectedIntegrity("incompatible_index: stored capture decode failed".into()))?;
            let mut previous_inputs = BTreeMap::new();
            for row in db.prepare("SELECT input_key,payload FROM revision_capture_inputs WHERE revision_id=?1 ORDER BY input_key")?
                .query_map([&selected.key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                let (key, payload) = row?;
                selected_ensure!(previous_inputs.insert(key, serde_json::from_str(&payload).context(SelectedIntegrity("incompatible_index: stored JSON decode failed".into()))?).is_none(),
                    "incompatible_index: duplicate prior capture input");
            }
            // Presentation labels can alter unchanged graph projections. A
            // changed SCIP or presentation manifest is not a local publication.
            let current_inputs: BTreeMap<_, _> = capture.persisted_inputs()?.into_iter().collect();
            if previous_inputs.iter().filter(|(key, _)| key.starts_with("presentation-"))
                .ne(current_inputs.iter().filter(|(key, _)| key.starts_with("presentation-")))
            {
                return Ok(None);
            }
            let mut previous = Vec::new();
            let mut prior_ids = BTreeMap::new();
            let mut prior_coverage = BTreeMap::new();
            let mut prior_summaries = BTreeMap::new();
            let mut prior_class_complete = BTreeMap::new();
            let source_set_id = format!("source-set:v1:{}", self.root_id());
            let producer_id = crate::native_records::PRODUCER;
            let producer_version = crate::native_records::NATIVE_VERSION;
            // Unchanged prior documents are trusted by their stored, validated
            // content hash (owner ruling, #141): their bytes are not read,
            // re-hashed or decoded here. Only the changed document's bytes are
            // loaded and witness-checked below.
            let mut statement = db.prepare("SELECT r.source_set_id,m.path,m.language,v.content_hash,v.byte_length,NULL,
                v.extraction_context,v.producer_id,v.producer_version,v.id,
                g.graph_hash,c.content_hash,g.graph_hash,c.content_hash,
                g.class_summary_payload,m.coverage_requested,m.coverage_selected,
                m.coverage_state,m.coverage_diagnostic,m.class_complete
                FROM revision_documents m JOIN native_revisions r ON r.id=m.revision_id
                JOIN document_versions v ON v.vid=m.vid
                JOIN graph_projections g ON g.gid=m.gid
                LEFT JOIN class_projections c ON c.cid=m.cid
                WHERE m.revision_id=?1 ORDER BY m.ordinal")?;
            for row in statement.query_map([&selected.key], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?, r.get::<_, i64>(4)?, (),
                    r.get::<_, String>(6)?, r.get::<_, String>(7)?, r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?, graph_id_row(r,10)?,
                    class_id_row(r,11)?, r.get::<_, String>(12)?,
                    r.get::<_, Option<String>>(13)?, r.get::<_, Option<String>>(14)?,
                    r.get::<_, bool>(15)?, r.get::<_, bool>(16)?,
                    r.get::<_, String>(17)?, r.get::<_, Option<String>>(18)?, r.get::<_, i64>(19)?))
            })? {
                let (row_source_set_id,path,language,hash,length,(),context,id,version,version_id,
                    graph_id,class_id,graph_hash,class_hash,summary,requested,covered,state,diagnostic,class_complete)=row?;
                selected_ensure!(row_source_set_id == source_set_id,
                    "incompatible_index: prior manifest source-set identity mismatch");
                selected_ensure!(length >= 0 && hash.len() == 64,
                    "incompatible_index: prior captured source witness mismatch");
                selected_ensure!(id == producer_id && version == producer_version
                    && context == crate::native_records::declared_selected_extraction_context(
                        &id, &version, &language,
                    )?
                    && class_id.is_some() && class_hash.is_some(),
                    "incompatible_index: prior document producer/context missing");
                let source = SourceFile {path:path.clone(),language:language.clone(),hash:hash.clone(),text:String::new()};
                previous.push(source);
                selected_ensure!(prior_ids.insert(path.clone(), V8DocumentProjection {
                    version_id:version_id.clone(), graph_id, class_id:class_id.context(SelectedIntegrity("class projection missing".into()))?,
                    graph_hash,class_hash:class_hash.context(SelectedIntegrity("class hash missing".into()))?,
                }).is_none(),"incompatible_index: duplicate local manifest path");
                prior_coverage.insert(path.clone(), crate::native_records::Coverage {
                    producer_id:producer_id.to_owned(),language:language.clone(),
                    source_set_id:source_set_id.clone(),document_path:path.clone(),
                    revision_id:String::new(),requested,selected:covered,state,diagnostic,
                    supported_roles:vec!["definition".into(),"call".into()],
                    observed_roles:Vec::new(),
                });
                selected_ensure!(matches!(class_complete, 0 | 1),
                    "incompatible_index: invalid class selection completeness");
                prior_class_complete.insert(path.clone(), class_complete == 1);
                selected_ensure!(summary.is_some() == crate::class_catalog::supports_language(&language),
                    "incompatible_index: class summary missing or unexpected");
                if let Some(payload) = summary {
                    prior_summaries.insert(path.clone(), serde_json::from_str(&payload).context(SelectedIntegrity("incompatible_index: stored class summary decode failed".into()))?);
                }
            }
            let Some(affected_paths) = crate::indexer::measure_persisted_change(
                &previous, &previous_options, &previous_inputs, capture)? else { return Ok(None); };
            let current_paths: BTreeSet<_> = capture.files().iter().map(|f| f.path.clone()).collect();
            let changed_paths: BTreeSet<_> = affected_paths.intersection(&current_paths).cloned().collect();
            let removed_paths: BTreeSet<_> = affected_paths.difference(&current_paths).cloned().collect();
            let mut old_changed_counts = (0_usize, 0_usize, 0_usize);
            for old in previous.iter().filter(|old| affected_paths.contains(&old.path)) {
                let stored = &prior_ids[&old.path];
                // Retain the existing changed-source witness check for every
                // replaced prior document, including removed paths.
                let (length, bytes): (i64, Vec<u8>) = db.query_row(
                    "SELECT v.byte_length,v.source_bytes FROM revision_documents m
                     JOIN document_versions v ON v.vid=m.vid
                     WHERE m.revision_id=?1 AND m.path=?2 AND m.language=?3",
                    params![selected.key, old.path, old.language], |r| Ok((r.get(0)?, r.get(1)?)))?;
                selected_ensure!(length >= 0 && length as usize == bytes.len()
                    && old.hash == hex::encode(sha2::Sha256::digest(&bytes)),
                    "incompatible_index: prior captured source witness mismatch");
                let _: String = String::from_utf8(bytes).context(SelectedIntegrity("incompatible_index: stored source encoding".into()))?;
                let old_nodes: i64 = db.query_row(
                    "SELECT count(*) FROM graph_nodes WHERE gid=(SELECT gid FROM graph_projections WHERE graph_hash=?1)",
                    [&stored.graph_hash], |r| r.get(0))?;
                let old_calls: i64 = db.query_row(
                    "SELECT count(*) FROM native_version_calls WHERE vid=(SELECT vid FROM document_versions WHERE id=?1)",
                    [&stored.version_id], |r| r.get(0))?;
                let old_regions: i64 = db.query_row(
                    "SELECT count(*) FROM native_version_control_regions WHERE vid=(SELECT vid FROM document_versions WHERE id=?1)",
                    [&stored.version_id], |r| r.get(0))?;
                old_changed_counts.0 = old_changed_counts.0.checked_add(old_nodes as usize).context("invalid prior symbol count")?;
                old_changed_counts.1 = old_changed_counts.1.checked_add(old_calls as usize).context("invalid prior call count")?;
                old_changed_counts.2 = old_changed_counts.2.checked_add(old_regions as usize).context("invalid prior region count")?;
            }
            let native = native_evidence::measure_captured_documents(
                capture, Path::new(&self.workspace_root), self.root_id(), &changed_paths, cancel, |_| {})?;
            let (stats,diagnostics):(String,String)=db.query_row(
                "SELECT m.stats,m.diagnostics
                 FROM index_metadata m JOIN native_revisions r ON r.id=?1 WHERE m.singleton=1",
                [&selected.key],|r|Ok((r.get(0)?,r.get(1)?)))?;
            Ok(Some(LocalPrepared {changed_paths,removed_paths,native,prior_pin:selected.pin,
                prior_ids,prior_coverage,prior_summaries,prior_class_complete,
                old_stats:serde_json::from_str(&stats).context(SelectedIntegrity("incompatible_index: stored JSON decode failed".into()))?,old_diagnostics:serde_json::from_str(&diagnostics).context(SelectedIntegrity("incompatible_index: stored JSON decode failed".into()))?,
                old_changed_counts}))
        })
    }

    /// Compose full revision summaries from changed facts and the selected head.
    pub(crate) fn compose_local_revision(
        &self,
        capture: &dyn AdmittedCapture,
        prepared: &LocalPrepared,
        changed: Graph,
        cancel: &CancelFlag,
    ) -> Result<Graph> {
        ensure!(
            changed
                .files
                .iter()
                .map(|f| f.path.clone())
                .collect::<BTreeSet<_>>()
                == prepared.changed_paths,
            "selected graph must cover exactly the measured documents"
        );
        crate::graph_projection::validate_native_graph_records(&changed, &prepared.native, cancel)?;
        let delta = |old: usize, removed: usize, added: usize| -> Result<usize> {
            old.checked_sub(removed)
                .and_then(|n| n.checked_add(added))
                .ok_or_else(|| {
                    self.report_index_failure(
                        SelectedIntegrity("incompatible_index: invalid prior graph summary".into())
                            .into(),
                    )
                })
        };
        let (old_nodes, old_calls, old_regions) = prepared.old_changed_counts;
        let affected = |path: &str| {
            prepared.changed_paths.contains(path) || prepared.removed_paths.contains(path)
        };
        let old_parse_errors = prepared
            .old_diagnostics
            .iter()
            .filter(|d| d.code == "parse-error" && d.path.as_deref().is_some_and(affected))
            .count();
        let calls = delta(prepared.old_stats.calls, old_calls, changed.stats.calls)?;
        let stats = IndexStats {
            files: capture.files().len(),
            symbols: delta(prepared.old_stats.symbols, old_nodes, changed.stats.symbols)?,
            calls,
            regions: delta(
                prepared.old_stats.regions,
                old_regions,
                changed.stats.regions,
            )?,
            unresolved: calls,
            parse_error_files: delta(
                prepared.old_stats.parse_error_files,
                old_parse_errors,
                changed.stats.parse_error_files,
            )?,
            ..prepared.old_stats.clone()
        };
        let mut diagnostics: Vec<_> = prepared
            .old_diagnostics
            .iter()
            .filter(|d| !d.path.as_deref().is_some_and(affected))
            .cloned()
            .collect();
        diagnostics.extend(changed.diagnostics);
        let order: BTreeMap<_, _> = prepared
            .native
            .revision
            .documents
            .iter()
            .enumerate()
            .map(|(ordinal, document)| (document.key.path.as_str(), ordinal))
            .collect();
        diagnostics.sort_by_key(|d| d.path.as_deref().and_then(|path| order.get(path)).copied());
        Ok(Graph {
            files: capture.files().to_vec(),
            nodes: changed.nodes,
            calls: changed.calls,
            regions: changed.regions,
            diagnostics,
            stats,
            ..Graph::default()
        })
    }

    /// Produce a selectively assembled native revision only for a proved local edit
    /// (or unchanged captured sources). Other changes use the full native path.
    #[cfg(test)] // Test seam; the production fast path admits changed-only facts.
    pub(crate) fn prepare_local_native(
        &self,
        capture: &crate::capture::Capture,
        expected: &RecoveryBaseline,
        cancel: &CancelFlag,
    ) -> Result<Option<crate::native_records::Artifact>> {
        use crate::native_evidence;
        if !expected.compatible
            || self.disposition() != RecoveryDisposition::Ready
            || !expected.pin().is_some_and(|p| p.index_revision > 0)
        {
            return Ok(None);
        }
        self.with_prior_publication_snapshot(|db| {
            let selected=ReadRevision::current(db)?;
            ensure!(expected.pin()==Some(selected.pin),
                "revision conflict: prior local snapshot changed");
            // Selected native documents carry their own executable SHA, so this
            // seam assembles only under the same executable.
            let executing_hash = capture.executable_digest(capture.executable_path())
                .context("native_evidence_required: executable was not hashed at admission")?;
            if selected_producer_hash(db, &selected)? != executing_hash {
                return Ok(None);
            }
            // Actual selected reuse is authenticated by selected_reusable_native below;
            // unrelated retained versions must not be decoded.
            let previous_options:crate::model::ReconcileOptions = db.query_row(
                "SELECT reconcile_options FROM index_metadata WHERE singleton=1",[],
                |r|r.get::<_,String>(0))?.parse::<serde_json::Value>()
                    .and_then(serde_json::from_value).context(SelectedIntegrity("incompatible_index: stored capture decode failed".into()))?;
            let mut previous_inputs=BTreeMap::new();
            for row in db.prepare("SELECT input_key,payload FROM revision_capture_inputs WHERE revision_id=?1 ORDER BY input_key")?
                .query_map([&selected.key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))? {
                let (key,payload)=row?;
                selected_ensure!(previous_inputs.insert(key,serde_json::from_str(&payload).context(SelectedIntegrity("incompatible_index: stored JSON decode failed".into()))?).is_none(),
                    "incompatible_index: duplicate prior capture input");
            }
            let mut previous=vec![];
            for row in db.prepare("SELECT d.path,d.language,d.content_hash,d.byte_length,d.source_bytes
                FROM revision_documents m JOIN document_versions d ON d.vid=m.vid
                WHERE m.revision_id=?1 ORDER BY m.ordinal")?
                .query_map([&selected.key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,
                    r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,Vec<u8>>(4)?)))? {
                use sha2::{Digest,Sha256};
                let (path,language,hash,length,bytes)=row?;
                selected_ensure!(length>=0 && length as usize==bytes.len()
                    && bytes.len()<=256*1024*1024
                    && hex::encode(Sha256::digest(&bytes))==hash,
                    "incompatible_index: prior captured source witness mismatch");
                previous.push(SourceFile {path,language,hash,text:String::from_utf8(bytes).context(SelectedIntegrity("incompatible_index: stored source encoding".into()))?});
            }
            let Some(selected_paths) = crate::indexer::measure_persisted_change(
                &previous,&previous_options,&previous_inputs,capture)? else { return Ok(None); };
            let root=Path::new(&self.workspace_root);
            let mut measured=vec![];
            for file in capture.files() {
                if selected_paths.contains(&file.path) {
                    let changed=native_evidence::measure_captured_document(
                        capture,root,self.root_id(),&file.path,cancel, |_| {})?;
                    measured.push(changed);
                } else {
                    measured.push(self.selected_reusable_native(db,&selected,file).context("incompatible_index: prior native witness invalid")?);
                }
            }
            let artifact=native_evidence::assemble_selected_revision(
                capture,root,self.root_id(),measured,cancel)?;
            Ok(Some(artifact))
        })
    }

    /// R-1: a reused projection's stored row must carry the fresh projection
    /// hash. Its child rows were bound to that hash when Trellis wrote and
    /// validated them, so they are not decoded again here. A mismatch is typed
    /// index corruption.
    fn verify_reusable_projection(
        &self,
        db: &Connection,
        ids: &V8DocumentProjection,
        reuse: ReusedFamilies,
        extraction: Option<&crate::model::FileExtraction>,
    ) -> Result<()> {
        if reuse.graph {
            let (version, hash, state, class_state, stored_f):
                (String,String,String,String,Option<String>) = db.query_row(
                "SELECT v.id,g.graph_hash,g.state,g.class_extraction_state,g.class_extraction_payload
                    FROM graph_projections g JOIN document_versions v ON v.vid=g.vid
                    WHERE g.graph_hash=?1",
                [&ids.graph_hash],
                |r| Ok((r.get(0)?, r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
            )?;
            let expected_f = extraction.map(json).transpose()?;
            control_ensure!(
                state == "ready"
                    && stored_f == expected_f
                    && (if extraction.is_some() {
                        class_state == "ready"
                    } else {
                        class_state == "notApplicable"
                    }),
                "incompatible_index: reusable class extraction witness mismatch"
            );
            control_ensure!(
                version == ids.version_id && hash == ids.graph_hash,
                "incompatible_index: reusable graph witness mismatch"
            );
        }
        if reuse.class {
            let (graph_id, hash): (String, String) = db.query_row(
                "SELECT g.graph_hash,c.content_hash FROM class_projections c
                    JOIN graph_projections g ON g.gid=c.gid WHERE c.content_hash=?1",
                [&ids.class_hash],
                |r| Ok((graph_id_row(r, 0)?, r.get(1)?)),
            )?;
            control_ensure!(
                graph_id == ids.graph_id && hash == ids.class_hash,
                "incompatible_index: reusable class witness mismatch"
            );
        }
        Ok(())
    }

    /// Authenticate candidates in a read snapshot before entering the writer lock.
    /// A missing or corrupt prior witness is never treated as permission to reuse.
    fn preflight_local_reuse(
        &self,
        graph: &Graph,
        prepared: &LocalPrepared,
        rows: &BTreeMap<&str, PublicationRows<'_>>,
        class_complete: bool,
    ) -> Result<PreflightReuse> {
        self.with_prior_publication_snapshot(|db| {
            let selected = ReadRevision::current(db)?;
            ensure!(
                selected.pin == prepared.prior_pin,
                "revision conflict: selected local head changed"
            );
            let files: BTreeMap<_, _> = graph
                .files
                .iter()
                .map(|file| (file.path.as_str(), file))
                .collect();
            let mut families = BTreeMap::new();
            let mut existing_ids = BTreeMap::new();
            let mut count = 0;
            let mut statement = db.prepare(
                "SELECT m.path,m.language,v.id,
                g.graph_hash,c.content_hash,v.content_hash,v.extraction_context,
                v.producer_id,v.producer_version
                FROM revision_documents m JOIN document_versions v ON v.vid=m.vid
                JOIN graph_projections g ON g.gid=m.gid
                LEFT JOIN class_projections c ON c.cid=m.cid
                WHERE m.revision_id=?1 ORDER BY m.ordinal",
            )?;
            for row in statement.query_map([&selected.key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    graph_id_row(r, 3)?,
                    class_id_row(r, 4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            })? {
                let (
                    path,
                    language,
                    version_id,
                    graph_id,
                    class_id,
                    hash,
                    context,
                    producer_id,
                    producer_version,
                ) = row?;
                count += 1;
                let old = prepared
                    .prior_ids
                    .get(&path)
                    .context("prior selected ID missing")?;
                selected_ensure!(
                    old.version_id == version_id
                        && old.graph_id == graph_id
                        && Some(old.class_id.as_str()) == class_id.as_deref(),
                    "incompatible_index: local selected manifest changed"
                );
                let Some(file) = files.get(path.as_str()) else {
                    selected_ensure!(
                        prepared.removed_paths.contains(&path),
                        "incompatible_index: unrecorded local removal"
                    );
                    continue;
                };
                if prepared.changed_paths.contains(&path) {
                    continue;
                }
                selected_ensure!(
                    file.language == language
                        && producer_id == prepared.native.producer.id
                        && producer_version == prepared.native.producer.version
                        && context
                            == crate::native_records::native_extraction_context(
                                &prepared.native.producer,
                                &language,
                                &prepared.native.revision,
                            )?,
                    "incompatible_index: local producer or extraction context changed"
                );
                {
                    selected_ensure!(
                        hash == file.hash,
                        "incompatible_index: reusable captured content hash differs"
                    );
                    let (next_class_id, next_class_hash) = if class_complete
                        && !prepared.recomposes_rust()
                        && prepared.prior_class_complete.get(&path) == Some(&true)
                    {
                        (old.class_id.clone(), old.class_hash.clone())
                    } else {
                        let grouped = rows
                            .get(path.as_str())
                            .context("local class projection rows missing")?;
                        #[cfg(test)]
                        LOCAL_CLASS_PROJECTION_HASHES.with(|count| count.set(count.get() + 1));
                        v8_class_projection(&old.graph_id, grouped)
                    };
                    selected_ensure!(
                        families
                            .insert(
                                path.clone(),
                                ReusedFamilies {
                                    native: true,
                                    graph: true,
                                    class: next_class_hash == old.class_hash,
                                }
                            )
                            .is_none(),
                        "incompatible_index: duplicate reused path"
                    );
                    existing_ids.insert(
                        path,
                        V8DocumentProjection {
                            version_id,
                            graph_id,
                            class_id: next_class_id,
                            graph_hash: old.graph_hash.clone(),
                            class_hash: next_class_hash,
                        },
                    );
                }
            }
            selected_ensure!(
                count == prepared.prior_ids.len()
                    && existing_ids.len() + prepared.changed_paths.len() == files.len(),
                "incompatible_index: local selected head incomplete"
            );
            Ok(PreflightReuse {
                pin: Some(selected.pin),
                families,
                existing_ids,
            })
        })
    }

    fn preflight_reuse(
        &self,
        graph: &Graph,
        native: &crate::native_records::Artifact,
        extractions: &BTreeMap<String, crate::model::FileExtraction>,
        expected: &ExpectedPublication,
        rows: &BTreeMap<&str, PublicationRows<'_>>,
    ) -> Result<PreflightReuse> {
        if self.disposition() != RecoveryDisposition::Ready
            || !match expected {
                ExpectedPublication::Pin(pin) => pin.index_revision > 0,
                ExpectedPublication::Recovery(baseline) => {
                    baseline.compatible && baseline.pin().is_some_and(|p| p.index_revision > 0)
                }
            }
        {
            return Ok(PreflightReuse::default());
        }
        self.with_prior_publication_snapshot(|db| {
            let selected = ReadRevision::current(db)?;
            if !match expected {
                ExpectedPublication::Pin(pin) => *pin == selected.pin,
                ExpectedPublication::Recovery(baseline) => {
                    baseline.pin() == Some(selected.pin) && baseline.compatible
                }
            } || selected.pin.index_revision == 0
            {
                return Ok(PreflightReuse::default());
            }
            // T00 attests only versions actually reused below. Unselected
            // historical versions must not affect this fresh publication.
            let drift = selected_producer_hash(db, &selected)? != native.producer.executable_hash;
            let documents: BTreeMap<_, _> = native.revision.documents.iter()
                .map(|doc| (doc.key.path.as_str(), doc)).collect();
            let coverages: BTreeMap<_, _> = native.coverage.iter()
                .map(|coverage| (coverage.document_path.as_str(), coverage)).collect();
            let mut old = BTreeMap::new();
            let mut stmt = db.prepare(
                "SELECT m.path,v.id,g.graph_hash,
                c.content_hash
                FROM revision_documents m JOIN document_versions v ON v.vid=m.vid
                JOIN graph_projections g ON g.gid=m.gid
                LEFT JOIN class_projections c ON c.cid=m.cid
                WHERE m.revision_id=?1 ORDER BY m.path",
            )?;
            for row in stmt.query_map([&selected.key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    graph_id_row(row,2)?,
                    class_id_row(row,3)?,
                ))
            })? {
                let (path, version, projection, class) = row?;
                selected_ensure!(
                    old.insert(path, (version, projection, class)).is_none(),
                    "incompatible_index: duplicate prior manifest document"
                );
            }
            // Equal fresh IDs under the same producer trust the validated head
            // (#225). Drift and partial-family reuse retain the R-1 witness checks.
            // These are pure per-document values, computed on workers.
            let never = AtomicBool::new(false);
            let computed = crate::parallel::map_ordered(
                &graph.files,
                crate::parallel::default_workers(),
                &never,
                |_, file| -> Result<(V8DocumentProjection, Option<String>, bool)> {
                    let grouped =
                        rows.get(file.path.as_str()).context("publication rows missing")?;
                    let ids = v8_document_projection(file, native, grouped)?;
                    let reused_version =
                        old.get(&file.path).is_some_and(|(version, _, _)| *version == ids.version_id);
                    let trusted = !drift && old.get(&file.path).is_some_and(
                        |(version, graph, class)| {
                            *version == ids.version_id
                                && *graph == ids.graph_id
                                && class.as_deref() == Some(ids.class_id.as_str())
                        },
                    );
                    let witness = if !trusted && (drift || reused_version) {
                        Some(publication_native_witness(
                            documents.get(file.path.as_str())
                                .context("new native document absent")?,
                            &native.producer,
                            coverages.get(file.path.as_str())
                                .context("new native coverage absent")?,
                            grouped,
                        )?)
                    } else {
                        None
                    };
                    Ok((ids, witness, trusted))
                },
            );
            let mut families = BTreeMap::new();
            for (file, computed) in graph.files.iter().zip(computed) {
                let (ids, measured, trusted) = computed.context("preflight projection absent")??;
                if trusted {
                    families.insert(file.path.clone(), ReusedFamilies {
                        native: true, graph: true, class: true,
                    });
                    continue;
                }
                // An equal version ID means equal content, extraction context and
                // producer version; its stored witness binds the measured facts.
                let prior_witness: Option<String> = match &measured {
                    Some(_) => db.query_row(
                        "SELECT native_witness FROM document_versions WHERE id=?1",
                        [&ids.version_id], |r| r.get(0),
                    ).optional()?,
                    None => None,
                };
                if let (Some(measured), Some(prior_witness)) = (&measured, &prior_witness)
                    && measured != prior_witness
                {
                    // The new executable FULLY measured this document. Equal
                    // document/version inputs cannot silently acquire different
                    // measured facts under Decision 0003.
                    ensure!(!drift,
                        "native_producer_version_required: measured facts changed under the same nativeProducerVersion; bump producer version before indexing");
                    return Err(ControlIntegrity(
                        "incompatible_index: reusable normalized native witness mismatch".into(),
                    )
                    .into());
                }
                if let Some((old_version, old_graph, old_class)) = old.get(&file.path) {
                    let reused = ReusedFamilies {
                        native: *old_version == ids.version_id,
                        graph: *old_graph == ids.graph_id,
                        class: old_class.as_deref() == Some(ids.class_id.as_str()),
                    };
                    selected_ensure!(
                        !reused.graph || reused.native,
                        "incompatible_index: graph reused with different native version"
                    );
                    control_ensure!(
                        !reused.class || reused.graph,
                        "incompatible_index: class reused with different graph projection"
                    );
                    if reused.native || reused.graph || reused.class {
                        control_ensure!(
                            !reused.native || prior_witness.is_some(),
                            "incompatible_index: reusable native version absent"
                        );
                        self.verify_reusable_projection(
                            db,
                            &ids,
                            reused,
                            extractions.get(&file.path),
                        )?;
                        families.insert(file.path.clone(), reused);
                    }
                }
            }
            Ok(PreflightReuse {
                pin: Some(selected.pin),
                families,
                existing_ids: BTreeMap::new(),
            })
        })
    }

    /// Read recovery extractions only after the compact plan selected the paths.
    fn load_local_class_extractions(
        &self,
        prepared: &LocalPrepared,
        paths: &BTreeSet<String>,
        cancel: &CancelFlag,
    ) -> Result<BTreeMap<String, crate::model::FileExtraction>> {
        if paths.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.with_prior_publication_snapshot(|db| {
            let selected = ReadRevision::current(db)?;
            ensure!(
                selected.pin == prepared.prior_pin,
                "revision conflict: local class recovery head changed"
            );
            let mut statement = db.prepare(
                "SELECT g.class_extraction_payload FROM revision_documents m
                 JOIN graph_projections g ON g.gid=m.gid
                 WHERE m.revision_id=?1 AND m.path=?2",
            )?;
            let mut extractions = BTreeMap::new();
            for path in paths {
                check_cancel(cancel)?;
                let payload: Option<String> =
                    statement.query_row(params![selected.key, path], |row| row.get(0))?;
                let payload = payload.context(SelectedIntegrity(
                    "incompatible_index: class recovery extraction missing".into(),
                ))?;
                #[cfg(test)]
                LOCAL_CLASS_EXTRACTION_READS.with(|count| count.set(count.get() + 1));
                extractions.insert(
                    path.clone(),
                    serde_json::from_str(&payload).context(SelectedIntegrity(
                        "incompatible_index: stored class extraction decode failed".into(),
                    ))?,
                );
            }
            Ok(extractions)
        })
    }

    fn prepare_stream_class_catalog(
        spool: &dyn SpoolReader,
        order: &[usize],
        cancel: &CancelFlag,
    ) -> Result<(crate::class_catalog::Catalog, bool)> {
        let limits = crate::class_catalog::Limits::default();
        // All class-catalog files were extracted and stored by the sorted native
        // owner before this publisher was entered. Replay in the same path
        // order to preserve catalog warning and class ordering.
        let mut composer =
            crate::class_catalog::CatalogComposer::new(spool.len(), spool.stats().symbols, limits);
        let mut replay = order.to_vec();
        replay.sort_by(|a, b| {
            spool.header().revision.documents[*a]
                .key
                .path
                .as_bytes()
                .cmp(spool.header().revision.documents[*b].key.path.as_bytes())
        });
        let mut summaries = Vec::new();
        for index in replay {
            let document = &spool.header().revision.documents[index];
            if crate::class_catalog::supports_language(&document.key.language) {
                check_cancel(cancel)?;
                let extraction = spool
                    .read_extraction(index)
                    .map_err(native_spool_read_failure)?;
                summaries.push(extraction.summary());
                if composer.is_open() {
                    composer.push(&extraction);
                }
            }
        }
        let complete = crate::class_catalog::plan_complete_catalog(
            &summaries,
            spool.len(),
            spool.stats().symbols,
            limits,
        )
        .is_some();
        Ok((composer.finish(), complete))
    }

    fn preflight_stream_reuse(
        &self,
        spool: &dyn SpoolReader,
        order: &[usize],
        classes: &crate::class_catalog::Catalog,
        expected: &ExpectedPublication,
        cancel: &CancelFlag,
    ) -> Result<PreflightReuse> {
        if self.disposition() != RecoveryDisposition::Ready
            || !match expected {
                ExpectedPublication::Pin(pin) => pin.index_revision > 0,
                ExpectedPublication::Recovery(baseline) => {
                    baseline.compatible && baseline.pin().is_some_and(|p| p.index_revision > 0)
                }
            }
        {
            return Ok(PreflightReuse::default());
        }
        self.with_prior_publication_snapshot(|db| {
            let selected = ReadRevision::current(db)?;
            if !match expected {
                ExpectedPublication::Pin(pin) => *pin == selected.pin,
                ExpectedPublication::Recovery(baseline) => {
                    baseline.pin() == Some(selected.pin) && baseline.compatible
                }
            } || selected.pin.index_revision == 0
            {
                return Ok(PreflightReuse::default());
            }
            // T00 attests only versions actually reused below. Unselected
            // historical versions must not affect this fresh publication.
            let drift = selected_producer_hash(db, &selected)? != spool.header().producer.executable_hash;
            let mut old = BTreeMap::new();
            let mut stmt = db.prepare(
                "SELECT m.path,v.id,g.graph_hash,
                c.content_hash
                FROM revision_documents m JOIN document_versions v ON v.vid=m.vid
                JOIN graph_projections g ON g.gid=m.gid
                LEFT JOIN class_projections c ON c.cid=m.cid
                WHERE m.revision_id=?1 ORDER BY m.path",
            )?;
            for row in stmt.query_map([&selected.key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    graph_id_row(row,2)?,
                    class_id_row(row,3)?,
                ))
            })? {
                let (path, version, projection, class) = row?;
                selected_ensure!(
                    old.insert(path, (version, projection, class)).is_none(),
                    "incompatible_index: duplicate prior manifest document"
                );
            }
            // Keep only one document's native and graph rows in memory while
            // authenticating per-document reuse against this read snapshot.
            let mut families = BTreeMap::new();
            let owner_paths = relation_owner_paths(classes);
            for &index in order {
                check_cancel(cancel)?;
                let (native, graph) = spool.read(index).map_err(native_spool_read_failure)?;
                let file = graph.files.first().context("stream graph document absent")?;
                let selected_classes = stream_document_classes(classes, &owner_paths, &file.path);
                let rows = publication_rows(&graph, &native, &selected_classes)?;
                let grouped = rows.get(file.path.as_str()).context("publication rows missing")?;
                let ids = v8_document_projection(file, &native, grouped)?;
                if !drift && old.get(&file.path).is_some_and(|(version, graph, class)| {
                    *version == ids.version_id
                        && *graph == ids.graph_id
                        && class.as_deref() == Some(ids.class_id.as_str())
                }) {
                    families.insert(file.path.clone(), ReusedFamilies {
                        native: true, graph: true, class: true,
                    });
                    continue;
                }
                let reused_version = old.get(&file.path)
                    .is_some_and(|(version, _, _)| *version == ids.version_id);
                let measured = if drift || reused_version {
                    Some(publication_native_witness(
                        native.revision.documents.first()
                            .context("new native document absent")?,
                        &native.producer,
                        native.coverage.first().context("new native coverage absent")?,
                        grouped,
                    )?)
                } else {
                    None
                };
                // An equal version ID means equal content, extraction context and
                // producer version; its stored witness binds the measured facts.
                let prior_witness: Option<String> = match &measured {
                    Some(_) => db.query_row(
                        "SELECT native_witness FROM document_versions WHERE id=?1",
                        [&ids.version_id], |r| r.get(0),
                    ).optional()?,
                    None => None,
                };
                if let (Some(measured), Some(prior_witness)) = (&measured, &prior_witness)
                    && measured != prior_witness
                {
                    // The new executable FULLY measured this document. Equal
                    // document/version inputs cannot silently acquire different
                    // measured facts under Decision 0003.
                    ensure!(!drift,
                        "native_producer_version_required: measured facts changed under the same nativeProducerVersion; bump producer version before indexing");
                    return Err(ControlIntegrity(
                        "incompatible_index: reusable normalized native witness mismatch".into(),
                    )
                    .into());
                }
                if let Some((old_version, old_graph, old_class)) = old.get(&file.path) {
                    let reused = ReusedFamilies {
                        native: *old_version == ids.version_id,
                        graph: *old_graph == ids.graph_id,
                        class: old_class.as_deref() == Some(ids.class_id.as_str()),
                    };
                    selected_ensure!(
                        !reused.graph || reused.native,
                        "incompatible_index: graph reused with different native version"
                    );
                    control_ensure!(
                        !reused.class || reused.graph,
                        "incompatible_index: class reused with different graph projection"
                    );
                    if reused.native || reused.graph || reused.class {
                        control_ensure!(
                            !reused.native || prior_witness.is_some(),
                            "incompatible_index: reusable native version absent"
                        );
                        let extraction = if crate::class_catalog::supports_language(&file.language) {
                            Some(spool.read_extraction(index).map_err(native_spool_read_failure)?)
                        } else {
                            None
                        };
                        self.verify_reusable_projection(
                            db,
                            &ids,
                            reused,
                            extraction.as_ref(),
                        )?;
                        families.insert(file.path.clone(), reused);
                    }
                }
            }
            Ok(PreflightReuse {
                pin: Some(selected.pin),
                families,
                existing_ids: BTreeMap::new(),
            })
        })
    }
    fn publish_inner_checked_target(
        &self,
        bundle: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
        ),
        leader: &topology::WriterGuard,
        plan: PublicationPlan<'_>,
        cancel: &CancelFlag,
        max_graph_json_bytes: usize,
        during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
    ) -> Result<IndexPin> {
        self.publish_inner_checked_target_with_local(
            bundle,
            leader,
            plan,
            cancel,
            (max_graph_json_bytes, None, None),
            during_tx,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_inner_checked_target_with_local(
        &self,
        bundle: (
            &Graph,
            &dyn AdmittedCapture,
            &crate::native_records::Artifact,
        ),
        leader: &topology::WriterGuard,
        plan: PublicationPlan<'_>,
        cancel: &CancelFlag,
        (max_graph_json_bytes, local, stream): (
            usize,
            Option<&LocalPrepared>,
            Option<&dyn SpoolReader>,
        ),
        mut during_tx: impl FnMut(PublishStage, &Connection) -> Result<()>,
        semantic: Option<(
            &crate::semantic_records::SemanticPublication,
            &crate::semantic_records::CapturedComponents,
        )>,
    ) -> Result<IndexPin> {
        let PublicationPlan { expected, target } = plan;
        #[cfg(feature = "test-support")]
        if self.semantic_test_hooks().work_counts_file.is_some() {
            crate::semantic_import::reset_publication_work(&bundle.2.revision.id, BTreeSet::new());
        }
        if let PublicationTarget::Live = target {
            self.ensure_not_recreate_pending()?;
        }
        let (graph, capture, native) = bundle;
        let source_files = if stream.is_some() {
            capture.files()
        } else {
            graph.files.as_slice()
        };
        let stream_order = if stream.is_some() {
            let by_path: BTreeMap<_, _> = native
                .revision
                .documents
                .iter()
                .enumerate()
                .map(|(index, doc)| (doc.key.path.as_str(), index))
                .collect();
            ensure!(
                by_path.len() == native.revision.documents.len(),
                "native_evidence_required: duplicate revision document path"
            );
            source_files
                .iter()
                .map(|file| {
                    by_path
                        .get(file.path.as_str())
                        .copied()
                        .context("native document missing captured graph path")
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        Self::enforce_selected_source_admission(graph, source_files, max_graph_json_bytes)?;
        ensure!(
            graph.schema_version == SCHEMA_VERSION,
            "unsupported graph schema"
        );
        check_cancel(cancel)?;
        let (stats, mut classes, extractions, class_complete) = if let Some(spool) = stream {
            ensure!(
                local.is_none(),
                "local and streamed publication cannot be combined"
            );
            let (classes, complete) =
                Self::prepare_stream_class_catalog(spool, &stream_order, cancel)?;
            (spool.stats().clone(), classes, BTreeMap::new(), complete)
        } else {
            let stats = if let Some(prepared) = local {
                ensure!(
                    prepared.prior_pin == expected.pin().context("local expected pin missing")?,
                    "revision conflict: local prepared pin changed"
                );
                graph.stats.clone()
            } else {
                validate_graph(graph, cancel)?
            };
            // Parse cached source before taking the writer lock. Projection and graph
            // still publish in one transaction with the same CAS/cancellation guard.
            let limits = crate::class_catalog::Limits::default();
            let class_paths: BTreeSet<_> = graph
                .files
                .iter()
                .filter(|f| crate::class_catalog::supports_language(&f.language))
                .map(|f| f.path.as_str())
                .collect();
            // Class extraction only consumes class/method/function symbols. Supply
            // each file's symbols once instead of rescanning the full graph per file.
            let mut class_symbols: BTreeMap<&str, Vec<Symbol>> = BTreeMap::new();
            for node in &graph.nodes {
                if class_paths.contains(node.path.as_str())
                    && matches!(
                        node.kind,
                        SymbolKind::Class | SymbolKind::Method | SymbolKind::Function
                    )
                {
                    class_symbols
                        .entry(node.path.as_str())
                        .or_default()
                        .push(node.clone());
                }
            }
            let mut extractions: BTreeMap<String, crate::model::FileExtraction> = graph
                .files
                .iter()
                .filter(|file| {
                    class_paths.contains(file.path.as_str())
                        && local.is_none_or(|prepared| prepared.changed_paths.contains(&file.path))
                })
                .map(|file| {
                    Ok((
                        file.path.clone(),
                        crate::model::FileExtraction::extract_file(
                            file,
                            class_symbols
                                .get(file.path.as_str())
                                .map(Vec::as_slice)
                                .unwrap_or(&[]),
                            cancel,
                            limits,
                        )?,
                    ))
                })
                .collect::<Result<_>>()?;
            let mut summaries: BTreeMap<_, _> = extractions
                .iter()
                .map(|(path, extraction)| (path.clone(), extraction.summary()))
                .collect();
            if let Some(prepared) = local {
                for path in &class_paths {
                    if !prepared.changed_paths.contains(*path) {
                        let summary =
                            prepared
                                .prior_summaries
                                .get(*path)
                                .context(SelectedIntegrity(
                                    "incompatible_index: local class summary inventory incomplete"
                                        .into(),
                                ))?;
                        summaries.insert((*path).to_owned(), summary.clone());
                    }
                }
            }
            selected_ensure!(
                summaries.len() == class_paths.len(),
                "incompatible_index: local class summary inventory incomplete"
            );
            let metadata = crate::class_catalog::plan_complete_catalog(
                summaries.values(),
                graph.files.len(),
                graph.stats.symbols,
                limits,
            );
            let complete = metadata.is_some();
            // Rust impl blocks merge into classes of other documents (#452), so a
            // changed, removed or recovered Rust document recomposes the revision
            // from every stored F instead of reusing per-document projections.
            let rust_touched = local.is_some_and(LocalPrepared::recomposes_rust);
            if let Some(prepared) = local {
                let recovery_paths = class_paths
                    .iter()
                    .filter(|path| {
                        !prepared.changed_paths.contains(**path)
                            && (!complete
                                || rust_touched
                                || !prepared
                                    .prior_class_complete
                                    .get(**path)
                                    .copied()
                                    .unwrap_or(false))
                    })
                    .map(|path| (*path).to_owned())
                    .collect();
                extractions.extend(self.load_local_class_extractions(
                    prepared,
                    &recovery_paths,
                    cancel,
                )?);
            }
            let classes = if local.is_some()
                && !rust_touched
                && let Some(metadata) = metadata
            {
                // Sparse payload: complete unchanged selections keep their immutable CID.
                // Only changed and recovered files contribute class rows here.
                let mut classes = crate::class_catalog::Catalog {
                    classes: Vec::new(),
                    relations: Vec::new(),
                    warnings: metadata.warnings,
                    truncated: metadata.truncated,
                    ..Default::default()
                };
                for extraction in extractions.values() {
                    check_cancel(cancel)?;
                    let file = crate::class_catalog::complete_file_catalog(extraction);
                    classes.classes.extend(file.classes);
                    classes.relations.extend(file.relations);
                }
                classes
            } else {
                Self::compose_selected_class_catalog(graph, &extractions, limits)?
            };
            (stats, classes, extractions, complete)
        };
        let source_bytes: BTreeMap<&str, usize> = capture
            .files()
            .iter()
            .map(|file| (file.path.as_str(), file.text.len()))
            .collect();
        classes
            .fit_stored_budgets(|path| source_bytes.get(path).map_or(0, |bytes| *bytes as i64))?;
        // The public read_status guard has this exact singleton JSON ceiling.
        // Refuse over-limit catalog warnings before paired CAS.
        ensure!(
            classes.relations.iter().all(|r| r.target.is_none()
                && r.candidate_ids.is_empty()
                && r.match_kind == "unmatched"),
            "unsafe_index: lexical class relationship"
        );
        ensure!(
            json(&classes.warnings)?.len() <= 256 * 1024,
            "incompatible_index: class catalog byte budget exceeded before publication"
        );
        let rows = if stream.is_some() {
            BTreeMap::new()
        } else {
            publication_rows(graph, native, &classes)?
        };
        check_cancel(cancel)?;
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        let publication = (|| {
            // Declared before the connection and its transaction, so it drops after both.
            let _intent = matches!(target, PublicationTarget::Live).then(|| self.write_intent());
            let mut db = match target {
                PublicationTarget::Live => PublicationConnection::Live(self.cache_write()?),
                PublicationTarget::Stage(stage) => {
                    leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
                    stage.verify_path()?;
                    let db = open_index(&stage.path, true)?;
                    stage.verify_path()?;
                    PublicationConnection::Stage(db)
                }
            };
            // Retention is disposable. An unavailable catalog cannot block native recovery.
            let retained_state = match self.attach_retention(&db) {
                Ok(state) => Some(state),
                Err(error) if producer_retention::unavailable_catalog(&error) => {
                    let _ = db.execute_batch("DETACH DATABASE retained");
                    None
                }
                Err(error) => return Err(typed_storage_full(error)),
            };
            let recovering_semantics = self.needs_rebuild() || self.is_recreate_pending();
            // Keep this exact SQLite connection open across preflight. data_version
            // values from different connections cannot fence a concurrent SQL rewrite.
            let admitted_version: i64 =
                storage_result(db.pragma_query_value(None, "data_version", |r| r.get(0)))?;
            #[cfg(test)]
            during_tx(PublishStage::BeforeReuseAuthentication, &db)?;
            #[cfg(test)]
            if let Some(spool) = stream {
                let hook = self
                    .test_stream_before_preflight_hook
                    .lock()
                    .unwrap()
                    .take();
                if let Some(hook) = hook {
                    hook(spool);
                }
            }
            let reuse = if let Some(prepared) = local {
                ensure!(
                    matches!(target, PublicationTarget::Live),
                    "local evidence cannot use a private stage"
                );
                self.preflight_local_reuse(graph, prepared, &rows, class_complete)?
            } else if let Some(spool) = stream {
                self.preflight_stream_reuse(spool, &stream_order, &classes, &expected, cancel)?
            } else if matches!(target, PublicationTarget::Live) {
                // A stored hash that differs from the fresh one is typed index
                // corruption: the next publication rebaselines from fresh facts.
                self.preflight_reuse(graph, native, &extractions, &expected, &rows)?
            } else {
                PreflightReuse::default()
            };
            let after_preflight: i64 =
                storage_result(db.pragma_query_value(None, "data_version", |r| r.get(0)))?;
            ensure!(
                after_preflight == admitted_version,
                "incompatible_index: cache changed during reuse authentication"
            );
            // A publication is one transaction; with SQLite's default ~2 MiB cache its
            // dirty pages spill to the file mid-transaction (#209). This connection is
            // opened per publication, so the larger cache lasts only as long as it does.
            let cache_kib = self.publication_cache_kib.load(Ordering::Acquire);
            storage_result(db.pragma_update(None, "cache_size", -cache_kib))?;
            during_tx(PublishStage::BeforeTransaction, &db)?;
            // Only the live index has readers; a private stage has none. Declared
            // before the transaction so it drops after it: on an error or unwind
            // the mark stays set until the rollback has released the lock.
            let mut readers_blocked = matches!(target, PublicationTarget::Live)
                .then(|| ReadersBlockedWatch::new(&self.publication_gate, source_files.len()));
            let tx = storage_result(db.transaction_with_behavior(TransactionBehavior::Immediate))?;
            let current = match target {
                PublicationTarget::Live => self.recovery_baseline_preflight(&tx)?,
                PublicationTarget::Stage(_) => self.recovery_baseline(&tx)?,
            };
            let locked_version: i64 =
                storage_result(tx.pragma_query_value(None, "data_version", |r| r.get(0)))?;
            ensure!(
                locked_version == admitted_version,
                "incompatible_index: cache changed after admission"
            );
            match &expected {
                ExpectedPublication::Pin(expected_pin) => ensure!(
                    current.pin == Some(*expected_pin),
                    "revision conflict: expected {expected_pin:?}, found {:?}",
                    current.pin
                ),
                ExpectedPublication::Recovery(expected_baseline) => ensure!(
                    current.witness == expected_baseline.witness
                        && current.pin == expected_baseline.pin,
                    "revision conflict: private recovery baseline changed"
                ),
            }
            ensure!(
                reuse.pin.is_none() || reuse.pin == current.pin,
                "revision conflict: authenticated reuse snapshot changed"
            );
            let compatible = current.compatible;
            let old_pin = current.pin;
            let schema: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            // The compatible old snapshot was decoded under preflight's read snapshot;
            // the data_version and expected-pin CAS above bind it to this transaction.
            let decoded = compatible;
            if let PublicationTarget::Live = target {
                self.ensure_not_recreate_pending()?;
            }
            ensure!(
                schema == DATABASE_SCHEMA_VERSION,
                "incompatible_index: unsupported schema cannot be rebaselined"
            );
            let rebaseline = !compatible
                || !decoded
                || (matches!(target, PublicationTarget::Live) && self.needs_rebuild());
            let prior_scan = (!rebaseline)
                .then(|| compare_capture_snapshot(&tx, capture))
                .transpose()?;
            if let Some(comparison) = prior_scan {
                ensure!(
                    comparison.examined > 0,
                    "incompatible_index: empty prior scan comparison"
                );
                let _changed = comparison.changed();
            }
            ensure!(
                source_files.len() == native.revision.documents.len(),
                "graph/native document cardinality mismatch"
            );
            let mut documents_by_key: HashMap<(&str, &str), Vec<_>> = HashMap::new();
            for doc in &native.revision.documents {
                documents_by_key
                    .entry((doc.key.language.as_str(), doc.key.path.as_str()))
                    .or_default()
                    .push(doc);
            }
            let mut captured_by_key: HashMap<(&str, &str), Vec<_>> = HashMap::new();
            for source in capture.files() {
                captured_by_key
                    .entry((source.language.as_str(), source.path.as_str()))
                    .or_default()
                    .push(source);
            }
            for file in source_files {
                let key = (file.language.as_str(), file.path.as_str());
                ensure!(
                    documents_by_key
                        .get(&key)
                        .is_some_and(|docs| docs.iter().any(|doc| {
                            doc.content_hash == file.hash && doc.byte_length == file.text.len()
                        }))
                        && captured_by_key
                            .get(&key)
                            .is_some_and(|sources| sources.contains(&file)),
                    "graph/native captured source mismatch"
                );
            }
            let revision = IndexPin {
                index_generation: if rebaseline {
                    uuid::Uuid::new_v4()
                } else {
                    old_pin
                        .context("index_not_ready: prior index pin is not decodable")?
                        .index_generation
                },
                index_revision: if rebaseline {
                    1
                } else {
                    old_pin
                        .context("index_not_ready: prior index pin is not decodable")?
                        .index_revision
                        .checked_add(1)
                        .filter(|n| *n <= 9_007_199_254_740_991)
                        .context("revision overflow")?
                },
            };
            if !rebaseline {
                validate_supersessions(&tx)?;
            }
            if rebaseline {
                tx.execute_batch(
                    "DELETE FROM revision_producer_bindings; DELETE FROM native_binding_epoch;",
                )?;
            }
            if rebaseline {
                // An incompatible/corrupt generation is explicitly replaced, never served.
                // Only compatible same-generation publication appends history.
                native_first::clear(&tx)?;
                tx.execute_batch("DELETE FROM semantic_release_candidate_payloads; DELETE FROM semantic_reference_roles; DELETE FROM semantic_reference_candidates; DELETE FROM semantic_symbol_targets; DELETE FROM semantic_declaration_binding_symbols; DELETE FROM semantic_declaration_join_candidates; DELETE FROM semantic_call_candidates; DELETE FROM semantic_call_possible_dispatch; DELETE FROM semantic_call_join_candidates; DELETE FROM semantic_type_relationships; DELETE FROM semantic_references; DELETE FROM semantic_symbols; DELETE FROM semantic_declaration_bindings; DELETE FROM semantic_call_bindings; DELETE FROM semantic_provenance; DELETE FROM semantic_coverage_freshness; DELETE FROM semantic_basis_lookup_dependencies; DELETE FROM semantic_basis; DELETE FROM semantic_coverage_roles; DELETE FROM semantic_coverage_reasons; DELETE FROM semantic_coverage; DELETE FROM semantic_payloads; DELETE FROM semantic_revision_raw_selections; DELETE FROM semantic_batch_witness_documents; DELETE FROM semantic_batch_witnesses; DELETE FROM semantic_raw_proofs; DELETE FROM semantic_raw_captures; DELETE FROM semantic_raw_exclusions; DELETE FROM semantic_raw_inherited; DELETE FROM semantic_raw_batches; DELETE FROM semantic_import_reports; DELETE FROM semantic_requested_producer_languages; DELETE FROM semantic_requested_producers; DELETE FROM semantic_revision_producers; DELETE FROM semantic_producer_languages; DELETE FROM semantic_producers; DELETE FROM revision_documents; DELETE FROM revision_capture_inputs;
                DELETE FROM native_version_references; DELETE FROM native_version_capability_gaps; DELETE FROM native_version_macro_expansions;
                DELETE FROM native_version_capability_families;
                DELETE FROM native_version_call_regions; DELETE FROM native_version_calls;
                DELETE FROM native_version_control_regions; DELETE FROM native_version_own_signature_types;
                DELETE FROM native_version_ancestor_signature_types; DELETE FROM native_version_parameters;
                DELETE FROM native_version_header_items; DELETE FROM native_version_headers;
                DELETE FROM head_search_fts; DELETE FROM native_version_search_cards;
                DELETE FROM native_version_declaration_ancestors; DELETE FROM native_version_declarations;
                DELETE FROM native_version_coverage_roles; DELETE FROM class_relations; DELETE FROM classes;
                DELETE FROM class_projections; DELETE FROM graph_display_labels;
                DELETE FROM graph_nodes; DELETE FROM graph_projections; DELETE FROM document_versions;
                DELETE FROM native_release_candidate_classes; DELETE FROM native_release_candidate_graphs;
                DELETE FROM native_release_candidate_versions; DELETE FROM native_revision_release_debt;
                DELETE FROM native_revision_supersessions; DELETE FROM native_revisions; DELETE FROM native_source_set_dependencies;
                DELETE FROM native_source_set_languages; DELETE FROM native_source_sets;
                DELETE FROM native_producer_inputs; DELETE FROM native_producer_languages;
                DELETE FROM native_producers;")?;
            }
            // A fresh schema has the binding tables but no epoch until its first
            // publication. Rebaseline removes the prior epoch and creates a new one.
            let epoch_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_binding_epoch WHERE singleton=1)",
                [],
                |row| row.get(0),
            )?;
            if !epoch_exists {
                control_ensure!(
                    rebaseline || old_pin.is_some_and(|pin| pin.index_revision == 0),
                    "incompatible_index: selected producer binding epoch invalid"
                );
                tx.execute(
                    "INSERT INTO native_binding_epoch VALUES(1,?1,?2)",
                    params![
                        revision.index_generation.to_string(),
                        revision.index_revision as i64
                    ],
                )?;
            }
            // The active manifest is full-rewrite, but old same-generation manifests
            // and their immutable version/projection trees remain for retained pins.
            // ImmutableAppend issues a few statement shapes per table for every row.
            tx.set_prepared_statement_cache_capacity(512);
            let mut immutable = ImmutableAppend::default();
            // After any rebaseline clear, before the first source row.
            let trigrams = symbol_trigrams::PublicationFill::begin(&tx)?;
            let components = crate::native_evidence::captured_components(
                capture,
                &native.producer.executable_hash,
            )?;
            let projections = if let Some(spool) = stream {
                let mut seen_paths = BTreeSet::new();
                // Persist the full captured revision header exactly once, including
                // the empty-workspace case. Per-document Artifacts keep only their
                // own document rather than cloning the full revision header.
                let empty_graph = Graph::default();
                let header_rows = BTreeMap::new();
                write_native(
                    &tx,
                    (native, capture, &empty_graph, &classes, &extractions),
                    revision,
                    &stats,
                    cancel,
                    &mut immutable,
                    &reuse,
                    &header_rows,
                    &graph.diagnostics,
                    class_complete,
                    NativeWrite::Header { ordinal_start: 0 },
                    &components,
                )?;
                // Decode and check a bounded batch and hash its projections and
                // witnesses on workers, then write it in order on this connection.
                // Batch b+1 is prepared while batch b is written, so at most two
                // batches are decoded at once. The spool's reads and every write
                // stay on this thread. A batch's failures are returned only at its
                // turn, after every earlier batch is written, and in document order
                // within it: the serial order.
                let batch_len = crate::parallel::default_workers() * 16;
                let owner_paths = relation_owner_paths(&classes);
                let decoder = spool.decoder();
                let prepare = |ordinal_start: usize, raws: Vec<(usize, RawSpoolDocument)>| {
                    prepare_stream_batch(
                        StreamBatchContext {
                            decoder,
                            native,
                            source_files,
                            classes: &classes,
                            owner_paths: &owner_paths,
                            reuse: &reuse,
                            max_graph_json_bytes,
                            cancel,
                        },
                        ordinal_start,
                        raws,
                    )
                };
                // Unit-test fault injection is per thread; the preparing thread sees
                // this one's.
                #[cfg(test)]
                let fault = crate::native_records::extraction_auth_fault_snapshot();
                std::thread::scope(|scope| -> Result<()> {
                    let mut cursor = 0usize;
                    let mut start_next = || {
                        (cursor < stream_order.len()).then(|| {
                            let ordinal_start = cursor;
                            let raws = next_stream_batch(
                                &stream_order,
                                &mut cursor,
                                batch_len,
                                STREAM_BATCH_RAW_BYTES,
                                |index| {
                                    let raw = spool.read_raw(index);
                                    let bytes =
                                        raw.document.as_ref().map_or(0, |(a, b)| a.len() + b.len())
                                            + raw.extraction.as_ref().map_or(0, Vec::len);
                                    (raw, bytes)
                                },
                            );
                            #[cfg(test)]
                            let fault = &fault;
                            let prepare = &prepare;
                            scope.spawn(move || {
                                #[cfg(test)]
                                let _fault =
                                    crate::native_records::enter_extraction_auth_fault(fault);
                                prepare(ordinal_start, raws)
                            })
                        })
                    };
                    let mut next = start_next();
                    while let Some(preparing) = next.take() {
                        let prepared = preparing
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                        next = start_next();
                        let (documents, precomputed): (Vec<_>, Vec<_>) =
                            prepared.into_iter().unzip();
                        let rows = documents
                            .iter()
                            .map(|document| {
                                publication_rows(
                                    &document.graph,
                                    &document.artifact,
                                    &document.classes,
                                )
                            })
                            .collect::<Result<Vec<_>>>()?;
                        for ((document, rows), precomputed) in
                            documents.iter().zip(&rows).zip(precomputed)
                        {
                            check_cancel(cancel)?;
                            let file = &document.graph.files[0];
                            let written = write_native(
                                &tx,
                                (
                                    &document.artifact,
                                    capture,
                                    &document.graph,
                                    &classes,
                                    &document.extractions,
                                ),
                                revision,
                                &stats,
                                cancel,
                                &mut immutable,
                                &reuse,
                                rows,
                                &graph.diagnostics,
                                class_complete,
                                NativeWrite::Document {
                                    ordinal: document.ordinal,
                                    captured_file: source_files
                                        .get(document.ordinal)
                                        .context("streamed captured document ordinal missing")?,
                                    precomputed,
                                },
                                &components,
                            )?;
                            let ids = written
                                .get(&file.path)
                                .context("missing streamed document projection")?;
                            during_tx(PublishStage::AfterFile, &tx)?;
                            if let Some(watch) = readers_blocked.as_mut() {
                                watch.check(&tx);
                            }
                            let grouped = rows
                                .get(file.path.as_str())
                                .context("streamed publication rows missing")?;
                            write_graph_document(
                                &tx,
                                grouped,
                                ids,
                                reuse.for_path(&file.path),
                                &mut immutable,
                            )?;
                            ensure!(
                                seen_paths.insert(file.path.clone()),
                                "duplicate streamed document path"
                            );
                        }
                    }
                    Ok(())
                })?;
                BTreeMap::new()
            } else {
                write_native(
                    &tx,
                    (native, capture, graph, &classes, &extractions),
                    revision,
                    &stats,
                    cancel,
                    &mut immutable,
                    &reuse,
                    &rows,
                    &graph.diagnostics,
                    class_complete,
                    NativeWrite::Header { ordinal_start: 0 },
                    &components,
                )?
            };
            let revision_key = format!(
                "pin:v1:{}:{}",
                revision.index_generation, revision.index_revision
            );
            let (executing_hash, binding_sha) = revision_producer_binding(&tx, &revision_key)?;
            ensure!(
                executing_hash == native.producer.executable_hash,
                "incompatible_index: published producer differs from captured executable"
            );
            tx.execute(
                "INSERT INTO revision_producer_bindings VALUES(?1,?2,?3)",
                params![revision_key, executing_hash, binding_sha],
            )?;
            if stream.is_none() {
                for f in source_files {
                    check_cancel(cancel)?;
                    during_tx(PublishStage::AfterFile, &tx)?;
                    if let Some(watch) = readers_blocked.as_mut() {
                        watch.check(&tx);
                    }
                    let ids = projections
                        .get(&f.path)
                        .context("missing graph projection")?;
                    let grouped = rows
                        .get(f.path.as_str())
                        .context("publication rows missing")?;
                    write_graph_document(
                        &tx,
                        grouped,
                        ids,
                        reuse.for_path(&f.path),
                        &mut immutable,
                    )?;
                }
            }
            immutable.finish(&tx)?;
            trigrams.finish(&tx)?;
            // The spool header carries the complete revision but no per-document facts.
            // Reconstruct the measured inventory from that same private spool for the
            // semantic validator; never validate against the header's empty fact lists.
            let measured_stream = if semantic.is_some()
                && let Some(spool) = stream
            {
                let mut measured = native.clone();
                for index in 0..spool.len() {
                    check_cancel(cancel)?;
                    let (document, _) = spool.read(index).map_err(native_spool_read_failure)?;
                    measured.coverage.extend(document.coverage);
                    measured.provenance.extend(document.provenance);
                    measured.declarations.extend(document.declarations);
                    measured.calls.extend(document.calls);
                    measured.control_regions.extend(document.control_regions);
                    measured.references.extend(document.references);
                    measured
                        .capability_reports
                        .extend(document.capability_reports);
                }
                Some(measured)
            } else {
                None
            };
            if let Some((semantic, captured)) = semantic {
                ensure!(
                    semantic
                        .provenance
                        .iter()
                        .all(|proof| proof.revision_id == native.revision.id),
                    "captured proof revision differs from candidate native revision"
                );
                crate::semantic_evidence::validate_evidence(
                    semantic,
                    measured_stream.as_ref().unwrap_or(native),
                    captured,
                )?;
            }
            let prior = old_pin.filter(|pin| !rebaseline && pin.index_revision > 0);
            if let (None, Some(prior)) = (semantic, prior) {
                native_first::write_pending(
                    &tx,
                    prior,
                    revision,
                    &self.identity.root_key,
                    &components.1,
                    &components.2,
                    cancel,
                )?;
            } else {
                write_semantic(
                    &tx,
                    native,
                    prior,
                    revision,
                    semantic,
                    &self.import_key_inputs(),
                )?;
                native_first::context::validate(&tx, &revision_key)?;
            }
            if let Some(prior) = old_pin.filter(|pin| !rebaseline && pin.index_revision > 0) {
                semantic_retention::copy(&tx, &semantic_pin_key(prior), &revision_key, None)?;
                semantic_retention::discarded(
                    &tx,
                    &semantic_pin_key(prior),
                    &revision_key,
                    retained_state.is_some(),
                )?;
            }
            self.materialize_reimport(
                &tx,
                &revision_key,
                retained_state.as_ref(),
                recovering_semantics,
                old_pin
                    .filter(|_| !rebaseline)
                    .map(semantic_pin_key)
                    .as_deref(),
            )?;
            search::publish_head(&tx, &revision_key)?;
            let publication_time = self.retention_time()?;
            ensure!(
                publication_time.as_secs() <= 9_007_199_254_740_991,
                "invalid_supersession_time"
            );
            let timestamp = publication_time.as_millis().to_string();
            if !rebaseline && let Some(prior) = old_pin.filter(|pin| pin.index_revision > 0) {
                let old_key = format!("pin:v1:{}:{}", prior.index_generation, prior.index_revision);
                stamp_predecessor(&tx, &old_key, publication_time.as_secs() as i64)?;
            }
            if rebaseline {
                tx.execute(
                "INSERT INTO index_metadata(singleton,schema_version,extractor_version,root_spelling,
                    root_device,root_inode,index_generation,index_revision,last_opened_at,
                    indexed_at,stats,diagnostics,reconcile_options)
                 SELECT 1,?9,?1,?2,?3,?4,?5,0,?6,'',?7,?8,NULL
                 WHERE NOT EXISTS(SELECT 1 FROM index_metadata)",
                params![
                    EXTRACTOR_VERSION,
                    self.workspace_root,
                    self.identity.device.to_string(),
                    self.identity.inode.to_string(),
                    revision.index_generation.to_string(),
                    publication_time.as_secs() as i64,
                    json(&IndexStats::default())?,
                    json(&Vec::<Diagnostic>::new())?,
                    DATABASE_SCHEMA_VERSION
                ],
            )?;
                tx.execute("UPDATE index_metadata SET root_spelling=?1,root_device=?2,root_inode=?3 WHERE singleton=1",
                params![self.workspace_root, self.identity.device.to_string(), self.identity.inode.to_string()])?;
            }
            tx.execute("UPDATE index_metadata SET schema_version=?8,extractor_version=?1,index_generation=?2,index_revision=?3,indexed_at=?4,stats=?5,diagnostics=?6,reconcile_options=?7 WHERE singleton=1",
            params![EXTRACTOR_VERSION, revision.index_generation.to_string(), revision.index_revision as i64,timestamp,json(&stats)?,json(&graph.diagnostics)?,json(capture.reconcile_options())?,DATABASE_SCHEMA_VERSION])?;
            immutable.counters.record(
                "manifest",
                &[
                    &EXTRACTOR_VERSION,
                    &revision.index_generation.to_string(),
                    &(revision.index_revision as i64),
                    &timestamp,
                    &json(&stats)?,
                    &json(&graph.diagnostics)?,
                    &json(capture.reconcile_options())?,
                ],
            )?;
            if rebaseline {
                tx.pragma_update(None, "user_version", DATABASE_SCHEMA_VERSION)?;
            }
            validate_paired_metadata(&tx, &self.identity.record_id, PairedManifestScope::Changing)?;
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM revision_documents WHERE revision_id=?1",
                [format!(
                    "pin:v1:{}:{}",
                    revision.index_generation, revision.index_revision
                )],
                |r| r.get(0),
            )?;
            ensure!(
                count == source_files.len() as i64,
                "incompatible_index: incomplete new revision manifest"
            );
            check_cancel(cancel)?;
            capture.verify(cancel)?;
            leader.verify()?;
            self.identity.verify()?;
            if let PublicationTarget::Stage(stage) = target {
                stage.verify_path()?;
                leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
            }
            if let Some(watch) = readers_blocked.as_mut() {
                watch.check(&tx);
            }
            self.publication_before_commit_hook.run();
            during_tx(PublishStage::BeforeCommit, &tx)?;
            check_cancel(cancel)?;
            capture.verify(cancel)?;
            leader.verify()?;
            self.identity.verify()?;
            if let PublicationTarget::Stage(stage) = target {
                stage.verify_path()?;
                leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
            }
            #[cfg(test)]
            if matches!(target, PublicationTarget::Live)
                && self
                    .test_publish_commit_busy_once
                    .swap(false, Ordering::AcqRel)
            {
                // Deterministic pre-commit rollback-journal contention: the live
                // transaction drops without publishing any part of this revision.
                anyhow::bail!("storage_busy: SQLite lock contention");
            }
            #[cfg(test)]
            if matches!(target, PublicationTarget::Live)
                && self
                    .test_publish_commit_typed_busy_once
                    .swap(false, Ordering::AcqRel)
            {
                // Same rollback point, but a direct typed SQLite contention.
                return Err(SqliteContention(()).into());
            }
            storage_result(tx.commit())?;
            self.published_admission.invalidate();
            // COMMIT released the lock; later failures are not a held rebuild.
            drop(readers_blocked);
            #[cfg(test)]
            if matches!(target, PublicationTarget::Live)
                && self
                    .test_publish_post_commit_busy_once
                    .swap(false, Ordering::AcqRel)
            {
                // Simulate an ambiguous post-COMMIT failure: the new pin is on
                // disk, but the caller has no successful publication result.
                anyhow::bail!("storage_busy: SQLite lock contention");
            }
            *self.writer_counters.lock().unwrap() = Some(immutable.counters);
            match target {
                PublicationTarget::Live => {
                    self.recovery_disposition
                        .store(RecoveryDisposition::Ready as u8, Ordering::Release);
                    self.recovery_required.store(false, Ordering::Release);
                }
                PublicationTarget::Stage(stage) => {
                    stage.verify_path()?;
                    leader.verify_exclusive_use(&self.roots.index_use_lock(&self.identity))?;
                }
            }
            Ok(revision)
        })();
        match target {
            PublicationTarget::Live => {
                publication.map_err(|error| self.report_index_failure(error))
            }
            PublicationTarget::Stage(_) => publication,
        }
    }

    /// A selected manifest is bound to the same admitted SQLite snapshot as its
    /// consumers. Only typed UUID/integer pin components enter these SQL literals;
    /// the caller never supplies SQL or a raw revision key.
    fn read_revision(&self, db: &Connection, expected: Option<IndexPin>) -> Result<ReadRevision> {
        self.read_revision_for(db, expected, false)
    }
    pub(crate) fn read_revision_for(
        &self,
        db: &Connection,
        expected: Option<IndexPin>,
        pre_startup: bool,
    ) -> Result<ReadRevision> {
        // A response's own Store already validated its head at admission and
        // every read of the response shares that snapshot.
        let head = match &self.admitted {
            Some((admitted, _)) if pre_startup => *admitted,
            _ => self.read_status_for(db, pre_startup)?.revision,
        };
        let pin = expected.unwrap_or(head);
        ensure!(
            pin.index_generation == head.index_generation
                && pin.index_revision > 0
                && pin.index_revision <= head.index_revision,
            "revision conflict: foreign or missing native pin"
        );
        let key = format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision);
        let state: Option<bool> = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM revision_capture_inputs i
                WHERE i.revision_id=r.id AND i.input_key IN ('__released:v1','__pending_release:v1'))
             FROM native_revisions r WHERE r.id=?1 AND r.published_index_revision=?2",
                params![key, pin.index_revision as i64],
                |r| r.get(0),
            )
            .optional()?;
        match state {
            Some(true) => return Err(PinExpired.into()),
            None if pin == head => {
                return Err(SelectedIntegrity("selected current revision missing".into()).into());
            }
            None => anyhow::bail!("revision conflict: missing native pin"),
            Some(false) => {}
        }
        let mut selected = ReadRevision::new(pin, key);
        // Within one response's snapshot, the admitted pin's successful
        // producer binding is shared; every check above ran again.
        if let Some((admitted, headers)) = &self.admitted
            && *admitted == pin
        {
            selected.headers = headers.clone();
        }
        selected.producer_hash(db)?;
        Ok(selected)
    }

    fn native_at<T>(
        &self,
        pin: IndexPin,
        read: impl FnOnce(&Connection, &ReadRevision) -> Result<T>,
    ) -> Result<T> {
        self.with_evidence(|db| {
            let selected = self.read_revision(db, Some(pin))?;
            read(db, &selected)
        })
    }

    /// Runs `read` over one retained native revision in a single read transaction.
    pub fn with_native_reader<T>(
        &self,
        pin: IndexPin,
        read: impl FnOnce(&NativeReader<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_evidence(|db| self.native_reader_on(db, pin, read))
    }

    /// [`Self::index_baseline`], then [`Self::with_native_reader`] at that pin, both in one
    /// SQLite snapshot, so no publication can commit between the two reads (#731). The
    /// outer error is the baseline's; the inner result is the native read's.
    pub fn with_baseline_native_reader<T>(
        &self,
        read: impl FnOnce(&NativeReader<'_>) -> Result<T>,
    ) -> Result<(IndexPin, Result<T>)> {
        let (db, pin) = (|| {
            self.ensure_not_recreate_pending()?;
            let db = self.open_evidence_snapshot()?;
            let pin = self
                .recovery_baseline(&db)?
                .pin
                .context("index_not_ready: prior index pin is not decodable")?;
            Ok((db, pin))
        })()
        .map_err(|error| self.report_index_failure(error))?;
        let read = (|| {
            self.ensure_evidence_admissible()?;
            self.admit_evidence(db)
        })()
        .map_err(|error| self.report_index_failure(error))
        .and_then(|response| {
            self.finish_evidence_response(
                response,
                |response| self.native_reader_on(&response.db, pin, read),
                || Ok(()),
                |_| {},
            )
        });
        Ok((pin, read))
    }

    fn native_reader_on<T>(
        &self,
        db: &Connection,
        pin: IndexPin,
        read: impl FnOnce(&NativeReader<'_>) -> Result<T>,
    ) -> Result<T> {
        let selected = self.read_revision(db, Some(pin))?;
        // The response connection is per request: bound its page cache for batch staging.
        let kib = crate::semantic_batch::limits::NATIVE_READER_CACHE_KIB;
        storage_result(db.pragma_update(None, "cache_size", -i64::try_from(kib)?))?;
        read(&NativeReader {
            store: self,
            db,
            selected: &selected,
        })
    }

    fn native_at_reconcile<T>(
        &self,
        pin: IndexPin,
        read: impl FnOnce(&Connection, &ReadRevision) -> Result<T>,
    ) -> Result<T> {
        (|| {
            let mut db = self.cache()?;
            let tx = storage_result(db.transaction())?;
            begin_read_snapshot(
                &tx,
                &self.roots.index_db(&self.identity),
                Duration::from_secs(5),
            )?;
            let selected = self.read_revision_for(&tx, Some(pin), true)?;
            read(&tx, &selected)
        })()
        .map_err(|error| self.report_index_failure(error))
    }

    /// Resolve one deduplicated captured proof by its authenticated capture tuple.
    pub fn semantic_raw_proof_at(
        &self,
        producer_id: &str,
        artifact_hash: &str,
        source_set_id: &str,
        captured_revision: &str,
        proof_id: &str,
    ) -> Result<Option<StoredRawProof>> {
        self.with_evidence(|db| {
            let row: Option<(String,Vec<u8>,String,String)> = db.query_row("SELECT p.record_kind,p.fact_digest,d.language,d.path FROM semantic_raw_captures c JOIN semantic_raw_proofs p ON p.capture_id=c.capture_id JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id WHERE c.producer_id=?1 AND c.artifact_hash=?2 AND c.source_set_id=?3 AND c.captured_revision=?4 AND p.proof_id=?5",params![producer_id,artifact_hash,source_set_id,captured_revision,id_codec::encode_digest(proof_id)],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
            row.map(|(record_kind,fact_digest,language,path)| {
                let fact_digest = id_codec::decode_digest(&fact_digest)?;
                selected_ensure!(crate::native_ids::digest(b"trellis.capture-proof.v1\0", &crate::native_ids::canonical(&serde_json::json!({"producerId":producer_id,"artifactHash":artifact_hash,"sourceSetId":source_set_id,"sourceRevision":captured_revision,"language":language,"relativePath":path,"factDigest":fact_digest}))) == proof_id,"incompatible_index: corrupt raw proof inventory");
                Ok(StoredRawProof {record_kind,fact_digest,language,path,artifact_hash: artifact_hash.to_owned()})
            }).transpose()
        })
    }

    /// Run `write` on a writable index connection. It takes no writer lease, so it is for a
    /// test that owns the index: no daemon or other writer may be publishing. Its open refuses
    /// a journal that may be hot, as every writable open does, and a live writer's committing
    /// journal looks hot from outside its lease (#197).
    #[cfg(feature = "test-support")]
    pub fn with_index_sql_for_tests<T>(
        &self,
        write: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let db = self.cache_write()?;
        write(&db)
    }

    /// Run `read` on a read-only index connection, the product read path: a live
    /// publication's journal is SQLite contention (`storage_busy` once the bounded wait is
    /// spent), never a hot-journal verdict. For tests that read while a daemon publishes.
    #[cfg(feature = "test-support")]
    pub fn with_index_read_for_tests<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let db = self.cache()?;
        let tx = storage_result(db.unchecked_transaction())?;
        begin_read_snapshot(
            &tx,
            &self.roots.index_db(&self.identity),
            Duration::from_secs(5),
        )?;
        read(&tx)
    }

    /// Freeze one pin's selected captures and requested tuple attribution in producer order.
    pub fn selected_raw_inputs_at(&self, pin: IndexPin) -> Result<Vec<SelectedRawBatch>> {
        self.selected_raw_input_results_at(pin)?
            .into_iter()
            .map(|(_, _, input)| input)
            .collect()
    }

    pub(crate) fn selected_raw_input_results_at(
        &self,
        pin: IndexPin,
    ) -> Result<Vec<SelectedRawBatchResult>> {
        self.selected_raw_input_results_at_with(pin, false, false)
    }

    fn selected_raw_input_results_at_with(
        &self,
        pin: IndexPin,
        reconciling: bool,
        metadata_only: bool,
    ) -> Result<Vec<SelectedRawBatchResult>> {
        let read = |db: &Connection, selected: &ReadRevision| {
            self.selected_raw_input_results_from_db(db, selected, pin, metadata_only, false)
        };
        if reconciling {
            self.native_at_reconcile(pin, read)
        } else {
            self.native_at(pin, read)
        }
    }

    fn selected_raw_input_results_from_db(
        &self,
        db: &Connection,
        selected: &ReadRevision,
        pin: IndexPin,
        metadata_only: bool,
        omit_binary: bool,
    ) -> Result<Vec<SelectedRawBatchResult>> {
        let mut inputs = Vec::new();
        let links: Vec<(String, i64, String)> = db.prepare(
            "SELECT producer_id,batch_id,captured_pin FROM semantic_revision_raw_selections WHERE revision_id=?1 ORDER BY producer_id"
        )?.query_map([&selected.key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (producer_id, batch_id, captured_key) in links {
            let descriptor: Option<(String,String,String,String)> = db.query_row(
                "SELECT h.version,h.executable_hash,p.kind,p.position_encoding FROM semantic_requested_producers h JOIN semantic_producers p ON p.id=h.id AND p.version=h.version WHERE h.revision_id=?1 AND h.id=?2",
                params![selected.key,producer_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
            ).optional()?;
            let (version, executable_hash, kind, encoding) =
                descriptor.context(SelectedIntegrity(
                    "incompatible_index: selected producer descriptor missing".into(),
                ))?;
            let languages = semantic_ordered(
                db,
                "SELECT ordinal,language FROM semantic_requested_producer_languages WHERE revision_id=?1 AND id=?2 ORDER BY ordinal",
                &[&selected.key, &producer_id],
            )?;
            let producer = crate::semantic_records::Producer {
                id: producer_id.clone(),
                version,
                executable_hash,
                kind: semantic_enum(kind)?,
                position_encoding: semantic_enum(encoding)?,
                languages,
            };
            let selected_source_set: String = db.query_row(
                "SELECT source_set_id FROM native_revisions WHERE id=?1",
                [&selected.key],
                |r| r.get(0),
            )?;
            let requested_documents = db.prepare(
                "SELECT language,path FROM semantic_coverage WHERE revision_id=?1 AND producer_id=?2 AND requested=1 ORDER BY language,path"
            )?.query_map(params![selected.key,producer_id], |r| Ok(crate::native_records::DocumentKey { source_set_id:selected_source_set.clone(), language:r.get(0)?, path:r.get(1)? }))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let input = (|| -> Result<SelectedRawBatch> {
                let batch = db.query_row(
                "SELECT producer_id,source_set_id,captured_revision,source_manifest_hash,decoder_version,descriptor_bytes FROM semantic_raw_batches WHERE batch_id=?1",
                [batch_id], |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, String>(2)?,r.get::<_, String>(3)?,r.get::<_, String>(4)?,r.get::<_, Vec<u8>>(5)?))
            ).optional()?;
                let (
                    raw_producer,
                    source_set_id,
                    captured_revision,
                    source_manifest_hash,
                    decoder_version,
                    descriptor_bytes,
                ) = batch.context(SelectedIntegrity(
                    "incompatible_index: selected batch missing".into(),
                ))?;
                selected_ensure!(
                    raw_producer == producer_id,
                    "incompatible_index: selected batch producer mismatch"
                );
                let descriptor = crate::batch_descriptor::Descriptor::parse(&descriptor_bytes)
                    .map_err(|_| {
                        SelectedIntegrity("incompatible_index: selected batch descriptor".into())
                    })?;
                let captures = db.prepare(
                    if omit_binary {
                        "SELECT capture_id,ordinal,languages,artifact_hash,X'' FROM semantic_raw_captures WHERE batch_id=?1 ORDER BY ordinal"
                    } else {
                        "SELECT capture_id,ordinal,languages,artifact_hash,binary_bytes FROM semantic_raw_captures WHERE batch_id=?1 ORDER BY ordinal"
                    }
                )?.query_map([batch_id], |r| Ok((r.get::<_, i64>(0)?,r.get::<_, u32>(1)?,r.get::<_, String>(2)?,r.get::<_, String>(3)?,r.get::<_, Vec<u8>>(4)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .map(|(capture_id,ordinal,languages,artifact_hash,binary_bytes)| {
                        let languages = serde_json::from_str::<Vec<String>>(&languages).map_err(|_| {
                            SelectedIntegrity("incompatible_index: selected raw capture".into())
                        })?;
                        Ok(SelectedRawCapture {capture_id,ordinal,languages,artifact_hash,binary_bytes})
                    })
                    .collect::<Result<Vec<_>>>()?;
                selected_ensure!(
                    !captures.is_empty(),
                    "incompatible_index: selected capture missing"
                );
                let captured_revision_number: Option<i64> = db.query_row(
                "SELECT published_index_revision FROM native_revisions WHERE id=?1 AND native_revision_id=?2 AND source_set_id=?3",
                params![captured_key,captured_revision,source_set_id], |r| r.get(0)
            ).optional()?;
                let captured_revision_number = captured_revision_number.context(
                    SelectedIntegrity("incompatible_index: selected captured pin missing".into()),
                )?;
                // The stored proof identities, in proof-ID order. Their envelopes are not stored
                // (#1248 PR 3): the FULL oracle re-derives them from the retained binary with the
                // pinned decoder and checks they name exactly these proofs.
                let proofs = if metadata_only {
                    Vec::new()
                } else {
                    db.prepare(
                    "SELECT p.proof_id,p.record_kind,p.fact_digest,d.language,d.path,c.artifact_hash FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id JOIN semantic_raw_captures c ON c.capture_id=p.capture_id WHERE c.batch_id=?1 ORDER BY p.proof_id"
                )?.query_map([batch_id], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?, r.get::<_, Vec<u8>>(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .map(|(id, record_kind, digest, language, path, artifact_hash)| {
                        Ok((id_codec::decode_digest(&id)?, StoredRawProof {record_kind, fact_digest: id_codec::decode_digest(&digest)?, language, path, artifact_hash}))
                    })
                    .collect::<Result<Vec<_>>>()?
                };

                let documents = db.prepare(
                    "SELECT d.language,d.path,d.source_hash,d.wire_digest,d.capture_id FROM semantic_raw_documents d JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.batch_id=?1 ORDER BY d.language,d.path"
                )?.query_map([batch_id], |r| Ok(((r.get(0)?,r.get(1)?),(r.get(2)?,r.get(3)?,r.get(4)?))))?
                    .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
                let capped_documents = db.prepare(
                    "SELECT d.language,d.path,d.capped FROM semantic_raw_documents d JOIN semantic_raw_captures c ON c.capture_id=d.capture_id WHERE c.batch_id=?1 AND d.capped<>0"
                )?.query_map([batch_id], |r| {
                    let code = r.get(2)?;
                    let cap = crate::scip_raw::DocumentCap::from_code(code)
                        .ok_or(rusqlite::Error::IntegralValueOutOfRange(2, code))?;
                    Ok(((r.get(0)?, r.get(1)?), cap))
                })?
                    .collect::<rusqlite::Result<crate::scip_raw::CappedDocuments>>()?;
                let exclusions = db.prepare(
                    "SELECT language,path,reason FROM semantic_raw_exclusions WHERE batch_id=?1 ORDER BY language,path"
                )?.query_map([batch_id], |r| Ok(crate::scip_raw::Exclusion {language:r.get(0)?,relative_path:r.get(1)?,reason:r.get(2)?}))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(SelectedRawBatch {
                    producer: producer.clone(),
                    requested_documents: requested_documents.clone(),
                    producer_id,
                    source_set_id,
                    captured_revision,
                    batch_id,
                    descriptor,
                    source_manifest_hash,
                    decoder_version,
                    captures,
                    exclusions,
                    capped_documents,
                    proofs,
                    documents,
                    captured_pin: IndexPin {
                        index_generation: pin.index_generation,
                        index_revision: u64::try_from(captured_revision_number)?,
                    },
                })
            })();
            let input = match input {
                Err(error) if rejoin_storage_failure(&error) => {
                    return Err(rejoin_storage_error(error));
                }
                other => other,
            };
            inputs.push((producer, requested_documents, input));
        }
        Ok(inputs)
    }

    /// Materialize the complete normalized semantic tree owned by this selected pin.
    pub fn semantic_at(&self, pin: IndexPin) -> Result<crate::semantic_records::SemanticSnapshot> {
        self.native_at(pin, |db, selected| {
            let projected: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM semantic_projection_origins WHERE revision_id=?1)",
                [&selected.key],
                |row| row.get(0),
            )?;
            if projected {
                return Err(topology::IndexNotReady::new(
                    "semantic catch-up requires a labelled per-document read",
                )
                .into());
            }
            read_semantic(db, &selected.key)
        })
    }

    /// Return only the latest eligible retained tuple for a failed or omitted
    /// selected producer/document, with declaration-keyed facts at their own pin.
    pub fn semantic_history_for(
        &self,
        pin: IndexPin,
        producer_id: &str,
        document: &crate::native_records::DocumentKey,
        syntax_id: &str,
    ) -> Result<Option<SemanticHistory>> {
        ensure!(
            id_codec::encode_sid(syntax_id).is_some(),
            "invalid syntax ID"
        );
        self.native_at(pin, |db, selected| {
            read_semantic_history(
                db,
                &selected.key,
                pin.index_revision,
                producer_id,
                document,
                syntax_id,
            )
        })
    }

    /// Set a deterministic UTC and monotonic clock for an isolated test store.
    /// The instant and all subsequent publications use this same source.
    #[doc(hidden)]
    pub fn set_retention_clock_for_tests(&self, wall: i64, monotonic: u64) {
        let mut clock = self.retention_clock.lock().unwrap();
        if clock.injected.is_none() {
            clock.origin_wall = wall;
            clock.origin_mono = monotonic;
        }
        clock.injected = Some((wall, monotonic));
    }

    fn retention_time(&self) -> Result<Duration> {
        let (wall, _) = self.retention_clock.lock().unwrap().sample()?;
        ensure!(
            (0..=9_007_199_254_740_991).contains(&wall),
            "invalid_supersession_time"
        );
        Ok(Duration::from_secs(wall as u64))
    }

    /// Leader-owned, best-effort derived GC. The caller chooses the hourly
    /// check cadence; the shared cache stamps enforce the hourly scan limit.
    pub fn automatic_gc(&self, leader: &topology::WriterGuard) -> Result<usize> {
        let now = publication_second()?;
        self.automatic_gc_at(leader, now)
    }

    pub fn automatic_gc_cooperative(
        &self,
        leader: &topology::WriterGuard,
        hook: &mut dyn FnMut(topology::GcStage) -> Result<()>,
    ) -> Result<usize> {
        leader.belongs_to(&self.identity)?;
        leader.verify()?;
        self.identity.verify()?;
        self.roots
            .automatic_gc_at_with_hook(&self.identity, leader, publication_second()?, hook)
    }

    /// `trellis gc --run`: one pass now, with every per-candidate check (#1316).
    pub fn gc_run(&self, leader: &topology::WriterGuard) -> Result<topology::GcRunReport> {
        leader.belongs_to(&self.identity)?;
        leader.verify()?;
        self.identity.verify()?;
        self.roots
            .gc_run_at_with_hook(&self.identity, leader, publication_second()?, &mut |_| {
                Ok(())
            })
    }

    #[doc(hidden)]
    pub fn automatic_gc_at(&self, leader: &topology::WriterGuard, now: i64) -> Result<usize> {
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        self.roots.automatic_gc_at(&self.identity, leader, now)
    }

    /// Monotonic count of confirmed SQLite BUSY/LOCKED maintenance attempts.
    /// Interrupts, unknown queue probes and use-lock contention are excluded.
    pub fn maintenance_sqlite_busy_attempts(&self) -> u64 {
        self.maintenance_busy_attempts.load(Ordering::Relaxed)
    }

    fn record_maintenance_busy(&self, error: &anyhow::Error) {
        if maintenance_sqlite_busy(error) {
            self.maintenance_busy_attempts
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Oldest eligible retained or pending debt age. The no-work path uses a
    /// covering MAX, one partial-index LIMIT 1 and one indexed debt LIMIT 1.
    /// Only if debt exists do we scan that debt set to find its oldest stamp.
    pub fn oldest_due_debt_age(&self, leader: &topology::WriterGuard) -> Result<Option<Duration>> {
        let observed = (|| -> Result<Option<Duration>> {
            leader.belongs_to(&self.identity)?;
            leader.verify()?;
            self.identity.verify()?;
            let (wall, elapsed, origin) = {
                let clock = self.retention_clock.lock().unwrap();
                let (wall, mono) = clock.sample()?;
                ensure!(
                    (0..=9_007_199_254_740_991).contains(&wall),
                    "invalid_supersession_time"
                );
                (
                    wall,
                    mono.saturating_sub(clock.origin_mono),
                    clock.origin_wall,
                )
            };
            let guard = self.roots.index_use_existing_readonly(&self.identity)?;
            let db = open_index_marker_probe(
                &self.roots.index_db(&self.identity),
                false,
                Duration::ZERO,
            )?;
            storage_result(db.execute_batch("BEGIN DEFERRED"))?;
            begin_read_snapshot(&db, &self.roots.index_db(&self.identity), Duration::ZERO)?;
            let latest: Option<i64> = db.query_row(
                "SELECT max(superseded_at) FROM native_revision_supersessions",
                [],
                |r| r.get(0),
            )?;
            let now = wall.max(latest.unwrap_or(wall));
            if !retention_clock_plausible(origin, now, elapsed) {
                return Ok(None);
            }
            let pending: Option<String> = db
                .query_row(
                    "SELECT revision_id FROM native_revision_release_debt LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            let pending_oldest: Option<i64> = if pending.is_some() {
                db.query_row(
                    "SELECT min(s.superseded_at) FROM native_revision_release_debt d
                JOIN native_revision_supersessions s ON s.revision_id=d.revision_id",
                    [],
                    |r| r.get(0),
                )?
            } else {
                None
            };
            let due_oldest: Option<i64> = db
                .query_row(
                    "SELECT superseded_at FROM native_revision_supersessions
             WHERE state='retained' AND superseded_at<=?1
             ORDER BY superseded_at,revision_id LIMIT 1",
                    [now.saturating_sub(900)],
                    |r| r.get(0),
                )
                .optional()?;
            guard.verify()?;
            self.identity.verify()?;
            Ok(pending_oldest
                .into_iter()
                .chain(due_oldest)
                .min()
                .map(|stamp| Duration::from_secs(now.saturating_sub(stamp) as u64)))
        })();
        match observed {
            Err(error) if maintenance_sqlite_busy(&error) => {
                self.record_maintenance_busy(&error);
                Err(SqliteContention(()).into())
            }
            result => result,
        }
    }

    pub fn maintenance_oldest_due_age_secs(
        &self,
        leader: &topology::WriterGuard,
    ) -> Result<Option<u64>> {
        Ok(self.oldest_due_debt_age(leader)?.map(|age| age.as_secs()))
    }

    /// Pause after a new lock incarnation is durable but before validated
    /// predecessor metadata is rebound. Integration tests use this seam only.
    #[doc(hidden)]
    pub fn set_writer_before_metadata_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.writer_before_metadata_hook.set(hook);
    }

    /// Lower the publication page cache so a test publication spills dirty
    /// pages before COMMIT, as a publication larger than the cache does.
    #[doc(hidden)]
    pub fn set_publication_cache_kib_for_tests(&self, kib: i64) {
        self.publication_cache_kib.store(kib, Ordering::Release);
    }

    /// Pause a publication right after it clears its readers-blocked mark.
    #[cfg(test)]
    fn set_after_readers_unblocked_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.publication_gate.test_after_readers_unblocked.set(hook);
    }

    /// Deterministic rollback after a complete index rebuild but before COMMIT.
    #[doc(hidden)]
    pub fn set_publication_before_commit_hook_for_tests(
        &self,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.publication_before_commit_hook.set(hook);
    }

    /// Run `hook` once, when a reader of this index starts waiting on a
    /// spilled publication (#674).
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_before_spill_wait_hook_for_tests(&self, hook: impl FnOnce() + Send + 'static) {
        self.publication_gate.test_before_spill_wait.set(hook);
    }

    /// With `false`, this store's writers key no payload, so no later write can name a stored
    /// one: an independent reference for the shared-payload path.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_payload_reuse_for_tests(&self, enabled: bool) {
        self.payload_reuse_disabled
            .store(!enabled, std::sync::atomic::Ordering::SeqCst);
    }

    /// Replaces the join-inputs digest this store's payload keys carry, as a build of
    /// different join code would; `None` restores this build's.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_payload_join_inputs_for_tests(&self, digest: Option<&str>) {
        *self.payload_join_inputs.lock().unwrap() = digest.map(str::to_owned);
    }

    /// Replaces this store's semantic test switches with `update`'s changes (#893).
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn update_semantic_test_hooks_for_tests(
        &self,
        update: impl FnOnce(&mut SemanticTestHooks),
    ) {
        update(
            &mut self
                .semantic_test_hooks
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
    }

    /// This store's semantic test switches.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn semantic_test_hooks_for_tests(&self) -> SemanticTestHooks {
        self.semantic_test_hooks()
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn semantic_test_hooks(&self) -> SemanticTestHooks {
        self.semantic_test_hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The batch limits this store's operations apply: production, or under test support the
    /// store's lowered ones. The caller reads this once per operation; an unparsable object or
    /// unknown key is an error.
    pub(crate) fn batch_limits(
        &self,
    ) -> std::result::Result<crate::semantic_batch::limits::BatchLimits, String> {
        #[cfg(feature = "test-support")]
        if let Some(text) = self.semantic_test_hooks().semantic_limits {
            return serde_json::from_str(&text).map_err(|_| "test limits".to_string());
        }
        Ok(crate::semantic_batch::limits::BatchLimits::PRODUCTION)
    }

    /// Limits the publication measures disk growth against.
    fn batch_publication_limits(&self) -> crate::semantic_batch::limits::BatchLimits {
        self.batch_limits()
            .unwrap_or(crate::semantic_batch::limits::BatchLimits::PRODUCTION)
    }

    /// The build's key inputs under this store's limits, without the payload-reuse seams.
    fn import_key_inputs(&self) -> semantic_payload::KeyInputs {
        let inputs = semantic_payload::KeyInputs::current(&self.batch_publication_limits());
        #[cfg(feature = "test-support")]
        {
            inputs.checking_hits(native_first::oracle::enabled(self))
        }
        #[cfg(not(feature = "test-support"))]
        inputs
    }

    /// What this store's payload keys hash besides the document (owner ruling 2026-11-09).
    fn payload_key_inputs(&self) -> semantic_payload::KeyInputs {
        let inputs = self.import_key_inputs();
        #[cfg(feature = "test-support")]
        {
            let inputs = match self.payload_join_inputs.lock().unwrap().as_deref() {
                Some(digest) => inputs.with_join_inputs(digest),
                None => inputs,
            };
            if self
                .payload_reuse_disabled
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return inputs.without_reuse();
            }
            inputs
        }
        #[cfg(not(feature = "test-support"))]
        inputs
    }

    /// Runs `hook` at each point of a batch publication's pre-write (#995): after each of its
    /// transactions commits, and once all have, before the publishing transaction. An error
    /// fails the publication there.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_batch_prewrite_hook_for_tests(
        &self,
        hook: impl FnMut(BatchPrewriteStage) -> Result<()> + Send + 'static,
    ) {
        *self.batch_prewrite_hook.lock().unwrap() = Some(Box::new(hook));
    }

    /// Rows per pre-write transaction of a batch publication; zero restores the default.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_prewrite_chunk_rows_for_tests(&self, rows: u64) {
        self.prewrite_chunk_rows.store(rows, Ordering::Release);
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_semantic_publication_observer_for_tests(
        &self,
        observer: impl FnMut(SemanticPublicationStage, &Connection) + Send + 'static,
    ) {
        *self.semantic_publication_observer.lock().unwrap() = Some(Box::new(observer));
    }

    /// Deterministic test barrier just before writer admission. Never use in production.
    #[doc(hidden)]
    pub fn set_maintenance_before_writer_hook_for_tests(
        &self,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.maintenance_before_writer_hook.set(hook);
    }

    /// Deterministic test barrier after the first real DELETE inside IMMEDIATE.
    #[doc(hidden)]
    pub fn set_maintenance_after_first_delete_hook_for_tests(
        &self,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.maintenance_after_first_delete_hook.set(hook);
    }

    /// Sets how long one maintenance unit keeps releasing chunks. Zero gives one chunk per
    /// unit; a long budget releases a small revision in one unit.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_maintenance_unit_budget_for_tests(&self, budget: Duration) {
        self.maintenance_unit_budget_us
            .store(budget.as_micros() as u64, Ordering::Release);
    }

    /// One bounded chunk of a pending release: up to 64 rows of one semantic table, or 64
    /// manifest entries and their candidates. True once the revision is released.
    fn release_pending_chunk(&self, tx: &Connection, selected: &str) -> Result<bool> {
        let semantic_progress = release_semantic_tuple(tx, selected)?;
        let entries: Vec<(i64, i64, Option<i64>, i64)> = if semantic_progress {
            Vec::new()
        } else {
            tx.prepare(
                "SELECT vid,gid,cid,ordinal
             FROM revision_documents WHERE revision_id=?1 ORDER BY ordinal LIMIT 64",
            )?
            .query_map([selected], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        for (version, graph, class, ordinal) in &entries {
            tx.execute(
                "INSERT OR IGNORE INTO native_release_candidate_versions VALUES(?1,?2)",
                params![selected, version],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO native_release_candidate_graphs VALUES(?1,?2)",
                params![selected, graph],
            )?;
            if let Some(class) = class {
                tx.execute(
                    "INSERT OR IGNORE INTO native_release_candidate_classes VALUES(?1,?2)",
                    params![selected, class],
                )?;
            }
            let deleted = tx.execute(
                "DELETE FROM revision_documents WHERE revision_id=?1 AND ordinal=?2",
                params![selected, ordinal],
            )?;
            if deleted == 1 && ordinal == &entries[0].3 {
                self.maintenance_after_first_delete_hook.run();
            }
        }
        // The candidate journal and manifest DELETE commit atomically.
        // Bound dependent cleanup by 64 candidates per table per chunk.
        cleanup_release_candidate(tx, selected, "class")?;
        cleanup_release_candidate(tx, selected, "graph")?;
        cleanup_release_candidate(tx, selected, "version")?;
        let has_manifest: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM revision_documents WHERE revision_id=?1 LIMIT 1)",
            [selected],
            |r| r.get(0),
        )?;
        let has_candidates: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM native_release_candidate_classes WHERE revision_id=?1)
             OR EXISTS(SELECT 1 FROM native_release_candidate_graphs WHERE revision_id=?1)
             OR EXISTS(SELECT 1 FROM native_release_candidate_versions WHERE revision_id=?1)",
            [selected],
            |r| r.get(0),
        )?;
        let has_semantic: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_coverage WHERE revision_id=?1)
                OR EXISTS(SELECT 1 FROM semantic_revision_producers WHERE revision_id=?1)
                OR EXISTS(SELECT 1 FROM semantic_requested_producers WHERE revision_id=?1)
                OR EXISTS(SELECT 1 FROM semantic_revision_raw_selections WHERE revision_id=?1)
                OR EXISTS(SELECT 1 FROM semantic_release_candidate_payloads WHERE revision_id=?1)",
            [selected],
            |row| row.get(0),
        )?;
        if !semantic_progress && !has_manifest && !has_candidates && !has_semantic {
            tx.execute(
                "DELETE FROM revision_capture_inputs WHERE revision_id=?1",
                [selected],
            )?;
            tx.execute(
                "INSERT INTO revision_capture_inputs(revision_id,input_key,payload)
                VALUES(?1,'__released:v1','released:v1')",
                [selected],
            )?;
            tx.execute(
                "DELETE FROM native_revision_release_debt WHERE revision_id=?1",
                [selected],
            )?;
            tx.execute(
                "UPDATE native_revision_supersessions SET state='released'
                WHERE revision_id=?1 AND state='pending'",
                [selected],
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    /// One writer unit of release chunks, bounded by `MAINTENANCE_UNIT_BUDGET`. All negative
    /// no-op probes stay read-only and indexed.
    /// A newly waiting publisher or changed durable FIFO causes rollback.
    pub fn maintenance_step(
        &self,
        leader: &topology::WriterGuard,
        permit: &MaintenancePermit,
        probe: &QueueProbeAdmission,
        mut priority: impl FnMut() -> bool,
    ) -> Result<MaintenanceOutcome> {
        if !self.maintenance_priority(permit, probe, &mut priority) {
            return Ok(MaintenanceOutcome::Deferred);
        }
        leader.belongs_to(&self.identity)?;
        leader.verify()?;
        self.identity.verify()?;
        let (wall, elapsed, origin) = {
            let clock = self.retention_clock.lock().unwrap();
            let (wall, mono) = clock.sample()?;
            ensure!(
                (0..=9_007_199_254_740_991).contains(&wall),
                "invalid_supersession_time"
            );
            (
                wall,
                mono.saturating_sub(clock.origin_mono),
                clock.origin_wall,
            )
        };
        // The reader holds a nonblocking SH use guard and never opens an IMMEDIATE
        // transaction on the no-work path. The covering and partial indexes make
        // the probe independent of workspace size and history size.
        let guard = match self.roots.index_use_existing_readonly(&self.identity) {
            Ok(guard) => guard,
            Err(error) if maintenance_contention(&error) => {
                self.record_maintenance_busy(&error);
                return Ok(MaintenanceOutcome::Deferred);
            }
            Err(error) => return Err(error),
        };
        let path = self.roots.index_db(&self.identity);
        let db = match open_index_marker_probe(&path, false, Duration::ZERO) {
            Ok(db) => db,
            Err(error) if maintenance_contention(&error) => {
                self.record_maintenance_busy(&error);
                return Ok(MaintenanceOutcome::Deferred);
            }
            Err(error) => return Err(error),
        };
        let snapshot = storage_result(db.execute_batch("BEGIN DEFERRED"))
            .and_then(|()| begin_read_snapshot(&db, &path, Duration::ZERO));
        if let Err(error) = snapshot {
            if maintenance_contention(&error) {
                self.record_maintenance_busy(&error);
                return Ok(MaintenanceOutcome::Deferred);
            }
            return Err(error);
        }
        let selected_read = (|| -> Result<(IndexPin, i64, Option<String>, bool)> {
            let head = ReadRevision::current(&db)?.pin;
            let max_stamp: Option<i64> = db.query_row(
                "SELECT max(superseded_at) FROM native_revision_supersessions",
                [],
                |r| r.get(0),
            )?;
            let now = wall.max(max_stamp.unwrap_or(wall));
            let pending: Option<String> = db
                .query_row(
                    "SELECT revision_id FROM native_revision_release_debt LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            let due = if retention_clock_plausible(origin, now, elapsed) {
                db.query_row(
                    concat!(
                        "SELECT revision_id FROM native_revision_supersessions
                        WHERE state='retained' AND superseded_at<=?1 ",
                        revision_release_holds!(),
                        " ORDER BY superseded_at,revision_id LIMIT 1"
                    ),
                    [now.saturating_sub(900)],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            } else {
                None
            };
            let selected = pending.or(due);
            // Revisions first: a release itself collects the batches it unselects. With none
            // due, rows a publication pre-wrote and never named are collected (#995).
            let unpublished = selected.is_none()
                && (db
                    .query_row(&format!("{UNSELECTED_BATCH_SQL} LIMIT 1"), [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .optional()?
                    .is_some()
                    || db
                        .query_row(&format!("{UNNAMED_PAYLOAD_SQL} LIMIT 1"), [], |r| {
                            r.get::<_, i64>(0)
                        })
                        .optional()?
                        .is_some());
            Ok((head, now, selected, unpublished))
        })();
        drop(db);
        guard.verify()?;
        drop(guard);
        let (head, now, selected, unpublished) = match selected_read {
            Ok(read) => read,
            Err(error) if maintenance_contention(&error) => {
                self.record_maintenance_busy(&error);
                return Ok(MaintenanceOutcome::Deferred);
            }
            Err(error) => return Err(error),
        };
        if selected.is_none() && !unpublished {
            return Ok(MaintenanceOutcome::Idle);
        }
        self.maintenance_before_writer_hook.run();
        if !self.maintenance_priority(permit, probe, &mut priority) {
            return Ok(MaintenanceOutcome::Deferred);
        }
        let guard = match self.roots.index_use_existing_readonly(&self.identity) {
            Ok(guard) => guard,
            Err(error) if maintenance_contention(&error) => {
                self.record_maintenance_busy(&error);
                return Ok(MaintenanceOutcome::Deferred);
            }
            Err(error) => return Err(error),
        };
        let mut db = match open_index_marker_probe(&path, true, Duration::ZERO) {
            Ok(db) => db,
            Err(error) if maintenance_contention(&error) => {
                self.record_maintenance_busy(&error);
                return Ok(MaintenanceOutcome::Deferred);
            }
            Err(error) => return Err(error),
        };
        if !self.maintenance_priority(permit, probe, &mut priority) {
            return Ok(MaintenanceOutcome::Deferred);
        }
        let progress = MaintenanceProgress {
            gate: &self.publication_gate,
        };
        let progress_guard = install_maintenance_progress(&db, &progress);
        let work = (|| -> Result<MaintenanceOutcome> {
            if !progress.check() {
                return Ok(MaintenanceOutcome::Deferred);
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Targeted header and state reads only. No broad status/manifest sweep.
            let current = ReadRevision::current(&tx)?;
            ensure!(
                current.pin == head,
                "revision conflict: maintenance head changed"
            );
            let Some(selected) = selected else {
                // #995: unnamed pre-written rows, in chunks until the unit budget passes or a
                // higher class has work. Nothing collected means nothing is left to collect.
                let budget =
                    Duration::from_micros(self.maintenance_unit_budget_us.load(Ordering::Acquire));
                let started = Instant::now();
                let mut collected = false;
                while collect_unpublished_chunk(&tx)? {
                    collected = true;
                    if started.elapsed() >= budget
                        || !progress.check()
                        || !self.maintenance_priority(permit, probe, &mut priority)
                    {
                        break;
                    }
                }
                leader.verify()?;
                self.identity.verify()?;
                guard.verify()?;
                if !progress.check() || !self.maintenance_priority(permit, probe, &mut priority) {
                    return Ok(MaintenanceOutcome::Deferred);
                }
                tx.commit()?;
                return Ok(if collected {
                    MaintenanceOutcome::Progress
                } else {
                    MaintenanceOutcome::Idle
                });
            };
            ensure!(
                selected != current.key,
                "revision conflict: maintenance selected head"
            );
            let state: String = tx.query_row(
                "SELECT state FROM native_revision_supersessions WHERE revision_id=?1",
                [&selected],
                |r| r.get(0),
            )?;
            if state == "retained" {
                let changed = tx.execute(
                    concat!(
                        "UPDATE native_revision_supersessions SET state='pending'
                        WHERE revision_id=?1 AND state='retained' AND superseded_at<=?2 ",
                        revision_release_holds!()
                    ),
                    params![selected, now.saturating_sub(900)],
                )?;
                ensure!(changed == 1, "revision conflict: due revision changed");
                tx.execute(
                    "INSERT INTO native_revision_release_debt(revision_id,phase)
                    VALUES(?1,'pending')",
                    [&selected],
                )?;
                tx.execute(
                    "INSERT INTO revision_capture_inputs(revision_id,input_key,payload)
                    VALUES(?1,'__pending_release:v1','pending_release:v1')",
                    [&selected],
                )?;
            } else if pending_release_reheld(&tx, &selected)? {
                // A publication reselected a batch whose import this revision took, before any
                // of it was released: the head-rooted hold applies again (#573).
                tx.execute(
                    "DELETE FROM native_revision_release_debt WHERE revision_id=?1",
                    [&selected],
                )?;
                tx.execute(
                    "DELETE FROM revision_capture_inputs
                     WHERE revision_id=?1 AND input_key='__pending_release:v1'",
                    [&selected],
                )?;
                tx.execute(
                    "UPDATE native_revision_supersessions SET state='retained'
                     WHERE revision_id=?1 AND state='pending'",
                    [&selected],
                )?;
            } else {
                selected_ensure!(
                    state == "pending",
                    "incompatible_index: invalid pending debt state"
                );
                // Chunks repeat within one transaction until the unit budget passes, a
                // higher class has work, or the revision is released (#583). Committing
                // 64 rows per unit spent the unit on its fixed open and commit cost.
                let budget =
                    Duration::from_micros(self.maintenance_unit_budget_us.load(Ordering::Acquire));
                let started = Instant::now();
                while !self.release_pending_chunk(&tx, &selected)?
                    && started.elapsed() < budget
                    && progress.check()
                    && self.maintenance_priority(permit, probe, &mut priority)
                {}
            }
            leader.verify()?;
            self.identity.verify()?;
            guard.verify()?;
            if !progress.check() || !self.maintenance_priority(permit, probe, &mut priority) {
                return Ok(MaintenanceOutcome::Deferred);
            }
            tx.commit()?;
            Ok(MaintenanceOutcome::Progress)
        })();
        drop(progress_guard);
        // Dropping an uncommitted Transaction rolls back BEFORE releasing the
        // writer connection, including BUSY COMMIT in DELETE journal mode.
        match work {
            Err(error) if maintenance_contention(&error) => {
                self.record_maintenance_busy(&error);
                Ok(MaintenanceOutcome::Deferred)
            }
            other => other,
        }
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn maintain_one_revision_step_for_tests(
        &self,
        leader: &topology::WriterGuard,
    ) -> Result<bool> {
        let permit = self
            .maintenance_try_enter()
            .context("maintenance admission unavailable")?;
        let probe = self.open_maintenance_queue_probe()?;
        Ok(matches!(
            self.maintenance_step(leader, &permit, &probe, || true)?,
            MaintenanceOutcome::Progress
        ))
    }

    /// Explicit leader cleanup for CLI/test callers. Daemon maintenance uses
    /// one `maintenance_step` at a time, never this draining convenience API.
    /// Explicit release is allowed to finish a revision larger than 4096 units;
    /// publication priority can still defer any individual unit.
    pub fn maintain_revisions(&self, leader: &topology::WriterGuard) -> Result<()> {
        let Some(permit) = self.maintenance_try_enter() else {
            return Ok(());
        };
        loop {
            let probe = self.open_maintenance_queue_probe()?;
            match self.maintenance_step(leader, &permit, &probe, || true)? {
                MaintenanceOutcome::Progress => {}
                MaintenanceOutcome::Idle | MaintenanceOutcome::Deferred => return Ok(()),
            }
        }
    }

    /// Public release is due-fenced. Earlier release is never exposed to a
    /// production caller; tests can advance the injected clock instead.
    pub fn release_revision(&self, pin: IndexPin, leader: &topology::WriterGuard) -> Result<()> {
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        let clock = self.retention_clock.lock().unwrap();
        let (wall, mono) = clock.sample()?;
        let elapsed = mono.saturating_sub(clock.origin_mono);
        let origin = clock.origin_wall;
        drop(clock);
        let db = self.cache()?;
        storage_result(db.execute_batch("BEGIN DEFERRED"))?;
        begin_read_snapshot(
            &db,
            &self.roots.index_db(&self.identity),
            Duration::from_secs(5),
        )?;
        let head = ReadRevision::current(&db)?.pin;
        ensure!(
            pin.index_generation == head.index_generation
                && pin.index_revision > 0
                && pin.index_revision < head.index_revision,
            "revision conflict: cannot release head or foreign pin"
        );
        let key = format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision);
        let entry: Option<(i64,String)> = db.query_row(
            "SELECT superseded_at,state FROM native_revision_supersessions WHERE revision_id=?1",
            [&key], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (stamp, state) = entry.context("revision conflict: missing superseded native pin")?;
        let max_stamp: Option<i64> = db.query_row(
            "SELECT max(superseded_at) FROM native_revision_supersessions",
            [],
            |r| r.get(0),
        )?;
        let now = wall.max(max_stamp.unwrap_or(wall));
        ensure!(
            state == "pending"
                || state == "released"
                || (retention_clock_plausible(origin, now, elapsed) && retention_due(now, stamp)),
            "revision conflict: native pin is within retention grace"
        );
        drop(db);
        self.maintain_revisions(leader)?;
        // Draining is best-effort: admission may be occupied, a step may defer,
        // or the bounded loop may end with durable debt. The explicit release
        // API must only report success after the requested pin is committed.
        let observed = (|| -> Result<bool> {
            let guard = self.roots.index_use_existing_readonly(&self.identity)?;
            let db = open_index_marker_probe(
                &self.roots.index_db(&self.identity),
                false,
                Duration::ZERO,
            )?;
            storage_result(db.execute_batch("BEGIN DEFERRED"))?;
            begin_read_snapshot(&db, &self.roots.index_db(&self.identity), Duration::ZERO)?;
            let exact: Option<(String, i64, i64, i64)> = db
                .query_row(
                    "SELECT state,
                        (SELECT count(*) FROM native_revision_release_debt WHERE revision_id=?1),
                        (SELECT count(*) FROM revision_capture_inputs WHERE revision_id=?1
                            AND input_key='__released:v1' AND payload='released:v1'),
                        (SELECT count(*) FROM revision_capture_inputs WHERE revision_id=?1
                            AND input_key='__pending_release:v1')
                     FROM native_revision_supersessions WHERE revision_id=?1",
                    [&key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            leader.verify()?;
            self.identity.verify()?;
            guard.verify()?;
            Ok(matches!(exact, Some((state, 0, 1, 0)) if state == "released"))
        })();
        match observed {
            Ok(true) => Ok(()),
            Ok(false) => Err(SqliteContention(()).into()),
            Err(error) if maintenance_sqlite_busy(&error) => Err(SqliteContention(()).into()),
            Err(error) => Err(error),
        }
    }

    fn check_retained_foreign_keys(db: &Connection) -> Result<()> {
        selected_ensure!(
            db.prepare("PRAGMA foreign_key_check")?
                .query([])?
                .next()?
                .is_none(),
            "incompatible_index: retained reference violates foreign key"
        );
        Ok(())
    }

    /// Collect only trees with no references from ANY remaining manifest.
    /// All dependent rows and the FK check share the fenced immediate transaction.
    pub fn collect_unreferenced(&self, leader: &topology::WriterGuard) -> Result<()> {
        leader.belongs_to(&self.identity)?;
        self.identity.verify()?;
        self.with_evidence(|db| {
            self.read_revision(db, None)?;
            Ok(())
        })?;
        let mut db = self.cache_write()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.read_revision(&tx, None)?;
        leader.verify()?;
        let unreferenced_class = "SELECT p.cid FROM class_projections p WHERE NOT EXISTS
            (SELECT 1 FROM revision_documents m WHERE m.cid=p.cid)
            AND NOT EXISTS (SELECT 1 FROM native_release_candidate_classes q WHERE q.cid=p.cid)";
        for table in ["class_relations", "classes"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE cid IN ({unreferenced_class})"),
                [],
            )?;
        }
        tx.execute(
            &format!("DELETE FROM class_projections WHERE cid IN ({unreferenced_class})"),
            [],
        )?;
        let unreferenced_graph = "SELECT p.gid FROM graph_projections p WHERE NOT EXISTS
            (SELECT 1 FROM revision_documents m WHERE m.gid=p.gid)
            AND NOT EXISTS (SELECT 1 FROM native_release_candidate_graphs q WHERE q.gid=p.gid)
            AND NOT EXISTS (SELECT 1 FROM class_projections c WHERE c.gid=p.gid)";
        for table in ["graph_display_labels", "graph_nodes"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE gid IN ({unreferenced_graph})"),
                [],
            )?;
        }
        tx.execute(
            &format!("DELETE FROM graph_projections WHERE gid IN ({unreferenced_graph})"),
            [],
        )?;
        let unreferenced_version = "SELECT v.vid FROM document_versions v WHERE NOT EXISTS
            (SELECT 1 FROM revision_documents m WHERE m.vid=v.vid)
            AND NOT EXISTS (SELECT 1 FROM native_release_candidate_versions q WHERE q.vid=v.vid)
            AND NOT EXISTS (SELECT 1 FROM graph_projections g WHERE g.vid=v.vid)";
        for table in [
            "native_version_call_regions",
            "native_version_references",
            "native_version_capability_gaps",
            "native_version_macro_expansions",
            "native_version_capability_families",
            "native_version_calls",
            "native_version_control_regions",
            "native_version_header_items",
            "native_version_parameters",
            "native_version_headers",
            "native_version_ancestor_signature_types",
            "native_version_own_signature_types",
            "native_version_declaration_ancestors",
            "native_version_search_cards",
            "native_version_declarations",
            "native_version_coverage_roles",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE vid IN ({unreferenced_version})"),
                [],
            )?;
        }
        tx.execute(
            &format!("DELETE FROM document_versions WHERE vid IN ({unreferenced_version})"),
            [],
        )?;
        Self::check_retained_foreign_keys(&tx)?;
        leader.verify()?;
        self.identity.verify()?;
        tx.commit()?;
        Ok(())
    }

    // SQL aggregates the selected path's ancillary native and class rows: the largest row,
    // the native and the class rows' bytes, and the bytes of the native rows Architecture
    // Read A decodes. SourceFile JSON has its own envelope; derived graph bytes are checked
    // after source and native rows are decoded.
    fn selected_ancillary_byte_usage(
        db: &Connection,
        vid: i64,
        cid: i64,
        version_id: &str,
        source_set_id: &str,
    ) -> Result<(i64, i64, i64, i64)> {
        Ok(db.prepare_cached(SELECTED_ANCILLARY_BYTE_SQL)?.query_row(
            params![
                vid,
                cid,
                version_id.len() as i64,
                source_set_id.len() as i64
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?)
    }
    /// Read one selected document and project its graph once from the stored
    /// native rows.
    pub(crate) fn selected_graph_document_for(
        &self,
        db: &Connection,
        path: &str,
        selected: &ReadRevision,
    ) -> Result<SelectedDocument> {
        self.fetch_selected_header(db, path, selected, None)
            .and_then(|header| self.fetch_selected_rows(db, header, selected, None))
            .and_then(Self::project_fetched)
    }
    /// Read one selected document in this snapshot: first its manifest row and
    /// the SQL row and byte budgets (`fetch_selected_header`), then, only after
    /// those budgets pass, the rows they bound (`fetch_selected_rows`). Stored
    /// rows are decoded as they are read; a row that does not decode fails
    /// typed. They are not compared with the source (#261).
    pub(crate) fn fetch_selected_header(
        &self,
        db: &Connection,
        path: &str,
        selected: &ReadRevision,
        progress: Option<&dyn Fn() -> bool>,
    ) -> Result<SelectedHeader> {
        #[cfg(test)]
        count_selected_read(|counts| counts.document_reads += 1);
        use crate::native_records::DocumentKey;
        optional_hint_check(progress)?;
        let sql = "SELECT r.source_set_id,m.language,m.path,d.id,g.graph_hash,
            c.content_hash,d.content_hash,d.byte_length,length(d.source_bytes),
            g.graph_hash,g.state,g.class_extraction_state,length(CAST(g.class_extraction_payload AS BLOB)),
            c.content_hash,c.state,r.native_revision_id,d.vid,g.gid,c.cid
            FROM revision_documents m JOIN native_revisions r ON r.id=m.revision_id
            JOIN document_versions d ON d.vid=m.vid
              AND d.language=m.language AND d.path=m.path
            JOIN graph_projections g ON g.gid=m.gid
              AND g.vid=d.vid AND g.language=d.language
            LEFT JOIN class_projections c ON c.cid=m.cid AND c.gid=g.gid
            WHERE m.path=?1 AND m.revision_id=?2 LIMIT 2";
        let mut stmt = db.prepare_cached(sql)?;
        optional_hint_check(progress)?;
        let rows = stmt
            .query_map(params![path, selected.key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    graph_id_row(r, 4)?,
                    class_id_row(r, 5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, Option<i64>>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, Option<String>>(14)?,
                    r.get::<_, String>(15)?,
                    r.get::<_, i64>(16)?,
                    r.get::<_, i64>(17)?,
                    r.get::<_, Option<i64>>(18)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        selected_ensure!(
            rows.len() == 1,
            "incompatible_index: selected document missing or ambiguous"
        );
        let (
            source_set,
            language,
            stored_path,
            version_id,
            graph_id,
            class_id,
            hash,
            length,
            bytes,
            graph_hash,
            graph_state,
            class_state,
            f_length,
            class_hash,
            class_projection_state,
            native_revision_id,
            vid,
            gid,
            cid,
        ) = rows.into_iter().next().unwrap();
        selected_ensure!(
            stored_path == path
                && source_set == format!("source-set:v1:{}", self.root_id())
                && length == bytes
                && (0..=256 * 1024 * 1024).contains(&bytes)
                && [
                    &source_set,
                    &language,
                    &stored_path,
                    &version_id,
                    &graph_id,
                    &hash,
                    &graph_hash,
                    &native_revision_id
                ]
                .iter()
                .all(|value| value.len() <= 16 * 1024),
            "incompatible_index: selected source byte budget exceeded"
        );
        let class_id = class_id.context(SelectedIntegrity(
            "incompatible_index: selected class projection missing".into(),
        ))?;
        let cid = cid.context(SelectedIntegrity(
            "incompatible_index: selected class surrogate missing".into(),
        ))?;
        selected_ensure!(
            graph_state == "ready"
                && class_projection_state.as_deref() == Some("ready")
                && class_hash.is_some()
                && class_id.len() <= 16 * 1024
                && (if crate::class_catalog::supports_language(&language) {
                    f_length.is_some_and(|n| {
                        (0..=crate::evidence_limits::CLASS_EXTRACTION as i64).contains(&n)
                    })
                } else {
                    f_length.is_none()
                }),
            "incompatible_index: selected class projection invalid"
        );
        selected_ensure!(
            matches!(
                language.as_str(),
                "java" | "python" | "javascript" | "rust" | "typescript"
            ) && (class_state == "ready") == crate::class_catalog::supports_language(&language)
                && matches!(class_state.as_str(), "ready" | "notApplicable"),
            "incompatible_index: class extraction state invalid"
        );
        let key = DocumentKey {
            source_set_id: source_set.clone(),
            language: language.clone(),
            path: path.into(),
        };
        let scope = v8_native_scope_for(db, &key, selected)?.context(SelectedIntegrity(
            "incompatible_index: selected native version missing".into(),
        ))?;
        selected_ensure!(
            scope.version_id == version_id && scope.native_revision_id == native_revision_id,
            "incompatible_index: selected native manifest mismatch"
        );
        let row_limit = crate::evidence_limits::row_limit(bytes);
        let counts_sql = "SELECT (SELECT count(*) FROM graph_nodes WHERE gid=?1),
            (SELECT count(*) FROM graph_display_labels WHERE gid=?1),
            (SELECT count(*) FROM native_version_calls WHERE vid=?3),
            (SELECT count(*) FROM native_version_control_regions WHERE vid=?3),
            (SELECT count(*) FROM classes WHERE cid=?2),
            (SELECT count(*) FROM class_relations WHERE cid=?2),
            (SELECT count(*) FROM native_version_coverage_roles WHERE vid=?3),
            (SELECT count(*) FROM native_version_declarations WHERE vid=?3),
            (SELECT count(*) FROM native_version_declaration_ancestors WHERE vid=?3),
            (SELECT count(*) FROM native_version_own_signature_types WHERE vid=?3),
            (SELECT count(*) FROM native_version_ancestor_signature_types WHERE vid=?3),
            (SELECT count(*) FROM native_version_headers WHERE vid=?3),
            (SELECT count(*) FROM native_version_header_items WHERE vid=?3),
            (SELECT count(*) FROM native_version_parameters WHERE vid=?3),
            (SELECT count(*) FROM native_version_call_regions WHERE vid=?3),
            (SELECT count(*) FROM native_version_references WHERE vid=?3),
            (SELECT count(*) FROM native_version_capability_families WHERE vid=?3),
            (SELECT count(*) FROM native_version_capability_gaps WHERE vid=?3),
            (SELECT count(*) FROM native_version_macro_expansions WHERE vid=?3)";
        let counts: Vec<i64> =
            db.prepare_cached(counts_sql)?
                .query_row(params![gid, cid, vid], |r| {
                    (0..19)
                        .map(|i| r.get(i))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })?;
        selected_ensure!(
            counts.iter().all(|&n| n >= 0 && n <= row_limit),
            "incompatible_index: selected evidence row budget exceeded"
        );
        optional_hint_check(progress)?;
        let (max_row, native_bytes, class_bytes, read_a_native_bytes) =
            Self::selected_ancillary_byte_usage(db, vid, cid, &version_id, &source_set)?;
        selected_ensure!(
            max_row >= 0
                && native_bytes >= 0
                && class_bytes >= 0
                && max_row <= crate::evidence_limits::max_row(bytes)
                && native_bytes <= crate::evidence_limits::total(bytes)
                && class_bytes <= crate::evidence_limits::total(bytes),
            "incompatible_index: selected evidence byte budget exceeded"
        );
        let total_bytes = native_bytes.saturating_add(class_bytes);
        // The graph byte budget is checked on serialized derived rows after
        // the native facts and labels have been fetched. The row counts above
        // still bound their allocation before any native decoding.
        let stored_bytes = [bytes, total_bytes, f_length.unwrap_or(0)]
            .iter()
            .map(|&n| u64::try_from(n).unwrap_or(0))
            .sum();
        let read_a_bytes = [bytes, read_a_native_bytes]
            .iter()
            .map(|&n| u64::try_from(n).unwrap_or(0))
            .sum();
        Ok(SelectedHeader {
            path: path.to_owned(),
            language,
            hash,
            bytes,
            scope,
            stored_bytes,
            read_a_bytes,
        })
    }
    pub(crate) fn fetch_selected_rows(
        &self,
        db: &Connection,
        header: SelectedHeader,
        selected: &ReadRevision,
        progress: Option<&dyn Fn() -> bool>,
    ) -> Result<FetchedDocument> {
        self.fetch_selected_raw(db, header, selected, progress)?(progress)
    }

    /// `fetch_selected_rows` without decoding: read the source and every
    /// native row, and return the decoder that checks and assembles them.
    fn fetch_selected_raw(
        &self,
        db: &Connection,
        header: SelectedHeader,
        selected: &ReadRevision,
        progress: Option<&dyn Fn() -> bool>,
    ) -> Result<impl Decode<FetchedDocument> + use<>> {
        let SelectedHeader {
            path,
            language,
            hash,
            bytes,
            scope,
            stored_bytes,
            read_a_bytes: _,
        } = header;
        let path = path.as_str();
        let file = Self::selected_source_row_bounded_for_inner(
            db,
            path,
            256 * 1024 * 1024,
            selected,
            progress,
        )?
        .context(SelectedIntegrity(
            "incompatible_index: selected source missing".into(),
        ))?;
        selected_ensure!(
            file.hash == hash && file.language == language && file.text.len() == bytes as usize,
            "incompatible_index: selected source identity mismatch"
        );
        let declarations = fetch_native_declarations_v8(db, &scope, progress)?;
        optional_hint_check(progress)?;
        let calls = fetch_native_calls_v8(db, &scope, progress)?;
        optional_hint_check(progress)?;
        let regions = fetch_native_control_regions_v8(db, &scope, progress)?;
        Ok(decoder(move |progress| {
            // The document's rows share one copy of its identity (#1431).
            let identity = scope.row_identity();
            let declarations = declarations(progress, &identity)?;
            optional_hint_check(progress)?;
            let calls = calls(progress, &identity)?;
            optional_hint_check(progress)?;
            Ok(FetchedDocument {
                file,
                declarations,
                calls,
                regions: regions(progress, &identity)?,
                stored_bytes,
            })
        }))
    }

    /// Project one fetched document's graph from its stored native rows with
    /// the indexer's shared projector, within the graph byte budget.
    pub(crate) fn project_fetched(fetched: FetchedDocument) -> Result<SelectedDocument> {
        let FetchedDocument {
            file,
            declarations,
            calls,
            regions,
            stored_bytes: _,
        } = fetched;
        let (nodes, graph_calls, graph_regions) = crate::graph_projection::project_document(
            &file.path,
            file.text.as_bytes(),
            crate::graph_projection::NativeDocument {
                declarations: declarations.iter().collect(),
                calls: calls.iter().collect(),
                control_regions: regions.iter().collect(),
            },
        )
        .context(SelectedIntegrity(
            "incompatible_index: selected graph derivation failed".into(),
        ))?;
        crate::evidence_limits::graph_bytes(
            &nodes,
            &graph_calls,
            &graph_regions,
            file.text.len() as i64,
        )
        .context(SelectedIntegrity(
            "incompatible_index: selected graph byte budget exceeded".into(),
        ))?;
        Ok(SelectedDocument {
            file,
            nodes,
            graph_calls,
            graph_regions,
        })
    }

    pub fn native_declarations_at(
        &self,
        pin: IndexPin,
        language: &str,
        lookup_key: &str,
    ) -> Result<Vec<crate::native_records::Declaration>> {
        self.native_at(pin, |db, selected| {
            Self::read_native_declarations_for(
                db,
                language,
                Some(lookup_key),
                None,
                false,
                selected,
            )
        })
    }
    fn read_native_declarations_for(
        db: &Connection,
        language: &str,
        lookup_key: Option<&str>,
        selected_path: Option<&str>,
        all_lookup_keys: bool,
        selected: &ReadRevision,
    ) -> Result<Vec<crate::native_records::Declaration>> {
        use crate::native_records::DocumentKey;
        let mut stmt = db.prepare(
            "SELECT DISTINCT r.source_set_id,m.language,m.path
            FROM revision_documents m JOIN native_revisions r ON r.id=m.revision_id
            JOIN native_version_declarations d ON d.vid=m.vid
            WHERE m.revision_id=?5 AND m.language=?1
              AND (?4 OR ((?2 IS NULL AND d.lookup_key IS NULL) OR d.lookup_key=?2))
              AND (?3 IS NULL OR m.path=?3) ORDER BY m.path LIMIT 5001",
        )?;
        let keys: Vec<DocumentKey> = stmt
            .query_map(
                params![
                    language,
                    lookup_key,
                    selected_path,
                    all_lookup_keys,
                    selected.key
                ],
                |r| {
                    Ok(DocumentKey {
                        source_set_id: r.get(0)?,
                        language: r.get(1)?,
                        path: r.get(2)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?;
        ensure!(
            keys.len() <= 5000,
            "incompatible_index: selected native lookup document budget exceeded"
        );
        let mut declarations = vec![];
        for key in keys {
            let scope = v8_native_scope_for(db, &key, selected)?.context(SelectedIntegrity(
                "incompatible_index: lookup manifest missing".into(),
            ))?;
            declarations.extend(read_native_declarations_v8(
                db,
                &scope,
                lookup_key,
                all_lookup_keys,
            )?);
        }
        declarations.sort_by(|a, b| a.syntax_id.cmp(&b.syntax_id));
        Ok(declarations)
    }

    /// Resolve an authenticated manifest's native revision to a retained historical pin.
    pub fn retained_native_pin_for(&self, revision: &str, source_set: &str) -> Result<IndexPin> {
        let generation = self.index_baseline()?.index_generation;
        self.with_evidence(|db| {
            let revision: Option<i64> = db.query_row(
                "SELECT published_index_revision FROM native_revisions r WHERE native_revision_id=?1 AND source_set_id=?2 AND NOT EXISTS(SELECT 1 FROM revision_capture_inputs WHERE revision_id=r.id AND input_key IN ('__released:v1','__pending_release:v1')) ORDER BY published_index_revision DESC LIMIT 1",
                rusqlite::params![revision,source_set], |row|row.get(0),
            ).optional()?;
            Ok(revision)
        })?
        .map(|revision| -> Result<IndexPin> { Ok(IndexPin { index_generation:generation, index_revision:u64::try_from(revision)? }) })
        .transpose()?
        .context("capture_unavailable: retained native revision missing")
    }

    /// The original canonical native root inputs retained with the selected revision.
    pub fn retained_native_components_at(
        &self,
        pin: IndexPin,
    ) -> Result<(
        serde_json::Value,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    )> {
        self.retained_native_components_at_with(pin, false)
    }

    fn retained_native_components_at_with(
        &self,
        pin: IndexPin,
        reconciling: bool,
    ) -> Result<(
        serde_json::Value,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    )> {
        let read = |db: &Connection, selected: &ReadRevision| {
            self.retained_native_components_from_db(db, selected)
        };
        if reconciling {
            self.native_at_reconcile(pin, read)
        } else {
            self.native_at(pin, read)
        }
    }

    fn retained_native_components_from_db(
        &self,
        db: &Connection,
        selected: &ReadRevision,
    ) -> Result<(
        serde_json::Value,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    )> {
        let (toolchain, config, dependencies): (String, String, String) = db.query_row(
            "SELECT retained_toolchain,retained_config,retained_dependencies FROM native_revisions WHERE id=?1",
            [&selected.key], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        )?;
        let toolchain = serde_json::from_str(&toolchain).context(SelectedIntegrity(
            "incompatible_index: corrupt retained toolchain".into(),
        ))?;
        let config = serde_json::from_str(&config).context(SelectedIntegrity(
            "incompatible_index: corrupt retained config".into(),
        ))?;
        let dependencies = serde_json::from_str(&dependencies).context(SelectedIntegrity(
            "incompatible_index: corrupt retained dependencies".into(),
        ))?;
        Ok((toolchain, config, dependencies))
    }

    /// Captured source bytes and measured native facts from one retained pin, without disk reads.
    pub fn retained_native_snapshot_at(
        &self,
        pin: IndexPin,
    ) -> Result<(
        crate::native_records::Artifact,
        BTreeMap<crate::native_records::DocumentKey, Vec<u8>>,
    )> {
        self.retained_native_snapshot_at_with(pin, false)
    }

    fn retained_native_snapshot_at_with(
        &self,
        pin: IndexPin,
        reconciling: bool,
    ) -> Result<(
        crate::native_records::Artifact,
        BTreeMap<crate::native_records::DocumentKey, Vec<u8>>,
    )> {
        self.retained_native_snapshot_selected_at_with(pin, reconciling, None)
    }

    fn retained_native_snapshot_selected_at_with(
        &self,
        pin: IndexPin,
        reconciling: bool,
        loaded_docs: Option<&BTreeSet<crate::native_records::DocumentKey>>,
    ) -> Result<(
        crate::native_records::Artifact,
        BTreeMap<crate::native_records::DocumentKey, Vec<u8>>,
    )> {
        let read = |db: &Connection, selected: &ReadRevision| {
            self.retained_native_snapshot_from_db(db, selected, loaded_docs)
        };
        if reconciling {
            self.native_at_reconcile(pin, read)
        } else {
            self.native_at(pin, read)
        }
    }

    fn retained_native_snapshot_from_db(
        &self,
        db: &Connection,
        selected: &ReadRevision,
        loaded_docs: Option<&BTreeSet<crate::native_records::DocumentKey>>,
    ) -> Result<(
        crate::native_records::Artifact,
        BTreeMap<crate::native_records::DocumentKey, Vec<u8>>,
    )> {
        use crate::native_records as n;
        #[cfg(feature = "test-support")]
        read_counters::note_whole_snapshot_read();
        let inventory: String = db.query_row(
            "SELECT source_inventory FROM native_revisions WHERE id=?1",
            [&selected.key],
            |r| r.get(0),
        )?;
        let documents: Vec<n::Document> = serde_json::from_str(&inventory).context(
            SelectedIntegrity("incompatible_index: corrupt retained native manifest".into()),
        )?;
        let NativeHeader {
            source_set,
            mut revision,
            producer,
        } = Self::read_native_header(db, selected)?;
        revision.documents = documents;
        let mut sources = BTreeMap::new();
        let (
            mut coverage,
            mut provenance,
            mut declarations,
            mut calls,
            mut control_regions,
            mut references,
            mut capability_reports,
            mut search_cards,
        ) = (
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        );
        for document in &revision.documents {
            if loaded_docs.is_some_and(|loaded| !loaded.contains(&document.key)) {
                continue;
            }
            let rows = self.read_native_document(db, selected, document)?;
            sources.insert(document.key.clone(), rows.source);
            coverage.push(rows.coverage);
            provenance.push(rows.provenance);
            declarations.extend(rows.declarations);
            calls.extend(rows.calls);
            control_regions.extend(rows.control_regions);
            references.extend(rows.references);
            capability_reports.push(rows.capability_report);
            search_cards.extend(rows.search_cards);
        }
        Ok((
            n::Artifact {
                producer,
                source_set,
                revision,
                coverage,
                provenance,
                declarations,
                calls,
                control_regions,
                references,
                capability_reports,
                search_cards,
            },
            sources,
        ))
    }

    /// Header rows of a retained native revision. The document inventory is not read.
    fn read_native_header(db: &Connection, selected: &ReadRevision) -> Result<NativeHeader> {
        use crate::native_records as n;
        let (source_set_id, native_id, toolchain_hash, config_hash, dependency_hash): (String,String,String,String,String) = db.query_row("SELECT source_set_id,native_revision_id,toolchain_hash,config_hash,dependency_hash FROM native_revisions WHERE id=?1",[&selected.key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        let producer_id = n::PRODUCER.to_owned();
        let producer_version = n::NATIVE_VERSION.to_owned();
        let (executable_hash,kind,position_encoding): (String,String,String) = db.query_row("SELECT executable_hash,kind,position_encoding FROM native_producers WHERE id=?1 AND version=?2",params![producer_id,producer_version],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let languages = semantic_ordered(
            db,
            "SELECT ordinal,language FROM native_producer_languages WHERE producer_id=?1 AND producer_version=?2 ORDER BY ordinal",
            &[&producer_id, &producer_version],
        )?;
        let root_id: String = db.query_row(
            "SELECT root_id FROM native_source_sets WHERE id=?1",
            [&source_set_id],
            |r| r.get(0),
        )?;
        let dependencies = semantic_ordered(
            db,
            "SELECT ordinal,dependency_id FROM native_source_set_dependencies WHERE source_set_id=?1 ORDER BY ordinal",
            &[&source_set_id],
        )?;
        let source_set = n::SourceSet {
            id: source_set_id.clone(),
            root_id,
            languages: languages.clone(),
            dependencies,
        };
        let revision = n::Revision {
            id: native_id,
            source_set_id,
            documents: vec![],
            toolchain_hash,
            config_hash,
            dependency_hash,
        };
        Ok(NativeHeader {
            source_set,
            revision,
            producer: n::Producer {
                id: producer_id,
                version: producer_version,
                executable_hash,
                kind,
                languages,
                position_encoding,
            },
        })
    }

    /// One retained document's source bytes and native rows, checked against its inventory entry.
    fn read_native_document(
        &self,
        db: &Connection,
        selected: &ReadRevision,
        document: &crate::native_records::Document,
    ) -> Result<NativeDocumentRows> {
        self.read_native_document_rows(db, selected, document, true)
    }

    /// One document's native rows; without `complete`, its control regions and search cards
    /// are left empty (the staged join reads neither).
    fn read_native_document_rows(
        &self,
        db: &Connection,
        selected: &ReadRevision,
        document: &crate::native_records::Document,
        complete: bool,
    ) -> Result<NativeDocumentRows> {
        use crate::native_records as n;
        #[cfg(feature = "test-support")]
        crate::semantic_import::note_selected_original_native_row(&document.key);
        #[cfg(feature = "test-support")]
        read_counters::note_native_document_load();
        let scope = v8_native_scope_for(db, &document.key, selected)?.context(
            SelectedIntegrity("incompatible_index: retained native document absent".into()),
        )?;
        let source = self.read_native_source(db, selected, document)?;
        Ok(NativeDocumentRows {
            source,
            coverage: read_native_coverage_v8(db, &scope)?,
            provenance: n::Provenance {
                id: scope.proof_id(),
                producer_id: scope.producer_id.clone(),
                document: document.key.clone(),
                revision_id: scope.native_revision_id.clone(),
                content_hash: document.content_hash.clone(),
                evidence_kind: "measuredSyntax".into(),
                basis: None,
                freshness: "fresh".into(),
                derived_from: None,
            },
            declarations: read_native_declarations_v8(db, &scope, None, true)?,
            calls: read_native_calls_v8(db, &scope, None)?,
            control_regions: if complete {
                read_native_control_regions_v8(db, &scope, None)?
            } else {
                vec![]
            },
            references: read_native_references(db, &scope, None)?,
            capability_report: read_native_capability_report(db, &scope)?,
            search_cards: if complete {
                search::read_cards(db, scope.vid, &document.key.path)?
            } else {
                vec![]
            },
        })
    }

    /// The retained source bytes of one inventory entry, checked against its identity.
    fn read_native_source(
        &self,
        db: &Connection,
        selected: &ReadRevision,
        document: &crate::native_records::Document,
    ) -> Result<Vec<u8>> {
        let source = self
            .selected_source_row_for(db, &document.key.path, selected)?
            .context(SelectedIntegrity(
                "incompatible_index: retained source missing".into(),
            ))?;
        selected_ensure!(
            source.language == document.key.language
                && source.hash == document.content_hash
                && source.text.len() == document.byte_length,
            "incompatible_index: retained source identity mismatch"
        );
        #[cfg(feature = "test-support")]
        crate::semantic_import::note_selected_original_source_bytes(
            &document.key,
            source.text.len(),
        );
        Ok(source.text.into_bytes())
    }

    pub fn native_source_at(
        &self,
        pin: IndexPin,
        key: &crate::native_records::DocumentKey,
    ) -> Result<Option<(crate::native_records::Document, Vec<u8>)>> {
        use crate::native_records::Document;
        self.native_at(pin, |db, selected| {
            let Some(scope) = v8_native_scope_for(db, key, selected)? else {
                let path_exists: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM revision_documents WHERE revision_id=?2 AND path=?1)",
                    params![key.path, selected.key],
                    |r| r.get(0),
                )?;
                ensure!(
                    !path_exists,
                    "incompatible_index: selected native source absent"
                );
                return Ok(None);
            };
            let source = self
                .selected_source_row_for(db, &key.path, selected)?
                .context(SelectedIntegrity("incompatible_index: paired graph source missing".into()))?;
            ensure!(
                source.path == key.path && source.language == key.language,
                "incompatible_index: native source identity differs from manifest"
            );
            let bytes = source.text.into_bytes();
            let document = Document {
                key: key.clone(),
                revision_id: scope.native_revision_id,
                content_hash: source.hash,
                byte_length: bytes.len(),
            };
            Ok(Some((document, bytes)))
        })
    }

    pub fn native_coverage_at(
        &self,
        pin: IndexPin,
        key: &crate::native_records::DocumentKey,
    ) -> Result<Option<crate::native_records::Coverage>> {
        self.native_at(pin, |db, selected| {
            Self::read_native_coverage_for(db, key, selected)
        })
    }
    fn read_native_coverage_for(
        db: &Connection,
        key: &crate::native_records::DocumentKey,
        selected: &ReadRevision,
    ) -> Result<Option<crate::native_records::Coverage>> {
        v8_native_scope_for(db, key, selected)?
            .map(|scope| read_native_coverage_v8(db, &scope))
            .transpose()
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn native_capability_report_at(
        &self,
        pin: IndexPin,
        key: &crate::native_records::DocumentKey,
    ) -> Result<Option<crate::native_records::CapabilityReport>> {
        self.native_at(pin, |db, selected| {
            v8_native_scope_for(db, key, selected)?
                .map(|scope| read_native_capability_report(db, &scope))
                .transpose()
        })
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn native_references_at(
        &self,
        pin: IndexPin,
        owner: &str,
    ) -> Result<Vec<crate::native_records::Reference>> {
        self.native_at(pin, |db, selected| {
            if let Some(scope) = v8_owner_scope_for(db, owner, selected)? {
                read_native_references(db, &scope, Some(owner))
            } else {
                let dangling: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_version_references c JOIN revision_documents m ON m.vid=c.vid AND m.revision_id=?2 WHERE c.owner_syntax_id=?1)",
                    params![id_codec::encode_sid(owner), selected.key], |r| r.get(0))?;
                selected_ensure!(!dangling, "incompatible_index: native owner absent");
                Ok(vec![])
            }
        })
    }

    pub fn native_calls_at(
        &self,
        pin: IndexPin,
        owner: &str,
    ) -> Result<Vec<crate::native_records::Call>> {
        self.native_at(pin, |db, selected| {
            if let Some(scope) = v8_owner_scope_for(db, owner, selected)? {
                read_native_calls_v8(db, &scope, Some(owner))
            } else {
                let dangling: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_version_calls c JOIN revision_documents m ON m.vid=c.vid AND m.revision_id=?2 WHERE c.owner_syntax_id=?1)",
                    params![id_codec::encode_sid(owner), selected.key],
                    |r| r.get(0),
                )?;
                selected_ensure!(!dangling, "incompatible_index: native owner absent");
                Ok(vec![])
            }
        })
    }
    pub fn native_control_regions_at(
        &self,
        pin: IndexPin,
        owner: &str,
    ) -> Result<Vec<crate::native_records::ControlRegion>> {
        self.native_at(pin, |db, selected| {
            if let Some(scope)=v8_owner_scope_for(db,owner,selected)? {
                read_native_control_regions_v8(db,&scope,Some(owner))
            } else {
                let dangling:bool=db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_version_control_regions c JOIN revision_documents m ON m.vid=c.vid AND m.revision_id=?2 WHERE c.owner_syntax_id=?1)",
                    params![id_codec::encode_sid(owner), selected.key],|r|r.get(0),
                )?;
                selected_ensure!(!dangling,"incompatible_index: native owner absent");
                Ok(vec![])
            }
        })
    }

    pub fn symbols(&self, query: &str, limit: usize) -> Result<Vec<Symbol>> {
        Ok(self.symbols_at(query, limit)?.1)
    }
    pub fn symbols_at(&self, query: &str, limit: usize) -> Result<(IndexPin, Vec<Symbol>)> {
        ensure!(query.len() <= 8192, "search query too long");
        self.with_evidence(|tx| self.symbols_in(tx, query, limit, false))
    }
    fn symbols_in(
        &self,
        tx: &Connection,
        query: &str,
        limit: usize,
        pre_startup: bool,
    ) -> Result<(IndexPin, Vec<Symbol>)> {
        let selected = self.read_revision_for(tx, None, pre_startup)?;
        let revision = selected.pin;
        let rows = symbol_trigrams::graph_hits(tx, query, limit.min(150) as i64)?;
        let mut documents = BTreeMap::new();
        for (path, _) in &rows {
            if !documents.contains_key(path) {
                documents.insert(
                    path.clone(),
                    self.selected_graph_document_for(tx, path, &selected)?,
                );
            }
        }
        // `provenance.semantic` reports each document language's selected producer (#483).
        let mut reader = semantic_display::SemanticCalls::new(tx, &selected, None)?;
        let values = rows
            .iter()
            .map(|(path, id)| {
                let document = &documents[path];
                let mut symbol = document
                    .nodes
                    .iter()
                    .find(|node| node.id == *id)
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::Error::from(SelectedIntegrity(
                            "incompatible_index: selected search symbol missing".into(),
                        ))
                    })?;
                symbol.provenance.semantic =
                    reader.document_state(&document.file.language, path)?;
                Ok(symbol)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((revision, values))
    }

    pub fn symbol(&self, id: &str) -> Result<Option<Symbol>> {
        Ok(self.symbol_at(id, None)?.map(|(_, v)| v))
    }
    pub fn source(&self, path: &str) -> Result<Option<SourceFile>> {
        Ok(self.source_at(path, None)?.map(|(_, v)| v))
    }
    pub fn symbol_at(
        &self,
        id: &str,
        expected_revision: Option<IndexPin>,
    ) -> Result<Option<(IndexPin, Symbol)>> {
        self.with_evidence(|tx| self.symbol_in(tx, id, expected_revision, false))
    }
    fn symbol_in(
        &self,
        tx: &Connection,
        id: &str,
        expected_revision: Option<IndexPin>,
        pre_startup: bool,
    ) -> Result<Option<(IndexPin, Symbol)>> {
        let selected = self.read_revision_for(tx, expected_revision, pre_startup)?;
        let revision = selected.pin;
        let selected_path: Option<String> = tx
                .query_row("SELECT m.path FROM graph_nodes n JOIN revision_documents m ON m.revision_id=?2 AND m.gid=n.gid WHERE n.id=?1", params![id_codec::encode_sid(id), selected.key], |r| r.get(0))
                .optional()?;
        let node = if let Some(path) = selected_path {
            self.selected_graph_document_for(tx, &path, &selected)?
                .nodes
                .into_iter()
                .find(|node| node.id == id)
        } else {
            None
        };
        Ok(node.map(|node| (revision, node)))
    }

    #[cfg(feature = "test-support")]
    /// Alter an already validated selected BLOB only in the live test store.
    /// This intentionally never publishes or reopens the malformed source.
    pub fn mcp_replace_validated_source_bytes_for_tests(
        &self,
        writer: &topology::WriterGuard,
        path: &str,
        bytes: &[u8],
    ) -> Result<()> {
        use sha2::{Digest, Sha256};
        writer.belongs_to(&self.identity)?;
        self.identity.verify()?;
        writer.verify()?;
        let response = self.evidence_response()?;
        ensure!(
            response.source_at(path, None)?.is_some(),
            "fixture source absent"
        );
        response.finish(())?;
        drop(response);
        let db = self.cache_write()?;
        let changed = storage_result(db.execute(
            "UPDATE document_versions SET source_bytes=?1,byte_length=?2,content_hash=?3
             WHERE vid=(SELECT vid FROM revision_documents
                 WHERE revision_id=(SELECT 'pin:v1:'||index_generation||':'||index_revision
                     FROM index_metadata WHERE singleton=1) AND path=?4)",
            params![
                bytes,
                bytes.len() as i64,
                hex::encode(Sha256::digest(bytes)),
                path
            ],
        ))?;
        ensure!(changed == 1, "fixture selected source absent");
        Ok(())
    }

    /// Read only the selected raw source identity, without the native witness or UTF-8
    /// conversion used by the public source reader. W5 verifies the entire cached BLOB.
    fn mcp_selected_raw_source_for(
        &self,
        db: &Connection,
        path: &str,
        selected: &ReadRevision,
    ) -> Result<Option<(String, Vec<u8>)>> {
        let mut statement = db.prepare(
            "SELECT v.id,r.source_set_id,m.language FROM revision_documents m
             JOIN native_revisions r ON r.id=m.revision_id
             JOIN document_versions v ON v.vid=m.vid
             WHERE m.revision_id=?1 AND m.path=?2 LIMIT 2",
        )?;
        let mut rows = statement.query(params![selected.key, path])?;
        let manifest = rows
            .next()?
            .map(|row| -> rusqlite::Result<_> {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .transpose()?;
        ensure!(
            rows.next()?.is_none(),
            SelectedIntegrity("store_unavailable: ambiguous selected source path".into())
        );
        let Some((version, source_set, language)) = manifest else {
            let declared: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM revision_documents WHERE revision_id=?1 AND path=?2)",
                params![selected.key, path],
                |row| row.get(0),
            )?;
            ensure!(
                !declared,
                SelectedIntegrity("store_unavailable: selected source version absent".into())
            );
            return Ok(None);
        };
        let row: Option<(String, String, String, String, i64, Vec<u8>)> = db
            .query_row(
                "SELECT r.source_set_id,v.language,v.path,v.content_hash,v.byte_length,v.source_bytes
                 FROM document_versions v JOIN native_revisions r ON r.id=?2
                 WHERE v.id=?1",
                params![version, selected.key],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let (stored_set, stored_language, stored_path, hash, length, bytes) =
            row.ok_or_else(|| {
                SelectedIntegrity("store_unavailable: selected source version absent".into())
            })?;
        use sha2::{Digest, Sha256};
        ensure!(
            stored_set == source_set && stored_language == language && stored_path == path,
            SelectedIntegrity("store_unavailable: selected raw source identity mismatch".into())
        );
        // Stored bytes that disagree with their own recorded length or hash are
        // corrupt: schedule a rebuild. This never covers decoding, so invalid
        // UTF-8 outside a requested range can't trigger it (W5).
        if usize::try_from(length).ok() != Some(bytes.len())
            || hash != hex::encode(Sha256::digest(&bytes))
        {
            return Err(self.report_index_failure(
                SelectedIntegrity(
                    "store_unavailable: selected raw source length or digest mismatch".into(),
                )
                .into(),
            ));
        }
        Ok(Some((hash, bytes)))
    }

    pub(crate) fn selected_source_row_for(
        &self,
        db: &Connection,
        path: &str,
        selected: &ReadRevision,
    ) -> Result<Option<SourceFile>> {
        Self::selected_source_row_bounded_for(db, path, 256 * 1024 * 1024, selected)
    }
    #[cfg(test)]
    fn selected_source_row_bounded(
        db: &Connection,
        path: &str,
        max_bytes: i64,
    ) -> Result<Option<SourceFile>> {
        let selected = ReadRevision::current(db)?;
        Self::selected_source_row_bounded_for(db, path, max_bytes, &selected)
    }
    fn selected_source_row_bounded_for(
        db: &Connection,
        path: &str,
        max_bytes: i64,
        selected: &ReadRevision,
    ) -> Result<Option<SourceFile>> {
        Self::selected_source_row_bounded_for_inner(db, path, max_bytes, selected, None)
    }
    fn selected_source_row_bounded_for_inner(
        db: &Connection,
        path: &str,
        max_bytes: i64,
        selected: &ReadRevision,
        progress: Option<&dyn Fn() -> bool>,
    ) -> Result<Option<SourceFile>> {
        #[cfg(test)]
        count_selected_read(|counts| counts.source_reads += 1);
        optional_hint_check(progress)?;
        let selected_sql = "FROM revision_documents m JOIN native_revisions r ON r.id=m.revision_id
            JOIN document_versions d ON d.vid=m.vid
              AND d.language=m.language AND d.path=m.path
            WHERE m.revision_id=?2 AND m.path=?1";
        let sql = format!(
            "SELECT length(d.source_bytes),length(CAST(r.source_set_id AS BLOB)),length(CAST(d.language AS BLOB)),length(CAST(d.path AS BLOB)),length(CAST(d.content_hash AS BLOB)) {selected_sql} LIMIT 2"
        );
        let mut stmt = db.prepare_cached(&sql)?;
        let mut sizes = stmt.query(params![path, selected.key])?;
        let mut present = false;
        while let Some(row) = sizes.next()? {
            optional_hint_check(progress)?;
            selected_ensure!(!present, "incompatible_index: ambiguous manifest source");
            present = true;
            let bytes: i64 = row.get(0)?;
            selected_ensure!(
                bytes >= 0
                    && bytes <= max_bytes
                    && (1usize..5).all(|i| -> bool {
                        row.get::<_, i64>(i)
                            .is_ok_and(|length| (0..=16 * 1024).contains(&length))
                    }),
                "incompatible_index: selected source byte budget exceeded"
            );
        }
        drop(sizes);
        drop(stmt);
        if !present {
            let declared: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM revision_documents WHERE revision_id=?1 AND path=?2)",
                params![selected.key, path],
                |row| row.get(0),
            )?;
            ensure!(
                !declared,
                SelectedIntegrity("incompatible_index: selected source version absent".into())
            );
            return Ok(None);
        }
        let sql = format!(
            "SELECT r.source_set_id,d.language,d.path,d.content_hash,d.byte_length,d.source_bytes {selected_sql}"
        );
        let checked: Result<(String, String, String, String, Vec<u8>)> =
            db.prepare_cached(&sql)?
                .query_row(params![path, selected.key], |r| {
                    Ok((|| -> Result<_> {
                        use sha2::{Digest, Sha256};
                        let source_set: String = r.get(0)?;
                        let language: String = r.get(1)?;
                        let stored_path: String = r.get(2)?;
                        let hash: String = r.get(3)?;
                        let length: i64 = r.get(4)?;
                        let raw = r.get_ref(5)?.as_blob().context(SelectedIntegrity(
                            "incompatible_index: stored source is not a BLOB".into(),
                        ))?;
                        let mut digest = Sha256::new();
                        for chunk in raw.chunks(64 * 1024) {
                            optional_hint_check(progress)?;
                            digest.update(chunk);
                        }
                        optional_hint_check(progress)?;
                        selected_ensure!(
                            source_set.starts_with("source-set:v1:")
                                && stored_path == path
                                && length == raw.len() as i64
                                && hash == hex::encode(digest.finalize()),
                            "incompatible_index: source hash mismatch"
                        );
                        Ok((source_set, language, stored_path, hash, raw.to_vec()))
                    })())
                })?;
        let (_source_set, language, stored_path, hash, bytes) = checked?;
        optional_hint_check(progress)?;
        let file = SourceFile {
            path: stored_path,
            hash,
            language,
            text: String::from_utf8(bytes).context(SelectedIntegrity(
                "incompatible_index: stored source encoding".into(),
            ))?,
        };
        let mut budget = EncodedSourceBudget {
            bytes: 0,
            max_bytes: usize::try_from(max_bytes)?.saturating_add(16 * 1024),
        };
        serde_json::to_writer(&mut budget, &file)?;
        optional_hint_check(progress)?;
        Ok(Some(file))
    }
    pub fn source_at(
        &self,
        path: &str,
        expected_revision: Option<IndexPin>,
    ) -> Result<Option<(IndexPin, SourceFile)>> {
        self.with_evidence(|tx| {
            let selected = self.read_revision(tx, expected_revision)?;
            let source = self.selected_source_row_for(tx, path, &selected)?;
            Ok(source.map(|file| (selected.pin, file)))
        })
    }
    /// Catalog reads pin revision and rows to one SQLite read transaction.
    /// Enrich only the visible tree page from one cached index snapshot.
    pub fn tree_metadata(
        &self,
        root: &Path,
        items: &mut [crate::source_dir::Entry],
    ) -> Result<(IndexPin, String)> {
        self.tree_metadata_with_finish_hook(root, items, || Ok(()))
    }
    fn tree_metadata_with_finish_hook(
        &self,
        root: &Path,
        items: &mut [crate::source_dir::Entry],
        before_finish: impl FnOnce() -> Result<()>,
    ) -> Result<(IndexPin, String)> {
        let (revision, workspace_root, overlays) = self.with_evidence_hook(|tx| {
            let revision = self.read_status(tx)?.revision;
            let workspace = Path::new(&self.workspace_root);
            let mut count_stmt = tx.prepare(
                "SELECT (SELECT count(*) FROM graph_nodes n WHERE n.gid=m.gid AND n.kind IN ('function','method')) FROM revision_documents m JOIN index_metadata active_manifest ON active_manifest.singleton=1 AND m.revision_id='pin:v1:'||active_manifest.index_generation||':'||active_manifest.index_revision WHERE m.path=?1",
            )?;
            let mut overlays = Vec::new();
            for (index, item) in items.iter().enumerate().filter(|(_, entry)| entry.kind == "file") {
                let absolute = root.join(&item.path);
                let Ok(relative) = absolute.strip_prefix(workspace) else { continue };
                let Some(relative) = relative.to_str() else { continue };
                let count: Option<i64> = count_stmt
                    .query_row([relative], |row| row.get(0))
                    .optional()?;
                let Some(count) = count else { continue };
                overlays.push((index, relative.to_owned(), usize::try_from(count)?));
            }
            Ok((revision, self.workspace_root.clone(), overlays))
        }, before_finish)?;
        for (index, path, count) in overlays {
            items[index].indexed_path = Some(path);
            items[index].method_count = Some(count);
        }
        Ok((revision, workspace_root))
    }
    fn tree_metadata_in(
        &self,
        tx: &Connection,
        root: &Path,
        items: &mut [crate::source_dir::Entry],
        pre_startup: bool,
    ) -> Result<(IndexPin, String, TreeOverlays)> {
        let revision = self.read_status_for(tx, pre_startup)?.revision;
        let workspace = Path::new(&self.workspace_root);
        let mut count_stmt = tx.prepare(
                "SELECT (SELECT count(*) FROM graph_nodes n WHERE n.gid=m.gid AND n.kind IN ('function','method')) FROM revision_documents m JOIN index_metadata active_manifest ON active_manifest.singleton=1 AND m.revision_id='pin:v1:'||active_manifest.index_generation||':'||active_manifest.index_revision WHERE m.path=?1",
            )?;
        let mut overlays = Vec::new();
        for (index, item) in items
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind == "file")
        {
            let absolute = root.join(&item.path);
            let Ok(relative) = absolute.strip_prefix(workspace) else {
                continue;
            };
            let Some(relative) = relative.to_str() else {
                continue;
            };
            let count: Option<i64> = count_stmt
                .query_row([relative], |row| row.get(0))
                .optional()?;
            let Some(count) = count else { continue };
            overlays.push((index, relative.to_owned(), usize::try_from(count)?));
        }
        Ok((revision, self.workspace_root.clone(), overlays))
    }
    pub fn files_at(
        &self,
        expected: Option<IndexPin>,
        offset: usize,
        limit: usize,
    ) -> Result<serde_json::Value> {
        ensure!(
            (1..=200).contains(&limit) && offset <= i64::MAX as usize,
            "invalid catalog pagination"
        );
        self.with_evidence_response(
            |response| {
                response
                    .store
                    .files_in(&response.db, expected, None, offset, limit, false)
            },
            || Ok(()),
            |_| {},
        )
    }
    /// [`Self::files_at`] restricted to paths containing `query` (ASCII
    /// case-insensitive) across the whole pinned catalog.
    pub fn files_matching_at(
        &self,
        expected: Option<IndexPin>,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<serde_json::Value> {
        ensure!(
            (1..=200).contains(&limit) && offset <= i64::MAX as usize,
            "invalid catalog pagination"
        );
        self.with_evidence_response(
            |response| {
                response
                    .store
                    .files_in(&response.db, expected, Some(query), offset, limit, false)
            },
            || Ok(()),
            |_| {},
        )
    }
    fn files_in(
        &self,
        tx: &Connection,
        expected: Option<IndexPin>,
        query: Option<&str>,
        offset: usize,
        limit: usize,
        pre_startup: bool,
    ) -> Result<serde_json::Value> {
        let selected = self.read_revision_for(tx, expected, pre_startup)?;
        let revision = selected.pin;
        // SQLite lower() folds ASCII only, which matches the browser filter.
        let mut stmt = tx.prepare(
            "SELECT m.path,d.language,g.gid FROM revision_documents m
                 LEFT JOIN document_versions d ON d.vid=m.vid
                   AND d.language=m.language AND d.path=m.path
                 LEFT JOIN graph_projections g ON g.gid=m.gid AND g.vid=m.vid
                 WHERE m.revision_id=?3
                   AND (?4 IS NULL OR instr(lower(m.path),lower(?4))>0)
                 ORDER BY m.path LIMIT ?1 OFFSET ?2",
        )?;
        let source_rows: Vec<(String, Option<String>, Option<i64>)> = stmt
            .query_map(
                params![(limit + 1) as i64, offset as i64, selected.key, query],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .collect::<rusqlite::Result<_>>()?;
        // The extra row only decides whether a next page exists; it isn't
        // returned, so only the returned rows are checked and counted.
        let next = (source_rows.len() > limit).then_some(offset + limit);
        let mut items = Vec::new();
        for (path, language, projection_id) in source_rows.into_iter().take(limit) {
            // A manifest row whose version or graph projection is absent is
            // corruption, not an empty file.
            let (Some(language), Some(projection_id)) = (language, projection_id) else {
                return Err(self.report_index_failure(
                    SelectedIntegrity(
                        "incompatible_index: selected document projection absent".into(),
                    )
                    .into(),
                ));
            };
            let methods: i64 = tx.query_row(
                "SELECT count(*) FROM graph_nodes WHERE gid=?1
                    AND kind IN ('function','method')",
                [&projection_id],
                |r| r.get(0),
            )?;
            items.push(serde_json::json!({"path":path,"language":language,"methodCount":methods}));
        }
        Ok(serde_json::json!({"revision":revision,"items":items,"nextOffset":next}))
    }

    pub fn methods_at(
        &self,
        path: &str,
        expected: Option<IndexPin>,
    ) -> Result<Option<serde_json::Value>> {
        self.with_evidence(|tx| self.methods_in(tx, path, expected, false))
    }
    fn methods_in(
        &self,
        tx: &Connection,
        path: &str,
        expected: Option<IndexPin>,
        pre_startup: bool,
    ) -> Result<Option<serde_json::Value>> {
        let selected = self.read_revision_for(tx, expected, pre_startup)?;
        let revision = selected.pin;
        let projection_id: Option<i64> = tx
            .query_row(
                "SELECT m.gid FROM revision_documents m
                     WHERE m.revision_id=?2 AND m.path=?1",
                params![path, selected.key],
                |r| r.get(0),
            )
            .optional()?;
        let Some(_projection_id) = projection_id else {
            return Ok(None);
        };
        let document = self.selected_graph_document_for(tx, path, &selected)?;
        let mut symbols = document.nodes;
        symbols.retain(|node| matches!(node.kind, SymbolKind::Method | SymbolKind::Function));
        // `provenance.semantic` reports the language's selected producer (#467, #483).
        semantic_display::mark_document_symbols(
            tx,
            &selected,
            &document.file.language,
            path,
            &mut symbols,
        )?;
        symbols.sort_by(|a, b| (a.range.start_byte, &a.id).cmp(&(b.range.start_byte, &b.id)));
        let mut items = Vec::new();
        for symbol in symbols.into_iter().take(1001) {
            items.push(serde_json::json!({"symbol":symbol,"consequential":true,
                    "reason":"Conservative heuristic: retained; triviality is not proven"}));
        }
        let truncated = items.len() > 1000;
        items.truncate(1000);
        Ok(Some(
            serde_json::json!({"revision":revision,"items":items,"truncated":truncated}),
        ))
    }

    fn read_graph_for(&self, db: &Connection, selected: &ReadRevision) -> Result<Graph> {
        let (stats_type, stats_len, diagnostics_type, diagnostics_len): (String, i64, String, i64) =
            db.query_row(
                "SELECT typeof(graph_stats),length(CAST(graph_stats AS BLOB)),
                typeof(graph_diagnostics),length(CAST(graph_diagnostics AS BLOB))
             FROM native_revisions WHERE id=?1",
                [&selected.key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        selected_ensure!(
            stats_type == "text"
                && diagnostics_type == "text"
                && (0..=GRAPH_FIELD_MAX_BYTES).contains(&stats_len)
                && (0..=GRAPH_FIELD_MAX_BYTES).contains(&diagnostics_len)
                && stats_len + diagnostics_len <= GRAPH_PAIR_MAX_BYTES,
            "incompatible_index: retained graph metadata byte budget exceeded"
        );
        let (raw_stats, raw_diagnostics): (String, String) = db.query_row(
            "SELECT graph_stats,graph_diagnostics FROM native_revisions WHERE id=?1",
            [&selected.key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let stats: IndexStats = serde_json::from_str(&raw_stats).context(SelectedIntegrity(
            "incompatible_index: stored JSON decode failed".into(),
        ))?;
        let diagnostics: Vec<Diagnostic> = serde_json::from_str(&raw_diagnostics).context(
            SelectedIntegrity("incompatible_index: stored JSON decode failed".into()),
        )?;
        let paths: Vec<String> = db
            .prepare(
                "SELECT m.path FROM revision_documents m WHERE m.revision_id=?1 ORDER BY m.path",
            )?
            .query_map([&selected.key], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut files = Vec::new();
        let mut nodes = Vec::new();
        let mut calls = Vec::new();
        let mut regions = Vec::new();
        for path in &paths {
            let document = self.selected_graph_document_for(db, path, selected)?;
            files.push(document.file);
            nodes.extend(document.nodes);
            calls.extend(document.graph_calls);
            regions.extend(document.graph_regions);
        }
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        calls.sort_by(crate::model::compare_reader_calls);
        regions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Graph {
            schema_version: SCHEMA_VERSION,
            files,
            nodes,
            calls,
            regions,
            stats,
            diagnostics,
        })
    }
    pub fn graph(&self) -> Result<Graph> {
        self.graph_at(None)
    }
    pub fn graph_at(&self, expected: Option<IndexPin>) -> Result<Graph> {
        self.with_evidence(|tx| {
            let selected = self.read_revision(tx, expected)?;
            self.read_graph_for(tx, &selected)
        })
    }
    /// Inspect retention state through the protected index read path in integration tests.
    #[cfg(feature = "test-support")]
    pub fn retention_state_for_tests(&self, revision_id: &str) -> Result<RetentionStateForTests> {
        self.with_evidence(|db| {
            let revision = storage_result(db.query_row(
                "SELECT s.state,
                        (SELECT count(*) FROM native_revision_release_debt d
                         WHERE d.revision_id=s.revision_id),
                        (SELECT count(*) FROM revision_documents r
                         WHERE r.revision_id=s.revision_id)
                 FROM native_revision_supersessions s WHERE s.revision_id=?1",
                [revision_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ))?;
            let pending = storage_result(db.query_row(
                "SELECT (SELECT count(*) FROM native_revision_supersessions WHERE state='pending'),
                        (SELECT count(*) FROM native_revision_release_debt)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ))?;
            Ok((revision, pending))
        })
    }
}

// The SQL runs against encoded BLOB keys. Its budget must still match the old
// TEXT-key representation, including virtual class and call key components.
#[cfg(test)]
#[test]
fn selected_ancillary_budget_matches_main_text_key_bytes() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V54).unwrap();
    // The aggregate needs only synthetic child rows; FK behavior is covered by
    // publication/retention tests, not this isolated budget-SQL fixture.
    db.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let version = "version:é";
    let source_set = "source-set:v1:root-é";
    let graph_hash = "a".repeat(64);
    let class_hash = "b".repeat(64);
    let owner = [0x11; 16];
    let target = [0x22; 16];
    let call = [0x33; 16];
    let region = [0x44; 16];
    db.execute(
        "INSERT INTO native_version_coverage_roles(vid,role_kind,role,ordinal)
         VALUES(1,'supported','definition',0)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO native_version_declarations(vid,syntax_id,kind,role,name,lookup_key,key_signature_present,
         key_type_parameter_count,key_variadic,key_ordinal,start_byte,end_byte,
         name_start,name_end)
         VALUES(1,?1,'function','production','héllo','hello',1,0,0,0,0,9,0,5)",
        [&owner[..]],
    ).unwrap();
    db.execute(
        "INSERT INTO native_version_calls(vid,id,owner_syntax_id,ordinal,start_byte,end_byte,language,callee_lookup_key)
         VALUES(1,?1,?2,0,0,7,'javascript','hello')",
        params![&call[..], &owner[..]],
    ).unwrap();
    db.execute(
        "INSERT INTO native_version_control_regions(vid,id,owner_syntax_id,ordinal,kind,start_byte,end_byte,arm)
         VALUES(1,?1,?2,0,'if',0,7,'then')",
        params![&region[..], &owner[..]],
    ).unwrap();
    db.execute(
        "INSERT INTO native_version_call_regions(vid,call_id,region_id,ordinal) VALUES(1,?1,?2,0)",
        params![&call[..], &region[..]],
    )
    .unwrap();
    db.execute(
        "INSERT INTO graph_projections(gid,vid,language,graph_hash,state,class_extraction_state,
         class_extraction_payload,class_summary_payload)
         VALUES(2,1,'java',?1,'ready','ready','{}','{}')",
        [&graph_hash],
    )
    .unwrap();
    db.execute(
        "INSERT INTO class_projections(cid,gid,content_hash,state) VALUES(3,2,?1,'ready')",
        [&class_hash],
    )
    .unwrap();
    for (id, name) in [(&owner[..], "Widget"), (&target[..], "Other")] {
        db.execute(
            "INSERT INTO classes(cid,gid,id,name,qualified_name,path,payload)
             VALUES(3,2,?1,?2,'app.Widget','widget.py','{}')",
            params![id, name],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO class_relations(cid,id,owner,target,payload) VALUES(3,'rel-1',?1,?2,'{}')",
        params![&owner[..], &target[..]],
    )
    .unwrap();

    for (ordinal, spelling, lookup_key) in [(0, "name", None), (1, "Ａ", Some("A"))] {
        db.execute(
            "INSERT INTO native_version_references VALUES(1,?1,?2,?3,0,4,?4,?5)",
            params![
                &[ordinal as u8; 16][..],
                &owner[..],
                ordinal,
                spelling,
                lookup_key
            ],
        )
        .unwrap();
    }

    // Compute the former text-key cost from decoded handles and fixture values,
    // not from the budget SQL or SQLite BLOB lengths. Integer fields are charged
    // as decimal text, as they were on main.
    let sid = id_codec::decode_sid(&owner).unwrap();
    let target_sid = id_codec::decode_sid(&target).unwrap();
    let call_id = id_codec::decode_occ(&call).unwrap();
    let region_id = id_codec::decode_occ(&region).unwrap();
    let bytes = |fields: &[&str]| fields.iter().map(|field| field.len()).sum::<usize>();
    let decimal = |fields: &[i64]| {
        fields
            .iter()
            .map(|field| field.to_string().len())
            .sum::<usize>()
    };
    let class_projection_id = class_hash.len() + 20;
    let graph_projection_id = graph_hash.len() + 9;
    let rows = [
        version.len() + bytes(&["supported", "definition"]) + decimal(&[0]),
        version.len()
            + sid.len()
            + bytes(&["function", "héllo", "hello"])
            + decimal(&[1, 0, 0, 0, 0, 9, 0, 5]),
        version.len()
            + call_id.len()
            + sid.len()
            + decimal(&[0, 0, 7])
            + source_set.len()
            + bytes(&["javascript", "hello"]),
        version.len() + region_id.len() + sid.len() + decimal(&[0, 0, 7]) + bytes(&["if", "then"]),
        version.len() + call_id.len() + region_id.len() + decimal(&[0]),
        version.len() + call_id.len() + sid.len() + decimal(&[0, 0, 4]) + bytes(&["name", "name"]),
        version.len() + call_id.len() + sid.len() + decimal(&[1, 0, 4]) + bytes(&["Ａ", "A"]),
        class_projection_id
            + graph_projection_id
            + sid.len()
            + bytes(&["Widget", "app.Widget", "widget.py", "{}"]),
        class_projection_id
            + graph_projection_id
            + target_sid.len()
            + bytes(&["Other", "app.Widget", "widget.py", "{}"]),
        class_projection_id + bytes(&["rel-1", "{}"]) + sid.len() + target_sid.len(),
    ];
    let actual = Store::selected_ancillary_byte_usage(&db, 1, 3, version, source_set).unwrap();
    // The last three rows are the two classes and their relation.
    let (native, class) = rows.split_at(rows.len() - 3);
    // Read A decodes the declaration, call, control-region and call-region rows, not the
    // coverage role or the references (#1321).
    let read_a = &rows[1..5];
    assert_eq!(
        actual,
        (
            *rows.iter().max().unwrap() as i64,
            native.iter().sum::<usize>() as i64,
            class.iter().sum::<usize>() as i64,
            read_a.iter().sum::<usize>() as i64,
        )
    );
}

#[cfg(test)]
#[test]
fn immutable_reference_slot_rejects_changed_payload() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V54).unwrap();
    db.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let owner = [0x11u8; 16];
    let original = [0x22u8; 16];
    let changed = [0x33u8; 16];
    let sql = "INSERT INTO native_version_references VALUES(?1,?2,?3,?4,?5,?6,?7,?8)";
    let mut append = ImmutableAppend::default();
    for id in [&original[..], &original[..]] {
        append
            .insert(
                &db,
                sql,
                params![1, id, &owner[..], 0, 0, 4, "name", None::<&str>],
            )
            .unwrap();
    }
    let error = append
        .insert(
            &db,
            sql,
            params![1, &changed[..], &owner[..], 0, 0, 4, "name", None::<&str>],
        )
        .unwrap_err();
    assert!(
        error.downcast_ref::<ControlIntegrity>().is_some(),
        "{error:#}"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM native_version_references", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT id FROM native_version_references", [], |r| r
            .get::<_, Vec<u8>>(0))
            .unwrap(),
        original
    );
}

#[cfg(test)]
fn immutable_rows(db: &Connection, table: &str) -> Vec<(Option<i64>, Option<i64>, i64, i64)> {
    db.prepare(&format!(
        "SELECT vid,ordinal,start_byte,end_byte FROM {table} ORDER BY rowid"
    ))
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

#[cfg(test)]
#[test]
fn immutable_append_inserts_skips_identical_and_rejects_changed_rows() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(CACHE_SCHEMA_V54).unwrap();
    db.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let sql = "INSERT INTO native_version_macro_expansions VALUES(?1,?2,?3,?4)";
    let mut append = ImmutableAppend::default();

    // A fresh key is inserted and counted as a written native row.
    assert_eq!(append.insert(&db, sql, params![7, 0, 2, 9]).unwrap(), 1);
    assert_eq!(append.counters.native.rows, 1);
    assert_eq!(append.counters.reused_occurrence_reads, 0);

    // The identical row under a stored key is reused: nothing is written, no error.
    assert_eq!(append.insert(&db, sql, params![7, 0, 2, 9]).unwrap(), 0);
    assert_eq!(append.counters.native.rows, 1);
    assert_eq!(append.counters.reused_occurrence_reads, 1);

    // A differing row under a stored key fails typed and leaves the stored row.
    let error = append.insert(&db, sql, params![7, 0, 2, 10]).unwrap_err();
    assert!(
        error.downcast_ref::<ControlIntegrity>().is_some(),
        "{error:#}"
    );
    // So does one that also violates a CHECK constraint, which SQLite evaluates
    // before the key's uniqueness.
    let error = append.insert(&db, sql, params![7, 0, 9, 2]).unwrap_err();
    assert!(
        error.downcast_ref::<ControlIntegrity>().is_some(),
        "{error:#}"
    );
    assert_eq!(
        immutable_rows(&db, "native_version_macro_expansions"),
        [(Some(7), Some(0), 2, 9)]
    );

    // A CHECK violation under a fresh key stays SQLite's constraint failure.
    let error = append.insert(&db, sql, params![7, 1, 9, 2]).unwrap_err();
    assert!(
        error.downcast_ref::<ControlIntegrity>().is_none(),
        "{error:#}"
    );
    assert_eq!(
        error
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
    assert_eq!(
        immutable_rows(&db, "native_version_macro_expansions").len(),
        1
    );
    assert_eq!(
        append.expected[&("native_version_macro_expansions".to_owned(), "7".to_owned())],
        2
    );
}

#[cfg(test)]
#[test]
fn immutable_append_null_key_keeps_the_probe() {
    // The real schema declares every key column NOT NULL; this stand-in table
    // does not, so a NULL key reaches ImmutableAppend. `IS` matches NULL while
    // a uniqueness constraint never does, so without the probe the identical row
    // would be inserted twice.
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE native_version_macro_expansions(vid INTEGER,ordinal INTEGER,start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,PRIMARY KEY(vid,ordinal));",
    )
    .unwrap();
    let sql = "INSERT INTO native_version_macro_expansions VALUES(?1,?2,?3,?4)";
    let mut append = ImmutableAppend::default();
    assert_eq!(
        append
            .insert(&db, sql, params![7, None::<i64>, 2, 9])
            .unwrap(),
        1
    );
    assert_eq!(
        append
            .insert(&db, sql, params![7, None::<i64>, 2, 9])
            .unwrap(),
        0
    );
    assert_eq!(append.counters.reused_occurrence_reads, 1);
    let error = append
        .insert(&db, sql, params![7, None::<i64>, 2, 10])
        .unwrap_err();
    assert!(
        error.downcast_ref::<ControlIntegrity>().is_some(),
        "{error:#}"
    );
    assert_eq!(
        immutable_rows(&db, "native_version_macro_expansions"),
        [(Some(7), None, 2, 9)]
    );
}

#[cfg(test)]
#[test]
fn immutable_append_key_text_matches_sqlite_cast() {
    let db = Connection::open_in_memory().unwrap();
    let cast = |value: &dyn rusqlite::ToSql| -> String {
        db.query_row("SELECT CAST(?1 AS TEXT)", [value], |row| row.get(0))
            .unwrap()
    };
    let text = String::from("source-set:\u{1f}é");
    let values: [&dyn rusqlite::ToSql; 6] = [&0i64, &-42i64, &i64::MAX, &"rust", &text, &1.5f64];
    for (i, value) in values.iter().enumerate() {
        assert_eq!(ImmutableAppend::key(&db, &values, i).unwrap(), cast(*value));
    }
}

#[cfg(test)]
#[test]
fn architecture_retained_package_components_fail_atomically_with_typed_integrity() {
    for fault in ["missing", "duplicate", "length", "hex"] {
        let (_state, _root, store) = selected_read_once_tests::published_store(1);
        let db = store.cache_write().unwrap();
        let (id, retained): (String, String) = db
            .query_row(
                "SELECT id,retained_dependencies FROM native_revisions LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let mut inputs: Vec<serde_json::Value> = serde_json::from_str(&retained).unwrap();
        let index = inputs
            .iter()
            .position(|input| input["path"] == "package.json")
            .unwrap();
        match fault {
            "missing" => {
                inputs.remove(index);
            }
            "duplicate" => {
                inputs.push(inputs[index].clone());
            }
            "length" => {
                inputs[index] = serde_json::json!({"type":"present", "path":"package.json", "bytes":"7b", "byteLength":2});
            }
            "hex" => {
                inputs[index] = serde_json::json!({"type":"present", "path":"package.json", "bytes":"zz", "byteLength":1});
            }
            _ => unreachable!(),
        }
        db.execute(
            "UPDATE native_revisions SET retained_dependencies=?1 WHERE id=?2",
            params![serde_json::to_string(&inputs).unwrap(), id],
        )
        .unwrap();
        drop(db);
        let response = store.evidence_response().unwrap();
        let error = response
            .architecture_response("references", &serde_json::json!({}), &mut || Ok(()))
            .unwrap_err();
        assert!(error.is::<SelectedIntegrity>(), "{fault}: {error:#}");
    }
}

#[cfg(test)]
#[test]
fn architecture_malformed_retained_root_config_fails_with_typed_integrity() {
    use serde_json::json;
    let malformed = [
        json!({"path":"tsconfig.json","type":"present","bytex":"7b7d","byteLength":2}),
        json!({"path":"tsconfig.json","type":"present","bytes":"7b7d"}),
        json!({"path":"tsconfig.json","type":"present","bytes":7,"byteLength":2}),
        json!({"path":"tsconfig.json","bytes":"7b7d","byteLength":2}),
        json!({"path":"tsconfig.json","type":"absentx"}),
        json!({"path":"jsconfig.json","type":"present","byteLength":2}),
    ];
    // Unrelated entries of other shapes are still skipped.
    let unrelated = [
        json!({"nativeAdmission":{"maxFileBytes":1}}),
        json!({"path":"other.json","type":"other"}),
        json!({"path":"tsconfig.json","type":"absent"}),
    ];
    for (entry, typed) in malformed
        .iter()
        .map(|entry| (entry, true))
        .chain(unrelated.iter().map(|entry| (entry, false)))
    {
        let (_state, _root, store) = selected_read_once_tests::published_store(1);
        let db = store.cache_write().unwrap();
        let (id, retained): (String, String) = db
            .query_row(
                "SELECT id,retained_config FROM native_revisions LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let mut inputs: Vec<serde_json::Value> = serde_json::from_str(&retained).unwrap();
        inputs.retain(|input| input["path"] != entry["path"]);
        inputs.push(entry.clone());
        db.execute(
            "UPDATE native_revisions SET retained_config=?1 WHERE id=?2",
            params![serde_json::to_string(&inputs).unwrap(), id],
        )
        .unwrap();
        drop(db);
        let response = store.evidence_response().unwrap();
        let result =
            response.architecture_response("references", &serde_json::json!({}), &mut || Ok(()));
        if typed {
            let error = result.unwrap_err();
            assert!(error.is::<SelectedIntegrity>(), "{entry}: {error:#}");
        } else {
            result.unwrap_or_else(|error| panic!("{entry}: {error:#}"));
        }
    }
}

#[cfg(test)]
mod selected_manifest_query_plan_tests;

#[cfg(test)]
mod rebaseline_fault_tests;
#[cfg(test)]
mod recreate_capture_point_tests;
#[cfg(test)]
mod recreate_spool_tests;
#[cfg(test)]
mod recreate_upgrade_marker_tests;

#[cfg(test)]
mod sqlite_schema_race_tests;

#[cfg(test)]
mod corruption_recovery_tests;
#[cfg(test)]
mod prior_corruption_tests;
#[cfg(test)]
mod review_recovery_tests;
#[cfg(test)]
mod review_typed_recovery_tests;
#[cfg(test)]
pub(crate) mod selected_read_once_tests;
#[cfg(test)]
mod selected_source_budget_tests;

#[cfg(test)]
mod busy_contention_classifier_tests;

#[cfg(test)]
mod live_sqlite_witness_tests;

#[cfg(test)]
mod sqlite_deleted_witness_tests;

#[cfg(test)]
mod catalog_summary_tests;
#[cfg(test)]
mod preflight_hash_reuse_tests;
#[cfg(test)]
mod semantic_statement_lifetime_tests;
#[cfg(test)]
mod stream_pipeline_tests;
#[cfg(test)]
mod unchanged_trust_tests;
#[cfg(test)]
mod write_intent_tests;
