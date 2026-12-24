//! The `hook_turn` daemon operation (#1375): record a turn's baseline, and grade the turn by
//! #1373's rules diff from that baseline to the settled head. See `crate::daemon::hook_turn`.
use super::{CheckoutRegistry, CheckoutRuntime, NotSettled, SettleBusy};
use crate::daemon::hook_turn::{self as turn, Reason, TurnArgs, TurnKey};
use crate::model::IndexPin;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The clock a turn's deadline is on.
type TurnClock<'a> = &'a (dyn Fn() -> Instant + Sync);

impl CheckoutRegistry {
    fn turn_now(&self) -> Instant {
        self.clock_override.unwrap_or_else(Instant::now)
    }

    /// A begin for `key` starts: its baseline is dropped, and the ticket returned lets only
    /// this begin record the next one. The baselines dropped are returned, for the caller to
    /// release outside the registry's lock.
    pub fn turn_start(&mut self, key: TurnKey) -> (u64, Vec<turn::Baseline>) {
        let now = self.turn_now();
        let started = self.turn_baselines.start(key, now);
        // A new expiry deadline for the lifecycle owner.
        self.lifecycle.notify_one();
        started
    }

    /// Record `key`'s baseline for `turn`, for the begin that took `ticket`, with the turn
    /// start's `borrowed` result within the daemon's cap, unless `at` is past `deadline`: the
    /// client stopped waiting, and the turn may already be under way. Either refusal leaves the
    /// key without a baseline: `timeout` past the deadline, `no_baseline` when a later begin
    /// started meanwhile. `Ok` says whether the baseline kept the result.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn turn_begin(
        &mut self,
        key: &TurnKey,
        ticket: u64,
        turn: Option<String>,
        pin: IndexPin,
        rules_hash: Option<String>,
        borrowed: Option<turn::Borrowed>,
        at: Instant,
        deadline: Instant,
    ) -> Result<bool, Reason> {
        if at >= deadline {
            return Err(Reason::Timeout);
        }
        let now = self.turn_now();
        self.turn_baselines
            .begin(key, ticket, turn, pin, rules_hash, borrowed, now)
            .ok_or(Reason::NoBaseline)
    }

    /// `key`'s baseline when it was recorded for `turn`.
    pub fn turn_baseline(&mut self, key: &TurnKey, turn: Option<&str>) -> Option<turn::Baseline> {
        let now = self.turn_now();
        self.turn_baselines.baseline(key, turn, now)
    }

    /// Record a graded result's digest for the turn the begin `ticket` recorded; true when the
    /// same result was reported this turn.
    pub fn turn_reported(&mut self, key: &TurnKey, ticket: u64, digest: String) -> bool {
        let now = self.turn_now();
        self.turn_baselines.reported(key, ticket, digest, now)
    }

    /// Pause `hook_turn` at its named points: `begin_settled`, just after begin settled,
    /// `begin_committing`, just before begin records, `grade_looked_up`, just after grade read
    /// its baseline, and `grade_settled`, after grade settled and compared the head's
    /// generation, just before the diff.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_turn_hook_for_tests(&mut self, hook: Arc<dyn Fn(&'static str) + Send + Sync>) {
        self.test_turn_hook = Some(hook);
    }

    /// `trellis doctor` (#1375): the checkout's live turn baselines and the age in whole
    /// seconds of the newest grade among them. Read-only: nothing is recorded, expired or
    /// evicted, and no checkout is activated or attached.
    pub fn turn_status(
        &self,
        identity: &crate::store::topology::WorkspaceIdentity,
    ) -> (usize, Option<u64>) {
        let (baselines, newest) = self
            .turn_baselines
            .status(&identity.root_key, self.turn_now());
        (baselines, newest.map(|age| age.as_secs()))
    }

    /// The turn baselines recorded (#1375).
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn turn_baselines_for_tests(&self) -> usize {
        self.turn_baselines.len()
    }

    /// The distinct turn-start results the baselines borrow (#1375 part 3).
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn borrowed_results_for_tests(&self) -> usize {
        self.turn_baselines.borrowed_results()
    }

    /// How often each borrowed turn-start result was evaluated for a rules diff (#1536).
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn borrowed_evaluations_for_tests(&self) -> Vec<usize> {
        self.turn_baselines.borrowed_evaluations()
    }
}

impl CheckoutRuntime {
    /// The rules file's content hash now, if it has a valid one.
    fn rules_hash(&self) -> Option<String> {
        let resources = self.resources().ok()?;
        resources
            .store
            .rules_bundle()
            .ok()
            .flatten()
            .map(|config| config.content_hash)
    }

    /// The head's result for a turn starting at `head` to borrow (#1375 part 3): the
    /// Architecture owner's core of `head` under the rules file `rules_hash`, waiting for the
    /// owner on its signal until `cutoff`, as a CLI read waits, and asking for one as a read
    /// does. In the usual case the owner already built it, and borrowing is free. `None`
    /// without a rules file, or when the owner has no such core by `cutoff`: the baseline then
    /// keeps the pin only.
    fn borrow_head(
        &self,
        head: IndexPin,
        rules_hash: Option<&str>,
        now: TurnClock<'_>,
        cutoff: Instant,
    ) -> Option<turn::Borrowed> {
        let hash = rules_hash?;
        let scheduler = self.resources().ok()?.scheduler.clone();
        let wait = cutoff.saturating_duration_since(now());
        let mut check = || {
            anyhow::ensure!(now() < cutoff, "deadline_exceeded");
            Ok(())
        };
        scheduler
            .architecture_core_to_borrow(
                head,
                crate::http::architecture::CoreRules::Exactly(Some(hash)),
                wait,
                &mut check,
            )
            .filter(|core| core.pin == head && core.rules_hash() == Some(hash))
            .map(turn::Borrowed)
    }

    /// #1373's rules diff from `base` to the admitted head, waiting for the Architecture owner
    /// on its signal until [`turn::DIFF_RESERVE`] before `deadline`, as a CLI architecture read
    /// waits. With a `borrowed` start result of the current rules file, the diff starts from that
    /// result and only the head is waited for; otherwise it is the pin route, which needs the
    /// base revision retained. The admitted head's index generation is compared with the
    /// start's before either route: a replaced generation is `baseline_released`, whatever the
    /// rules file did. A released start of the same generation is `rules_changed` when the
    /// rules file is no longer `start_rules`, and `baseline_released` otherwise. A failure the hook reports is the inner `Err`; external SQLite contention
    /// is the outer one, for the caller's bounded retry.
    fn hook_rules_diff(
        &self,
        base: IndexPin,
        borrowed: Option<&turn::Borrowed>,
        start_rules: Option<&str>,
        now: TurnClock<'_>,
        deadline: Instant,
    ) -> anyhow::Result<Result<Value, (Reason, Option<String>)>> {
        let args = json!({ "base": base });
        let head_only = json!({});
        let mut check = || {
            anyhow::ensure!(now() < deadline, "deadline_exceeded");
            Ok(())
        };
        // One cutoff for every wait for the owner, base and head together, which keeps the
        // reserve for the diff.
        let owner_cutoff = deadline.checked_sub(turn::DIFF_RESERVE).unwrap_or_else(now);
        let error = loop {
            let wait = owner_cutoff.saturating_duration_since(now());
            // Chosen again on each pass: a rules edit meanwhile moves the diff to the pin route.
            let current = self.rules_hash();
            let route = borrowed.filter(|borrowed| {
                current.is_some() && borrowed.0.rules_hash() == current.as_deref()
            });
            match route {
                Some(_) => self.await_architecture_tool("check", &head_only, wait, &mut check),
                None => self.await_architecture_tool("diff", &args, wait, &mut check),
            }
            let result = self.evidence_response().and_then(|(response, _)| {
                // First, before either route evaluates or falls back: an admitted head of
                // another index generation released the turn's start, whatever the rules file
                // did (§3.6). An in-place rebuild can replace it while grade waits.
                if response.selected_pin(None)?.index_generation != base.index_generation {
                    return Err(TurnGenerationReplaced.into());
                }
                let payload = match route {
                    Some(borrowed) => {
                        self.rules_diff_borrowed(&response, &args, &borrowed.0, &mut check)?
                    }
                    None => self.architecture_tool(&response, "diff", &args, &mut check)?,
                };
                response.finish(payload)
            });
            match result {
                Ok(payload) => return Ok(Ok(payload)),
                Err(error) if building(&error) && !wait.is_zero() => {
                    // As a CLI architecture read: the owner is waited for on its signal at the
                    // top of the loop, holding no read.
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => break error,
            }
        };
        if crate::store::cli_read_retryable_contention(&error) {
            return Err(error);
        }
        let message = error.to_string();
        let code = message.split(':').next().unwrap_or_default().trim();
        Ok(Err(if building(&error) {
            (Reason::Building, None)
        } else if let Some(diagnostic) = crate::rules::diagnostic(&error) {
            let at = format!(
                "{}:{}:{}",
                diagnostic["path"].as_str().unwrap_or(".trellis/rules.toml"),
                diagnostic["line"],
                diagnostic["column"]
            );
            (Reason::InvalidRules, Some(at))
        } else if error.downcast_ref::<TurnGenerationReplaced>().is_some() {
            // A new generation releases the turn's start whatever the rules file did (§3.6).
            (Reason::BaselineReleased, None)
        } else if error.downcast_ref::<crate::store::PinExpired>().is_some()
            || message.starts_with("revision conflict")
            || code == "pin_expired"
        {
            if self.rules_hash().as_deref() != start_rules {
                (Reason::RulesChanged, None)
            } else {
                (Reason::BaselineReleased, None)
            }
        } else {
            match Reason::of_error(&message) {
                Reason::Failed => (Reason::Failed, Some(code.to_owned())),
                reason => (reason, None),
            }
        }))
    }
}

/// The head a diff's read admitted is of another index generation than the turn's start, which
/// releases the start (#1375 design note §3.6).
#[derive(Debug)]
struct TurnGenerationReplaced;

impl std::fmt::Display for TurnGenerationReplaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pin_expired: the turn start's index generation was replaced")
    }
}

impl std::error::Error for TurnGenerationReplaced {}

/// Drop baselines a begin replaced off the request path, and always outside the registry's
/// lock (#1536): the last borrow of a large result takes a while to free. One releasing thread
/// takes at most [`turn::RELEASE_QUEUE`] at a time; past them, the begin drops its own here.
fn release_baselines(released: Vec<turn::Baseline>) {
    static RELEASER: std::sync::OnceLock<turn::Releaser<Vec<turn::Baseline>>> =
        std::sync::OnceLock::new();
    if released.iter().any(|baseline| baseline.borrowed.is_some()) {
        RELEASER
            .get_or_init(|| turn::Releaser::new(turn::RELEASE_QUEUE))
            .release(released);
    }
}

/// Run the test hook, if one is set, at `point`.
fn reached(
    _registry: &Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    _handle: &tokio::runtime::Handle,
    _point: &'static str,
) {
    #[cfg(feature = "test-support")]
    {
        let hook = _handle.block_on(async { _registry.lock().await.test_turn_hook.clone() });
        if let Some(hook) = hook {
            hook(_point);
        }
    }
}

/// Whether `error` is the Architecture owner's `building`.
fn building(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<crate::http::architecture::ArchitectureBuilding>()
        .is_some()
}

/// A settle that did not finish: the checkout is catching up, has no head yet, or closed.
fn not_settled(error: NotSettled) -> Value {
    match error {
        NotSettled::Deadline(SettleBusy::Read(read)) | NotSettled::Hang(SettleBusy::Read(read)) => {
            match Reason::of_error(&read) {
                Reason::IndexNotReady => turn::not_checked(Reason::IndexNotReady, None),
                Reason::Timeout => turn::not_checked(Reason::Timeout, None),
                _ => turn::not_checked(Reason::CatchingUp, None),
            }
        }
        NotSettled::Released(_) => {
            turn::not_checked(Reason::Failed, Some("checkout_released".into()))
        }
        _ => turn::not_checked(Reason::CatchingUp, None),
    }
}

/// `hook_turn` on the activated `checkout` whose root key is `key`, by `deadline`. Begin
/// records the settled head as the turn's baseline; grade diffs the baseline with the settled
/// head and returns the report, or a typed "not checked" outcome. `registry` is locked only to
/// read or write a baseline, never while the operation waits. It blocks the calling thread.
///
/// An `Err` is an invalid request or external SQLite contention, which the caller retries
/// within its deadline.
///
/// `now` is the clock that `deadline` is on: the daemon passes the real one. Only the settle
/// always reads the real one, and a test's clock moves only after it (#1887).
pub fn hook_turn(
    registry: &Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    handle: &tokio::runtime::Handle,
    checkout: &CheckoutRuntime,
    key: &str,
    args: &TurnArgs,
    now: TurnClock<'_>,
    deadline: Instant,
) -> anyhow::Result<Value> {
    let key = TurnKey {
        session: args.session.clone(),
        agent: args.agent.clone().unwrap_or_default(),
        checkout: key.to_owned(),
    };
    let turn_id = args.turn.as_deref();
    match args.phase {
        turn::Phase::Begin => {
            // First: a begin that reaches the daemon and then does not record leaves no
            // baseline.
            let (ticket, released) =
                handle.block_on(async { registry.lock().await.turn_start(key.clone()) });
            release_baselines(released);
            let head = match checkout.settle_until(deadline) {
                Ok(head) => head,
                Err(error) => return Ok(not_settled(error)),
            };
            // A settle that ended at the deadline is too late to start the turn from.
            if now() >= deadline {
                return Ok(turn::not_checked(Reason::Timeout, None));
            }
            reached(registry, handle, "begin_settled");
            let rules_hash = checkout.rules_hash();
            // The head's result, with time kept to record the baseline without it.
            let cutoff = deadline
                .checked_sub(turn::BORROW_RESERVE)
                .unwrap_or_else(now);
            let borrowed = checkout.borrow_head(head, rules_hash.as_deref(), now, cutoff);
            reached(registry, handle, "begin_committing");
            // The deadline is checked again under the registry lock, at the commit.
            let recorded = handle.block_on(async {
                registry.lock().await.turn_begin(
                    &key,
                    ticket,
                    args.turn.clone(),
                    head,
                    rules_hash,
                    borrowed,
                    now(),
                    deadline,
                )
            });
            let borrowed = match recorded {
                Ok(borrowed) => borrowed,
                Err(reason) => return Ok(turn::not_checked(reason, None)),
            };
            Ok(json!({
                "outcome": "recorded",
                "indexGeneration": head.index_generation.to_string(),
                "indexRevision": head.index_revision,
                "borrowed": borrowed,
            }))
        }
        turn::Phase::Grade => {
            let baseline =
                handle.block_on(async { registry.lock().await.turn_baseline(&key, turn_id) });
            let Some(baseline) = baseline else {
                return Ok(turn::not_checked(Reason::NoBaseline, None));
            };
            reached(registry, handle, "grade_looked_up");
            let head = match checkout.settle_until(deadline) {
                Ok(head) => head,
                Err(error) => return Ok(not_settled(error)),
            };
            if head.index_generation != baseline.pin.index_generation {
                return Ok(turn::not_checked(Reason::BaselineReleased, None));
            }
            // Nothing was published this turn: the diff of a revision with itself is empty.
            if head == baseline.pin {
                return Ok(json!({"outcome": "checked", "report": null}));
            }
            // The generation is compared again in the diff's own admitted read: a rebuild may
            // replace it while grade waits for the owner.
            reached(registry, handle, "grade_settled");
            let diff = match checkout.hook_rules_diff(
                baseline.pin,
                baseline.borrowed.as_ref(),
                baseline.rules_hash.as_deref(),
                now,
                deadline,
            )? {
                Ok(diff) => diff,
                Err((reason, detail)) => return Ok(turn::not_checked(reason, detail)),
            };
            let Some(mut report) = turn::summarize(&diff) else {
                return Ok(json!({"outcome": "checked", "report": null}));
            };
            let digest = turn::digest(&diff);
            let repeat = handle.block_on(async {
                registry
                    .lock()
                    .await
                    .turn_reported(&key, baseline.ticket, digest)
            });
            report["repeat"] = json!(repeat);
            Ok(json!({"outcome": "checked", "report": report}))
        }
    }
}
