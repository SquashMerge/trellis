//! The run owner (D8, D9, D11): one explicit, owner-requested producer run at a
//! time per checkout. `start_run` is the only caller of `spawn_producer`. The
//! owner alone writes `run.json` and alone signals the child; callers observe
//! the published record and the returned terminal reply.

use super::approval;
use super::batch::{self, ARTIFACT_PATH, BatchSpec};
use super::exec::{self, Ending, Hooks, Priority, ProducerSpec};
use super::failure;
use super::import::{self, ImportOutcome, ImportScheduler};
use super::plan::{self, PlanRequest, Prepared};
use super::profiles::{self, Stub};
use super::resident::{self, AcquireRequest, Refusal, ResidentLease, ResidentOwner, ServerIo};
use super::resident_use::{self, Mode, Op, Reply};
use super::state::{
    BUILD_DATA_MAX_BYTES, BuildDataStage, BuildDataStep, DaemonIdentity, RunOrigin, RunRecord,
    RunState, StateDir, SweepReport, now_millis,
};
use super::worktree;
use super::{
    Diagnostics, GroupStatus, NOT_CANCELLABLE, NOT_FOUND, PLAN_CHANGED, PRODUCER_BUSY,
    ProcessIdentity, ROOT_CHANGED, TrustProfile,
};
use crate::{
    batch_descriptor::ResidentFallback,
    semantic_batch::{
        BatchCounters, StageInput, StageOwner, descriptor::GenerationOrigin, stage_batch,
    },
    store::Store,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

#[path = "run_nested.rs"]
mod nested_run;

/// How long a manual run waits for a preempted automatic run to release the slot (#660).
pub const PREEMPT_WAIT: Duration = Duration::from_secs(30);
/// The head has another native revision than the run or its batch.
pub(crate) const HEAD_CHANGED: &str = "stale_basis: head revision changed";
/// A run in the checkout (#1528) whose checkout no longer held the captured tree when the
/// producer was to start: the watcher had not yet published the edit.
pub const STALE_BEFORE: &str = "stale_basis: the checkout differs from the captured revision";
/// A run in the checkout whose checkout changed while the producer ran.
pub const STALE_DURING: &str = "stale_basis: the checkout changed during the run";

/// Asks one automatic run to end because the head moved on (#660). The owner raises it before
/// it looks at the slot, so a run that installs later still finds it. The run marks it started
/// once its `run.json` is written, so the owner can tell a run that ran from a refusal (#1216),
/// and leaves its choice between the resident server and the batch command there (#2001).
#[derive(Clone, Debug, Default)]
pub struct SupersedeToken(Arc<TokenFlags>);

#[derive(Debug, Default)]
struct TokenFlags {
    requested: AtomicBool,
    started: AtomicBool,
    fell_back: Mutex<Option<bool>>,
}

impl SupersedeToken {
    pub fn request(&self) {
        self.0.requested.store(true, Ordering::SeqCst);
    }

    pub fn is_requested(&self) -> bool {
        self.0.requested.load(Ordering::SeqCst)
    }

    /// The token's run wrote its first run record.
    pub(super) fn mark_started(&self) {
        self.0.started.store(true, Ordering::SeqCst);
    }

    pub(super) fn started(&self) -> bool {
        self.0.started.load(Ordering::SeqCst)
    }

    /// The token's run recorded the `resident` note `note`.
    pub(super) fn note_resident(&self, note: &str) {
        *self
            .0
            .fell_back
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(!resident_use::served(note));
    }

    /// Whether the token's run fell back to the batch command; `None` until it recorded that.
    pub(super) fn fell_back(&self) -> Option<bool> {
        *self
            .0
            .fell_back
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// What `supersede` found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutoCancel {
    /// The token's run was stopped, or will be when it installs.
    Requested,
    /// The token's run is past the point where it can be stopped.
    NotCancellable,
    /// No active run carries the token.
    NoAutoRun,
}

/// The `producer_run` payload: a plan request plus the hash the caller inspected.
#[derive(Clone, Debug)]
pub struct RunRequest {
    pub plan: PlanRequest,
    pub plan_sha256: String,
    pub origin: RunOrigin,
    pub supersede: Option<SupersedeToken>,
    /// The run must emit a full batch, never a delta: a periodic full reconciliation (#1416).
    pub full: bool,
}

impl RunRequest {
    pub fn parse(payload: &Value) -> Result<Self> {
        let mut rest = payload.clone();
        let hash = rest
            .as_object_mut()
            .and_then(|object| object.remove("planSha256"))
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|hash| {
                hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
            .ok_or_else(|| anyhow::anyhow!("invalid_request: plan digest"))?;
        Ok(Self {
            plan: PlanRequest::parse(&rest)?,
            plan_sha256: hash,
            origin: RunOrigin::Manual,
            supersede: None,
            full: false,
        })
    }

    /// An automatic re-run of an approved plan (#660). Only the checkout's owner builds one.
    pub fn automatic(plan: PlanRequest, plan_sha256: String, token: SupersedeToken) -> Self {
        Self {
            plan,
            plan_sha256,
            origin: RunOrigin::Auto,
            supersede: Some(token),
            full: false,
        }
    }
}

/// The `producer_cancel` payload.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelRequest {
    pub version: u32,
    pub run_id: String,
}

impl CancelRequest {
    pub fn parse(payload: &Value) -> Result<Self> {
        ensure!(
            serde_json::to_vec(payload)?.len() <= plan::MAX_PAYLOAD_BYTES,
            "invalid_request: producer payload too large"
        );
        let request: Self = serde_json::from_value(payload.clone())
            .map_err(|_| anyhow::anyhow!("invalid_request: producer options"))?;
        ensure!(request.version == 1, "invalid_request: producer version");
        Ok(request)
    }
}

/// What a run needs from its checkout.
pub struct RunContext<'a> {
    pub store: &'a Store,
    pub scheduler: &'a dyn ImportScheduler,
    pub stub: Option<&'a Stub>,
    /// The checkout's resident servers, for an automatic run (#1420, #1417). A manual run has
    /// none: it is always a batch run.
    pub resident: Option<&'a ResidentOwner>,
}

/// An automatic run gives way to other work on the machine (#2102). Somebody waits for a manual
/// one.
fn priority_of(origin: RunOrigin) -> Priority {
    match origin {
        RunOrigin::Manual => Priority::Inherited,
        RunOrigin::Auto => Priority::Low,
    }
}

/// Why the cancel flag was raised.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CancelReason {
    Requested,
    RootChanged,
    Superseded,
    Preempted,
}

struct Control {
    phase: RunState,
    /// The run's outcome is decided: a cancel now has nothing left to stop.
    finished: bool,
    reason: Option<CancelReason>,
    request_id: Option<String>,
    process: Option<ProcessIdentity>,
    /// What the ended producer phase established about the group.
    group_status: Option<GroupStatus>,
}

/// The one run of a checkout that is in flight.
struct ActiveRun {
    run_id: String,
    producer: String,
    trust_profile: super::TrustProfile,
    plan_sha256: String,
    source_revision: String,
    created_at: u64,
    origin: RunOrigin,
    supersede: Option<SupersedeToken>,
    /// The run emits a full batch, never a delta (#1416 reconciliation). Only the test-support
    /// stand-in forms deltas until a delta producer exists (#1417).
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    full: bool,
    /// Read by the worktree writer, the monitor loop and the snapshot preflight.
    cancel: Arc<AtomicBool>,
    control: Mutex<Control>,
}

impl ActiveRun {
    fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cancel by phase. Once the import is enqueued the run can no longer be
    /// stopped. The phase and the flag change together under the lock, so a
    /// cancel can never land between the enqueue and its record.
    fn request_cancel(&self, reason: CancelReason) -> Result<Value> {
        let mut control = self.control();
        if control.finished {
            anyhow::bail!("{NOT_CANCELLABLE}: run already finished");
        }
        if control.phase == RunState::Importing {
            anyhow::bail!(
                "{NOT_CANCELLABLE}: import accepted as request {}",
                control.request_id.as_deref().unwrap_or("-")
            );
        }
        control.reason.get_or_insert(reason);
        self.cancel.store(true, Ordering::SeqCst);
        Ok(json!({"runId": self.run_id, "cancelRequested": true, "state": control.phase}))
    }
}

/// Owns the checkout's producer runs. Cloning shares the same slot.
#[derive(Clone, Default)]
pub struct ProducerOwner {
    slot: Arc<SlotCell>,
}

/// The slot and the signal that it was released.
#[derive(Default)]
struct SlotCell {
    slot: Mutex<Slot>,
    released: Condvar,
}

/// The run slot and the owner's closed mark, changed together under one lock so a
/// shutdown can never fall between a run's admission and its installation.
#[derive(Default)]
struct Slot {
    run: Option<Arc<ActiveRun>>,
    /// The checkout is closing or lost its root; a runtime is never reopened, so
    /// the mark is permanent.
    closed: bool,
    /// Manual runs waiting for a preempted automatic run to leave; automatic runs yield to them.
    manual_waiting: u32,
}

/// Clears the owner's slot on every exit, and only its own run's.
struct SlotGuard<'a> {
    owner: &'a ProducerOwner,
    run: Arc<ActiveRun>,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        let mut slot = self.owner.slot();
        if slot
            .run
            .as_ref()
            .is_some_and(|run| Arc::ptr_eq(run, &self.run))
        {
            slot.run = None;
        }
        self.owner.slot.released.notify_all();
    }
}

/// Leaves a run directory stripped and its record terminal when the run ends by
/// any path that did not write its own terminal record (a panic, for example).
struct RunCleanup<'a> {
    state: &'a StateDir,
    run: &'a ActiveRun,
    armed: bool,
}

impl Drop for RunCleanup<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // The producer's group was stopped by the leader's owner in `spawn_producer`, the only
        // code that can prove it still holds the group ID; nothing here signals a recorded group.
        let enqueued = self.run.control().request_id.is_some();
        // The queued import still reads `out/` and `batch/`, and its record says so.
        if enqueued {
            return;
        }
        // Strip before the terminal record, as the sweep does, so a reader that sees the
        // terminal record sees the stripped directory. If the strip fails, the sweep strips
        // the terminal `abandoned` run later.
        let _ = self.state.strip_to_record(&self.run.run_id);
        if let Ok(Some(mut record)) = self.state.read_run_record(&self.run.run_id)
            && !record.state.is_terminal()
        {
            record.state = RunState::Failed;
            record.outcome = Some("abandoned".to_owned());
            record.error_code = Some("abandoned".to_owned());
            record.finished_at = Some(now_millis());
            let _ = self.state.write_run_record(&record);
        }
    }
}

/// Where a publication was refused (#1636): while its batch was written or preflighted, by
/// the import, or not for what it carried.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Refused {
    No,
    Written,
    Import,
}

/// How a run ended, before its record and reply are written.
struct Finish {
    state: RunState,
    outcome: &'static str,
    error_code: Option<String>,
    import: Option<ImportOutcome>,
    diagnostics: Option<Diagnostics>,
    /// An imported TypeScript run's coverage (#1511).
    coverage: Option<crate::producer_records::Coverage>,
}

impl Finish {
    fn failed(outcome: &'static str, code: impl Into<String>) -> Self {
        Self {
            state: RunState::Failed,
            outcome,
            error_code: Some(code.into()),
            import: None,
            diagnostics: None,
            coverage: None,
        }
    }

    fn with(mut self, diagnostics: &Diagnostics) -> Self {
        self.diagnostics = Some(diagnostics.clone());
        self
    }
}

/// The typed `<class>[: <reason>]` head of an error message.
pub(super) fn typed_code(error: &anyhow::Error) -> (String, String) {
    let message = error.to_string();
    let line: String = message
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect();
    let class = line.split(':').next().unwrap_or_default().to_owned();
    (class, line)
}

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

/// Test-support fault: fail the step named by `variable` once it is reached.
#[cfg(all(feature = "test-support", unix))]
fn test_fault(variable: &str) -> Result<()> {
    ensure!(
        std::env::var_os(variable).is_none(),
        "storage_busy: injected {variable}"
    );
    Ok(())
}

#[cfg(not(all(feature = "test-support", unix)))]
fn test_fault(_variable: &str) -> Result<()> {
    Ok(())
}

/// The build-data faults a test-support daemon injects (#1414):
/// `TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_TAKE_SYNC`,
/// `TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_STAGE_SYNC` and
/// `TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_KEEP_SYNC` fail that sync.
fn build_data_fault(step: BuildDataStep) -> std::io::Result<()> {
    let variable = match step {
        BuildDataStep::TakeSync => "TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_TAKE_SYNC",
        BuildDataStep::StageSync => "TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_STAGE_SYNC",
        BuildDataStep::KeepSync => "TRELLIS_TEST_PRODUCER_FAIL_BUILD_DATA_KEEP_SYNC",
    };
    if test_flag(variable) {
        return Err(std::io::Error::other(format!("injected {variable}")));
    }
    Ok(())
}

/// Test-support switch: whether `variable` is set.
#[cfg(all(feature = "test-support", unix))]
fn test_flag(variable: &str) -> bool {
    std::env::var_os(variable).is_some()
}

#[cfg(not(all(feature = "test-support", unix)))]
fn test_flag(_variable: &str) -> bool {
    false
}

/// Test-support hold point: bind the socket, announce it, and wait for the
/// test to connect. Once per path, like the semantic cutoff hook.
#[cfg(all(feature = "test-support", unix))]
pub(super) fn test_hook(variable: &str) {
    use std::os::unix::net::UnixListener;
    let Some(path) = std::env::var_os(variable) else {
        return;
    };
    let path = PathBuf::from(path);
    if path.exists() {
        return;
    }
    let Ok(listener) = UnixListener::bind(&path) else {
        return;
    };
    let _ = fs::write(path.with_extension("ready"), []);
    let _ = listener.accept();
}

#[cfg(not(all(feature = "test-support", unix)))]
pub(super) fn test_hook(_variable: &str) {}

/// Recover producer state of this checkout: runs left by another daemon and
/// pickup directories no request names. Best effort; a failure leaves the
/// state for the next sweep. `keep_pickups` protects pickup directories while
/// this daemon may be importing one (a sweep before a run).
pub fn sweep_state(store: &Store, keep_pickups: bool) -> Option<SweepReport> {
    let (roots, identity) = store.state_topology();
    let state = StateDir::existing(roots, identity).ok()??;
    let mut keep = store.pending_generation_dirs().ok()?;
    if keep_pickups && let Ok(entries) = fs::read_dir(state.path().join("pickups")) {
        keep.extend(entries.flatten().map(|entry| entry.path()));
    }
    state.sweep(&DaemonIdentity::current(), &keep).ok()
}

struct Run<'a> {
    ctx: &'a RunContext<'a>,
    prepared: &'a Prepared,
    /// The declared environment of the run's plan request, which the approval template binds.
    environment: &'a super::detect::Environment,
    active: &'a Arc<ActiveRun>,
    dir: PathBuf,
    recorder: Recorder<'a>,
    /// The revision's nested Cargo workspace roots, for a producer that analyses them (#1636).
    nested: Option<super::nested::Plan>,
    /// Each nested root's build scripts its last resident session ran without recording their
    /// output, by root directory (#1651).
    nested_build_scripts: std::collections::BTreeMap<String, resident_use::BuildScriptScan>,
    /// What the run's expansion sidecars may still take, all parts together (#1690 B2): each
    /// part is charged before it is kept.
    expansions: crate::expansions::Budget,
    /// Why this run publishes its batch command's output although it was to use the resident
    /// rust-analyzer server (#1840).
    resident_fallback: Option<ResidentFallback>,
    /// The note and cause of the failed nested-only probe of the root's server (#1840).
    probe_failure: Option<(String, ResidentFallback)>,
}

/// What a producer phase handed to batch writing.
struct Produced {
    /// The batch command's process diagnostics; `None` for a resident use.
    diagnostics: Option<Diagnostics>,
    /// The artifact is frozen into a snapshot only Trellis writes (#624).
    frozen: bool,
    /// The artifact came from this resident driver: its entry joins `generation.runtime`.
    driver: Option<resident_use::Driver>,
    delta: Option<batch::DeltaSpec>,
    /// The nested roots' output, appended to the artifact (#1636).
    nested: Option<nested_run::NestedOutput>,
    /// The producer's own artifact's validated sidecar, when a resident protocol-2 use handed
    /// one off (#1690 B1a): the only proof that its entries are `resident`.
    expansions: Option<crate::expansions::ValidatedSidecar>,
}

/// How a resident attempt ended.
enum Used {
    /// The use produced an artifact. The lease is held until the batch is published: the server
    /// is kept only when what it emitted actually published.
    Produced(Box<(Produced, ResidentLease)>),
    /// The producer may not keep a server: the run is an ordinary batch run, with no note.
    NotRetained,
    /// The run falls back to the batch command (#1417 ruling 7), with this note and the cause
    /// its batch records (#1840).
    Fallback(String, ResidentFallback),
    /// The run itself failed while it held the server, for this typed error.
    Error(anyhow::Error),
    /// The resident build failed, for this typed error, with what the build printed last
    /// (#1547; #1528's failure summary).
    Failed(anyhow::Error, Box<Diagnostics>),
    Cancelled,
    /// A native driver's inputs changed: the server was stopped, and the run starts another.
    Restart,
}

/// How the leased part of a use ended.
enum Driven {
    Produced(Box<Produced>),
    /// The run was cancelled mid-use; `kept` when the server acknowledged the cancel in time.
    Cancelled {
        kept: bool,
    },
    /// A native driver's server loaded inputs this revision changed, or the driver asked for a
    /// new server (`reload`; #1419 Q7, #1508).
    InputsChanged,
    /// The run fails with this typed error, and the server, whose `worktree.json` now records no
    /// emission, is kept: scip-java's build failed, or the checkout changed while it built
    /// (#1547). Its next use is a full emission on the warm daemon.
    Kept(anyhow::Error, Option<Box<Diagnostics>>),
}

/// Where a resident use stages its artifact before it becomes the run's `out/`.
const RESIDENT_STAGING: &str = "out.resident";

/// Test-support fault in the resident handoff: an untyped failure, so the run falls back.
fn resident_fault(variable: &str) -> Result<()> {
    ensure!(!test_flag(variable), "resident: injected {variable}");
    Ok(())
}

/// Typed errors of the run's own state that end a resident use without blaming the server.
const RUN_ERRORS: [&str; 6] = [
    "stale_basis",
    "storage_busy",
    "index_not_ready",
    "rebuild_in_progress",
    "capture_unavailable",
    ROOT_CHANGED,
];

/// How one exchange with a leased server ended.
enum Exchanged {
    /// The server's reply; `Reply::Cancelled` when it acknowledged an in-band cancel.
    Done(Reply),
    /// The run was cancelled and the server stopped to end the use.
    Cancelled,
    /// The run was cancelled before the request was sent.
    NotSent,
}

/// The in-memory copy of `run.json`, written whole at every transition.
pub(super) struct Recorder<'a> {
    pub(super) state: &'a StateDir,
    pub(super) record: RunRecord,
    /// The automatic run's token: whatever `resident` note a write put on disk, it has too, so
    /// the scheduler and a restarted one agree (#2001).
    pub(super) token: Option<SupersedeToken>,
}

impl Recorder<'_> {
    pub(super) fn update(&mut self, change: impl FnOnce(&mut RunRecord)) -> Result<()> {
        change(&mut self.record);
        self.state.write_run_record(&self.record)?;
        if let (Some(token), Some(note)) = (&self.token, &self.record.resident) {
            token.note_resident(note);
        }
        Ok(())
    }
}

impl Run<'_> {
    fn cancel_finish(&self, diagnostics: Option<&Diagnostics>) -> Finish {
        let reason = self.active.control().reason;
        let finish = match reason {
            Some(CancelReason::RootChanged) => Finish::failed("root_changed", ROOT_CHANGED),
            Some(reason @ (CancelReason::Superseded | CancelReason::Preempted)) => Finish {
                state: RunState::Cancelled,
                outcome: "cancelled",
                error_code: Some(
                    match reason {
                        CancelReason::Superseded => "cancelled: superseded",
                        _ => "cancelled: preempted",
                    }
                    .to_owned(),
                ),
                import: None,
                diagnostics: None,
                coverage: None,
            },
            _ => Finish {
                state: RunState::Cancelled,
                outcome: "cancelled",
                error_code: Some("cancelled".to_owned()),
                import: None,
                diagnostics: None,
                coverage: None,
            },
        };
        match diagnostics {
            Some(diagnostics) => finish.with(diagnostics),
            None => finish,
        }
    }

    fn cancelled(&self) -> bool {
        self.active.cancel.load(Ordering::SeqCst)
    }

    fn finish_from_error(
        &self,
        error: &anyhow::Error,
        diagnostics: Option<&Diagnostics>,
    ) -> Finish {
        if self.cancelled() {
            return self.cancel_finish(diagnostics);
        }
        let (class, line) = typed_code(error);
        let finish = match class.as_str() {
            "producer_output_invalid" | "producer_output_missing" => {
                let outcome = if class == "producer_output_missing" {
                    "producer_output_missing"
                } else {
                    "producer_output_invalid"
                };
                Finish::failed(outcome, line)
            }
            "limit_exceeded" => Finish::failed("limit_exceeded", line),
            "stale_basis" => Finish::failed("stale_basis", line),
            // A resident scip-java build that failed (#1547): `build_failed` or
            // `build_tool_busy`.
            "producer_failed" => Finish::failed("producer_failed", line),
            ROOT_CHANGED => Finish::failed("root_changed", line),
            // The typed operation codes of the checkout's own state and queue.
            "capture_unavailable"
            | "index_not_ready"
            | "storage_busy"
            | "rebuild_in_progress"
            | "producer_state_corrupt"
            | PLAN_CHANGED
            | "invalid_request" => Finish::failed("producer_failed", line),
            _ => {
                use std::io::Write;
                let _ = writeln!(std::io::stderr(), "producer run failed: {error:#}");
                Finish::failed("producer_failed", "producer_failed: run setup")
            }
        };
        match diagnostics {
            Some(diagnostics) => finish.with(diagnostics),
            None => finish,
        }
    }

    fn transition(&mut self, phase: RunState) -> Result<bool> {
        {
            let mut control = self.active.control();
            if self.active.cancel.load(Ordering::SeqCst) {
                return Ok(false);
            }
            control.phase = phase;
        }
        self.recorder.update(|record| record.state = phase)?;
        Ok(true)
    }

    /// Admits the frozen batch in full, as the import will: the descriptor, every source and
    /// coverage page (a validated disposition for every requested document), the snapshot's
    /// digest, its full decode and the closure that every covered document was decoded. The
    /// stage is discarded; nothing is published.
    fn preflight(&self, written: &batch::WrittenBatch) -> Result<()> {
        test_hook("TRELLIS_TEST_PRODUCER_PREFLIGHT_SOCKET");
        let store = self.ctx.store;
        let input = StageInput::generated(
            Path::new(store.workspace_root()),
            GenerationOrigin::TrellisRun,
            &self.active.run_id,
            &self.dir,
        )?;
        let limits = store
            .batch_limits()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        stage_batch(
            store,
            &input,
            StageOwner {
                request_id: &self.active.run_id,
                incarnation: "preflight",
            },
            &written.descriptor,
            &written.descriptor_sha256,
            &limits,
            &mut BatchCounters::default(),
            &self.active.cancel,
        )
        .map(drop)
    }

    /// A snapshot that fails its preflight is the producer's output, refused with the code
    /// the import would have reported.
    fn preflight_finish(&self, error: &anyhow::Error, diagnostics: &Diagnostics) -> Finish {
        use crate::scip_raw::ScipCaptureError;
        let finish = match error.downcast_ref::<ScipCaptureError>() {
            _ if self.cancelled() => return self.cancel_finish(Some(diagnostics)),
            Some(ScipCaptureError::LimitExceeded(detail)) => {
                Finish::failed("limit_exceeded", format!("limit_exceeded: {detail}"))
            }
            Some(ScipCaptureError::InvalidArtifact(detail)) => Finish::failed(
                "producer_output_invalid",
                format!("invalid_artifact: {detail}"),
            ),
            Some(ScipCaptureError::InvalidAdmission(detail)) => Finish::failed(
                "producer_output_invalid",
                format!("invalid_request: {detail}"),
            ),
            // Claim proofs the artifact's decoded facts could not establish.
            Some(
                failure @ (ScipCaptureError::MissingProof
                | ScipCaptureError::NonUniqueProof
                | ScipCaptureError::DigestCollision),
            ) => Finish::failed(
                "producer_output_invalid",
                format!("invalid_artifact: {}", failure.detail()),
            ),
            _ => return self.finish_from_error(error, Some(diagnostics)),
        };
        finish.with(diagnostics)
    }

    fn execute(&mut self) -> Result<Finish> {
        let store = self.ctx.store;
        let prepared = self.prepared;
        let row = prepared.row;
        let run_id = self.active.run_id.clone();
        let revision = self.active.source_revision.clone();
        let dir_text = self
            .dir
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid_request: non-UTF8 run directory"))?
            .to_owned();
        let rules = &prepared.rules;

        if self.cancelled() {
            return Ok(self.cancel_finish(None));
        }
        // Batch and resident TypeScript commands both use this resolution's Node.
        if let Some(node) = &prepared.resolution.node {
            let unsupported = exec::unsupported_typescript_node(&node.path);
            if self.cancelled() {
                return Ok(self.cancel_finish(None));
            }
            if let Some(message) = unsupported {
                return Ok(Finish::failed(
                    "producer_failed",
                    format!("producer_failed: {message}"),
                ));
            }
        }
        if let Err(error) = self.plan_nested() {
            return Ok(self.finish_from_error(&error, None));
        }
        // An automatic run of a producer with a resident row uses its server when the
        // configuration keeps one (#1420, #1417), and falls back to the batch command when the
        // server refuses or a use fails (owner ruling 7).
        if let Some(owner) = self.ctx.resident
            && self.active.origin == RunOrigin::Auto
            && resident::has_resident_row(row.target)
        {
            let driver = if resident_use::java_row(row.target) {
                resident_use::java_driver(
                    &prepared.pin,
                    &prepared.settings,
                    Path::new(store.workspace_root()),
                )
            } else {
                resident_use::driver(&row, &prepared.pin)
            };
            let note = if let Some(note) = resident_use::unserved(&row, &prepared.settings) {
                Some(note.to_owned())
            } else if let Err(note) = driver {
                // A producer without a qualified native driver keeps its batch command (#1419,
                // #1508).
                if owner.retains(row.target.name()) {
                    self.fell_back(ResidentFallback::NoDriver);
                }
                Some(note.to_owned())
            } else if let Ok(driver) = driver {
                // A nested-only step leaves the root workspace's server alone (#1636).
                match self.nested_only(owner, &driver) {
                    Ok(Some(produced)) => return self.publish(produced),
                    Ok(None) => {}
                    Err(error) => return Ok(self.finish_from_error(&error, None)),
                }
                match self.use_resident(owner, &driver) {
                    Used::Produced(used) => {
                        let (mut produced, lease) = *used;
                        if let Err(error) =
                            self.attach_nested(&mut produced, Some((owner, &driver)))
                        {
                            let line = typed_code(&error).1;
                            self.settle_lease(lease, &Err(anyhow::anyhow!("{line}")));
                            return Ok(self.finish_from_error(&error, None));
                        }
                        let published = self.publish(produced);
                        self.settle_lease(lease, &published);
                        return published;
                    }
                    Used::Cancelled => return Ok(self.cancel_finish(None)),
                    Used::Error(error) => return Ok(self.finish_from_error(&error, None)),
                    Used::Failed(error, diagnostics) => {
                        return Ok(self.finish_from_error(&error, Some(&diagnostics)));
                    }
                    Used::NotRetained => None,
                    Used::Fallback(note, cause) => {
                        self.fell_back(cause);
                        Some(note)
                    }
                    // `use_resident` restarts at most once and reports what came of it.
                    Used::Restart => None,
                }
            } else {
                None
            };
            if let Some(note) = note {
                self.recorder
                    .update(|record| record.resident = Some(note))?;
            }
            if self.cancelled() {
                return Ok(self.cancel_finish(None));
            }
        }
        // A run in the checkout (#1528) binds the captured tree instead of writing a worktree
        // from it, and the checkout must still hold that tree before the producer starts.
        let in_checkout = profiles::runs_in_checkout(&row);
        let workspace = PathBuf::from(store.workspace_root());
        let baseline = store.index_baseline()?;
        let mut selected_packages = prepared.package_projects.clone();
        let mut repeat_reason = None;
        let mut producer_time = Duration::ZERO;
        let (diagnostics, binding, group_status, exit) = loop {
            let command = profiles::package_command(
                profiles::command(
                    &row,
                    &prepared.resolution,
                    &prepared.declared,
                    self.ctx.stub,
                    &prepared.pin,
                    rules,
                    &dir_text,
                    prepared.limits.memory_mib,
                ),
                &dir_text,
                selected_packages.as_ref(),
            );
            let prepared_tree = store.with_native_reader(baseline, |reader| {
                ensure!(reader.header()?.revision.id == revision, HEAD_CHANGED);
                if in_checkout {
                    worktree::Binding::capture(reader, &self.active.cancel).map(Some)
                } else {
                    worktree::materialize(reader, rules, &self.dir, &self.active.cancel)?;
                    if let Some(packages) = &selected_packages {
                        packages.materialize(&self.dir, &self.active.cancel)?;
                    }
                    Ok(None)
                }
            });
            let binding = match prepared_tree {
                Ok(binding) => binding,
                Err(error) => return Ok(self.finish_from_error(&error, None)),
            };
            if let Some(binding) = &binding
                && let Some(finish) = self.check_binding(binding, &workspace, STALE_BEFORE, None)
            {
                return Ok(finish);
            }
            for name in ["home", "tmp", "out", "logs"] {
                private_dir(&self.dir.join(name))?;
            }
            // The Trellis-owned build tool homes a trusted scip-java run shares (#1510).
            for dir in profiles::created_caches(&row, &prepared.declared) {
                if let Err(error) = fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)
                {
                    let error =
                        anyhow::Error::new(error).context(format!("create {}", dir.display()));
                    return Ok(self.finish_from_error(&error, None));
                }
            }
            if !command.bin_links.is_empty() {
                worktree::write_bin_links(&self.dir, &command.bin_links)?;
            }
            // The build data an earlier run kept, as this run's `target/` (#1414). Any fault
            // leaves the run cold: a failed take creates no `target/`, and the producer never
            // starts on one that a failed take may have left.
            let build_data = plan::build_data_key(prepared);
            if let Some(key) = &build_data
                && let Err(error) = self.recorder.state.take_build_data(
                    row.target.name(),
                    key,
                    &self.dir.join("target"),
                    &build_data_fault,
                )
            {
                let _ = writeln_stderr(&format!("producer build data not reused: {error:#}"));
                let target = self.dir.join("target");
                if fs::symlink_metadata(&target).is_ok()
                    && let Err(error) = fs::remove_dir_all(&target)
                {
                    return Ok(self.finish_from_error(
                        &anyhow::Error::new(error).context("remove an uncertain build-data target"),
                        None,
                    ));
                }
            }

            // The launcher the plan approved must still be the one that would run (#1528).
            if let Err(error) = plan::recheck_launcher(
                &prepared.settings,
                &prepared.resolution,
                &prepared.declared,
                &workspace,
            ) {
                return Ok(self.finish_from_error(&error, None));
            }
            if !self.transition(RunState::Running)? {
                return Ok(self.cancel_finish(None));
            }
            let spec = ProducerSpec {
                argv: command.argv.iter().map(OsString::from).collect(),
                cwd: if in_checkout {
                    workspace.clone()
                } else {
                    self.dir.join("worktree")
                },
                env: command.env.clone(),
                artifact: self.dir.join(ARTIFACT_PATH),
                log_dir: Some(self.dir.join("logs")),
                priority: priority_of(self.active.origin),
            };
            let mut limits = plan::effective_limits(prepared.limits);
            limits.timeout = limits.timeout.saturating_sub(producer_time);
            if limits.timeout.is_zero() {
                let _ = self.recorder.state.end_producer_phase(&run_id);
                return Ok(Finish::failed("timed_out", "timed_out"));
            }
            let attempt_started = Instant::now();
            let outcome = {
                let active = self.active;
                let recorder = &mut self.recorder;
                let mut on_spawn = |process: &ProcessIdentity| {
                    active.control().process = Some(*process);
                    let _ = recorder.update(|record| record.process = Some(*process));
                    test_hook("TRELLIS_TEST_PRODUCER_SPAWNED_SOCKET");
                };
                let mut hooks = Hooks {
                    spawned: Some(&mut on_spawn),
                    ..Hooks::default()
                };
                exec::spawn_producer(&spec, &limits, &active.cancel, &mut hooks)
            };
            producer_time += attempt_started.elapsed();
            let started = self.active.control().process.take().is_some();
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(error) => {
                    // A started producer whose leader could no longer be observed was not signalled.
                    if started {
                        self.active.control().group_status = Some(GroupStatus::Unknown);
                        let _ = self
                            .recorder
                            .update(|record| record.group_status = Some(GroupStatus::Unknown));
                    }
                    let _ = writeln_stderr(&format!("producer did not start: {error:#}"));
                    return Ok(Finish::failed("producer_failed", "producer_failed"));
                }
            };
            let mut diagnostics = outcome.diagnostics;
            if test_flag("TRELLIS_TEST_PRODUCER_GROUP_UNKNOWN") {
                diagnostics.group_status = GroupStatus::Unknown;
            }
            if test_flag("TRELLIS_TEST_PRODUCER_GROUP_EMPTY") {
                diagnostics.group_status = GroupStatus::Empty;
            }
            let group_status = diagnostics.group_status;
            self.active.control().group_status = Some(group_status);
            let _ = self
                .recorder
                .update(|record| record.group_status = Some(group_status));
            // Build data is kept for the next run when no process of the producer's group is left
            // to write to it, and the producer either exited 0 or was cancelled (#1414, #1445):
            // Cargo rebuilds what an interrupted build left unfinished. A failure, a timeout or a
            // limit discards it. Whatever happens to the run afterwards, only the stage, its syncs
            // and the commit make it reusable.
            let ended_cleanly = match outcome.ending {
                Ending::Cancelled => true,
                Ending::Exited => diagnostics.exit.code == Some(0),
                Ending::TimedOut | Ending::LimitExceeded(_) => false,
            };
            if let Some(key) = &build_data
                && ended_cleanly
                && group_status == GroupStatus::Empty
            {
                match self.recorder.state.stage_build_data(
                    row.target.name(),
                    key,
                    &self.dir.join("target"),
                    BUILD_DATA_MAX_BYTES,
                    &build_data_fault,
                ) {
                    Ok(BuildDataStage::Staged(mut staged)) => {
                        test_hook("TRELLIS_TEST_PRODUCER_BUILD_DATA_KEEP_SOCKET");
                        if let Err(error) = staged.commit(&build_data_fault) {
                            let _ =
                                writeln_stderr(&format!("producer build data not kept: {error:#}"));
                        }
                        // A stage that did not commit is discarded here.
                        drop(staged);
                    }
                    Ok(BuildDataStage::Absent | BuildDataStage::TooLarge) => {}
                    Err(error) => {
                        let _ = writeln_stderr(&format!("producer build data not kept: {error:#}"));
                    }
                }
            }
            // One owner selects the retained effort before cleanup or import. Only a successful
            // complete v2 report can request a no-link repeat; a fatal or partial invocation
            // cannot turn its prefix into either a successful import or a second invocation.
            if matches!(outcome.ending, Ending::Exited)
                && diagnostics.exit.code == Some(0)
                && let Some(packages) = selected_packages.as_ref().filter(|p| p.active_links())
            {
                let report = match packages.read_link_report(&self.dir.join("out")) {
                    Ok(report) => report,
                    Err(error) => {
                        let _ = self.recorder.state.end_producer_phase(&run_id);
                        return Ok(self.finish_from_error(&error, Some(&diagnostics)));
                    }
                };
                let reason = match report.links.rejected {
                    Some(super::package_projects::v2::Rejection::Identity) => Some("identity"),
                    Some(super::package_projects::v2::Rejection::Limit) => Some("limit"),
                    None if !self.linked_capture_proves(&report.links.relied_on) => {
                        Some("reliedOn")
                    }
                    None => None,
                };
                if let Some(reason) = reason {
                    ensure!(
                        repeat_reason.is_none(),
                        "producer_output_invalid: repeated linked effort"
                    );
                    if group_status != GroupStatus::Empty {
                        let _ = self.recorder.state.end_producer_phase(&run_id);
                        return Ok(Finish::failed(
                            "producer_failed",
                            "producer_failed: link repeat requires an empty process group",
                        )
                        .with(&diagnostics));
                    }
                    if self.cancelled() {
                        let _ = self.recorder.state.end_producer_phase(&run_id);
                        return Ok(self.cancel_finish(Some(&diagnostics)));
                    }
                    let ordinary = packages.without_links()?;
                    let summary = ordinary.summary_with_repeat(None, Some(reason));
                    self.recorder
                        .update(|record| record.package_projects = Some(summary))?;
                    // The next loop rematerializes from the same bound revision and frozen
                    // package plan. No overlay, reads, counters, report or artifact survives.
                    for name in ["worktree", "producer-config", "out", "home", "tmp", "logs"] {
                        let path = self.dir.join(name);
                        match fs::remove_dir_all(&path) {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(error) => return Err(error.into()),
                        }
                    }
                    selected_packages = Some(ordinary);
                    repeat_reason = Some(reason);
                    continue;
                }
                self.recorder.record.package_projects = Some(packages.linked_summary(&report));
            }
            // The producer phase is over, so what only it needed goes now. The log tails are in
            // the diagnostics.
            let _ = self.recorder.state.end_producer_phase(&run_id);
            test_hook("TRELLIS_TEST_PRODUCER_EXITED_SOCKET");
            match outcome.ending {
                Ending::Cancelled => return Ok(self.cancel_finish(Some(&diagnostics))),
                Ending::TimedOut => {
                    return Ok(Finish::failed("timed_out", "timed_out").with(&diagnostics));
                }
                Ending::LimitExceeded(kind) => {
                    return Ok(Finish::failed(
                        "limit_exceeded",
                        format!("limit_exceeded: {}", kind.reason()),
                    )
                    .with(&diagnostics));
                }
                Ending::Exited => {}
            }
            let exit = diagnostics.exit.code;
            let packages = selected_packages
                .as_ref()
                .filter(|packages| packages.uses_wrapper());
            // Only a normal exit 1 can describe a completed empty wrapper run. Its bounded,
            // failure-specific report updates diagnostics, never admission or the failure code.
            if exit == Some(1)
                && let Some(packages) = packages
            {
                let output = self.dir.join("out");
                let summary = if packages.active_links() {
                    packages
                        .read_empty_link_failure_report(&output)
                        .ok()
                        .map(|report| packages.linked_summary(&report))
                } else {
                    packages
                        .read_empty_failure_report(&output)
                        .ok()
                        .map(|report| packages.summary_with_repeat(Some(&report), repeat_reason))
                };
                if let Some(summary) = summary {
                    self.recorder
                        .update(|record| record.package_projects = Some(summary))?;
                }
            }
            // A package wrapper is never a permissive stock run: even a document-bearing
            // partial artifact is unusable after a failure or without the final complete report.
            if !exit.is_some_and(|code| profiles::exit_writes_index(&row, code))
                || (packages.is_some() && exit != Some(0))
            {
                let code = if failure::node_heap_exhausted(&self.active.producer, &diagnostics) {
                    format!("producer_failed: {}", failure::NODE_HEAP_EXHAUSTED)
                } else if failure::build_tool_busy(&self.active.producer, &diagnostics) {
                    format!("producer_failed: {}", failure::BUILD_TOOL_BUSY)
                } else {
                    "producer_failed".to_owned()
                };
                return Ok(Finish::failed("producer_failed", code).with(&diagnostics));
            }
            if let Some(packages) = packages.filter(|p| !p.active_links()) {
                let report = match packages.read_report(&self.dir.join("out")) {
                    Ok(report) => report,
                    Err(error) => {
                        return Ok(Finish::failed(
                            "producer_output_invalid",
                            format!("producer_output_invalid: package report: {error}"),
                        )
                        .with(&diagnostics));
                    }
                };
                self.recorder.record.package_projects =
                    Some(packages.summary_with_repeat(Some(&report), repeat_reason));
            }
            break (diagnostics, binding, group_status, exit);
        };
        let packages = selected_packages.as_ref().filter(|p| p.uses_wrapper());
        let artifact = self.dir.join(ARTIFACT_PATH);
        let artifact_present = fs::symlink_metadata(&artifact).is_ok_and(|meta| meta.is_file());
        // A non-zero exit that writes an index (Pyrefly's type errors, #1506) is a success
        // only with an index that names a document; an error of the producer's own with the
        // same exit leaves none, or only the index's metadata.
        if exit != Some(0) && !(artifact_present && batch::names_a_document(&artifact)) {
            return Ok(Finish::failed("producer_failed", "producer_failed").with(&diagnostics));
        }
        if !artifact_present {
            return Ok(
                Finish::failed("producer_output_missing", "producer_output_missing")
                    .with(&diagnostics),
            );
        }
        if packages.is_some() && !batch::names_a_document(&artifact) {
            return Ok(Finish::failed(
                "producer_output_invalid",
                "producer_output_invalid: package artifact has no documents",
            )
            .with(&diagnostics));
        }

        // The checkout must still hold the captured tree after the producer read it (#1528):
        // an edit during the run would bind the artifact to the wrong revision.
        if let Some(binding) = &binding
            && let Some(finish) =
                self.check_binding(binding, &workspace, STALE_DURING, Some(&diagnostics))
        {
            return Ok(finish);
        }

        // A group not proven empty may still hold a producer process that rewrites
        // `out/index.scip`: the batch then names a snapshot only Trellis writes, admitted in
        // full before the queue accepts it (owner ruling 2026-11-02, #624).
        let frozen = group_status != GroupStatus::Empty;
        // No producer's batch command emits deltas (#1416); the test-support stand-in can ask
        // for one.
        #[cfg(feature = "test-support")]
        let delta = if self.active.full || row.target != profiles::Target::Stub {
            None
        } else {
            stub_delta(store, &self.dir, &self.active.producer)
        };
        #[cfg(not(feature = "test-support"))]
        let delta = None;
        let mut produced = Produced {
            diagnostics: Some(diagnostics),
            frozen,
            driver: None,
            delta,
            nested: None,
            expansions: None,
        };
        if let Err(error) = self.attach_nested(&mut produced, None) {
            return Ok(self.finish_from_error(&error, produced.diagnostics.as_ref()));
        }
        self.publish(produced)
    }

    /// A new capture is proof only when its full header matches the frozen native revision.
    /// Failure to admit or match it is an unproved miss, never authority to import links.
    fn linked_capture_proves(
        &self,
        relied_on: &[(String, super::package_projects::v2::PathKind)],
    ) -> bool {
        if relied_on.is_empty() {
            return true;
        }
        let proof = (|| -> Result<bool> {
            let store = self.ctx.store;
            let Some(options) = store.recorded_index_options()? else {
                return Ok(false);
            };
            let capture = crate::capture::Capture::admit(&options, &self.active.cancel, &|_| {})?;
            super::yarn_links::check_relied_on_for_basis(
                &capture,
                Path::new(store.workspace_root()),
                &self.prepared.basis.root_id,
                &self.prepared.basis.source_revision,
                relied_on,
            )
        })();
        proof.unwrap_or(false)
    }

    /// `None` while `workspace` still holds the captured tree `binding`; otherwise the run
    /// ends `stale_basis` with `code` (#1528), and the differing path goes to the daemon's
    /// stderr.
    fn check_binding(
        &self,
        binding: &worktree::Binding,
        workspace: &Path,
        code: &str,
        diagnostics: Option<&Diagnostics>,
    ) -> Option<Finish> {
        match binding.first_difference(workspace, &self.active.cancel) {
            Ok(None) => None,
            Ok(Some(path)) => {
                let _ = writeln_stderr(&format!(
                    "producer run {}: {code} ({path})",
                    self.active.run_id
                ));
                Some(self.finish_from_error(&anyhow::anyhow!("{code}"), diagnostics))
            }
            Err(error) => Some(self.finish_from_error(&error, diagnostics)),
        }
    }

    /// Record why the batch command runs in the resident server's place. Only rust-analyzer's
    /// server records what its batch command does not: the calls macros write (#1690).
    fn fell_back(&mut self, cause: ResidentFallback) {
        self.resident_fallback =
            recorded_fallback(resident_use::native_row(self.prepared.row.target), cause);
    }

    /// The run's resident attempt. A native driver's server is stopped and started again once
    /// when its inputs (manifests, lockfiles, configs, settings) changed since it loaded them, or
    /// when it asks for that (`reload`; #1419 Q7, #1508).
    fn use_resident(&mut self, owner: &ResidentOwner, driver: &resident_use::Driver) -> Used {
        match self.use_resident_once(owner, driver, false) {
            Used::Restart => match self.use_resident_once(owner, driver, true) {
                Used::Restart => Used::Fallback(
                    "resident: failed (inputs changed after a restart)".to_owned(),
                    ResidentFallback::UseFailed,
                ),
                used => used,
            },
            used => used,
        }
    }

    /// One resident attempt: lease the producer's server, bring its worktree to the run's
    /// revision, ask for a delta or a full emission, and move the artifact into the run. Every
    /// failure after the lease fails it, which discards the server; the run then falls back.
    fn use_resident_once(
        &mut self,
        owner: &ResidentOwner,
        driver: &resident_use::Driver,
        restarted: bool,
    ) -> Used {
        let prepared = self.prepared;
        let row = prepared.row;
        let limits = plan::effective_limits(prepared.limits);
        let key_command = match resident_use::command(
            &row,
            &prepared.resolution,
            &prepared.declared,
            self.ctx.stub,
            &prepared.pin,
            &prepared.rules,
            resident_use::SERVER_PLACEHOLDER,
            prepared.limits.memory_mib,
            driver,
        ) {
            Ok(command) => command,
            Err(error) => {
                return Used::Fallback(resident_failed(&error), ResidentFallback::StartFailed);
            }
        };
        let template = plan::template_sha256(prepared, self.environment);
        let trust = match row.trust {
            TrustProfile::Restricted => "restricted",
            TrustProfile::Trusted => "trusted",
        };
        let argv: Vec<OsString> = key_command.argv.iter().map(OsString::from).collect();
        let key = resident::server_key(&template, trust, &argv, &key_command.env);
        let prepare = {
            let store = self.ctx.store.clone();
            let rules = prepared.rules.clone();
            let resolution = prepared.resolution.clone();
            let declared = prepared.declared.clone();
            let stub = self.ctx.stub.cloned();
            let pin = prepared.pin.clone();
            let memory_mib = prepared.limits.memory_mib;
            let revision = self.active.source_revision.clone();
            let cancel = self.active.cancel.clone();
            let driver = driver.clone();
            let build_data = plan::build_data_key(prepared);
            let workspace = PathBuf::from(self.ctx.store.workspace_root());
            Box::new(move |dir: &Path| -> Result<ProducerSpec> {
                resident_use::prepare_dirs(dir, &driver)?;
                // A moved head or a busy store here is the run's own typed error, not a
                // failure of a server that never started (#1417 review).
                let synced = (|| {
                    test_hook("TRELLIS_TEST_PRODUCER_RESIDENT_PREPARE_SOCKET");
                    if test_flag("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PREPARE") {
                        anyhow::bail!(
                            "storage_busy: injected TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PREPARE"
                        );
                    }
                    store.with_native_reader(store.index_baseline()?, |reader| {
                        ensure!(reader.header()?.revision.id == revision, HEAD_CHANGED);
                        // scip-java's server runs in the checkout (#1547, #1528): the checkout
                        // must hold the captured tree, and nothing is written.
                        if driver.is_java() {
                            let binding = worktree::Binding::capture(reader, &cancel)?;
                            if let Some(path) = binding.first_difference(&workspace, &cancel)? {
                                let _ = writeln_stderr(&format!(
                                    "resident server start: {STALE_BEFORE} ({path})"
                                ));
                                anyhow::bail!("{STALE_BEFORE}");
                            }
                            return worktree::sync_checkout(
                                reader,
                                None,
                                row.target.languages(),
                                &revision,
                                &workspace,
                                &cancel,
                            );
                        }
                        worktree::sync_server(
                            reader,
                            &rules,
                            dir,
                            None,
                            row.target.languages(),
                            &revision,
                            &cancel,
                        )
                    })
                })()
                .map_err(|error| {
                    let (class, line) = typed_code(&error);
                    if RUN_ERRORS.contains(&class.as_str()) {
                        anyhow::Error::new(resident::RunStateError(line))
                    } else {
                        error
                    }
                })?;
                resident_use::write_manifest(dir, &synced.manifest)?;
                // The build data a run or a server kept, as this server's `target/` (#1419
                // A5). Any fault leaves the server cold, never on a `target/` a failed take
                // may have left.
                if let Some(key) = &build_data {
                    let target = dir.join("target");
                    let (roots, identity) = store.state_topology();
                    let taken = StateDir::open(roots, identity).and_then(|state| {
                        state.take_build_data(row.target.name(), key, &target, &build_data_fault)
                    });
                    if let Err(error) = taken {
                        let _ =
                            writeln_stderr(&format!("resident build data not reused: {error:#}"));
                        if fs::symlink_metadata(&target).is_ok() {
                            fs::remove_dir_all(&target)
                                .context("remove an uncertain build-data target")?;
                        }
                    }
                }
                let text = dir
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid_request: non-UTF8 server directory"))?;
                let command = resident_use::command(
                    &row,
                    &resolution,
                    &declared,
                    stub.as_ref(),
                    &pin,
                    &rules,
                    text,
                    memory_mib,
                    &driver,
                )?;
                Ok(ProducerSpec {
                    argv: command.argv.iter().map(OsString::from).collect(),
                    cwd: if driver.is_java() {
                        workspace.clone()
                    } else {
                        dir.join("worktree")
                    },
                    env: command.env,
                    artifact: dir.join("out"),
                    log_dir: Some(dir.join("logs")),
                    // Only automatic runs use a server.
                    priority: Priority::Low,
                })
            })
        };
        let request = AcquireRequest {
            producer: row.target.name().to_owned(),
            key,
            memory_bytes: limits.memory_bytes,
            timeout: limits.timeout,
            prepare,
            handshake: resident_use::handshake(driver, prepared.pin.version.clone()),
            build_data: plan::build_data_key(prepared),
            start: true,
            nested: None,
        };
        let mut lease = match owner.acquire_server(request, &self.active.cancel) {
            Ok(lease) => lease,
            Err(Refusal::NotRetained(_)) => return Used::NotRetained,
            // The runtime is closing, and this run ends with it: no `resident` note (#2001).
            Err(refusal @ Refusal::Closed) => {
                self.fell_back(refusal.fallback());
                return Used::NotRetained;
            }
            Err(Refusal::Cancelled) => return Used::Cancelled,
            // The run's own state failed while it prepared a server that never started: its
            // typed error, with no fallback and no failure counted.
            Err(Refusal::RunFailed(line)) => return Used::Error(anyhow::anyhow!(line)),
            // A probe earlier in this run already failed the server: that is why there is none.
            Err(refusal) => {
                let (note, cause) = self
                    .probe_failure
                    .take()
                    .unwrap_or_else(|| (refusal.code(), refusal.fallback()));
                return Used::Fallback(note, cause);
            }
        };
        test_hook("TRELLIS_TEST_PRODUCER_RESIDENT_LEASED_SOCKET");
        if let Err(error) = self.note_build_scripts(&lease) {
            lease.complete();
            return Used::Fallback(resident_failed(&error), ResidentFallback::UseFailed);
        }
        // Until the worktree is touched the server is as it was: a cancel returns it ready.
        match self.transition(RunState::Running) {
            Ok(true) => {}
            Ok(false) => {
                lease.complete();
                return Used::Cancelled;
            }
            Err(error) => {
                lease.complete();
                return Used::Fallback(resident_failed(&error), ResidentFallback::UseFailed);
            }
        }
        match self.drive(&mut lease, driver, restarted) {
            Ok(Driven::Produced(produced)) => {
                test_hook("TRELLIS_TEST_PRODUCER_RESIDENT_USED_SOCKET");
                Used::Produced(Box::new((*produced, lease)))
            }
            // Cancelled mid-use: the server is stopped, and that stop is not a failure (#1420),
            // unless it acknowledged an in-band cancel in time (#1419 A2).
            Ok(Driven::Cancelled { kept }) => {
                if kept {
                    lease.complete();
                } else {
                    lease.discard("stopped: use cancelled");
                }
                Used::Cancelled
            }
            Ok(Driven::InputsChanged) => {
                lease.discard("stopped: inputs changed");
                Used::Restart
            }
            Ok(Driven::Kept(error, diagnostics)) => {
                lease.complete();
                match diagnostics {
                    Some(diagnostics) => Used::Failed(error, diagnostics),
                    None => Used::Error(error),
                }
            }
            Err(error) => {
                if self.cancelled() {
                    lease.discard("stopped: use cancelled");
                    return Used::Cancelled;
                }
                // The run's own state, not the server, failed: a moved head or a busy store. The
                // worktree may be half synced, so the server goes, but not as a failure.
                let class = typed_code(&error).0;
                if RUN_ERRORS.contains(&class.as_str()) {
                    lease.discard(&format!("stopped: run failed ({class})"));
                    return Used::Error(error);
                }
                let (note, cause) = use_failed(lease.breach(), &error);
                lease.fail(&note);
                // The batch command needs a fresh `out/`.
                if let Err(cleanup) = self.discard_handoff() {
                    return Used::Error(cleanup);
                }
                Used::Fallback(note, cause)
            }
        }
    }

    /// Return the server once its batch published, or discard it, not as a failure: a cancel
    /// (a supersession, say) or a typed failure at the publish boundary, such as a moved head or
    /// a busy store, leaves it with state for a basis that never published.
    fn settle_lease(&self, lease: ResidentLease, published: &Result<Finish>) {
        match published {
            Ok(finish) if finish.state == RunState::Done => lease.complete(),
            _ if self.cancelled() => lease.discard("stopped: use cancelled"),
            Ok(finish) => {
                let code = finish.error_code.as_deref().unwrap_or(finish.outcome);
                let class = code.split(':').next().unwrap_or(code);
                lease.discard(&format!("stopped: run failed ({class})"));
            }
            Err(error) => {
                lease.discard(&format!("stopped: run failed ({})", typed_code(error).0));
            }
        }
    }

    /// Remove what a failed artifact handoff left in the run directory, so the batch command
    /// starts from a fresh `out/`.
    fn discard_handoff(&self) -> Result<()> {
        for name in [RESIDENT_STAGING, "out"] {
            let path = self.dir.join(name);
            if fs::symlink_metadata(&path).is_ok() {
                fs::remove_dir_all(&path).with_context(|| {
                    format!("producer_failed: resident handoff cleanup of {name}")
                })?;
            }
        }
        Ok(())
    }

    /// Record the build scripts the leased server ran without recording their output (#1651).
    /// Such a script makes its whole package a build input, so an edit anywhere in the package
    /// restarts the server; the record says why.
    fn note_build_scripts(&mut self, lease: &ResidentLease) -> Result<()> {
        if !profiles::keeps_build_data(&self.prepared.row) {
            return Ok(());
        }
        let (roots, identity) = self.ctx.store.state_topology();
        let server = StateDir::open(roots, identity)?
            .resident_dir(self.prepared.row.target.name(), lease.server_id())?;
        // A restarted server replaces the stopped one's note.
        let (missing, scan) =
            resident_use::build_scripts_without_output(&server.join("target")).fields();
        let record = &self.recorder.record;
        if record.build_scripts_without_output == missing && record.build_scripts_scan == scan {
            return Ok(());
        }
        self.recorder.update(|record| {
            record.build_scripts_without_output = missing;
            record.build_scripts_scan = scan;
        })
    }

    /// The leased part of a use.
    fn drive(
        &mut self,
        lease: &mut ResidentLease,
        driver: &resident_use::Driver,
        restarted: bool,
    ) -> Result<Driven> {
        let store = self.ctx.store;
        let prepared = self.prepared;
        let row = prepared.row;
        let revision = self.active.source_revision.clone();
        let (roots, identity) = store.state_topology();
        let server =
            StateDir::open(roots, identity)?.resident_dir(row.target.name(), lease.server_id())?;
        let previous = resident_use::read_manifest(&server)?
            .ok_or_else(|| anyhow::anyhow!("producer_state_corrupt: no worktree.json"))?;
        let languages = row.target.languages();
        if test_flag("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_SYNC") {
            anyhow::bail!("stale_basis: injected TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_SYNC");
        }
        // scip-java's server runs in the checkout (#1547): each use binds the captured tree, as
        // a trusted scip-java run does (#1528), and reads the build output directories its
        // re-emitted documents may name.
        let in_checkout = driver.is_java();
        let workspace = PathBuf::from(store.workspace_root());
        let mut binding = None;
        let mut output_dirs = Vec::new();
        let synced = if previous.revision == revision && !in_checkout {
            worktree::Synced {
                manifest: previous.clone(),
                ..worktree::Synced::default()
            }
        } else {
            let synced = store.with_native_reader(store.index_baseline()?, |reader| {
                ensure!(reader.header()?.revision.id == revision, HEAD_CHANGED);
                if in_checkout {
                    let bound = worktree::Binding::capture(reader, &self.active.cancel)?;
                    if let Some(path) = bound.first_difference(&workspace, &self.active.cancel)? {
                        let _ = writeln_stderr(&format!(
                            "producer run {}: {STALE_BEFORE} ({path})",
                            self.active.run_id
                        ));
                        anyhow::bail!("{STALE_BEFORE}");
                    }
                    binding = Some(bound);
                    output_dirs =
                        batch::build_output_dirs(&worktree::RetainedInputs::read(reader)?);
                    return worktree::sync_checkout(
                        reader,
                        Some(&previous),
                        languages,
                        &revision,
                        &workspace,
                        &self.active.cancel,
                    );
                }
                worktree::sync_server(
                    reader,
                    &prepared.rules,
                    &server,
                    Some(&previous),
                    languages,
                    &revision,
                    &self.active.cancel,
                )
            });
            match synced {
                Ok(synced) => synced,
                // Nothing reached scip-java's server, which the checkout's own state never
                // touches: it stays as `worktree.json` records it, warm (#1547).
                Err(error)
                    if in_checkout && RUN_ERRORS.contains(&typed_code(&error).0.as_str()) =>
                {
                    return Ok(Driven::Kept(error, None));
                }
                Err(error) => return Err(error),
            }
        };
        // The nested roots' documents and inputs belong to their own analyses (#1636): the root
        // workspace's driver gets their documents among `others`, where only an input of its own
        // build scripts asks for a reload, and their inputs never restart it. A root that a `path`
        // entry outside it names may be loaded by this driver too: its documents and inputs stay
        // the driver's own.
        let mut synced = synced;
        if let Some(plan) = self.nested.as_ref().filter(|plan| !plan.roots.is_empty()) {
            for list in [&mut synced.changed, &mut synced.added, &mut synced.deleted] {
                let (moved, kept): (Vec<String>, Vec<String>) = std::mem::take(list)
                    .into_iter()
                    .partition(|path| plan.hidden_from_root(path));
                *list = kept;
                synced.others.extend(moved);
            }
            synced.others.sort();
            let outside = |inputs: &std::collections::BTreeMap<String, String>| {
                inputs
                    .iter()
                    .filter(|(path, _)| {
                        !path
                            .strip_prefix("worktree/")
                            .is_some_and(|path| plan.hidden_from_root(path))
                    })
                    .map(|(path, sha)| (path.clone(), sha.clone()))
                    .collect::<Vec<_>>()
            };
            synced.inputs_changed = synced.inputs_changed
                && outside(&previous.inputs) != outside(&synced.manifest.inputs);
        }
        // A native driver loaded the old manifests, lockfiles, configs and settings: a new
        // server loads these (#1419 Q7, #1508). scip-java's Gradle daemon was started for the
        // old build logic, and its package table read the old dependencies: a new server runs a
        // full build (#1547).
        if (driver.is_native() || in_checkout) && synced.inputs_changed {
            return Ok(Driven::InputsChanged);
        }
        // The build launcher the plan approved must still be the one that runs (#1528).
        if in_checkout
            && let Err(error) = plan::recheck_launcher(
                &prepared.settings,
                &prepared.resolution,
                &prepared.declared,
                &workspace,
            )
        {
            return Ok(Driven::Kept(error, None));
        }
        // The driver's revision is the worktree's after every completed use.
        let emitted = previous
            .emitted
            .as_deref()
            .filter(|emitted| *emitted == previous.revision);
        // A native driver is only used when its pin qualifies it, for the pinned engine (#1419,
        // #1508), as is scip-java's (#1547); scip-typescript's names its qualified TypeScript,
        // and without one for this target its driver emits in full only (#1575).
        let qualified = if driver.is_native() || in_checkout {
            Some(prepared.pin.version.clone())
        } else {
            resident_use::delta_engine_on(&prepared.pin, crate::producer_pin::BUILD_TARGET)
        };
        let base = selected_base(store, row.target.name())?;
        let mut table = profiles::run_generation(&row, &prepared.resolution);
        table = resident_generation(table, driver);
        let ours = resident_use::Ours {
            pin: prepared.pin.clone(),
            trust: row.trust,
            runtime: table.runtime,
            settings_sha256: plan::settings_sha256(&prepared.settings),
            components: crate::batch_descriptor::DescriptorComponents {
                toolchain_hash: prepared.basis.toolchain_hash.clone(),
                config_hash: prepared.basis.config_hash.clone(),
                dependency_hash: prepared.basis.dependency_hash.clone(),
            },
            source_set_id: prepared.basis.source_set_id.clone(),
            expansions: driver.writes_expansions(),
        };
        let mut mode = resident_use::decide(&resident_use::ModeFacts {
            qualified: qualified.as_deref(),
            full_requested: self.active.full,
            emitted,
            inputs_changed: synced.inputs_changed,
            base: base.as_ref(),
            ours: &ours,
        });
        if restarted && mode == Mode::Full("first use") {
            mode = Mode::Full("inputs changed");
        }
        let project_root = crate::semantic_batch::StageInput::generated(
            Path::new(store.workspace_root()),
            GenerationOrigin::TrellisRun,
            &self.active.run_id,
            &self.dir,
        )?
        .project_roots[0]
            .clone();
        let op = match &mode {
            Mode::Full(_) => Op::Full,
            Mode::Delta { from, base, engine } => Op::Delta {
                from: from.clone(),
                base: base.clone(),
                typescript: (!driver.is_native() && !in_checkout).then(|| engine.clone()),
            },
        };
        let step = resident_use::Step {
            changed: &synced.changed,
            added: &synced.added,
            deleted: &synced.deleted,
            others: &synced.others,
        };
        let use_id = Uuid::new_v4().simple().to_string();
        let exchanged =
            self.exchange(lease, driver, &use_id, &revision, &project_root, &op, step)?;
        let mut reply = match exchanged {
            Exchanged::Done(reply) => reply,
            Exchanged::Cancelled => return Ok(Driven::Cancelled { kept: false }),
            // Nothing reached the server. A native driver's is kept only when this use left its
            // worktree as `worktree.json` records it; a sync it never heard of would leave the
            // two apart (#1419 A2).
            // scip-java's server, in the checkout, was never touched by a sync (#1547).
            Exchanged::NotSent => {
                return Ok(Driven::Cancelled {
                    kept: (driver.is_native() && !synced.touched()) || in_checkout,
                });
            }
        };
        if reply == Reply::StateMismatch {
            let full = self.exchange(
                lease,
                driver,
                &use_id,
                &revision,
                &project_root,
                &Op::Full,
                step,
            )?;
            reply = match full {
                Exchanged::Done(Reply::StateMismatch) => {
                    anyhow::bail!("resident: state mismatch on a full request")
                }
                Exchanged::Done(reply) => reply,
                Exchanged::Cancelled => return Ok(Driven::Cancelled { kept: false }),
                // The driver answered the first request: it is not as `worktree.json` says.
                Exchanged::NotSent => return Ok(Driven::Cancelled { kept: false }),
            };
        }
        if let Reply::Reload { .. } = &reply {
            ensure!(driver.is_native(), "resident: unrequested reload reply");
            return Ok(Driven::InputsChanged);
        }
        if let Reply::LimitExceeded { limit } = &reply {
            // scip-java's use broke a run bound (#1547): the run ends with that typed limit, with
            // no batch fallback (the batch command's artifact is the same aggregate), and the
            // warm server holds no emission.
            ensure!(in_checkout, "resident: unrequested limit reply");
            let mut manifest = synced.manifest;
            manifest.emitted = None;
            resident_use::write_manifest(&server, &manifest)?;
            return Ok(Driven::Kept(
                anyhow::anyhow!("limit_exceeded: {limit}"),
                None,
            ));
        }
        if let Reply::BuildFailed { reason, tail } = &reply {
            // scip-java's build failed (#1547): the server stays warm and holds no emission, so
            // its next use is a full one. The batch command would run the same build.
            ensure!(in_checkout, "resident: unrequested build failure reply");
            let mut manifest = synced.manifest;
            manifest.emitted = None;
            resident_use::write_manifest(&server, &manifest)?;
            // The build's last lines stand in for a producer's output tail, so the run's failure
            // summary names `build_tool_busy` as a batch run's does (#1528).
            return Ok(Driven::Kept(
                anyhow::anyhow!("producer_failed: {reason}"),
                Some(Box::new(resident_use::build_failure_diagnostics(tail))),
            ));
        }
        if let Reply::Cancelled { revision: at } = &reply {
            // The server acknowledged the cancel in time (A2): it holds the step's documents,
            // at the run's revision when it says so, or no emission at all.
            ensure!(
                driver.answers_cancel(),
                "resident: unrequested cancel reply"
            );
            let mut manifest = synced.manifest;
            manifest.emitted = at.clone().filter(|at| *at == revision);
            resident_use::write_manifest(&server, &manifest)?;
            for leftover in [
                resident_use::output_path(&use_id),
                resident_use::expansions_path(&use_id),
            ] {
                let leftover = server.join(leftover);
                if fs::symlink_metadata(&leftover).is_ok() {
                    fs::remove_file(&leftover).context("resident: remove a cancelled output")?;
                }
            }
            return Ok(Driven::Cancelled { kept: true });
        }
        // The checkout must still hold the captured tree after the build read it (#1528): the
        // emission is then dropped, and the warm server holds none (#1547).
        if let Some(binding) = &binding
            && let Some(path) = binding.first_difference(&workspace, &self.active.cancel)?
        {
            let _ = writeln_stderr(&format!(
                "producer run {}: {STALE_DURING} ({path})",
                self.active.run_id
            ));
            for leftover in [
                resident_use::output_path(&use_id),
                resident_use::expansions_path(&use_id),
            ] {
                let leftover = server.join(leftover);
                if fs::symlink_metadata(&leftover).is_ok() {
                    fs::remove_file(&leftover).context("resident: remove a stale output")?;
                }
            }
            let mut manifest = synced.manifest;
            manifest.emitted = None;
            resident_use::write_manifest(&server, &manifest)?;
            return Ok(Driven::Kept(anyhow::anyhow!("{STALE_DURING}"), None));
        }
        // A delta on a base with a sidecar carries one too (#1690 B3).
        let base_expansions = base
            .as_ref()
            .is_some_and(|base| base.descriptor.extensions.is_some());
        let delta = match (&reply, &mode) {
            (
                Reply::Delta {
                    engine, reemitted, ..
                },
                Mode::Delta {
                    base,
                    engine: qualified,
                    ..
                },
            ) => {
                let requested = synced
                    .manifest
                    .documents
                    .iter()
                    .filter(|(_, (language, _))| languages.contains(&language.as_str()))
                    .map(|(path, _)| path.clone())
                    .collect();
                // scip-java re-emits the generated sources it aggregated; batch writing drops
                // those under build output directories, as for every scip-java batch (#1510
                // item 7), so they are not part of the delta's re-emitted documents (#1547).
                let reemitted = if in_checkout {
                    resident_use::requested_only(reemitted, &requested, &output_dirs)?
                } else {
                    reemitted.clone()
                };
                resident_use::check_delta(&reemitted, &requested, engine, qualified)?;
                Some(batch::DeltaSpec {
                    base: base.clone(),
                    reemitted,
                    base_expansions,
                })
            }
            (Reply::Delta { .. }, Mode::Full(_)) => anyhow::bail!("resident: unrequested delta"),
            _ => None,
        };
        // Move the artifact into the run: the server never names the run's directory, so only
        // Trellis writes `out/index.scip` from here.
        let artifact = server.join(resident_use::output_path(&use_id));
        let bytes = fs::symlink_metadata(&artifact)
            .context("resident: no artifact")?
            .len();
        let limits = plan::effective_limits(prepared.limits);
        ensure!(
            bytes <= limits.artifact_bytes,
            "limit_exceeded: producer artifact bytes"
        );
        // A native driver analysed exactly the captured revision's texts, and echoed one for
        // every document of its artifact (#1419, #1508). rust-analyzer's sidecar describes
        // exactly that artifact at those texts (#1690 B2): it is validated before the use is
        // accepted, so a sidecar the reader refuses sends the run to its batch command once.
        // The sidecar is validated on a copy of the run's expansion budget, which is committed
        // only when the use hands its output off (#1690 B2): a use that fails after
        // validation, and falls back, charges nothing.
        let mut sidecar = None;
        let mut trial = self.expansions;
        if let Reply::Full {
            documents,
            expansions,
            ..
        }
        | Reply::Delta {
            documents,
            expansions,
            ..
        } = &reply
            && driver.is_native()
        {
            let bytes = fs::read(&artifact).context("resident: read artifact")?;
            let emitted = batch::scan_artifact(&bytes)?.documents;
            resident_use::check_documents(documents.as_deref(), &emitted, &synced.manifest)?;
            if driver.writes_expansions() {
                sidecar = Some(resident_use::check_expansions(
                    &server,
                    &use_id,
                    expansions.as_ref(),
                    &bytes,
                    documents.as_deref(),
                    &mut trial,
                )?);
            }
        }
        let mut manifest = synced.manifest;
        manifest.emitted = Some(revision);
        resident_use::write_manifest(&server, &manifest)?;
        // The handoff stages the artifact in a sibling and renames it into place last, so a
        // failure leaves no `out/` behind; `discard_handoff` clears what a failure left before
        // the batch command runs.
        let staging = self.dir.join(RESIDENT_STAGING);
        private_dir(&staging)?;
        resident_fault("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_STAGED")?;
        fs::rename(&artifact, staging.join("index.scip")).context("resident: move artifact")?;
        fs::rename(&staging, self.dir.join("out")).context("resident: move artifact")?;
        resident_fault("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_HANDED_OFF")?;
        let note = resident_use::note(&reply, &mode);
        self.recorder
            .update(|record| record.resident = Some(note))?;
        self.expansions = trial;
        Ok(Driven::Produced(Box::new(Produced {
            diagnostics: None,
            frozen: false,
            driver: Some(driver.clone()),
            delta,
            nested: None,
            expansions: sidecar,
        })))
    }

    /// One request and its reply on the leased server. A cancel raised meanwhile asks the
    /// owner to stop the server, which ends the blocked read. A native driver is first
    /// sent an in-band cancel, and is stopped only when it does not answer within
    /// [`resident_use::CANCEL_GRACE`] (#1419 A2).
    #[allow(clippy::too_many_arguments)]
    fn exchange(
        &self,
        lease: &mut ResidentLease,
        driver: &resident_use::Driver,
        id: &str,
        revision: &str,
        project_root: &str,
        op: &Op,
        step: resident_use::Step<'_>,
    ) -> Result<Exchanged> {
        let protocol = driver.protocol();
        let request = resident_use::request_in(protocol, id, revision, project_root, op, step);
        test_hook("TRELLIS_TEST_PRODUCER_RESIDENT_USE_SOCKET");
        if self.cancelled() {
            return Ok(Exchanged::NotSent);
        }
        let stopper = lease.stopper();
        let cancel = &self.active.cancel;
        let in_band = driver.answers_cancel();
        let io: &mut ServerIo = lease.io();
        resident_use::send(io, &request)?;
        let ServerIo { input, output } = io;
        let (sender, receiver) = std::sync::mpsc::channel();
        let reply = std::thread::scope(|scope| {
            scope.spawn(move || {
                let _ = sender.send(resident_use::receive(&mut **output, id, protocol));
            });
            let mut stopped = false;
            let mut cancelled_at: Option<std::time::Instant> = None;
            loop {
                match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(reply) => return (reply, stopped),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if stopped || !cancel.load(Ordering::SeqCst) {
                            continue;
                        }
                        match cancelled_at {
                            None if in_band => {
                                let sent = resident_use::send_cancel(&mut **input, id, protocol);
                                cancelled_at = Some(std::time::Instant::now());
                                if sent.is_err() {
                                    stopper.stop("stopped: use cancelled");
                                    stopped = true;
                                }
                            }
                            Some(at) if at.elapsed() < resident_use::CANCEL_GRACE => {}
                            _ => {
                                stopper.stop("stopped: use cancelled");
                                stopped = true;
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return (Err(anyhow::anyhow!("resident: use thread ended")), stopped);
                    }
                }
            }
        });
        match reply {
            (_, true) => Ok(Exchanged::Cancelled),
            (reply, false) => reply.map(Exchanged::Done),
        }
    }

    /// Write the batch of what the producer phase produced, and import it. An import that
    /// refuses a batch carrying nested roots' documents is retried once without them (#1636),
    /// so a nested root never fails the root workspace's evidence.
    fn publish(&mut self, mut produced: Produced) -> Result<Finish> {
        let (finish, stage) = self.publish_once(&produced)?;
        let code = finish
            .error_code
            .clone()
            .unwrap_or_else(|| finish.outcome.to_owned());
        let class = code.split(':').next().unwrap_or(&code).trim().to_owned();
        // Only a refusal of what was written may drop the nested documents: the run's own state
        // (a moved head, contention, a cancel) keeps its existing outcome.
        let droppable = stage != Refused::No
            && finish.state == RunState::Failed
            && !self.cancelled()
            && !RUN_ERRORS.contains(&class.as_str())
            && class != "cancelled";
        let Some(nested) = produced
            .nested
            .as_ref()
            .filter(|nested| droppable && nested.carries())
        else {
            return Ok(finish);
        };
        let _ = writeln_stderr(&format!(
            "producer run {}: the batch with the nested roots' documents was refused ({code}); \
             retrying without them",
            self.active.run_id
        ));
        let label = match stage {
            Refused::Import => "import_refused",
            _ => "batch_refused",
        };
        // The dropped entries no longer hold live memory, which goes back to the run's
        // expansion budget (#1690 B2). Their bytes and records stay charged: they bound work
        // already done on input read and validated, and the retry admits no new nested input.
        self.expansions.release(nested.part.charge);
        produced.nested = Some(nested.without_documents(&format!("{label} ({class})")));
        // The refused request is terminal: it is retired before anything else, so a retry that
        // fails, or a second submission that is rejected, ends the run with its own terminal
        // record. Only an accepted (or possibly accepted) second request names the run again.
        {
            let mut control = self.active.control();
            control.request_id = None;
            control.phase = RunState::WritingBatch;
        }
        self.recorder.update(|record| {
            record.state = RunState::WritingBatch;
            record.request_id = None;
        })?;
        test_fault("TRELLIS_TEST_PRODUCER_FAIL_NESTED_RETRY")?;
        for name in ["batch", "snapshot"] {
            let path = self.dir.join(name);
            if fs::symlink_metadata(&path).is_ok() {
                fs::remove_dir_all(&path)
                    .with_context(|| format!("producer_failed: nested retry cleanup of {name}"))?;
            }
        }
        Ok(self.publish_once(&produced)?.0)
    }

    fn publish_once(&mut self, produced: &Produced) -> Result<(Finish, Refused)> {
        let store = self.ctx.store;
        let prepared = self.prepared;
        let row = prepared.row;
        let run_id = self.active.run_id.clone();
        let revision = self.active.source_revision.clone();
        let diagnostics = produced.diagnostics.clone();
        let frozen = produced.frozen;
        let driver = &produced.driver;
        let delta = produced.delta.clone();
        if let Some(nested) = &produced.nested {
            let record = nested.record.clone();
            self.recorder
                .update(|run| run.nested_roots = Some(record))?;
        }
        let with = |finish: Finish| match &diagnostics {
            Some(diagnostics) => finish.with(diagnostics),
            None => finish,
        };
        if !self.transition(RunState::WritingBatch)? {
            return Ok((self.cancel_finish(diagnostics.as_ref()), Refused::No));
        }
        if driver.is_some() && test_flag("TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PUBLISH") {
            let error = anyhow::anyhow!(
                "storage_busy: injected TRELLIS_TEST_PRODUCER_FAIL_RESIDENT_PUBLISH"
            );
            return Ok((self.finish_from_error(&error, None), Refused::No));
        }
        let mut table = profiles::run_generation(&row, &prepared.resolution);
        if let Some(driver) = &driver {
            table = resident_generation(table, driver);
        }
        let mut generation = batch::run_generation(&table, GenerationOrigin::TrellisRun, &run_id);
        generation.resident_fallback = self.resident_fallback;
        let written = store.with_native_reader(store.index_baseline()?, |reader| {
            // Test-support fault: a batch carrying nested documents is refused while it is
            // written (#1636).
            ensure!(
                !(produced
                    .nested
                    .as_ref()
                    .is_some_and(|nested| nested.carries())
                    && test_flag("TRELLIS_TEST_PRODUCER_FAIL_NESTED_WRITE")),
                "producer_output_invalid: injected TRELLIS_TEST_PRODUCER_FAIL_NESTED_WRITE"
            );
            // The head must still be the revision the worktree was written from.
            ensure!(reader.header()?.revision.id == revision, HEAD_CHANGED);
            batch::write_batch(
                reader,
                &BatchSpec {
                    pin: &prepared.pin,
                    languages: row.target.languages(),
                    workspace: Path::new(store.workspace_root()),
                    dir: &self.dir,
                    generation,
                    snapshot: frozen,
                    delta,
                    nested: produced.nested.as_ref().map(|nested| &nested.part),
                    expansions: Some(batch::Expansions {
                        root: produced.expansions.as_ref(),
                        budget: self.expansions,
                    }),
                },
            )
        });
        let written = match written {
            Ok(written) => written,
            Err(error) => {
                return Ok((
                    self.finish_from_error(&error, diagnostics.as_ref()),
                    Refused::Written,
                ));
            }
        };
        // The build output documents the batch dropped (#1510), reported with the run.
        if let Some(omitted) = &written.build_output_omitted {
            self.recorder
                .update(|record| record.build_output_omitted = Some(omitted.clone()))?;
        }
        if frozen && let Err(error) = self.preflight(&written) {
            let finish = match &diagnostics {
                Some(diagnostics) => self.preflight_finish(&error, diagnostics),
                None => self.finish_from_error(&error, None),
            };
            return Ok((finish, Refused::Written));
        }
        let options = import::options_for(&written, GenerationOrigin::TrellisRun, &run_id)?;

        // Enqueue under the control lock: a cancel either lands before it and
        // wins, or finds the request ID and is refused. The ID is chosen first, so an
        // enqueue error is settled against it before the lock is released (#629).
        let (id, unobservable) = {
            let mut control = self.active.control();
            if self.active.cancel.load(Ordering::SeqCst) {
                drop(control);
                return Ok((self.cancel_finish(diagnostics.as_ref()), Refused::No));
            }
            let id = import::new_request_id();
            let (id, unobservable) = match import::submit(store, self.ctx.scheduler, &options, id) {
                Ok(id) => (id, None),
                Err(import::SubmitError::Rejected(error)) => return Err(error),
                // Possibly accepted: the run keeps the ID as an accepted request it can no
                // longer observe, so its inputs stay until the queue no longer names them.
                Err(import::SubmitError::Unknown(error)) => (id.to_string(), Some(error)),
            };
            control.phase = RunState::Importing;
            control.request_id = Some(id.clone());
            (id, unobservable)
        };
        // The request is accepted: from here the run only observes it. A record that
        // cannot be written leaves `writingBatch` behind, and the final record corrects it.
        let _ = test_fault("TRELLIS_TEST_PRODUCER_FAIL_IMPORTING_RECORD").and_then(|()| {
            self.recorder.update(|record| {
                record.state = RunState::Importing;
                record.request_id = Some(id.clone());
            })
        });
        if let Some(error) = unobservable {
            return Err(error);
        }
        test_hook("TRELLIS_TEST_PRODUCER_ENQUEUED_SOCKET");
        test_fault("TRELLIS_TEST_PRODUCER_FAIL_WAIT")?;
        let imported = import::wait(store, self.ctx.scheduler, &options, id)?;
        let refused = if imported.is_done() {
            Refused::No
        } else {
            Refused::Import
        };
        let finish = if imported.is_done() {
            // From the published report, which counts each document's settled assignment: a
            // delta's inherited documents count as covered or excluded as its base left them.
            let coverage = reports_coverage(row.target)
                .then(|| {
                    imported.report.as_ref().and_then(|report| {
                        crate::producer_records::Coverage::from_report(
                            report,
                            row.target.languages(),
                            &typescript_config(&prepared.settings),
                        )
                    })
                })
                .flatten();
            Finish {
                state: RunState::Done,
                outcome: "imported",
                error_code: None,
                import: Some(imported),
                diagnostics,
                coverage,
            }
        } else {
            let code = imported
                .error_code
                .clone()
                .unwrap_or_else(|| "index_failed".to_owned());
            let outcome = match imported.error_class() {
                Some("stale_basis") => "stale_basis",
                Some(ROOT_CHANGED) => "root_changed",
                _ => "import_failed",
            };
            Finish {
                import: Some(imported),
                ..with(Finish::failed(outcome, code))
            }
        };
        Ok((finish, refused))
    }
}

fn writeln_stderr(text: &str) -> std::io::Result<()> {
    use std::io::Write;
    writeln!(std::io::stderr(), "{text}")
}

impl ProducerOwner {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Who started the active run, if one is active.
    pub fn active_origin(&self) -> Option<RunOrigin> {
        self.slot().run.as_ref().map(|run| run.origin)
    }

    /// Stop the automatic run carrying `token`, because the head moved on. The token is raised
    /// before the slot is read, so a run that installs after this call is stopped when it does.
    pub fn supersede(&self, token: &SupersedeToken) -> AutoCancel {
        token.request();
        let slot = self.slot();
        match &slot.run {
            Some(run) if run.supersede.as_ref().is_some_and(|own| own.same(token)) => {
                match run.request_cancel(CancelReason::Superseded) {
                    Ok(_) => AutoCancel::Requested,
                    Err(_) => AutoCancel::NotCancellable,
                }
            }
            _ => AutoCancel::NoAutoRun,
        }
    }

    /// `activeRun` of the status reply.
    pub fn status(&self) -> Value {
        let Some(run) = self.slot().run.clone() else {
            return Value::Null;
        };
        let control = run.control();
        json!({
            "runId": run.run_id,
            "producer": run.producer,
            "trustProfile": run.trust_profile,
            "state": control.phase,
            "planSha256": run.plan_sha256,
            "sourceRevision": run.source_revision,
            "createdAt": run.created_at,
            "origin": run.origin,
            "requestId": control.request_id,
            "process": control.process,
            "groupStatus": control.group_status,
        })
    }

    /// Cancel `run_id` while it can still be stopped.
    pub fn cancel(&self, store: &Store, run_id: &str) -> Result<Value> {
        let active = self.slot().run.clone();
        if let Some(run) = active
            && run.run_id == run_id
        {
            return run.request_cancel(CancelReason::Requested);
        }
        let (roots, identity) = store.state_topology();
        let record = match StateDir::existing(roots, identity)? {
            Some(state) => state.read_run_record(run_id)?,
            None => None,
        };
        match record {
            Some(_) => anyhow::bail!("{NOT_CANCELLABLE}: run already finished"),
            None => anyhow::bail!("{NOT_FOUND}: run"),
        }
    }

    /// The checkout is retiring or lost its root: stop the active run, which
    /// then finishes as `root_changed`. A run past its enqueue is left to its
    /// import request, which the checkout settles itself. The owner is marked
    /// closed under the slot lock, so a run still preparing to take its slot
    /// finds the mark when it does and is cancelled too.
    pub fn shutdown(&self) {
        let mut slot = self.slot();
        slot.closed = true;
        if let Some(run) = &slot.run {
            let _ = run.request_cancel(CancelReason::RootChanged);
        }
    }

    /// Put `active` in the slot. An owner closed before this moment installs it already
    /// cancelled, so the run ends as `root_changed` without starting anything.
    ///
    /// An automatic run never waits: it is busy while the slot is taken or a manual run is
    /// waiting for it. A manual run preempts an automatic run that is not importing and waits
    /// for it to leave, at most `PREEMPT_WAIT`.
    fn install(&self, active: &Arc<ActiveRun>) -> Result<()> {
        self.install_within(active, PREEMPT_WAIT)
    }

    /// `install` with the preemption wait chosen by the caller, so a test need not wait 30 s.
    fn install_within(&self, active: &Arc<ActiveRun>, preempt_wait: Duration) -> Result<()> {
        let mut slot = self.slot();
        let busy = |slot: &Slot| {
            let run_id = slot.run.as_ref().map_or("-", |run| run.run_id.as_str());
            anyhow::anyhow!("{PRODUCER_BUSY}: run {run_id} is active")
        };
        match active.origin {
            RunOrigin::Auto if slot.run.is_some() || slot.manual_waiting > 0 => {
                return Err(busy(&slot));
            }
            RunOrigin::Auto => {}
            // A second manual run never joins the first one's wait.
            RunOrigin::Manual if slot.manual_waiting > 0 => return Err(busy(&slot)),
            RunOrigin::Manual => {
                if let Some(current) = slot.run.clone() {
                    let preempted = current.origin == RunOrigin::Auto
                        && current.request_cancel(CancelReason::Preempted).is_ok();
                    if !preempted {
                        return Err(busy(&slot));
                    }
                    slot.manual_waiting += 1;
                    let deadline = Instant::now() + preempt_wait;
                    while slot.run.is_some() {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            slot.manual_waiting -= 1;
                            return Err(busy(&slot));
                        }
                        slot = self
                            .slot
                            .released
                            .wait_timeout(slot, left)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0;
                    }
                    slot.manual_waiting -= 1;
                }
            }
        }
        slot.run = Some(active.clone());
        if slot.closed {
            let _ = active.request_cancel(CancelReason::RootChanged);
        } else if active
            .supersede
            .as_ref()
            .is_some_and(SupersedeToken::is_requested)
        {
            let _ = active.request_cancel(CancelReason::Superseded);
        }
        Ok(())
    }

    /// Run one producer to a terminal record. Refuses with `plan_changed`
    /// unless the recomputed plan hashes to the caller's `planSha256`, and with
    /// `producer_busy` while another run of this checkout is active.
    pub fn start_run(&self, ctx: &RunContext<'_>, request: &RunRequest) -> Result<Value> {
        let store = ctx.store;
        let prepared = match plan::prepare_with_check(store, &request.plan, ctx.stub, &mut || {
            ensure!(
                !request
                    .supersede
                    .as_ref()
                    .is_some_and(SupersedeToken::is_requested),
                "cancelled: superseded"
            );
            Ok(())
        }) {
            Ok(prepared) => prepared,
            Err(error) if error.to_string() == "cancelled: superseded" => {
                // No slot or run record exists yet. Use the same automatic cancellation
                // disposition, without marking the operation started or failed.
                return Ok(json!({
                    "state": RunState::Cancelled,
                    "outcome": "cancelled",
                    "errorCode": "cancelled: superseded",
                }));
            }
            Err(error) => return Err(error),
        };
        let template = plan::run_dir_template(store);
        let planned = plan::with_hash(prepared.build(store, ctx.stub, &template));
        ensure!(
            planned["planSha256"].as_str() == Some(request.plan_sha256.as_str()),
            "{PLAN_CHANGED}: the plan no longer matches the one inspected"
        );

        test_hook("TRELLIS_TEST_PRODUCER_PRESLOT_SOCKET");
        let run_id = Uuid::new_v4().simple().to_string();
        let active = Arc::new(ActiveRun {
            run_id: run_id.clone(),
            producer: prepared.row.target.name().to_owned(),
            trust_profile: prepared.row.trust,
            plan_sha256: request.plan_sha256.clone(),
            source_revision: prepared.basis.source_revision.clone(),
            created_at: now_millis(),
            origin: request.origin,
            supersede: request.supersede.clone(),
            full: request.full,
            cancel: Arc::new(AtomicBool::new(false)),
            control: Mutex::new(Control {
                phase: RunState::Materializing,
                finished: false,
                reason: None,
                request_id: None,
                process: None,
                group_status: None,
            }),
        });
        self.install(&active)?;
        let _slot = SlotGuard {
            owner: self,
            run: active.clone(),
        };
        let mut span = crate::telemetry::Span::start("trellis.producer.run");
        span.label("trellis.producer", prepared.row.target.name());
        span.label(
            "trellis.producer.trust_profile",
            match active.trust_profile {
                TrustProfile::Restricted => "restricted",
                TrustProfile::Trusted => "trusted",
            },
        );
        span.label(
            "trellis.producer.origin",
            match active.origin {
                RunOrigin::Manual => "manual",
                RunOrigin::Auto => "auto",
            },
        );

        let (roots, identity) = store.state_topology();
        let state = StateDir::open(roots, identity)?;
        sweep_state(store, true);
        let record = RunRecord {
            version: 1,
            run_id: run_id.clone(),
            producer: active.producer.clone(),
            trust_profile: active.trust_profile,
            plan_sha256: active.plan_sha256.clone(),
            source_revision: active.source_revision.clone(),
            state: RunState::Materializing,
            outcome: None,
            error_code: None,
            daemon: DaemonIdentity::current(),
            process: None,
            request_id: None,
            created_at: active.created_at,
            finished_at: None,
            diagnostics: None,
            group_status: None,
            failure: None,
            origin: active.origin,
            settings_sha256: Some(plan::settings_sha256(&prepared.settings)),
            resident: None,
            coverage: None,
            package_projects: prepared
                .package_projects
                .as_ref()
                .map(|packages| packages.summary(None)),
            build_output_omitted: None,
            build_scripts_without_output: None,
            build_scripts_scan: None,
            nested_roots: None,
        };
        // The directory appears with its record, so a concurrent sweep (this daemon's
        // activation) never takes it for a crash leftover (#1239).
        let dir = state.create_run(&record)?;
        let mut cleanup = RunCleanup {
            state: &state,
            run: &active,
            armed: true,
        };
        let dir = fs::canonicalize(dir)?;
        if let Some(token) = &request.supersede {
            token.mark_started();
        }
        let mut run = Run {
            ctx,
            prepared: &prepared,
            environment: &request.plan.environment,
            active: &active,
            dir,
            recorder: Recorder {
                state: &state,
                record,
                token: request.supersede.clone(),
            },
            nested: None,
            nested_build_scripts: Default::default(),
            expansions: crate::expansions::Budget::of(
                &ctx.store
                    .batch_limits()
                    .unwrap_or(crate::semantic_batch::BatchLimits::PRODUCTION),
            ),
            resident_fallback: None,
            probe_failure: None,
        };
        let finish = match run.execute() {
            Ok(finish) => finish,
            Err(error) if active.control().request_id.is_some() => {
                // The import is accepted but its outcome is unknown (the queue stayed busy
                // or the runtime closed). The request still reads `out/` and `batch/`, and
                // the record stays `importing`; the sweep abandons it and strips those
                // directories once the request is no longer pending.
                cleanup.armed = false;
                return Err(error);
            }
            Err(error) => run.finish_from_error(&error, None),
        };
        active.control().finished = true;
        span.label("trellis.producer.result", finish.outcome);
        span.outcome(if finish.state == RunState::Done {
            "ok"
        } else {
            finish.error_code.as_deref().unwrap_or(finish.outcome)
        });
        let failure = failure::with_typed_reason(
            failure::summarize(
                &active.producer,
                finish.state != RunState::Done,
                finish.diagnostics.as_ref(),
            ),
            finish.error_code.as_deref(),
        );
        let written = run.recorder.update(|record| {
            record.state = finish.state;
            record.outcome = Some(finish.outcome.to_owned());
            record.error_code = finish.error_code.clone();
            record.finished_at = Some(now_millis());
            record.process = None;
            record.diagnostics = finish.diagnostics.clone();
            record.failure = failure.clone();
            record.coverage = finish.coverage.clone();
            if let Some(imported) = &finish.import {
                record.request_id = Some(imported.request_id.clone());
            }
        });
        cleanup.armed = false;
        // The import request is terminal or never existed, so nothing but the record is needed.
        let _ = state.strip_to_record(&run_id);
        // Retention never deletes a directory another accepted request still reads; when
        // the pending set cannot be read, pruning waits for the next sweep.
        if let Ok(keep) = store.pending_generation_dirs() {
            let _ = state.prune_runs(&keep);
        }
        // Only a manual import approves later automatic runs, and only the operator's request
        // does: the record is the one they inspected, never a run Trellis started itself.
        if active.origin == RunOrigin::Manual && finish.outcome == "imported" {
            let approved = approval::record(&request.plan, &prepared, identity);
            if let Err(error) = approval::write(&state, &approved) {
                let _ = writeln_stderr(&format!("producer approval not written: {error:#}"));
            }
        }
        written?;
        Ok(json!({
            "runId": run_id,
            "state": finish.state,
            "outcome": finish.outcome,
            "errorCode": finish.error_code,
            "planSha256": request.plan_sha256,
            "producer": active.producer,
            "trustProfile": active.trust_profile,
            "sourceRevision": active.source_revision,
            "origin": active.origin,
            "import": finish.import.as_ref().map(|imported| json!({
                "requestId": imported.request_id,
                "publishedRevision": imported.published_revision,
                "report": imported.report,
            })),
            "diagnostics": finish.diagnostics,
            "failure": failure,
            "coverage": finish.coverage,
            "packageProjects": run.recorder.record.package_projects,
            "buildOutputOmitted": run.recorder.record.build_output_omitted,
        }))
    }
}

/// Whether a run of `target` records its coverage (#1511): scip-typescript's, and the
/// test-support stand-in's, so delta coverage is tested without a producer.
fn reports_coverage(target: profiles::Target) -> bool {
    target == profiles::Target::Real(super::ProducerName::ScipTypescript)
        || (cfg!(feature = "test-support") && target == profiles::Target::Stub)
}

/// The project configs a scip-typescript run used, from its settings (#1511): the root
/// project and the configs its `references` reach.
fn typescript_config(settings: &[super::settings::Setting]) -> String {
    let value = |name: &str| {
        settings
            .iter()
            .find(|setting| setting.name == name)
            .map(|setting| setting.value.clone())
    };
    let project = value("typescript.project")
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    let project = if project == "generated" {
        "the generated tsconfig.json".to_owned()
    } else {
        project
    };
    let references: Vec<String> = value("typescript.projectReferences")
        .and_then(|value| {
            value.as_array().map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
        })
        .unwrap_or_default();
    if references.is_empty() {
        format!("{project}, with no project references")
    } else {
        format!("{project}, referencing {}", references.join(", "))
    }
}

/// The run record's note for a failed use: `resident: failed (<code>)`.
fn resident_failed(error: &anyhow::Error) -> String {
    let line = typed_code(error).1;
    // A sidecar the pre-acceptance validator refused (#1690 B2): the run uses its batch command.
    if let Some(detail) = line.strip_prefix(&format!("{}: ", resident_use::EXTENSION_INVALID)) {
        return format!("resident: extensions invalid ({detail})");
    }
    let code = line.strip_prefix("resident: ").unwrap_or(&line);
    format!("resident: failed ({code})")
}

/// What a run whose resident row is `row` records about a fallback (#1840): only
/// rust-analyzer's server records what its batch command does not.
fn recorded_fallback(
    row: Option<super::detect::NativeDriver>,
    cause: ResidentFallback,
) -> Option<ResidentFallback> {
    (row == Some(super::detect::NativeDriver::RustAnalyzer)).then_some(cause)
}

/// The note and cause of a failed use, `breach` being its lease's: when the stream ended because
/// the server was stopped at its memory bound, that is the reason (#1840). An error in what the
/// server wrote keeps its own.
fn use_failed(breach: Option<&str>, error: &anyhow::Error) -> (String, ResidentFallback) {
    let ended = error.downcast_ref::<resident_use::StreamEnded>().is_some();
    match breach.filter(|_| ended) {
        Some(breach) => (
            format!("resident: failed ({breach})"),
            ResidentFallback::MemoryLimit,
        ),
        None => (resident_failed(error), ResidentFallback::UseFailed),
    }
}

/// `table` with the resident driver's entry in `runtime`, which is then observed (#1417).
fn resident_generation(
    mut table: profiles::GenerationTable,
    driver: &resident_use::Driver,
) -> profiles::GenerationTable {
    use profiles::Component;
    table.runtime = resident_use::with_driver(table.runtime, driver);
    if !table.observed.contains(&Component::Runtime) {
        table.observed.push(Component::Runtime);
        table.observed.sort();
        table
            .asserted
            .retain(|component| *component != Component::Runtime);
    }
    table
}

/// The TypeScript version the test stub's driver reports.
pub const STUB_TYPESCRIPT: &str = "stub";

/// The base of `producer`'s selection at the head, with the settings of the run that wrote it.
fn selected_base(store: &Store, producer: &str) -> Result<Option<resident_use::SelectedBase>> {
    let Some((sha, revision)) = store.head_selection_base_identity(producer)? else {
        return Ok(None);
    };
    let Some(row) = store.delta_base_row(producer, &sha, &revision)? else {
        return Ok(None);
    };
    let descriptor = crate::batch_descriptor::Descriptor::parse(&row.descriptor_bytes)?;
    let (roots, identity) = store.state_topology();
    let settings_sha256 = match (&descriptor.generation, StateDir::existing(roots, identity)?) {
        (Some(generation), Some(state)) => state
            .read_run_record(&generation.generation_id)
            .ok()
            .flatten()
            .and_then(|record| record.settings_sha256),
        _ => None,
    };
    Ok(Some(resident_use::SelectedBase {
        descriptor_sha256: sha,
        descriptor,
        settings_sha256,
    }))
}

/// The test-support stand-in's delta request (#1416): when its mode file asked for one, it
/// wrote `out/delta.json` (`{"reemitted": [paths]}`) beside its artifact, and the run forms a
/// delta on the base of the producer's selection at the head. With no selected base the run
/// is full.
#[cfg(feature = "test-support")]
fn stub_delta(store: &Store, dir: &Path, producer: &str) -> Option<batch::DeltaSpec> {
    #[derive(serde::Deserialize)]
    struct Request {
        reemitted: std::collections::BTreeSet<String>,
    }
    let bytes = fs::read(dir.join("out/delta.json")).ok()?;
    let request: Request = serde_json::from_slice(&bytes).ok()?;
    let (sha, revision) = store.head_selection_base_identity(producer).ok()??;
    Some(batch::DeltaSpec {
        base: crate::batch_descriptor::DeltaBase {
            base_descriptor_sha256: sha,
            base_source_revision: revision,
        },
        reemitted: request.reemitted,
        // The stand-in's batch command writes no sidecar.
        base_expansions: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(run_id: &str) -> Arc<ActiveRun> {
        active_as(run_id, RunOrigin::Manual, None)
    }

    fn auto(run_id: &str, token: &SupersedeToken) -> Arc<ActiveRun> {
        active_as(run_id, RunOrigin::Auto, Some(token.clone()))
    }

    fn active_as(
        run_id: &str,
        origin: RunOrigin,
        supersede: Option<SupersedeToken>,
    ) -> Arc<ActiveRun> {
        Arc::new(ActiveRun {
            run_id: run_id.to_owned(),
            producer: "stub".to_owned(),
            trust_profile: super::super::TrustProfile::Restricted,
            plan_sha256: "0".repeat(64),
            source_revision: "revision".to_owned(),
            created_at: 1,
            origin,
            supersede,
            full: false,
            cancel: Arc::new(AtomicBool::new(false)),
            control: Mutex::new(Control {
                phase: RunState::Materializing,
                finished: false,
                reason: None,
                request_id: None,
                process: None,
                group_status: None,
            }),
        })
    }

    fn is_busy(result: Result<()>) -> bool {
        result.is_err_and(|error| error.to_string().starts_with(PRODUCER_BUSY))
    }

    /// #1840: the memory limit is the reason only when the server's stream ended; an error in
    /// what it wrote keeps its own, also when the server passed its limit meanwhile.
    #[test]
    fn a_failed_use_blames_the_memory_limit_only_when_the_stream_ended() {
        let limit = "limit_exceeded: producer memory over 1 MiB";
        let ended = || resident_use::read_line(&mut std::io::empty()).unwrap_err();
        let written = anyhow::anyhow!("resident: malformed reply");
        let invalid = anyhow::anyhow!("{}: format", resident_use::EXTENSION_INVALID);
        for (breach, error, note, cause) in [
            (
                Some(limit),
                ended(),
                "resident: failed (limit_exceeded: producer memory over 1 MiB)",
                ResidentFallback::MemoryLimit,
            ),
            (
                None,
                ended(),
                "resident: failed (end of output)",
                ResidentFallback::UseFailed,
            ),
            (
                Some(limit),
                written,
                "resident: failed (malformed reply)",
                ResidentFallback::UseFailed,
            ),
            (
                Some(limit),
                invalid,
                "resident: extensions invalid (format)",
                ResidentFallback::UseFailed,
            ),
        ] {
            assert_eq!(use_failed(breach, &error), (note.to_owned(), cause));
        }
    }

    /// #1840: only rust-analyzer's fallback loses evidence, so only its batch records one.
    #[test]
    fn only_rust_analyzer_records_a_fallback() {
        use super::super::detect::NativeDriver;
        let cause = ResidentFallback::Backoff;
        assert_eq!(
            recorded_fallback(Some(NativeDriver::RustAnalyzer), cause),
            Some(cause)
        );
        for other in [Some(NativeDriver::Pyrefly), None] {
            assert_eq!(recorded_fallback(other, cause), None);
        }
    }

    /// Shutdown before the run takes its slot is not lost: the run installs cancelled
    /// with the root-change reason.
    #[test]
    fn shutdown_before_install_cancels_the_run_that_installs_after() {
        let owner = ProducerOwner::default();
        owner.shutdown();
        let run = active("a");
        owner.install(&run).unwrap();
        assert!(run.cancel.load(Ordering::SeqCst));
        assert_eq!(run.control().reason, Some(CancelReason::RootChanged));
    }

    #[test]
    fn shutdown_after_install_cancels_the_active_run_and_a_second_is_busy() {
        let owner = ProducerOwner::default();
        let run = active("a");
        owner.install(&run).unwrap();
        assert!(!run.cancel.load(Ordering::SeqCst));
        assert!(owner.install(&active("b")).is_err());
        owner.shutdown();
        assert!(run.cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn cancel_of_a_finished_run_is_refused() {
        let run = active("a");
        run.control().finished = true;
        let error = run.request_cancel(CancelReason::Requested).unwrap_err();
        assert!(error.to_string().starts_with(NOT_CANCELLABLE));
        assert!(!run.cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn install_honours_supersede_token() {
        let owner = ProducerOwner::default();
        let token = SupersedeToken::default();
        token.request();
        let run = auto("a", &token);
        owner.install(&run).unwrap();
        assert!(run.cancel.load(Ordering::SeqCst));
        assert_eq!(run.control().reason, Some(CancelReason::Superseded));

        // A run that was never superseded installs untouched.
        let owner = ProducerOwner::default();
        let run = auto("b", &SupersedeToken::default());
        owner.install(&run).unwrap();
        assert!(!run.cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn supersede_sets_token_when_no_run() {
        let owner = ProducerOwner::default();
        let token = SupersedeToken::default();
        assert!(!token.is_requested());
        assert_eq!(owner.supersede(&token), AutoCancel::NoAutoRun);
        assert!(token.is_requested());
        assert_eq!(owner.active_origin(), None);
    }

    #[test]
    fn supersede_ignores_other_runs() {
        let owner = ProducerOwner::default();
        let (own, other) = (SupersedeToken::default(), SupersedeToken::default());
        let manual = active("m");
        owner.install(&manual).unwrap();
        assert_eq!(owner.supersede(&other), AutoCancel::NoAutoRun);
        assert!(!manual.cancel.load(Ordering::SeqCst));
        drop(SlotGuard {
            owner: &owner,
            run: manual,
        });

        let run = auto("a", &own);
        owner.install(&run).unwrap();
        assert_eq!(owner.active_origin(), Some(RunOrigin::Auto));
        assert_eq!(owner.supersede(&other), AutoCancel::NoAutoRun);
        assert!(other.is_requested() && !run.cancel.load(Ordering::SeqCst));
        assert_eq!(owner.supersede(&own), AutoCancel::Requested);
        assert!(run.cancel.load(Ordering::SeqCst));
        assert_eq!(run.control().reason, Some(CancelReason::Superseded));
    }

    #[test]
    fn supersede_of_an_importing_run_is_not_cancellable() {
        let owner = ProducerOwner::default();
        let token = SupersedeToken::default();
        let run = auto("a", &token);
        run.control().phase = RunState::Importing;
        owner.install(&run).unwrap();
        assert_eq!(owner.supersede(&token), AutoCancel::NotCancellable);
        assert!(!run.cancel.load(Ordering::SeqCst));
    }

    /// A manual run cancels a running automatic run and takes its slot once it leaves. The
    /// waiter is released by the slot guard's drop, not by a timer.
    #[test]
    fn preemption_waits_for_release() {
        let owner = ProducerOwner::default();
        let running = auto("a", &SupersedeToken::default());
        owner.install(&running).unwrap();
        let manual = active("m");
        let waiter = {
            let (owner, manual) = (owner.clone(), manual.clone());
            std::thread::spawn(move || owner.install(&manual))
        };
        while !running.cancel.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        assert_eq!(running.control().reason, Some(CancelReason::Preempted));
        assert_eq!(owner.slot().manual_waiting, 1);
        assert_eq!(owner.active_origin(), Some(RunOrigin::Auto));

        drop(SlotGuard {
            owner: &owner,
            run: running,
        });
        waiter.join().unwrap().unwrap();
        assert_eq!(owner.active_origin(), Some(RunOrigin::Manual));
        assert_eq!(owner.slot().manual_waiting, 0);
    }

    /// A preempted run that never leaves does not hold the manual run forever: the wait ends
    /// with `producer_busy` and the waiter count returns to zero.
    #[test]
    fn preemption_wait_expires_as_busy() {
        let owner = ProducerOwner::default();
        let running = auto("a", &SupersedeToken::default());
        owner.install(&running).unwrap();
        let result = owner.install_within(&active("m"), Duration::from_millis(50));
        assert!(is_busy(result));
        assert_eq!(running.control().reason, Some(CancelReason::Preempted));
        assert_eq!(owner.slot().manual_waiting, 0);
        assert_eq!(owner.active_origin(), Some(RunOrigin::Auto));
    }

    #[test]
    fn manual_against_manual_or_an_importing_run_is_busy() {
        let owner = ProducerOwner::default();
        owner.install(&active("a")).unwrap();
        assert!(is_busy(owner.install(&active("b"))));

        let owner = ProducerOwner::default();
        let importing = auto("a", &SupersedeToken::default());
        importing.control().phase = RunState::Importing;
        owner.install(&importing).unwrap();
        assert!(is_busy(owner.install(&active("b"))));
        assert!(!importing.cancel.load(Ordering::SeqCst));
        assert_eq!(owner.slot().manual_waiting, 0);

        let owner = ProducerOwner::default();
        let finished = auto("a", &SupersedeToken::default());
        finished.control().finished = true;
        owner.install(&finished).unwrap();
        assert!(is_busy(owner.install(&active("b"))));
    }

    #[test]
    fn auto_against_a_run_or_a_waiting_manual_run_is_busy() {
        let owner = ProducerOwner::default();
        owner.install(&active("a")).unwrap();
        assert!(is_busy(
            owner.install(&auto("b", &SupersedeToken::default()))
        ));

        let owner = ProducerOwner::default();
        owner.slot().manual_waiting = 1;
        assert!(is_busy(
            owner.install(&auto("b", &SupersedeToken::default()))
        ));
        // A second manual run does not join the first one's wait.
        assert!(is_busy(owner.install(&active("m"))));
        owner.slot().manual_waiting = 0;
        owner
            .install(&auto("c", &SupersedeToken::default()))
            .unwrap();
    }
}
