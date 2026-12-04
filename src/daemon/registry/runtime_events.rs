//! The checkout's MCP event owner (#1456). One per active runtime, beside its `AutoRunOwner`.
//! It sleeps on its own wake (Decision 0009 §8's pattern: a sticky flag, so a burst of hints
//! is one wake and none is lost), which three owner-published signals ring:
//!
//! - every bump of the runtime's state signal, whose senders include every worker step and
//!   publication and the Architecture owner at the end of each turn;
//! - the automatic re-run owner, when a published status changes its state, reason or run;
//! - a new subscription that waits for its first reading.
//!
//! On each wake it reads published state only, and only for the event kinds a subscription
//! wants:
//!
//! - the languages' read states at the head, as describe reports them (one read, under the
//!   background lease automatic re-runs use, so it never keeps the checkout active);
//! - the head's published Architecture core, never asking for one to be built;
//! - the automatic re-run owner's published statuses.
//!
//! It publishes what changed into the checkout's [`EventHub`]. It never writes, enqueues, takes
//! an admission lease, hints the Architecture owner, bumps the runtime's state signal, or
//! starts, approves or cancels a producer. Its 60 s wait is a liveness backstop only.
use super::{ActiveResources, CheckoutRuntime};
use crate::http::RuntimePhase;
use crate::mcp::events::{
    AttentionRow, DeviationDelta, DeviationReading, EventHub, Kind, LanguageRow,
};
use crate::model::IndexPin;
use crate::producer::auto::AttentionNeed;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

/// A liveness backstop only: every change it reports arrives on a signal.
const BACKSTOP: Duration = Duration::from_secs(60);

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

/// The owner's wake: setting the flag cannot fail, so no ring is lost.
#[derive(Default)]
struct Wake {
    woken: Mutex<bool>,
    changed: Condvar,
}

impl Wake {
    fn ring(&self) {
        *self.woken.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    /// Wait for a ring, at most `timeout`, and clear it before the next reading, so a ring
    /// during that reading causes another.
    fn wait(&self, timeout: Duration) {
        let mut woken = self.woken.lock().unwrap_or_else(PoisonError::into_inner);
        if !*woken {
            woken = self
                .changed
                .wait_timeout(woken, timeout)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *woken = false;
    }
}

/// A started owner: its token, the hub it publishes into and its runtime.
type Started = (u64, Arc<EventHub>, Weak<CheckoutRuntime>);

/// The runtime's one event owner.
#[derive(Default)]
pub(crate) struct EventOwner {
    closed: Arc<AtomicBool>,
    wake: Arc<Wake>,
    started: Mutex<Option<Started>>,
    /// Readings of published state, for tests that count them.
    #[cfg(feature = "test-support")]
    readings: Arc<AtomicU64>,
    /// Run once a pass has sampled interest, before it reads anything (#1456).
    #[cfg(feature = "test-support")]
    read_hook: ReadHook,
}

#[cfg(feature = "test-support")]
type ReadHook = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

impl EventOwner {
    /// Start the owner thread, publishing into `hub`. Called once, when the runtime activates.
    pub(crate) fn start(&self, runtime: &Arc<CheckoutRuntime>, hub: Arc<EventHub>) {
        let Ok(resources) = runtime.resources() else {
            return;
        };
        let token = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
        *self.started.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((token, hub.clone(), Arc::downgrade(runtime)));
        let ring = {
            let wake = self.wake.clone();
            Arc::new(move || wake.ring()) as Arc<dyn Fn() + Send + Sync>
        };
        resources.scheduler.set_state_listener(Some(ring.clone()));
        runtime.auto_run.set_status_listener(Some(ring.clone()));
        let (closed, wake, owner_hub) = (self.closed.clone(), self.wake.clone(), hub.clone());
        let weak = Arc::downgrade(runtime);
        #[cfg(feature = "test-support")]
        let readings = self.readings.clone();
        #[cfg(feature = "test-support")]
        let read_hook = self.read_hook.clone();
        let started = std::thread::Builder::new()
            .name("trellis-events".to_owned())
            .spawn(move || {
                let mut owner = Readings::default();
                loop {
                    if closed.load(Ordering::Acquire) {
                        return;
                    }
                    let Some(runtime) = weak.upgrade() else {
                        return;
                    };
                    let Ok(resources) = runtime.resources() else {
                        return;
                    };
                    if resources.scheduler.runtime_phase() == RuntimePhase::Ready {
                        // Interest is sampled with each kind's span; what is read in it is
                        // committed only while that span lasts (#1456).
                        let interest = owner_hub.interest();
                        #[cfg(feature = "test-support")]
                        if interest.iter().any(Option::is_some) {
                            let hook = read_hook
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .clone();
                            if let Some(hook) = hook {
                                hook();
                            }
                        }
                        let _read = owner.read(&runtime, &resources, &owner_hub, interest);
                        #[cfg(feature = "test-support")]
                        if _read {
                            readings.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    drop((runtime, resources));
                    wake.wait(BACKSTOP);
                }
            });
        if started.is_err() {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                b"trellis: MCP events unavailable\n",
            );
            return;
        }
        // A subscription waiting for its first reading asks for one through the same wake.
        hub.set_owner(token, ring);
    }

    /// Stop the owner. Never blocks: it exits at its next wake, which this causes.
    pub(crate) fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        let started = self
            .started
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some((token, hub, _)) = started {
            hub.clear_owner(token);
        }
        self.wake.ring();
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn set_read_hook_for_tests(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self
            .read_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn readings_for_tests(&self) -> u64 {
        self.readings.load(Ordering::Acquire)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn hub_for_tests(&self) -> Option<Arc<EventHub>> {
        self.started
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|(_, hub, _)| hub.clone())
    }
}

/// What the owner last read, so an unchanged source is not read again.
#[derive(Default)]
struct Readings {
    languages: Option<(IndexPin, crate::store::AutoRunLabels)>,
    core: Option<(IndexPin, Option<String>)>,
    /// The deviating instances of the last core read, under its rules file.
    deviations: Option<(IndexPin, Option<String>, BTreeMap<String, String>)>,
    attention: Option<Vec<AttentionRow>>,
}

impl Readings {
    /// One pass over the wanted kinds. True when it read something.
    fn read(
        &mut self,
        runtime: &CheckoutRuntime,
        resources: &ActiveResources,
        hub: &EventHub,
        interest: crate::mcp::events::Interest,
    ) -> bool {
        if interest == [None; 3] {
            // No interest: nothing is read, not even the head.
            *self = Self::default();
            return false;
        }
        let pin = resources.store.index_baseline().ok();
        // Every pass that gets here read the store, at least the head.
        let read = true;
        match interest[0] {
            Some(span) => self.languages(runtime, resources, hub, pin, span),
            None => self.languages = None,
        }
        match interest[1] {
            Some(span) => self.deviations(resources, hub, pin, span),
            None => (self.core, self.deviations) = (None, None),
        }
        match interest[2] {
            Some(span) => self.attention(runtime, hub, pin, span),
            None => self.attention = None,
        }
        read
    }

    fn languages(
        &mut self,
        runtime: &CheckoutRuntime,
        resources: &ActiveResources,
        hub: &EventHub,
        pin: Option<IndexPin>,
        span: u64,
    ) {
        let Some(pin) = pin else { return };
        let labels = runtime.auto_run.labels();
        let key = (pin, labels.clone());
        if hub.observed(Kind::EvidenceFresh) && self.languages.as_ref() == Some(&key) {
            return;
        }
        let Some(_lease) = resources.scheduler.background_lease() else {
            return;
        };
        // Contention or a head not yet readable is retried at the next signal.
        let Ok((pin, tiers)) = resources
            .store
            .evidence_response_daemon_local()
            .map(|response| response.with_auto_run_labels(labels.clone()))
            .and_then(|response| {
                let pin = response.selected(None)?.pin;
                Ok((pin, response.mcp_language_tiers()?))
            })
        else {
            return;
        };
        let rows = std::array::from_fn(|index| LanguageRow {
            state: language_state(
                &tiers[index],
                &labels,
                crate::semantic_evidence::LANGUAGE_ORDER[index],
            ),
            producer: tiers[index].producer_id.clone(),
        });
        // A reading from an ended span is dropped, and so is the cache that would skip the
        // next span's first reading.
        self.languages = hub
            .publish_languages(span, pin, rows, crate::mcp::events::now_ms())
            .then_some((key.0, labels));
    }

    fn deviations(
        &mut self,
        resources: &ActiveResources,
        hub: &EventHub,
        pin: Option<IndexPin>,
        span: u64,
    ) {
        let Some(pin) = pin else { return };
        let observed = hub.observed(Kind::DeviationsChanged);
        // Only a core the Architecture owner already published; this never asks for one.
        let Some(core) =
            resources
                .scheduler
                .architecture_core_if_available(pin, Duration::ZERO, &mut || Ok(()))
        else {
            return;
        };
        let key = (core.pin, core.rules_hash().map(str::to_owned));
        if observed && self.core.as_ref() == Some(&key) {
            return;
        }
        let deviating = match &key.1 {
            // No rules file: nothing deviates.
            None => BTreeMap::new(),
            Some(hash) => {
                let root = std::path::Path::new(resources.store.workspace_root());
                let Ok(Some(config)) = crate::rules::load(root) else {
                    return;
                };
                // The file changed since this core was built: wait for the current one's core.
                if config.content_hash != *hash {
                    return;
                }
                let Ok(deviating) = deviating_instances(&config, &core) else {
                    return;
                };
                deviating
            }
        };
        let last = self.deviations.take();
        let reading = match deviation_step(
            observed,
            last.as_ref().map(|(pin, hash, _)| (*pin, hash.as_deref())),
            core.pin,
            key.1.as_deref(),
        ) {
            Step::First => Some(DeviationReading::Observed),
            Step::Reset => Some(DeviationReading::Reset),
            Step::Same => None,
            Step::Compare => {
                let (from, _, before) = last.as_ref().expect("compared with a reading");
                difference(*from, core.pin, before, &deviating).map(DeviationReading::Change)
            }
        };
        let committed = match reading {
            Some(reading) => hub.publish_deviations(span, reading, crate::mcp::events::now_ms()),
            None => true,
        };
        // A reading from an ended span leaves no baseline behind for the next span.
        (self.deviations, self.core) = if committed {
            (Some((core.pin, key.1.clone(), deviating)), Some(key))
        } else {
            (None, None)
        };
    }

    fn attention(
        &mut self,
        runtime: &CheckoutRuntime,
        hub: &EventHub,
        pin: Option<IndexPin>,
        span: u64,
    ) {
        let rows: Vec<AttentionRow> = runtime
            .auto_run
            .attention()
            .into_iter()
            .map(attention_row)
            .collect();
        if hub.observed(Kind::AttentionNeeded) && self.attention.as_ref() == Some(&rows) {
            return;
        }
        self.attention = hub
            .publish_attention(span, pin, rows.clone(), crate::mcp::events::now_ms())
            .then_some(rows);
    }
}

/// The automatic re-run owner's attention row as MCP's `producer.attention_needed` carries it
/// (#1482): the producer layer reports its own type, and this wiring, which uses both layers,
/// converts it field for field.
fn attention_row(need: AttentionNeed) -> AttentionRow {
    let AttentionNeed {
        producer,
        state,
        reason,
        last_run_id,
        due_since,
        languages,
    } = need;
    AttentionRow {
        producer,
        state,
        reason,
        last_run_id,
        due_since,
        languages,
    }
}

/// A language's read state for `evidence.fresh`: `fresh` exactly when describe's row would say
/// `available` with `freshness:"fresh"`, no document pending and no automatic re-run label.
fn language_state(
    tier: &crate::store::LanguageTier,
    labels: &crate::store::AutoRunLabels,
    language: &str,
) -> &'static str {
    use crate::model::SemanticStatus;
    let pending = |status: SemanticStatus| {
        tier.documents
            .iter()
            .any(|document| document.projection.semantic_status == status)
    };
    if labels.failed.contains_key(language)
        || tier.reimport.is_some()
        || pending(SemanticStatus::NeedsReimport)
    {
        "needsReimport"
    } else if labels.catching_up.contains(language) || pending(SemanticStatus::CatchingUp) {
        "catchingUp"
    } else if tier.producer_id.is_none() {
        "unavailable"
    } else if tier.freshness == "stale" {
        "stale"
    } else if tier.freshness == "possiblyStale" || pending(SemanticStatus::OlderBasis) {
        "possiblyStale"
    } else if tier.semantic() {
        "fresh"
    } else {
        "unavailable"
    }
}

/// Each deviating instance of the whole checkout, as an unfiltered `trellis_rules_check`
/// evaluates it, keyed by its rule, source and destination, with its rule ID.
fn deviating_instances(
    config: &crate::rules::Config,
    core: &crate::architecture_core::ArchitectureCore,
) -> anyhow::Result<BTreeMap<String, String>> {
    let mut check = || -> anyhow::Result<()> { Ok(()) };
    let base = core.rules(config)?;
    let whole = core.references(&[], config.test_features(), 5, &mut check)?;
    let evaluated = crate::rules::evaluate_prepared(
        config,
        base,
        &whole,
        core.rules_interfaces(config)?,
        &[],
        &mut check,
    )?;
    let mut deviating = BTreeMap::new();
    for instance in evaluated.data["instances"].as_array().into_iter().flatten() {
        if instance["status"] != "deviates" {
            continue;
        }
        let rule = instance["rule"].as_str().unwrap_or_default().to_owned();
        let key = serde_json::to_string(&serde_json::json!([
            instance["rule"],
            instance["target"],
            instance["destination"]
        ]))?;
        deviating.insert(key, rule);
    }
    Ok(deviating)
}

/// How one reading of the head's core relates to the owner's last one.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// The kind was not observed: this reading is the baseline.
    First,
    /// The rules file differs from the last reading's (edited, added or removed), or there is
    /// no last reading to compare with: the baseline restarts, silently.
    Reset,
    /// The same revision under the same file: nothing to publish.
    Same,
    /// A new revision under the same file: its difference is the change.
    Compare,
}

fn deviation_step(
    observed: bool,
    last: Option<(IndexPin, Option<&str>)>,
    pin: IndexPin,
    hash: Option<&str>,
) -> Step {
    match last {
        _ if !observed => Step::First,
        None => Step::Reset,
        Some((_, last_hash)) if last_hash != hash => Step::Reset,
        Some((last_pin, _)) if last_pin == pin => Step::Same,
        Some(_) => Step::Compare,
    }
}

/// New and fixed deviations from `before` to `after`, or `None` when nothing changed.
fn difference(
    from: IndexPin,
    to: IndexPin,
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Option<DeviationDelta> {
    let mut by_rule: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for key in keys {
        match (before.get(key), after.get(key)) {
            (None, Some(rule)) => by_rule.entry(rule.clone()).or_default().0 += 1,
            (Some(rule), None) => by_rule.entry(rule.clone()).or_default().1 += 1,
            _ => {}
        }
    }
    let deviating = after.len() as u64;
    (!by_rule.is_empty()).then_some(DeviationDelta {
        from,
        to,
        by_rule,
        deviating,
    })
}

#[cfg(feature = "test-support")]
impl CheckoutRuntime {
    /// How many times this runtime's event owner read published state (#1456).
    #[doc(hidden)]
    pub fn event_readings_for_tests(&self) -> u64 {
        self.events.readings_for_tests()
    }

    /// The event hub this runtime's owner publishes into (#1456).
    #[doc(hidden)]
    pub fn event_hub_for_tests(&self) -> Option<Arc<EventHub>> {
        self.events.hub_for_tests()
    }

    /// Run `hook` on the event owner once each pass has sampled interest, before it reads
    /// (#1456), or no hook.
    #[doc(hidden)]
    pub fn set_event_read_hook_for_tests(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.events.set_read_hook_for_tests(hook);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tier(producer: Option<&str>, freshness: &'static str) -> crate::store::LanguageTier {
        crate::store::LanguageTier {
            producer_id: producer.map(str::to_owned),
            freshness,
            counts: [3, 3, 0, 0, 0],
            ..Default::default()
        }
    }

    #[test]
    fn a_language_is_fresh_only_with_nothing_pending() {
        let labels = crate::store::AutoRunLabels::default();
        let fresh = tier(Some("rust-analyzer"), "fresh");
        assert_eq!(language_state(&fresh, &labels, "rust"), "fresh");
        assert_eq!(
            language_state(
                &tier(Some("rust-analyzer"), "possiblyStale"),
                &labels,
                "rust"
            ),
            "possiblyStale"
        );
        assert_eq!(
            language_state(&tier(Some("rust-analyzer"), "stale"), &labels, "rust"),
            "stale"
        );
        assert_eq!(
            language_state(&tier(None, "unavailable"), &labels, "rust"),
            "unavailable"
        );
        let mut scheduled = labels.clone();
        scheduled.catching_up.insert("rust".into());
        assert_eq!(language_state(&fresh, &scheduled, "rust"), "catchingUp");
        assert_eq!(language_state(&fresh, &scheduled, "java"), "fresh");
        let mut failed = labels.clone();
        failed.failed.insert(
            "rust".into(),
            "automatic re-run failed: producer_failed".into(),
        );
        assert_eq!(language_state(&fresh, &failed, "rust"), "needsReimport");
        let empty = crate::store::LanguageTier {
            counts: [0; 5],
            ..tier(Some("rust-analyzer"), "fresh")
        };
        assert_eq!(language_state(&empty, &labels, "rust"), "unavailable");
    }

    /// A rules file edited, removed or recreated restarts the baseline; only a new revision
    /// under the same file is compared.
    #[test]
    fn a_rules_change_resets_and_a_new_revision_compares() {
        let pin = |revision| IndexPin {
            index_generation: uuid::Uuid::from_u128(0x1111_2222_3333_4444_8555_6666_7777_8888),
            index_revision: revision,
        };
        assert_eq!(deviation_step(false, None, pin(1), Some("a")), Step::First);
        assert_eq!(
            deviation_step(false, Some((pin(1), Some("a"))), pin(2), Some("a")),
            Step::First
        );
        assert_eq!(deviation_step(true, None, pin(1), Some("a")), Step::Reset);
        assert_eq!(
            deviation_step(true, Some((pin(1), Some("a"))), pin(1), Some("a")),
            Step::Same
        );
        assert_eq!(
            deviation_step(true, Some((pin(1), Some("a"))), pin(2), Some("a")),
            Step::Compare
        );
        // Edited, at the same revision or a new one.
        assert_eq!(
            deviation_step(true, Some((pin(1), Some("a"))), pin(1), Some("b")),
            Step::Reset
        );
        assert_eq!(
            deviation_step(true, Some((pin(1), Some("a"))), pin(2), Some("b")),
            Step::Reset
        );
        // Removed, then recreated.
        assert_eq!(
            deviation_step(true, Some((pin(2), Some("a"))), pin(2), None),
            Step::Reset
        );
        assert_eq!(
            deviation_step(true, Some((pin(2), None)), pin(3), None),
            Step::Compare
        );
        assert_eq!(
            deviation_step(true, Some((pin(3), None)), pin(3), Some("a")),
            Step::Reset
        );
    }

    #[test]
    fn the_difference_counts_new_and_fixed_per_rule() {
        let pin = |revision| IndexPin {
            index_generation: uuid::Uuid::from_u128(0x1111_2222_3333_4444_8555_6666_7777_8888),
            index_revision: revision,
        };
        let map = |entries: &[(&str, &str)]| -> BTreeMap<String, String> {
            entries
                .iter()
                .map(|(key, rule)| ((*key).to_owned(), (*rule).to_owned()))
                .collect()
        };
        let before = map(&[("a", "$layers"), ("b", "$layers"), ("c", "$external")]);
        let after = map(&[("a", "$layers"), ("d", "$layers"), ("e", "$layers")]);
        let delta = difference(pin(1), pin(2), &before, &after).unwrap();
        assert_eq!(
            delta.by_rule,
            BTreeMap::from([
                ("$external".to_owned(), (0, 1)),
                ("$layers".to_owned(), (2, 1)),
            ])
        );
        assert_eq!(delta.deviating, 3);
        assert_eq!(difference(pin(2), pin(3), &after, &after), None);
    }
}
