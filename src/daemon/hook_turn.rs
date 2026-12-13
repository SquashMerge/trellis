//! Grade each agent turn against the rules (#1375). A client's prompt hook runs
//! `trellis hook grade`, which records the turn's baseline in the daemon (begin); its stop hook
//! runs it again, which compares the settled head with that baseline by #1373's rules diff
//! (grade) and prints the client's hook JSON: silence when the turn changed no deviation, a
//! report or a block when it added one, and a user-only line otherwise.
//!
//! This module is what the CLI and the daemon share: the hook input, the operation's closed
//! arguments, the typed "not checked" outcomes, the in-memory turn baselines, the report the
//! daemon returns, and the text and envelopes the CLI prints.
//!
//! Baselines live in memory only, beside #1463's hook sessions and with their bounds: one
//! expires [`BASELINE_IDLE`] after it was last used (the daemon's lifecycle owner sweeps them at
//! its deadlines), beyond [`MAX_BASELINES`] the one used least recently is evicted, and a daemon
//! restart loses them all. A baseline holds the turn's index pin and, when the Architecture
//! owner had it within begin's bound, the turn start's result itself (part 3 of #1375): a
//! borrowed `Arc` that outlives the owner's eviction, so a turn longer than the index's
//! retention is still graded. At most [`MAX_BORROWED`] distinct results are borrowed across the
//! daemon; past them a baseline keeps the pin only, and a turn whose start revision the index
//! released is then `baseline_released`.
//!
//! Claude Code's `SubagentStart` and `SubagentStop` are a subagent's begin and grade, keyed by
//! its `agent_id`, and the report goes to the subagent.
use crate::architecture_core::ArchitectureCore;
use crate::model::IndexPin;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most hook input the CLI reads: the bound install uses for client files. A Stop input
/// carries the agent's whole last message.
pub const MAX_INPUT_BYTES: u64 = 1024 * 1024;
/// The longest ID in the hook input, in bytes, as a hook session's ID.
pub const MAX_ID_BYTES: usize = crate::mcp::event_prompt::MAX_SESSION_ID_BYTES;
/// The longest `cwd` the input may give.
pub const MAX_CWD_BYTES: usize = 4096;
/// Begin's whole exchange with the daemon.
pub const BEGIN_BOUND: Duration = Duration::from_secs(2);
/// Grade's default bound, `--wait-secs`.
pub const DEFAULT_WAIT_SECS: u64 = 30;
/// Grade's largest bound.
pub const MAX_WAIT_SECS: u64 = 120;
/// Of the client's bound, what the daemon leaves for its reply to arrive in.
pub const REPLY_MARGIN: Duration = Duration::from_millis(250);
/// Of grade's bound, what the daemon keeps for the diff once the Architecture owner has the
/// head's result: the owner is waited for until then.
pub const DIFF_RESERVE: Duration = Duration::from_secs(1);
/// Turn baselines the daemon keeps, across all checkouts.
pub const MAX_BASELINES: usize = 32;
/// Distinct turn-start results the baselines borrow, across all checkouts (#1375 Q4).
pub const MAX_BORROWED: usize = 4;
/// Released baselines waiting for the releasing thread (#1536); past them a begin drops its
/// own, outside the registry's lock. With the one being dropped, at most this plus one.
pub const RELEASE_QUEUE: usize = 2;
/// Of begin's bound, what the daemon keeps for recording the baseline once it stops waiting for
/// the Architecture owner's result.
pub const BORROW_RESERVE: Duration = Duration::from_millis(250);
/// A baseline nobody used for this long is dropped.
pub const BASELINE_IDLE: Duration = Duration::from_secs(60 * 60);
/// The most distinct results one turn reports; past them every result is a repeat.
pub const MAX_REPORTED: usize = 16;
/// The longest report text, in bytes.
pub const MAX_REPORT_BYTES: usize = 4096;
/// The most deviation rows one report lists; the rest are "and N more".
pub const MAX_ROWS: usize = 20;
/// The longest reference spelling a row quotes, in bytes.
pub const MAX_SPELLING_BYTES: usize = 120;
/// The longest path, layer or rule name a row quotes, in bytes.
pub const MAX_NAME_BYTES: usize = 200;

/// Which half of a turn a hook event is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The user's prompt was submitted: record the turn's baseline.
    Begin,
    /// The agent is stopping: grade the turn.
    Grade,
}

impl Phase {
    pub fn code(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Grade => "grade",
        }
    }

    /// The phase of a client hook event, for the events this command handles.
    pub fn of_event(event: &str) -> Option<Self> {
        match event {
            "UserPromptSubmit" | "SubagentStart" => Some(Self::Begin),
            "Stop" | "SubagentStop" => Some(Self::Grade),
            _ => None,
        }
    }
}

/// Whether a hook event is a subagent's own start or stop.
pub fn subagent_event(event: &str) -> bool {
    matches!(event, "SubagentStart" | "SubagentStop")
}

/// The client whose hook runs the command, which decides the output envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    Claude,
    Codex,
}

/// When grade blocks the stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailOn {
    /// Never: new deviations are reported.
    None,
    /// When the turn added an unexcepted production deviation.
    New,
}

/// An ID from the hook input: 1 to [`MAX_ID_BYTES`] bytes of printable ASCII.
pub fn valid_id(id: &str) -> bool {
    crate::mcp::event_prompt::valid_session_id(id)
}

/// The fields of a client hook's JSON input that grading reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookInput {
    /// `session_id`.
    pub session: String,
    /// `hook_event_name`.
    pub event: String,
    /// `prompt_id` (Claude Code) or `turn_id` (Codex), when given.
    pub turn: Option<String>,
    /// `agent_id`, inside a subagent.
    pub agent: Option<String>,
    /// `cwd`, the directory the agent works in.
    pub cwd: Option<PathBuf>,
    /// `stop_hook_active`: this stop follows a continuation a stop hook caused.
    pub stop_hook_active: bool,
}

/// Read a client hook's JSON input: at most [`MAX_INPUT_BYTES`], an object with a valid
/// `session_id` and `hook_event_name`, and valid optional fields. `None` is `invalid_input`.
pub fn read_input(input: impl std::io::Read) -> Option<HookInput> {
    use std::io::Read;
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let object = value.as_object()?;
    // An optional field is absent or null, or valid.
    let optional = |name: &str| -> Option<Option<&Value>> {
        match object.get(name) {
            None | Some(Value::Null) => Some(None),
            Some(value) => Some(Some(value)),
        }
    };
    let id = |name: &str| -> Option<Option<String>> {
        match optional(name)? {
            None => Some(None),
            Some(value) => {
                let id = value.as_str().filter(|id| valid_id(id))?;
                Some(Some(id.to_owned()))
            }
        }
    };
    let session = id("session_id")??;
    let event = id("hook_event_name")??;
    let prompt = id("prompt_id")?;
    let turn = id("turn_id")?;
    let agent = id("agent_id")?;
    let cwd = match optional("cwd")? {
        None => None,
        Some(value) => {
            let cwd = value.as_str().filter(|cwd| {
                cwd.len() <= MAX_CWD_BYTES && !cwd.contains('\0') && cwd.starts_with('/')
            })?;
            Some(PathBuf::from(cwd))
        }
    };
    let stop_hook_active = match optional("stop_hook_active")? {
        None => false,
        Some(value) => value.as_bool()?,
    };
    Some(HookInput {
        session,
        event,
        turn: prompt.or(turn),
        agent,
        cwd,
        stop_hook_active,
    })
}

/// The `hook_turn` arguments of a hook input under the client bound `wait` (begin's is
/// [`BEGIN_BOUND`]), or `None` for `invalid_input`: an event this command does not handle, or a
/// subagent event without an `agent_id` or from a client other than Claude Code. A subagent's
/// turn is the subagent itself: it is keyed by its `agent_id`, unique per subagent, and carries
/// no turn ID, because the parent's `prompt_id` can change while a background subagent runs.
pub fn turn_args(input: &HookInput, client: Client, wait: Duration) -> Option<TurnArgs> {
    let phase = Phase::of_event(&input.event)?;
    let subagent = subagent_event(&input.event);
    if subagent && (client != Client::Claude || input.agent.is_none()) {
        return None;
    }
    Some(TurnArgs {
        phase,
        session: input.session.clone(),
        turn: if subagent { None } else { input.turn.clone() },
        agent: input.agent.clone(),
        wait: match phase {
            Phase::Begin => BEGIN_BOUND,
            Phase::Grade => wait,
        },
    })
}

/// The `hook_turn` daemon operation's arguments: `{phase, session, turn, agent, waitMs}`,
/// closed. `turn` and `agent` may be null.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnArgs {
    pub phase: Phase,
    pub session: String,
    pub turn: Option<String>,
    pub agent: Option<String>,
    /// The client's whole bound.
    pub wait: Duration,
}

/// The typed refusal of `hook_turn` arguments [`TurnArgs::parse`] rejects.
pub const ARGS_INVALID: &str =
    "invalid_request: hook_turn takes phase, session, turn, agent and waitMs";

impl TurnArgs {
    pub fn to_value(&self) -> Value {
        json!({
            "phase": self.phase.code(),
            "session": self.session,
            "turn": self.turn,
            "agent": self.agent,
            "waitMs": self.wait.as_millis() as u64,
        })
    }

    pub fn parse(args: &Value) -> anyhow::Result<Self> {
        Self::parsed(args).ok_or_else(|| anyhow::anyhow!(ARGS_INVALID))
    }

    fn parsed(args: &Value) -> Option<Self> {
        let object = args.as_object()?;
        const FIELDS: [&str; 5] = ["phase", "session", "turn", "agent", "waitMs"];
        if !object.keys().all(|key| FIELDS.contains(&key.as_str())) {
            return None;
        }
        let phase = match object.get("phase")?.as_str()? {
            "begin" => Phase::Begin,
            "grade" => Phase::Grade,
            _ => return None,
        };
        let session = object
            .get("session")?
            .as_str()
            .filter(|id| valid_id(id))?
            .to_owned();
        let id = |name: &str| -> Option<Option<String>> {
            match object.get(name) {
                None | Some(Value::Null) => Some(None),
                Some(value) => Some(Some(value.as_str().filter(|id| valid_id(id))?.to_owned())),
            }
        };
        let wait = object
            .get("waitMs")?
            .as_u64()
            .filter(|ms| (1..=MAX_WAIT_SECS * 1000).contains(ms))?;
        Some(Self {
            phase,
            session,
            turn: id("turn")?,
            agent: id("agent")?,
            wait: Duration::from_millis(wait),
        })
    }

    /// The daemon's own bound: the client's, less the time its reply needs to arrive.
    pub fn daemon_budget(wait: Duration) -> Duration {
        wait.saturating_sub(REPLY_MARGIN.min(wait / 4))
    }
}

/// Why a turn was not checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// No daemon, or the connect was refused or full; nothing was sent.
    DaemonUnavailable,
    /// The deadline passed before a reply, or the daemon's own deadline passed.
    Timeout,
    /// The deadline passed after the request may have been delivered.
    OutcomeUnknown,
    /// The checkout did not settle by the deadline.
    CatchingUp,
    /// The Architecture owner was still building at the deadline (#798).
    Building,
    /// The checkout has no published head yet.
    IndexNotReady,
    /// No begin for this turn: no prompt hook, a daemon restart, an expired or evicted
    /// baseline, or a turn ID that does not match.
    NoBaseline,
    /// The turn's start revision was released, or the index generation changed.
    BaselineReleased,
    /// The rules file changed this turn and the start revision was released.
    RulesChanged,
    /// The rules file has a located error.
    InvalidRules,
    /// The hook input is malformed, or names no checkout.
    InvalidInput,
    /// The checkout has no rules file: nothing to grade, and nothing is printed.
    RulesNotFound,
    /// Any other typed daemon failure, by its code.
    Failed,
}

impl Reason {
    pub const ALL: [Self; 13] = [
        Self::DaemonUnavailable,
        Self::Timeout,
        Self::OutcomeUnknown,
        Self::CatchingUp,
        Self::Building,
        Self::IndexNotReady,
        Self::NoBaseline,
        Self::BaselineReleased,
        Self::RulesChanged,
        Self::InvalidRules,
        Self::InvalidInput,
        Self::RulesNotFound,
        Self::Failed,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::DaemonUnavailable => "daemon_unavailable",
            Self::Timeout => "timeout",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::CatchingUp => "catching_up",
            Self::Building => "building",
            Self::IndexNotReady => "index_not_ready",
            Self::NoBaseline => "no_baseline",
            Self::BaselineReleased => "baseline_released",
            Self::RulesChanged => "rules_changed",
            Self::InvalidRules => "invalid_rules",
            Self::InvalidInput => "invalid_input",
            Self::RulesNotFound => "rules_not_found",
            Self::Failed => "failed",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.code() == code)
    }

    /// The reason of a typed daemon error, by its code (the text before the first `:`).
    pub fn of_error(error: &str) -> Self {
        match error.split(':').next().unwrap_or_default().trim() {
            "daemon_unavailable" | "daemon_stopping" => Self::DaemonUnavailable,
            "deadline_exceeded" | "storage_busy" => Self::Timeout,
            "outcome_unknown" => Self::OutcomeUnknown,
            "index_not_ready" => Self::IndexNotReady,
            "rules_not_found" => Self::RulesNotFound,
            _ => Self::Failed,
        }
    }

    /// What the user is shown, after "not checked this turn". `detail` is the located error of
    /// `invalid_rules` or the code of `failed`; `wait_secs` is the command's bound.
    fn shown(self, detail: Option<&str>, wait_secs: u64) -> String {
        match self {
            Self::DaemonUnavailable => "daemon not running".into(),
            Self::Timeout | Self::OutcomeUnknown => format!("timed out after {wait_secs} s"),
            Self::CatchingUp => "index still catching up".into(),
            Self::Building => "rules still being computed".into(),
            Self::IndexNotReady => "index not ready".into(),
            Self::NoBaseline => "no turn baseline".into(),
            Self::BaselineReleased => "turn start no longer retained".into(),
            Self::RulesChanged => "rules file changed this turn".into(),
            Self::InvalidRules => match detail {
                Some(at) => format!("invalid rules at {}", quoted(at, MAX_NAME_BYTES)),
                None => "invalid rules".into(),
            },
            Self::InvalidInput => "invalid hook input".into(),
            Self::RulesNotFound => "no rules file".into(),
            Self::Failed => match detail {
                Some(code) => format!("check failed: {}", quoted(code, MAX_NAME_BYTES)),
                None => "check failed".into(),
            },
        }
    }
}

/// A "not checked" outcome, as the daemon replies and `--format json` prints it.
pub fn not_checked(reason: Reason, detail: Option<String>) -> Value {
    let mut value = json!({"outcome": "not_checked", "reason": reason.code()});
    if let Some(detail) = detail {
        value["detail"] = json!(detail);
    }
    value
}

/// A baseline's identity: the client session, the agent (empty for the main agent) and the
/// checkout's root key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TurnKey {
    pub session: String,
    pub agent: String,
    pub checkout: String,
}

/// A turn start's Architecture result, borrowed from the owner: holding it keeps it alive
/// after the owner evicts it ("One computation per revision"). Two are equal when they are the
/// same result.
#[derive(Clone)]
pub(crate) struct Borrowed(pub(crate) Arc<ArchitectureCore>);

impl std::fmt::Debug for Borrowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Borrowed").field(&self.0.pin).finish()
    }
}

impl PartialEq for Borrowed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Borrowed {}

/// Drops values on one long-lived thread, fed through a queue of a fixed capacity (#1536): a
/// begin's released baselines, whose last borrowed result takes a while to free. A value the
/// queue has no room for, or that no thread could be started for, is dropped by the caller.
/// Nothing blocks and nothing panics.
pub(crate) struct Releaser<T> {
    queue: Option<std::sync::mpsc::SyncSender<T>>,
    /// Values handed to the thread and not yet dropped by it.
    outstanding: Arc<std::sync::atomic::AtomicUsize>,
}

impl<T: Send + 'static> Releaser<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        use std::sync::atomic::Ordering;
        let outstanding = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (queue, values) = std::sync::mpsc::sync_channel::<T>(capacity);
        let dropped = outstanding.clone();
        let started = std::thread::Builder::new()
            .name("trellis-turn-release".into())
            .spawn(move || {
                for value in values {
                    drop(value);
                    dropped.fetch_sub(1, Ordering::AcqRel);
                }
            });
        Self {
            queue: started.is_ok().then_some(queue),
            outstanding,
        }
    }

    /// Hand `value` to the thread, or drop it here when the queue is full or has no thread.
    pub(crate) fn release(&self, value: T) {
        use std::sync::atomic::Ordering;
        let Some(queue) = &self.queue else {
            return drop(value);
        };
        self.outstanding.fetch_add(1, Ordering::AcqRel);
        if let Err(
            std::sync::mpsc::TrySendError::Full(refused)
            | std::sync::mpsc::TrySendError::Disconnected(refused),
        ) = queue.try_send(value)
        {
            self.outstanding.fetch_sub(1, Ordering::AcqRel);
            drop(refused);
        }
    }

    /// Values handed to the thread and not yet dropped.
    #[cfg(test)]
    pub(crate) fn outstanding(&self) -> usize {
        self.outstanding.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// One turn's baseline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Baseline {
    /// The begin that recorded it: a grade commits its report only while this is still the
    /// key's latest begin.
    pub ticket: u64,
    /// The turn ID begin was given, if any; grade must give the same.
    pub turn: Option<String>,
    /// The settled head at the turn's start.
    pub pin: IndexPin,
    /// The rules file's content hash at the turn's start, if it had one.
    pub rules_hash: Option<String>,
    /// The turn start's result, when begin borrowed one.
    pub(crate) borrowed: Option<Borrowed>,
    /// The digests of the results reported this turn, at most [`MAX_REPORTED`].
    pub reported: Vec<String>,
}

/// One key's state: the ticket of its latest begin, and the baseline that begin recorded, if it
/// has recorded one yet.
struct Entry {
    ticket: u64,
    baseline: Option<Baseline>,
    last_used: Instant,
    /// When a grade last found the turn's baseline, if one did, whatever its outcome.
    graded: Option<Instant>,
}

/// The daemon's turn baselines, by [`TurnKey`].
#[derive(Default)]
pub struct TurnBaselines {
    entries: HashMap<TurnKey, Entry>,
    tickets: u64,
}

impl TurnBaselines {
    /// A begin for `key` starts at `now`: the key's baseline is dropped at once, so a begin
    /// that then fails leaves no baseline (grade is `no_baseline`), never the previous turn's.
    /// The ticket lets only this begin record the next one. Past [`MAX_BASELINES`] the key used
    /// least recently is evicted.
    ///
    /// The baselines this drops are handed back with the ticket, not dropped here (#1536): a
    /// borrowed result can be the last owner of a large core, so the caller drops them once it
    /// no longer holds the registry's lock.
    pub fn start(&mut self, key: TurnKey, now: Instant) -> (u64, Vec<Baseline>) {
        let mut released = self.expired(now);
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_BASELINES {
            // The least recently used goes; ties by key, so eviction is deterministic.
            let oldest = self
                .entries
                .iter()
                .min_by(|a, b| a.1.last_used.cmp(&b.1.last_used).then(a.0.cmp(b.0)))
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                released.extend(
                    self.entries
                        .remove(&oldest)
                        .and_then(|entry| entry.baseline),
                );
            }
        }
        self.tickets += 1;
        let replaced = self.entries.insert(
            key,
            Entry {
                ticket: self.tickets,
                baseline: None,
                last_used: now,
                graded: None,
            },
        );
        released.extend(replaced.and_then(|entry| entry.baseline));
        (self.tickets, released)
    }

    /// Record `key`'s baseline for `turn` at `now`, for the begin that took `ticket`, with the
    /// turn start's `borrowed` result unless that would make more than [`MAX_BORROWED`] distinct
    /// results borrowed. `None`, and nothing recorded, when a later begin started meanwhile or
    /// the key was dropped; otherwise whether the baseline kept the result.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin(
        &mut self,
        key: &TurnKey,
        ticket: u64,
        turn: Option<String>,
        pin: IndexPin,
        rules_hash: Option<String>,
        borrowed: Option<Borrowed>,
        now: Instant,
    ) -> Option<bool> {
        if self.entries.get(key)?.ticket != ticket {
            return None;
        }
        // Sessions at the same result share it, at no cost.
        let borrowed = borrowed.filter(|borrowed| {
            let held = self.borrowed();
            held.contains(&borrowed) || held.len() < MAX_BORROWED
        });
        let entry = self.entries.get_mut(key)?;
        let kept = borrowed.is_some();
        entry.baseline = Some(Baseline {
            ticket,
            turn,
            pin,
            rules_hash,
            borrowed,
            reported: Vec::new(),
        });
        entry.last_used = now;
        Some(kept)
    }

    /// The distinct results the baselines borrow.
    fn borrowed(&self) -> Vec<&Borrowed> {
        let mut held: Vec<&Borrowed> = Vec::new();
        for borrowed in self
            .entries
            .values()
            .filter_map(|entry| entry.baseline.as_ref()?.borrowed.as_ref())
        {
            if !held.contains(&borrowed) {
                held.push(borrowed);
            }
        }
        held
    }

    /// How many distinct results the baselines borrow.
    pub fn borrowed_results(&self) -> usize {
        self.borrowed().len()
    }

    /// How often each borrowed result was evaluated for a rules diff (#1536).
    #[cfg(feature = "test-support")]
    pub fn borrowed_evaluations(&self) -> Vec<usize> {
        self.borrowed()
            .iter()
            .map(|borrowed| borrowed.0.diff_check_evaluations_for_tests())
            .collect()
    }

    /// `key`'s baseline when it was recorded for `turn`, which marks it used and graded at
    /// `now`: only grade asks for a baseline.
    pub fn baseline(
        &mut self,
        key: &TurnKey,
        turn: Option<&str>,
        now: Instant,
    ) -> Option<Baseline> {
        self.expire(now);
        let entry = self.entries.get_mut(key)?;
        let baseline = entry
            .baseline
            .as_ref()
            .filter(|baseline| baseline.turn.as_deref() == turn)?
            .clone();
        entry.last_used = now;
        entry.graded = Some(now);
        Some(baseline)
    }

    /// Record that a result with `digest` was found for the turn whose baseline the begin
    /// `ticket` recorded for `key`. True when it is a repeat: the same result was already
    /// reported this turn, or this turn already reported [`MAX_REPORTED`] distinct results,
    /// which bounds what one turn can be continued for. When a later begin started meanwhile,
    /// the grade is stale: it is not a repeat, and the successor's history is left alone, even
    /// at the same pin and turn ID.
    pub fn reported(&mut self, key: &TurnKey, ticket: u64, digest: String, now: Instant) -> bool {
        let Some(entry) = self
            .entries
            .get_mut(key)
            .filter(|entry| entry.ticket == ticket)
        else {
            return false;
        };
        let Some(baseline) = entry.baseline.as_mut() else {
            return false;
        };
        entry.last_used = now;
        if baseline.reported.contains(&digest) || baseline.reported.len() >= MAX_REPORTED {
            return true;
        }
        baseline.reported.push(digest);
        false
    }

    /// Drop every key not used for [`BASELINE_IDLE`] by `now`.
    pub fn expire(&mut self, now: Instant) {
        drop(self.expired(now));
    }

    /// [`Self::expire`], handing back the baselines it removes.
    fn expired(&mut self, now: Instant) -> Vec<Baseline> {
        let mut released = Vec::new();
        self.entries.retain(|_, entry| {
            let live = now < entry.last_used + BASELINE_IDLE;
            if !live {
                released.extend(entry.baseline.take());
            }
            live
        });
        released
    }

    /// `trellis doctor` (#1375): how many live baselines `checkout` has recorded, and how long
    /// before `now` the most recently graded of them was graded. Read-only: nothing expires or
    /// moves.
    pub fn status(&self, checkout: &str, now: Instant) -> (usize, Option<Duration>) {
        let live: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                key.checkout == checkout
                    && entry.baseline.is_some()
                    && now < entry.last_used + BASELINE_IDLE
            })
            .map(|(_, entry)| entry)
            .collect();
        let newest = live.iter().filter_map(|entry| entry.graded).max();
        (
            live.len(),
            newest.map(|at| now.saturating_duration_since(at)),
        )
    }

    /// When the next key expires, if any is kept.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.entries
            .values()
            .map(|entry| entry.last_used + BASELINE_IDLE)
            .min()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A count from a diff's `counts`.
fn count(diff: &Value, field: &str) -> u64 {
    diff["counts"][field].as_u64().unwrap_or(0)
}

/// The report of a #1373 diff payload, as the daemon returns it: the revisions, the counts and
/// the first [`MAX_ROWS`] new and then fixed rows, each with its identity, layers and sample.
/// `None` when the turn added and fixed nothing: unconfirmed changes and exceptions alone are
/// silent.
pub fn summarize(diff: &Value) -> Option<Value> {
    let (new, fixed) = (count(diff, "new"), count(diff, "fixed"));
    if new == 0 && fixed == 0 {
        return None;
    }
    let rows = |field: &str, limit: usize| -> Vec<Value> {
        diff[field]
            .as_array()
            .into_iter()
            .flatten()
            .take(limit)
            .map(|change| {
                json!({
                    "rule": change["rule"],
                    "source": change["source"]["path"],
                    "sourceLayer": change["sourceLayer"],
                    "destination": change["destination"],
                    "destinationLayer": change["destinationLayer"],
                    "sample": change["sample"],
                })
            })
            .collect()
    };
    let new_rows = rows("new", MAX_ROWS);
    let fixed_rows = rows("fixed", MAX_ROWS - new_rows.len());
    Some(json!({
        "indexRevision": diff["indexRevision"],
        "baseRevision": diff["base"]["indexRevision"],
        "counts": {"new": new, "fixed": fixed, "unconfirmed": count(diff, "unconfirmed")},
        "new": new_rows,
        "fixed": fixed_rows,
    }))
}

/// The digest of a diff's `new` and `fixed` identities: two results with the same digest
/// report the same changes.
pub fn digest(diff: &Value) -> String {
    use sha2::{Digest, Sha256};
    let identities: Vec<Value> = ["new", "fixed"]
        .into_iter()
        .flat_map(|field| {
            diff[field]
                .as_array()
                .into_iter()
                .flatten()
                .map(move |change| {
                    json!([
                        field,
                        change["rule"],
                        change["source"],
                        change["destination"],
                        change["sid"]
                    ])
                })
        })
        .collect();
    hex::encode(Sha256::digest(
        Value::Array(identities).to_string().as_bytes(),
    ))
}

/// `text` without control characters or backticks, cut to `max` bytes on a character
/// boundary (with `…` when cut), in backticks. Repository strings are untrusted (T00).
fn quoted(text: &str, max: usize) -> String {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '`' { '\'' } else { c })
        .collect();
    let cut = if clean.len() <= max {
        clean
    } else {
        let mut end = max.saturating_sub('…'.len_utf8());
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &clean[..end])
    };
    format!("`{cut}`")
}

/// A quoted string field, or `None`.
fn name(value: &Value) -> Option<String> {
    value.as_str().map(|text| quoted(text, MAX_NAME_BYTES))
}

/// ` (layer `x`)`, or ` (in no layer)`.
fn layer(value: &Value) -> String {
    match name(value) {
        Some(layer) => format!(" (layer {layer})"),
        None => " (in no layer)".into(),
    }
}

/// One row's line: the source and its layer, the destination by kind, the rule and the sample.
fn row_line(kind: &str, row: &Value) -> String {
    let source = name(&row["source"]).unwrap_or_else(|| "`?`".into());
    let rule = name(&row["rule"]).unwrap_or_else(|| "`?`".into());
    let destination = &row["destination"];
    let mut line = if row["rule"] == "$unassigned" {
        format!("- {kind}: {source} in no layer")
    } else {
        let mut line = format!("- {kind}: {source}{}", layer(&row["sourceLayer"]));
        if !destination.is_null() {
            let target = match destination["kind"].as_str() {
                Some("externalPackage") => format!(
                    "package {}",
                    name(&destination["package"]).unwrap_or_else(|| "`?`".into())
                ),
                Some("endpoint") => {
                    let method = destination["method"].as_str().unwrap_or("?");
                    let path = destination["pathTemplate"].as_str().unwrap_or("?");
                    quoted(&format!("{method} {path}"), MAX_NAME_BYTES)
                }
                _ => format!(
                    "{}{}",
                    name(&destination["path"]).unwrap_or_else(|| "`?`".into()),
                    layer(&row["destinationLayer"])
                ),
            };
            line.push_str(&format!(" -> {target}"));
        }
        line
    };
    line.push_str(&format!(", rule {rule}"));
    let sample = &row["sample"];
    if let Some(path) = sample["path"].as_str() {
        let at = match sample["lines"]["start"].as_u64() {
            Some(start) => format!("{path}:{start}"),
            None => path.to_owned(),
        };
        line.push_str(&format!(", at {}", quoted(&at, MAX_NAME_BYTES)));
        if let Some(spelling) = sample["spelling"].as_str() {
            line.push_str(&format!(" {}", quoted(spelling, MAX_SPELLING_BYTES)));
        }
    }
    line
}

fn plural(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The report text: a headline, one line per row, "and N more", the unconfirmed count and,
/// when the turn added a deviation, what to do. At most [`MAX_REPORT_BYTES`].
pub fn report_text(report: &Value) -> String {
    let new = report["counts"]["new"].as_u64().unwrap_or(0);
    let fixed = report["counts"]["fixed"].as_u64().unwrap_or(0);
    let unconfirmed = report["counts"]["unconfirmed"].as_u64().unwrap_or(0);
    let revisions = format!(
        "(rules at index revision {}, turn start {})",
        report["indexRevision"], report["baseRevision"]
    );
    let headline = match (new, fixed) {
        (0, fixed) => format!(
            "Trellis: this turn fixed {} {revisions}.",
            plural(fixed, "architecture deviation", "architecture deviations")
        ),
        (new, 0) => format!(
            "Trellis: this turn added {} {revisions}.",
            plural(new, "architecture deviation", "architecture deviations")
        ),
        (new, fixed) => format!(
            "Trellis: this turn added {} and fixed {fixed} {revisions}.",
            plural(new, "architecture deviation", "architecture deviations")
        ),
    };
    let mut tail = Vec::new();
    if unconfirmed > 0 {
        tail.push(format!(
            "{} unconfirmed (evidence is catching up).",
            plural(unconfirmed, "change", "changes")
        ));
    }
    if new > 0 {
        tail.push(
            "Fix the reference, or ask for a reviewed exception in .trellis/rules.toml. trellis_rules_explain explains a row."
                .into(),
        );
    }
    // The "and N more" line is at most this long.
    const MORE: usize = 32;
    let fixed_lines =
        headline.len() + tail.iter().map(|line| line.len() + 1).sum::<usize>() + MORE + 1;
    let mut lines = vec![headline];
    let mut used = fixed_lines;
    let mut shown = 0u64;
    let rows = report["new"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| ("new", row))
        .chain(
            report["fixed"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| ("fixed", row)),
        );
    for (kind, row) in rows {
        let line = row_line(kind, row);
        if used + line.len() + 1 > MAX_REPORT_BYTES {
            break;
        }
        used += line.len() + 1;
        lines.push(line);
        shown += 1;
    }
    let more = (new + fixed).saturating_sub(shown);
    if more > 0 {
        lines.push(format!("- and {more} more."));
    }
    lines.extend(tail);
    lines.join("\n")
}

/// The JSON a hook prints for an outcome, or `None` for silence: nothing changed, a repeat in
/// report mode, `rules_not_found`, or a begin. `event` is the hook's `hook_event_name`.
pub fn envelope(
    outcome: &Value,
    client: Client,
    fail_on: FailOn,
    event: &str,
    wait_secs: u64,
) -> Option<Value> {
    let user = |text: String| Some(json!({"systemMessage": text}));
    match outcome["outcome"].as_str()? {
        "not_checked" => {
            let reason = outcome["reason"]
                .as_str()
                .and_then(Reason::parse)
                .unwrap_or(Reason::Failed);
            if reason == Reason::RulesNotFound {
                return None;
            }
            user(format!(
                "Trellis: architecture not checked this turn ({}).",
                reason.shown(outcome["detail"].as_str(), wait_secs)
            ))
        }
        "checked" => {
            let report = outcome.get("report").filter(|report| !report.is_null())?;
            let new = report["counts"]["new"].as_u64().unwrap_or(0);
            if report["repeat"] == true {
                // Each distinct result reaches the agent at most once a turn.
                return (fail_on == FailOn::New && new > 0).then(|| {
                    json!({"systemMessage": format!(
                        "Trellis: {} this turn.",
                        plural(
                            new,
                            "new architecture deviation remains",
                            "new architecture deviations remain"
                        )
                    )})
                });
            }
            let text = report_text(report);
            if new == 0 {
                // A fixed deviation needs no action: the user only.
                user(text)
            } else if fail_on == FailOn::New || client == Client::Codex {
                Some(json!({"decision": "block", "reason": text}))
            } else {
                Some(json!({"hookSpecificOutput": {
                    "hookEventName": event, "additionalContext": text}}))
            }
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "hook_turn_tests.rs"]
mod tests;
