//! The checkout's automatic producer re-runs (#660). One `AutoRunOwner` per active checkout
//! runtime watches the published head, and starts an approved, opted-in producer through the
//! daemon's own run path once the head has been quiet. It is not a writer and adds no
//! cross-process state: a run it starts enters the FIFO exactly as a manual run's import does.
//!
//! The owner decides from published state on every state-signal wake (`decide`, pure). It has at
//! most one launch in flight, learns of its end through a tagged outcome the run thread stores
//! before it wakes the owner, and never touches the producer slot, a lease or a process itself:
//! the registry implements `AutoRunRuntime::launch`, the only automatic caller of `start_run`.

use super::TrustProfile;
use super::approval::{self, Approval, ApprovalRead};
use super::auto_config::{self, AutoConfig, ConfigState};
use super::auto_gate::{self, Gate, Probes};
use super::detect::DriverCheck;
use super::profiles::{Stub, Target};
use super::resident::{ResidentPolicy, Retained};
use super::run::{AutoCancel, HEAD_CHANGED, SupersedeToken, test_hook};
use super::state::{RunOrigin, RunRecord, StateDir, now_millis};
use crate::model::IndexPin;
use crate::store::{AutoRunHead, Store};
use anyhow::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// The owner's liveness backstop and the hold after a non-start: the one piece of polling. No
/// signal exists for `.trellis`, which is never captured, and a timeout is never proof.
const BACKSTOP: Duration = Duration::from_secs(60);

/// The first wait before a failed index read is tried again; it doubles up to the backstop.
/// Contention with a CLI process's index work ends with no signal to this process.
const READ_RETRY: Duration = Duration::from_secs(1);

// --- Seams ---

/// The checkout runtime as the owner sees it. Implemented by `AutoHost` in
/// `src/daemon/registry.rs`, the only file that may call `start_run`.
pub(crate) trait AutoRunRuntime: Send + Sync + 'static {
    /// The runtime and its resources are still present.
    fn alive(&self) -> bool;
    /// The runtime is `Ready`.
    fn phase_ready(&self) -> bool;
    /// FIFO work or a watcher batch is pending.
    fn intent_pending(&self) -> bool;
    /// Who holds this runtime's producer slot.
    fn active_origin(&self) -> Option<RunOrigin>;
    /// Ask the automatic run carrying `token` to end because the head moved on.
    fn supersede(&self, token: &SupersedeToken) -> AutoCancel;
    fn state_version(&self) -> u64;
    /// Return once the state version differs from `seen`, or at `timeout`.
    fn wait_state_change(&self, seen: u64, timeout: Duration);
    /// Bump the state signal.
    fn wake(&self);
    /// Run `request` to its end. Blocking.
    fn launch(&self, request: LaunchRequest) -> LaunchOutcome;
    /// Tell the checkout's resident servers which producers they may keep (#1420). Called after
    /// every configuration and approval read; it never blocks on a server.
    fn retain_resident(&self, policy: ResidentPolicy) {
        let _ = policy;
    }
}

/// What the owner reads: the published head, the configuration, the approvals and the run
/// records. Implemented by `StoreSources`; faked in the unit tests.
pub(crate) trait AutoRunSources: Send + Sync + 'static {
    fn pin(&self) -> Result<IndexPin>;
    /// The head and which of `producers` are due at it.
    fn head(&self, producers: &[&str]) -> Result<AutoRunHead>;
    fn config(&self) -> ConfigState;
    fn approval(&self, producer: &str) -> ApprovalRead;
    fn seed(&self) -> BTreeMap<String, Seed>;
    /// Whether run `run_id`, which wrote `producer`'s selected full batch at `pin`, was a manual
    /// run under `trust` with the settings an automatic run would use there (#1834). `None`: its
    /// record could not be read this time, so it isn't due but is asked again. An error is
    /// storage contention: nothing starts until it is answered.
    fn repeats_manual_run(
        &self,
        producer: &str,
        run_id: &str,
        trust: TrustProfile,
        pin: IndexPin,
    ) -> Result<Option<bool>>;
    /// `producer`'s resident driver is present and qualified now (#1834).
    fn resident_driver(&self, producer: &str) -> bool;
}

pub(crate) trait Clock: Send + Sync {
    fn instant(&self) -> Instant;
    fn epoch_ms(&self) -> u64;
}

pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn instant(&self) -> Instant {
        Instant::now()
    }

    fn epoch_ms(&self) -> u64 {
        now_millis()
    }
}

pub(crate) struct LaunchRequest {
    pub approval: Approval,
    /// The native revision id the decision was made at; the run is refused if the head moved.
    pub expected_revision: String,
    pub token: SupersedeToken,
    /// The run must emit a full batch: its selected delta's base is due reconciliation (#1416).
    pub full: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LaunchOutcome {
    /// The runtime could not take a run: not `Ready`, retiring or its root changed.
    NotReady,
    /// The head moved before the run could start.
    HeadMoved,
    /// Another run holds the slot.
    SlotBusy,
    /// The plan's template no longer matches the approval.
    NeedsApproval,
    /// The launch or the run ended in storage contention (`is_contention`): not a failure. The
    /// next attempt waits for a newer state signal, such as the publication that held the
    /// index, or the backstop (owner ruling 2026-11-18, #1216).
    Contended { run_id: Option<String> },
    Finished {
        run_id: Option<String>,
        outcome: AutoOutcome,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum AutoOutcome {
    Imported,
    Superseded,
    /// The head moved while the import could no longer be cancelled (#2092).
    HeadChanged,
    Preempted,
    Failed {
        code: String,
        basis: String,
    },
}

/// What the newest automatic `run.json` of a producer restores at activation (SD15).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Seed {
    pub run_id: String,
    pub created_at: u64,
    pub failure: Option<Failure>,
    /// The newest automatic run with a `resident` note fell back to the batch command (#2001).
    /// `None` without such a run.
    pub fell_back: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Failure {
    pub code: String,
    /// The native revision id the failed run was bound to.
    pub basis: String,
}

// --- Intervals ---

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Intervals {
    /// Test-support replacement for every producer's quiet period.
    pub quiet: Option<Duration>,
    /// Test-support replacement for every producer's minimum interval.
    pub min_interval: Option<Duration>,
    /// How long a gated candidate stays deferred.
    pub gate_backstop: Duration,
    pub backstop: Duration,
}

impl Default for Intervals {
    fn default() -> Self {
        Self {
            quiet: None,
            min_interval: None,
            gate_backstop: BACKSTOP,
            backstop: BACKSTOP,
        }
    }
}

impl Intervals {
    /// `TRELLIS_TEST_AUTORUN_INTERVALS` (a test-support build only):
    /// `{"quietMs":..,"minIntervalMs":..,"gateBackstopMs":..,"backstopMs":..}`, every key required.
    pub fn current() -> Self {
        #[cfg(feature = "test-support")]
        if let Ok(raw) = std::env::var("TRELLIS_TEST_AUTORUN_INTERVALS") {
            return Self::from_json(&raw).unwrap_or_default();
        }
        Self::default()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn from_json(raw: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(raw).ok()?;
        let millis = |key: &str| value.get(key)?.as_u64().map(Duration::from_millis);
        Some(Self {
            quiet: Some(millis("quietMs")?),
            min_interval: Some(millis("minIntervalMs")?),
            gate_backstop: millis("gateBackstopMs")?,
            backstop: millis("backstopMs")?,
        })
    }
}

// --- Published status ---

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AutoState {
    Off,
    Idle,
    Scheduled,
    Deferred,
    Running,
    Failed,
    NeedsApproval,
    InvalidConfig,
}

impl AutoState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Idle => "idle",
            Self::Scheduled => "scheduled",
            Self::Deferred => "deferred",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::NeedsApproval => "needsApproval",
            Self::InvalidConfig => "invalidConfig",
        }
    }
}

/// One producer's `autoRun` (§6.2). Times are epoch milliseconds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AutoRunStatus {
    pub enabled: bool,
    pub state: AutoState,
    pub reason: Option<String>,
    pub due_since: Option<u64>,
    pub next_earliest_start: Option<u64>,
    pub last_run_id: Option<String>,
    /// P is due only because a resident run would add to a manual import (#1834). That import
    /// is current, so a failure here is no reason to re-import: it labels no evidence. Not in
    /// the status reply.
    pub evidence_current: bool,
}

impl AutoRunStatus {
    fn bare(enabled: bool, state: AutoState, reason: Option<String>) -> Self {
        Self {
            enabled,
            state,
            reason,
            due_since: None,
            next_earliest_start: None,
            last_run_id: None,
            evidence_current: false,
        }
    }
}

/// A producer whose published state needs the owner, as `attention()` reports it (#1456).
/// `producer` is `None` for a configuration file that is invalid as a whole. The daemon's
/// event wiring turns it into MCP's `producer.attention_needed` row (#1482).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AttentionNeed {
    pub producer: Option<String>,
    pub state: &'static str,
    pub reason: Option<String>,
    pub last_run_id: Option<String>,
    pub due_since: Option<u64>,
    pub languages: Vec<String>,
}

/// The statuses the last pass published.
#[derive(Clone, Debug)]
pub(crate) struct Published {
    pub statuses: BTreeMap<String, AutoRunStatus>,
    /// The status of a producer with no entry: `off`, or `invalidConfig` for a refused file.
    pub fallback: AutoRunStatus,
}

impl Default for Published {
    fn default() -> Self {
        Self {
            statuses: BTreeMap::new(),
            fallback: AutoRunStatus::bare(false, AutoState::Off, None),
        }
    }
}

// --- Decision state ---

#[derive(Clone, Debug)]
struct Head {
    native: String,
    /// When the owner first observed this native revision id (SD13).
    seen_at: Instant,
    due: BTreeMap<String, bool>,
    /// Producers whose selection names a delta, for full reconciliation (#1416).
    deltas: BTreeMap<String, crate::store::DeltaReconcile>,
    /// The run that wrote each selected full batch a resident run could add to (#1834).
    full_runs: BTreeMap<String, String>,
}

/// Whether a producer's selection is due one resident run (#1834), and what that was decided
/// for: a pass derives the settings again only when one of these changed.
#[derive(Clone, Debug)]
struct FollowUp {
    pin: IndexPin,
    run_id: String,
    trust: TrustProfile,
    /// The manual run did what an automatic run would.
    repeats: bool,
    /// Its driver is usable too, as of this pass.
    due: bool,
}

impl Head {
    /// Whether `producer` is due a run at `now_ms`: a changed head (D4), or a full
    /// reconciliation of its selected delta's base (#1416 delta runs), which applies only while
    /// the selection names a delta.
    fn due(&self, producer: &str, now_ms: u64) -> bool {
        self.due.get(producer) == Some(&true) || self.full_due(producer, now_ms)
    }

    /// Whether the run `producer` is due must emit a full batch (#1416 reconciliation).
    pub(crate) fn full_due(&self, producer: &str, now_ms: u64) -> bool {
        self.deltas
            .get(producer)
            .is_some_and(|delta| delta.full_due(now_ms))
    }
}

#[derive(Clone, Debug)]
struct Active {
    producer: String,
    /// The native revision id the run was started for.
    basis: String,
    token: SupersedeToken,
    supersede_requested: bool,
    /// `last_start` before this start, restored if the run never started.
    prev_start: Option<u64>,
    /// `(templateSha256, approvedAt)` of the approval this launch carries. A template refusal
    /// holds back only this pair, never an approval loaded while the launch was in flight.
    approval: (String, u64),
    /// The state version the pass that decided this launch read (#1216, #1219).
    decided_at: u64,
}

/// The next attempt after a non-start waits for a newer signal or the backstop.
#[derive(Clone, Copy, Debug)]
struct Hold {
    /// The newest state version the hold absorbs: the one the launch was decided at, plus the
    /// outcome's own completion wake. Any later signal releases it.
    through: u64,
    until: Instant,
}

/// A launch's end, tagged with the launch it belongs to.
struct Tagged {
    producer: String,
    token: SupersedeToken,
    outcome: LaunchOutcome,
}

pub(crate) struct OwnerState {
    intervals: Intervals,
    first: bool,
    config: ConfigState,
    approvals: BTreeMap<String, ApprovalRead>,
    /// `(templateSha256, approvedAt)` of an approval whose template no longer matched.
    template_refused: BTreeMap<String, (String, u64)>,
    pin: Option<IndexPin>,
    head: Option<Head>,
    /// The head may have moved since it was read: nothing starts until a read succeeds.
    head_dirty: bool,
    /// When a failed index read is tried again, and the wait that led there.
    retry: Option<(Instant, Duration)>,
    follow_ups: BTreeMap<String, FollowUp>,
    /// Producers whose follow-up contention left undecided: nothing starts meanwhile.
    undecided: BTreeSet<String>,
    /// The statuses published last, which an undecided producer keeps.
    statuses: BTreeMap<String, AutoRunStatus>,
    /// A manual run held the slot at the last pass.
    manual_held: bool,
    due_since: BTreeMap<String, u64>,
    last_start: BTreeMap<String, u64>,
    last_failure: BTreeMap<String, Failure>,
    last_run_id: BTreeMap<String, String>,
    /// Producers whose last recorded choice was the batch command because the resident server
    /// couldn't be used: the next run waits as one without the server does (#2001).
    fallbacks: BTreeSet<String>,
    active: Option<Active>,
    hold: Option<Hold>,
    /// A producer a gate held back, and until when (`now` plus the gate backstop).
    deferred: BTreeMap<String, (Gate, Instant)>,
}

impl OwnerState {
    pub(crate) fn seeded(seed: BTreeMap<String, Seed>, now_ms: u64, intervals: Intervals) -> Self {
        let mut state = Self {
            intervals,
            first: true,
            config: ConfigState::Missing,
            approvals: BTreeMap::new(),
            template_refused: BTreeMap::new(),
            pin: None,
            head: None,
            head_dirty: false,
            retry: None,
            follow_ups: BTreeMap::new(),
            undecided: BTreeSet::new(),
            statuses: BTreeMap::new(),
            manual_held: false,
            due_since: BTreeMap::new(),
            last_start: BTreeMap::new(),
            last_failure: BTreeMap::new(),
            last_run_id: BTreeMap::new(),
            fallbacks: BTreeSet::new(),
            active: None,
            hold: None,
            deferred: BTreeMap::new(),
        };
        for (producer, seed) in seed {
            // A clock stepped back must not push the next start into the future.
            state
                .last_start
                .insert(producer.clone(), seed.created_at.min(now_ms));
            state.last_run_id.insert(producer.clone(), seed.run_id);
            if seed.fell_back == Some(true) {
                state.fallbacks.insert(producer.clone());
            }
            if let Some(failure) = seed.failure {
                state.last_failure.insert(producer, failure);
            }
        }
        state
    }

    /// `producer`'s table, with the longer times after a fallback (#2001) and the test-support
    /// intervals applied.
    fn cfg(&self, producer: &str) -> Option<AutoConfig> {
        let ConfigState::Valid(tables) = &self.config else {
            return None;
        };
        let mut config = *tables.get(producer)?;
        if config.resident && self.fallbacks.contains(producer) {
            config = config.without_server();
        }
        if let Some(quiet) = self.intervals.quiet {
            config.quiet = quiet;
        }
        if let Some(min_interval) = self.intervals.min_interval {
            config.min_interval = min_interval;
        }
        Some(config)
    }

    fn enabled_set(&self) -> BTreeSet<String> {
        match &self.config {
            ConfigState::Valid(tables) => tables
                .iter()
                .filter(|(_, config)| config.enabled)
                .map(|(name, _)| name.clone())
                .collect(),
            _ => BTreeSet::new(),
        }
    }

    /// Why `producer`'s approval does not allow an automatic run, or `None` when it does.
    fn approval_refusal(&self, producer: &str) -> Option<String> {
        match self.approvals.get(producer) {
            Some(ApprovalRead::Valid(approval)) => self
                .template_refused
                .get(producer)
                .is_some_and(|(sha, at)| {
                    *sha == approval.template_sha256 && *at == approval.approved_at
                })
                .then(|| "approval template changed".to_owned()),
            Some(other) => other.reason().map(str::to_owned),
            None => ApprovalRead::Absent.reason().map(str::to_owned),
        }
    }

    /// Which producers may keep a resident server (#1420): an enabled `resident` table whose
    /// approval still allows an automatic run.
    pub(crate) fn resident_policy(&self) -> ResidentPolicy {
        let tables = match &self.config {
            ConfigState::Valid(tables) => tables,
            ConfigState::Missing => return ResidentPolicy::default(),
            ConfigState::Invalid(reason) => {
                return ResidentPolicy {
                    fallback: Retained::InvalidConfig((*reason).to_owned()),
                    producers: BTreeMap::new(),
                };
            }
        };
        let producers = tables
            .iter()
            .map(|(name, config)| {
                let retained = if !config.resident {
                    Retained::Off
                } else if let Some(reason) = self.approval_refusal(name) {
                    Retained::NeedsApproval(reason)
                } else {
                    Retained::Allowed {
                        idle: config.resident_idle,
                        battery_gate: config.battery_gate,
                        load_gate: config.load_gate,
                    }
                };
                (name.clone(), retained)
            })
            .collect();
        ResidentPolicy {
            fallback: Retained::Off,
            producers,
        }
    }

    /// The selected run and approved trust profile of `producer`, when only a resident run
    /// after a manual import could make it due (#1834): its table is `resident`, its approval
    /// allows a run, no other reason makes it due, and no automatic run failed at this head.
    fn follow_up_candidate(&self, producer: &str, now_ms: u64) -> Option<(&str, TrustProfile)> {
        let head = self.head.as_ref()?;
        let run_id = head.full_runs.get(producer)?;
        let config = self.cfg(producer)?;
        let Some(ApprovalRead::Valid(approval)) = self.approvals.get(producer) else {
            return None;
        };
        (config.enabled
            && config.resident
            && self.approval_refusal(producer).is_none()
            && !head.due(producer, now_ms)
            && !self.failed_at(head, producer))
        .then_some((run_id.as_str(), approval.trust_profile))
    }

    fn failed_at(&self, head: &Head, producer: &str) -> bool {
        self.last_failure
            .get(producer)
            .is_some_and(|failure| failure.basis == head.native)
    }

    /// Decide which candidates are due a resident run now (#1834). It runs before every
    /// decision, on the configuration and approvals that decision uses. The settings are derived
    /// once per selection; the driver raises no signal, so it is looked at each time.
    fn refresh_follow_ups(&mut self, sources: &dyn AutoRunSources, now_ms: u64) {
        let mut undecided = BTreeSet::new();
        let mut follow_ups = BTreeMap::new();
        if let (Some(head), Some(pin)) = (&self.head, self.pin) {
            for producer in head.full_runs.keys() {
                let Some((run_id, trust)) = self.follow_up_candidate(producer, now_ms) else {
                    continue;
                };
                let repeats = match self.follow_ups.get(producer) {
                    Some(old) if old.pin == pin && old.run_id == run_id && old.trust == trust => {
                        old.repeats
                    }
                    _ => match sources.repeats_manual_run(producer, run_id, trust, pin) {
                        Ok(Some(repeats)) => repeats,
                        Ok(None) => continue,
                        Err(_) => {
                            undecided.insert(producer.clone());
                            continue;
                        }
                    },
                };
                follow_ups.insert(
                    producer.clone(),
                    FollowUp {
                        pin,
                        run_id: run_id.to_owned(),
                        trust,
                        repeats,
                        due: repeats && sources.resident_driver(producer),
                    },
                );
            }
        }
        self.follow_ups = follow_ups;
        self.undecided = undecided;
    }

    /// An index read a decision needs has failed: nothing starts until it succeeds.
    fn unread(&self) -> bool {
        self.head_dirty || !self.undecided.is_empty()
    }

    /// Schedule the next try of a failed index read, or forget it once every read succeeded.
    /// `now` is taken after the reads: a busy one can take longer than the wait.
    fn note_reads(&mut self, succeeded: bool, now: Instant) {
        self.retry = match self.retry {
            _ if succeeded => None,
            Some((at, wait)) if now < at => Some((at, wait)),
            known => {
                let wait = known.map_or(READ_RETRY, |(_, wait)| wait * 2);
                let wait = wait.min(self.intervals.backstop);
                Some((now + wait, wait))
            }
        };
    }

    /// An index read is warranted: some producer is enabled, or a run is active.
    fn armed(&self) -> bool {
        self.active.is_some() || !self.enabled_set().is_empty()
    }

    /// The producers the due query covers: the enabled ones and the active run's.
    fn queried_producers(&self) -> Vec<String> {
        let mut names = self.enabled_set();
        names.extend(self.active.iter().map(|active| active.producer.clone()));
        names.into_iter().collect()
    }

    fn reload(&mut self, sources: &dyn AutoRunSources) {
        let before = self.enabled_set();
        self.config = sources.config();
        let enabled = self.enabled_set();
        self.approvals = enabled
            .iter()
            .map(|producer| (producer.clone(), sources.approval(producer)))
            .collect();
        if enabled != before {
            self.head_dirty = true;
        }
    }

    fn set_head(&mut self, head: AutoRunHead, now: Instant) {
        let seen_at = match &self.head {
            Some(known) if known.native == head.native_revision_id => known.seen_at,
            _ => now,
        };
        self.pin = Some(head.pin);
        self.head = Some(Head {
            native: head.native_revision_id,
            seen_at,
            due: head.due,
            deltas: head.deltas,
            full_runs: head.full_runs,
        });
    }

    /// Remember the producers the pass deferred, so they publish `deferred` until their time.
    fn apply_deferrals(&mut self, deferrals: &[(String, Gate, Instant)]) {
        for (producer, gate, until) in deferrals {
            self.deferred.insert(producer.clone(), (*gate, *until));
        }
    }

    /// Take a launch's end. Only the outcome of the launch in flight counts.
    fn apply(&mut self, done: Tagged, seen: u64, now: Instant) -> bool {
        let matches = self.active.as_ref().is_some_and(|active| {
            active.producer == done.producer && active.token.same(&done.token)
        });
        if !matches {
            return false;
        }
        let Some(active) = self.active.take() else {
            return false;
        };
        let producer = active.producer;
        // Only a run that recorded its choice changes the times, and only its producer's.
        match active.token.fell_back() {
            Some(true) => {
                self.fallbacks.insert(producer.clone());
            }
            Some(false) => {
                self.fallbacks.remove(&producer);
            }
            None => {}
        }
        let restore = |state: &mut Self| match active.prev_start {
            Some(previous) => {
                state.last_start.insert(producer.clone(), previous);
            }
            None => {
                state.last_start.remove(&producer);
            }
        };
        // A non-start retries at the next signal the launch decision did not see (#1216, #1219).
        // The outcome's own wake is the one signal it brings itself, counted whether or not it
        // has landed by `seen`, so the hold never depends on the order of the run thread's store
        // and wake. Any other signal since the decision, such as a publication that landed
        // before this outcome was consumed, already releases the hold: its credit is never
        // absorbed into a hold taken here.
        let through = active.decided_at.saturating_add(1);
        let backstop = now + self.intervals.backstop;
        let hold = |state: &mut Self| {
            if seen <= through {
                state.hold = Some(Hold {
                    through,
                    until: backstop,
                });
            }
        };
        match done.outcome {
            LaunchOutcome::NotReady | LaunchOutcome::SlotBusy | LaunchOutcome::HeadMoved => {
                restore(self);
                hold(self);
            }
            LaunchOutcome::NeedsApproval => {
                restore(self);
                self.template_refused
                    .insert(producer.clone(), active.approval);
            }
            LaunchOutcome::Contended { run_id } => {
                // Only a refusal before the run record counts as no start; a run that ran
                // keeps its start for `minIntervalSecs`.
                if !active.token.started() {
                    restore(self);
                }
                if let Some(run_id) = run_id {
                    self.last_run_id.insert(producer.clone(), run_id);
                }
                hold(self);
            }
            LaunchOutcome::Finished { run_id, outcome } => {
                if let Some(run_id) = run_id {
                    self.last_run_id.insert(producer.clone(), run_id);
                }
                match outcome {
                    AutoOutcome::Imported => {
                        self.last_failure.remove(&producer);
                    }
                    AutoOutcome::Superseded | AutoOutcome::Preempted => {}
                    AutoOutcome::HeadChanged => {
                        // An edit undone at once can bring the head back before this owner
                        // reads it, so the quiet period starts now, not when the owner first
                        // saw the revision (#2092).
                        if let Some(head) = &mut self.head
                            && head.native == active.basis
                        {
                            head.seen_at = now;
                        }
                    }
                    AutoOutcome::Failed { code, basis } => {
                        self.last_failure
                            .insert(producer.clone(), Failure { code, basis });
                    }
                }
            }
        }
        true
    }

    /// Record the dates the pass just published: set on entry, and cleared with the schedule,
    /// including for a producer the pass no longer evaluates (its table or the whole file went).
    fn sync_due_since(&mut self, statuses: &BTreeMap<String, AutoRunStatus>) {
        let kept = |producer: &String| {
            statuses
                .get(producer)
                .is_some_and(|status| status.due_since.is_some())
        };
        self.deferred.retain(|producer, _| kept(producer));
        self.due_since.retain(|producer, _| {
            statuses
                .get(producer)
                .is_some_and(|status| status.due_since.is_some())
        });
        for (producer, status) in statuses {
            if let Some(since) = status.due_since {
                self.due_since.entry(producer.clone()).or_insert(since);
            }
        }
        self.statuses.clone_from(statuses);
    }
}

/// The live inputs of one pass, sampled from the runtime.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Live {
    pub phase_ready: bool,
    pub intent_pending: bool,
    pub slot: Option<RunOrigin>,
    pub seen: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    None,
    Start(String),
    Supersede,
}

pub(crate) struct Decision {
    pub statuses: BTreeMap<String, AutoRunStatus>,
    pub fallback: AutoRunStatus,
    pub action: Action,
    /// Gate deferrals made in this pass: (producer, gate, deferred_until).
    pub deferrals: Vec<(String, Gate, Instant)>,
    /// The soonest future, time-gated instant that changes the decision.
    pub next_deadline: Option<Instant>,
}

/// A producer waiting out its quiet period and minimum interval.
struct Waiting {
    due_since: u64,
    producer: String,
    quiet_at: Instant,
    interval_at_ms: u64,
}

/// `instant_of(ms)`: the instant epoch millisecond `ms` falls on, or `now` once it has passed.
fn instant_of(ms: u64, now: Instant, now_ms: u64) -> Instant {
    now + Duration::from_millis(ms.saturating_sub(now_ms))
}

/// The epoch millisecond of the future instant `at`.
fn epoch_of(at: Instant, now: Instant, now_ms: u64) -> u64 {
    now_ms.saturating_add(at.saturating_duration_since(now).as_millis() as u64)
}

/// What the owner should do now, from published state only. Runs on every wake.
///
/// `gate` names the gate that holds a producer back, if any. It is asked only of a candidate
/// that could start now, in `(dueSince, producer)` order.
pub(crate) fn decide(
    s: &OwnerState,
    live: &Live,
    now: Instant,
    now_ms: u64,
    gate: &mut dyn FnMut(&str) -> Option<Gate>,
) -> Decision {
    let fallback = match &s.config {
        ConfigState::Invalid(reason) => {
            AutoRunStatus::bare(false, AutoState::InvalidConfig, Some((*reason).to_owned()))
        }
        _ => AutoRunStatus::bare(false, AutoState::Off, None),
    };
    let mut names: BTreeSet<&str> = BTreeSet::new();
    if let ConfigState::Valid(tables) = &s.config {
        names.extend(tables.keys().map(String::as_str));
    }
    names.extend(s.active.iter().map(|active| active.producer.as_str()));

    let mut statuses: BTreeMap<String, AutoRunStatus> = BTreeMap::new();
    let mut waiting = Vec::new();
    for name in names {
        let status = evaluate(s, name, live, now, now_ms, &mut waiting);
        statuses.insert(name.to_owned(), status);
    }

    let hold_active = s
        .hold
        .is_some_and(|hold| live.seen <= hold.through && now < hold.until);
    let mut next_deadline: Option<Instant> = None;
    let mut soonest = |at: Instant| {
        if at > now {
            next_deadline = Some(next_deadline.map_or(at, |known| known.min(at)));
        }
    };
    waiting.sort_by(|a, b| (a.due_since, &a.producer).cmp(&(b.due_since, &b.producer)));
    let mut ready = Vec::new();
    for entry in &waiting {
        let passed = now >= entry.quiet_at && now_ms >= entry.interval_at_ms;
        if passed {
            ready.push(entry.producer.clone());
        } else {
            soonest(
                entry
                    .quiet_at
                    .max(instant_of(entry.interval_at_ms, now, now_ms)),
            );
        }
    }
    if let Some(hold) = s.hold
        && hold_active
    {
        soonest(hold.until);
    }
    // A selected delta's base comes due by age with no head change (#1416): wake then.
    if let Some(head) = &s.head {
        for delta in head.deltas.values() {
            if let Some(deadline) = delta.base_deadline_ms()
                && deadline > now_ms
            {
                soonest(instant_of(deadline, now, now_ms));
            }
        }
    }

    let can_start = s.active.is_none()
        && live.phase_ready
        && live.slot.is_none()
        && !live.intent_pending
        && !hold_active
        && !s.unread();
    let mut deferrals = Vec::new();
    let mut start = None;
    if can_start {
        for producer in ready {
            match gate(&producer) {
                Some(gated) => {
                    deferrals.push((producer, gated, now + s.intervals.gate_backstop));
                }
                None => {
                    start = Some(producer);
                    break;
                }
            }
        }
    }
    for (producer, gated, until) in &deferrals {
        if let Some(status) = statuses.get_mut(producer) {
            status.state = AutoState::Deferred;
            status.reason = Some(gated.reason().to_owned());
            status.next_earliest_start = Some(epoch_of(*until, now, now_ms));
        }
        soonest(*until);
    }
    for (producer, (_, until)) in &s.deferred {
        if statuses
            .get(producer)
            .is_some_and(|status| status.state == AutoState::Deferred)
        {
            soonest(*until);
        }
    }
    let action = if let Some(first) = start {
        Action::Start(first)
    } else if let (Some(active), Some(head)) = (&s.active, &s.head)
        && !active.supersede_requested
        && head.native != active.basis
    {
        Action::Supersede
    } else {
        Action::None
    };
    Decision {
        statuses,
        fallback,
        action,
        deferrals,
        next_deadline,
    }
}

fn evaluate(
    s: &OwnerState,
    producer: &str,
    live: &Live,
    now: Instant,
    now_ms: u64,
    waiting: &mut Vec<Waiting>,
) -> AutoRunStatus {
    let config = s.cfg(producer);
    let enabled = config.is_some_and(|config| config.enabled);
    let kept = s.due_since.get(producer).copied();
    let last_run_id = s.last_run_id.get(producer).cloned();
    let status = |state, reason: Option<String>| AutoRunStatus {
        last_run_id: last_run_id.clone(),
        ..AutoRunStatus::bare(enabled, state, reason)
    };

    if s.active
        .as_ref()
        .is_some_and(|active| active.producer == producer)
    {
        return AutoRunStatus {
            due_since: kept,
            ..status(AutoState::Running, None)
        };
    }
    let Some(config) = config.filter(|config| config.enabled) else {
        return status(AutoState::Off, None);
    };
    if let Some(reason) = s.approval_refusal(producer) {
        return status(AutoState::NeedsApproval, Some(reason));
    }
    if !live.phase_ready {
        return status(AutoState::Idle, Some("runtime not ready".to_owned()));
    }
    let Some(head) = &s.head else {
        return status(AutoState::Idle, None);
    };
    if s.undecided.contains(producer) {
        return match s.statuses.get(producer) {
            // Its run ended since.
            Some(last) if last.state == AutoState::Running => AutoRunStatus {
                due_since: kept,
                ..status(
                    AutoState::Scheduled,
                    Some(crate::store::RERUN_SCHEDULED.to_owned()),
                )
            },
            Some(last) if last.due_since.is_some() => last.clone(),
            _ => status(AutoState::Idle, None),
        };
    }
    // A manual run never uses the resident server, so its import may be due one resident run
    // (#1834). That run's own import ends this, whether the server or the batch command made
    // it; its failure holds at this head as any other does.
    let evidence_current = !head.due(producer, now_ms);
    let failed = s.failed_at(head, producer);
    let follow_up = config.resident
        && if failed {
            head.full_runs.contains_key(producer)
        } else {
            s.follow_ups.get(producer).is_some_and(|run| run.due)
        };
    if evidence_current && !follow_up {
        return status(AutoState::Idle, None);
    }
    let status = |state, reason| AutoRunStatus {
        evidence_current,
        ..status(state, reason)
    };
    let since = kept.unwrap_or(now_ms);
    let due_since = Some(since);
    if let Some(failure) = s.last_failure.get(producer).filter(|_| failed) {
        return AutoRunStatus {
            due_since,
            ..status(
                AutoState::Failed,
                Some(format!("automatic re-run failed: {}", failure.code)),
            )
        };
    }
    if let Some((gate, until)) = s.deferred.get(producer)
        && *until > now
    {
        return AutoRunStatus {
            due_since,
            next_earliest_start: Some(epoch_of(*until, now, now_ms)),
            ..status(AutoState::Deferred, Some(gate.reason().to_owned()))
        };
    }
    let quiet_at = head.seen_at + config.quiet;
    let interval_at_ms = s.last_start.get(producer).map_or(0, |start| {
        start.saturating_add(config.min_interval.as_millis() as u64)
    });
    let quiet_ms =
        now_ms.saturating_add(quiet_at.saturating_duration_since(now).as_millis() as u64);
    waiting.push(Waiting {
        due_since: since,
        producer: producer.to_owned(),
        quiet_at,
        interval_at_ms,
    });
    AutoRunStatus {
        due_since,
        next_earliest_start: Some(quiet_ms.max(interval_at_ms)),
        ..status(
            AutoState::Scheduled,
            Some(crate::store::RERUN_SCHEDULED.to_owned()),
        )
    }
}

// --- Failure classification ---

/// SD8: the code of `automatic re-run failed: <code>`: the text up to its first `:`, when that
/// is 1 to 64 bytes of `[a-z_]`; otherwise `internal_error`.
pub(crate) fn failure_code(text: &str) -> String {
    let code = text.split(':').next().unwrap_or_default();
    if (1..=64).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
        code.to_owned()
    } else {
        "internal_error".to_owned()
    }
}

/// The typed storage contention codes (#1216): transient, retried after the publication or
/// lock that caused them, never a producer failure.
const CONTENTION: [&str; 2] = ["storage_busy", "rebuild_in_progress"];

/// Whether `code` (an `errorCode` or a launch error's message) is storage contention.
pub(crate) fn is_contention(code: &str) -> bool {
    CONTENTION.contains(&code.split(':').next().unwrap_or_default())
}

/// Whether an operating-system error, which may pass, caused `error`.
fn is_io(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<std::io::Error>())
}

/// SD6: whether a terminal run that ended `outcome` / `error_code` backs off the next attempt.
/// Imports, supersession, preemption, root loss, abandonment and contention do not. Nor does a
/// changed head: the back-off waits for the head to change, and it has, even if it is back at the
/// run's revision since (#2092).
pub(crate) fn is_failure(outcome: Option<&str>, error_code: Option<&str>) -> bool {
    let code = error_code.or(outcome).unwrap_or_default();
    let class = code.split(':').next().unwrap_or_default();
    !(outcome == Some("imported")
        || matches!(
            code,
            "cancelled: superseded" | "cancelled: preempted" | HEAD_CHANGED
        )
        || matches!(class, "abandoned" | "root_changed")
        || matches!(outcome, Some("abandoned" | "root_changed"))
        || is_contention(code))
}

/// How a launch that ended before a run reply did, from its typed message: contention is held,
/// anything else is a failure bound to `basis`, the revision the launch expected.
pub(crate) fn launch_error(message: &str, basis: &str) -> LaunchOutcome {
    if is_contention(message) {
        return LaunchOutcome::Contended { run_id: None };
    }
    LaunchOutcome::Finished {
        run_id: None,
        outcome: AutoOutcome::Failed {
            code: failure_code(message),
            basis: basis.to_owned(),
        },
    }
}

/// How a run that replied ended, from its terminal reply. `expected` is the launch's revision,
/// used when the reply names none.
pub(crate) fn run_ended(reply: &serde_json::Value, expected: &str) -> LaunchOutcome {
    let text = |key: &str| reply[key].as_str().map(str::to_owned);
    let (outcome, error_code) = (text("outcome"), text("errorCode"));
    let outcome = match error_code.as_deref() {
        _ if outcome.as_deref() == Some("imported") => AutoOutcome::Imported,
        Some("cancelled: superseded") => AutoOutcome::Superseded,
        Some(HEAD_CHANGED) => AutoOutcome::HeadChanged,
        Some("cancelled: preempted") => AutoOutcome::Preempted,
        Some(code) if is_contention(code) => {
            return LaunchOutcome::Contended {
                run_id: text("runId"),
            };
        }
        _ if is_failure(outcome.as_deref(), error_code.as_deref()) => AutoOutcome::Failed {
            code: failure_code(
                error_code
                    .as_deref()
                    .or(outcome.as_deref())
                    .unwrap_or_default(),
            ),
            basis: text("sourceRevision").unwrap_or_else(|| expected.to_owned()),
        },
        // Lost root or abandonment: neither a failure nor a start to wait out.
        _ => return LaunchOutcome::NotReady,
    };
    LaunchOutcome::Finished {
        run_id: text("runId"),
        outcome,
    }
}

/// The seed of each producer: its newest automatic run record (§6.6), and the choice between
/// the server and the batch command from the newest one that has it (#2001). `runs` is newest
/// first.
///
/// The failure is the newest one that no later import cleared, as in the running owner: a run
/// that neither failed nor imported leaves an earlier failure as it was (#2092). Once retention
/// has removed that failure's record, a restart knows of none.
pub(crate) fn seed_from(runs: &[RunRecord]) -> BTreeMap<String, Seed> {
    let mut seeds: BTreeMap<String, Seed> = BTreeMap::new();
    // Producers whose newest failure or import was met: older records say nothing more about it.
    let mut settled = BTreeSet::new();
    for record in runs {
        if record.origin != RunOrigin::Auto {
            continue;
        }
        let fell_back = record
            .resident
            .as_deref()
            .map(|note| !super::resident_use::served(note));
        let seed = seeds
            .entry(record.producer.clone())
            .or_insert_with(|| Seed {
                run_id: record.run_id.clone(),
                created_at: record.created_at,
                failure: None,
                fell_back: None,
            });
        seed.fell_back = seed.fell_back.or(fell_back);
        let outcome = record.outcome.as_deref();
        let failed =
            record.state.is_terminal() && is_failure(outcome, record.error_code.as_deref());
        if (failed || outcome == Some("imported")) && settled.insert(&record.producer) && failed {
            seed.failure = Some(Failure {
                code: failure_code(record.error_code.as_deref().or(outcome).unwrap_or_default()),
                basis: record.source_revision.clone(),
            });
        }
    }
    seeds
}

// --- Production sources ---

pub(crate) struct StoreSources {
    store: Store,
    stub: Option<Stub>,
    driver: DriverCheck,
}

impl StoreSources {
    pub(crate) fn new(store: Store, stub: Option<Stub>) -> Self {
        Self {
            store,
            stub,
            driver: DriverCheck::default(),
        }
    }

    fn target(&self, producer: &str) -> Option<Target> {
        Target::parse(producer, self.stub.is_some())
    }
}

impl AutoRunSources for StoreSources {
    fn pin(&self) -> Result<IndexPin> {
        self.store.index_baseline()
    }

    fn head(&self, producers: &[&str]) -> Result<AutoRunHead> {
        let named: Vec<(&str, &[&str])> = producers
            .iter()
            .filter_map(|name| Some((*name, self.target(name)?.languages())))
            .collect();
        let mut head = self.store.auto_run_due(&named)?;
        head.full_runs.retain(|producer, _| {
            self.target(producer)
                .is_some_and(super::resident::adds_evidence)
        });
        // The base run's end, from the record the #632 hold keeps; unreadable is unknown.
        if !head.deltas.is_empty() {
            let (roots, identity) = self.store.state_topology();
            let state = StateDir::existing(roots, identity).ok().flatten();
            for delta in head.deltas.values_mut() {
                delta.base_finished_at_ms = match (&state, &delta.base_run) {
                    (Some(state), Some(run)) => state
                        .read_run_record(run)
                        .ok()
                        .flatten()
                        .and_then(|record| record.finished_at),
                    _ => None,
                };
            }
        }
        Ok(head)
    }

    fn config(&self) -> ConfigState {
        auto_config::load(
            std::path::Path::new(self.store.workspace_root()),
            |name| self.target(name).is_some(),
            |name| {
                self.target(name)
                    .is_some_and(super::resident::has_resident_row)
            },
            |name| {
                self.target(name)
                    .is_some_and(super::resident::has_delta_row)
            },
        )
    }

    fn approval(&self, producer: &str) -> ApprovalRead {
        let (roots, identity) = self.store.state_topology();
        match StateDir::existing(roots, identity) {
            Ok(Some(state)) => approval::read(&state, producer, identity),
            Ok(None) => ApprovalRead::Absent,
            Err(_) => ApprovalRead::Unreadable,
        }
    }

    fn seed(&self) -> BTreeMap<String, Seed> {
        let (roots, identity) = self.store.state_topology();
        match StateDir::existing(roots, identity).map(|state| state.map(|state| state.runs())) {
            Ok(Some(Ok(runs))) => seed_from(&runs),
            _ => BTreeMap::new(),
        }
    }

    /// The record's origin, trust profile and settings are written when the run is created and
    /// never change, and the #632 hold keeps the record. The trust profile is compared because
    /// the approval is written after the import publishes: a crash in between leaves an older
    /// one. A record that is missing or malformed, or settings that cannot be derived, are
    /// `false`; an I/O error may pass, so its answer is `None`.
    fn repeats_manual_run(
        &self,
        producer: &str,
        run_id: &str,
        trust: TrustProfile,
        pin: IndexPin,
    ) -> Result<Option<bool>> {
        let (roots, identity) = self.store.state_topology();
        let record = StateDir::existing(roots, identity).and_then(|state| match state {
            Some(state) => state.read_run_record(run_id),
            None => Ok(None),
        });
        let record = match record {
            Err(error) if is_io(&error) => return Ok(None),
            record => record.ok().flatten(),
        };
        let Some(used) = record
            .filter(|record| record.origin == RunOrigin::Manual && record.trust_profile == trust)
            .and_then(|record| record.settings_sha256)
        else {
            return Ok(Some(false));
        };
        let Some(row) = self
            .target(producer)
            .and_then(|target| super::profiles::row(target, trust).ok())
        else {
            return Ok(Some(false));
        };
        match super::plan::derived_settings_sha256(&self.store, pin, row) {
            Ok(derived) => Ok(Some(derived == used)),
            Err(error) if is_contention(&error.to_string()) => Err(error),
            Err(_) => Ok(Some(false)),
        }
    }

    fn resident_driver(&self, producer: &str) -> bool {
        self.target(producer).is_some_and(|target| {
            super::resident_use::native_row(target)
                .zip(target.pin())
                .is_some_and(|(driver, pin)| self.driver.qualified(driver, &pin))
        })
    }
}

// --- The owner ---

/// Starts one thread to run `job`; a failure to start is reported, not panicked on.
pub(crate) type Spawner =
    Arc<dyn Fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()> + Send + Sync>;

pub(crate) fn thread_spawner() -> Spawner {
    Arc::new(|job| {
        std::thread::Builder::new()
            .name("trellis-autorun-run".to_owned())
            .spawn(job)
            .map(drop)
    })
}

pub(crate) struct Deps {
    pub runtime: Arc<dyn AutoRunRuntime>,
    pub sources: Arc<dyn AutoRunSources>,
    pub clock: Arc<dyn Clock>,
    pub probes: Arc<dyn Probes>,
    pub intervals: Intervals,
    pub spawn: Spawner,
    pub closed: Arc<AtomicBool>,
    pub published: Arc<Mutex<Published>>,
    pub status_listener: StatusListener,
}

/// Told when a published status changes its state, reason or run (#1456).
pub(crate) type StatusListener = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

/// The one automatic re-run owner of a checkout runtime.
#[derive(Default)]
pub struct AutoRunOwner {
    closed: Arc<AtomicBool>,
    published: Arc<Mutex<Published>>,
    status_listener: StatusListener,
    runtime: Mutex<Option<Arc<dyn AutoRunRuntime>>>,
}

impl AutoRunOwner {
    /// Start the decider thread. Called once, when the runtime is activated.
    pub(crate) fn start(&self, runtime: Arc<dyn AutoRunRuntime>, sources: Arc<dyn AutoRunSources>) {
        *self.runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(runtime.clone());
        let deps = Deps {
            runtime,
            sources,
            clock: Arc::new(SystemClock),
            probes: auto_gate::current(),
            intervals: Intervals::current(),
            spawn: thread_spawner(),
            closed: self.closed.clone(),
            published: self.published.clone(),
            status_listener: self.status_listener.clone(),
        };
        let started = std::thread::Builder::new()
            .name("trellis-autorun".to_owned())
            .spawn(move || run_loop(deps));
        if started.is_err() {
            let _ = writeln!(std::io::stderr(), "trellis: automatic re-runs unavailable");
        }
    }

    /// Stop the decider. Never blocks or joins: it exits at its next wake, which this causes.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(runtime) = runtime {
            runtime.wake();
        }
    }

    /// The runtime labels for the read path (#660), from the same publication cell as `status`:
    /// the languages of every producer scheduled or running, and of every one that failed.
    pub(crate) fn labels(&self) -> crate::store::AutoRunLabels {
        let published = self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let stub = crate::producer::profiles::Stub::from_env().is_some();
        let mut labels = crate::store::AutoRunLabels::default();
        for (producer, status) in &published.statuses {
            let Some(target) = Target::parse(producer, stub) else {
                continue;
            };
            for language in target.languages() {
                match (status.state, &status.reason) {
                    (AutoState::Scheduled | AutoState::Running, _) => {
                        labels.catching_up.insert((*language).to_owned());
                    }
                    (AutoState::Failed, Some(reason)) if !status.evidence_current => {
                        labels.failed.insert((*language).to_owned(), reason.clone());
                    }
                    _ => {}
                }
            }
        }
        labels
    }

    /// Tell `listener` whenever a published status changes its state, reason or run (#1456).
    pub(crate) fn set_status_listener(&self, listener: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self
            .status_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = listener;
    }

    /// What MCP's `producer.attention_needed` reports (#1456), from the same publication cell
    /// as `status`: every producer whose published state is `failed`, `needsApproval` or
    /// `invalidConfig`, and, for a configuration file invalid as a whole, one row with no
    /// producer. Each row carries the producer's languages.
    pub(crate) fn attention(&self) -> Vec<AttentionNeed> {
        let published = self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let stub = crate::producer::profiles::Stub::from_env().is_some();
        let needs = |status: &AutoRunStatus| {
            matches!(
                status.state,
                AutoState::Failed | AutoState::NeedsApproval | AutoState::InvalidConfig
            )
        };
        let row = |producer: Option<&String>, status: &AutoRunStatus| AttentionNeed {
            producer: producer.cloned(),
            state: status.state.as_str(),
            reason: status.reason.clone(),
            last_run_id: status.last_run_id.clone(),
            due_since: status.due_since,
            languages: producer
                .and_then(|producer| Target::parse(producer, stub))
                .map(|target| {
                    target
                        .languages()
                        .iter()
                        .map(|language| (*language).to_owned())
                        .collect()
                })
                .unwrap_or_default(),
        };
        let mut rows: Vec<_> = published
            .statuses
            .iter()
            .filter(|(_, status)| needs(status))
            .map(|(producer, status)| row(Some(producer), status))
            .collect();
        if published.fallback.state == AutoState::InvalidConfig
            && !rows.iter().any(|row| row.state == "invalidConfig")
        {
            rows.push(row(None, &published.fallback));
        }
        rows
    }

    pub(crate) fn status(&self, producer: &str) -> AutoRunStatus {
        let published = self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        published
            .statuses
            .get(producer)
            .unwrap_or(&published.fallback)
            .clone()
    }
}

/// The launch's end, handed from the run thread to the decider.
#[derive(Default)]
struct RunCell(Mutex<Option<Tagged>>);

impl RunCell {
    fn put(&self, done: Tagged) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(done);
    }

    fn take(&self) -> Option<Tagged> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

fn publish(deps: &Deps, s: &mut OwnerState, decision: &Decision) {
    s.sync_due_since(&decision.statuses);
    let mut published = deps
        .published
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // A changed state, reason or run is what a reader of the published status reacts to
    // (#1456): tell the status listener, so MCP events observe it without polling. It is not
    // the runtime's state signal, which the decider itself reads as a publication's credit.
    // Times that move on every pass, such as `nextEarliestStart`, never count.
    let signal = episodes(&published.statuses, &published.fallback)
        != episodes(&decision.statuses, &decision.fallback);
    if published.statuses != decision.statuses || published.fallback != decision.fallback {
        published.statuses = decision.statuses.clone();
        published.fallback = decision.fallback.clone();
    }
    drop(published);
    if signal {
        let listener = deps
            .status_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(listener) = listener {
            listener();
        }
    }
}

/// One status's producer (none for the fallback), state, reason, last run and whether the
/// evidence is current without the run, which decides a failure's label.
type Episode<'a> = (
    Option<&'a str>,
    AutoState,
    Option<&'a str>,
    Option<&'a str>,
    bool,
);

/// Each status's state, reason, last run and label: what changes a published episode (#1456).
fn episodes<'a>(
    statuses: &'a BTreeMap<String, AutoRunStatus>,
    fallback: &'a AutoRunStatus,
) -> Vec<Episode<'a>> {
    statuses
        .iter()
        .map(|(name, status)| (Some(name.as_str()), status))
        .chain([(None, fallback)])
        .map(|(name, status)| {
            (
                name,
                status.state,
                status.reason.as_deref(),
                status.last_run_id.as_deref(),
                status.evidence_current,
            )
        })
        .collect()
}

/// `decide` with the host's gates, and the deferrals it made remembered.
fn decide_gated(
    s: &mut OwnerState,
    probes: &Arc<dyn Probes>,
    live: &Live,
    now: Instant,
    now_ms: u64,
) -> Decision {
    let decision = decide(s, live, now, now_ms, &mut |producer| {
        auto_gate::check(&s.cfg(producer)?, &**probes)
    });
    s.apply_deferrals(&decision.deferrals);
    decision
}

/// The decider (§6.5). No lock is held across a runtime or source call.
pub(crate) fn run_loop(deps: Deps) {
    let Deps {
        runtime,
        sources,
        clock,
        probes,
        intervals,
        ..
    } = &deps;
    let cell = Arc::new(RunCell::default());
    let mut s = OwnerState::seeded(sources.seed(), clock.epoch_ms(), *intervals);
    let mut backstop_at = clock.instant();
    let mut superseded_once = false;
    loop {
        // Read before the closed check: a shutdown between the two bumps a newer version.
        let seen = runtime.state_version();
        if deps.closed.load(Ordering::Acquire) || !runtime.alive() {
            return;
        }
        let (now, now_ms) = (clock.instant(), clock.epoch_ms());
        let live = Live {
            phase_ready: runtime.phase_ready(),
            intent_pending: runtime.intent_pending(),
            slot: runtime.active_origin(),
            seen,
        };
        let taken = cell.take().is_some_and(|done| s.apply(done, seen, now));
        // A manual run writes its approval after its import publishes and before it frees the
        // slot, whose end is signalled: read the approval again then (#1834).
        let manual_held = live.slot == Some(RunOrigin::Manual);
        let manual_ended = std::mem::replace(&mut s.manual_held, manual_held) && !manual_held;

        let pin = s.armed().then(|| sources.pin());
        let pin_changed = matches!(&pin, Some(Ok(pin)) if Some(*pin) != s.pin);
        // An import may have published, such as the one of a run that just ended: the head this
        // pass knows is no basis for a start. The head is read once the pin is, so that a
        // changed pin is seen and the approval is read again with it.
        let pin_failed = matches!(pin, Some(Err(_)));
        s.head_dirty |= pin_failed;
        if s.first || taken || manual_ended || pin_changed || now >= backstop_at {
            s.reload(&**sources);
            runtime.retain_resident(s.resident_policy());
            if now >= backstop_at {
                backstop_at = now + intervals.backstop;
            }
            s.first = false;
        }
        if s.armed() && !pin_failed && (pin_changed || s.head_dirty) {
            match sources.head(
                &s.queried_producers()
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ) {
                Ok(head) => {
                    s.set_head(head, now);
                    s.head_dirty = false;
                }
                Err(_) => s.head_dirty = true,
            }
        }
        // A failed read keeps the last statuses and starts nothing.
        if s.armed() && !s.head_dirty {
            s.refresh_follow_ups(&**sources, now_ms);
        }
        s.note_reads(!s.armed() || !s.unread(), clock.instant());

        let mut decision = decide_gated(&mut s, probes, &live, now, now_ms);
        publish(&deps, &mut s, &decision);
        match decision.action.clone() {
            Action::Start(producer) => {
                // The owning transition: config and approval are re-read, and what that decides
                // replaces the first decision.
                s.reload(&**sources);
                runtime.retain_resident(s.resident_policy());
                s.refresh_follow_ups(&**sources, now_ms);
                let recheck = decide_gated(&mut s, probes, &live, now, now_ms);
                publish(&deps, &mut s, &recheck);
                if recheck.action != Action::Start(producer.clone()) {
                    continue;
                }
                if !spawn_run(&deps, &mut s, &cell, &producer, seen, now_ms) {
                    continue;
                }
                decision = decide_gated(&mut s, probes, &live, now, now_ms);
                publish(&deps, &mut s, &decision);
            }
            Action::Supersede => {
                if let Some(active) = s.active.as_mut() {
                    test_hook("TRELLIS_TEST_AUTORUN_PRESUPERSEDE_SOCKET");
                    let result = runtime.supersede(&active.token);
                    if matches!(result, AutoCancel::Requested | AutoCancel::NotCancellable) {
                        active.supersede_requested = true;
                    }
                    if !superseded_once {
                        superseded_once = true;
                        test_hook("TRELLIS_TEST_AUTORUN_SUPERSEDE_SOCKET");
                    }
                }
            }
            Action::None => {}
        }

        let until = [decision.next_deadline, s.retry.map(|(at, _)| at)]
            .into_iter()
            .flatten()
            .fold(backstop_at, Instant::min);
        let timeout = until.saturating_duration_since(clock.instant().max(now));
        if !timeout.is_zero() {
            runtime.wait_state_change(seen, timeout);
        }
    }
}

/// Start the run thread for `producer`, decided by the pass that read state version `seen`.
/// `false`: it could not start, and the pass re-runs at once instead of waiting on a deadline
/// computed before the spawn.
fn spawn_run(
    deps: &Deps,
    s: &mut OwnerState,
    cell: &Arc<RunCell>,
    producer: &str,
    seen: u64,
    now_ms: u64,
) -> bool {
    let (Some(head), Some(ApprovalRead::Valid(approval))) =
        (s.head.as_ref(), s.approvals.get(producer))
    else {
        return false;
    };
    let basis = head.native.clone();
    let token = SupersedeToken::default();
    let request = LaunchRequest {
        approval: (**approval).clone(),
        expected_revision: basis.clone(),
        token: token.clone(),
        full: head.full_due(producer, now_ms),
    };
    let prev_start = s.last_start.insert(producer.to_owned(), now_ms);
    s.deferred.remove(producer);
    s.active = Some(Active {
        producer: producer.to_owned(),
        basis: basis.clone(),
        token: token.clone(),
        supersede_requested: false,
        prev_start,
        approval: (approval.template_sha256.clone(), approval.approved_at),
        decided_at: seen,
    });
    let job: Box<dyn FnOnce() + Send> = {
        let runtime = deps.runtime.clone();
        let cell = cell.clone();
        let producer = producer.to_owned();
        Box::new(move || {
            let outcome = runtime.launch(request);
            // Not atomic with the wake, and need not be: the owner may take the outcome before
            // this wake lands, and a hold counts the wake either way (`OwnerState::apply`).
            cell.put(Tagged {
                producer,
                token,
                outcome,
            });
            runtime.wake();
        })
    };
    if (deps.spawn)(job).is_err() {
        s.active = None;
        s.last_failure.insert(
            producer.to_owned(),
            Failure {
                code: "internal_error".to_owned(),
                basis,
            },
        );
        return false;
    }
    true
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod tests;

#[cfg(test)]
mod workspace_link_wait_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspace_links_autorun_uses_2001_full_batch_waits() {
        let producer = "scip-typescript";
        let record: RunRecord = serde_json::from_value(json!({
            "version":1, "runId":"19780000000000000000000000000000",
            "producer":producer, "trustProfile":"restricted", "origin":"auto",
            "planSha256":"0".repeat(64), "sourceRevision":"revision",
            "state":"done", "outcome":"imported", "errorCode":null,
            "daemon":{"pid":1,"startTime":0}, "process":null,"requestId":null,
            "createdAt":1,"finishedAt":2,"diagnostics":null,"groupStatus":"empty",
            "resident":super::super::worktree::LINK_BATCH_REASON,
            "packageProjects":{"tried":0,"configs":0,"nothingToAdd":0,"ran":[],
                "skipTotals":{},"skipped":[],
                "batchReason":super::super::worktree::LINK_BATCH_REASON,
                "workspaceLinks":{"bound":0,"projectsWithout":0,"refusedTotals":{},
                    "refused":[],"withoutLinks":[]}}
        }))
        .unwrap();
        let seeds = seed_from(&[record]);
        assert_eq!(seeds[producer].fell_back, Some(true));
        for (quiet, minimum) in [(2, 5), (90, 300)] {
            let config = AutoConfig {
                enabled: true,
                resident: true,
                quiet: Duration::from_secs(quiet),
                min_interval: Duration::from_secs(minimum),
                ..Default::default()
            };
            let mut restarted = OwnerState::seeded(seeds.clone(), 10, Intervals::default());
            restarted.config = ConfigState::Valid(BTreeMap::from([(producer.to_owned(), config)]));
            assert_eq!(restarted.cfg(producer), Some(config.without_server()));
            let mut live = OwnerState::seeded(BTreeMap::new(), 10, Intervals::default());
            live.config = restarted.config.clone();
            let token = SupersedeToken::default();
            token.note_resident(super::super::worktree::LINK_BATCH_REASON);
            live.active = Some(Active {
                producer: producer.into(),
                basis: "revision".into(),
                token: token.clone(),
                supersede_requested: false,
                prev_start: None,
                approval: (String::new(), 0),
                decided_at: 0,
            });
            assert!(live.apply(
                Tagged {
                    producer: producer.into(),
                    token,
                    outcome: LaunchOutcome::Finished {
                        run_id: Some("kept".into()),
                        outcome: AutoOutcome::Imported
                    }
                },
                1,
                Instant::now()
            ));
            assert_eq!(live.cfg(producer), restarted.cfg(producer));
        }
    }
}
