//! #1376 part 2: the Architecture owner's one proposal slot.
//!
//! A rules check of a proposed change needs the core of a revision that was never indexed:
//! the head with a patch applied. The owner builds it, as it builds every core, after any
//! head build is done, and a new head cancels it as it cancels any build. A proposal is never
//! a head and never a base, and no read computes one.
//!
//! One slot per checkout holds one queued request and one finished outcome, keyed by the head
//! pin, the live rules file and the patch digest. A newer request replaces a queued one, and
//! the head moving drops both. A read that finds its proposal queued or building answers the
//! #798 `building` failure; the retry, and each later page, sends the same patch and reads the
//! finished outcome. All of it is disposable in-memory state.
use super::{
    ArchitectureBuilding, ArchitectureOwner, ArchitectureProgress, CoreFailure, CoreRules,
    OwnerState, cancelled, contention,
};
use crate::architecture_core::{ProposalInputs, ProposedCore};
use crate::http::DaemonState;
use crate::model::IndexPin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// What identifies a proposal's core: the head it overlays, the live rules file the head side
/// is evaluated under, and the patch's SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProposalKey {
    pub(crate) pin: IndexPin,
    pub(crate) rules_hash: Option<String>,
    pub(crate) digest: String,
}

/// One proposal to build.
pub(crate) struct ProposalRequest {
    pub(crate) key: ProposalKey,
    pub(crate) patch: Arc<crate::rules::Patch>,
    /// The patched rules file the proposal is evaluated under, when the patch changes it;
    /// otherwise the live one, which `key` names.
    pub(crate) rules: Option<Arc<crate::rules::Config>>,
}

/// A finished proposal: its core, or the typed failure it ended with.
#[derive(Clone)]
enum Outcome {
    Built(Arc<ProposedCore>),
    /// A deterministic failure (a conflict, a refused proposal, a bound) answers every read
    /// of the key; any other is reported once, and the next read builds again.
    Failed {
        failure: CoreFailure,
        once: bool,
    },
}

#[derive(Default)]
pub(super) struct Slot {
    queued: Option<Arc<ProposalRequest>>,
    running: Option<(ProposalKey, Option<ArchitectureProgress>)>,
    done: Option<(ProposalKey, Outcome)>,
}

impl Slot {
    /// Drop what no longer overlays the head under the live rules file.
    pub(super) fn retain_current(&mut self, head: IndexPin, rules: &Option<String>) {
        let current = |key: &ProposalKey| key.pin == head && key.rules_hash == *rules;
        if self
            .queued
            .as_ref()
            .is_some_and(|queued| !current(&queued.key))
        {
            self.queued = None;
        }
        if self.done.as_ref().is_some_and(|(key, _)| !current(key)) {
            self.done = None;
        }
    }

    /// The queued request to build now, if it overlays `head` under `rules`.
    pub(super) fn take_due(
        &mut self,
        head: IndexPin,
        rules: &Option<String>,
    ) -> Option<Arc<ProposalRequest>> {
        self.retain_current(head, rules);
        let request = self.queued.take()?;
        self.running = Some((request.key.clone(), None));
        Some(request)
    }

    fn active(&self, key: &ProposalKey) -> bool {
        self.queued
            .as_ref()
            .is_some_and(|queued| queued.key == *key)
            || self
                .running
                .as_ref()
                .is_some_and(|(running, _)| running == key)
    }

    fn progress(&self, key: &ProposalKey) -> Option<ArchitectureProgress> {
        self.running
            .as_ref()
            .filter(|(running, _)| running == key)
            .and_then(|(_, progress)| *progress)
    }
}

impl ProposalKey {
    fn building(&self, progress: Option<ArchitectureProgress>) -> ArchitectureBuilding {
        ArchitectureBuilding {
            pin: self.pin,
            progress,
            rules: CoreRules::Exactly(self.rules_hash.as_deref()).into(),
            proposal: Some(self.digest.clone()),
            since: None,
        }
    }
}

/// The key a `building` answer of a proposal waits for.
fn key_of(building: &ArchitectureBuilding) -> Option<ProposalKey> {
    let digest = building.proposal.clone()?;
    let rules_hash = match &building.rules {
        super::WantedRules::Exactly(hash) => hash.clone(),
        super::WantedRules::Any => None,
    };
    Some(ProposalKey {
        pin: building.pin,
        rules_hash,
        digest,
    })
}

impl DaemonState {
    /// #1376 part 2: the proposal `request` describes, waiting at most `wait` for the owner.
    /// A finished outcome of the same key answers at once. Otherwise the request is queued, in
    /// the one slot, and the read gets [`ArchitectureBuilding`] naming the proposal.
    pub(crate) fn architecture_proposal(
        self: &Arc<Self>,
        request: Arc<ProposalRequest>,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Arc<ProposedCore>> {
        let owner = &self.architecture.0;
        let deadline = Instant::now() + wait;
        let key = request.key.clone();
        let mut state = owner.state.lock().unwrap();
        let mut submitted = false;
        loop {
            if let Some((done, outcome)) = &state.proposal.done
                && *done == key
            {
                return match outcome.clone() {
                    Outcome::Built(core) => Ok(core),
                    Outcome::Failed { failure, once } => {
                        if once {
                            state.proposal.done = None;
                        }
                        Err(failure.error())
                    }
                };
            }
            // The head moved past this pin: no build is coming, and the caller reads again.
            let moved = state.head.is_some_and(|head| head != key.pin);
            if !submitted && !moved && !state.proposal.active(&key) {
                submitted = true;
                state.proposal.queued = Some(request.clone());
                state.ask();
                self.start_architecture_owner(&mut state);
                owner.changed.notify_all();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || moved {
                return Err(key.building(state.proposal.progress(&key)).into());
            }
            if state.shutdown {
                anyhow::bail!("index_not_ready: checkout released");
            }
            state = self.wait_for_owner(state, remaining, check)?;
        }
    }

    /// #1252 for a proposal: after a read found it building and ended, wait at most `wait`.
    /// `None` when a read should be admitted again: the outcome is published, the head moved,
    /// the request left the slot (another replaced it) or `check` failed.
    pub(super) fn architecture_proposal_still_building(
        self: &Arc<Self>,
        building: &ArchitectureBuilding,
        wait: Duration,
        check: &mut impl FnMut() -> anyhow::Result<()>,
    ) -> Option<ArchitectureBuilding> {
        let key = key_of(building)?;
        let owner = &self.architecture.0;
        let deadline = Instant::now() + wait;
        let mut state = owner.state.lock().unwrap();
        loop {
            let done = state
                .proposal
                .done
                .as_ref()
                .is_some_and(|(done, _)| *done == key);
            let moved = state.head.is_some_and(|head| head != key.pin);
            if done || moved || !state.proposal.active(&key) {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || state.shutdown {
                return Some(key.building(state.proposal.progress(&key)));
            }
            state = self.wait_for_owner(state, remaining, check).ok()?;
        }
    }

    /// One owner turn's proposal build, after the head's core is done: Read A in the turn's
    /// admitted `response`, Read B in a second admitted read at the same pin, then the overlay
    /// and its computation, which hold no transaction. The outcome goes to the slot.
    pub(super) fn architecture_proposal_build(
        self: &Arc<Self>,
        owner: &ArchitectureOwner,
        (lease, response): (super::super::AdmissionLease, crate::store::EvidenceResponse),
        (head, live): (IndexPin, Option<&crate::rules::Config>),
        request: Arc<ProposalRequest>,
    ) {
        owner.changed.notify_all();
        owner.hook("architecture_proposal_started");
        let mut check = || {
            if self.store.publication_writing() {
                anyhow::bail!("cancelled: architecture proposal yielded to a publication");
            }
            anyhow::ensure!(
                !owner.stop.load(Ordering::Acquire),
                "cancelled: architecture proposal stopped"
            );
            if owner.head_may_have_moved.swap(false, Ordering::AcqRel) && self.head_moved(head) {
                anyhow::bail!("cancelled: architecture proposal superseded");
            }
            Ok(())
        };
        let progress = |progress: ArchitectureProgress| {
            let mut state = owner.state.lock().unwrap();
            if let Some((_, running)) = state.proposal.running.as_mut() {
                *running = Some(progress);
            }
        };
        let max_file_bytes = self.config().options.max_file_bytes;
        let built = (|| {
            let input = response
                .architecture_native_input(head, &mut check, &progress)
                .and_then(|input| response.finish(input));
            drop(response);
            drop(lease);
            let mut input = input?;
            check()?;
            let (lease, response) = self.architecture_admission()?;
            let read = response
                .architecture_semantic_input(&mut input, &mut check)
                .and_then(|()| response.finish(()));
            drop(response);
            drop(lease);
            check()?;
            read?;
            owner.hook("architecture_proposal_compute");
            crate::architecture_core::propose(
                &self.store,
                input,
                ProposalInputs {
                    patch: &request.patch,
                    config: request.rules.as_deref().or(live),
                    rules_bytes: request.rules.as_ref().map_or(0, |rules| rules.text.len()),
                    max_file_bytes,
                },
                &mut check,
                &progress,
            )
        })();
        let built = check().and(built);
        owner.hook("architecture_proposal_finished");
        let mut state = owner.state.lock().unwrap();
        state.proposal.running = None;
        let requeue = |state: &mut OwnerState| {
            if state.proposal.queued.is_none() {
                state.proposal.queued = Some(request.clone());
            }
        };
        match built {
            Ok(core) => {
                state.proposal.done = Some((request.key.clone(), Outcome::Built(Arc::new(core))));
            }
            // A stop or a new head: nothing is published. A stop that leaves the head where it
            // was builds the request again; a new head drops it at the next turn.
            Err(error) if cancelled(&error) => requeue(&mut state),
            Err(error) if contention(&error) => {
                requeue(&mut state);
                drop(state);
                let key = super::CoreKey {
                    pin: head,
                    rules_hash: live.map(|config| config.content_hash.clone()),
                };
                owner.retry_later(Some(key), &error);
                return;
            }
            Err(error) => {
                let message = error.to_string();
                let repeats = CoreFailure::repeats(&error)
                    || message.starts_with("patch_conflict")
                    || message.starts_with("invalid_request");
                state.proposal.done = Some((
                    request.key.clone(),
                    Outcome::Failed {
                        failure: CoreFailure::of(&error),
                        once: !repeats,
                    },
                ));
            }
        }
        // Look again: another proposal may be queued, or the head may have moved.
        state.hinted = true;
        drop(state);
        owner.changed.notify_all();
    }

    /// Proposal builds this runtime finished, for tests: the cached outcome answers a retry
    /// without another build.
    #[cfg(feature = "test-support")]
    pub fn architecture_proposal_settled_for_tests(&self) -> bool {
        let state = self.architecture.0.state.lock().unwrap();
        state.proposal.queued.is_none() && state.proposal.running.is_none()
    }
}

#[cfg(all(test, feature = "test-support"))]
#[path = "architecture_proposal_tests.rs"]
mod tests;
