//! Resident producer servers (#1420; `docs/local-topology.md` T09 as amended by #1420). A
//! resident server is a producer process that an opted-in, approved automatic run starts and
//! that stays up for the producer's later automatic runs, until it is idle, breaches its memory
//! bound, fails, loses its opt-in or approval, or the runtime stops.
//!
//! One `ResidentOwner` per checkout runtime alone starts, samples, signals and stops servers;
//! one monitor thread does the sampling and stopping. Only an automatic run that holds the
//! producer slot acquires a server (`acquire_server`), and only the `AutoRunOwner` says which
//! producers may keep one (`retain`). A server holds neither the slot nor an admission lease,
//! so it never keeps a runtime alive. Nothing here triggers on watcher events.

use super::auto::{Clock, SystemClock};
use super::auto_gate::{self, Gate, Probes};
use super::exec::{self, ProducerSpec, ResidentProcess};
use super::failure;
use super::profiles::Target;
pub use super::state::ResidentRecord;
use super::state::{StateDir, StateLocation};
use super::{ExitReport, GroupStatus, ProcessIdentity};
use crate::batch_descriptor::ResidentFallback;
use crate::native_ids::canonical;
use crate::store::Store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

/// How often a server's resident set is sampled, as a run's is (T09 Bounds).
pub const SAMPLE: Duration = Duration::from_millis(500);
/// The back-off after the first consecutive failure; it doubles with each further one.
pub const BACKOFF_BASE: Duration = Duration::from_secs(10);
/// The longest back-off (owner ruling 2026-11-30, #1420): there is no terminal failed state.
pub const BACKOFF_CAP: Duration = Duration::from_secs(30 * 60);
/// The stop reason of a server that was not ready within the acquiring run's timeout.
const START_TIMED_OUT: &str = "start failed: timed_out";
/// The stop reason of a use that outlived the run's timeout.
const USE_TIMED_OUT: &str = "timed_out";

/// How often a waiting acquisition re-reads its run's cancel flag. The flag raises no signal
/// of its own, as in the run owner's monitor loop; every other wake is the owner's signal.
const CANCEL_TICK: Duration = Duration::from_millis(100);

/// Whether `target` has a resident row: scip-typescript's driver (#1417), under both trust
/// profiles; rust-analyzer's (#1419), trusted only, as its batch row is; Pyrefly's (#1508),
/// under the trust profile of its batch row; scip-java's (#1547), for a trusted Gradle build
/// only (a run of another records why and runs its batch command); and the test stub, which
/// speaks every protocol.
pub fn has_resident_row(target: Target) -> bool {
    match target {
        Target::Stub
        | Target::Real(super::ProducerName::ScipTypescript | super::ProducerName::ScipJava) => true,
        Target::Real(producer) => super::detect::NativeDriver::of(producer).is_some(),
    }
}

/// Whether `target`'s resident row emits delta batches (#1417, #1419, #1508): every resident row
/// does. Their automatic runs get the delta cadence (#1417 A4).
pub fn has_delta_row(target: Target) -> bool {
    has_resident_row(target)
}

/// Whether a resident run of `target` writes evidence its batch command doesn't, so a manual
/// run's import, which is always the batch command's, is due one resident run (#1834):
/// rust-analyzer's driver writes the expansion sidecar (#1690). Every other resident row only
/// writes what its batch command writes, sooner.
pub fn adds_evidence(target: Target) -> bool {
    super::resident_use::native_row(target)
        .is_some_and(super::resident_use::NativeDriver::writes_expansions)
}

/// What separates a producer's name from a nested Cargo workspace root's session suffix
/// (#1636). Producer names hold single `-` only.
const SESSION_SEPARATOR: &str = "--";

/// The resident session of `producer` for the nested Cargo workspace root whose directory
/// digest is `root` (16 lowercase hex characters, #1636). Its entry, directory and build data
/// are its own; its policy is the producer's.
pub fn nested_session(producer: &str, root: &str) -> String {
    format!("{producer}{SESSION_SEPARATOR}{root}")
}

/// The producer whose policy governs `session`: itself, or the producer of a nested session.
pub fn policy_name(session: &str) -> &str {
    session
        .split_once(SESSION_SEPARATOR)
        .map_or(session, |(producer, _)| producer)
}

/// Whether `session` is a nested Cargo workspace root's session (#1636).
fn is_nested(session: &str) -> bool {
    session.contains(SESSION_SEPARATOR)
}

/// The back-off after `failures` consecutive failures: 10 s × 2^(n−1), at most 30 min.
pub fn backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    BACKOFF_BASE
        .saturating_mul(1_u32 << doublings)
        .min(BACKOFF_CAP)
}

/// The SHA-256 of the canonical `{templateSha256, trustProfile, argv, env}` of a resident
/// command. A server is reused only under the same key.
pub fn server_key(
    template_sha256: &str,
    trust_profile: &str,
    argv: &[OsString],
    env: &BTreeMap<String, String>,
) -> String {
    let argv: Vec<String> = argv
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let value = json!({
        "templateSha256": template_sha256,
        "trustProfile": trust_profile,
        "argv": argv,
        "env": env,
    });
    hex::encode(Sha256::digest(canonical(&value)))
}

// --- Policy ---

/// What the `AutoRunOwner` decided for one producer at its last configuration and approval
/// read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Retained {
    /// No table, `enabled = false` or `resident = false`.
    Off,
    /// `producers.toml` was refused, for this reason.
    InvalidConfig(String),
    /// `resident = true`, but the approval does not allow an automatic run.
    NeedsApproval(String),
    Allowed {
        idle: Duration,
        battery_gate: bool,
        load_gate: bool,
    },
}

/// Which producers may keep a server. A producer without an entry gets `fallback`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResidentPolicy {
    pub fallback: Retained,
    pub producers: BTreeMap<String, Retained>,
}

impl Default for ResidentPolicy {
    fn default() -> Self {
        Self {
            fallback: Retained::Off,
            producers: BTreeMap::new(),
        }
    }
}

impl ResidentPolicy {
    /// The policy of `producer`, or of the producer a nested session belongs to (#1636).
    fn get(&self, producer: &str) -> &Retained {
        self.producers
            .get(policy_name(producer))
            .unwrap_or(&self.fallback)
    }
}

// --- Seams ---

/// A server's protocol pipes: its stdin and its stdout.
pub struct ServerIo {
    pub input: Box<dyn Write + Send>,
    pub output: Box<dyn BufRead + Send>,
}

/// How a server's group ended.
#[derive(Clone, Debug, Default)]
pub struct Stopped {
    pub exit: ExitReport,
    pub group_status: GroupStatus,
    pub stderr_tail: String,
}

/// A running server process. `exec::ResidentProcess` in a daemon; a fake in the unit tests.
pub trait ServerProcess: Send {
    fn identity(&self) -> ProcessIdentity;
    /// The protocol pipes, once.
    fn take_io(&mut self) -> Option<ServerIo>;
    /// The leader exited, or the group can no longer be owned.
    fn exited(&mut self) -> bool;
    fn resident_bytes(&mut self) -> u64;
    /// Close stdin, stop the group and reap the leader.
    fn stop(self: Box<Self>) -> Stopped;
}

pub trait Spawner: Send + Sync {
    fn spawn(&self, spec: &ProducerSpec) -> Result<Box<dyn ServerProcess>>;
    /// Whether any process has the group ID `pgid` (a signal-0 probe that delivers nothing).
    fn group_exists(&self, pgid: i32) -> bool;
}

/// A server directory found at activation: `(producer, serverId, server.json bytes)`.
pub type Leftover = (String, String, ResidentRecord);

/// The servers' private directories: `<producer state>/resident/<producer>/<serverId>/`.
pub trait ServerDirs: Send + Sync {
    fn create(&self, producer: &str, server_id: &str) -> Result<PathBuf>;
    fn write_record(&self, record: &ServerRecord) -> Result<()>;
    fn remove(&self, producer: &str, server_id: &str) -> Result<()>;
    /// Every server directory, as `(producer, serverId, server.json)`.
    fn leftovers(&self) -> Result<Vec<Leftover>>;
    /// Keep the stopped server's `target/` as the build data of `key` (#1414, #1419 A5).
    fn keep_build_data(&self, producer: &str, server_id: &str, key: &str) -> Result<()> {
        let _ = (producer, server_id, key);
        Ok(())
    }
}

/// `server.json`: what a later activation needs to recognise a crash leftover.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerRecord {
    pub server_id: String,
    pub producer: String,
    pub key: String,
    /// The spawned group, once there is one.
    pub process: Option<ProcessIdentity>,
    pub started_at: u64,
    /// `preparing` (nothing spawned yet), `spawning` (a spawn may have happened), `running`,
    /// or `abandoned` once a later activation found it left by a crash.
    pub state: String,
}

const PREPARING: &str = "preparing";
const SPAWNING: &str = "spawning";
const RUNNING: &str = "running";
const ABANDONED: &str = "abandoned";

pub(crate) struct Deps {
    pub clock: Arc<dyn Clock>,
    pub probes: Arc<dyn Probes>,
    pub spawner: Arc<dyn Spawner>,
    pub dirs: Arc<dyn ServerDirs>,
    pub sample: Duration,
}

impl Deps {
    /// A daemon's: the system clock and probes, real processes and the checkout's producer state.
    /// Only the state's location is kept, never the `Store`: the owner and a drain outlive the
    /// runtime's resources, and must not keep the checkout's root or index descriptors open.
    pub(crate) fn system(store: &Store) -> Self {
        let (roots, identity) = store.state_topology();
        Self {
            clock: Arc::new(SystemClock),
            probes: auto_gate::current(),
            spawner: Arc::new(ProcessSpawner),
            dirs: Arc::new(StateDirs(StateLocation::new(roots, identity))),
            sample: SAMPLE,
        }
    }
}

/// A failure of the acquiring run's own state while it prepares a server, such as a moved head
/// or a busy store (#1417). `prepare` returns it wrapped in this type: nothing was started, so the
/// start is abandoned without counting a failure, and the acquisition refuses with
/// [`Refusal::RunFailed`] carrying the run's typed error line.
#[derive(Debug)]
pub struct RunStateError(pub String);

impl std::fmt::Display for RunStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RunStateError {}

// --- Acquisition ---

/// Fills a new server's directory and returns its command.
pub type Prepare = Box<dyn FnOnce(&Path) -> Result<ProducerSpec> + Send>;
/// A resident row's ready handshake.
pub type Handshake = Box<dyn FnOnce(&mut ServerIo) -> Result<()> + Send>;

/// What an automatic run asks for.
pub struct AcquireRequest {
    pub producer: String,
    /// `server_key` of the command the run would start.
    pub key: String,
    /// The approval's memory bound, sampled over the server's group.
    pub memory_bytes: u64,
    /// The run's timeout: it bounds the ready wait and the use.
    pub timeout: Duration,
    /// Fill the server's directory (its worktree from the run's captured revision) and return
    /// the command. Called only when a server is started.
    pub prepare: Prepare,
    /// The row's ready handshake. It runs on its own thread, so a warm-up outlives a
    /// superseded run.
    pub handshake: Handshake,
    /// The key of the build data the server took at start (#1419 A5): its `target/` is kept
    /// again under that key when it stops cleanly, its group proven empty.
    pub build_data: Option<String>,
    /// Start a server when there is none; otherwise only a live one is lent, and the call
    /// refuses [`Refusal::NotRunning`] (#1636).
    pub start: bool,
    /// A nested Cargo workspace root's session (#1636); `None` for a producer's own server.
    pub nested: Option<NestedAcquire>,
}

/// How a nested root's session may be started (#1636).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NestedAcquire {
    /// The most nested sessions of the producer that may have a server, from its launch to its
    /// confirmed teardown. A start past it asks the least recently used ready sibling to stop
    /// and waits for that stop to finish.
    pub cap: usize,
}

/// Whether a nested session may start now (#1636).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Room {
    Free,
    /// A sibling is being torn down: wait for the owner's signal and look again.
    Wait,
    /// Every sibling is in use.
    Busy,
}

/// Why no server was lent. The consumer falls back, for example to a batch run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// The runtime is stopping.
    Closed,
    /// The producer may not keep a server, for this policy state.
    NotRetained(String),
    /// Another use holds the server.
    Busy,
    /// A failed server may not start again before this epoch-millisecond time.
    Backoff { until_ms: u64 },
    /// A battery or load gate held the start back.
    Gated(&'static str),
    /// The server this acquisition started failed: `start failed: <code>` or its stop reason.
    /// Also a server it only waited for, when that one was stopped at its memory bound (#1840).
    StartFailed(String),
    /// The server was not ready within the run's timeout.
    NotReady,
    /// The run was cancelled while it waited.
    Cancelled,
    /// The run's own state failed while it prepared a server that never started: its typed
    /// error line. No failure is counted.
    RunFailed(String),
    /// A nested session that may not start has no server (#1636).
    NotRunning,
}

impl Refusal {
    /// The typed reason, as a consumer would record it.
    pub fn code(&self) -> String {
        match self {
            Self::Closed => "resident: closed".to_owned(),
            Self::NotRetained(state) => format!("resident: not retained ({state})"),
            Self::Busy => "resident: busy".to_owned(),
            Self::Backoff { .. } => "resident: backoff".to_owned(),
            Self::Gated(reason) => format!("resident: gated ({reason})"),
            Self::StartFailed(reason) => format!("resident: start failed ({reason})"),
            Self::NotReady => "resident: not ready".to_owned(),
            Self::Cancelled => "resident: cancelled".to_owned(),
            Self::RunFailed(line) => format!("resident: run failed ({line})"),
            Self::NotRunning => "resident: not running".to_owned(),
        }
    }

    /// The cause a batch run in the server's place records (#1840).
    pub fn fallback(&self) -> ResidentFallback {
        match self {
            Self::StartFailed(reason) if reason.starts_with(MEMORY_BREACH) => {
                ResidentFallback::MemoryLimit
            }
            Self::StartFailed(_) | Self::NotReady => ResidentFallback::StartFailed,
            Self::Backoff { .. } => ResidentFallback::Backoff,
            Self::Gated(_) => ResidentFallback::Gated,
            Self::Closed
            | Self::NotRetained(_)
            | Self::Busy
            | Self::Cancelled
            | Self::RunFailed(_)
            | Self::NotRunning => ResidentFallback::Unavailable,
        }
    }
}

/// One use of a ready server. `complete` returns it ready and clears the failure count; `fail`
/// stops it as a failure; dropping it without either (a cancelled run) stops it, not as a
/// failure, because its protocol state is unknown.
pub struct ResidentLease {
    core: Arc<Core>,
    producer: String,
    server_id: String,
    io: Option<ServerIo>,
    end: Option<LeaseEnd>,
    breach: Arc<OnceLock<String>>,
}

enum LeaseEnd {
    Completed,
    Failed(String),
    /// Stopped, not as a failure: the run cancelled or failed on its own state.
    Discarded(String),
}

impl ResidentLease {
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    pub fn io(&mut self) -> &mut ServerIo {
        self.io.as_mut().expect("a lease holds the server's pipes")
    }

    /// Why the monitor stopped this lease's server, when it was over its memory bound (#1840).
    /// It is set before the server is signalled, so a use that ended because of that stop
    /// always finds it.
    pub fn breach(&self) -> Option<&str> {
        self.breach.get().map(String::as_str)
    }

    pub fn complete(mut self) {
        self.end = Some(LeaseEnd::Completed);
    }

    pub fn fail(mut self, reason: &str) {
        self.end = Some(LeaseEnd::Failed(reason.to_owned()));
    }

    /// Stop the server, not as a failure, for `reason`: its protocol or worktree state is not
    /// known to be clean, but the server did nothing wrong. The stop is asked for before this
    /// returns, so no later acquisition is lent the server.
    pub fn discard(mut self, reason: &str) {
        self.end = Some(LeaseEnd::Discarded(reason.to_owned()));
    }

    /// A handle that asks the monitor to stop this lease's server while the lease is still
    /// held, so a use blocked on the server's output ends: the run was cancelled mid-use
    /// (#1420: that stop is not a failure).
    pub fn stopper(&self) -> LeaseStopper {
        LeaseStopper {
            core: self.core.clone(),
            producer: self.producer.clone(),
            server_id: self.server_id.clone(),
        }
    }
}

/// Stops one lease's server on request; see [`ResidentLease::stopper`].
pub struct LeaseStopper {
    core: Arc<Core>,
    producer: String,
    server_id: String,
}

impl LeaseStopper {
    /// Ask for the stop, which is not a failure. Never blocks on the server.
    pub fn stop(&self, reason: &str) {
        request_stop(
            &self.core,
            &self.producer,
            &self.server_id,
            StopReason::requested(reason),
        );
    }
}

impl Drop for ResidentLease {
    fn drop(&mut self) {
        let core = self.core.clone();
        let mut st = core.lock();
        if st.lent.remove(&self.server_id) == Some(true) {
            // The monitor stopped and recorded it during the use, and left its directory.
            drop(st);
            let _ = core.deps.dirs.remove(&self.producer, &self.server_id);
            return;
        }
        let now = core.deps.clock.instant();
        let now_ms = core.deps.clock.epoch_ms();
        let Some(entry) = st.entries.get_mut(&self.producer) else {
            return;
        };
        let Some(server) = entry
            .server
            .as_mut()
            .filter(|server| server.id == self.server_id && server.phase.is_busy())
        else {
            // The monitor already stopped it, for its deadline or the runtime's end.
            return;
        };
        let expired = matches!(server.phase, Phase::Busy { deadline } if now >= deadline);
        match self.end.take() {
            // A stop already asked for wins; the monitor carries it out.
            _ if server.stop.is_some() => {}
            // The owning transition: a use past its deadline never returns the server ready,
            // even when it ends before the monitor samples it.
            Some(LeaseEnd::Completed) if expired => {
                server.stop = Some(StopReason::failure(USE_TIMED_OUT));
            }
            Some(LeaseEnd::Completed) => {
                server.phase = Phase::Ready;
                server.io = self.io.take();
                server.last_used = now;
                server.last_used_ms = now_ms;
                entry.failures = 0;
                entry.retry_at = None;
            }
            Some(LeaseEnd::Failed(reason)) => server.stop = Some(StopReason::failure(reason)),
            Some(LeaseEnd::Discarded(reason)) => {
                server.stop = Some(StopReason::requested(&reason));
            }
            None => server.stop = Some(StopReason::requested("stopped: use cancelled")),
        }
        st.bump();
        drop(st);
        core.changed.notify_all();
    }
}

// --- State ---

#[derive(Clone, Debug)]
struct StopReason {
    text: String,
    /// Counts toward the back-off.
    failure: bool,
}

impl StopReason {
    fn requested(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            failure: false,
        }
    }

    fn failure(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            failure: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    /// The acquiring run is preparing the directory and spawning.
    Launching,
    /// Spawned; the handshake runs until `deadline`.
    Starting {
        deadline: Instant,
    },
    Ready,
    /// Lent to a run until `deadline`.
    Busy {
        deadline: Instant,
    },
    /// The monitor is stopping it.
    Stopping,
}

impl Phase {
    fn is_busy(self) -> bool {
        matches!(self, Self::Busy { .. })
    }
}

struct Server {
    id: String,
    key: String,
    phase: Phase,
    /// Held by the monitor once spawned; `None` while launching or stopping.
    process: Option<Box<dyn ServerProcess>>,
    /// The pipes while ready.
    io: Option<ServerIo>,
    /// A stop someone asked the monitor for.
    stop: Option<StopReason>,
    identity: Option<ProcessIdentity>,
    started_at_ms: u64,
    last_used: Instant,
    last_used_ms: u64,
    next_sample: Instant,
    rss: u64,
    peak_rss: u64,
    memory_limit: u64,
    /// Set once the monitor finds the server over `memory_limit`; its lease reads it.
    breach: Arc<OnceLock<String>>,
    build_data: Option<String>,
}

#[derive(Clone, Debug)]
struct LastExit {
    at_ms: u64,
    reason: String,
    exit: String,
    group_status: GroupStatus,
    stderr_lines: Vec<String>,
}

#[derive(Default)]
struct Entry {
    server: Option<Server>,
    /// Consecutive failures; a completed use clears them.
    failures: u32,
    retry_at: Option<(Instant, u64)>,
    last_exit: Option<LastExit>,
}

#[derive(Default)]
struct State {
    closed: bool,
    /// The monitor thread could not start: no server ever runs, but the runtime goes on.
    unmonitored: bool,
    /// Bumped by every change the monitor must look at.
    version: u64,
    /// The version the monitor's last pass saw, when that pass stopped nothing.
    evaluated: u64,
    policy: ResidentPolicy,
    entries: BTreeMap<String, Entry>,
    /// The servers lent to a run, by ID, and whether each one's directory is to be removed when
    /// its lease ends: the run reads it after the server's stop too (#1840).
    lent: BTreeMap<String, bool>,
    /// The monitor exited (or never started): the owner closed and every server is gone.
    monitor_done: bool,
    /// How often an acquisition waited for a server, so a test knows that one does.
    #[cfg(test)]
    waits: u64,
}

impl State {
    fn bump(&mut self) {
        self.version += 1;
    }

    fn server_mut(&mut self, producer: &str, id: &str) -> Option<&mut Server> {
        self.entries
            .get_mut(producer)?
            .server
            .as_mut()
            .filter(|server| server.id == id)
    }
}

struct Core {
    deps: Deps,
    state: Mutex<State>,
    changed: Condvar,
}

impl Core {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, State>, timeout: Duration) -> MutexGuard<'a, State> {
        self.changed
            .wait_timeout(guard, timeout)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    fn notify(&self) {
        self.changed.notify_all();
    }
}

// --- Owner ---

/// Mark the owner closed and wake the monitor.
fn close(core: &Core) {
    let mut st = core.lock();
    st.closed = true;
    st.bump();
    drop(st);
    core.notify();
}

/// The monitor thread could not start: the owner lends nothing for as long as the runtime lives.
fn unmonitored(core: &Core) {
    let mut st = core.lock();
    st.unmonitored = true;
    st.closed = true;
    st.monitor_done = true;
    drop(st);
    core.notify();
}

/// Set when the monitor thread ends, however it ends, so a drain never waits for a thread
/// that is gone.
struct MonitorDone(Arc<Core>);

impl Drop for MonitorDone {
    fn drop(&mut self) {
        self.0.lock().monitor_done = true;
        self.0.notify();
    }
}

/// Waits for a closed owner's monitor to stop its servers and exit.
#[derive(Clone)]
pub struct ResidentDrain(Arc<Core>);

impl ResidentDrain {
    /// Close the owner, if it is not already, and wait for its monitor to exit.
    pub fn wait(&self) {
        close(&self.0);
        let mut st = self.0.lock();
        while !st.monitor_done {
            st = self
                .0
                .changed
                .wait(st)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn done(&self) -> bool {
        self.0.lock().monitor_done
    }
}

impl Drop for ResidentOwner {
    /// A runtime dropped without a shutdown still ends its monitor, which stops its servers.
    fn drop(&mut self) {
        self.request_shutdown();
    }
}

/// The checkout's resident servers. Created with the runtime; `start` arms it at activation.
#[derive(Default)]
pub struct ResidentOwner {
    core: OnceLock<Arc<Core>>,
}

impl ResidentOwner {
    /// Sweep crash leftovers and start the monitor. Called once, when the runtime is activated.
    pub(crate) fn start(&self, deps: Deps) {
        sweep(&deps);
        let core = Arc::new(Core {
            deps,
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
        });
        if self.core.set(core.clone()).is_err() {
            return;
        }
        let monitored = core.clone();
        let started = std::thread::Builder::new()
            .name("trellis-resident".to_owned())
            .spawn(move || {
                let _done = MonitorDone(monitored.clone());
                monitor(&monitored);
            });
        if started.is_err() {
            unmonitored(&core);
            let _ = writeln!(std::io::stderr(), "trellis: resident servers unavailable");
        }
    }

    /// Replace the policy (`AutoRunOwner`, after every configuration and approval read).
    /// Servers it no longer allows are stopped by the monitor. Never blocks on a server.
    pub(crate) fn retain(&self, policy: ResidentPolicy) {
        let Some(core) = self.core.get() else {
            return;
        };
        let mut st = core.lock();
        if st.policy != policy {
            st.policy = policy;
            st.bump();
            drop(st);
            core.notify();
        }
    }

    /// Whether the configuration and approval keep a server for `producer`.
    pub(crate) fn retains(&self, producer: &str) -> bool {
        self.core.get().is_some_and(|core| {
            matches!(core.lock().policy.get(producer), Retained::Allowed { .. })
        })
    }

    /// Ask the monitor to stop every server and exit: the runtime is retiring, closing or lost
    /// its root. Never blocks; `ResidentDrain::wait` waits for the cleanup to finish.
    pub fn request_shutdown(&self) {
        if let Some(core) = self.core.get() {
            close(core);
        }
    }

    /// Stop every server and wait until each group is stopped and its record settled, and the
    /// monitor has exited. Blocks for at most the servers' grace and kill waits; never call it
    /// while holding a lock the monitor or a run needs (the registry's, for one).
    pub fn shutdown(&self) {
        self.request_shutdown();
        if let Some(drain) = self.drain() {
            drain.wait();
        }
    }

    /// A handle that outlives the owner and waits for its monitor to finish, so a retired
    /// runtime's cleanup can still be waited for at daemon exit.
    pub fn drain(&self) -> Option<ResidentDrain> {
        self.core.get().cloned().map(ResidentDrain)
    }

    /// Lend `request.producer`'s server to the calling automatic run, starting it if there is
    /// none. Blocks until the server is ready, the run's timeout passes or `cancel` is raised;
    /// a server this call started keeps warming up after a cancel.
    pub fn acquire_server(
        &self,
        request: AcquireRequest,
        cancel: &AtomicBool,
    ) -> Result<ResidentLease, Refusal> {
        let core = self.core.get().ok_or(Refusal::Closed)?.clone();
        let clock = core.deps.clock.clone();
        let deadline = clock.instant() + request.timeout;
        let AcquireRequest {
            producer,
            key,
            memory_bytes,
            timeout,
            prepare,
            handshake,
            build_data,
            start: may_start,
            nested,
        } = request;
        let mut launch = Some((prepare, handshake));
        let mut launched: Option<String> = None;
        // The breach marker of the start this call waits for, whichever run launched it. A
        // server that was ready or already being stopped when this call came is an earlier
        // run's failure.
        let mut awaited: Option<Arc<OnceLock<String>>> = None;
        let mut st = core.lock();
        loop {
            if st.unmonitored {
                // A cancelled run ends here too: it uses no batch command (#2001).
                if cancel.load(Ordering::SeqCst) {
                    return Err(Refusal::Cancelled);
                }
                return Err(Refusal::StartFailed("monitor".to_owned()));
            }
            if st.closed {
                return Err(Refusal::Closed);
            }
            let (battery_gate, load_gate) = match st.policy.get(&producer) {
                Retained::Allowed {
                    battery_gate,
                    load_gate,
                    ..
                } => (*battery_gate, *load_gate),
                other => return Err(Refusal::NotRetained(state_name(other).to_owned())),
            };
            let now = clock.instant();
            let entry = st.entries.entry(producer.clone()).or_default();
            if let Some(server) = entry.server.as_ref().filter(|server| {
                server.key == key
                    && server.stop.is_none()
                    && matches!(server.phase, Phase::Launching | Phase::Starting { .. })
            }) {
                awaited = Some(server.breach.clone());
            }
            // Cancel and the deadline are checked before every transition this call owns: a
            // cancelled or expired run neither starts a server nor takes a ready one.
            if cancel.load(Ordering::SeqCst) {
                return Err(Refusal::Cancelled);
            }
            if let Some(id) = &launched
                && entry.server.as_ref().is_none_or(|server| &server.id != id)
            {
                // The server this call started is gone: it failed or its start was abandoned.
                let reason = entry
                    .last_exit
                    .as_ref()
                    .map_or_else(|| format!("server {id} stopped"), |e| e.reason.clone());
                return Err(not_lent(&awaited, Refusal::StartFailed(reason)));
            }
            if now >= deadline {
                // A server this call started that is not ready by the deadline failed to start:
                // ask for its stop unless the monitor is already stopping it.
                let ours = entry.server.as_mut().filter(|server| {
                    launched.as_ref() == Some(&server.id) && !matches!(server.phase, Phase::Ready)
                });
                let Some(server) = ours else {
                    return Err(not_lent(&awaited, Refusal::NotReady));
                };
                if !matches!(server.phase, Phase::Stopping) {
                    server
                        .stop
                        .get_or_insert(StopReason::failure(START_TIMED_OUT));
                    st.bump();
                    drop(st);
                    core.notify();
                }
                let refusal = Refusal::StartFailed(START_TIMED_OUT.to_owned());
                return Err(not_lent(&awaited, refusal));
            }
            match entry.server.as_mut() {
                None => {
                    if !may_start {
                        return Err(not_lent(&awaited, Refusal::NotRunning));
                    }
                    if let Some((at, at_ms)) = entry.retry_at
                        && now < at
                    {
                        let refusal = Refusal::Backoff { until_ms: at_ms };
                        return Err(not_lent(&awaited, refusal));
                    }
                    if let Some(gate) = gated(&*core.deps.probes, battery_gate, load_gate) {
                        return Err(Refusal::Gated(gate.reason()));
                    }
                    let room = match nested {
                        Some(nested) => make_room(&mut st, &producer, nested.cap),
                        None => Room::Free,
                    };
                    if room == Room::Busy {
                        return Err(Refusal::Busy);
                    }
                    if room == Room::Wait {
                        // A sibling's teardown is not confirmed yet: the monitor's record of
                        // its stop signals the owner, and this loop looks again.
                        core.notify();
                        st = core.wait(st, CANCEL_TICK);
                        continue;
                    }
                    let entry = st.entries.entry(producer.clone()).or_default();
                    let Some((prepare, handshake)) = launch.take() else {
                        return Err(Refusal::NotReady);
                    };
                    let id = Uuid::new_v4().simple().to_string();
                    let breach = Arc::<OnceLock<String>>::default();
                    awaited = Some(breach.clone());
                    entry.server = Some(Server {
                        id: id.clone(),
                        key: key.clone(),
                        phase: Phase::Launching,
                        process: None,
                        io: None,
                        stop: None,
                        identity: None,
                        started_at_ms: clock.epoch_ms(),
                        last_used: now,
                        last_used_ms: clock.epoch_ms(),
                        next_sample: now,
                        rss: 0,
                        peak_rss: 0,
                        memory_limit: memory_bytes,
                        breach,
                        build_data: build_data.clone(),
                    });
                    st.bump();
                    drop(st);
                    core.notify();
                    let start = Start {
                        producer: &producer,
                        id: &id,
                        key: &key,
                        deadline,
                        cancel,
                    };
                    if let Some(refusal) = launch_server(&core, &start, prepare, handshake) {
                        return Err(refusal);
                    }
                    launched = Some(id);
                    st = core.lock();
                    continue;
                }
                Some(server) if server.key != key => {
                    // A busy server whose stop is already asked for is waited out: it is going.
                    if server.phase.is_busy() && server.stop.is_none() {
                        return Err(Refusal::Busy);
                    }
                    if server.stop.is_none() {
                        server.stop = Some(StopReason::requested("stopped: superseded server"));
                        st.bump();
                        core.notify();
                    }
                }
                Some(server) => match server.phase {
                    Phase::Ready if server.stop.is_none() => {
                        server.phase = Phase::Busy {
                            deadline: now + timeout,
                        };
                        let io = server.io.take();
                        let id = server.id.clone();
                        let breach = server.breach.clone();
                        st.lent.insert(id.clone(), false);
                        st.bump();
                        drop(st);
                        core.notify();
                        return Ok(ResidentLease {
                            core,
                            producer,
                            server_id: id,
                            io,
                            end: None,
                            breach,
                        });
                    }
                    // A use ended with a stop the monitor has not carried out yet, such as a
                    // discarded lease (#1419: a restart after an inputs change): wait for it.
                    Phase::Busy { .. } if server.stop.is_none() => return Err(Refusal::Busy),
                    _ => {}
                },
            }
            #[cfg(test)]
            {
                st.waits += 1;
                core.notify();
            }
            st = core.wait(st, CANCEL_TICK);
        }
    }

    /// Test hook: force a monitor pass at the clock's current time and wait until a pass has
    /// seen every change so far and had nothing left to stop.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        let core = self.core.get().expect("started");
        let mut st = core.lock();
        st.bump();
        core.notify();
        // Every monitor pass signals `changed`; the bound is a hang backstop only.
        let (_st, waited) = core
            .changed
            .wait_timeout_while(st, crate::testing::HANG_BACKSTOP, |st| {
                !st.monitor_done && st.evaluated != st.version
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!waited.timed_out(), "the resident monitor did not settle");
    }

    /// Test hook: ask for a monitor pass at the clock's current time without waiting for it, for
    /// a test that holds the stop the pass starts.
    #[cfg(test)]
    pub(crate) fn nudge(&self) {
        let core = self.core.get().expect("started");
        core.lock().bump();
        core.notify();
    }

    /// Test hook: start `acquire` and return once it waits for a server.
    #[cfg(test)]
    pub(crate) fn once_waiting<T>(&self, acquire: impl FnOnce() -> T) -> T {
        let core = self.core.get().expect("started");
        let before = core.lock().waits;
        let started = acquire();
        let (_st, waited) = core
            .changed
            .wait_timeout_while(core.lock(), crate::testing::HANG_BACKSTOP, |st| {
                st.waits == before
            })
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!waited.timed_out(), "no acquisition waited");
        started
    }

    /// Test hook: the monitor thread could not start.
    #[cfg(test)]
    pub(crate) fn lose_monitor(&self) {
        unmonitored(self.core.get().expect("started"));
    }

    /// Test hook: whether the monitor has exited.
    #[cfg(test)]
    pub(crate) fn monitor_done(&self) -> bool {
        self.core.get().is_some_and(|core| core.lock().monitor_done)
    }

    /// `resident` of one producer in `producer status`.
    pub fn status(&self, producer: &str) -> Value {
        let Some(core) = self.core.get() else {
            return status_json(&Retained::Off, None, None);
        };
        let st = core.lock();
        let now = core.deps.clock.instant();
        let backoff_until = st
            .entries
            .get(producer)
            .and_then(|entry| entry.retry_at)
            .filter(|(at, _)| now < *at)
            .map(|(_, at_ms)| at_ms);
        status_json(
            st.policy.get(producer),
            st.entries.get(producer),
            backoff_until,
        )
    }
}

/// `refusal`, unless the server this acquisition waited for was stopped at its memory bound:
/// then that is why nothing was lent (#1840). The monitor sets the marker under the owner's
/// lock before it stops the server, so no refusal can miss it.
fn not_lent(awaited: &Option<Arc<OnceLock<String>>>, refusal: Refusal) -> Refusal {
    match awaited.as_ref().and_then(|breach| breach.get()) {
        Some(reason) => Refusal::StartFailed(reason.clone()),
        None => refusal,
    }
}

fn state_name(retained: &Retained) -> &'static str {
    match retained {
        Retained::Off => "off",
        Retained::InvalidConfig(_) => "invalidConfig",
        Retained::NeedsApproval(_) => "needsApproval",
        Retained::Allowed { .. } => "allowed",
    }
}

fn gated(probes: &dyn Probes, battery_gate: bool, load_gate: bool) -> Option<Gate> {
    let config = super::auto_config::AutoConfig {
        battery_gate,
        load_gate,
        ..Default::default()
    };
    auto_gate::check(&config, probes)
}

fn status_json(retained: &Retained, entry: Option<&Entry>, backoff_until: Option<u64>) -> Value {
    let server = entry.and_then(|entry| entry.server.as_ref());
    let last_exit = entry.and_then(|entry| entry.last_exit.as_ref());
    let (enabled, state, reason): (bool, &str, Option<String>) = match retained {
        Retained::Off => (false, "off", None),
        Retained::InvalidConfig(reason) => (false, "invalidConfig", Some(reason.clone())),
        Retained::NeedsApproval(reason) => (true, "needsApproval", Some(reason.clone())),
        Retained::Allowed { .. } => match server.map(|server| (server.phase, &server.stop)) {
            Some((Phase::Launching | Phase::Starting { .. }, _)) => (true, "starting", None),
            Some((Phase::Ready, None)) => (true, "ready", None),
            Some((Phase::Busy { .. }, None)) => (true, "busy", None),
            Some((_, stop)) => (true, "stopped", stop.as_ref().map(|stop| stop.text.clone())),
            None => (
                true,
                if backoff_until.is_some() {
                    "backoff"
                } else {
                    "stopped"
                },
                last_exit.map(|exit| exit.reason.clone()),
            ),
        },
    };
    let idle_stop_at = match (retained, server) {
        (Retained::Allowed { idle, .. }, Some(server)) if matches!(server.phase, Phase::Ready) => {
            Some(server.last_used_ms + idle.as_millis() as u64)
        }
        _ => None,
    };
    json!({
        "enabled": enabled,
        "state": state,
        "reason": reason,
        "serverId": server.map(|server| server.id.clone()),
        "processId": server.and_then(|server| server.identity).map(|identity| identity.pgid),
        "startedAt": server.map(|server| server.started_at_ms),
        "lastUsedAt": server.map(|server| server.last_used_ms),
        "idleStopAt": idle_stop_at,
        "rssBytes": server.map(|server| server.rss),
        "peakRssBytes": server.map(|server| server.peak_rss),
        "memoryLimitBytes": server.map(|server| server.memory_limit),
        "consecutiveFailures": entry.map_or(0, |entry| entry.failures),
        "nextStartAt": backoff_until,
        "lastExit": last_exit.map(|exit| json!({
            "at": exit.at_ms,
            "reason": exit.reason,
            "exit": exit.exit,
            "groupStatus": exit.group_status,
            "stderrLines": exit.stderr_lines,
        })),
    })
}

/// What one start is for: the acquiring run's producer, server, key, deadline and cancel flag.
struct Start<'a> {
    producer: &'a str,
    id: &'a str,
    key: &'a str,
    deadline: Instant,
    cancel: &'a AtomicBool,
}

/// Make room for one more nested session of `session`'s producer (#1636): when `cap` sibling
/// sessions hold a server that is not stopping, the least recently used ready one is asked to
/// stop. `false` when every sibling is busy, so none can be stopped.
fn make_room(st: &mut State, session: &str, cap: usize) -> Room {
    let producer = policy_name(session);
    // Every sibling that has a server counts, launching or stopping included: a server is gone
    // only once the monitor records its stop and clears the entry.
    let mut live = 0;
    let mut going = false;
    let mut oldest: Option<(Instant, String)> = None;
    for (name, entry) in &st.entries {
        if name == session || !is_nested(name) || policy_name(name) != producer {
            continue;
        }
        let Some(server) = entry.server.as_ref() else {
            continue;
        };
        live += 1;
        going |= server.stop.is_some() || matches!(server.phase, Phase::Stopping);
        if matches!(server.phase, Phase::Ready)
            && server.stop.is_none()
            && oldest
                .as_ref()
                .is_none_or(|(used, _)| server.last_used < *used)
        {
            oldest = Some((server.last_used, name.clone()));
        }
    }
    if live < cap {
        return Room::Free;
    }
    // A stop already under way frees the slot this start needs: wait for it rather than evict
    // another warm session.
    if going {
        return Room::Wait;
    }
    if let Some((_, name)) = oldest {
        if let Some(server) = st.entries.get_mut(&name).and_then(|e| e.server.as_mut()) {
            server.stop = Some(StopReason::requested("stopped: nested session cap"));
        }
        st.bump();
        return Room::Wait;
    }
    Room::Busy
}

/// Why a prepared start must not spawn: the owner closed, the producer is no longer retained,
/// a stop was asked for, the run was cancelled or its deadline passed. `None` lets it spawn.
/// Read under the owner's lock just before the spawn.
fn start_refused(core: &Core, start: &Start<'_>) -> Option<StopReason> {
    let mut st = core.lock();
    let closed = st.closed;
    let retained = matches!(st.policy.get(start.producer), Retained::Allowed { .. });
    let server = st.server_mut(start.producer, start.id)?;
    if closed {
        return Some(StopReason::requested("stopped: runtime closing"));
    }
    // The policy may have changed while preparing: the monitor does not look at a server that
    // has no process yet, so this is the check that keeps it from being spawned.
    if !retained {
        return Some(StopReason::requested("stopped: not retained"));
    }
    if let Some(stop) = server.stop.take() {
        return Some(stop);
    }
    if start.cancel.load(Ordering::SeqCst) {
        return Some(StopReason::requested("stopped: start cancelled"));
    }
    if core.deps.clock.instant() >= start.deadline {
        return Some(StopReason::failure(START_TIMED_OUT));
    }
    None
}

/// Record a start that ended before its server could run. Its directory goes when nothing
/// was spawned, or when what was spawned is proven gone.
fn abandon_start(core: &Core, start: &Start<'_>, reason: StopReason, spawned: Option<Stopped>) {
    let stopped = match spawned {
        Some(stopped) => {
            release_dir(&core.deps, start.producer, start.id, &stopped);
            stopped
        }
        None => {
            let _ = core.deps.dirs.remove(start.producer, start.id);
            Stopped::default()
        }
    };
    let mut st = core.lock();
    record_stop(
        &mut st,
        &core.deps,
        start.producer,
        start.id,
        reason,
        stopped,
    );
    drop(st);
    core.notify();
}

/// Prepare, spawn and record the server, then start its handshake. Runs on the acquiring run's
/// thread without the owner's lock. Cancel and the deadline are checked again once preparing
/// is done, before anything is spawned, and the deadline once more when the spawned server is
/// installed; a run cancelled after the spawn leaves the warm-up running (owner ruling,
/// 2026-11-30). A failure counts toward the back-off.
fn launch_server(
    core: &Arc<Core>,
    start: &Start<'_>,
    prepare: Prepare,
    handshake: Handshake,
) -> Option<Refusal> {
    let deps = &core.deps;
    let (producer, id) = (start.producer, start.id);
    let record = |state: &str, process: Option<ProcessIdentity>| ServerRecord {
        server_id: id.to_owned(),
        producer: producer.to_owned(),
        key: start.key.to_owned(),
        process,
        started_at: deps.clock.epoch_ms(),
        state: state.to_owned(),
    };
    // `preparing` proves to a later sweep that nothing was spawned yet; a directory without a
    // record never got this far.
    let prepared = deps.dirs.create(producer, id).and_then(|dir| {
        deps.dirs.write_record(&record(PREPARING, None))?;
        prepare(&dir)
    });
    let spec = match prepared {
        Ok(spec) => spec,
        // The run's own state failed before anything started: not the server's failure.
        Err(error) if error.downcast_ref::<RunStateError>().is_some() => {
            let line = error.to_string();
            let class = line.split(':').next().unwrap_or_default().to_owned();
            let reason = StopReason::requested(&format!("stopped: run failed ({class})"));
            abandon_start(core, start, reason, None);
            return Some(Refusal::RunFailed(line));
        }
        // The run was cancelled (a supersession, say) while it prepared: the error is the
        // cancel's, not the server's. The acquisition then refuses as cancelled.
        Err(error)
            if start.cancel.load(Ordering::SeqCst)
                || super::run::typed_code(&error).0 == "cancelled" =>
        {
            abandon_start(
                core,
                start,
                StopReason::requested("stopped: start cancelled"),
                None,
            );
            return Some(Refusal::Cancelled);
        }
        Err(error) => {
            let code = super::run::typed_code(&error).0;
            let reason = StopReason::failure(format!("start failed: {code}"));
            abandon_start(core, start, reason, None);
            return None;
        }
    };
    if let Some(reason) = start_refused(core, start) {
        abandon_start(core, start, reason, None);
        return None;
    }
    // From here a crash may leave a process the record cannot name: a sweep keeps it.
    if let Err(error) = deps.dirs.write_record(&record(SPAWNING, None)) {
        let code = super::run::typed_code(&error).0;
        let reason = StopReason::failure(format!("start failed: {code}"));
        abandon_start(core, start, reason, None);
        return None;
    }
    // The marker's durable write takes time: the owning check is repeated after it,
    // immediately before the spawn.
    if let Some(reason) = start_refused(core, start) {
        abandon_start(core, start, reason, None);
        return None;
    }
    let mut process = match deps.spawner.spawn(&spec) {
        Ok(process) => process,
        Err(error) => {
            let code = super::run::typed_code(&error).0;
            let reason = StopReason::failure(format!("start failed: {code}"));
            abandon_start(core, start, reason, None);
            return None;
        }
    };
    if let Err(error) = deps
        .dirs
        .write_record(&record(RUNNING, Some(process.identity())))
    {
        let code = super::run::typed_code(&error).0;
        let stopped = process.stop();
        let reason = StopReason::failure(format!("start failed: {code}"));
        abandon_start(core, start, reason, Some(stopped));
        return None;
    }
    let io = process.take_io();
    let mut st = core.lock();
    let now = deps.clock.instant();
    let Some(server) = st.server_mut(producer, id) else {
        // Not reachable while this call owns the launch; stop what was spawned regardless.
        drop(st);
        let stopped = process.stop();
        release_dir(deps, producer, id, &stopped);
        return None;
    };
    server.identity = Some(process.identity());
    server.process = Some(process);
    server.phase = Phase::Starting {
        deadline: start.deadline,
    };
    server.next_sample = now;
    // The spawn itself may have crossed the deadline: the monitor stops it, and no
    // handshake makes it ready.
    let expired = now >= start.deadline;
    if expired {
        server
            .stop
            .get_or_insert(StopReason::failure(START_TIMED_OUT));
    }
    st.bump();
    drop(st);
    core.notify();
    if expired {
        return None;
    }

    let Some(mut io) = io else {
        request_stop(
            core,
            producer,
            id,
            StopReason::failure("start failed: pipes"),
        );
        return None;
    };
    let starter = core.clone();
    let (producer_name, server_id) = (producer.to_owned(), id.to_owned());
    let started = std::thread::Builder::new()
        .name("trellis-resident-start".to_owned())
        .spawn(move || {
            let result = handshake(&mut io);
            let core = starter;
            let mut st = core.lock();
            let now = core.deps.clock.instant();
            let now_ms = core.deps.clock.epoch_ms();
            if let Some(server) = st.server_mut(&producer_name, &server_id)
                && let Phase::Starting { deadline } = server.phase
            {
                match result {
                    // A stop already asked for wins; the monitor carries it out.
                    _ if server.stop.is_some() => {}
                    // The owning transition: a handshake that ends after the deadline never
                    // makes the server ready, even before the monitor samples it.
                    Ok(()) if now >= deadline => {
                        server.stop = Some(StopReason::failure(START_TIMED_OUT));
                    }
                    Ok(()) => {
                        server.phase = Phase::Ready;
                        server.io = Some(io);
                        server.last_used = now;
                        server.last_used_ms = now_ms;
                    }
                    Err(_) => {
                        server.stop = Some(StopReason::failure("start failed: handshake"));
                    }
                }
                st.bump();
            }
            drop(st);
            core.notify();
        });
    if started.is_err() {
        request_stop(
            core,
            producer,
            id,
            StopReason::failure("start failed: handshake thread"),
        );
    }
    None
}

/// Remove a stopped server's directory only when its group is proven empty. A group that
/// `Survived` or is `Unknown` keeps `server.json` and the worktree, so the next activation's
/// sweep finds the leftover by its recorded group (#624).
fn release_dir(deps: &Deps, producer: &str, id: &str, stopped: &Stopped) {
    if stopped.group_status == GroupStatus::Empty {
        let _ = deps.dirs.remove(producer, id);
    }
}

fn request_stop(core: &Core, producer: &str, id: &str, reason: StopReason) {
    let mut st = core.lock();
    if let Some(server) = st.server_mut(producer, id) {
        server.stop.get_or_insert(reason);
        st.bump();
    }
    drop(st);
    core.notify();
}

/// Record that server `id` is gone, and why.
fn record_stop(
    st: &mut State,
    deps: &Deps,
    producer: &str,
    id: &str,
    reason: StopReason,
    stopped: Stopped,
) {
    let now = deps.clock.instant();
    let now_ms = deps.clock.epoch_ms();
    let entry = st.entries.entry(producer.to_owned()).or_default();
    if entry.server.as_ref().is_some_and(|server| server.id == id) {
        entry.server = None;
    }
    let exit = failure::exit_label(&stopped.exit);
    let text = if reason.failure && reason.text == "exited" {
        format!("exited: {exit}")
    } else {
        reason.text
    };
    if reason.failure {
        entry.failures = entry.failures.saturating_add(1);
        let wait = backoff(entry.failures);
        entry.retry_at = Some((now + wait, now_ms + wait.as_millis() as u64));
    }
    entry.last_exit = Some(LastExit {
        at_ms: now_ms,
        reason: text,
        exit,
        group_status: stopped.group_status,
        stderr_lines: failure::last_lines(&stopped.stderr_tail),
    });
    st.bump();
}

// --- Monitor ---

/// How the stop reason of a server over its memory bound starts.
const MEMORY_BREACH: &str = "limit_exceeded: producer memory";

/// The stop reason of a server over its memory bound: the bound and the option that raises it
/// (#1840). An automatic run takes its bound from the approval, which a manual run writes.
fn memory_breach(limit_bytes: u64) -> String {
    format!(
        "{MEMORY_BREACH} over {} MiB; raise it with --memory-mib on a manual run",
        limit_bytes / (1024 * 1024)
    )
}

/// The reason `server` must stop now, or `None`, with the next time it must be looked at.
fn check(
    server: &mut Server,
    closed: bool,
    retained: &Retained,
    sample: Duration,
    now: Instant,
    next: &mut Option<Instant>,
) -> Option<StopReason> {
    if closed {
        return Some(StopReason::requested("stopped: runtime closing"));
    }
    if let Some(stop) = server.stop.take() {
        return Some(stop);
    }
    let Retained::Allowed { idle, .. } = retained else {
        return Some(StopReason::requested("stopped: not retained"));
    };
    let process = server.process.as_mut()?;
    if process.exited() {
        return Some(StopReason::failure("exited"));
    }
    if now >= server.next_sample {
        let rss = process.resident_bytes();
        server.rss = rss;
        server.peak_rss = server.peak_rss.max(rss);
        server.next_sample = now + sample;
        if rss > server.memory_limit {
            let reason = memory_breach(server.memory_limit);
            let _ = server.breach.set(reason.clone());
            return Some(StopReason::failure(reason));
        }
    }
    let deadline = match server.phase {
        Phase::Ready => Some((server.last_used + *idle, StopReason::requested("idle"))),
        Phase::Starting { deadline } => {
            Some((deadline, StopReason::failure("start failed: timed_out")))
        }
        Phase::Busy { deadline } => Some((deadline, StopReason::failure("timed_out"))),
        Phase::Launching | Phase::Stopping => None,
    };
    let mut earliest = |at: Instant| *next = Some(next.map_or(at, |next| next.min(at)));
    if let Some((at, reason)) = deadline {
        if now >= at {
            return Some(reason);
        }
        earliest(at);
    }
    earliest(server.next_sample);
    None
}

fn monitor(core: &Arc<Core>) {
    let deps = &core.deps;
    loop {
        let mut st = core.lock();
        let seen = st.version;
        let now = deps.clock.instant();
        let closed = st.closed;
        let policy = st.policy.clone();
        let mut next = None;
        let mut stops = Vec::new();
        for (producer, entry) in &mut st.entries {
            let Some(server) = entry.server.as_mut() else {
                continue;
            };
            if server.process.is_none() {
                // Launching: it is looked at once it is installed, which bumps the version.
                continue;
            }
            let retained = policy.get(producer);
            if let Some(reason) = check(server, closed, retained, deps.sample, now, &mut next) {
                server.phase = Phase::Stopping;
                server.io = None;
                if let Some(process) = server.process.take() {
                    let build_data = server.build_data.clone();
                    stops.push((
                        producer.clone(),
                        server.id.clone(),
                        process,
                        reason,
                        build_data,
                    ));
                }
            }
        }
        let quiet = closed && st.entries.values().all(|entry| entry.server.is_none());
        if stops.is_empty() {
            st.evaluated = seen;
        }
        drop(st);
        core.notify();
        if !stops.is_empty() {
            // Stopping takes up to the grace and kill wait: never under the lock.
            for (producer, id, process, reason, build_data) in stops {
                let stopped = process.stop();
                // A clean stop keeps the build data, before the directory goes and before a
                // waiting acquisition can start the next server (#1419 A5).
                if let Some(key) = &build_data
                    && !reason.failure
                    && stopped.group_status == GroupStatus::Empty
                    && let Err(error) = deps.dirs.keep_build_data(&producer, &id, key)
                {
                    let _ = writeln!(
                        std::io::stderr(),
                        "trellis: resident build data not kept: {error:#}"
                    );
                }
                let mut st = core.lock();
                match st.lent.get_mut(&id) {
                    Some(remove) => *remove = stopped.group_status == GroupStatus::Empty,
                    None => {
                        drop(st);
                        release_dir(deps, &producer, &id, &stopped);
                        st = core.lock();
                    }
                }
                record_stop(&mut st, deps, &producer, &id, reason, stopped);
                drop(st);
                core.notify();
            }
            continue;
        }
        if quiet {
            // `MonitorDone` marks the exit.
            return;
        }
        let mut st = core.lock();
        while st.version == seen {
            match next {
                None => {
                    st = core
                        .changed
                        .wait(st)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Some(at) => {
                    let left = at.saturating_duration_since(deps.clock.instant());
                    if left.is_zero() {
                        break;
                    }
                    st = core.wait(st, left);
                    break;
                }
            }
        }
    }
}

/// Crash recovery at activation (T06 as amended by #1420). A leftover is removed only with
/// proof that no server of it can be running: no `server.json` (the directory was created and
/// nothing else happened), a `preparing` record naming no group (nothing was spawned), or a
/// `running` or `abandoned` record whose positive group ID no process has any more (a signal-0
/// probe that delivers nothing). A record that cannot be
/// read, does not parse or names no group after a spawn may have happened is kept, as is the
/// worktree; a live group's record is marked `abandoned`. No group is ever signalled (#624):
/// a server exits when its stdin closes, which the crash did.
fn sweep(deps: &Deps) {
    let leftovers = match deps.dirs.leftovers() {
        Ok(leftovers) => leftovers,
        // Unsafe or unreadable state is refused and left as it is (T02); the sweep says so.
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "trellis: resident sweep refused: {error:#}"
            );
            return;
        }
    };
    for (producer, id, read) in leftovers {
        let record = match read {
            ResidentRecord::Absent => {
                let _ = deps.dirs.remove(&producer, &id);
                continue;
            }
            ResidentRecord::Unreadable => continue,
            ResidentRecord::Present(bytes) => {
                match serde_json::from_slice::<ServerRecord>(&bytes) {
                    Ok(record) if record.producer == producer && record.server_id == id => record,
                    // Malformed or another server's: nothing is proven.
                    _ => continue,
                }
            }
        };
        // Only these exact combinations prove anything; any other (an unknown state, a
        // group named before a spawn, none named after one, or a group ID that is not
        // positive) is accidental corruption: kept, never probed and never removed.
        let state = record.state.clone();
        match (state.as_str(), record.process) {
            (PREPARING, None) => {
                let _ = deps.dirs.remove(&producer, &id);
            }
            (RUNNING | ABANDONED, Some(process)) if process.pgid > 0 => {
                if !deps.spawner.group_exists(process.pgid) {
                    let _ = deps.dirs.remove(&producer, &id);
                } else if state == RUNNING {
                    let _ = deps.dirs.write_record(&ServerRecord {
                        state: ABANDONED.to_owned(),
                        ..record
                    });
                }
            }
            _ => {}
        }
    }
}

// --- Daemon implementations ---

struct ProcessSpawner;

impl Spawner for ProcessSpawner {
    fn spawn(&self, spec: &ProducerSpec) -> Result<Box<dyn ServerProcess>> {
        let limits = exec::Limits::default();
        #[cfg(feature = "test-support")]
        let limits = limits.with_test_overrides();
        Ok(Box::new(exec::spawn_resident(spec, &limits)?))
    }

    fn group_exists(&self, pgid: i32) -> bool {
        crate::process_info::group_exists(pgid)
    }
}

impl ServerProcess for ResidentProcess {
    fn identity(&self) -> ProcessIdentity {
        ResidentProcess::identity(self)
    }

    fn take_io(&mut self) -> Option<ServerIo> {
        let (stdin, stdout) = ResidentProcess::take_io(self)?;
        Some(ServerIo {
            input: Box::new(stdin),
            output: Box::new(BufReader::new(stdout)),
        })
    }

    fn exited(&mut self) -> bool {
        ResidentProcess::exited(self)
    }

    fn resident_bytes(&mut self) -> u64 {
        ResidentProcess::resident_bytes(self)
    }

    fn stop(self: Box<Self>) -> Stopped {
        let stopped = ResidentProcess::stop(*self);
        Stopped {
            exit: stopped.exit,
            group_status: stopped.group_status,
            stderr_tail: stopped.stderr_tail,
        }
    }
}

/// The checkout's producer state directory, by location only.
pub(crate) struct StateDirs(pub(crate) StateLocation);

impl StateDirs {
    fn open(&self) -> Result<StateDir> {
        self.0.open()
    }

    fn existing(&self) -> Result<Option<StateDir>> {
        self.0.existing()
    }
}

impl ServerDirs for StateDirs {
    fn create(&self, producer: &str, server_id: &str) -> Result<PathBuf> {
        self.open()?.create_resident_dir(producer, server_id)
    }

    fn write_record(&self, record: &ServerRecord) -> Result<()> {
        self.open()?.write_resident_record(
            &record.producer,
            &record.server_id,
            &serde_json::to_vec(record)?,
        )
    }

    fn remove(&self, producer: &str, server_id: &str) -> Result<()> {
        match self.existing()? {
            Some(state) => state.remove_resident_dir(producer, server_id),
            None => Ok(()),
        }
    }

    fn leftovers(&self) -> Result<Vec<Leftover>> {
        match self.existing()? {
            Some(state) => state.resident_dirs(),
            None => Ok(Vec::new()),
        }
    }

    fn keep_build_data(&self, producer: &str, server_id: &str, key: &str) -> Result<()> {
        use super::state::{BUILD_DATA_MAX_BYTES, BuildDataStage, no_build_data_fault};
        let state = self.open()?;
        let target = state.resident_dir(producer, server_id)?.join("target");
        match state.stage_build_data(
            producer,
            key,
            &target,
            BUILD_DATA_MAX_BYTES,
            &no_build_data_fault,
        )? {
            BuildDataStage::Staged(mut staged) => staged.commit(&no_build_data_fault),
            BuildDataStage::Absent | BuildDataStage::TooLarge => Ok(()),
        }
    }
}
